//! Detours: our code in place of a title function, which stays callable.
//!
//! ```text
//! function:  jmp relay              ; E9 rel32, over its first instructions
//! relay:     jmp [rip+0]; <hook>    ; FF 25 00000000, imm64
//! original:  <the instructions the jump displaced>
//!            jmp [rip+0]; <function + their length>
//! ```
//!
//! The relay and the copy lie in a page of ours within reach of a 32-bit
//! jump of the function (as the TLS thunks do, `crate::tls`); the hook may
//! lie anywhere. Calling `original` runs the function as it was: no
//! register is touched on either way, and from the end of the displaced
//! instructions on the function's frame and unwind data are its own (a
//! stack walk from inside it passes through the hook's frame to the
//! title's caller). The copy itself has no unwind data: a walk of a thread
//! caught in those few instructions reads it as a leaf.
//!
//! shortcut: there is no instruction decoder here. The caller names the
//! displaced bytes (whole instructions, five bytes or more, from the
//! disassembly of the one build the hook is for), and they are compared
//! with the image before anything is written, so another build is refused
//! and not broken. A moved instruction needs one thing changed, a
//! RIP-relative displacement, and the caller says where those lie.
//! Relative branches and calls cannot be displaced, nor can instructions
//! another branch of the function jumps to.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// `jmp [rip+0]`, followed by the address.
const JUMP: [u8; 6] = [0xFF, 0x25, 0, 0, 0, 0];
const JUMP_LEN: usize = JUMP.len() + 8;
/// The most bytes a detour displaces: a five-byte jump can end inside an
/// instruction of up to fifteen.
const MAX_DISPLACED: usize = 19;
/// One detour's room in a page: the relay, the copy and the jump back.
const SLOT: usize = (JUMP_LEN + MAX_DISPLACED + JUMP_LEN).next_multiple_of(16);
const PAGE: usize = 0x1000;
/// How far from a function a page of an earlier detour may lie to serve it
/// too. A new page lies within 1 GiB (`crate::tls::near`), and a 32-bit
/// displacement reaches 2 GiB: the rest is for what the displaced
/// instructions address, elsewhere in the function's image.
const REACH: usize = 0x6000_0000;

/// Our pages and how much of each is used.
static PAGES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

#[derive(Debug, thiserror::Error)]
pub enum DetourError {
    #[error("a detour displaces 5 to {MAX_DISPLACED} bytes and a patch as many as it replaces, not {0}")]
    Length(usize),
    #[error("a displacement at {0} is not inside the displaced bytes")]
    Displacement(usize),
    #[error("the code at {0:#x} is not the code the hook was written for")]
    OtherCode(usize),
    #[error("patch site at {0:#x} overlaps another site in the same transaction")]
    Overlap(usize),
    #[error("no free page near {0:#x}")]
    NoRoom(usize),
    #[error("{0:#x} is out of reach of a 32-bit displacement")]
    Reach(usize),
    #[error("the code at {0:#x} cannot be made writable")]
    Protect(usize),
    #[error("the code protection at {0:#x} could not be restored after patching")]
    RestoreProtect(usize),
    #[error("the instruction cache at {0:#x} could not be flushed after patching")]
    Flush(usize),
    #[error("rollback failed at {at:#x} after patch failure at {failed_at:#x}: {reason}")]
    RollbackFailed {
        failed_at: usize,
        at: usize,
        reason: String,
    },
}

impl DetourError {
    /// Returns `true` when memory or page protection may already have been
    /// modified and the caller cannot assume the image remains cleanly in its
    /// stock state. Callers must abort startup before title entry on `true`.
    pub fn is_uncertain_write(&self) -> bool {
        matches!(
            self,
            Self::RestoreProtect(_) | Self::Flush(_) | Self::RollbackFailed { .. }
        )
    }
}

/// Puts `hook` in place of the function at `target`, whose first bytes are
/// `displaced`, and stores in `original` what to call for the function as
/// it was (same signature), before the first call can reach the hook.
/// `rip_relative` holds the offsets in `displaced` of the 32-bit
/// displacements of RIP-relative operands. On an error the function is as
/// it was.
///
/// # Safety
/// `target` is the start of a function in mapped code whose first
/// `displaced.len()` bytes are whole instructions that no branch targets and
/// that hold no relative branch; `hook` has the function's signature and
/// lives as long as the process; no thread is executing those bytes (the
/// write over them is not atomic: detours go in before the title runs).
pub unsafe fn detour(
    target: usize,
    displaced: &[u8],
    rip_relative: &[usize],
    hook: usize,
    original: &AtomicUsize,
) -> Result<(), DetourError> {
    // SAFETY: forwarded from `detour`'s safety contract.
    unsafe { detour_in(&PAGES, target, displaced, rip_relative, hook, original) }
}

