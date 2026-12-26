//! Retail sun-shadow sharpness hook (`sun_shadow_sharpness`, build 1.0.2.1 only).
//!
//! Two `vmulss xmm0, xmm0, dword ptr [rip+disp32]` sites (`0x0097_FEB0` and
//! `0x0097_EB10`) load the shared sun angular-radius constant at `0x0615_BE20`
//! (`0x3C0E_FA35`). We allocate one process-lifetime aligned page within signed
//! `i32` displacement of both sites, initialize its `AtomicU32` cell to the
//! exact stock bits `0x3C0E_FA35`, and redirect both `vmulss` operands in a
//! single checked transaction (`larp_loader::patch_group`). The shared stock
//! constant is verified read-only and never modified.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use larp_game::hooks::{self, RETAIL_BLAKE3, SunReach};

use crate::clarity::{check_code_range, check_readable_data_range, spans_disjoint};

/// Exact stock `f32` bit pattern at `0x0615_BE20` (`35 FA 0E 3C`).
pub const STOCK_BITS: u32 = 0x3C0E_FA35;

const STATE_NOT_INSTALLED: u8 = 0;
const STATE_ACTIVE: u8 = 1;
const STATE_OTHER_BUILD: u8 = 2;
const STATE_UNAVAILABLE: u8 = 3;

struct SunState {
    requested_bits: u32,
    requested_percent: f64,
    cell: Option<usize>,
}

impl SunState {
    const fn new() -> Self {
        Self {
            requested_bits: STOCK_BITS,
            requested_percent: 100.0,
            cell: None,
        }
    }
}

static STATE: Mutex<SunState> = Mutex::new(SunState::new());
static STATUS: AtomicU8 = AtomicU8::new(STATE_NOT_INSTALLED);

/// Converts a sharpness percentage (`100..=2000`) to its scale factor
/// (`1.0..=20.0`). Invalid, non-finite, or `<= 100` values return `1.0`.
pub fn factor_for_percent(percent: f64) -> f64 {
    if !percent.is_finite() {
        return 1.0;
    }
    let factor = percent / 100.0;
    if !factor.is_finite() || factor <= 1.0 {
        1.0
    } else {
        factor
    }
}

/// Computes the `f32` bit pattern for the sun-radius cell.
/// Default (`100`), invalid, non-finite, and `<= 1.0` factor retain exact stock
/// bits `0x3C0E_FA35`; higher factors divide stock `f32` by factor once.
pub fn bits_for_percent(percent: f64) -> u32 {
    let factor = factor_for_percent(percent);
    if factor <= 1.0 {
        return STOCK_BITS;
    }
    let scaled = f32::from_bits(STOCK_BITS) / (factor as f32);
    if !scaled.is_finite() || scaled <= 0.0 {
        STOCK_BITS
    } else {
        scaled.to_bits()
    }
}

/// Sets the requested sharpness percentage (`None` = default `100%`, exact stock
/// bits). Serialized with cell publication so queued startup changes are
/// applied immediately on publish and live changes update the cell atomically.
pub fn set(percent: Option<f64>) {
    let p = percent.unwrap_or(100.0);
    let bits = bits_for_percent(p);
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.requested_percent = if factor_for_percent(p) <= 1.0 { 100.0 } else { p };
    state.requested_bits = bits;
    if let Some(cell) = state.cell {
        // SAFETY: `cell` is our aligned process-lifetime page allocated via `near_data`.
        let slot = unsafe { &*(cell as *const AtomicU32) };
        slot.store(bits, Ordering::Release);
    }
}

/// Status string for `sun_shadow_sharpness` in the F10 menu.
pub fn status() -> String {
    let st = STATUS.load(Ordering::Acquire);
    let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    status_of(st, state.requested_percent, state.requested_bits).to_owned()
}

fn status_of(state: u8, percent: f64, bits: u32) -> &'static str {
    match state {
        STATE_OTHER_BUILD => "unavailable (build 1.0.2.1 only)",
        STATE_UNAVAILABLE => "unavailable: title bytes or reach check failed",
        STATE_ACTIVE if bits == STOCK_BITS => "",
        STATE_ACTIVE if percent > 100.0 => "active",
        _ => "",
    }
}

/// Computes the two patched 8-byte `vmulss` instructions pointing at `cell`,
/// returning `None` if either signed `disp32` is out of range or site arithmetic
/// overflows.
fn build_redirect_pair(
    sites: &[(usize, [u8; 8]); 2],
    cell: usize,
) -> Option<[(usize, [u8; 8], [u8; 8]); 2]> {
    let mut out = [(0usize, [0u8; 8], [0u8; 8]); 2];
    for (i, &(addr, old)) in sites.iter().enumerate() {
        let next = addr.checked_add(8)?;
        let disp = i32::try_from(cell as i64 - next as i64).ok()?;
        let mut new = old;
        new[4..8].copy_from_slice(&disp.to_le_bytes());
        out[i] = (addr, old, new);
    }
    Some(out)
}

