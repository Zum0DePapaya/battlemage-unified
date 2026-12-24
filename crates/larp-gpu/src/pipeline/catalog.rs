//! Read-only memory-mapped reader for pipeline catalogs (`created-pipelines.bin`
//! and `created-shaders.bin`), with automatic fallback to buffered `read_to_end`.
//!
//! Keeps a read-only mapping (`PAGE_READONLY` + `FILE_MAP_READ`) alive until
//! parsing completes and retained data is owned, avoiding private commit for
//! catalog buffers. Torn-tail catalogs copy only the valid prefix into owned
//! memory and immediately unmap/close the view, while [`lock_for_truncate`]
//! serializes truncation recovery (`set_len`) against any concurrently held
//! in-process mappings so Windows never fails with `ERROR_USER_MAPPED_FILE`
//! (OS error 1224).

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
#[cfg(windows)]
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Serializes catalog file truncation (`set_len`) against active in-process
/// read-only mappings. Multiple readers hold shared read locks concurrently;
/// torn-tail truncation acquires the exclusive write lock so all active views
/// are unmapped (`UnmapViewOfFile` + `CloseHandle`) before `set_len` runs.
#[cfg(windows)]
static CATALOG_MAP_LOCK: RwLock<()> = RwLock::new(());

/// Exclusive guard held around catalog truncation (`set_len`) so no active
/// read-only mapping in this process can trigger `ERROR_USER_MAPPED_FILE`.
#[cfg(windows)]
pub(crate) struct TruncateGuard(#[allow(dead_code)] RwLockWriteGuard<'static, ()>);

#[cfg(not(windows))]
pub(crate) struct TruncateGuard;

/// Acquires exclusive serialization against all active read-only catalog
/// mappings before truncating a catalog file during torn-tail recovery.
pub(crate) fn lock_for_truncate() -> TruncateGuard {
    #[cfg(windows)]
    {
        TruncateGuard(CATALOG_MAP_LOCK.write().unwrap_or_else(|e| e.into_inner()))
    }
    #[cfg(not(windows))]
    {
        TruncateGuard
    }
}

/// Catalog file bytes (read-only mapped or buffered copy), validated at open.
pub(crate) struct Catalog {
    source: Source,
    valid: usize,
    /// Full file length when opened, before any torn tail was excluded.
    full_len: usize,
    missing: bool,
}

enum Source {
    #[cfg(windows)]
    Mapped(Mapped),
    Owned(Vec<u8>),
}

impl Catalog {
    /// Opens `path` as a read-only mapping (falling back automatically to
    /// buffered `read_to_end` if mapping fails), computing the valid prefix
    /// with `valid_len`. Missing files return an empty missing catalog;
    /// existing 0-byte files return an empty present catalog without calling
    /// `CreateFileMapping`.
    pub(crate) fn open(path: &Path, valid_len: impl Fn(&[u8]) -> u64) -> io::Result<Self> {
        Self::open_with(path, true, valid_len)
    }

    /// Like [`Catalog::open`], with explicit mapping toggle for tests.
    pub(crate) fn open_with(
        path: &Path,
        mmap: bool,
        valid_len: impl Fn(&[u8]) -> u64,
    ) -> io::Result<Self> {
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::missing()),
            Err(error) => return Err(error),
        };
        let len = usize::try_from(file.metadata()?.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "catalog longer than address space"))?;
        if len == 0 {
            return Ok(Self::empty());
        }
        #[cfg(windows)]
        let mut catalog = match mmap.then(|| Self::map(&file, len)).flatten() {
            Some(mapped) => Self {
                source: Source::Mapped(mapped),
                valid: len,
                full_len: len,
                missing: false,
            },
            None => Self::owned(&mut file, len)?,
        };
        #[cfg(not(windows))]
        let mut catalog = {
            let _ = mmap;
            Self::owned(&mut file, len)?
        };
        let whole = usize::try_from(valid_len(catalog.bytes()))
            .unwrap_or(len)
            .min(catalog.source.len());
        if whole < catalog.source.len() {
            // Torn tail: copy only the valid prefix into owned memory and
            // immediately drop the mapping (`UnmapViewOfFile` + `CloseHandle`
            // + read-lock release) so subsequent save recovery can truncate.
            let prefix = catalog.bytes()[..whole].to_vec();
            let old = std::mem::replace(&mut catalog.source, Source::Owned(prefix));
            drop(old);
        }
        catalog.valid = whole;
        Ok(catalog)
    }

    /// An existing 0-byte catalog.
    pub(crate) fn empty() -> Self {
        Self {
            source: Source::Owned(Vec::new()),
            valid: 0,
            full_len: 0,
            missing: false,
        }
    }

    /// A non-existent catalog file.
    fn missing() -> Self {
        Self {
            source: Source::Owned(Vec::new()),
            valid: 0,
            full_len: 0,
            missing: true,
        }
    }

    /// Full file length when opened, before any torn tail was excluded.
    pub(crate) fn full_len(&self) -> u64 {
        self.full_len as u64
    }

    /// Whether the catalog file did not exist on disk.
    pub(crate) fn is_missing(&self) -> bool {
        self.missing
    }

    /// Valid bytes of the catalog, tied to `&self` so no slice outlives the mapping.
    pub(crate) fn bytes(&self) -> &[u8] {
        match &self.source {
            // SAFETY: `view` maps `mapped.len >= self.valid` read-only bytes for
            // the lifetime of `Mapped` (and therefore `&self`).
            #[cfg(windows)]
            Source::Mapped(mapped) => unsafe {
                std::slice::from_raw_parts(mapped.view.Value.cast::<u8>(), self.valid)
            },
            Source::Owned(bytes) => &bytes[..self.valid],
        }
    }

    /// Whether the catalog is currently backed by a read-only memory mapping.
    #[cfg(test)]
    pub(crate) fn mapped(&self) -> bool {
        match &self.source {
            #[cfg(windows)]
            Source::Mapped(_) => true,
            Source::Owned(_) => false,
        }
    }

    fn owned(file: &mut File, len: usize) -> io::Result<Self> {
        let mut bytes = Vec::with_capacity(len);
        file.read_to_end(&mut bytes)?;
        let actual = bytes.len();
        Ok(Self {
            valid: actual,
            full_len: actual,
            missing: false,
            source: Source::Owned(bytes),
        })
    }

    #[cfg(windows)]
    fn map(file: &File, len: usize) -> Option<Mapped> {
        // Non-blocking `try_read()`: if a truncation writer is active or queued
        // (for instance while this thread already holds another catalog's read
        // guard in `created::read_listed`), fall back cleanly to `Self::owned`
        // instead of deadlocking on a recursive read lock under writer-fair
        // Windows SRWLock.
        let read_guard = match CATALOG_MAP_LOCK.try_read() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        // SAFETY: `file` stays open across `Mapped::new`; on error, `read_guard`
        // drops cleanly and the caller falls back to `Self::owned`.
        unsafe { Mapped::new(file, len, read_guard) }.ok()
    }
}

