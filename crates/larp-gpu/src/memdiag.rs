//! Once-a-minute process memory, disk-write, paging, and commit-by-owner
//! diagnostics (`#409`), executed off the presenting thread.
//!
//! `crate::shadow::memory_line` dispatches [`schedule`] once a minute via a
//! non-blocking bounded channel (capacity `1`, `try_send`) to a dedicated
//! `larp-memory-report` background thread so presenting and title threads
//! never stall on OS memory queries or mutexes. [`start`] initializes that
//! worker eagerly at startup; callers that omit [`start`] still get the worker
//! lazily on first [`schedule`].

use std::sync::{Mutex, OnceLock, mpsc};

use crate::commit_pressure::{PageFileUsage, SystemPaging};
use crate::host::{AllocatorCommit, ProcessIo, ProcessMemory, TitleMemorySnapshot};

// One-slot bounded channel: diagnostics are best-effort and must never
// back-pressure a presenting thread.
static QUEUE: OnceLock<Option<mpsc::SyncSender<fn()>>> = OnceLock::new();

fn create_queue() -> Option<mpsc::SyncSender<fn()>> {
    let (tx, rx) = mpsc::sync_channel::<fn()>(1);
    match std::thread::Builder::new()
        .name("larp-memory-report".into())
        .spawn(move || {
            for job in rx {
                job();
            }
        }) {
        Ok(_) => Some(tx),
        Err(error) => {
            tracing::warn!(
                "memory report: worker thread could not be started ({error}); memory diagnostics disabled for this run"
            );
            None
        }
    }
}

fn queue(slot: &OnceLock<Option<mpsc::SyncSender<fn()>>>) -> Option<&mpsc::SyncSender<fn()>> {
    slot.get_or_init(create_queue).as_ref()
}

fn schedule_on(slot: &OnceLock<Option<mpsc::SyncSender<fn()>>>, work: fn()) -> bool {
    queue(slot).is_some_and(|tx| tx.try_send(work).is_ok())
}

/// Starts the `larp-memory-report` background worker during app startup.
/// Returns `false` if the OS refused thread creation.
pub(crate) fn start() -> bool {
    queue(&QUEUE).is_some()
}

/// Enqueues a diagnostic job without blocking; drops silently if the 1-slot
/// channel is already full.
pub(crate) fn schedule(work: fn()) {
    let _ = schedule_on(&QUEUE, work);
}

/// Raw disk and paging sample captured at one minute report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PagingSample {
    io: Option<ProcessIo>,
    page_faults: Option<u32>,
    page_file: Option<PageFileUsage>,
    system_paging: Option<SystemPaging>,
}

/// Snapshot of commit owners captured at one minute report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OwnerSnapshot {
    shared_commit: Option<u64>,
    title: Option<TitleMemorySnapshot>,
    allocator: Option<AllocatorCommit>,
    wc_use: Option<[u64; 3]>,
    wc_demand: Option<crate::wcdemand::Snapshot>,
    pager: Option<crate::pager::Snapshot>,
}

fn mib(bytes: u64) -> u64 {
    bytes >> 20
}

fn signed_mib_delta(now: u64, prev: u64) -> i64 {
    (mib(now) as i64).saturating_sub(mib(prev) as i64)
}

fn pages_to_mib(pages: u64, page_size: u64) -> u64 {
    pages.saturating_mul(page_size) >> 20
}