/// Installs the CNF sun-shadow sharpness hook on retail build 1.0.2.1.
///
/// # Safety
/// `base` is the mapped title image of `image_size` bytes and no title thread
/// has started yet.
pub unsafe fn install(blake3_hex: &str, base: usize, image_size: usize) -> Result<(), String> {
    if STATUS.load(Ordering::Acquire) == STATE_ACTIVE {
        return Ok(());
    }
    if !blake3_hex.eq_ignore_ascii_case(RETAIL_BLAKE3) {
        STATUS.store(STATE_OTHER_BUILD, Ordering::Release);
        return Ok(());
    }
    let Some(spec) = hooks::hooks(blake3_hex).and_then(|h| h.sun_reach) else {
        STATUS.store(STATE_OTHER_BUILD, Ordering::Release);
        return Ok(());
    };

    // SAFETY: forwarded from `install`'s contract on the verified retail image.
    match unsafe { install_with_spec(&spec, base, image_size, |near| larp_loader::near_data(near, 4096)) } {
        Ok(Some(cell)) => {
            let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: `cell` is an aligned process-lifetime page initialized before patching.
            let slot = unsafe { &*(cell as *const AtomicU32) };
            slot.store(state.requested_bits, Ordering::Release);
            state.cell = Some(cell);
            drop(state);
            STATUS.store(STATE_ACTIVE, Ordering::Release);
            tracing::info!(
                "sunreach: redirected both VMULSS sites to cell {cell:#x} (stock constant {:#x} untouched)",
                spec.constant_rva
            );
            Ok(())
        }
        Ok(None) => {
            STATUS.store(STATE_UNAVAILABLE, Ordering::Release);
            tracing::warn!("sunreach: left at stock (preflight or reach check refused)");
            Ok(())
        }
        Err(fatal) => {
            STATUS.store(STATE_UNAVAILABLE, Ordering::Release);
            Err(fatal)
        }
    }
}

