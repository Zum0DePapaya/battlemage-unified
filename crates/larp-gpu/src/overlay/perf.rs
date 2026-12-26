//! The performance HUD telemetry model and lock-free publishers.
//! F9 (`larp_hle`'s gameinput) cycles through five states: `Minimal` (glass pill),
//! `Bar` (top-edge horizontal strip), `Normal` (displayed as `Compact`, corner
//! telemetry card), `Dev` (single-column corner dashboard), and `Off`.
//!
//! Hidden or shown, [`frame`] only records into the 4096-entry lock-free ring
//! and polls F9/F12 at most every 50 ms. Neither [`frame`], [`toggle`], nor
//! [`set_size`] ever acquires a mutex, allocates, sorts, or calls DXGI/GDI.
//! The single below-normal worker thread in [`super::painted`] owns [`Sampler`]
//! and samples all host/DXGI/system counters off the submit path.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

/// The panel's preset: off, minimal, horizontal bar, normal (Compact) or dev.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Off = 0,
    Minimal = 1,
    Bar = 2,
    Normal = 3,
    Dev = 4,
}

impl Size {
    pub fn of(n: u32) -> Size {
        match n % 5 {
            1 => Size::Minimal,
            2 => Size::Bar,
            3 => Size::Normal,
            4 => Size::Dev,
            _ => Size::Off,
        }
    }

    /// Parses an overlay preset name from `LARP_PERF_OVERLAY` or `menu_style.ini`,
    /// preserving backwards compatibility with legacy `mini`/`small`/`medium`/`1`
    /// values and accepting `"compact"` for `Size::Normal`.
    pub fn parse(raw: &str) -> Size {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "0" | "off" => Size::Off,
            "minimal" | "mini" | "small" => Size::Minimal,
            "bar" | "strip" | "horizontal" => Size::Bar,
            "normal" | "compact" | "medium" | "1" => Size::Normal,
            "dev" | "full" | "detailed" => Size::Dev,
            _ => Size::Normal,
        }
    }
}

/// 1 Hz host meter timing interval (`elapsed/frame`, `prepare/frame`, `gpu_wait/frame`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Meter {
    pub(crate) serial: u64,
    pub(crate) frame_ms: f32,
    pub(crate) prepare_ms: f32,
    pub(crate) gpu_wait_ms: f32,
}

/// Confirmed upscaler dispatch dimensions and resolved backend name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Upscale {
    pub(crate) render: [u32; 2],
    pub(crate) output: [u32; 2],
    pub(crate) backend: &'static str,
}

/// Conservative bound estimate derived from two consecutive fresh meter reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bound {
    Cpu,
    Gpu,
}

/// DirectStorage destination throughput rate reported in diagnostics builds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StorageRate {
    pub requests_s: f32,
    pub destination_mb_s: f32,
}

/// Additional telemetry carried by [`PanelInput`] without heap allocations.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct HudExtra {
    pub(crate) meter: Option<Meter>,
    pub(crate) bound: Option<Bound>,
    pub(crate) upscale: Option<Upscale>,
    pub(crate) latency: Option<&'static str>,
    pub(crate) arena_committed: Option<u64>,
    pub(crate) storage: Option<StorageRate>,
    pub(crate) commit: Option<&'static str>,
    pub(crate) uptime_s: Option<u64>,
}

/// Monotonic millisecond clock shared across HUD publishers (`>= 1`, `0` = unset).
pub(crate) fn mono_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Presses of F9 so far (the preset is this modulo 5, [`Size::of`]), with the environment's start
/// preset; [`UNREAD`] until the environment was read.
static TOGGLES: AtomicU32 = AtomicU32::new(UNREAD);
const UNREAD: u32 = u32::MAX;

/// [`TOGGLES`], read from the environment the first time.
fn toggles() -> u32 {
    let t = TOGGLES.load(Ordering::Acquire);
    if t != UNREAD {
        return t;
    }
    let start = Size::parse(&std::env::var("LARP_PERF_OVERLAY").unwrap_or_default());
    let _ = TOGGLES.compare_exchange(UNREAD, start as u32, Ordering::AcqRel, Ordering::Acquire);
    TOGGLES.load(Ordering::Acquire)
}

/// Full toggle counter used as an epoch (distinguishes `Off -> same mode` races).
pub(crate) fn toggle_epoch() -> u32 {
    toggles()
}

/// The panel's size now.
pub fn size() -> Size {
    Size::of(toggles())
}

/// Seeds lazy atomic state (toggles, panels caches, clocks) off-submit before the first present.
pub(crate) fn seed_runtime() {
    let _ = toggles();
    let _ = mono_ms();
    let _ = super::panels::sides();
    let _ = super::panels::opacity();
    let _ = super::panels::scale();
    let _ = super::panels::colour();
    let _ = super::panels::shows(super::panels::Part::SmallDetail);
}

/// App build commit + startup instant registered once during game startup.
static HUD_INIT: OnceLock<(&'static str, Instant)> = OnceLock::new();

/// Registers the verified app commit string and startup timestamp for the Dev HUD footer.
/// Called once during game startup (not CLI subcommands) off the submit path.
pub fn init_hud(commit: &'static str, started: Instant) {
    let _ = HUD_INIT.set((commit, started));
}

/// Formats a verified commit string: hex prefix up to 12 chars, preserving a `-dirty` suffix,
/// and omitting `"unknown"` or non-hex strings.
pub(crate) fn format_commit_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("unknown") {
        return None;
    }
    let (base, dirty) = match trimmed.strip_suffix("-dirty") {
        Some(b) => (b, true),
        None => (trimmed, false),
    };
    if base.is_empty() || !base.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let prefix = &base[..base.len().min(12)];
    if dirty {
        Some(format!("{prefix}-dirty"))
    } else {
        Some(prefix.to_owned())
    }
}

/// Formats elapsed seconds as `HH:MM:SS` without wrapping at 24 hours.
pub(crate) fn format_uptime_hms(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// Resolves a single confirmed low-latency feature badge, suppressing ambiguous simultaneous flags.
pub(crate) fn resolve_latency_badge(xell: bool, reflex: bool, antilag: bool) -> Option<&'static str> {
    match (xell, reflex, antilag) {
        (true, false, false) => Some("XeLL"),
        (false, true, false) => Some("Reflex"),
        (false, false, true) => Some("Anti-Lag 2"),
        _ => None,
    }
}

/// Lightweight live telemetry snapshot for the F10 header pill:
/// `(fps_1s, vram_used_and_budget_bytes)`. Only reads the frame-time ring
/// and current DXGI memory query when the F10 menu builds a frame.
pub fn live_summary() -> (Option<f64>, Option<(u64, u64)>) {
    let fps = ring_stats().fps_1s;
    let vram = crate::host::host()
        .and_then(|h| h.video_memory_groups())
        .map(|g| (g[0][1], g[0][0]));
    (fps, vram)
}

/// Full live telemetry and adapter metadata for the F10 header capsule and
/// VRAM guardrails. Reads atomics/memory query only when F10 rebuilds a view.
#[derive(Clone, Debug, Default)]
pub struct LiveTelemetry {
    pub fps: Option<f64>,
    pub gpu_busy: Option<f32>,
    pub vram_used: u64,
    pub vram_budget: u64,
    pub shared_used: u64,
    pub dedicated_bytes: u64,
    pub adapter_name: Option<String>,
    pub is_intel: bool,
}

