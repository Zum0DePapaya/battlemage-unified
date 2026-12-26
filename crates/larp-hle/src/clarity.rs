//! Retail clarity hooks (build 1.0.2.1 only):
//! - Depth of Field (`depth_of_field`, default `on`, `When::Start`): when off,
//!   replaces `mov [rsi+1B8h], eax` (`0x0574_5131`, 6 bytes) with a 6-byte NOP.
//! - Heat Haze (`heat_haze`, default `on`, `When::Now`): detours the heat-haze
//!   predicate (`0x00AA_1290`, `extern "win64" fn(*const u8) -> u8`) and latches
//!   requested -> effective at the render thread's frame boundary.
//! - Underwater Glass (automatic retail fix, no toggle): patches the pass/flag
//!   test at `0x0020_5046` (8 bytes) after verifying the immediately following
//!   `je 0x0020_533E` instruction and its branch destination.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use larp_game::hooks::{self, Clarity, RETAIL_BLAKE3};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY,
    PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
};

const STATE_NOT_INSTALLED: u8 = 0;
const STATE_ACTIVE: u8 = 1;
const STATE_STOCK: u8 = 2;
const STATE_OTHER_BUILD: u8 = 3;
const STATE_UNAVAILABLE: u8 = 4;

static DOF_REQUESTED: AtomicBool = AtomicBool::new(true);
static DOF_FROZEN_ON: AtomicBool = AtomicBool::new(true);
static DOF_FROZEN_SET: AtomicBool = AtomicBool::new(false);
static DOF_STATE: AtomicU8 = AtomicU8::new(STATE_NOT_INSTALLED);

static HAZE_REQUESTED: AtomicBool = AtomicBool::new(true);
static HAZE_EFFECTIVE: AtomicBool = AtomicBool::new(true);
static HAZE_LIVE: AtomicBool = AtomicBool::new(false);
static HAZE_FRAME_HOOKED: AtomicBool = AtomicBool::new(false);
static HAZE_ORIG: AtomicUsize = AtomicUsize::new(0);
static HAZE_STATE: AtomicU8 = AtomicU8::new(STATE_NOT_INSTALLED);

static GLASS_STATE: AtomicU8 = AtomicU8::new(STATE_NOT_INSTALLED);

/// Validates that `[rva, rva + len)` lies within `[0, image_size)`, does not
/// overflow `base + rva + len`, and is committed with executable protection.
pub(crate) fn check_code_range(base: usize, image_size: usize, rva: usize, len: usize) -> Option<usize> {
    check_mapped_range(base, image_size, rva, len, 1, is_exec_protect)
}

/// Validates that `[rva, rva + len)` lies within `[0, image_size)`, is aligned
/// to `align`, and is committed with readable protection.
pub(crate) fn check_readable_data_range(
    base: usize,
    image_size: usize,
    rva: usize,
    len: usize,
    align: usize,
) -> Option<usize> {
    check_mapped_range(base, image_size, rva, len, align, is_read_protect)
}

/// Validates that `[rva, rva + len)` lies within `[0, image_size)`, is aligned
/// to `align`, and is committed with writable protection.
pub(crate) fn check_writable_data_range(
    base: usize,
    image_size: usize,
    rva: usize,
    len: usize,
    align: usize,
) -> Option<usize> {
    check_mapped_range(base, image_size, rva, len, align, is_write_protect)
}

/// Returns `true` if every `(start, len)` span is non-empty, does not overflow,
/// and is pairwise disjoint from all other spans.
pub(crate) fn spans_disjoint(spans: &[(usize, usize)]) -> bool {
    for i in 0..spans.len() {
        let (a_start, a_len) = spans[i];
        let Some(a_end) = a_start.checked_add(a_len) else {
            return false;
        };
        if a_len == 0 {
            return false;
        }
        for &(b_start, b_len) in &spans[i + 1..] {
            let Some(b_end) = b_start.checked_add(b_len) else {
                return false;
            };
            if b_len == 0 {
                return false;
            }
            if a_start < b_end && b_start < a_end {
                return false;
            }
        }
    }
    true
}

fn is_exec_protect(prot: u32) -> bool {
    if (prot & (PAGE_GUARD | PAGE_NOACCESS)) != 0 {
        return false;
    }
    let base = prot & 0xFF;
    matches!(
        base,
        PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY
    )
}

