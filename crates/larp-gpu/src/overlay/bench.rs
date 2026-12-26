//! Live in-game benchmark HUD pill (`LARP_BENCH_ROUTE`).
//!
//! Zero overhead when inactive: [`current`] and [`is_active`] check a single
//! `AtomicBool` and never touch [`SNAPSHOT`] while no route is running.
//! Painting is serviced by the single shared below-normal worker in
//! [`super::painted`] at up to 4 Hz even while F9 is `Off`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::PaintedStrip;

/// Displayed phase of an active benchmark route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BenchHudPhase {
    WaitFadeIn,
    Settle,
    Warmup,
    Sampling,
    Done,
}

impl BenchHudPhase {
    pub const fn label(self) -> &'static str {
        match self {
            Self::WaitFadeIn => "WAIT",
            Self::Settle => "SETTLE",
            Self::Warmup => "WARMUP",
            Self::Sampling => "SAMPLING",
            Self::Done => "DONE",
        }
    }
}

/// Lightweight status snapshot rendered into the in-game benchmark pill.
#[derive(Clone, Debug, PartialEq)]
pub struct BenchHudSnapshot {
    pub route_name: String,
    /// 1-based current zone index (`0` before the first zone starts).
    pub zone_index: usize,
    pub zone_count: usize,
    pub zone_name: String,
    pub phase: BenchHudPhase,
    /// Progress within the active phase (`0.0..=100.0`).
    pub progress_pct: f32,
    /// Running zone average FPS while sampling (or `None` before samples exist).
    pub running_fps: Option<f64>,
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Incremented on start (`false -> true`) and on [`clear`]. Only activation
/// epoch changes invalidate an already-painted Bench strip at draw time.
static ACTIVATION_EPOCH: AtomicU64 = AtomicU64::new(0);
/// Incremented on every [`update`] so the shared worker detects new content.
static CONTENT_REV: AtomicU64 = AtomicU64::new(0);
static SNAPSHOT: Mutex<Option<BenchHudSnapshot>> = Mutex::new(None);

/// Returns whether a benchmark HUD pill is currently active.
#[inline]
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

/// Current activation epoch (incremented on start and [`clear`]).
#[inline]
pub(crate) fn activation_epoch() -> u64 {
    ACTIVATION_EPOCH.load(Ordering::Acquire)
}

/// Current content revision (incremented on every [`update`]).
#[inline]
pub(crate) fn content_revision() -> u64 {
    CONTENT_REV.load(Ordering::Acquire)
}

/// Returns the latest benchmark HUD snapshot, or `None` immediately when inactive
/// (never locking [`SNAPSHOT`] when `LARP_BENCH_ROUTE` is unset).
#[inline]
pub fn current() -> Option<BenchHudSnapshot> {
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Formats the route/zone label (e.g. `3/6 coast`, or the route name when no zone is active).
pub fn format_zone_label(snap: &BenchHudSnapshot) -> String {
    if snap.zone_count > 0 && snap.zone_index > 0 {
        format!("{}/{} {}", snap.zone_index, snap.zone_count, snap.zone_name)
    } else if !snap.route_name.is_empty() {
        snap.route_name.clone()
    } else {
        "route".to_owned()
    }
}

/// Formats the compact zone index only (`3/6`), or route name fallback when no zone is active.
pub(crate) fn format_zone_index(snap: &BenchHudSnapshot) -> String {
    if snap.zone_count > 0 && snap.zone_index > 0 {
        format!("{}/{}", snap.zone_index, snap.zone_count)
    } else if !snap.route_name.is_empty() {
        snap.route_name.clone()
    } else {
        "route".to_owned()
    }
}

/// Valid phase progress fraction in `0.0..=1.0`, or `None` when the progress rail
/// should be hidden (`WaitFadeIn`, or non-finite / out-of-range progress).
pub(crate) fn progress_fraction(snap: &BenchHudSnapshot) -> Option<f32> {
    match snap.phase {
        BenchHudPhase::WaitFadeIn => None,
        BenchHudPhase::Done => Some(1.0),
        BenchHudPhase::Settle | BenchHudPhase::Warmup | BenchHudPhase::Sampling => {
            (snap.progress_pct.is_finite() && (0.0..=100.0).contains(&snap.progress_pct))
                .then_some(snap.progress_pct / 100.0)
        }
    }
}

/// Formats the phase label with integer progress percentage (e.g. `SAMPLING 62%`).
/// Hides the percentage for `WaitFadeIn`, `Done`, and invalid/non-finite progress.
pub fn format_phase_label(snap: &BenchHudSnapshot) -> String {
    match snap.phase {
        BenchHudPhase::WaitFadeIn => "WAIT".to_owned(),
        BenchHudPhase::Done => "DONE".to_owned(),
        BenchHudPhase::Settle | BenchHudPhase::Warmup | BenchHudPhase::Sampling => {
            if snap.progress_pct.is_finite() && (0.0..=100.0).contains(&snap.progress_pct) {
                let pct = snap.progress_pct.round() as u32;
                format!("{} {pct}%", snap.phase.label())
            } else {
                snap.phase.label().to_owned()
            }
        }
    }
}

/// Formats running FPS with one decimal place using tabular numerals (`--.-` when unavailable).
pub fn format_fps_label(running_fps: Option<f64>) -> String {
    running_fps
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or_else(|| "--.-".to_owned(), |v| format!("{v:.1}"))
}

/// Publishes the latest benchmark HUD snapshot so the shared HUD worker picks it
/// up on its next poll without ever dropping the newest update.
pub fn update(snapshot: BenchHudSnapshot) {
    *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot);
    CONTENT_REV.fetch_add(1, Ordering::Release);
    if !ACTIVE.swap(true, Ordering::AcqRel) {
        ACTIVATION_EPOCH.fetch_add(1, Ordering::Release);
    }
    super::painted::wake();
}

/// Hides the benchmark HUD pill immediately and invalidates any previously painted
/// Bench strip via [`ACTIVATION_EPOCH`].
pub fn clear() {
    ACTIVE.store(false, Ordering::Release);
    ACTIVATION_EPOCH.fetch_add(1, Ordering::Release);
    *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    super::painted::wake();
}

/// Renders one benchmark pill directly into a straight-alpha [`PaintedStrip`].
pub fn render_pill_strip(snap: &BenchHudSnapshot, output: (u32, u32)) -> Option<Arc<PaintedStrip>> {
    super::painted::render_bench_strip(snap, output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_fast_path_returns_none_and_epochs_advance() {
        clear();
        assert!(!is_active());
        assert_eq!(current(), None);
        let ep0 = activation_epoch();
        let rev0 = content_revision();

        let snap = BenchHudSnapshot {
            route_name: "virage-reference".to_owned(),
            zone_index: 1,
            zone_count: 6,
            zone_name: "coast".to_owned(),
            phase: BenchHudPhase::Sampling,
            progress_pct: 10.0,
            running_fps: Some(60.0),
        };
        update(snap.clone());
        assert!(is_active());
        let ep1 = activation_epoch();
        assert!(ep1 > ep0, "start must advance activation epoch");
        let rev1 = content_revision();
        assert!(rev1 > rev0);

        // Subsequent updates bump content revision without invalidating activation epoch.
        let mut snap2 = snap;
        snap2.progress_pct = 75.0;
        update(snap2.clone());
        assert_eq!(activation_epoch(), ep1);
        assert!(content_revision() > rev1);
        assert_eq!(current(), Some(snap2));

        // Clear advances activation epoch immediately.
        clear();
        assert!(!is_active());
        assert!(activation_epoch() > ep1);
        assert_eq!(current(), None);
    }

    #[test]
    fn phase_and_zone_formatting_handles_valid_and_invalid_progress() {
        let mut snap = BenchHudSnapshot {
            route_name: "virage-reference".to_owned(),
            zone_index: 3,
            zone_count: 6,
            zone_name: "coast".to_owned(),
            phase: BenchHudPhase::WaitFadeIn,
            progress_pct: 50.0,
            running_fps: None,
        };
        assert_eq!(format_zone_label(&snap), "3/6 coast");
        assert_eq!(format_phase_label(&snap), "WAIT");
        assert_eq!(progress_fraction(&snap), None);
        assert_eq!(format_fps_label(snap.running_fps), "--.-");

        snap.phase = BenchHudPhase::Settle;
        snap.progress_pct = 42.4;
        assert_eq!(format_phase_label(&snap), "SETTLE 42%");
        assert!((progress_fraction(&snap).unwrap() - 0.424).abs() < 1e-4);

        // Non-finite and out-of-range progress must hide both number and rail (never 0%).
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 101.0] {
            snap.progress_pct = bad;
            assert_eq!(format_phase_label(&snap), "SETTLE", "bad={bad}");
            assert_eq!(progress_fraction(&snap), None, "bad={bad}");
        }

        snap.phase = BenchHudPhase::Warmup;
        snap.progress_pct = 80.0;
        assert_eq!(format_phase_label(&snap), "WARMUP 80%");

        snap.phase = BenchHudPhase::Sampling;
        snap.progress_pct = 66.6;
        snap.running_fps = Some(61.42);
        assert_eq!(format_phase_label(&snap), "SAMPLING 67%");
        assert_eq!(format_fps_label(snap.running_fps), "61.4");

        snap.phase = BenchHudPhase::Done;
        snap.progress_pct = 100.0;
        assert_eq!(format_phase_label(&snap), "DONE");
        assert_eq!(progress_fraction(&snap), Some(1.0));

        snap.zone_index = 0;
        assert_eq!(format_zone_label(&snap), "virage-reference");
    }

    #[test]
    fn render_pill_strip_produces_valid_rgba_centered_strip() {
        let snap = BenchHudSnapshot {
            route_name: "virage-reference".to_owned(),
            zone_index: 3,
            zone_count: 6,
            zone_name: "coast".to_owned(),
            phase: BenchHudPhase::Sampling,
            progress_pct: 55.0,
            running_fps: Some(62.8),
        };
        for output in [(1920, 1080), (2560, 1440), (1280, 720)] {
            let strip = render_pill_strip(&snap, output).expect("bench pill strip");
            assert!(strip.width > 0 && strip.width <= output.0);
            assert!(strip.height > 0 && strip.height <= output.1);
            assert!(strip.centered_x);
            assert_eq!(strip.pixels.len(), (strip.width * strip.height) as usize);
            assert!(strip.pixels.iter().any(|p| p[3] > 150));
        }
    }
}