impl Source {
    fn len(&self) -> usize {
        match self {
            #[cfg(windows)]
            Source::Mapped(mapped) => mapped.len,
            Source::Owned(bytes) => bytes.len(),
        }
    }
}

#[cfg(windows)]
struct Mapped {
    mapping: windows_sys::Win32::Foundation::HANDLE,
    view: windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
    // Field drop runs AFTER `Drop::drop(&mut self)`, guaranteeing
    // `UnmapViewOfFile` and `CloseHandle` complete before releasing the read lock.
    _read_guard: RwLockReadGuard<'static, ()>,
}

#[cfg(windows)]
impl Mapped {
    /// # Safety
    /// `file` must stay open for the duration of this call.
    unsafe fn new(
        file: &File,
        len: usize,
        read_guard: RwLockReadGuard<'static, ()>,
    ) -> io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY,
        };
        if len == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot memory-map a 0-byte catalog",
            ));
        }
        let max = u64::try_from(len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "catalog length exceeds u64"))?;
        let mapping = unsafe {
            CreateFileMappingW(
                file.as_raw_handle().cast(),
                std::ptr::null(),
                PAGE_READONLY,
                (max >> 32) as u32,
                max as u32,
                std::ptr::null(),
            )
        };
        if mapping.is_null() {
            return Err(io::Error::last_os_error());
        }
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, len) };
        if view.Value.is_null() {
            let err = io::Error::last_os_error();
            unsafe { CloseHandle(mapping) };
            return Err(err);
        }
        Ok(Self {
            mapping,
            view,
            len,
            _read_guard: read_guard,
        })
    }
}