unsafe fn detour_in(
    pages_pool: &Mutex<Vec<(usize, usize)>>,
    target: usize,
    displaced: &[u8],
    rip_relative: &[usize],
    hook: usize,
    original: &AtomicUsize,
) -> Result<(), DetourError> {
    let len = displaced.len();
    if !(5..=MAX_DISPLACED).contains(&len) {
        return Err(DetourError::Length(len));
    }
    if let Some(&at) = rip_relative.iter().find(|&&at| at + 4 > len) {
        return Err(DetourError::Displacement(at));
    }
    // SAFETY: mapped code, by contract.
    if unsafe { std::slice::from_raw_parts(target as *const u8, len) } != displaced {
        return Err(DetourError::OtherCode(target));
    }
    let mut pages = pages_pool.lock().unwrap_or_else(|e| e.into_inner());
    let serves = |&(page, used): &(usize, usize)| page.abs_diff(target) <= REACH && used + SLOT <= PAGE;
    let index = match pages.iter().position(serves) {
        Some(index) => index,
        None => {
            let page = crate::tls::near(target, 0).map_err(|_| DetourError::NoRoom(target))?;
            pages.push((page as usize, 0));
            pages.len() - 1
        }
    };
    let (page, used) = pages[index];
    let relay = page + used;
    let copy = relay + JUMP_LEN;

    let mut code = Vec::with_capacity(SLOT);
    code.extend_from_slice(&JUMP);
    code.extend_from_slice(&(hook as u64).to_le_bytes());
    code.extend_from_slice(displaced);
    for &at in rip_relative {
        // The operand is where it was; the instruction is not.
        let field = JUMP_LEN + at;
        let old = i32::from_le_bytes(code[field..field + 4].try_into().expect("four bytes"));
        let aimed = (target + at + 4).wrapping_add_signed(old as isize);
        let new = i32::try_from(aimed as i64 - (copy + at + 4) as i64)
            .map_err(|_| DetourError::Reach(aimed))?;
        code[field..field + 4].copy_from_slice(&new.to_le_bytes());
    }
    code.extend_from_slice(&JUMP);
    code.extend_from_slice(&((target + len) as u64).to_le_bytes());
    let jump = i32::try_from(relay as i64 - (target + 5) as i64)
        .map_err(|_| DetourError::Reach(relay))?;

    // SAFETY: our page, executable whenever a detour in it can run (other
    // slots of it may be running now); then the function's first bytes, by
    // contract, made writable for the jump and given their protection back.
    unsafe {
        let mut target_old = 0u32;
        if VirtualProtect(target as *const _, len, PAGE_EXECUTE_READWRITE, &mut target_old) == 0 {
            return Err(DetourError::Protect(target));
        }
        let mut page_old = 0u32;
        if VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READWRITE, &mut page_old) == 0 {
            let mut restored = 0u32;
            if VirtualProtect(target as *const _, len, target_old, &mut restored) == 0 {
                return Err(DetourError::RestoreProtect(target));
            }
            return Err(DetourError::Protect(page));
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), relay as *mut u8, code.len());
        // Reserve the slot once written so a relay page slot is never reused or freed.
        pages[index].1 = used + SLOT;
        if VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READ, &mut page_old) == 0 {
            let mut restored = 0u32;
            let _ = VirtualProtect(target as *const _, len, target_old, &mut restored);
            return Err(DetourError::RestoreProtect(page));
        }
        if FlushInstructionCache(GetCurrentProcess(), relay as *const _, code.len()) == 0 {
            let mut restored = 0u32;
            let _ = VirtualProtect(target as *const _, len, target_old, &mut restored);
            return Err(DetourError::Flush(relay));
        }

        // Publish `original` only after the relay is finalized, and before patching `target`.
        original.store(copy, Ordering::Release);

        let entry = std::slice::from_raw_parts_mut(target as *mut u8, len);
        // The jump, and traps over what is left of the last instruction.
        entry[0] = 0xE9;
        entry[1..5].copy_from_slice(&jump.to_le_bytes());
        entry[5..].fill(0xCC);
        if VirtualProtect(target as *const _, len, target_old, &mut target_old) == 0 {
            return Err(DetourError::RestoreProtect(target));
        }
        if FlushInstructionCache(GetCurrentProcess(), target as *const _, len) == 0 {
            return Err(DetourError::Flush(target));
        }
    }
    tracing::trace!(
        target = format_args!("{target:#x}"),
        relay = format_args!("{relay:#x}"),
        hook = format_args!("{hook:#x}"),
        "detour: placed"
    );
    Ok(())
}

