//! Process-local DLL search hardening for the launcher executable.
//!
//! Game mod proxies (`winmm.dll`, `dxgi.dll`, `d3d12.dll`, `version.dll`) can sit
//! beside the launcher. `build.rs` sets `/DEPENDENTLOADFLAG:0x800` for static imports
//! before `main`; [`restrict`] calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`
//! as the very first call in `main` for subsequent runtime `LoadLibrary` calls.
//! Both protections are process-local and are NOT inherited by `larp.exe`.

#[cfg(windows)]
pub(crate) fn restrict() {
    use windows::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
    };
    // SAFETY: Process-local Win32 setting (unlike SetDllDirectoryW, not inherited by children).
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

#[cfg(not(windows))]
pub(crate) fn restrict() {}

/// Reads `IMAGE_LOAD_CONFIG_DIRECTORY{32,64}::DependentLoadFlags` from a PE binary image.
/// Returns `None` if the bytes are not a valid PE or contain no load-config directory large
/// enough to hold `DependentLoadFlags`.
#[cfg(any(test, windows))]
pub(crate) fn read_pe_dependent_load_flags(pe: &[u8]) -> Option<u16> {
    let read_u16 = |off: usize| -> Option<u16> {
        let b: [u8; 2] = pe.get(off..off + 2)?.try_into().ok()?;
        Some(u16::from_le_bytes(b))
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let b: [u8; 4] = pe.get(off..off + 4)?.try_into().ok()?;
        Some(u32::from_le_bytes(b))
    };

    if pe.get(0..2) != Some(b"MZ") {
        return None;
    }
    let pe_off = read_u32(0x3C)? as usize;
    if pe.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
        return None;
    }
    let coff = pe_off + 4;
    let num_sections = read_u16(coff + 2)? as usize;
    let opt_size = read_u16(coff + 16)? as usize;
    let opt = coff + 20;
    let magic = read_u16(opt)?;

    // DataDirectory[10] = IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG
    let (dir_rva_off, dep_flags_field_off) = match magic {
        0x020B => (opt + 112 + 10 * 8, 0x4Eusize), // PE32+ (64-bit)
        0x010B => (opt + 96 + 10 * 8, 0x36usize),  // PE32 (32-bit)
        _ => return None,
    };
    let load_cfg_rva = read_u32(dir_rva_off)?;
    if load_cfg_rva == 0 {
        return None;
    }

    // Translate RVA -> raw file offset using section headers.
    let sec_table = opt + opt_size;
    let mut file_off = None;
    for i in 0..num_sections {
        let sh = sec_table + i * 40;
        let virt_size = read_u32(sh + 8)?;
        let virt_addr = read_u32(sh + 12)?;
        let raw_size = read_u32(sh + 16)?;
        let raw_ptr = read_u32(sh + 20)?;
        let span = virt_size.max(raw_size);
        if load_cfg_rva >= virt_addr && load_cfg_rva < virt_addr.saturating_add(span) {
            let delta = (load_cfg_rva - virt_addr) as usize;
            file_off = Some((raw_ptr as usize).checked_add(delta)?);
            break;
        }
    }
    let base = file_off?;
    let cfg_size = read_u32(base)? as usize;
    if cfg_size < dep_flags_field_off + 2 {
        return None;
    }
    read_u16(base + dep_flags_field_off)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(windows, target_env = "msvc"))]
    #[test]
    fn binary_has_dependent_load_flag_system32() {
        const LOAD_LIBRARY_SEARCH_SYSTEM32_FLAG: u16 = 0x0800;
        let exe = std::env::current_exe().expect("current_exe");
        let bytes = std::fs::read(&exe).expect("read current_exe PE");
        let flags = read_pe_dependent_load_flags(&bytes)
            .expect("PE load-config directory must contain DependentLoadFlags");
        assert_ne!(
            flags & LOAD_LIBRARY_SEARCH_SYSTEM32_FLAG,
            0,
            "expected /DEPENDENTLOADFLAG:0x800 in PE load config, got 0x{flags:04x}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn restrict_succeeds_without_panicking() {
        restrict();
    }
}