/// Captures [`LiveTelemetry`] for the F10 settings menu.
pub fn live_telemetry() -> LiveTelemetry {
    let fps = ring_stats().fps_1s;
    let busy_raw = f32::from_bits(BUSY.load(Ordering::Relaxed));
    let gpu_busy = (!busy_raw.is_nan()).then_some(busy_raw.clamp(0.0, 100.0));
    let (vram_used, vram_budget, shared_used, dedicated_bytes) = crate::host::host()
        .map(|h| {
            let g = h.video_memory_groups();
            let ded = h.adapter_memory();
            match g {
                Some(groups) => (groups[0][1], groups[0][0], groups[1][1], ded),
                None => (0, 0, 0, ded),
            }
        })
        .unwrap_or((0, 0, 0, 0));
    let (adapter_name, _) = crate::host::adapter_info();
    let is_intel = crate::host::is_intel() || crate::host::is_intel_vendor();
    LiveTelemetry {
        fps,
        gpu_busy,
        vram_used,
        vram_budget,
        shared_used,
        dedicated_bytes,
        adapter_name,
        is_intel,
    }
}

/// Whether F9 is held, as last seen.
static HELD: AtomicBool = AtomicBool::new(false);

/// F9 seen held or not (by the title's input or by [`poll_key`]): a press shows the next size.
pub fn key(held: bool) {
    if HELD.swap(held, Ordering::AcqRel) != held && held {
        toggle();
    }
}

/// F9 read while the game's window has the focus, at most every [`POLL_EVERY_MS`].
fn poll_key() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = mono_ms();
    let last = LAST.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < POLL_EVERY_MS {
        return;
    }
    LAST.store(now, Ordering::Relaxed);
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0u32;
    // SAFETY: plain queries of the foreground window and the key's state.
    let ours = unsafe {
        let window = GetForegroundWindow();
        !window.is_invalid()
            && GetWindowThreadProcessId(window, Some(&mut pid)) != 0
            && pid == std::process::id()
    };
    if ours {
        // SAFETY: as above.
        key(unsafe { GetAsyncKeyState(0x78) } as u16 & 0x8000 != 0);
        // SAFETY: as above.
        crate::capture::snapshot_key(unsafe { GetAsyncKeyState(0x7B) } as u16 & 0x8000 != 0);
    }
}

/// The time between two readings of F9 by [`poll_key`].
const POLL_EVERY_MS: u64 = 50;

/// The next preset: Off -> Minimal -> Bar -> Normal (Compact) -> Dev -> Off.
/// Lock-free: never acquires any mutex or allocates.
pub fn toggle() {
    let _ = toggles();
    TOGGLES.fetch_add(1, Ordering::AcqRel);
    super::painted::wake();
}

/// Shows the panel at `size` from now on (the settings menu): as F9 would after enough presses.
/// Lock-free CAS loop recomputing modulo distance.
pub fn set_size(size: Size) {
    let _ = toggles();
    let mut cur = TOGGLES.load(Ordering::Acquire);
    loop {
        let ahead = (size as u32 + 5 - cur % 5) % 5;
        if ahead == 0 {
            return;
        }
        let next = cur.wrapping_add(ahead);
        match TOGGLES.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                super::painted::wake();
                return;
            }
            Err(actual) => cur = actual,
        }
    }
}

/// Sessions of the panel so far: one more each time it shows after being off.
fn session(t: u32) -> u32 {
    t / 5
}

/// Pure frame-generation readout for the overlay: frames shown for each of the
/// title's (`0`: off), backend name, whether it is AMD's (one added to each),
/// and whether a proxy swap chain (`xefg` / `slfg`) presents the generated
/// frames itself (our `Present()` calls then count only the title's).
pub(super) fn generation_from(
    xefg_presents: bool,
    xefg_shown: u32,
    slfg_live: bool,
    slfg_shown: u32,
    dlssfg: Option<(crate::dlssfg::Generator, u32)>,
) -> (u32, &'static str, bool, bool) {
    if xefg_presents {
        return if xefg_shown > 1 {
            (xefg_shown, "XeSS", false, true)
        } else {
            (0, "", false, true)
        };
    }
    if slfg_live {
        return if slfg_shown > 1 {
            (slfg_shown, "DLSS", false, true)
        } else {
            (0, "", false, true)
        };
    }
    match dlssfg {
        Some((g, each)) => (
            each + 1,
            g.name(),
            matches!(g, crate::dlssfg::Generator::Fsr | crate::dlssfg::Generator::Ditto),
            false,
        ),
        None => (0, "", false, false),
    }
}

/// Frame generation now: frames shown for each of the title's (0: off), its name, whether it is
/// AMD's (one added to each), and whether a proxy swap chain (`xefg` / `slfg`) presents the
/// generated frames (our presents then count only the title's).
pub(crate) fn generation() -> (u32, &'static str, bool, bool) {
    generation_from(
        crate::xefg::presents(),
        crate::xefg::shown_per_frame(),
        crate::slfg::live(),
        crate::slfg::shown_per_frame(),
        crate::dlssfg::running().map(|g| (g, crate::dlssfg::generated_each())),
    )
}

/// Swap chain presents so far, on either path (the title's frames, and
/// frame generation's own with them).
static PRESENTS: AtomicU64 = AtomicU64::new(0);

/// A swap chain present was made.
pub(crate) fn presented() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
}

/// Legacy single-field atomics kept for F10 `live_telemetry()` BUSY access.
static BUSY: AtomicU32 = AtomicU32::new(u32::MAX);
static COPIED: AtomicU32 = AtomicU32::new(u32::MAX);

/// Odd/even `SeqCst` seqlock for the 1 Hz host meter report:
/// `[busy_percent, copied_mb, frame_ms, prepare_ms, gpu_wait_ms]` + timestamp.
static METER_SEQ: AtomicU64 = AtomicU64::new(0);
static METER_FIELDS: [AtomicU32; 5] = [const { AtomicU32::new(u32::MAX) }; 5];
static METER_AT_MS: AtomicU64 = AtomicU64::new(0);

const METER_EXPIRY_MS: u64 = 2_000;
const STORAGE_EXPIRY_MS: u64 = 2_000;
const RING_STALE_NS: u64 = 1_000_000_000;

/// Publishes the 1 Hz host meter snapshot (`busy_percent`, `copied_mb`, `frame_ms`,
/// `prepare_ms`, `gpu_wait_ms`) using an odd/even `SeqCst` sequence protocol.
pub(crate) fn second(
    busy_percent: Option<f64>,
    copied_mb: f64,
    frame_ms: f64,
    prepare_ms: f64,
    gpu_wait_ms: f64,
) {
    second_at(busy_percent, copied_mb, frame_ms, prepare_ms, gpu_wait_ms, mono_ms());
}