/// The 32-bit displacement that takes a five-byte jump or call at `target`
/// to `hook`: to the hook itself where it is in reach, else to a relay
/// (`jmp [rip+0]; <hook>`) in a page of ours near `target`.
fn reach(target: usize, hook: usize) -> Result<i32, DetourError> {
    let aim = |to: usize| i32::try_from(to as i64 - (target + 5) as i64).ok();
    if let Some(jump) = aim(hook) {
        return Ok(jump);
    }
    let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
    let serves = |&(page, used): &(usize, usize)| page.abs_diff(target) <= REACH && used + SLOT <= PAGE;
    let index = match pages.iter().position(serves) {
        Some(index) => index,
        None => {
            let page = crate::tls::near(target, 0).map_err(|_| DetourError::NoRoom(target))?;
            pages.push((page as usize, 0));
            pages.len() - 1
        }
    };
    let (page, used) = pages[index];
    let relay = page + used;
    let jump = aim(relay).ok_or(DetourError::Reach(relay))?;
    let mut code = Vec::with_capacity(JUMP_LEN);
    code.extend_from_slice(&JUMP);
    code.extend_from_slice(&(hook as u64).to_le_bytes());
    // SAFETY: our page, executable whenever a detour in it can run.
    unsafe {
        let mut old = 0u32;
        if VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err(DetourError::Protect(page));
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), relay as *mut u8, code.len());
        pages[index].1 = used + SLOT;
        if VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READ, &mut old) == 0 {
            return Err(DetourError::RestoreProtect(page));
        }
        if FlushInstructionCache(GetCurrentProcess(), relay as *const _, code.len()) == 0 {
            return Err(DetourError::Flush(relay));
        }
    }
    Ok(jump)
}

/// Puts `hook` in place of the function at `target` for good: the
/// function's entry jumps to the hook (directly, or through a relay in a
/// page of ours when the hook is out of a 32-bit jump's reach) and nothing
/// that can run the function as it was is kept. `entry` names the
/// function's first bytes, compared with the image before anything is
/// written, so another build is refused and not broken. On an error the
/// function is as it was.
///
/// The bytes the jump covers are never run again, so unlike [`detour`]'s
/// they may hold a relative call or branch, or a RIP-relative operand. What
/// is still required: `entry` is whole instructions of five bytes or more
/// (the jump's five, with traps over the rest of the last), no thread is
/// inside them while they are written, and the function is at least as long
/// as the jump.
///
/// # Safety
/// `target` is the start of a function in mapped code, at least five bytes
/// long, whose first bytes are `entry`; `hook` has the function's signature
/// and does all the function did that its callers rely on, and lives as long
/// as the process; no thread is executing those bytes (replacements go in
/// before the title runs).
pub unsafe fn replace(target: usize, entry: &[u8], hook: usize) -> Result<(), DetourError> {
    let len = entry.len();
    if !(5..=MAX_DISPLACED).contains(&len) {
        return Err(DetourError::Length(len));
    }
    // SAFETY: mapped code, by contract.
    if unsafe { std::slice::from_raw_parts(target as *const u8, len) } != entry {
        return Err(DetourError::OtherCode(target));
    }
    let jump = reach(target, hook)?;
    // SAFETY: the function's first bytes, by contract, made writable for the
    // jump and given their protection back.
    unsafe {
        let mut old = 0u32;
        if VirtualProtect(target as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err(DetourError::Protect(target));
        }
        let bytes = std::slice::from_raw_parts_mut(target as *mut u8, len);
        bytes[0] = 0xE9;
        bytes[1..5].copy_from_slice(&jump.to_le_bytes());
        bytes[5..].fill(0xCC);
        if VirtualProtect(target as *const _, len, old, &mut old) == 0 {
            return Err(DetourError::RestoreProtect(target));
        }
        if FlushInstructionCache(GetCurrentProcess(), target as *const _, len) == 0 {
            return Err(DetourError::Flush(target));
        }
    }
    tracing::trace!(
        target = format_args!("{target:#x}"),
        hook = format_args!("{hook:#x}"),
        "replacement: placed"
    );
    Ok(())
}

/// Makes the call at `target` (the five bytes `old`: `E8` and a 32-bit
/// displacement) call `hook` in place of the function it named; the
/// arguments and the return are the instruction's own, so `hook` has the
/// signature of the function it stands in for at this one site. On an error
/// the code is as it was.
///
/// # Safety
/// `target` is a direct call in mapped code whose bytes are `old`; `hook`
/// may be called there and lives as long as the process; no thread is
/// executing those bytes (they go in before the title runs).
pub unsafe fn call_site(target: usize, old: &[u8; 5], hook: usize) -> Result<(), DetourError> {
    if old[0] != 0xE8 {
        return Err(DetourError::OtherCode(target));
    }
    // SAFETY: mapped code, by contract.
    if unsafe { std::slice::from_raw_parts(target as *const u8, 5) } != old {
        return Err(DetourError::OtherCode(target));
    }
    let to = reach(target, hook)?;
    let mut new = [0xE8u8; 5];
    new[1..].copy_from_slice(&to.to_le_bytes());
    // SAFETY: as this function's contract.
    unsafe { patch(target, old, &new) }
}

