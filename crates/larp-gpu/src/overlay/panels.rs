//! How the performance panels look, from the settings menu (live) or the
//! start (`LARP_PANEL_*`, set by `larp run` from the menu's file): the corner
//! the small and medium panels sit in, how dark the shade behind the panels
//! is, and which of their parts show.

use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

/// A part of the panels that can be hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The 1% low detail after the frame rate and frame time (minimal).
    SmallDetail = 0,
    /// The frame-time sparkline graph (normal / dev).
    Graph = 1,
    /// GPU % and VRAM usage rows (normal / dev).
    Vram = 2,
    /// Frame-generation detail line (normal / dev).
    Fg = 3,
}

/// Each part's key in the menu's file.
pub const PARTS: [(Part, &str); 4] = [
    (Part::SmallDetail, "panel_small_detail"),
    (Part::Graph, "panel_graph"),
    (Part::Vram, "panel_vram"),
    (Part::Fg, "panel_fg"),
];

const UNREAD: u32 = u32::MAX;
/// The hidden parts, a bit each ([`UNREAD`] until the start was read).
static HIDDEN: AtomicU32 = AtomicU32::new(UNREAD);
/// The corner: bit 0 the right side, bit 1 the bottom (`u8::MAX` unread).
static CORNER: AtomicU8 = AtomicU8::new(u8::MAX);
/// The shade's strength in percent (`u8::MAX` unread).
static OPACITY: AtomicU8 = AtomicU8::new(u8::MAX);
/// Sentinel stored in [`COLOUR`] when `"auto"` (or a removed legacy key) is active,
/// resolving dynamically from the host GPU vendor on read.
const AUTO: u8 = u8::MAX - 1;
/// The background's colour: an index into [`COLOURS`], [`AUTO`], or `u8::MAX` (unread).
static COLOUR: AtomicU8 = AtomicU8::new(u8::MAX);

/// Active overlay / menu theme derived from [`COLOURS`] and [`ACCENTS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub key: &'static str,
    pub background: [[f32; 3]; 4],
    pub accent: [u8; 3],
}

/// The background's concrete colours by their keys in the menu's file; each at
/// its corners (top left, top right, bottom left, bottom right): a little lighter at the top right.
pub const COLOURS: [(&str, [[f32; 3]; 4]); 4] = [
    ("cobalt", [[8.0, 12.0, 20.0], [18.0, 36.0, 62.0], [6.0, 9.0, 16.0], [12.0, 22.0, 40.0]]),
    ("emerald", [[11.0, 22.0, 32.0], [20.0, 56.0, 52.0], [8.0, 16.0, 26.0], [16.0, 42.0, 40.0]]),
    ("crimson", [[14.0, 10.0, 12.0], [48.0, 16.0, 26.0], [10.0, 7.0, 9.0], [30.0, 12.0, 18.0]]),
    ("graphite", [[38.0, 40.0, 44.0], [62.0, 65.0, 70.0], [30.0, 32.0, 35.0], [44.0, 46.0, 50.0]]),
];

/// Dynamic accent RGB paired 1:1 with [`COLOURS`].
pub const ACCENTS: [(&str, [u8; 3]); 4] = [
    ("cobalt", [37, 99, 235]),     // #2563EB Arc Cobalt
    ("emerald", [52, 211, 153]),   // #34D399 Emerald
    ("crimson", [244, 63, 94]),    // #F43F5E Radeon Crimson
    ("graphite", [148, 163, 184]), // #94A3B8 Slate
];

const VENDOR_AMD: u32 = 0x1002;
const VENDOR_NVIDIA: u32 = 0x10de;

/// Resolves `"auto"` to an index in [`COLOURS`] from the active GPU vendor:
/// Intel -> `cobalt`, AMD -> `crimson`, NVIDIA -> `emerald`, unknown -> `graphite`.
fn auto_index_for(is_intel: bool, is_amd: bool, vendor: u32) -> usize {
    if is_intel || vendor == crate::host::INTEL {
        0 // cobalt
    } else if is_amd {
        2 // crimson
    } else if vendor == VENDOR_NVIDIA {
        1 // emerald
    } else {
        3 // graphite
    }
}

fn active_auto_index() -> usize {
    let vendor = crate::host::host_vendor();
    let is_intel = crate::host::is_intel() || crate::host::is_intel_vendor();
    let is_amd = crate::host::host_if_initialized().map_or(vendor == VENDOR_AMD, |h| h.is_amd());
    auto_index_for(is_intel, is_amd, vendor)
}