/// Formats process write I/O, pagefile usage (including growable ceiling), and
/// process page-fault counts.
fn format_disk_and_pagefile_line(now: PagingSample, prev: Option<PagingSample>) -> String {
    let io_part = match now.io {
        Some(io) => match prev.and_then(|p| p.io) {
            Some(old) => {
                let d_bytes = io.write_bytes.saturating_sub(old.write_bytes);
                let d_ops = io.write_ops.saturating_sub(old.write_ops);
                format!(
                    "process writes {} MB (+{} MB) in {} ops (+{})",
                    mib(io.write_bytes),
                    mib(d_bytes),
                    io.write_ops,
                    d_ops,
                )
            }
            None => format!(
                "process writes {} MB in {} ops",
                mib(io.write_bytes),
                io.write_ops,
            ),
        },
        None => "process writes not available".to_owned(),
    };
    let faults_part = match now.page_faults {
        Some(faults) => match prev.and_then(|p| p.page_faults) {
            Some(old) => format!(
                "process page faults (all, soft + hard) {faults} (+{})",
                faults.wrapping_sub(old),
            ),
            None => format!("process page faults (all, soft + hard) {faults}"),
        },
        None => "process page faults not available".to_owned(),
    };
    let pagefile_part = match now.page_file {
        Some(pf) if pf.count == 0 => "page file none".to_owned(),
        Some(pf) => {
            let ceiling = pf.growable_ceiling.max(pf.size);
            match prev.and_then(|p| p.page_file).filter(|p| p.count > 0) {
                Some(old) => format!(
                    "page file in use {} of {} MB (ceiling {} MB, {:+} MB)",
                    mib(pf.in_use),
                    mib(pf.size),
                    mib(ceiling),
                    signed_mib_delta(pf.in_use, old.in_use),
                ),
                None => format!(
                    "page file in use {} of {} MB (ceiling {} MB)",
                    mib(pf.in_use),
                    mib(pf.size),
                    mib(ceiling),
                ),
            }
        }
        None => "page file in use not available".to_owned(),
    };
    format!("  disk and paging: {io_part}; {pagefile_part}; {faults_part}")
}

/// Formats system-wide pagefile write and hard-fault read counters and deltas.
fn format_system_paging_line(now: PagingSample, prev: Option<PagingSample>) -> String {
    match now.system_paging {
        Some(sys) => match prev.and_then(|p| p.system_paging) {
            Some(old) => {
                let d = sys.delta_since(old);
                format!(
                    "  system paging: page-file writes {} pages ({} MB, +{} pages / +{} MB in +{} IOs); \
                     hard-fault reads {} pages ({} MB, +{} pages / +{} MB in +{} IOs)",
                    sys.pagefile_write_pages,
                    pages_to_mib(u64::from(sys.pagefile_write_pages), sys.page_size),
                    d.pagefile_write_pages,
                    pages_to_mib(d.pagefile_write_pages, sys.page_size),
                    d.pagefile_write_ios,
                    sys.hard_fault_read_pages,
                    pages_to_mib(u64::from(sys.hard_fault_read_pages), sys.page_size),
                    d.hard_fault_read_pages,
                    pages_to_mib(d.hard_fault_read_pages, sys.page_size),
                    d.hard_fault_read_ios,
                )
            }
            None => format!(
                "  system paging: page-file writes {} pages ({} MB, {} IOs); \
                 hard-fault reads {} pages ({} MB, {} IOs)",
                sys.pagefile_write_pages,
                pages_to_mib(u64::from(sys.pagefile_write_pages), sys.page_size),
                sys.pagefile_write_ios,
                sys.hard_fault_read_pages,
                pages_to_mib(u64::from(sys.hard_fault_read_pages), sys.page_size),
                sys.hard_fault_read_ios,
            ),
        },
        None => "  system paging: not available".to_owned(),
    }
}

/// Formats per-owner commit breakdown (`shared_commit`, `title xmem`, `mimalloc`).
fn format_commit_owners_line(owners: OwnerSnapshot) -> String {
    let shared = match owners.shared_commit {
        Some(b) => format!("shared commit {} MB", mib(b)),
        None => "shared commit not available".to_owned(),
    };
    let title = match owners.title {
        Some(t) => match (t.tracks_reservations, t.tracked_total) {
            (true, Some(total)) => format!(
                "title memory (xmem) {} MB (heap {} MB, physical pages {} MB)",
                mib(total),
                mib(t.heap),
                mib(t.physical),
            ),
            (true, None) => format!(
                "title memory (xmem) total not available (LARP_TITLE_MEMORY=title, no complete walk of the \
                 reservations yet; heap {} MB, physical pages {} MB)",
                mib(t.heap),
                mib(t.physical),
            ),
            (false, _) => format!(
                "title memory (xmem) reservations not tracked (LARP_TITLE_MEMORY=process; heap {} MB, physical pages {} MB)",
                mib(t.heap),
                mib(t.physical),
            ),
        },
        None => "title memory (xmem) not available".to_owned(),
    };
    let alloc = match owners.allocator {
        Some(a) => format!(
            "rust allocator (mimalloc) {} MB committed ({} MB reserved)",
            mib(a.committed),
            mib(a.reserved),
        ),
        None => "rust allocator (mimalloc) not available".to_owned(),
    };
    format!("  commit by owner: {shared}; {title}; {alloc}")
}