/// `len` zeroed, writable bytes of ours that a 32-bit displacement in code
/// near `target` reaches, for a table of the title's moved out of its
/// image ([`patch`] then aims the instructions that address it). Never
/// freed.
pub fn near_data(target: usize, len: usize) -> Result<usize, DetourError> {
    crate::tls::near_block(target, 0, len).map(|p| p as usize).map_err(|_| DetourError::NoRoom(target))
}

/// Writes `new` over the bytes `old` of title code at `target` (whole
/// instructions of the same length). On a pre-write error
/// (`!err.is_uncertain_write()`) the code is as it was; on a post-write error
/// (`RestoreProtect` / `Flush`) the image is in an uncertain state and callers
/// must abort before title entry.
///
/// # Safety
/// `target` is mapped code whose bytes `old` are whole instructions, and
/// `new` is code that may stand there; no thread is executing those bytes
/// (patches go in before the title runs).
pub unsafe fn patch(target: usize, old: &[u8], new: &[u8]) -> Result<(), DetourError> {
    // SAFETY: forwarded from `patch`'s safety contract.
    unsafe {
        patch_with(
            target,
            old,
            new,
            |addr, len| std::slice::from_raw_parts(addr as *const u8, len),
            |addr, len| {
                let mut before = 0u32;
                if VirtualProtect(addr as *const _, len, PAGE_EXECUTE_READWRITE, &mut before) == 0 {
                    Err(DetourError::Protect(addr))
                } else {
                    Ok(before)
                }
            },
            |addr, bytes| std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len()),
            |addr, len, prot| {
                let mut ignored = 0u32;
                if VirtualProtect(addr as *const _, len, prot, &mut ignored) == 0 {
                    Err(DetourError::RestoreProtect(addr))
                } else {
                    Ok(())
                }
            },
            |addr, len| {
                if FlushInstructionCache(GetCurrentProcess(), addr as *const _, len) == 0 {
                    Err(DetourError::Flush(addr))
                } else {
                    Ok(())
                }
            },
        )
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn patch_with<'a>(
    target: usize,
    old: &[u8],
    new: &[u8],
    mut read_bytes: impl FnMut(usize, usize) -> &'a [u8],
    mut make_writable: impl FnMut(usize, usize) -> Result<u32, DetourError>,
    mut write_bytes: impl FnMut(usize, &[u8]),
    mut restore_protect: impl FnMut(usize, usize, u32) -> Result<(), DetourError>,
    mut flush_icache: impl FnMut(usize, usize) -> Result<(), DetourError>,
) -> Result<(), DetourError> {
    let len = old.len();
    if len == 0 || new.len() != len {
        return Err(DetourError::Length(new.len()));
    }
    if target.checked_add(len).is_none() {
        return Err(DetourError::Reach(target));
    }
    if read_bytes(target, len) != old {
        return Err(DetourError::OtherCode(target));
    }
    let before = make_writable(target, len)?;
    write_bytes(target, new);
    restore_protect(target, len, before)?;
    flush_icache(target, len)?;
    Ok(())
}

/// Applies a group of same-length patches as a checked transaction:
/// 1. Validates `N > 0`, checked address arithmetic, pairwise disjoint spans,
///    and exact `old` bytes at every site before performing any write.
/// 2. Patches each site with checked protection restore and icache flush,
///    verifying readback == `new` after each write.
/// 3. If a later site fails before writing (`!err.is_uncertain_write()`), rolls
///    back already-patched sites in reverse order (`expected new -> old`) and
///    verifies readback == `old` for every site. A clean rollback returns the
///    original pre-write error; any rollback failure, readback mismatch, or
///    uncertain post-write error returns an error with `is_uncertain_write()`.
///
/// # Safety
/// Every site in `sites` lies in mapped code whose bytes `old` are whole
/// instructions and `new` may stand there; no thread is executing those bytes.
pub unsafe fn patch_group<const N: usize>(
    sites: &[(usize, [u8; N], [u8; N])],
) -> Result<(), DetourError> {
    // SAFETY: forwarded from `patch_group`'s safety contract.
    unsafe {
        patch_group_with(
            sites,
            |addr| {
                let mut buf = [0u8; N];
                buf.copy_from_slice(std::slice::from_raw_parts(addr as *const u8, N));
                buf
            },
            |addr, old, new| patch(addr, old, new),
        )
    }
}