#[cfg(windows)]
impl Drop for Mapped {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::UnmapViewOfFile;
        // SAFETY: `view` and `mapping` were created by `Mapped::new` and are
        // released once here before `_read_guard` drops.
        unsafe {
            UnmapViewOfFile(self.view);
            CloseHandle(self.mapping);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::sync::{Arc, Barrier, Mutex};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    fn unique_temp_path(label: &str) -> std::path::PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("larp-catalog-{label}-{}-{id}.bin", std::process::id()))
    }

    #[test]
    fn missing_and_empty_catalog_files_do_not_map_and_report_presence() {
        let missing = unique_temp_path("missing");
        let _ = std::fs::remove_file(&missing);
        let c = Catalog::open(&missing, |b| b.len() as u64).unwrap();
        assert!(c.is_missing());
        assert_eq!(c.full_len(), 0);
        assert!(c.bytes().is_empty());
        assert!(!c.mapped());

        let empty = unique_temp_path("empty");
        File::create(&empty).unwrap();
        let c = Catalog::open(&empty, |b| b.len() as u64).unwrap();
        assert!(!c.is_missing(), "existing 0-byte file must not look missing");
        assert_eq!(c.full_len(), 0);
        assert!(c.bytes().is_empty());
        assert!(!c.mapped(), "0-byte file must bypass CreateFileMapping");
        let _ = std::fs::remove_file(&empty);
    }

    #[test]
    fn valid_nonempty_catalog_maps_read_only_and_matches_buffered_fallback() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let path = unique_temp_path("valid");
        let payload: Vec<u8> = (0u8..=255).cycle().take(8192).collect();
        std::fs::write(&path, &payload).unwrap();

        let mapped = Catalog::open_with(&path, true, |b| b.len() as u64).unwrap();
        assert!(!mapped.is_missing());
        assert_eq!(mapped.full_len(), payload.len() as u64);
        assert_eq!(mapped.bytes(), &payload[..]);
        #[cfg(windows)]
        assert!(mapped.mapped());

        let buffered = Catalog::open_with(&path, false, |b| b.len() as u64).unwrap();
        assert!(!buffered.is_missing());
        assert!(!buffered.mapped());
        assert_eq!(buffered.bytes(), mapped.bytes());

        drop(mapped);
        drop(buffered);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn torn_tail_unmaps_and_serializes_truncation_without_user_mapped_file_error() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let path = unique_temp_path("torn");
        let valid_prefix = b"VICPSOS1\x02\x00\x00\x00\x00\x00";
        let mut content = valid_prefix.to_vec();
        content.extend_from_slice(&[0xFF, 0xFF, 0x00, 0x00, 0xAB]); // torn tail
        std::fs::write(&path, &content).unwrap();

        // Opening a torn catalog unmaps immediately and keeps only the owned valid prefix.
        let torn = Catalog::open(&path, |_| valid_prefix.len() as u64).unwrap();
        assert!(!torn.mapped(), "torn catalog must drop mapping and keep owned prefix");
        assert_eq!(torn.full_len(), content.len() as u64);
        assert_eq!(torn.bytes(), valid_prefix);

        // Truncating while `torn` is still alive succeeds with zero ERROR_USER_MAPPED_FILE (1224).
        {
            let _guard = lock_for_truncate();
            let f = OpenOptions::new().write(true).open(&path).unwrap();
            f.set_len(valid_prefix.len() as u64).unwrap();
        }
        assert_eq!(std::fs::metadata(&path).unwrap().len(), valid_prefix.len() as u64);
        drop(torn);

        // Now append torn bytes again and hold a live clean mapping on another thread while
        // truncation acquires `lock_for_truncate`: truncation must wait until the view unmaps
        // and then succeed without ERROR_USER_MAPPED_FILE (1224).
        {
            let mut f = OpenOptions::new().append(true).open(&path).unwrap();
            f.write_all(&[0xDE, 0xAD]).unwrap();
        }
        let path_arc = Arc::new(path.clone());
        let mapped_ready = Arc::new(Barrier::new(2));
        let unmapped = Arc::new(AtomicBool::new(false));
        let reader_path = Arc::clone(&path_arc);
        let reader_barrier = Arc::clone(&mapped_ready);
        let reader_unmapped = Arc::clone(&unmapped);
        let reader = std::thread::spawn(move || {
            let live = Catalog::open(&reader_path, |b| b.len() as u64).unwrap();
            #[cfg(windows)]
            assert!(live.mapped());
            reader_barrier.wait();
            std::thread::sleep(std::time::Duration::from_millis(30));
            reader_unmapped.store(true, Ordering::Release);
            drop(live);
        });

        mapped_ready.wait();
        #[cfg(windows)]
        assert!(
            CATALOG_MAP_LOCK.try_write().is_err(),
            "active read-only catalog mapping must block exclusive truncate lock"
        );
        {
            let _guard = lock_for_truncate();
            assert!(
                unmapped.load(Ordering::Acquire),
                "truncate lock must wait until active catalog mapping drops"
            );
            let f = OpenOptions::new().write(true).open(&path).unwrap();
            f.set_len(valid_prefix.len() as u64).unwrap();
        }
        reader.join().unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), valid_prefix.len() as u64);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn second_catalog_falls_back_to_owned_when_truncate_writer_is_queued() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let path1 = unique_temp_path("reentrant-1");
        let path2 = unique_temp_path("reentrant-2");
        let payload1: Vec<u8> = (0u8..=255).cycle().take(4096).collect();
        let payload2: Vec<u8> = (128u8..=255).cycle().take(4096).collect();
        std::fs::write(&path1, &payload1).unwrap();
        std::fs::write(&path2, &payload2).unwrap();

        let first = Catalog::open(&path1, |b| b.len() as u64).unwrap();
        #[cfg(windows)]
        assert!(first.mapped(), "first catalog should map read-only");

        let writer_ready = Arc::new(Barrier::new(2));
        let writer_acquired = Arc::new(AtomicBool::new(false));
        let wb = Arc::clone(&writer_ready);
        let wa = Arc::clone(&writer_acquired);
        let writer = std::thread::spawn(move || {
            wb.wait();
            let _guard = lock_for_truncate();
            wa.store(true, Ordering::Release);
        });

        writer_ready.wait();
        // Wait until the truncation writer is queued on `CATALOG_MAP_LOCK`
        // (under writer-fair Windows SRWLock, `try_read()` returns WouldBlock).
        #[cfg(windows)]
        {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if matches!(CATALOG_MAP_LOCK.try_read(), Err(std::sync::TryLockError::WouldBlock)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert!(
                matches!(CATALOG_MAP_LOCK.try_read(), Err(std::sync::TryLockError::WouldBlock)),
                "truncation writer must be queued on CATALOG_MAP_LOCK"
            );
        }

        // Opening a second catalog on the same thread while holding `first`
        // must complete immediately via owned fallback instead of deadlocking.
        let second = Catalog::open(&path2, |b| b.len() as u64).unwrap();
        #[cfg(windows)]
        assert!(!second.mapped(), "second catalog must fall back to owned while writer is queued");
        assert_eq!(second.bytes(), &payload2[..]);
        assert!(!writer_acquired.load(Ordering::Acquire), "writer must still wait for first mapping");

        drop(second);
        drop(first);
        writer.join().unwrap();
        assert!(writer_acquired.load(Ordering::Acquire));

        let _ = std::fs::remove_file(&path1);
        let _ = std::fs::remove_file(&path2);
    }
}