/// Formats the write-combined heap and streamed arena commit breakdown.
fn format_heaps_and_arena_line(owners: OwnerSnapshot) -> String {
    let wc = match (owners.wc_demand, owners.wc_use) {
        (Some(d), Some([used, size, _])) => {
            let reserved = if size > 0 { size } else { d.reserved };
            let refused = if d.refused > 0 {
                format!(", {} refused", d.refused)
            } else {
                String::new()
            };
            Some(format!(
                "write-combined heap reserved {} MB, handed out {} MB, committed credit {} MB (peak {} MB), {} fault pages{refused}",
                mib(reserved),
                mib(used),
                mib(d.committed_credit),
                mib(d.peak_credit),
                d.fault_pages,
            ))
        }
        (Some(d), None) => {
            let refused = if d.refused > 0 {
                format!(", {} refused", d.refused)
            } else {
                String::new()
            };
            Some(format!(
                "write-combined heap reserved {} MB, committed credit {} MB (peak {} MB), {} fault pages{refused}",
                mib(d.reserved),
                mib(d.committed_credit),
                mib(d.peak_credit),
                d.fault_pages,
            ))
        }
        (None, Some([used, size, _])) if size > 0 => Some(format!(
            "write-combined heap reserved {} MB (committed whole), handed out {} MB",
            mib(size),
            mib(used),
        )),
        _ => None,
    };
    let arena = owners.pager.map(|p| {
        format!(
            "streamed arena committed {} MB, handed out {} MB, warm pool {} MB, resting {} blocks ({} MB); \
             placed-texture pages decommitted {} MB now ({} MB ever, {} MB recommitted, {} faults)",
            mib(p.committed),
            mib(p.handed_out),
            mib(p.warm_pool),
            p.resting_blocks,
            mib(p.resting_bytes),
            mib(p.placed_decommitted_now),
            mib(p.placed_decommitted_ever),
            mib(p.placed_recommitted),
            p.placed_faults,
        )
    });
    let wc = wc.unwrap_or_else(|| "write-combined heap not available".to_owned());
    let arena = arena.unwrap_or_else(|| "streamed arena not open".to_owned());
    format!("  heaps and arena: {wc}; {arena}")
}

