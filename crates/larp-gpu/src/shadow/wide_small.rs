//! Adaptive inline threshold and proportional worker wakeup for
//! [`super::wide`].
//!
//! Each caller provides an estimate of its work ([`Work`]: items and bytes,
//! weighted at 10 us/span + 100 ps/byte):
//! - under the fan-out threshold ([`THRESHOLD_NS`] = 60 us), all jobs run
//!   inline on the calling thread without touching the worker mutex or
//!   condvar;
//! - at or above the threshold, one helper is woken per [`SHARE_NS`] (60 us)
//!   of work, clamped to `[1, min(threads, jobs - 1)]`, avoiding `notify_all`
//!   storms on small parallel shadow scans.
//!
//! Adapted from ref-palmline / victory-bogdy (e8e25f0, GPL-3.0-or-later).

/// Fan-out threshold: below 60 us total work, run inline on the calling thread.
pub(crate) const THRESHOLD_NS: u64 = 60_000;

/// At or above [`THRESHOLD_NS`], wake one helper per 60 us of work.
pub(crate) const SHARE_NS: u64 = 60_000;

/// Per-span/refresh fixed cost: 10 us.
const SPAN_NS: u64 = 10_000;
/// Per-byte refresh cost: 100 ps/byte (10 GB/s).
const SPAN_PS: u64 = 100;
/// Per-piece copy/compare fixed cost: 10 us.
const PIECE_NS: u64 = SPAN_NS;
/// Per-byte copy/compare cost: 100 ps/byte (10 GB/s).
const COPY_PS: u64 = 100;

/// Estimated total work for a [`super::wide`] batch, in nanoseconds summed
/// across threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Work(pub(crate) u64);

fn weigh(count: usize, ns: u64, bytes: usize, ps: u64) -> u64 {
    (count as u64)
        .saturating_mul(ns)
        .saturating_add((bytes as u64).saturating_mul(ps) / 1000)
}

impl Work {
    /// `count` copy refreshes covering `bytes` total bytes.
    pub(crate) fn refreshes(count: usize, bytes: usize) -> Work {
        Work(weigh(count, SPAN_NS, bytes, SPAN_PS))
    }

    /// `count` memory pieces copied or compared, covering `bytes` total bytes.
    pub(crate) fn bytes(count: usize, bytes: usize) -> Work {
        Work(weigh(count, PIECE_NS, bytes, COPY_PS))
    }
}

/// Execution plan for a [`super::wide`] batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Run all jobs inline on the calling thread.
    Here,
    /// Wake this many worker threads; the calling thread helps drain the queue
    /// and waits for completion.
    Wake(usize),
}