/// Testable core of [`patch_group`] allowing callers and unit tests to inject
/// site readers and single-site patch writers while keeping the exact overlap,
/// preflight, post-write readback, and reverse-order rollback logic.
pub fn patch_group_with<const N: usize>(
    sites: &[(usize, [u8; N], [u8; N])],
    mut read_site: impl FnMut(usize) -> [u8; N],
    mut apply_one: impl FnMut(usize, &[u8; N], &[u8; N]) -> Result<(), DetourError>,
) -> Result<(), DetourError> {
    if N == 0 {
        return Err(DetourError::Length(0));
    }
    for &(target, _, _) in sites {
        if target.checked_add(N).is_none() {
            return Err(DetourError::Reach(target));
        }
    }
    for i in 0..sites.len() {
        let a_start = sites[i].0;
        let a_end = a_start + N;
        for &(b_start, _, _) in &sites[i + 1..] {
            let b_end = b_start + N;
            if a_start < b_end && b_start < a_end {
                return Err(DetourError::Overlap(b_start));
            }
        }
    }
    for &(target, ref old, _) in sites {
        if read_site(target) != *old {
            return Err(DetourError::OtherCode(target));
        }
    }
    for (idx, &(target, ref old, ref new)) in sites.iter().enumerate() {
        let write_result = apply_one(target, old, new).and_then(|()| {
            if read_site(target) != *new {
                Err(DetourError::RollbackFailed {
                    failed_at: target,
                    at: target,
                    reason: "readback mismatch after patch write".to_owned(),
                })
            } else {
                Ok(())
            }
        });
        if let Err(err) = write_result {
            if err.is_uncertain_write() {
                return Err(err);
            }
            for &(prev_target, ref prev_old, ref prev_new) in sites[..idx].iter().rev() {
                if let Err(rb_err) = apply_one(prev_target, prev_new, prev_old) {
                    return Err(DetourError::RollbackFailed {
                        failed_at: target,
                        at: prev_target,
                        reason: rb_err.to_string(),
                    });
                }
                if read_site(prev_target) != *prev_old {
                    return Err(DetourError::RollbackFailed {
                        failed_at: target,
                        at: prev_target,
                        reason: "readback mismatch after rollback".to_owned(),
                    });
                }
            }
            return Err(err);
        }
    }
    Ok(())
}