/// Logs the disk/paging and commit-by-owner lines on the `larp-memory-report`
/// worker thread right after `shadow::emit_memory_line`.
pub(crate) fn log_after_memory_line(mem: ProcessMemory) {
    static LAST: Mutex<Option<PagingSample>> = Mutex::new(None);
    let sample = PagingSample {
        io: crate::host::process_io(),
        page_faults: mem.page_faults,
        page_file: crate::commit_pressure::page_file_usage(),
        system_paging: crate::commit_pressure::system_paging(),
    };
    let prev = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        last.replace(sample)
    };
    tracing::info!("{}", format_disk_and_pagefile_line(sample, prev));
    tracing::info!("{}", format_system_paging_line(sample, prev));

    let owners = OwnerSnapshot {
        shared_commit: mem.shared_commit,
        title: crate::host::title_memory(),
        allocator: crate::host::allocator_commit(),
        wc_use: crate::hostmem::title_wc_heap_use(),
        wc_demand: crate::wcdemand::snapshot(),
        pager: crate::pager::snapshot(),
    };
    tracing::info!("{}", format_commit_owners_line(owners));
    tracing::info!("{}", format_heaps_and_arena_line(owners));
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    const MIB: u64 = 1 << 20;

    #[test]
    fn report_worker_start_is_idempotent() {
        assert!(super::start());
        assert!(super::start());
    }

    #[test]
    fn schedule_without_start_makes_worker_once() {
        static RAN: AtomicUsize = AtomicUsize::new(0);
        fn tick() {
            RAN.fetch_add(1, Ordering::SeqCst);
        }
        let wait_for = |n: usize| {
            let until = Instant::now() + Duration::from_secs(10);
            while RAN.load(Ordering::SeqCst) < n && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            RAN.load(Ordering::SeqCst)
        };
        let slot = OnceLock::new();
        assert!(schedule_on(&slot, tick));
        assert_eq!(wait_for(1), 1);
        let first: *const _ = queue(&slot).expect("worker started");
        assert!(std::ptr::eq(queue(&slot).unwrap(), first));
        assert!(schedule_on(&slot, tick));
        assert_eq!(wait_for(2), 2);
    }

    #[test]
    fn bounded_channel_drops_when_full_without_blocking() {
        static ENTERED: AtomicBool = AtomicBool::new(false);
        static RELEASE: AtomicBool = AtomicBool::new(false);
        static RUNS: AtomicUsize = AtomicUsize::new(0);

        fn hold_worker() {
            ENTERED.store(true, Ordering::SeqCst);
            while !RELEASE.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            RUNS.fetch_add(1, Ordering::SeqCst);
        }
        fn noop() {
            RUNS.fetch_add(1, Ordering::SeqCst);
        }

        let slot = OnceLock::new();
        assert!(schedule_on(&slot, hold_worker));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ENTERED.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(ENTERED.load(Ordering::SeqCst));

        // Slot 1 accepted while worker is busy; next try_send must drop immediately without blocking.
        assert!(schedule_on(&slot, noop));
        let start = Instant::now();
        assert!(!schedule_on(&slot, noop));
        assert!(start.elapsed() < Duration::from_secs(1), "try_send must never block");

        RELEASE.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(5);
        while RUNS.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(RUNS.load(Ordering::SeqCst), 2);
    }

    #[allow(clippy::too_many_arguments)]
    fn sample_paging(
        write_bytes: u64,
        write_ops: u64,
        page_faults: u32,
        pf_in_use: u64,
        pf_size: u64,
        pf_ceiling: u64,
        pf_writes: u32,
        pf_write_ios: u32,
        hard_reads: u32,
        hard_read_ios: u32,
    ) -> PagingSample {
        PagingSample {
            io: Some(ProcessIo { write_bytes, write_ops }),
            page_faults: Some(page_faults),
            page_file: Some(PageFileUsage {
                in_use: pf_in_use,
                size: pf_size,
                growable_ceiling: pf_ceiling,
                count: 1,
            }),
            system_paging: Some(SystemPaging {
                page_size: 4096,
                pagefile_write_pages: pf_writes,
                pagefile_write_ios: pf_write_ios,
                hard_fault_read_pages: hard_reads,
                hard_fault_read_ios: hard_read_ios,
            }),
        }
    }

    #[test]
    fn disk_and_paging_formatting_covers_ceiling_deltas_wraparound_and_empty() {
        let first = sample_paging(
            10 * MIB,
            100,
            u32::MAX - 4,
            256 * MIB,
            4096 * MIB,
            16_384 * MIB,
            u32::MAX - 1,
            10,
            500,
            50,
        );
        let l1 = format_disk_and_pagefile_line(first, None);
        assert!(l1.contains("process writes 10 MB in 100 ops"), "{l1}");
        assert!(l1.contains("page file in use 256 of 4096 MB (ceiling 16384 MB)"), "{l1}");
        assert!(!l1.contains("(+"), "{l1}");

        let second = sample_paging(
            15 * MIB,
            140,
            5,
            240 * MIB,
            4096 * MIB,
            16_384 * MIB,
            254,
            15,
            756,
            70,
        );
        let l2 = format_disk_and_pagefile_line(second, Some(first));
        assert!(l2.contains("process writes 15 MB (+5 MB) in 140 ops (+40)"), "{l2}");
        assert!(
            l2.contains("page file in use 240 of 4096 MB (ceiling 16384 MB, -16 MB)"),
            "{l2}"
        );
        assert!(l2.contains("process page faults (all, soft + hard) 5 (+10)"), "{l2}");

        let s2 = format_system_paging_line(second, Some(first));
        assert!(s2.contains("+256 pages / +1 MB in +5 IOs"), "{s2}");
        assert!(
            s2.contains("hard-fault reads 756 pages (2 MB, +256 pages / +1 MB in +20 IOs)"),
            "{s2}"
        );

        let missing = PagingSample {
            io: None,
            page_faults: None,
            page_file: None,
            system_paging: None,
        };
        let lm = format_disk_and_pagefile_line(missing, Some(second));
        assert!(lm.contains("process writes not available"), "{lm}");
        assert!(lm.contains("page file in use not available"), "{lm}");
        assert!(lm.contains("process page faults not available"), "{lm}");
        assert_eq!(format_system_paging_line(missing, Some(second)), "  system paging: not available");

        let no_pf = PagingSample {
            page_file: Some(PageFileUsage {
                in_use: 0,
                size: 0,
                growable_ceiling: 0,
                count: 0,
            }),
            ..missing
        };
        assert!(format_disk_and_pagefile_line(no_pf, None).contains("page file none"));
    }

    #[test]
    fn per_owner_formatting_is_deterministic_on_populated_and_zero_empty_snapshots() {
        let full = OwnerSnapshot {
            shared_commit: Some(128 * MIB),
            title: Some(TitleMemorySnapshot {
                tracks_reservations: true,
                tracked_total: Some(8192 * MIB),
                heap: 512 * MIB,
                physical: 1024 * MIB,
            }),
            allocator: Some(AllocatorCommit { committed: 640 * MIB, reserved: 1024 * MIB }),
            wc_use: Some([300 * MIB, 2048 * MIB, 64 * MIB]),
            wc_demand: Some(crate::wcdemand::Snapshot {
                reserved: 2048 * MIB,
                committed_credit: 320 * MIB,
                peak_credit: 512 * MIB,
                fault_pages: 7,
                refused: 2,
            }),
            pager: Some(crate::pager::Snapshot {
                committed: 2000 * MIB,
                handed_out: 1800 * MIB,
                warm_pool: 120 * MIB,
                resting_blocks: 3,
                resting_bytes: 12 * MIB,
                placed_decommitted_now: 400 * MIB,
                placed_decommitted_ever: 900 * MIB,
                placed_recommitted: 50 * MIB,
                placed_faults: 4,
            }),
        };
        let c1 = format_commit_owners_line(full);
        assert!(c1.contains("shared commit 128 MB"), "{c1}");
        assert!(c1.contains("title memory (xmem) 8192 MB (heap 512 MB, physical pages 1024 MB)"), "{c1}");
        assert!(c1.contains("rust allocator (mimalloc) 640 MB committed (1024 MB reserved)"), "{c1}");
        let h1 = format_heaps_and_arena_line(full);
        assert!(
            h1.contains("write-combined heap reserved 2048 MB, handed out 300 MB, committed credit 320 MB (peak 512 MB), 7 fault pages, 2 refused"),
            "{h1}"
        );
        assert!(
            h1.contains("streamed arena committed 2000 MB, handed out 1800 MB, warm pool 120 MB, resting 3 blocks (12 MB)"),
            "{h1}"
        );

        let empty = OwnerSnapshot {
            shared_commit: None,
            title: None,
            allocator: None,
            wc_use: None,
            wc_demand: None,
            pager: None,
        };
        assert_eq!(
            format_commit_owners_line(empty),
            "  commit by owner: shared commit not available; title memory (xmem) not available; rust allocator (mimalloc) not available"
        );
        assert_eq!(
            format_heaps_and_arena_line(empty),
            "  heaps and arena: write-combined heap not available; streamed arena not open"
        );

        let zeros = OwnerSnapshot {
            shared_commit: Some(0),
            title: Some(TitleMemorySnapshot {
                tracks_reservations: false,
                tracked_total: None,
                heap: 0,
                physical: 0,
            }),
            allocator: Some(AllocatorCommit { committed: 0, reserved: 0 }),
            wc_use: Some([0, 0, 0]),
            wc_demand: Some(crate::wcdemand::Snapshot {
                reserved: 0,
                committed_credit: 0,
                peak_credit: 0,
                fault_pages: 0,
                refused: 0,
            }),
            pager: Some(crate::pager::Snapshot {
                committed: 0,
                handed_out: 0,
                warm_pool: 0,
                resting_blocks: 0,
                resting_bytes: 0,
                placed_decommitted_now: 0,
                placed_decommitted_ever: 0,
                placed_recommitted: 0,
                placed_faults: 0,
            }),
        };
        let cz = format_commit_owners_line(zeros);
        let hz = format_heaps_and_arena_line(zeros);
        assert!(cz.contains("shared commit 0 MB"), "{cz}");
        assert!(cz.contains("rust allocator (mimalloc) 0 MB committed (0 MB reserved)"), "{cz}");
        assert!(hz.contains("write-combined heap reserved 0 MB, handed out 0 MB, committed credit 0 MB"), "{hz}");
        assert!(hz.contains("streamed arena committed 0 MB, handed out 0 MB, warm pool 0 MB, resting 0 blocks (0 MB)"), "{hz}");
    }
}