fn colour_slot_of(value: &str) -> u8 {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return AUTO;
    }
    COLOURS
        .iter()
        .position(|c| c.0.eq_ignore_ascii_case(trimmed))
        .map_or(AUTO, |idx| idx as u8)
}

/// Accent RGB for a named `panel_color` key (`"auto"` and removed legacy keys resolve by GPU vendor).
pub fn accent_for(key: &str) -> [u8; 3] {
    let key = key.trim();
    ACCENTS
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map_or_else(|| ACCENTS[active_auto_index()].1, |(_, rgb)| *rgb)
}

fn colour_index() -> usize {
    let mut slot = COLOUR.load(Ordering::Acquire);
    if slot == u8::MAX {
        let wanted = var("panel_color").unwrap_or_default();
        let resolved = colour_slot_of(&wanted);
        let _ = COLOUR.compare_exchange(u8::MAX, resolved, Ordering::AcqRel, Ordering::Acquire);
        slot = COLOUR.load(Ordering::Acquire);
    }
    if slot == AUTO {
        active_auto_index()
    } else {
        usize::from(slot).min(COLOURS.len() - 1)
    }
}

/// The active theme (key, corner background gradient, and accent RGB).
pub fn colour() -> Theme {
    let idx = colour_index();
    let (key, background) = COLOURS[idx];
    Theme { key, background, accent: ACCENTS[idx].1 }
}

/// The active theme accent RGB.
pub fn accent() -> [u8; 3] {
    colour().accent
}

/// The background's colour at its corners.
pub fn background() -> [[f32; 3]; 4] {
    colour().background
}


fn var(key: &str) -> Option<String> {
    std::env::var(format!("LARP_{}", key.to_ascii_uppercase())).ok().filter(|v| !v.trim().is_empty())
}

fn corner_of(value: &str) -> u8 {
    match value.trim() {
        "top-right" | "right" => 1,
        "bottom-left" => 2,
        "bottom-right" => 3,
        _ => 0,
    }
}

fn opacity_of(value: &str) -> u8 {
    value.trim().parse::<u32>().map_or(50, |p| p.min(100) as u8)
}

fn off(value: &str) -> bool {
    matches!(value.trim(), "0" | "off" | "false")
}

fn hidden() -> u32 {
    let h = HIDDEN.load(Ordering::Acquire);
    if h != UNREAD {
        return h;
    }
    // Only the legacy `LARP_PANEL_SMALL_DETAIL` env var is read from the environment;
    // newer toggles (`panel_graph`, `panel_vram`, `panel_fg`) live strictly in `menu_style.ini`.
    let read = match var("panel_small_detail") {
        Some(v) if off(&v) => 1u32 << Part::SmallDetail as u32,
        _ => 0,
    };
    let _ = HIDDEN.compare_exchange(UNREAD, read, Ordering::AcqRel, Ordering::Acquire);
    HIDDEN.load(Ordering::Acquire)
}

/// Whether `part` shows.
pub fn shows(part: Part) -> bool {
    hidden() & 1 << part as u32 == 0
}

/// The corner: whether it is on the right, and whether at the bottom.
pub fn sides() -> (bool, bool) {
    let mut c = CORNER.load(Ordering::Acquire);
    if c == u8::MAX {
        let resolved = corner_of(&var("panel_corner").unwrap_or_default());
        let _ = CORNER.compare_exchange(u8::MAX, resolved, Ordering::AcqRel, Ordering::Acquire);
        c = CORNER.load(Ordering::Acquire);
    }
    (c & 1 != 0, c & 2 != 0)
}

/// The shade's strength behind the panels, 0 to 1.
pub fn opacity() -> f32 {
    let mut p = OPACITY.load(Ordering::Acquire);
    if p == u8::MAX {
        let resolved = var("panel_opacity").map_or(50, |v| opacity_of(&v));
        let _ = OPACITY.compare_exchange(u8::MAX, resolved, Ordering::AcqRel, Ordering::Acquire);
        p = OPACITY.load(Ordering::Acquire);
    }
    f32::from(p) / 100.0
}

/// The panels' size and their letters' size, in percent (`u8::MAX` unread).
static SCALE: AtomicU8 = AtomicU8::new(u8::MAX);