fn is_read_protect(prot: u32) -> bool {
    if (prot & (PAGE_GUARD | PAGE_NOACCESS)) != 0 {
        return false;
    }
    let base = prot & 0xFF;
    matches!(
        base,
        PAGE_READONLY
            | PAGE_READWRITE
            | PAGE_WRITECOPY
            | PAGE_EXECUTE_READ
            | PAGE_EXECUTE_READWRITE
            | PAGE_EXECUTE_WRITECOPY
    )
}

fn is_write_protect(prot: u32) -> bool {
    if (prot & (PAGE_GUARD | PAGE_NOACCESS)) != 0 {
        return false;
    }
    let base = prot & 0xFF;
    matches!(
        base,
        PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY
    )
}

fn check_mapped_range(
    base: usize,
    image_size: usize,
    rva: usize,
    len: usize,
    align: usize,
    prot_ok: fn(u32) -> bool,
) -> Option<usize> {
    if base == 0 || len == 0 || align == 0 {
        return None;
    }
    let rva_end = rva.checked_add(len)?;
    if rva_end > image_size {
        return None;
    }
    let start = base.checked_add(rva)?;
    let end = start.checked_add(len)?;
    if start % align != 0 {
        return None;
    }

    let mut cur = start;
    while cur < end {
        let mut mbi = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::zeroed();
        // SAFETY: querying our own process virtual memory region at `cur`.
        let ret = unsafe {
            VirtualQuery(
                cur as *const _,
                mbi.as_mut_ptr(),
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if ret == 0 {
            return None;
        }
        // SAFETY: `VirtualQuery` succeeded and filled `mbi`.
        let info = unsafe { mbi.assume_init() };
        if info.State != MEM_COMMIT || !prot_ok(info.Protect) || info.RegionSize == 0 {
            return None;
        }
        let region_end = (info.BaseAddress as usize).checked_add(info.RegionSize)?;
        if region_end <= cur {
            return None;
        }
        cur = region_end.min(end);
    }
    Some(start)
}

/// Sets the requested Depth of Field state (`true` = stock on, `false` = off).
/// Start-only: once [`install`] freezes the startup pick, later calls never
/// mutate the running state.
pub fn set_depth_of_field(on: bool) {
    DOF_REQUESTED.store(on, Ordering::Release);
}

/// Whether Depth of Field was requested on at startup (or before install).
pub fn depth_of_field_on() -> bool {
    if DOF_FROZEN_SET.load(Ordering::Acquire) {
        DOF_FROZEN_ON.load(Ordering::Acquire)
    } else {
        DOF_REQUESTED.load(Ordering::Acquire)
    }
}

/// Status string for Depth of Field in the F10 menu.
pub fn depth_of_field_status() -> String {
    dof_status_of(
        DOF_STATE.load(Ordering::Acquire),
        DOF_FROZEN_SET.load(Ordering::Acquire),
        DOF_FROZEN_ON.load(Ordering::Acquire),
        DOF_REQUESTED.load(Ordering::Acquire),
    )
    .to_owned()
}

fn dof_status_of(state: u8, frozen_set: bool, frozen_on: bool, requested_on: bool) -> &'static str {
    match state {
        STATE_OTHER_BUILD => "unavailable (build 1.0.2.1 only)",
        STATE_UNAVAILABLE => "unavailable: title bytes did not match",
        STATE_ACTIVE => {
            if frozen_set && requested_on != frozen_on {
                "off (pending restart)"
            } else {
                "active (depth of field disabled)"
            }
        }
        STATE_STOCK => {
            if frozen_set && requested_on != frozen_on {
                "on (pending restart)"
            } else {
                ""
            }
        }
        _ => "",
    }
}

/// Sets the requested Heat Haze state (`true` = stock on, `false` = off).
/// Latched into the detour's effective flag at [`frame_begins`].
pub fn set_heat_haze(on: bool) {
    HAZE_REQUESTED.store(on, Ordering::Release);
}

/// Records that `frame_post_frame_token` is hooked so live frame-boundary
/// latching for Heat Haze is available.
pub fn render_thread_hooked() {
    HAZE_FRAME_HOOKED.store(true, Ordering::Release);
}

/// Called once per frame on the render thread after `render_frame_begins`.
/// Latches requested -> effective at a common frame boundary.
pub fn frame_begins() {
    if HAZE_LIVE.load(Ordering::Acquire) {
        HAZE_EFFECTIVE.store(HAZE_REQUESTED.load(Ordering::Acquire), Ordering::Release);
    }
}

/// Status string for Heat Haze in the F10 menu.
pub fn heat_haze_status() -> String {
    haze_status_of(
        HAZE_STATE.load(Ordering::Acquire),
        HAZE_LIVE.load(Ordering::Acquire),
        HAZE_EFFECTIVE.load(Ordering::Acquire),
    )
    .to_owned()
}

fn haze_status_of(state: u8, live: bool, effective_on: bool) -> &'static str {
    match state {
        STATE_OTHER_BUILD => "unavailable (build 1.0.2.1 only)",
        STATE_UNAVAILABLE => "unavailable: title bytes did not match",
        STATE_ACTIVE if !live => {
            if effective_on {
                "on (startup only; frame boundary hook unavailable)"
            } else {
                "off (startup only; frame boundary hook unavailable)"
            }
        }
        STATE_ACTIVE => {
            if effective_on {
                "on"
            } else {
                "off (active)"
            }
        }
        _ => "",
    }
}