fn second_at(
    busy_percent: Option<f64>,
    copied_mb: f64,
    frame_ms: f64,
    prepare_ms: f64,
    gpu_wait_ms: f64,
    now_ms: u64,
) {
    let busy_f32 = busy_percent.unwrap_or(f64::NAN) as f32;
    let copied_f32 = copied_mb as f32;
    BUSY.store(busy_f32.to_bits(), Ordering::Relaxed);
    COPIED.store(copied_f32.to_bits(), Ordering::Relaxed);

    let seq = METER_SEQ.load(Ordering::SeqCst);
    let odd = seq.wrapping_add(1) | 1;
    METER_SEQ.store(odd, Ordering::SeqCst);
    METER_FIELDS[0].store(busy_f32.to_bits(), Ordering::SeqCst);
    METER_FIELDS[1].store(copied_f32.to_bits(), Ordering::SeqCst);
    METER_FIELDS[2].store((frame_ms as f32).to_bits(), Ordering::SeqCst);
    METER_FIELDS[3].store((prepare_ms as f32).to_bits(), Ordering::SeqCst);
    METER_FIELDS[4].store((gpu_wait_ms as f32).to_bits(), Ordering::SeqCst);
    METER_AT_MS.store(now_ms, Ordering::SeqCst);
    METER_SEQ.store(odd.wrapping_add(1), Ordering::SeqCst);
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MeterSample {
    pub(crate) serial: u64,
    pub(crate) busy: Option<f32>,
    pub(crate) copied_mb: Option<f32>,
    pub(crate) meter: Option<Meter>,
}

/// Reads the latest consistent 1 Hz host meter snapshot without blocking or spinning.
/// Validates each metric separately and expires after 2 s without a fresh report.
pub(crate) fn read_meter_at(now_ms: u64) -> Option<MeterSample> {
    let s1 = METER_SEQ.load(Ordering::SeqCst);
    if s1 == 0 || (s1 & 1) != 0 {
        return None;
    }
    let raw = [
        f32::from_bits(METER_FIELDS[0].load(Ordering::SeqCst)),
        f32::from_bits(METER_FIELDS[1].load(Ordering::SeqCst)),
        f32::from_bits(METER_FIELDS[2].load(Ordering::SeqCst)),
        f32::from_bits(METER_FIELDS[3].load(Ordering::SeqCst)),
        f32::from_bits(METER_FIELDS[4].load(Ordering::SeqCst)),
    ];
    let at_ms = METER_AT_MS.load(Ordering::SeqCst);
    let s2 = METER_SEQ.load(Ordering::SeqCst);
    if s1 != s2 || at_ms == 0 || now_ms.saturating_sub(at_ms) > METER_EXPIRY_MS {
        return None;
    }
    let serial = s1 / 2;
    let busy = (raw[0].is_finite() && (0.0..=100.0).contains(&raw[0])).then_some(raw[0]);
    let copied_mb = (raw[1].is_finite() && raw[1] >= 0.0).then_some(raw[1]);
    let meter = (raw[2].is_finite()
        && raw[2] > 0.0
        && raw[3].is_finite()
        && raw[3] >= 0.0
        && raw[4].is_finite()
        && raw[4] >= 0.0)
        .then_some(Meter {
            serial,
            frame_ms: raw[2],
            prepare_ms: raw[3],
            gpu_wait_ms: raw[4],
        });
    Some(MeterSample {
        serial,
        busy,
        copied_mb,
        meter,
    })
}

/// Two-consecutive-report bound inference tracker (worker-owned).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BoundTracker {
    last_serial: u64,
    pending: Option<Bound>,
    confirmed: Option<Bound>,
}

impl BoundTracker {
    pub(crate) fn reset(&mut self) {
        self.pending = None;
        self.confirmed = None;
    }

    /// Updates bound state from a single fresh meter report (`busy` and `meter` from the
    /// same interval). Deduplicates identical `serial`s; resets on missing/stale/contradictory
    /// evidence. Requires two consecutive distinct fresh reports agreeing on `Cpu` or `Gpu`.
    pub(crate) fn update(&mut self, sample: Option<MeterSample>) -> Option<Bound> {
        let Some(s) = sample else {
            self.reset();
            return None;
        };
        if s.serial == self.last_serial {
            return self.confirmed;
        }
        self.last_serial = s.serial;
        let (Some(busy), Some(m)) = (s.busy, s.meter) else {
            self.reset();
            return None;
        };
        let candidate = classify_bound(busy, m);
        match candidate {
            Some(b) if self.pending == Some(b) => {
                self.confirmed = Some(b);
            }
            Some(b) => {
                self.pending = Some(b);
                self.confirmed = None;
            }
            None => {
                self.reset();
            }
        }
        self.confirmed
    }
}

pub(crate) fn classify_bound(busy: f32, m: Meter) -> Option<Bound> {
    if !(busy.is_finite() && m.frame_ms.is_finite() && m.frame_ms > 0.0) {
        return None;
    }
    if !(m.prepare_ms.is_finite() && m.prepare_ms >= 0.0 && m.gpu_wait_ms.is_finite() && m.gpu_wait_ms >= 0.0) {
        return None;
    }
    if busy >= 95.0 && m.gpu_wait_ms > 0.0 {
        Some(Bound::Gpu)
    } else if busy <= 80.0
        && m.prepare_ms >= 0.80 * m.frame_ms
        && m.gpu_wait_ms <= 0.05 * m.frame_ms
    {
        Some(Bound::Cpu)
    } else {
        None
    }
}

/// DirectStorage diagnostics capability bit + lock-free packed rate mailbox.
static STORAGE_CAPABLE: AtomicBool = AtomicBool::new(false);
static STORAGE_PACKED: AtomicU64 = AtomicU64::new(0);
static STORAGE_AT_MS: AtomicU64 = AtomicU64::new(0);
static STORAGE_SERIAL: AtomicU64 = AtomicU64::new(0);

/// Registers that the HLE build has DirectStorage diagnostics reporting enabled.
pub fn set_storage_diagnostics_supported() {
    STORAGE_CAPABLE.store(true, Ordering::Release);
}

/// Whether DirectStorage diagnostics reporting is active in this build.
pub(crate) fn storage_diagnostics_supported() -> bool {
    STORAGE_CAPABLE.load(Ordering::Acquire)
}

/// Publishes one DirectStorage diagnostics interval rate (lock-free, called outside `SINCE`).
pub fn publish_storage(rate: StorageRate) {
    publish_storage_at(rate, mono_ms());
}

fn publish_storage_at(rate: StorageRate, now_ms: u64) {
    let packed = u64::from(rate.requests_s.to_bits())
        | (u64::from(rate.destination_mb_s.to_bits()) << 32);
    // Seqlock write protocol: advance serial even -> odd before payload writes,
    // fence(Release), write payload, fence(Release), advance odd -> even.
    STORAGE_SERIAL.fetch_add(1, Ordering::Release);
    std::sync::atomic::fence(Ordering::Release);
    STORAGE_PACKED.store(packed, Ordering::Relaxed);
    STORAGE_AT_MS.store(now_ms, Ordering::Relaxed);
    std::sync::atomic::fence(Ordering::Release);
    STORAGE_SERIAL.fetch_add(1, Ordering::Release);
}

fn decode_storage_seqlock(
    s1: u64,
    packed: u64,
    at_ms: u64,
    s2: u64,
    now_ms: u64,
) -> Option<StorageRate> {
    if s1 == 0 || (s1 & 1) != 0 || s1 != s2 || at_ms == 0 || now_ms.saturating_sub(at_ms) > STORAGE_EXPIRY_MS {
        return None;
    }
    let requests_s = f32::from_bits(packed as u32);
    let destination_mb_s = f32::from_bits((packed >> 32) as u32);
    if !(requests_s.is_finite()
        && requests_s >= 0.0
        && destination_mb_s.is_finite()
        && destination_mb_s >= 0.0)
    {
        return None;
    }
    Some(StorageRate {
        requests_s,
        destination_mb_s,
    })
}