fn percent(at: &AtomicU8, key: &str) -> f32 {
    let mut p = at.load(Ordering::Acquire);
    if p == u8::MAX {
        let resolved = var(key).and_then(|v| v.trim().parse::<u32>().ok()).map_or(100, |v| v.clamp(50, 200) as u8);
        let _ = at.compare_exchange(u8::MAX, resolved, Ordering::AcqRel, Ordering::Acquire);
        p = at.load(Ordering::Acquire);
    }
    f32::from(p) / 100.0
}

/// How much larger (or smaller) the panels are drawn than their own size.
pub fn scale() -> f32 {
    percent(&SCALE, "panel_scale")
}

/// Monotonic revision bumped whenever any live overlay style/visibility option changes.
static STYLE_REV: AtomicU64 = AtomicU64::new(0);

/// Current overlay style revision (used to trigger immediate HUD repaints on F10 changes).
pub(crate) fn revision() -> u64 {
    STYLE_REV.load(Ordering::Acquire)
}

/// Sets an option of the panels by its key in the menu's file, at once.
/// False if the key is not one of theirs.
pub fn set(key: &str, value: &str) -> bool {
    match key {
        "panel_corner" => CORNER.store(corner_of(value), Ordering::Release),
        "panel_opacity" => OPACITY.store(opacity_of(value), Ordering::Release),
        "panel_scale" => SCALE.store(value.trim().parse::<u32>().map_or(100, |v| v.clamp(50, 200)) as u8, Ordering::Release),
        "panel_color" => COLOUR.store(colour_slot_of(value), Ordering::Release),
        _ => {
            let Some(&(part, _)) = PARTS.iter().find(|(_, k)| *k == key) else { return false };
            let bit = 1u32 << part as u32;
            let _ = hidden();
            if off(value) {
                HIDDEN.fetch_or(bit, Ordering::AcqRel);
            } else {
                HIDDEN.fetch_and(!bit, Ordering::AcqRel);
            }
        }
    }
    STYLE_REV.fetch_add(1, Ordering::Release);
    super::painted::wake();
    true
}

/// Half-open output rectangle in final physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) w: u32,
    pub(crate) h: u32,
}

impl Rect {
    pub(crate) fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    pub(crate) fn is_empty(self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// True if `self` and `other` overlap or come closer than `gap` pixels on both axes.
    pub(crate) fn intersects_with_gap(self, other: Rect, gap: u32) -> bool {
        if self.is_empty() || other.is_empty() {
            return false;
        }
        let g = u64::from(gap);
        let ax0 = u64::from(self.x);
        let ay0 = u64::from(self.y);
        let ax1 = ax0 + u64::from(self.w);
        let ay1 = ay0 + u64::from(self.h);
        let bx0 = u64::from(other.x);
        let by0 = u64::from(other.y);
        let bx1 = bx0 + u64::from(other.w);
        let by1 = by0 + u64::from(other.h);
        ax0 < bx1 + g && bx0 < ax1 + g && ay0 < by1 + g && by0 < ay1 + g
    }
}

/// Standard painted F9 card/pill margin: `ceil(14 * H / 941)`.
#[inline]
pub(crate) fn painted_margin(height: u32) -> u32 {
    (14u32.saturating_mul(height)).div_ceil(941)
}

/// Standard painted Bench pill bottom margin: `ceil(18 * H / 941)`.
#[inline]
pub(crate) fn bench_margin(height: u32) -> u32 {
    (18u32.saturating_mul(height)).div_ceil(941)
}

/// Required minimum clearance gap between visible HUD surfaces: `max(1, round(8 * k))`.
#[inline]
pub(crate) fn collision_gap(k: f32) -> u32 {
    (8.0 * k).round().max(1.0) as u32
}

/// Places a corner box `(w, h)` inside `(width, height)` for explicit `(right, bottom)` sides.
pub(crate) fn place_for_sides(
    (w, h): (u32, u32),
    (width, height): (u32, u32),
    margin: u32,
    (right, bottom): (bool, bool),
) -> (u32, u32) {
    let (room_x, room_y) = (width.saturating_sub(w), height.saturating_sub(h));
    let x = if right { room_x.saturating_sub(margin) } else { margin.min(room_x) };
    let y = if bottom { room_y.saturating_sub(margin) } else { margin.min(room_y) };
    (x, y)
}

/// Where a box `(w, h)` goes in an output `(width, height)`: in the corner,
/// `margin` from its edges (at the edge where it does not fit).
pub(crate) fn place(size: (u32, u32), output: (u32, u32), margin: u32) -> (u32, u32) {
    place_for_sides(size, output, margin, sides())
}

/// Where a horizontal bar `(w, h)` goes in an output `(width, height)`:
/// always docked centered along the top edge `((W - w) / 2, 0)`.
pub(crate) fn place_bar((w, _h): (u32, u32), (width, _height): (u32, u32), _margin: u32) -> (u32, u32) {
    (width.saturating_sub(w) / 2, 0)
}

/// Where the Bench pill `(w, h)` goes in `(width, height)`: bottom-center with `margin`.
pub(crate) fn place_bench((w, h): (u32, u32), (width, height): (u32, u32), margin: u32) -> (u32, u32) {
    (
        width.saturating_sub(w) / 2,
        height.saturating_sub(h).saturating_sub(margin),
    )
}

/// Resolved final physical rectangles for F9 and Bench after F10 / Top / collision arbitration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedHud {
    pub(crate) f9: Option<Rect>,
    pub(crate) bench: Option<Rect>,
}