extern "win64" fn heat_haze_detour(view: *const u8) -> u8 {
    if !HAZE_EFFECTIVE.load(Ordering::Acquire) {
        return 0;
    }
    let orig = HAZE_ORIG.load(Ordering::Acquire);
    if orig == 0 {
        return 0;
    }
    // SAFETY: `orig` was Release-published by `larp_loader::detour` for the
    // title's `extern "win64" fn(*const u8) -> u8` predicate.
    let f: extern "win64" fn(*const u8) -> u8 = unsafe { std::mem::transmute(orig) };
    f(view)
}

/// Installs the retail clarity hooks (DoF off when frozen off, Heat Haze live
/// predicate detour, and automatic Underwater Glass pass/flag correction).
///
/// Pre-write refusals (unknown build, truncated image, unexpected bytes,
/// unwritable pre-check) leave stock code intact, record status, and return
/// `Ok(())`. Uncertain post-write failures (`RestoreProtect` / `Flush` /
/// unverified readback) return `Err` so `apps/larp/src/run.rs` aborts before
/// title entry.
///
/// # Safety
/// `base` is the mapped title image of `image_size` bytes and no title thread
/// has started yet.
pub unsafe fn install(
    blake3_hex: &str,
    base: usize,
    image_size: usize,
    frame_hook_available: bool,
) -> Result<(), String> {
    let requested_dof = DOF_REQUESTED.load(Ordering::Acquire);
    if !DOF_FROZEN_SET.swap(true, Ordering::AcqRel) {
        DOF_FROZEN_ON.store(requested_dof, Ordering::Release);
    }
    let frozen_dof_on = DOF_FROZEN_ON.load(Ordering::Acquire);

    if !blake3_hex.eq_ignore_ascii_case(RETAIL_BLAKE3) {
        DOF_STATE.store(STATE_OTHER_BUILD, Ordering::Release);
        HAZE_STATE.store(STATE_OTHER_BUILD, Ordering::Release);
        GLASS_STATE.store(STATE_OTHER_BUILD, Ordering::Release);
        return Ok(());
    }
    let Some(spec) = hooks::hooks(blake3_hex).and_then(|h| h.clarity) else {
        DOF_STATE.store(STATE_OTHER_BUILD, Ordering::Release);
        HAZE_STATE.store(STATE_OTHER_BUILD, Ordering::Release);
        GLASS_STATE.store(STATE_OTHER_BUILD, Ordering::Release);
        return Ok(());
    };

    // SAFETY: forwarded from `install`'s contract on the verified retail image.
    unsafe {
        install_dof(&spec, base, image_size, frozen_dof_on)?;
        install_heat_haze(
            &spec,
            base,
            image_size,
            frame_hook_available && HAZE_FRAME_HOOKED.load(Ordering::Acquire),
        )?;
        install_glass(&spec, base, image_size)?;
    }
    Ok(())
}