/// Reads the latest DirectStorage rate, returning `None` before any report,
/// during an in-progress seqlock write, or after 2 s.
pub(crate) fn read_storage_at(now_ms: u64) -> Option<StorageRate> {
    let s1 = STORAGE_SERIAL.load(Ordering::Acquire);
    if s1 == 0 || (s1 & 1) != 0 {
        return None;
    }
    let packed = STORAGE_PACKED.load(Ordering::Relaxed);
    let at_ms = STORAGE_AT_MS.load(Ordering::Relaxed);
    std::sync::atomic::fence(Ordering::Acquire);
    let s2 = STORAGE_SERIAL.load(Ordering::Acquire);
    decode_storage_seqlock(s1, packed, at_ms, s2, now_ms)
}

pub(crate) use sampler::{PanelInput, PanelOpts, Sampler, SystemMetrics, VramInfo};

/// One of the title's frames reached the host's present (on either path).
/// Strictly lock-free: updates the ring and polls F9/F12 at most every 50 ms.
pub(crate) fn frame() {
    record_ring();
    poll_key();
}

/// Frame times (ms) for the 1% low, 0.1% low, and longest frame. Both F9
/// panels use the mean duration of the slowest fraction of title frames.
/// Sums use `f64` so long sessions never drift.
pub(super) fn frame_lows(times: impl ExactSizeIterator<Item = f32>) -> Option<[f32; 3]> {
    let count = times.len();
    if count < 100 {
        return None;
    }
    let mut samples: Vec<_> = times.collect();
    let one = count.div_ceil(100);
    let tenth = count.div_ceil(1000);
    let descending = |a: &f32, b: &f32| b.total_cmp(a);
    samples.select_nth_unstable_by(one - 1, descending);
    let tail = &mut samples[..one];
    tail.sort_unstable_by(descending);
    let sum1: f64 = tail.iter().map(|&v| f64::from(v)).sum();
    let sum01: f64 = tail[..tenth].iter().map(|&v| f64::from(v)).sum();
    Some([(sum1 / one as f64) as f32, (sum01 / tenth as f64) as f32, tail[0]])
}

/// Lock-free title frame-time ring (16 KiB BSS, zero locks/allocs on present).
/// Updated on every [`frame`] call even while F9 is `Off`.
const RING: usize = 4096;
static FRAME_MS: [AtomicU32; RING] = [const { AtomicU32::new(0) }; RING];
static HEAD: AtomicU64 = AtomicU64::new(0);
static LAST_NS: AtomicU64 = AtomicU64::new(0);
static RING_EPOCH: OnceLock<Instant> = OnceLock::new();

const TARGET_30_MS: f64 = 34.48;
const TARGET_60_MS: f64 = 17.24;
const RING_WINDOW_MS: f64 = 60_000.0;
const RING_RATE_MS: f64 = 1_000.0;

fn ring_now_ns() -> u64 {
    RING_EPOCH.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1
}

/// Records one title frame's elapsed time (ms) into the lock-free ring.
fn record_ring() {
    let now_ns = ring_now_ns();
    let prev = LAST_NS.swap(now_ns, Ordering::AcqRel);
    if prev == 0 || now_ns <= prev {
        return;
    }
    let ms = (now_ns - prev) as f64 / 1_000_000.0;
    if !(ms.is_finite() && ms > 0.0) {
        return;
    }
    let slot = HEAD.load(Ordering::Relaxed);
    FRAME_MS[(slot as usize) & (RING - 1)].store((ms as f32).to_bits(), Ordering::Relaxed);
    HEAD.store(slot + 1, Ordering::Release);
}

/// Returns whether the title frame ring has received a frame within the last 1 s.
pub(crate) fn ring_is_fresh() -> bool {
    let last = LAST_NS.load(Ordering::Acquire);
    if last == 0 {
        return false;
    }
    ring_now_ns().saturating_sub(last) <= RING_STALE_NS
}

/// Reads the newest up to `RING` valid frame times (ms), newest first.
pub(super) fn read_ring_newest_first() -> Vec<f32> {
    let head = HEAD.load(Ordering::Acquire);
    let n = (head as usize).min(RING);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let idx = head.wrapping_sub(1 + i as u64) as usize & (RING - 1);
        let bits = FRAME_MS[idx].load(Ordering::Relaxed);
        if bits == 0 {
            continue;
        }
        let ms = f32::from_bits(bits);
        if ms.is_finite() && ms > 0.0 {
            out.push(ms);
        }
    }
    out
}

/// Summary computed from up to 60 s (`<= 4096` frames) of the lock-free ring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RingStats {
    pub(crate) count: usize,
    pub(crate) window_ms: f64,
    pub(crate) fps_1s: Option<f64>,
    pub(crate) frame_ms_1s: Option<f64>,
    pub(crate) lows: Option<[f32; 3]>,
    pub(crate) min_ms: Option<f32>,
    pub(crate) p99_ms: Option<f32>,
    pub(crate) held_30_pct: Option<f64>,
    pub(crate) held_60_pct: Option<f64>,
    pub(crate) hitches: usize,
    pub(crate) hitch_threshold_ms: Option<f64>,
}

impl RingStats {
    /// Whole seconds covered by the ring window: claims `60` only when
    /// `window_ms >= 60_000.0`, otherwise floors to `0..=59`.
    pub(crate) fn window_seconds(&self) -> u32 {
        if self.count == 0 || !(self.window_ms.is_finite() && self.window_ms > 0.0) {
            0
        } else if self.window_ms >= RING_WINDOW_MS {
            60
        } else {
            (self.window_ms / 1000.0).floor().min(59.0) as u32
        }
    }

    /// Human-readable actual span (`"<1s"`, `"14s"`, `"60s"`), or `None` if empty.
    pub(crate) fn window_span_label(&self) -> Option<String> {
        if self.count == 0 || !(self.window_ms.is_finite() && self.window_ms > 0.0) {
            return None;
        }
        let secs = self.window_seconds();
        if secs == 0 {
            Some("<1s".to_owned())
        } else {
            Some(format!("{secs}s"))
        }
    }

    pub(crate) fn avg_ms(&self) -> Option<f64> {
        (self.count > 0 && self.window_ms.is_finite() && self.window_ms > 0.0)
            .then(|| self.window_ms / self.count as f64)
    }

    pub(crate) fn low_1_ms(&self) -> Option<f32> {
        self.lows.map(|l| l[0])
    }

    pub(crate) fn low_01_ms(&self) -> Option<f32> {
        (self.count >= 1000).then(|| self.lows.map(|l| l[1])).flatten()
    }

    pub(crate) fn worst_ms(&self) -> Option<f32> {
        self.lows.map(|l| l[2])
    }
}