/// Puts `stub` (position-independent code that ends in `ret` and leaves
/// every register the title's code at `target` still needs) in a page of
/// ours near `target` and writes a call to it over the instructions `old`
/// there (whole instructions, five bytes or more; what is left of them
/// becomes no-ops). The stub does what `old` did, and more. On an error the
/// code is as it was.
///
/// # Safety
/// `target` is mapped code whose bytes `old` are whole instructions that no
/// branch enters but at their first; `stub` may run in their place; no
/// thread is executing those bytes (stubs go in before the title runs).
pub unsafe fn call_stub(target: usize, old: &[u8], stub: &[u8]) -> Result<(), DetourError> {
    if !(5..=MAX_DISPLACED).contains(&old.len()) {
        return Err(DetourError::Length(old.len()));
    }
    if stub.len() > SLOT {
        return Err(DetourError::Length(stub.len()));
    }
    let at = {
        let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
        let serves = |&(page, used): &(usize, usize)| page.abs_diff(target) <= REACH && used + SLOT <= PAGE;
        let index = match pages.iter().position(serves) {
            Some(index) => index,
            None => {
                let page = crate::tls::near(target, 0).map_err(|_| DetourError::NoRoom(target))?;
                pages.push((page as usize, 0));
                pages.len() - 1
            }
        };
        let (page, used) = pages[index];
        // SAFETY: our page, executable whenever code in it can run.
        unsafe {
            let mut was = 0u32;
            if VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READWRITE, &mut was) == 0 {
                return Err(DetourError::Protect(page));
            }
            std::ptr::copy_nonoverlapping(stub.as_ptr(), (page + used) as *mut u8, stub.len());
            pages[index].1 = used + SLOT;
            if VirtualProtect(page as *const _, PAGE, PAGE_EXECUTE_READ, &mut was) == 0 {
                return Err(DetourError::RestoreProtect(page));
            }
            if FlushInstructionCache(GetCurrentProcess(), (page + used) as *const _, stub.len()) == 0 {
                return Err(DetourError::Flush(page + used));
            }
        }
        page + used
    };
    let to = i32::try_from(at as i64 - (target + 5) as i64).map_err(|_| DetourError::Reach(at))?;
    let mut new = vec![0x90u8; old.len()];
    new[0] = 0xE8;
    new[1..5].copy_from_slice(&to.to_le_bytes());
    // SAFETY: as this function's contract.
    unsafe { patch(target, old, &new) }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile, VirtualAlloc, VirtualFree,
    };

    #[test]
    fn detour_failed_target_protect_leaves_original_and_pages_unchanged() {
        extern "system" fn dummy_hook() {}

        // Create a pagefile-backed section, write a 5-byte stub via a writable
        // view, then map a read-only view so reading `displaced` succeeds while
        // `VirtualProtect(..., PAGE_EXECUTE_READWRITE)` fails deterministically.
        let stub = [0x90u8; 5];
        // SAFETY: Win32 section creation, view mapping, and cleanup.
        unsafe {
            let mapping = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                PAGE as u32,
                std::ptr::null(),
            );
            assert!(!mapping.is_null());

            let rw = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, PAGE);
            assert!(!rw.Value.is_null());
            std::ptr::copy_nonoverlapping(stub.as_ptr(), rw.Value.cast::<u8>(), stub.len());
            assert_ne!(UnmapViewOfFile(rw), 0);

            let ro = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, PAGE);
            assert!(!ro.Value.is_null());

            let target = ro.Value as usize;
            let original = AtomicUsize::new(0);
            // Use a test-local pool so parallel tests mutating global `PAGES`
            // can never race with our slot-usage assertions.
            let local_pages: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

            let err = detour_in(
                &local_pages,
                target,
                &stub,
                &[],
                dummy_hook as *const () as usize,
                &original,
            )
            .expect_err("VirtualProtect(PAGE_EXECUTE_READWRITE) must fail on FILE_MAP_READ view");
            assert!(
                matches!(err, DetourError::Protect(addr) if addr == target),
                "unexpected error: {err:?}"
            );
            assert_eq!(
                original.load(Ordering::Acquire),
                0,
                "original must not be mutated when VirtualProtect(target) fails"
            );
            let used_after: usize = local_pages
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|&(_, used)| used)
                .sum();
            assert_eq!(
                used_after, 0,
                "relay slot must not be consumed when VirtualProtect(target) fails"
            );

            for (page, _) in local_pages.into_inner().unwrap_or_else(|e| e.into_inner()) {
                assert_ne!(VirtualFree(page as *mut _, 0, MEM_RELEASE), 0);
            }
            assert_ne!(UnmapViewOfFile(ro), 0);
            assert_ne!(CloseHandle(mapping), 0);
        }
    }

    #[test]
    fn detour_relocates_rip_relative_instruction_and_runs_original_trampoline() {
        static ORIG: AtomicUsize = AtomicUsize::new(0);
        extern "system" fn hook(x: u32) -> u32 {
            // SAFETY: `ORIG` holds the trampoline matching `extern "system" fn(u32) -> u32`.
            let orig: extern "system" fn(u32) -> u32 =
                unsafe { std::mem::transmute(ORIG.load(Ordering::Acquire)) };
            orig(x) + 100
        }

        // Code layout in a freshly allocated executable page:
        //   0x00: 8b 05 0a 00 00 00   mov eax, dword ptr [rip + 10]  (targets 0x10)
        //   0x06: 01 c8               add eax, ecx
        //   0x08: c3                  ret
        //   0x10: 2a 00 00 00         u32 = 42
        let displaced = [0x8b, 0x05, 0x0a, 0x00, 0x00, 0x00];
        let mut page_bytes = [0u8; 20];
        page_bytes[0..6].copy_from_slice(&displaced);
        page_bytes[6..9].copy_from_slice(&[0x01, 0xc8, 0xc3]);
        page_bytes[16..20].copy_from_slice(&42u32.to_le_bytes());

        // SAFETY: allocate private executable page, verify baseline call, detour, and free.
        unsafe {
            let mem = VirtualAlloc(
                std::ptr::null(),
                PAGE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!mem.is_null());
            std::ptr::copy_nonoverlapping(page_bytes.as_ptr(), mem.cast::<u8>(), page_bytes.len());
            let mut old = 0u32;
            assert_ne!(VirtualProtect(mem, PAGE, PAGE_EXECUTE_READ, &mut old), 0);
            FlushInstructionCache(GetCurrentProcess(), mem, page_bytes.len());

            let func: extern "system" fn(u32) -> u32 = std::mem::transmute(mem);
            assert_eq!(func(5), 47);

            ORIG.store(0, Ordering::Release);
            detour(mem as usize, &displaced, &[2], hook as *const () as usize, &ORIG)
                .expect("detour must succeed on executable page");
            assert_ne!(ORIG.load(Ordering::Acquire), 0);
            assert_eq!(func(5), 147);

            assert_ne!(VirtualFree(mem, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn patch_group_rolls_back_or_aborts() {
        // 1. Pre-write overflow and overlap refusals leave image untouched and are not uncertain.
        let buf = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let base = buf.as_ptr() as usize;
        let overflow_err = patch_group_with(
            &[(usize::MAX - 2, [0x11; 4], [0x90; 4])],
            |_| [0x11; 4],
            |_, _, _| Ok(()),
        )
        .expect_err("address overflow must refuse");
        assert!(matches!(overflow_err, DetourError::Reach(_)));
        assert!(!overflow_err.is_uncertain_write());

        let overlap_err = patch_group_with(
            &[
                (base, [0x11, 0x22, 0x33, 0x44], [0x90; 4]),
                (base + 2, [0x33, 0x44, 0x55, 0x66], [0x90; 4]),
            ],
            |addr| {
                let off = addr - base;
                buf[off..off + 4].try_into().unwrap()
            },
            |_, _, _| panic!("overlapping group must not call apply_one"),
        )
        .expect_err("overlapping sites must refuse before writing");
        assert!(matches!(overlap_err, DetourError::Overlap(_)));
        assert!(!overlap_err.is_uncertain_write());

        // 2. One-byte corruption at second site refuses before touching first site.
        let mut writes = 0usize;
        let bad_second = patch_group_with(
            &[
                (base, [0x11, 0x22, 0x33, 0x44], [0xAA; 4]),
                (base + 4, [0x55, 0x66, 0x77, 0xFF], [0xBB; 4]),
            ],
            |addr| {
                let off = addr - base;
                buf[off..off + 4].try_into().unwrap()
            },
            |_, _, _| {
                writes += 1;
                Ok(())
            },
        )
        .expect_err("corrupt byte at second site must refuse");
        assert!(matches!(bad_second, DetourError::OtherCode(a) if a == base + 4));
        assert!(!bad_second.is_uncertain_write());
        assert_eq!(writes, 0);

        // 3. Second site pre-write protect failure rolls back first site (expected new -> old) with readback.
        let mem = std::cell::RefCell::new(buf);
        let mut order: Vec<(usize, [u8; 4], [u8; 4])> = Vec::new();
        let rolled = patch_group_with(
            &[
                (0, [0x11, 0x22, 0x33, 0x44], [0xAA, 0xBB, 0xCC, 0xDD]),
                (4, [0x55, 0x66, 0x77, 0x88], [0xEE, 0xFF, 0x01, 0x02]),
            ],
            |off| mem.borrow()[off..off + 4].try_into().unwrap(),
            |off, old, new| {
                order.push((off, *old, *new));
                if off == 4 {
                    return Err(DetourError::Protect(off));
                }
                let mut m = mem.borrow_mut();
                assert_eq!(&m[off..off + 4], old);
                m[off..off + 4].copy_from_slice(new);
                Ok(())
            },
        )
        .expect_err("second site Protect must fail");
        assert!(matches!(rolled, DetourError::Protect(4)));
        assert!(!rolled.is_uncertain_write());
        assert_eq!(*mem.borrow(), buf, "first site must be restored cleanly");
        assert_eq!(order.len(), 3, "write 0, fail 4, undo 0");
        assert_eq!(order[2], (0, [0xAA, 0xBB, 0xCC, 0xDD], [0x11, 0x22, 0x33, 0x44]));

        // 4. Second site post-write restore-protect or flush failure is fatal/uncertain.
        for post_err in [DetourError::RestoreProtect(4), DetourError::Flush(4)] {
            let mem = std::cell::RefCell::new(buf);
            let is_restore = matches!(post_err, DetourError::RestoreProtect(_));
            let err = patch_group_with(
                &[
                    (0, [0x11, 0x22, 0x33, 0x44], [0xAA; 4]),
                    (4, [0x55, 0x66, 0x77, 0x88], [0xBB; 4]),
                ],
                |off| mem.borrow()[off..off + 4].try_into().unwrap(),
                |off, old, new| {
                    let mut m = mem.borrow_mut();
                    assert_eq!(&m[off..off + 4], old);
                    m[off..off + 4].copy_from_slice(new);
                    if off == 4 {
                        Err(if is_restore {
                            DetourError::RestoreProtect(4)
                        } else {
                            DetourError::Flush(4)
                        })
                    } else {
                        Ok(())
                    }
                },
            )
            .expect_err("post-write failure must surface");
            assert!(err.is_uncertain_write());
        }

        // 5. Undo failure (protect/flush/readback failure during rollback) returns RollbackFailed (uncertain).
        let mem = std::cell::RefCell::new(buf);
        let undo_err = patch_group_with(
            &[
                (0, [0x11, 0x22, 0x33, 0x44], [0xAA; 4]),
                (4, [0x55, 0x66, 0x77, 0x88], [0xBB; 4]),
            ],
            |off| mem.borrow()[off..off + 4].try_into().unwrap(),
            |off, old, new| {
                if off == 4 {
                    return Err(DetourError::Protect(4));
                }
                if old == &[0xAA; 4] {
                    return Err(DetourError::Flush(0));
                }
                let mut m = mem.borrow_mut();
                m[off..off + 4].copy_from_slice(new);
                Ok(())
            },
        )
        .expect_err("failed undo must abort");
        assert!(matches!(undo_err, DetourError::RollbackFailed { failed_at: 4, at: 0, .. }));
        assert!(undo_err.is_uncertain_write());

        // 6. Rollback readback mismatch also returns RollbackFailed (uncertain).
        let mem = std::cell::RefCell::new(buf);
        let rb_readback_err = patch_group_with(
            &[
                (0, [0x11, 0x22, 0x33, 0x44], [0xAA; 4]),
                (4, [0x55, 0x66, 0x77, 0x88], [0xBB; 4]),
            ],
            |off| mem.borrow()[off..off + 4].try_into().unwrap(),
            |off, old, new| {
                if off == 4 {
                    return Err(DetourError::Protect(4));
                }
                let mut m = mem.borrow_mut();
                if old == &[0xAA; 4] {
                    // Simulate silent failed write during rollback.
                    return Ok(());
                }
                m[off..off + 4].copy_from_slice(new);
                Ok(())
            },
        )
        .expect_err("unverified rollback readback must abort");
        assert!(matches!(rb_readback_err, DetourError::RollbackFailed { failed_at: 4, at: 0, .. }));
        assert!(rb_readback_err.is_uncertain_write());

        // 7. Single-site patch_with distinguishes pre-write Protect vs post-write RestoreProtect/Flush.
        let mut cell = [0x10u8, 0x20, 0x30, 0x40];
        let ptr = cell.as_mut_ptr() as usize;
        // SAFETY: local array in this stack frame.
        unsafe {
            let e_pre = patch_with(
                ptr,
                &[0x10, 0x20, 0x30, 0x40],
                &[0x90; 4],
                |a, l| std::slice::from_raw_parts(a as *const u8, l),
                |a, _| Err(DetourError::Protect(a)),
                |_, _| panic!("must not write on pre-write protect error"),
                |_, _, _| Ok(()),
                |_, _| Ok(()),
            )
            .unwrap_err();
            assert!(!e_pre.is_uncertain_write());
            assert_eq!(cell, [0x10, 0x20, 0x30, 0x40]);

            let e_restore = patch_with(
                ptr,
                &[0x10, 0x20, 0x30, 0x40],
                &[0x90; 4],
                |a, l| std::slice::from_raw_parts(a as *const u8, l),
                |_, _| Ok(PAGE_EXECUTE_READ),
                |a, b| std::ptr::copy_nonoverlapping(b.as_ptr(), a as *mut u8, b.len()),
                |a, _, _| Err(DetourError::RestoreProtect(a)),
                |_, _| Ok(()),
            )
            .unwrap_err();
            assert!(matches!(e_restore, DetourError::RestoreProtect(a) if a == ptr));
            assert!(e_restore.is_uncertain_write());

            std::ptr::copy_nonoverlapping([0x10u8, 0x20, 0x30, 0x40].as_ptr(), ptr as *mut u8, 4);
            let e_flush = patch_with(
                ptr,
                &[0x10, 0x20, 0x30, 0x40],
                &[0x90; 4],
                |a, l| std::slice::from_raw_parts(a as *const u8, l),
                |_, _| Ok(PAGE_EXECUTE_READ),
                |a, b| std::ptr::copy_nonoverlapping(b.as_ptr(), a as *mut u8, b.len()),
                |_, _, _| Ok(()),
                |a, _| Err(DetourError::Flush(a)),
            )
            .unwrap_err();
            assert!(matches!(e_flush, DetourError::Flush(a) if a == ptr));
            assert!(e_flush.is_uncertain_write());
        }
    }

    #[test]
    fn s4_patch_group_three_sites_propagates_post_write_and_rollback_failures() {
        let mut buf = [0u8; 21];
        let sites: [(usize, [u8; 7], [u8; 7]); 3] = [
            (0, [0x80, 0xBF, 0x98, 0x00, 0x00, 0x00, 0x01], [0x80, 0xBF, 0x98, 0x00, 0x00, 0x00, 0x00]),
            (7, [0x80, 0xBE, 0x98, 0x00, 0x00, 0x00, 0x01], [0x80, 0xBE, 0x98, 0x00, 0x00, 0x00, 0x00]),
            (14, [0x80, 0xBF, 0x98, 0x00, 0x00, 0x00, 0x01], [0x80, 0xBF, 0x98, 0x00, 0x00, 0x00, 0x00]),
        ];
        for &(off, old, _) in &sites {
            buf[off..off + 7].copy_from_slice(&old);
        }

        // 1. Post-write RestoreProtect failure on site 2 returns uncertain error without silent swallow.
        let mem = std::cell::RefCell::new(buf);
        let err = patch_group_with(
            &sites,
            |off| mem.borrow()[off..off + 7].try_into().unwrap(),
            |off, _old, new| {
                mem.borrow_mut()[off..off + 7].copy_from_slice(new);
                if off == 14 {
                    return Err(DetourError::RestoreProtect(off));
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(matches!(err, DetourError::RestoreProtect(14)));
        assert!(err.is_uncertain_write());

        // 2. Pre-write failure on site 2 + rollback failure on site 1 returns RollbackFailed (uncertain).
        let mem = std::cell::RefCell::new(buf);
        let err = patch_group_with(
            &sites,
            |off| mem.borrow()[off..off + 7].try_into().unwrap(),
            |off, old, new| {
                if off == 14 {
                    return Err(DetourError::Protect(14));
                }
                if off == 7 && old == &sites[1].2 {
                    return Err(DetourError::Flush(7));
                }
                mem.borrow_mut()[off..off + 7].copy_from_slice(new);
                Ok(())
            },
        )
        .unwrap_err();
        assert!(matches!(err, DetourError::RollbackFailed { failed_at: 14, at: 7, .. }));
        assert!(err.is_uncertain_write());
    }
}