unsafe fn install_dof(
    spec: &Clarity,
    base: usize,
    image_size: usize,
    frozen_on: bool,
) -> Result<(), String> {
    if DOF_STATE.load(Ordering::Acquire) == STATE_ACTIVE {
        return Ok(());
    }
    if frozen_on {
        DOF_STATE.store(STATE_STOCK, Ordering::Release);
        return Ok(());
    }
    // SAFETY: checked below before any read or write.
    match unsafe { apply_dof_patch(spec, base, image_size) } {
        Ok(true) => {
            DOF_STATE.store(STATE_ACTIVE, Ordering::Release);
            tracing::info!(
                "clarity: depth_of_field off (NOPed mode store at title+{:#x})",
                spec.dof_mode_store_rva
            );
            Ok(())
        }
        Ok(false) => {
            DOF_STATE.store(STATE_UNAVAILABLE, Ordering::Release);
            tracing::warn!(
                "clarity: depth_of_field left at stock (preflight refused title+{:#x})",
                spec.dof_mode_store_rva
            );
            Ok(())
        }
        Err(fatal) => {
            DOF_STATE.store(STATE_UNAVAILABLE, Ordering::Release);
            Err(fatal)
        }
    }
}

/// Preflights and patches the single DoF mode store (`0x0574_5131`).
/// Returns `Ok(true)` on verified patch, `Ok(false)` on clean pre-write refusal,
/// or `Err` on uncertain post-write failure.
unsafe fn apply_dof_patch(spec: &Clarity, base: usize, image_size: usize) -> Result<bool, String> {
    let Some(addr) = check_code_range(
        base,
        image_size,
        spec.dof_mode_store_rva,
        spec.dof_mode_store_old.len(),
    ) else {
        return Ok(false);
    };
    // SAFETY: `check_code_range` verified committed readable/executable memory.
    let current = unsafe { std::slice::from_raw_parts(addr as *const u8, spec.dof_mode_store_old.len()) };
    if current != spec.dof_mode_store_old {
        return Ok(false);
    }
    // SAFETY: verified retail code site before title entry.
    match unsafe { larp_loader::patch(addr, &spec.dof_mode_store_old, &spec.dof_mode_store_new) } {
        Ok(()) => {
            // SAFETY: still mapped committed code.
            let after = unsafe {
                std::slice::from_raw_parts(addr as *const u8, spec.dof_mode_store_new.len())
            };
            if after != spec.dof_mode_store_new {
                return Err(format!(
                    "clarity: depth_of_field readback mismatch at title+{:#x}",
                    spec.dof_mode_store_rva
                ));
            }
            Ok(true)
        }
        Err(e) if e.is_uncertain_write() => Err(format!(
            "clarity: fatal post-write failure patching depth_of_field at title+{:#x}: {e}",
            spec.dof_mode_store_rva
        )),
        Err(_) => Ok(false),
    }
}

unsafe fn install_heat_haze(
    spec: &Clarity,
    base: usize,
    image_size: usize,
    live_boundary: bool,
) -> Result<(), String> {
    if HAZE_STATE.load(Ordering::Acquire) == STATE_ACTIVE {
        return Ok(());
    }
    if !spec.heat_haze.rip_relative.is_empty() {
        HAZE_STATE.store(STATE_UNAVAILABLE, Ordering::Release);
        return Ok(());
    }
    let Some(addr) = check_code_range(
        base,
        image_size,
        spec.heat_haze.rva,
        spec.heat_haze.entry.len(),
    ) else {
        HAZE_STATE.store(STATE_UNAVAILABLE, Ordering::Release);
        tracing::warn!(
            "clarity: heat_haze unavailable (range check failed at title+{:#x})",
            spec.heat_haze.rva
        );
        return Ok(());
    };
    // SAFETY: `check_code_range` verified committed readable/executable memory.
    let current = unsafe { std::slice::from_raw_parts(addr as *const u8, spec.heat_haze.entry.len()) };
    if current != spec.heat_haze.entry {
        HAZE_STATE.store(STATE_UNAVAILABLE, Ordering::Release);
        tracing::warn!(
            "clarity: heat_haze unavailable (unexpected prologue at title+{:#x})",
            spec.heat_haze.rva
        );
        return Ok(());
    }
    // Seed effective state from requested before placing the detour.
    HAZE_EFFECTIVE.store(HAZE_REQUESTED.load(Ordering::Acquire), Ordering::Release);
    // SAFETY: verified retail function prologue with empty rip_relative before title entry.
    match unsafe {
        larp_loader::detour(
            addr,
            spec.heat_haze.entry,
            spec.heat_haze.rip_relative,
            heat_haze_detour as *const () as usize,
            &HAZE_ORIG,
        )
    } {
        Ok(()) => {
            HAZE_LIVE.store(live_boundary, Ordering::Release);
            HAZE_STATE.store(STATE_ACTIVE, Ordering::Release);
            tracing::info!(
                "clarity: heat_haze detour placed at title+{:#x} (live_boundary={live_boundary})",
                spec.heat_haze.rva
            );
            Ok(())
        }
        Err(e) if e.is_uncertain_write() => {
            HAZE_STATE.store(STATE_UNAVAILABLE, Ordering::Release);
            Err(format!(
                "clarity: fatal post-write failure detouring heat_haze at title+{:#x}: {e}",
                spec.heat_haze.rva
            ))
        }
        Err(e) => {
            HAZE_STATE.store(STATE_UNAVAILABLE, Ordering::Release);
            tracing::warn!(
                "clarity: heat_haze detour refused at title+{:#x}: {e}",
                spec.heat_haze.rva
            );
            Ok(())
        }
    }
}