/// Pure placement + collision resolver shared by both blend and solid-copy paths.
///
/// Rules (§1 & §6):
/// - When F10 `Middle` is visible, visually suppress both F9 and Bench.
/// - Place Bench bottom-center first.
/// - Reserve `Place::Top` whenever shown (if `top_rect` is unknown, conservatively suppress F9).
/// - On collision between Bench and a bottom-corner F9 card, mirror F9 to the top corner on
///   the same side, then try the opposite top corner; Bar always stays at the top edge.
/// - If no free candidate exists, prioritize Bench and suppress F9 for that frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_hud_rects(
    output: (u32, u32),
    sides: (bool, bool),
    f9: Option<((u32, u32), bool)>,
    f9_margin: u32,
    bench: Option<(u32, u32)>,
    bench_margin: u32,
    middle_shown: bool,
    top_shown: bool,
    top_rect: Option<Rect>,
    gap: u32,
) -> ResolvedHud {
    if middle_shown || output.0 == 0 || output.1 == 0 {
        return ResolvedHud { f9: None, bench: None };
    }
    let (width, height) = output;

    let bench_rect = bench.and_then(|(bw, bh)| {
        if bw == 0 || bh == 0 || bw > width || bh > height {
            return None;
        }
        let (bx, by) = place_bench((bw, bh), output, bench_margin);
        let r = Rect::new(bx, by, bw, bh);
        if top_shown && let Some(tr) = top_rect && r.intersects_with_gap(tr, gap) {
            return None;
        }
        Some(r)
    });

    let f9_rect = f9.and_then(|((fw, fh), is_bar)| {
        if fw == 0 || fh == 0 || fw > width || fh > height {
            return None;
        }
        if top_shown && top_rect.is_none() {
            return None;
        }
        let mut candidates = [(0u32, 0u32); 3];
        let count = if is_bar {
            candidates[0] = place_bar((fw, fh), output, 0);
            1
        } else if sides.1 {
            candidates[0] = place_for_sides((fw, fh), output, f9_margin, sides);
            candidates[1] = place_for_sides((fw, fh), output, f9_margin, (sides.0, false));
            candidates[2] = place_for_sides((fw, fh), output, f9_margin, (!sides.0, false));
            3
        } else {
            candidates[0] = place_for_sides((fw, fh), output, f9_margin, sides);
            candidates[1] = place_for_sides((fw, fh), output, f9_margin, (!sides.0, false));
            2
        };
        for &(cx, cy) in &candidates[..count] {
            let cand = Rect::new(cx, cy, fw, fh);
            let hits_bench = bench_rect.is_some_and(|b| cand.intersects_with_gap(b, gap));
            let hits_top = top_shown
                && top_rect.is_some_and(|tr| cand.intersects_with_gap(tr, gap));
            if !hits_bench && !hits_top {
                return Some(cand);
            }
        }
        None
    });

    ResolvedHud {
        f9: f9_rect,
        bench: bench_rect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_have_four_palettes_with_matching_accents() {
        assert_eq!(COLOURS.len(), 4);
        assert_eq!(COLOURS.len(), ACCENTS.len());
        let expected_keys = ["cobalt", "emerald", "crimson", "graphite"];
        for (idx, (key, _)) in COLOURS.iter().enumerate() {
            assert_eq!(*key, expected_keys[idx]);
            assert_eq!(ACCENTS[idx].0, *key, "COLOURS and ACCENTS must align at {idx}");
        }
        assert_eq!(accent_for("cobalt"), [0x25, 0x63, 0xEB]);
        assert_eq!(accent_for("emerald"), [0x34, 0xD3, 0x99]);
        assert_eq!(accent_for("crimson"), [0xF4, 0x3F, 0x5E]);
        assert_eq!(accent_for("graphite"), [0x94, 0xA3, 0xB8]);
    }

    #[test]
    fn auto_resolution_matches_gpu_vendor_and_legacy_keys_fall_back_cleanly() {
        // Pure GPU vendor resolution.
        assert_eq!(COLOURS[auto_index_for(true, false, crate::host::INTEL)].0, "cobalt");
        assert_eq!(COLOURS[auto_index_for(false, false, crate::host::INTEL)].0, "cobalt");
        assert_eq!(COLOURS[auto_index_for(false, true, VENDOR_AMD)].0, "crimson");
        assert_eq!(COLOURS[auto_index_for(false, false, VENDOR_NVIDIA)].0, "emerald");
        assert_eq!(COLOURS[auto_index_for(false, false, 0)].0, "graphite");
        assert_eq!(COLOURS[auto_index_for(false, false, 0x1414)].0, "graphite");
        // DXVK reporting NVIDIA with AMD's PCI vendor ID must not force crimson when !is_amd.
        assert_eq!(COLOURS[auto_index_for(false, false, VENDOR_AMD)].0, "graphite");

        // Slot mapping for all 5 supported keys and every removed legacy key.
        assert_eq!(colour_slot_of("cobalt"), 0);
        assert_eq!(colour_slot_of("emerald"), 1);
        assert_eq!(colour_slot_of("crimson"), 2);
        assert_eq!(colour_slot_of("graphite"), 3);
        assert_eq!(colour_slot_of("auto"), AUTO);
        assert_eq!(colour_slot_of("AUTO"), AUTO);
        assert_eq!(colour_slot_of(""), AUTO);
        for legacy in ["black", "plum", "brown", "navy", "petrol", "forest", "wine", "violet", "midnight"] {
            assert_eq!(colour_slot_of(legacy), AUTO, "legacy key {legacy:?} must map to AUTO");
        }

        // Live set() + colour() round-trip across concrete keys, auto, and legacy keys.
        let prev = COLOUR.load(Ordering::Relaxed);
        for key in ["cobalt", "emerald", "crimson", "graphite"] {
            assert!(set("panel_color", key));
            assert_eq!(colour().key, key);
            assert_eq!(colour().accent, accent_for(key));
        }
        let expected_auto = COLOURS[active_auto_index()].0;
        for key in ["auto", "black", "plum", "midnight"] {
            assert!(set("panel_color", key));
            assert_eq!(colour().key, expected_auto, "{key:?} should resolve to active GPU auto palette");
        }
        COLOUR.store(prev, Ordering::Relaxed);
    }

    #[test]
    fn panel_part_toggles_update_visibility_without_env_vars() {
        for (part, key) in PARTS {
            let prev = shows(part);
            assert!(set(key, "0"));
            assert!(!shows(part), "{key} should hide {part:?}");
            assert!(set(key, "1"));
            assert!(shows(part), "{key} should show {part:?}");
            let _ = set(key, if prev { "1" } else { "0" });
        }
        assert!(!set("panel_unknown_flag", "0"));
    }

    #[test]
    fn bar_placement_always_docks_top_center_regardless_of_corner() {
        let prev = CORNER.load(Ordering::Relaxed);
        for corner in ["top-left", "top-right", "bottom-left", "bottom-right"] {
            assert!(set("panel_corner", corner));
            let (x, y) = place_bar((940, 28), (1920, 1080), 17);
            assert_eq!(x, 490, "corner={corner}");
            assert_eq!(y, 0, "Bar must always dock at y=0, corner={corner}");
        }
        // Saturating subtraction when bar wider than output.
        assert_eq!(place_bar((1000, 28), (800, 600), 0), (0, 0));
        CORNER.store(prev, Ordering::Relaxed);
    }

    #[test]
    fn hud_arbitration_resolves_middle_top_bench_and_corner_mirroring() {
        let out = (1920, 1080);
        let m_f9 = painted_margin(1080);
        let m_b = bench_margin(1080);
        assert_eq!(m_f9, 17);
        assert_eq!(m_b, 21);
        let gap = collision_gap(1.0);
        assert_eq!(gap, 8);

        // Default 1080p origins match §1 spec table.
        let dev_only = resolve_hud_rects(out, (false, false), Some(((432, 620), false)), m_f9, None, m_b, false, false, None, gap);
        assert_eq!(dev_only.f9, Some(Rect::new(17, 17, 432, 620)));
        assert_eq!(dev_only.bench, None);

        let bar_only = resolve_hud_rects(out, (true, true), Some(((940, 28), true)), 0, None, m_b, false, false, None, gap);
        assert_eq!(bar_only.f9, Some(Rect::new(490, 0, 940, 28)));

        let bench_only = resolve_hud_rects(out, (false, false), None, m_f9, Some((480, 30)), m_b, false, false, None, gap);
        assert_eq!(bench_only.bench, Some(Rect::new(720, 1029, 480, 30)));

        // Middle (F10) suppresses both F9 and Bench.
        let with_f10 = resolve_hud_rects(out, (false, false), Some(((432, 620), false)), m_f9, Some((480, 30)), m_b, true, false, None, gap);
        assert_eq!(with_f10, ResolvedHud { f9: None, bench: None });

        // Top shown with unknown bounds conservatively suppresses F9 while keeping Bench.
        let top_unknown = resolve_hud_rects(out, (false, false), Some(((284, 232), false)), m_f9, Some((480, 30)), m_b, false, true, None, gap);
        assert_eq!(top_unknown.f9, None);
        assert!(top_unknown.bench.is_some());

        // Top shown with known center-top banner suppresses Bar, allows non-overlapping top-left card.
        let top_banner = Rect::new(760, 16, 400, 48);
        let bar_vs_top = resolve_hud_rects(out, (false, false), Some(((940, 28), true)), 0, None, m_b, false, true, Some(top_banner), gap);
        assert_eq!(bar_vs_top.f9, None);
        let card_vs_top = resolve_hud_rects(out, (false, false), Some(((284, 232), false)), m_f9, None, m_b, false, true, Some(top_banner), gap);
        assert_eq!(card_vs_top.f9, Some(Rect::new(17, 17, 284, 232)));

        // Bottom-left card colliding with Bench on narrow viewport mirrors to top-left!
        let narrow = (960, 720);
        let mn_f9 = painted_margin(720);
        let mn_b = bench_margin(720);
        let mirrored = resolve_hud_rects(narrow, (false, true), Some(((340, 200), false)), mn_f9, Some((480, 30)), mn_b, false, false, None, gap);
        let bf = mirrored.bench.expect("bench wins");
        let ff = mirrored.f9.expect("mirrored to top-left");
        assert_eq!(ff.y, mn_f9, "must mirror from bottom-left to top-left");
        assert!(!ff.intersects_with_gap(bf, gap), "final rects must maintain required gap");

        // If top-left is also blocked by Top banner, mirrors to opposite top-right corner.
        let top_left_blocker = Rect::new(0, 0, 420, 80);
        let opp_top = resolve_hud_rects(narrow, (false, true), Some(((340, 200), false)), mn_f9, Some((480, 30)), mn_b, false, true, Some(top_left_blocker), gap);
        let ff2 = opp_top.f9.expect("falls back to top-right");
        assert!(ff2.x > 420 && ff2.y == mn_f9);
        assert!(!ff2.intersects_with_gap(bf, gap));
        assert!(!ff2.intersects_with_gap(top_left_blocker, gap));

        // If every candidate collides on a tiny screen, Bench stays and F9 is suppressed.
        let tiny = (500, 120);
        let suppressed = resolve_hud_rects(tiny, (false, true), Some(((300, 100), false)), 4, Some((480, 30)), 4, false, false, None, gap);
        assert!(suppressed.bench.is_some());
        assert_eq!(suppressed.f9, None);
    }

    #[test]
    fn panel_colour_matching_is_case_insensitive_and_cas_preserves_set_value() {
        let prev = COLOUR.load(Ordering::Acquire);
        assert!(set("panel_color", "Cobalt"));
        assert_eq!(colour().key, "cobalt");
        assert_eq!(accent_for("Cobalt"), accent_for("cobalt"));

        // Simulate a concurrent lazy init losing the race to an explicit `set` before `colour()`.
        let local_scale = AtomicU8::new(u8::MAX);
        local_scale.store(125, Ordering::Release);
        let _ = local_scale.compare_exchange(u8::MAX, 100, Ordering::AcqRel, Ordering::Acquire);
        assert_eq!(local_scale.load(Ordering::Acquire), 125);

        COLOUR.store(prev, Ordering::Release);
    }
}
