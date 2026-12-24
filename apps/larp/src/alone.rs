//! Single-instance OS lock for live title execution.
//!
//! Uses a non-unlinked NTFS `LockFileEx` exclusive lock on `<data_dir>\.larp-run.lock`
//! opened with `FILE_SHARE_READ | FILE_SHARE_WRITE` (deliberately omitting
//! `FILE_SHARE_DELETE`) and `bInheritHandle = FALSE`. Because the lock file is
//! never deleted on exit, concurrent launches cannot race across unlinked inodes,
//! and the OS automatically releases the lock on normal exit or crash.
//!
//! Only acquired for live `larp run --execute` sessions so offline commands
//! (`warm`, `translate`, `zip-logs`, `audit`, `config`, etc.) are never blocked
//! by or blocking gameplay.

use std::path::Path;

use anyhow::{Context, Result};

const LOCK_FILE_NAME: &str = ".larp-run.lock";

#[cfg(windows)]
pub(crate) struct RunLock {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(not(windows))]
pub(crate) struct RunLock {
    _file: std::fs::File,
}

#[cfg(windows)]
// SAFETY: A process-lifetime Win32 file handle held exclusively by the owner until drop.
unsafe impl Send for RunLock {}

#[cfg(windows)]
impl Drop for RunLock {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
        use windows_sys::Win32::System::IO::OVERLAPPED;
        // Release the 1-byte lock range and close the handle WITHOUT unlinking the file.
        let mut overlapped = OVERLAPPED::default();
        // SAFETY: `self.handle` is a valid open handle locked on range [0, 1).
        unsafe {
            let _ = UnlockFileEx(self.handle, 0, 1, 0, &mut overlapped);
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(windows)]
pub(crate) fn acquire(data_dir: &Path) -> Result<RunLock> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        ERROR_LOCK_VIOLATION, GENERIC_READ, GENERIC_WRITE, GetLastError, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE,
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, OPEN_ALWAYS,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("failed to create data directory {}", data_dir.display()))?;
    let path = data_dir.join(LOCK_FILE_NAME);
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();

    // Non-inheritable handle (`bInheritHandle = FALSE`) so child processes cannot keep the lock alive.
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 0,
    };
    // Omit FILE_SHARE_DELETE so another process cannot rename/unlink the lock file while held.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &sa,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let err = std::io::Error::last_os_error();
        anyhow::bail!("cannot open single-instance lock {}: {err}", path.display());
    }

    let mut overlapped = OVERLAPPED::default();
    let locked = unsafe {
        LockFileEx(
            handle,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if locked == 0 {
        let code = unsafe { GetLastError() };
        let err = std::io::Error::from_raw_os_error(code as i32);
        // SAFETY: `handle` is valid and no lock is held on it by this call.
        unsafe {
            let _ = windows_sys::Win32::Foundation::CloseHandle(handle);
        }
        if code == ERROR_LOCK_VIOLATION {
            anyhow::bail!(
                "another larp instance is already running (lock held: {})",
                path.display()
            );
        }
        anyhow::bail!("cannot lock {}: {err}", path.display());
    }

    Ok(RunLock { handle })
}

#[cfg(not(windows))]
pub(crate) fn acquire(data_dir: &Path) -> Result<RunLock> {
    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("failed to create data directory {}", data_dir.display()))?;
    let path = data_dir.join(LOCK_FILE_NAME);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("cannot open single-instance lock {}", path.display()))?;
    Ok(RunLock { _file: file })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("larp-alone-{tag}-{}-{unique}", std::process::id()))
    }

    #[test]
    fn exclusive_lock_blocks_second_instance_and_persists_file_on_drop() {
        let dir = temp_dir("basic");
        let lock_path = dir.join(LOCK_FILE_NAME);

        let first = acquire(&dir).expect("first acquire should succeed");
        assert!(lock_path.is_file(), "lock file must exist");

        let second = acquire(&dir);
        assert!(second.is_err(), "second acquire must fail while first holds lock");
        let msg = second.err().unwrap().to_string();
        assert!(msg.contains("already running"), "unexpected error: {msg}");

        // FILE_SHARE_DELETE is deliberately omitted: unlinking while held must fail.
        assert!(
            std::fs::remove_file(&lock_path).is_err(),
            "lock file must not be deletable while held"
        );

        drop(first);
        // Non-unlinked: file must remain on disk after releasing the lock.
        assert!(lock_path.is_file(), "lock file must not be unlinked on drop");

        // Re-acquiring immediately after drop must succeed.
        let third = acquire(&dir).expect("re-acquire after drop should succeed");
        drop(third);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