unsafe fn install_glass(spec: &Clarity, base: usize, image_size: usize) -> Result<(), String> {
    if GLASS_STATE.load(Ordering::Acquire) == STATE_ACTIVE {
        return Ok(());
    }
    // SAFETY: checked below before any read or write.
    match unsafe { apply_glass_patch(spec, base, image_size) } {
        Ok(true) => {
            GLASS_STATE.store(STATE_ACTIVE, Ordering::Release);
            tracing::info!(
                "clarity: underwater glass pass-flag fix applied at title+{:#x}",
                spec.glass_rva
            );
            Ok(())
        }
        Ok(false) => {
            GLASS_STATE.store(STATE_UNAVAILABLE, Ordering::Release);
            tracing::warn!(
                "clarity: underwater glass fix left out (preflight refused title+{:#x})",
                spec.glass_rva
            );
            Ok(())
        }
        Err(fatal) => {
            GLASS_STATE.store(STATE_UNAVAILABLE, Ordering::Release);
            Err(fatal)
        }
    }
}

/// Validates the 8-byte glass test, the immediately following `je 0x0020_533E`
/// instruction, and its branch target before patching the 8-byte test.
unsafe fn apply_glass_patch(spec: &Clarity, base: usize, image_size: usize) -> Result<bool, String> {
    if spec.glass_je_rva != spec.glass_rva.checked_add(spec.glass_old.len()).unwrap_or(usize::MAX) {
        return Ok(false);
    }
    let Some(patch_addr) = check_code_range(base, image_size, spec.glass_rva, spec.glass_old.len()) else {
        return Ok(false);
    };
    let Some(je_addr) = check_code_range(base, image_size, spec.glass_je_rva, spec.glass_je_bytes.len()) else {
        return Ok(false);
    };
    if check_code_range(base, image_size, spec.glass_je_target, 1).is_none() {
        return Ok(false);
    }
    // SAFETY: both ranges were validated by `check_code_range`.
    let current = unsafe { std::slice::from_raw_parts(patch_addr as *const u8, spec.glass_old.len()) };
    if current != spec.glass_old {
        return Ok(false);
    }
    // SAFETY: validated by `check_code_range`.
    let je_now = unsafe { std::slice::from_raw_parts(je_addr as *const u8, spec.glass_je_bytes.len()) };
    if je_now != spec.glass_je_bytes || je_now[..2] != [0x0F, 0x84] {
        return Ok(false);
    }
    let je_disp = i32::from_le_bytes(je_now[2..6].try_into().expect("four bytes")) as isize;
    if (spec.glass_je_rva + spec.glass_je_bytes.len()).checked_add_signed(je_disp)
        != Some(spec.glass_je_target)
    {
        return Ok(false);
    }
    // SAFETY: verified retail code site before title entry.
    match unsafe { larp_loader::patch(patch_addr, &spec.glass_old, &spec.glass_new) } {
        Ok(()) => {
            // SAFETY: still mapped committed code.
            let after = unsafe { std::slice::from_raw_parts(patch_addr as *const u8, spec.glass_new.len()) };
            if after != spec.glass_new {
                return Err(format!(
                    "clarity: underwater glass readback mismatch at title+{:#x}",
                    spec.glass_rva
                ));
            }
            Ok(true)
        }
        Err(e) if e.is_uncertain_write() => Err(format!(
            "clarity: fatal post-write failure patching underwater glass at title+{:#x}: {e}",
            spec.glass_rva
        )),
        Err(_) => Ok(false),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_RELEASE, MEM_RESERVE, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    struct ExecPage {
        ptr: *mut u8,
        size: usize,
    }

    impl ExecPage {
        fn new(size: usize) -> Self {
            // SAFETY: private committed page for tests.
            let ptr = unsafe {
                VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
            } as *mut u8;
            assert!(!ptr.is_null());
            Self { ptr, size }
        }

        fn write(&self, offset: usize, bytes: &[u8]) {
            assert!(offset + bytes.len() <= self.size);
            // SAFETY: within our owned allocation.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr.add(offset), bytes.len());
            }
        }

        fn make_rx(&self) {
            let mut old = 0u32;
            // SAFETY: our owned allocation.
            unsafe {
                assert_ne!(VirtualProtect(self.ptr as *const _, self.size, PAGE_EXECUTE_READ, &mut old), 0);
                assert_ne!(FlushInstructionCache(GetCurrentProcess(), self.ptr as *const _, self.size), 0);
            }
        }

        fn read(&self, offset: usize, len: usize) -> Vec<u8> {
            assert!(offset + len <= self.size);
            // SAFETY: within our owned allocation.
            unsafe { std::slice::from_raw_parts(self.ptr.add(offset), len).to_vec() }
        }

        fn base(&self) -> usize {
            self.ptr as usize
        }
    }

    impl Drop for ExecPage {
        fn drop(&mut self) {
            // SAFETY: matching VirtualAlloc above.
            unsafe {
                let _ = VirtualFree(self.ptr as *mut _, 0, MEM_RELEASE);
            }
        }
    }

    #[test]
    fn foreign_or_truncated_image_is_untouched() {
        let retail = hooks::hooks(RETAIL_BLAKE3).unwrap().clarity.unwrap();
        // Foreign hash must not touch any bytes even on a tiny buffer.
        let page = ExecPage::new(0x1000);
        page.write(0, &[0xCC; 32]);
        page.make_rx();
        let before = page.read(0, 32);

        // SAFETY: page is a valid mapped region; foreign hash must not read/write RVAs.
        let res = unsafe {
            let spec_local = Clarity {
                dof_mode_store_rva: 0x10,
                glass_rva: 0x20,
                glass_je_rva: 0x28,
                glass_je_target: 0x200,
                ..retail
            };
            // Truncated image size refuses before reading/writing.
            let dof_trunc = apply_dof_patch(&spec_local, page.base(), 0x12).unwrap();
            let glass_trunc = apply_glass_patch(&spec_local, page.base(), 0x2A).unwrap();
            (dof_trunc, glass_trunc)
        };
        assert_eq!(res, (false, false));
        assert_eq!(page.read(0, 32), before);

        // One-byte corruption at DoF store and Glass je bytes refuses cleanly.
        let page2 = ExecPage::new(0x1000);
        let mut bad_dof = retail.dof_mode_store_old;
        bad_dof[5] ^= 0x01;
        page2.write(0x10, &bad_dof);

        page2.write(0x40, &retail.glass_old);
        // Valid je to 0x338 from 0x48: 0x48 + 6 = 0x4E, target = 0x338 -> disp = 0x2EA
        let mut bad_je = [0x0F, 0x84, 0xEA, 0x02, 0x00, 0x00];
        bad_je[2] ^= 0x01;
        page2.write(0x48, &bad_je);
        page2.make_rx();

        let local = Clarity {
            dof_mode_store_rva: 0x10,
            glass_rva: 0x40,
            glass_je_rva: 0x48,
            glass_je_bytes: [0x0F, 0x84, 0xEA, 0x02, 0x00, 0x00],
            glass_je_target: 0x338,
            ..retail
        };
        // SAFETY: owned executable test page.
        unsafe {
            assert!(!apply_dof_patch(&local, page2.base(), 0x1000).unwrap());
            assert!(!apply_glass_patch(&local, page2.base(), 0x1000).unwrap());
        }
        assert_eq!(page2.read(0x10, 6), bad_dof);
        assert_eq!(page2.read(0x40, 8), retail.glass_old);

        // Retail hash mismatch check on top-level `install` (does not dereference base).
        // SAFETY: foreign hash returns immediately before touching `base`.
        assert!(unsafe { install("0000000000000000000000000000000000000000000000000000000000000000", 0x1000, 0x1000, true) }.is_ok());
    }

    #[test]
    fn dof_only_off_nops_one_store() {
        let retail = hooks::hooks(RETAIL_BLAKE3).unwrap().clarity.unwrap();
        let page = ExecPage::new(0x1000);
        // Place sentinel bytes before and after the 6-byte store.
        let sentinel_before = [0x90, 0x90, 0xAA, 0xBB];
        let sentinel_after = [0xCC, 0xDD, 0xEE, 0xFF];
        page.write(0x100 - 4, &sentinel_before);
        page.write(0x100, &retail.dof_mode_store_old);
        page.write(0x106, &sentinel_after);
        page.make_rx();

        let local = Clarity {
            dof_mode_store_rva: 0x100,
            ..retail
        };

        // When frozen ON (stock), nothing is patched.
        assert_eq!(dof_status_of(STATE_STOCK, true, true, true), "");
        assert_eq!(dof_status_of(STATE_STOCK, true, true, false), "on (pending restart)");
        assert_eq!(page.read(0x100, 6), retail.dof_mode_store_old);

        // When frozen OFF, only the 6-byte store becomes the 6-byte NOP.
        // SAFETY: owned RX page with exact expected store bytes.
        assert!(unsafe { apply_dof_patch(&local, page.base(), 0x1000).unwrap() });
        assert_eq!(page.read(0x100 - 4, 4), sentinel_before);
        assert_eq!(page.read(0x100, 6), [0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00]);
        assert_eq!(page.read(0x106, 4), sentinel_after);

        // Re-applying fails cleanly because bytes are already patched.
        // SAFETY: owned RX page.
        assert!(!unsafe { apply_dof_patch(&local, page.base(), 0x1000).unwrap() });
        assert_eq!(dof_status_of(STATE_ACTIVE, true, false, false), "active (depth of field disabled)");
        assert_eq!(dof_status_of(STATE_ACTIVE, true, false, true), "off (pending restart)");
    }

    #[test]
    fn haze_forwards_or_returns_zero_per_frame() {
        // Build a tiny real x64 function with the exact 5-byte prologue
        // `push rsi; sub rsp, 20h` that reads `*(const u8 *)rcx`, adds 1, and returns.
        //   56                 push rsi
        //   48 83 ec 20        sub rsp, 20h
        //   0f b6 01           movzx eax, byte ptr [rcx]
        //   ff c0              inc eax
        //   48 83 c4 20        add rsp, 20h
        //   5e                 pop rsi
        //   c3                 ret
        let code: [u8; 16] = [
            0x56, 0x48, 0x83, 0xEC, 0x20, 0x0F, 0xB6, 0x01, 0xFF, 0xC0, 0x48, 0x83, 0xC4, 0x20,
            0x5E, 0xC3,
        ];
        let page = ExecPage::new(0x1000);
        page.write(0x100, &code);
        page.make_rx();

        let saved_req = HAZE_REQUESTED.load(Ordering::Acquire);
        let saved_eff = HAZE_EFFECTIVE.load(Ordering::Acquire);
        let saved_live = HAZE_LIVE.load(Ordering::Acquire);
        let saved_orig = HAZE_ORIG.load(Ordering::Acquire);

        HAZE_REQUESTED.store(true, Ordering::Release);
        HAZE_EFFECTIVE.store(true, Ordering::Release);
        HAZE_LIVE.store(true, Ordering::Release);
        HAZE_ORIG.store(0, Ordering::Release);

        let target = page.base() + 0x100;
        // SAFETY: `target` is our executable test function matching `extern "win64" fn(*const u8) -> u8`.
        unsafe {
            larp_loader::detour(
                target,
                &code[..5],
                &[],
                heat_haze_detour as *const () as usize,
                &HAZE_ORIG,
            )
            .expect("detour test predicate");
            let pred: extern "win64" fn(*const u8) -> u8 = std::mem::transmute(target);
            let view_val: u8 = 41;

            // Stock on: forwards to original (41 + 1 = 42).
            assert_eq!(pred(&view_val), 42);

            // Request off mid-frame: MUST NOT take effect until `frame_begins()`.
            set_heat_haze(false);
            assert_eq!(pred(&view_val), 42, "mid-frame toggle must wait for frame boundary");

            // Latch at frame boundary: now returns 0.
            frame_begins();
            assert_eq!(pred(&view_val), 0);

            // Request on mid-frame: stays 0 until next `frame_begins()`.
            set_heat_haze(true);
            assert_eq!(pred(&view_val), 0);
            frame_begins();
            assert_eq!(pred(&view_val), 42);
        }

        // Restore static state so other tests see clean defaults.
        HAZE_REQUESTED.store(saved_req, Ordering::Release);
        HAZE_EFFECTIVE.store(saved_eff, Ordering::Release);
        HAZE_LIVE.store(saved_live, Ordering::Release);
        HAZE_ORIG.store(saved_orig, Ordering::Release);
    }

    #[test]
    fn glass_pass_flag_truth_table() {
        let retail = hooks::hooks(RETAIL_BLAKE3).unwrap().clarity.unwrap();

        // Execute both the stock 8-byte sequence and the patched 8-byte sequence
        // as real x64 machine code on Windows and verify ZF for every (pass, dil) pair!
        // Function signature: `extern "win64" fn(pass: u32, dil_flag: u8) -> u8` (returns 1 if ZF=1 else 0).
        // Wrapper:
        //   56                 push rsi
        //   57                 push rdi
        //   89 ce              mov esi, ecx      ; pass -> esi
        //   40 0f b6 fa        movzx edi, dl     ; dil_flag -> edi (dil)
        //   <8 bytes under test>
        //   0f 94 c0           sete al           ; ZF -> al
        //   5f                 pop rdi
        //   5e                 pop rsi
        //   c3                 ret
        let make_harness = |seq: &[u8; 8]| -> Vec<u8> {
            let mut v = vec![0x56, 0x57, 0x89, 0xCE, 0x40, 0x0F, 0xB6, 0xFA];
            v.extend_from_slice(seq);
            v.extend_from_slice(&[0x0F, 0x94, 0xC0, 0x5F, 0x5E, 0xC3]);
            v
        };

        let page = ExecPage::new(0x1000);
        let stock_code = make_harness(&retail.glass_old);
        let patch_code = make_harness(&retail.glass_new);
        page.write(0x00, &stock_code);
        page.write(0x80, &patch_code);

        // Also verify `apply_glass_patch` patches cleanly when `je` matches target.
        page.write(0x200, &retail.glass_old);
        let je_bytes = [0x0F, 0x84, 0xEA, 0x02, 0x00, 0x00];
        page.write(0x208, &je_bytes);
        page.make_rx();

        let local = Clarity {
            glass_rva: 0x200,
            glass_je_rva: 0x208,
            glass_je_bytes: je_bytes,
            glass_je_target: 0x208 + 6 + 0x2EA,
            ..retail
        };
        // SAFETY: owned RX page.
        unsafe {
            assert!(apply_glass_patch(&local, page.base(), 0x1000).unwrap());
            assert_eq!(page.read(0x200, 8), retail.glass_new);

            let run_stock: extern "win64" fn(u32, u8) -> u8 = std::mem::transmute(page.base());
            let run_patch: extern "win64" fn(u32, u8) -> u8 = std::mem::transmute(page.base() + 0x80);

            for pass in [0x0Bu32, 0x0C, 0x0E, 0x2B] {
                for dil in [0u8, 1, 2, 0x80, 0xFF] {
                    let stock_zf = run_stock(pass, dil) != 0;
                    let patch_zf = run_patch(pass, dil) != 0;
                    let expected_stock = pass == 0x0B || pass == 0x2B;
                    let expected_patch = (pass == 0x0B || pass == 0x2B) && dil == 0;
                    assert_eq!(stock_zf, expected_stock, "stock mismatch for pass={pass:#x} dil={dil:#x}");
                    assert_eq!(patch_zf, expected_patch, "patch mismatch for pass={pass:#x} dil={dil:#x}");
                }
            }
        }
    }
}