/// Preflights both VMULSS sites + shared constant, allocates the process-lifetime
/// cell, verifies both signed `disp32` displacements, initializes the cell to
/// `STOCK_BITS`, and patches both sites as one checked transaction.
/// Returns `Ok(Some(cell))` on success, `Ok(None)` on clean pre-write refusal,
/// or `Err` on uncertain post-write failure.
unsafe fn install_with_spec(
    spec: &SunReach,
    base: usize,
    image_size: usize,
    alloc_cell: impl FnOnce(usize) -> Result<usize, larp_loader::DetourError>,
) -> Result<Option<usize>, String> {
    let Some(site0) = check_code_range(base, image_size, spec.sites[0].0, 8) else {
        return Ok(None);
    };
    let Some(site1) = check_code_range(base, image_size, spec.sites[1].0, 8) else {
        return Ok(None);
    };
    let Some(const_addr) = check_readable_data_range(base, image_size, spec.constant_rva, 4, 4) else {
        return Ok(None);
    };
    if !spans_disjoint(&[(site0, 8), (site1, 8), (const_addr, 4)]) {
        return Ok(None);
    }

    // Verify expected bytes and RIP-relative targets before allocating or writing.
    for &(rva, expected) in &spec.sites {
        let addr = base + rva;
        // SAFETY: validated by `check_code_range`.
        let actual = unsafe { std::slice::from_raw_parts(addr as *const u8, 8) };
        if actual != expected || expected[..4] != [0xC5, 0xFA, 0x59, 0x05] {
            return Ok(None);
        }
        let disp = i32::from_le_bytes(expected[4..8].try_into().expect("four bytes")) as isize;
        if (rva + 8).checked_add_signed(disp) != Some(spec.constant_rva) {
            return Ok(None);
        }
    }
    // SAFETY: validated by `check_readable_data_range` with 4-byte alignment.
    let actual_const = unsafe { (const_addr as *const u32).read() };
    if actual_const != spec.constant_bits {
        return Ok(None);
    }

    let Ok(cell) = alloc_cell(site0) else {
        return Ok(None);
    };
    if cell == 0 || cell % std::mem::align_of::<AtomicU32>() != 0 {
        return Ok(None);
    }

    let Some(tx) = build_redirect_pair(
        &[(site0, spec.sites[0].1), (site1, spec.sites[1].1)],
        cell,
    ) else {
        return Ok(None);
    };

    // Initialize cell to exact stock bits before any instruction points at it.
    // SAFETY: `cell` is writable, 4-byte aligned, process-lifetime memory.
    unsafe {
        let slot = &*(cell as *const AtomicU32);
        slot.store(STOCK_BITS, Ordering::Release);
    }

    // Patch both sites as one checked transaction.
    // SAFETY: both sites verified executable and matching `old` before title entry.
    match unsafe { larp_loader::patch_group(&tx) } {
        Ok(()) => Ok(Some(cell)),
        Err(e) if e.is_uncertain_write() => Err(format!(
            "sunreach: fatal post-write failure patching VMULSS sites: {e}"
        )),
        Err(_) => Ok(None),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READONLY, PAGE_READWRITE,
        VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    struct TestImage {
        ptr: *mut u8,
    }

    impl TestImage {
        fn new(size: usize) -> Self {
            // SAFETY: private committed pages for tests.
            let ptr = unsafe {
                VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
            } as *mut u8;
            assert!(!ptr.is_null());
            Self { ptr }
        }

        fn base(&self) -> usize {
            self.ptr as usize
        }

        fn write(&self, off: usize, bytes: &[u8]) {
            // SAFETY: within owned allocation.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr.add(off), bytes.len());
            }
        }

        fn read(&self, off: usize, len: usize) -> Vec<u8> {
            // SAFETY: within owned allocation.
            unsafe { std::slice::from_raw_parts(self.ptr.add(off), len).to_vec() }
        }

        fn protect(&self, off: usize, len: usize, prot: u32) {
            let mut old = 0u32;
            // SAFETY: within owned allocation.
            unsafe {
                assert_ne!(VirtualProtect(self.ptr.add(off) as *const _, len, prot, &mut old), 0);
                assert_ne!(FlushInstructionCache(GetCurrentProcess(), self.ptr.add(off) as *const _, len), 0);
            }
        }
    }

    impl Drop for TestImage {
        fn drop(&mut self) {
            // SAFETY: matching VirtualAlloc.
            unsafe {
                let _ = VirtualFree(self.ptr as *mut _, 0, MEM_RELEASE);
            }
        }
    }

    fn make_vmulss(site_rva: usize, target_rva: usize) -> [u8; 8] {
        let disp = i32::try_from(target_rva as i64 - (site_rva as i64 + 8)).unwrap();
        let mut bytes = [0xC5, 0xFA, 0x59, 0x05, 0, 0, 0, 0];
        bytes[4..8].copy_from_slice(&disp.to_le_bytes());
        bytes
    }

    #[test]
    fn sun_both_displacements_or_neither() {
        // Negative disp32 and positive disp32 both work; out-of-range for either site refuses both.
        let s0 = 0x1_0000_0100usize;
        let s1 = 0x1_0000_0200usize;
        let old0 = [0xC5, 0xFA, 0x59, 0x05, 0, 0, 0, 0];
        let old1 = [0xC5, 0xFA, 0x59, 0x05, 0, 0, 0, 0];

        // Negative displacement (cell below both sites).
        let neg_cell = s0 - 0x400;
        let pair_neg = build_redirect_pair(&[(s0, old0), (s1, old1)], neg_cell).expect("negative disp32 fits");
        let d0 = i32::from_le_bytes(pair_neg[0].2[4..8].try_into().unwrap());
        let d1 = i32::from_le_bytes(pair_neg[1].2[4..8].try_into().unwrap());
        assert!(d0 < 0 && d1 < 0);
        assert_eq!((s0 + 8).wrapping_add_signed(d0 as isize), neg_cell);
        assert_eq!((s1 + 8).wrapping_add_signed(d1 as isize), neg_cell);

        // Out-of-range cell (> i32::MAX away) refuses both.
        let far_cell = s0.wrapping_add(0x9000_0000);
        assert!(build_redirect_pair(&[(s0, old0), (s1, old1)], far_cell).is_none());

        // Real-memory test: 3 pages (page 0: code sites, page 1: read-only shared constant, page 2: cell).
        let img = TestImage::new(0x3000);
        let site0_rva = 0x100;
        let site1_rva = 0x200;
        let const_rva = 0x1040;
        let cell_rva = 0x2000;

        let insn0 = make_vmulss(site0_rva, const_rva);
        let insn1 = make_vmulss(site1_rva, const_rva);
        img.write(site0_rva, &insn0);
        img.write(site1_rva, &insn1);
        img.write(const_rva, &STOCK_BITS.to_le_bytes());
        img.protect(0, 0x1000, PAGE_EXECUTE_READ);
        img.protect(0x1000, 0x1000, PAGE_READONLY);

        let spec = SunReach {
            sites: [(site0_rva, insn0), (site1_rva, insn1)],
            constant_rva: const_rva,
            constant_bits: STOCK_BITS,
        };

        // 1. Corrupt byte at site 1 -> neither site is patched.
        let mut bad_spec = spec;
        bad_spec.sites[1].1[7] ^= 0x01;
        // SAFETY: owned test image pages.
        let res = unsafe { install_with_spec(&bad_spec, img.base(), 0x2000, |_| Ok(img.base() + cell_rva)) }.unwrap();
        assert!(res.is_none());
        assert_eq!(img.read(site0_rva, 8), insn0);
        assert_eq!(img.read(site1_rva, 8), insn1);

        // 2. Out-of-range cell -> neither site is patched.
        // SAFETY: owned test image pages.
        let res = unsafe {
            install_with_spec(&spec, img.base(), 0x2000, |_| Ok(img.base().wrapping_add(0x9000_0000)))
        }
        .unwrap();
        assert!(res.is_none());
        assert_eq!(img.read(site0_rva, 8), insn0);
        assert_eq!(img.read(site1_rva, 8), insn1);

        // 3. Valid cell -> both sites patched atomically, shared read-only constant untouched.
        // SAFETY: owned test image pages.
        let cell = unsafe {
            install_with_spec(&spec, img.base(), 0x2000, |_| Ok(img.base() + cell_rva))
        }
        .unwrap()
        .expect("both sites must patch");
        assert_eq!(cell, img.base() + cell_rva);
        for &(rva, _) in &spec.sites {
            let patched = img.read(rva, 8);
            assert_eq!(&patched[..4], &[0xC5, 0xFA, 0x59, 0x05]);
            let disp = i32::from_le_bytes(patched[4..8].try_into().unwrap()) as isize;
            assert_eq!((img.base() + rva + 8).wrapping_add_signed(disp), cell);
        }
        // Shared constant remains exact stock bits and read-only page was never mutated.
        assert_eq!(img.read(const_rva, 4), STOCK_BITS.to_le_bytes());
        // Cell initialized to exact stock bits.
        // SAFETY: aligned cell inside owned allocation.
        assert_eq!(unsafe { (*(cell as *const AtomicU32)).load(Ordering::Acquire) }, STOCK_BITS);
    }

    #[test]
    fn sun_stock_bits_and_queued_change() {
        // All 9 choices map to exact factors; default/invalid/nonfinite/<=1 retain exact STOCK_BITS.
        let cases = [
            (100.0, 1.0),
            (150.0, 1.5),
            (200.0, 2.0),
            (300.0, 3.0),
            (400.0, 4.0),
            (500.0, 5.0),
            (700.0, 7.0),
            (1000.0, 10.0),
            (2000.0, 20.0),
        ];
        for (pct, factor) in cases {
            assert!((factor_for_percent(pct) - factor).abs() < 1e-12);
            let bits = bits_for_percent(pct);
            if factor <= 1.0 {
                assert_eq!(bits, STOCK_BITS);
            } else {
                let expected = (f32::from_bits(STOCK_BITS) / (factor as f32)).to_bits();
                assert_eq!(bits, expected);
                assert_ne!(bits, STOCK_BITS);
            }
        }
        for bad in [0.0, -100.0, 50.0, 99.9, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(bits_for_percent(bad), STOCK_BITS, "bad input {bad:?} must retain stock bits");
        }

        // Verify queued pre-publish change syncs on publish and live updates write cell.
        let cell_slot = AtomicU32::new(STOCK_BITS);
        let cell_addr = (&cell_slot as *const AtomicU32) as usize;
        let saved = {
            let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
            let prev = (st.requested_bits, st.requested_percent, st.cell);
            st.cell = None;
            prev
        };

        // Queue 400% before cell publication.
        set(Some(400.0));
        assert_eq!(cell_slot.load(Ordering::Acquire), STOCK_BITS);

        // Publish cell and sync queued request.
        {
            let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
            cell_slot.store(st.requested_bits, Ordering::Release);
            st.cell = Some(cell_addr);
        }
        assert_eq!(cell_slot.load(Ordering::Acquire), bits_for_percent(400.0));

        // Live update to 1000% updates cell immediately; None restores exact stock bits.
        set(Some(1000.0));
        assert_eq!(cell_slot.load(Ordering::Acquire), bits_for_percent(1000.0));
        set(None);
        assert_eq!(cell_slot.load(Ordering::Acquire), STOCK_BITS);

        // Restore global state.
        {
            let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
            st.requested_bits = saved.0;
            st.requested_percent = saved.1;
            st.cell = saved.2;
        }
    }
}