/// Decides whether a batch of `jobs` jobs with estimated `work` runs inline or
/// wakes workers out of `threads` available helpers.
pub(crate) fn plan(small: bool, work: Work, jobs: usize, threads: usize) -> Plan {
    if jobs < 2 || threads == 0 {
        return Plan::Here;
    }
    let most = (jobs - 1).min(threads);
    if !small {
        return Plan::Wake(most);
    }
    if work.0 < THRESHOLD_NS {
        Plan::Here
    } else {
        Plan::Wake(((work.0 / SHARE_NS) as usize).clamp(1, most))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Job, wide_with};
    use super::*;
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::ThreadId;
    use std::time::{Duration, Instant};

    fn priced(n: u64) -> Work {
        Work(n * THRESHOLD_NS)
    }

    fn small() -> Work {
        Work(THRESHOLD_NS / 4)
    }

    #[test]
    fn estimate_counts_items_and_bytes_and_scales_workers() {
        let threads = 3;
        let p = |work: Work, jobs: usize| plan(true, work, jobs, threads);
        // 4 small refreshes: 4 * 10 us + 16 KiB * 100 ps = 41.6 us < 60 us -> inline.
        assert_eq!(p(Work::refreshes(4, 4 * 4096), 4), Plan::Here);
        assert_eq!(p(Work::refreshes(5, 5 * 256), 5), Plan::Here);
        // 6 small refreshes: 60 us -> wake 1 worker.
        assert_eq!(p(Work::refreshes(6, 0), 6), Plan::Wake(1));
        // 60 refreshes -> capped at threads.
        assert_eq!(p(Work::refreshes(60, 60 << 12), 60), Plan::Wake(threads));
        // 4 large refreshes (8 MiB): 40 us + 838 us -> wake all available threads.
        assert_eq!(p(Work::refreshes(4, 8 << 20), 4), Plan::Wake(threads));
        // 1 MiB in 2 jobs: 20 us + 104 us = 124 us -> wake 1 (jobs - 1 = 1).
        assert_eq!(p(Work::bytes(2, 1 << 20), 2), Plan::Wake(1));
        // 256 KiB in 2 jobs: 20 us + 26.2 us = 46.2 us < 60 us -> inline.
        assert_eq!(p(Work::bytes(2, 256 << 10), 2), Plan::Here);
        // Proportional scaling.
        assert_eq!(p(priced(1), 100), Plan::Wake(1));
        assert_eq!(p(Work(THRESHOLD_NS + 1), 100), Plan::Wake(1));
        assert_eq!(p(priced(2), 100), Plan::Wake(2));
        assert_eq!(p(priced(1000), 100), Plan::Wake(threads));
        assert_eq!(p(priced(1000), 2), Plan::Wake(1));
        assert_eq!(p(priced(1000), 1), Plan::Here);
        assert_eq!(p(priced(1000), 0), Plan::Here);
        assert_eq!(plan(true, priced(1000), 10, 0), Plan::Here);
        // Disabled mode wakes all helpers up to jobs - 1.
        assert_eq!(plan(false, small(), 9, threads), Plan::Wake(threads));
        assert_eq!(plan(false, small(), 2, threads), Plan::Wake(1));
        assert_eq!(plan(false, priced(1000), 1, threads), Plan::Here);
        // Saturating arithmetic at extremes.
        assert_eq!(p(Work::bytes(usize::MAX, usize::MAX), 100), Plan::Wake(threads));
    }

    fn noting(n: usize) -> (Vec<Job>, Arc<Mutex<Vec<ThreadId>>>) {
        let ran: Arc<Mutex<Vec<ThreadId>>> = Arc::default();
        let jobs = (0..n)
            .map(|_| {
                let ran = ran.clone();
                Box::new(move || ran.lock().unwrap().push(std::thread::current().id())) as Job
            })
            .collect();
        (jobs, ran)
    }

    #[test]
    fn small_work_runs_inline_on_calling_thread() {
        let me = std::thread::current().id();
        let (jobs, ran) = noting(5);
        wide_with(true, small(), jobs);
        let ran = ran.lock().unwrap();
        assert_eq!(ran.len(), 5);
        assert_eq!(ran.iter().collect::<HashSet<_>>(), HashSet::from([&me]));
    }

    #[test]
    fn every_job_runs_once_inline_and_fanned_out() {
        for (on, work) in [
            (false, small()),
            (true, small()),
            (true, priced(1)),
            (true, priced(2)),
            (true, priced(100)),
        ] {
            for n in [0usize, 1, 2, 3, 4, 9, 64] {
                let runs: Arc<Vec<AtomicUsize>> =
                    Arc::new((0..n).map(|_| AtomicUsize::new(0)).collect());
                let jobs: Vec<Job> = (0..n)
                    .map(|i| {
                        let r = runs.clone();
                        Box::new(move || {
                            r[i].fetch_add(1, Ordering::Relaxed);
                        }) as Job
                    })
                    .collect();
                wide_with(on, work, jobs);
                assert!(
                    runs.iter().all(|r| r.load(Ordering::Relaxed) == 1),
                    "{n} jobs, on {on}, {work:?}"
                );
            }
        }
    }

    #[test]
    fn join_waits_for_worker_jobs_before_returning() {
        for _ in 0..20 {
            let second_done = Arc::new(AtomicBool::new(false));
            let all = Arc::new(AtomicUsize::new(0));
            let (s1, s2, a1, a2) = (
                second_done.clone(),
                second_done.clone(),
                all.clone(),
                all.clone(),
            );
            let jobs: Vec<Job> = vec![
                Box::new(move || {
                    let began = Instant::now();
                    while !s1.load(Ordering::Acquire) && began.elapsed() < Duration::from_millis(200) {
                        std::hint::spin_loop();
                    }
                    std::thread::sleep(Duration::from_micros(200));
                    a1.fetch_add(1, Ordering::AcqRel);
                }),
                Box::new(move || {
                    s2.store(true, Ordering::Release);
                    a2.fetch_add(1, Ordering::AcqRel);
                }),
            ];
            wide_with(true, priced(1), jobs);
            assert_eq!(all.load(Ordering::Acquire), 2);
        }
    }
}