/// Pure telemetry aggregator scanning `newest_first` frame times (ms) up to 60 s
/// (`<= RING` samples).
pub(crate) fn compute_ring_stats(newest_first: impl IntoIterator<Item = f32>) -> RingStats {
    let mut samples = Vec::new();
    let mut window_ms = 0.0f64;
    let mut n_1s = 0usize;
    let mut sum_1s = 0.0f64;
    let mut held_30_ms = 0.0f64;
    let mut held_60_ms = 0.0f64;

    for ms in newest_first.into_iter().take(RING) {
        if !(ms.is_finite() && ms > 0.0) {
            continue;
        }
        if !samples.is_empty() && window_ms >= RING_WINDOW_MS {
            break;
        }
        let ms64 = f64::from(ms);
        if sum_1s < RING_RATE_MS {
            n_1s += 1;
            sum_1s += ms64;
        }
        window_ms += ms64;
        if ms64 <= TARGET_30_MS {
            held_30_ms += ms64;
        }
        if ms64 <= TARGET_60_MS {
            held_60_ms += ms64;
        }
        samples.push(ms);
    }

    let count = samples.len();
    let (fps_1s, frame_ms_1s) = if n_1s > 0 && sum_1s > 0.0 {
        (Some(n_1s as f64 * 1000.0 / sum_1s), Some(sum_1s / n_1s as f64))
    } else {
        (None, None)
    };
    let lows = frame_lows(samples.iter().copied());
    let (held_30_pct, held_60_pct) = if count >= 10 && window_ms > 0.0 {
        (
            Some((held_30_ms / window_ms * 100.0).clamp(0.0, 100.0)),
            Some((held_60_ms / window_ms * 100.0).clamp(0.0, 100.0)),
        )
    } else {
        (None, None)
    };
    let (hitches, hitch_threshold_ms, min_ms, p99_ms) = if count > 0 {
        let mut sorted = samples;
        sorted.sort_unstable_by(f32::total_cmp);
        let median = f64::from(sorted[sorted.len() / 2]);
        let threshold = (1.5 * median).max(25.0);
        let count_hitches = sorted.iter().filter(|&&ms| f64::from(ms) > threshold).count();
        let min_v = sorted[0];
        let p99_idx = (sorted.len().saturating_mul(99))
            .div_ceil(100)
            .saturating_sub(1)
            .min(sorted.len() - 1);
        let p99_v = sorted[p99_idx];
        (count_hitches, Some(threshold), Some(min_v), Some(p99_v))
    } else {
        (0, None, None, None)
    };

    RingStats {
        count,
        window_ms,
        fps_1s,
        frame_ms_1s,
        lows,
        min_ms,
        p99_ms,
        held_30_pct,
        held_60_pct,
        hitches,
        hitch_threshold_ms,
    }
}

/// Snapshot of the last up to 60 s (`<= 4096` frames) from the lock-free ring.
pub(crate) fn ring_stats() -> RingStats {
    compute_ring_stats(read_ring_newest_first())
}

/// Explicit honest FG status line formatting helper (kept tested for regression coverage).
#[cfg(test)]
pub(super) fn fg_status_line(each: u32, backend: &str, title_fps: Option<f64>) -> Option<String> {
    if each <= 1 {
        return None;
    }
    let real = title_fps.map_or_else(|| "-".to_owned(), |fps| format!("{fps:.0}"));
    Some(format!("Real {real} · Shown {each}x ({backend}, framesPresented)"))
}

mod sampler {
    use std::collections::VecDeque;
    use std::time::Instant;

    use super::super::panels::{self, Part};
    use super::{
        BoundTracker, HUD_INIT, HudExtra, Ordering, PRESENTS, RingStats, Size, compute_ring_stats,
        mono_ms, read_meter_at, read_ring_newest_first, read_storage_at, resolve_latency_badge,
        ring_is_fresh, session,
    };
    use crate::hostmem::{Place, Pool};

    /// Maximum frame-time samples kept for the live filled-area graph.
    pub(crate) const GRAPH_SAMPLES: usize = 120;
    /// Samples of the presents' count the presented rate is over (~1 s at 4 Hz).
    const PRESENT_SAMPLES: usize = 5;

    /// Visibility toggles for optional `F9` HUD sections.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct PanelOpts {
        pub(crate) small_detail: bool,
        pub(crate) graph: bool,
        pub(crate) vram: bool,
        pub(crate) fg: bool,
    }

    impl PanelOpts {
        pub(crate) fn live() -> Self {
            Self {
                small_detail: panels::shows(Part::SmallDetail),
                graph: panels::shows(Part::Graph),
                vram: panels::shows(Part::Vram),
                fg: panels::shows(Part::Fg),
            }
        }
    }

    /// VRAM + allocator pool snapshot rendered by the RGBA HUD.
    #[derive(Clone, Debug)]
    pub(crate) struct VramInfo {
        pub(crate) used: u64,
        pub(crate) target: u64,
        pub(crate) target_known: bool,
        pub(crate) budget: u64,
        pub(crate) over_target: bool,
        pub(crate) shared_used: u64,
        pub(crate) shared_budget: u64,
        pub(crate) pools: Vec<(Pool, u64, [u8; 3])>,
        pub(crate) heaps_free: u64,
        pub(crate) named_total: u64,
    }

    /// Host CPU and RAM telemetry sampled off the render thread by the paint worker.
    #[derive(Clone, Debug, Default)]
    pub(crate) struct SystemMetrics {
        pub(crate) sys_cpu_pct: Option<f32>,
        pub(crate) proc_cpu_pct: Option<f32>,
        pub(crate) per_core_pct: Vec<f32>,
        pub(crate) ram_ws_bytes: u64,
        pub(crate) ram_commit_bytes: u64,
        pub(crate) ram_total_bytes: u64,
        pub(crate) ram_sys_used_bytes: u64,
        pub(crate) cpu_brand: String,
    }

    /// Pure telemetry snapshot passed to the RGBA HUD painter.
    #[derive(Clone, Debug)]
    pub(crate) struct PanelInput {
        pub(crate) title_fps: Option<f64>,
        pub(crate) title_ms: Option<f64>,
        pub(crate) shown_fps: Option<f64>,
        pub(crate) fg_each: u32,
        pub(crate) fg_backend: &'static str,
        pub(crate) fg_proxy: bool,
        pub(crate) times: Vec<f32>,
        pub(crate) stats: RingStats,
        pub(crate) dropped: u64,
        pub(crate) gpu_busy: Option<f32>,
        pub(crate) copied_mb: Option<f32>,
        #[allow(dead_code)]
        pub(crate) commit_bytes: u64,
        pub(crate) vram: Option<VramInfo>,
        pub(crate) pipelines: [u64; 4],
        pub(crate) sys: SystemMetrics,
        pub(crate) extra: HudExtra,
    }

    /// Worker-owned HUD telemetry sampler. Never accessed from submit/present threads.
    pub(crate) struct Sampler {
        session: Option<u32>,
        last_mode: Size,
        presents: VecDeque<(Instant, u64)>,
        last_fg: (u32, &'static str, bool),
        bound: BoundTracker,
    }

    impl Sampler {
        pub(crate) fn new() -> Self {
            Self {
                session: None,
                last_mode: Size::Off,
                presents: VecDeque::with_capacity(PRESENT_SAMPLES + 1),
                last_fg: (0, "", false),
                bound: BoundTracker::default(),
            }
        }

        pub(crate) fn reset_off(&mut self) {
            self.last_mode = Size::Off;
            self.presents.clear();
            self.last_fg = (0, "", false);
            self.bound.reset();
        }

        /// Samples one telemetry snapshot on the background worker thread.
        pub(crate) fn sample(
            &mut self,
            mode: Size,
            toggles: u32,
            opts: PanelOpts,
            now: Instant,
        ) -> PanelInput {
            let cur_session = session(toggles);
            if self.session != Some(cur_session) {
                self.session = Some(cur_session);
                self.presents.clear();
                self.last_fg = (0, "", false);
                self.bound.reset();
            }
            if self.last_mode != mode {
                self.last_mode = mode;
                self.bound.reset();
            }

            let fg_state = {
                let (each, backend, _, proxy) = super::generation();
                (each, backend, proxy)
            };
            if self.last_fg != fg_state {
                self.presents.clear();
                self.last_fg = fg_state;
                self.bound.reset();
            }
            self.presents.push_back((now, PRESENTS.load(Ordering::Relaxed)));
            if self.presents.len() > PRESENT_SAMPLES {
                self.presents.pop_front();
            }

            // Read the lock-free ring ONCE per worker tick.
            let newest_first = read_ring_newest_first();
            let stats = compute_ring_stats(newest_first.iter().copied());
            let fresh = ring_is_fresh();
            let title_fps = if fresh { stats.fps_1s } else { None };
            let title_ms = if fresh { stats.frame_ms_1s } else { None };
            let shown_fps = compute_shown_fps(fg_state.2, fg_state.0, title_fps, &self.presents);

            let need_graph = mode != Size::Minimal && opts.graph;
            let times = if need_graph {
                let mut recent: Vec<f32> = newest_first.into_iter().take(GRAPH_SAMPLES).collect();
                recent.reverse();
                recent
            } else {
                Vec::new()
            };

            let now_ms = mono_ms();
            let meter_sample = read_meter_at(now_ms);
            let bound = if opts.vram {
                self.bound.update(meter_sample)
            } else {
                self.bound.reset();
                None
            };
            let gpu_busy = if opts.vram {
                meter_sample.and_then(|s| s.busy)
            } else {
                None
            };
            let copied_mb = if opts.vram {
                meter_sample.and_then(|s| s.copied_mb)
            } else {
                None
            };
            let meter = meter_sample.and_then(|s| s.meter);

            let need_vram = mode != Size::Minimal && opts.vram;
            let vram = if need_vram {
                crate::host::host_if_initialized()
                    .and_then(|h| h.video_memory_groups())
                    .map(|g| {
                        let figures = crate::cardmem::figures();
                        let target_known = figures.is_some();
                        let target = figures.map_or(0, |f| f.target());
                        let over_target = figures.is_some_and(|f| g[0][1] > f.target());
                        let (pools, heaps_free, named_total) = if mode == Size::Dev {
                            let a = crate::hostmem::now();
                            let pools = a
                                .largest(Place::Card)
                                .into_iter()
                                .map(|(p, bytes)| (p, bytes, colour(p)))
                                .collect();
                            (pools, a.free[Place::Card as usize], a.total(Place::Card))
                        } else {
                            (Vec::new(), 0, 0)
                        };
                        VramInfo {
                            used: g[0][1],
                            target,
                            target_known,
                            budget: g[0][0],
                            over_target,
                            shared_used: g[1][1],
                            shared_budget: g[1][0],
                            pools,
                            heaps_free,
                            named_total,
                        }
                    })
            } else {
                None
            };

            let upscale = if mode != Size::Minimal {
                crate::dlss::hud_upscale_at(now_ms)
            } else {
                None
            };
            let latency = if matches!(mode, Size::Normal | Size::Dev) {
                resolve_latency_badge(
                    crate::xefg::xell_active(),
                    crate::reflex::sleep_active(),
                    crate::antilag::hud_active(),
                )
            } else {
                None
            };
            let arena_committed = if mode == Size::Dev {
                crate::pager::hud_committed()
            } else {
                None
            };
            let storage = if mode == Size::Dev && super::storage_diagnostics_supported() {
                read_storage_at(now_ms)
            } else {
                None
            };
            let (commit, uptime_s) = if mode == Size::Dev {
                match HUD_INIT.get() {
                    Some(&(c, started)) => (Some(c), Some(started.elapsed().as_secs())),
                    None => (None, None),
                }
            } else {
                (None, None)
            };

            PanelInput {
                title_fps,
                title_ms,
                shown_fps,
                fg_each: fg_state.0,
                fg_backend: fg_state.1,
                fg_proxy: fg_state.2,
                times,
                stats,
                dropped: if mode == Size::Dev {
                    crate::draw::dropped_now()
                } else {
                    0
                },
                gpu_busy,
                copied_mb,
                commit_bytes: 0,
                vram,
                pipelines: if mode == Size::Dev {
                    crate::pipeline::host_counts()
                } else {
                    [0; 4]
                },
                sys: SystemMetrics::default(),
                extra: HudExtra {
                    meter,
                    bound,
                    upscale,
                    latency,
                    arena_committed,
                    storage,
                    commit,
                    uptime_s,
                },
            }
        }
    }

    /// A pool's colour, distinct from the others' on the dark obsidian ground.
    pub(crate) fn colour(pool: Pool) -> [u8; 3] {
        match pool {
            Pool::Streamed => [86, 156, 255],
            Pool::Textures => [255, 146, 72],
            Pool::Copies => [96, 206, 124],
            Pool::FedHeap => [236, 206, 76],
            Pool::Geometry => [184, 124, 255],
            Pool::RayTracing => [255, 98, 124],
            Pool::Bind => [80, 214, 214],
            Pool::FrameGen => [244, 124, 206],
            Pool::Sharpen => [140, 232, 176],
            Pool::Upload => [168, 196, 92],
            Pool::ReadBack => [204, 164, 126],
            Pool::Diagnostics => [164, 164, 196],
            Pool::AliasPool => [226, 232, 120],
        }
    }

    pub(super) fn compute_shown_fps(
        proxy_presents: bool,
        fg_each: u32,
        title_fps: Option<f64>,
        presents: &VecDeque<(Instant, u64)>,
    ) -> Option<f64> {
        if fg_each <= 1 {
            return None;
        }
        if proxy_presents {
            title_fps.map(|fps| fps * f64::from(fg_each))
        } else {
            match (presents.front(), presents.back()) {
                (Some(&(t0, c0)), Some(&(t1, c1))) if t1 > t0 => {
                    Some((c1 - c0) as f64 / t1.duration_since(t0).as_secs_f64())
                }
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod ring_tests {
    use super::*;

    #[test]
    fn frame_lows_match_the_sorted_tail_across_cutoffs_and_ties() {
        for n in [0usize, 99, 100, 101, 200, 999, 1000, 1001, 3600] {
            let mut times: Vec<_> = (0..n).map(|i| (i * 37 % 53 + 5) as f32).collect();
            let got = frame_lows(times.iter().copied());
            if n < 100 {
                assert_eq!(got, None);
                continue;
            }
            times.sort_by(|a, b| b.total_cmp(a));
            let mean =
                |k: usize| (times[..k].iter().map(|&v| f64::from(v)).sum::<f64>() / k as f64) as f32;
            assert_eq!(
                got,
                Some([mean(n.div_ceil(100)), mean(n.div_ceil(1000)), times[0]])
            );
        }
    }

    #[test]
    fn target_held_requires_ten_frames_and_is_time_weighted() {
        let small = compute_ring_stats(vec![16.0; 9]);
        assert_eq!(small.held_30_pct, None);
        assert_eq!(small.held_60_pct, None);

        let mut samples = vec![10.0f32; 9];
        samples.push(110.0);
        let stats = compute_ring_stats(samples);
        assert!((stats.held_30_pct.unwrap() - 45.0).abs() < 1e-6);
        assert!((stats.held_60_pct.unwrap() - 45.0).abs() < 1e-6);
        assert_eq!(stats.hitches, 1);

        let stats30 = compute_ring_stats(vec![20.0; 10]);
        assert!((stats30.held_30_pct.unwrap() - 100.0).abs() < 1e-6);
        assert!((stats30.held_60_pct.unwrap() - 0.0).abs() < 1e-6);
        assert_eq!(stats30.hitches, 0);
    }

    #[test]
    fn ring_stats_caps_at_sixty_seconds_and_ring_size() {
        let capped_ring = compute_ring_stats(vec![10.0; 5000]);
        assert_eq!(capped_ring.count, RING);

        let capped_time = compute_ring_stats(vec![100.0; 1000]);
        assert_eq!(capped_time.count, 600);
        assert!((capped_time.window_ms - 60_000.0).abs() < 1e-3);
    }

    #[test]
    fn hitch_threshold_uses_max_of_1_5x_median_and_25ms() {
        let mut s1 = vec![10.0f32; 18];
        s1.push(20.0);
        s1.push(26.0);
        assert_eq!(compute_ring_stats(s1).hitches, 1);

        let mut s2 = vec![30.0f32; 18];
        s2.push(40.0);
        s2.push(46.0);
        assert_eq!(compute_ring_stats(s2).hitches, 1);
    }

    #[test]
    fn fg_status_line_omits_when_not_generating() {
        assert_eq!(fg_status_line(0, "", Some(60.0)), None);
        assert_eq!(fg_status_line(1, "XeSS", Some(60.0)), None);
        assert_eq!(
            fg_status_line(2, "XeSS", Some(60.0)).as_deref(),
            Some("Real 60 · Shown 2x (XeSS, framesPresented)")
        );
    }

    #[test]
    fn size_cycles_five_states_and_parses_legacy_aliases_and_compact() {
        assert_eq!(Size::of(0), Size::Off);
        assert_eq!(Size::of(1), Size::Minimal);
        assert_eq!(Size::of(2), Size::Bar);
        assert_eq!(Size::of(3), Size::Normal);
        assert_eq!(Size::of(4), Size::Dev);
        assert_eq!(Size::of(5), Size::Off);

        assert_eq!(Size::parse(""), Size::Off);
        assert_eq!(Size::parse("0"), Size::Off);
        assert_eq!(Size::parse("off"), Size::Off);
        assert_eq!(Size::parse("mini"), Size::Minimal);
        assert_eq!(Size::parse("small"), Size::Minimal);
        assert_eq!(Size::parse("minimal"), Size::Minimal);
        assert_eq!(Size::parse("bar"), Size::Bar);
        assert_eq!(Size::parse("strip"), Size::Bar);
        assert_eq!(Size::parse("horizontal"), Size::Bar);
        assert_eq!(Size::parse("1"), Size::Normal);
        assert_eq!(Size::parse("medium"), Size::Normal);
        assert_eq!(Size::parse("normal"), Size::Normal);
        assert_eq!(Size::parse("compact"), Size::Normal);
        assert_eq!(Size::parse("COMPACT"), Size::Normal);
        assert_eq!(Size::parse("dev"), Size::Dev);
        assert_eq!(Size::parse("full"), Size::Dev);
        assert_eq!(Size::parse("detailed"), Size::Dev);
    }

    #[test]
    fn atomic_toggle_and_set_size_advance_epoch_across_off_to_same_mode() {
        let prev = TOGGLES.load(Ordering::Acquire);
        TOGGLES.store(0, Ordering::Release);
        assert_eq!(size(), Size::Off);
        toggle();
        assert_eq!(size(), Size::Minimal);
        toggle();
        assert_eq!(size(), Size::Bar);
        toggle();
        assert_eq!(size(), Size::Normal);
        let ep1 = toggle_epoch();
        set_size(Size::Off);
        assert_eq!(size(), Size::Off);
        set_size(Size::Normal);
        assert_eq!(size(), Size::Normal);
        assert!(
            toggle_epoch() > ep1,
            "Off -> same mode must advance toggle epoch"
        );
        // No-op set_size to same mode leaves epoch unchanged.
        let ep2 = toggle_epoch();
        set_size(Size::Normal);
        assert_eq!(toggle_epoch(), ep2);
        TOGGLES.store(prev, Ordering::Release);
    }

    #[test]
    fn zero_one_percent_low_waits_for_1000_samples_while_one_percent_starts_at_100() {
        let s99 = compute_ring_stats(vec![16.0; 99]);
        assert_eq!(s99.low_1_ms(), None);
        assert_eq!(s99.low_01_ms(), None);
        assert_eq!(s99.worst_ms(), None);

        let s100 = compute_ring_stats(vec![16.0; 100]);
        assert!(s100.low_1_ms().is_some());
        assert_eq!(s100.low_01_ms(), None);
        assert!(s100.worst_ms().is_some());

        let s999 = compute_ring_stats(vec![16.0; 999]);
        assert!(s999.low_1_ms().is_some());
        assert_eq!(s999.low_01_ms(), None);

        let s1000 = compute_ring_stats(vec![16.0; 1000]);
        assert!(s1000.low_1_ms().is_some());
        assert!(s1000.low_01_ms().is_some());
    }

    #[test]
    fn ring_stats_window_seconds_floors_below_60s_and_filters_nan_zero() {
        let empty = compute_ring_stats(std::iter::empty());
        assert_eq!(empty.hitch_threshold_ms, None);
        assert_eq!(empty.window_seconds(), 0);
        assert_eq!(empty.window_span_label(), None);

        // Zero and NaN must be ignored cleanly.
        let filtered = compute_ring_stats([0.0, -5.0, f32::NAN, f32::INFINITY, 500.0]);
        assert_eq!(filtered.count, 1);
        assert_eq!(filtered.window_seconds(), 0);
        assert_eq!(filtered.window_span_label().as_deref(), Some("<1s"));

        // 59.9 s must NOT claim 60s.
        let almost = compute_ring_stats(vec![100.0f32; 599]);
        assert_eq!(almost.window_seconds(), 59);
        assert_eq!(almost.window_span_label().as_deref(), Some("59s"));

        let mut samples = vec![10.0f32; 99];
        samples.push(30.0);
        let stats = compute_ring_stats(samples);
        assert_eq!(stats.hitch_threshold_ms, Some(25.0));
        assert_eq!(stats.hitches, 1);
        assert_eq!(stats.window_seconds(), 1);
        assert_eq!(stats.window_span_label().as_deref(), Some("1s"));

        let full = compute_ring_stats(vec![100.0f32; 600]);
        assert_eq!(full.window_seconds(), 60);
        assert_eq!(full.window_span_label().as_deref(), Some("60s"));
    }

    #[test]
    fn compute_shown_fps_distinguishes_proxy_and_present_rate_and_warmup() {
        use std::collections::VecDeque;
        use std::time::{Duration, Instant};

        let mut q = VecDeque::new();
        assert_eq!(sampler::compute_shown_fps(false, 2, Some(60.0), &q), None);

        let t0 = Instant::now();
        q.push_back((t0, 100));
        assert_eq!(sampler::compute_shown_fps(false, 2, Some(60.0), &q), None);

        q.push_back((t0 + Duration::from_secs(1), 218));
        let rate = sampler::compute_shown_fps(false, 2, Some(60.0), &q).unwrap();
        assert!((rate - 118.0).abs() < 1e-6);

        assert_eq!(sampler::compute_shown_fps(true, 2, None, &q), None);
        assert_eq!(sampler::compute_shown_fps(true, 2, Some(60.0), &q), Some(120.0));
        assert_eq!(sampler::compute_shown_fps(true, 1, Some(60.0), &q), None);
    }

    #[test]
    fn meter_seqlock_validates_fields_separately_and_expires_after_2s() {
        second_at(Some(96.0), 14.5, 16.6, 5.2, 10.1, 10_000);
        let s = read_meter_at(11_500).expect("fresh within 2s");
        assert_eq!(s.busy, Some(96.0));
        assert!((s.copied_mb.unwrap() - 14.5).abs() < 1e-3);
        let m = s.meter.expect("valid meter");
        assert!((m.frame_ms - 16.6).abs() < 1e-3);
        assert!((m.prepare_ms - 5.2).abs() < 1e-3);
        assert!((m.gpu_wait_ms - 10.1).abs() < 1e-3);

        // Expired after 2 s.
        assert_eq!(read_meter_at(12_001), None);

        // Missing clock (busy = None) still preserves valid timing rails.
        second_at(None, 3.0, 16.0, 14.0, 0.2, 20_000);
        let s2 = read_meter_at(20_500).expect("fresh without busy");
        assert_eq!(s2.busy, None);
        assert!(s2.meter.is_some());
    }

    #[test]
    fn bound_tracker_requires_two_distinct_consecutive_reports_and_resets_on_conflict() {
        let mut t = BoundTracker::default();
        let gpu_s = |serial: u64| {
            Some(MeterSample {
                serial,
                busy: Some(97.0),
                copied_mb: Some(1.0),
                meter: Some(Meter {
                    serial,
                    frame_ms: 16.0,
                    prepare_ms: 4.0,
                    gpu_wait_ms: 8.0,
                }),
            })
        };
        let cpu_s = |serial: u64| {
            Some(MeterSample {
                serial,
                busy: Some(60.0),
                copied_mb: Some(1.0),
                meter: Some(Meter {
                    serial,
                    frame_ms: 16.0,
                    prepare_ms: 13.5,
                    gpu_wait_ms: 0.4,
                }),
            })
        };

        // First report is pending, not confirmed.
        assert_eq!(t.update(gpu_s(1)), None);
        // Duplicate serial must not confirm!
        assert_eq!(t.update(gpu_s(1)), None);
        // Second distinct report confirms GPU bound.
        assert_eq!(t.update(gpu_s(2)), Some(Bound::Gpu));
        // Duplicate keeps confirmed.
        assert_eq!(t.update(gpu_s(2)), Some(Bound::Gpu));
        // Contradictory CPU report resets immediately (not confirmed yet).
        assert_eq!(t.update(cpu_s(3)), None);
        // Second consecutive CPU report confirms CPU bound.
        assert_eq!(t.update(cpu_s(4)), Some(Bound::Cpu));
        // Missing busy (no clock) resets.
        assert_eq!(
            t.update(Some(MeterSample {
                serial: 5,
                busy: None,
                copied_mb: None,
                meter: Some(Meter { serial: 5, frame_ms: 16.0, prepare_ms: 14.0, gpu_wait_ms: 0.2 }),
            })),
            None
        );
        // Low busy alone with high wait is inconclusive -> None.
        assert_eq!(
            classify_bound(
                40.0,
                Meter { serial: 6, frame_ms: 16.0, prepare_ms: 4.0, gpu_wait_ms: 8.0 }
            ),
            None
        );
        // Saturated wait (prep/wait overlapping or > frame) with high busy is GPU-bound.
        assert_eq!(
            classify_bound(
                98.0,
                Meter { serial: 7, frame_ms: 16.0, prepare_ms: 10.0, gpu_wait_ms: 18.0 }
            ),
            Some(Bound::Gpu)
        );
    }

    #[test]
    fn storage_rate_publishes_and_expires_after_2s() {
        let before = super::STORAGE_SERIAL.load(std::sync::atomic::Ordering::Acquire);
        publish_storage_at(
            StorageRate {
                requests_s: 120.5,
                destination_mb_s: 412.25,
            },
            30_000,
        );
        let after = super::STORAGE_SERIAL.load(std::sync::atomic::Ordering::Acquire);
        assert_eq!(after & 1, 0, "seqlock serial must end even after publication");
        assert!(after >= before + 2, "each publication must advance odd then even (+2)");
        let got = read_storage_at(31_000).expect("fresh storage rate");
        assert!((got.requests_s - 120.5).abs() < 1e-3);
        assert!((got.destination_mb_s - 412.25).abs() < 1e-3);
        assert_eq!(read_storage_at(32_001), None);
    }

    #[test]
    fn m4_storage_seqlock_rejects_odd_and_torn_reads() {
        use super::decode_storage_seqlock;
        let packed = u64::from(90.0f32.to_bits()) | (u64::from(300.0f32.to_bits()) << 32);

        // Uninitialized serial 0 -> None.
        assert_eq!(decode_storage_seqlock(0, packed, 10_000, 0, 10_500), None);
        // Odd serial (write in progress) -> None even if s1 == s2.
        assert_eq!(decode_storage_seqlock(3, packed, 10_000, 3, 10_500), None);
        // Torn read (serial advanced between s1 and s2) -> None.
        assert_eq!(decode_storage_seqlock(2, packed, 10_000, 3, 10_500), None);
        assert_eq!(decode_storage_seqlock(2, packed, 10_000, 4, 10_500), None);
        // Matching non-zero even serial -> accepted.
        let got = decode_storage_seqlock(4, packed, 10_000, 4, 10_500).expect("consistent even read");
        assert!((got.requests_s - 90.0).abs() < 1e-3);
        assert!((got.destination_mb_s - 300.0).abs() < 1e-3);
    }

    #[test]
    fn commit_id_and_uptime_and_latency_badge_format_honestly() {
        assert_eq!(format_commit_id("unknown"), None);
        assert_eq!(format_commit_id(""), None);
        assert_eq!(format_commit_id("not-hex!"), None);
        assert_eq!(format_commit_id("44ebcc3").as_deref(), Some("44ebcc3"));
        assert_eq!(
            format_commit_id("0123456789abcdef1234-dirty").as_deref(),
            Some("0123456789ab-dirty")
        );
        assert_eq!(format_uptime_hms(0), "00:00:00");
        assert_eq!(format_uptime_hms(3661), "01:01:01");
        assert_eq!(format_uptime_hms(25 * 3600 + 4 * 60 + 9), "25:04:09");

        assert_eq!(resolve_latency_badge(false, false, false), None);
        assert_eq!(resolve_latency_badge(true, false, false), Some("XeLL"));
        assert_eq!(resolve_latency_badge(false, true, false), Some("Reflex"));
        assert_eq!(resolve_latency_badge(false, false, true), Some("Anti-Lag 2"));
        assert_eq!(resolve_latency_badge(true, true, false), None);
        assert_eq!(resolve_latency_badge(true, true, true), None);
    }
}
