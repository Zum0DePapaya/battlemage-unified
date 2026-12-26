//! Anti-aliased 32-bit premultiplied RGBA vector + TrueType canvas for the in-game `F9` HUD.
//! Uses embedded `Open Sans` (labels/UI) and `JetBrains Mono` (strictly tabular numbers) with
//! automatic CJK fallback (`Microsoft YaHei UI` / `Microsoft JhengHei UI`) so non-Latin scripts
//! never render as tofu boxes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::super::fonts;

/// Hard upper bound on cached rasterized string masks per painting thread so live FPS/ms
/// counters never grow unboundedly over multi-hour sessions.
pub(crate) const MAX_CACHE_ENTRIES: usize = 512;

/// A premultiplied RGBA picture (bytes R, G, B, A).
pub(crate) struct Canvas {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

/// Logical typography face for HUD text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum Face {
    /// Embedded `Open Sans` (fallback `Segoe UI`) for crisp UI labels and headings.
    #[default]
    Ui,
    /// Embedded `JetBrains Mono` (fallback `Consolas`) for strictly aligned tabular figures.
    Mono,
    /// System CJK face (`Microsoft YaHei UI` / `Microsoft JhengHei UI`) for wide glyphs.
    Cjk,
}

impl Face {
    fn family(self) -> &'static str {
        match self {
            Face::Ui => fonts::ui_face(),
            Face::Mono => fonts::mono_face(),
            Face::Cjk => fonts::cjk_face(),
        }
    }
}

/// Horizontal text alignment relative to `x`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Align {
    Left,
    Right,
    #[allow(dead_code)]
    Center,
}

/// Signed distance to a rounded rectangle centered at `(cx, cy)` with half-extents `(hx, hy)`
/// and corner radius `r`. Negative inside, positive outside.
#[inline]
fn sdf_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    out + inside - r
}

/// Distance from point `(px, py)` to line segment `(ax, ay)-(bx, by)`.
#[inline]
fn dist_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 1e-6 {
        (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (qx, qy) = (ax + t * dx, ay + t * dy);
    ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
}

/// Groups per-core utilization percentages into at most `max_bars` consecutive
/// proportional buckets (arithmetic mean per bucket) when `values.len() > max_bars`.
/// Returns `(grouped_values, was_grouped)`.
pub(crate) fn group_core_loads(values: &[f32], max_bars: usize) -> (Vec<f32>, bool) {
    let n = values.len();
    if n == 0 {
        return (Vec::new(), false);
    }
    let cap = max_bars.max(1);
    if n <= cap {
        let cleaned = values
            .iter()
            .map(|&v| if v.is_finite() { v.clamp(0.0, 100.0) } else { 0.0 })
            .collect();
        return (cleaned, false);
    }
    let mut out = Vec::with_capacity(cap);
    for g in 0..cap {
        let start = g * n / cap;
        let end = ((g + 1) * n / cap).max(start + 1).min(n);
        let mut sum = 0.0f64;
        for &v in &values[start..end] {
            if v.is_finite() {
                sum += f64::from(v.clamp(0.0, 100.0));
            }
        }
        out.push((sum / (end - start) as f64) as f32);
    }
    (out, true)
}

/// Computes the maximum number of core bars that fit inside a recessed core bar
/// box of total width `w` (physical pixels): `floor((inner_w + 1) / 2.5)`.
pub(crate) fn max_core_bar_count(w: f32) -> usize {
    let inner_w = (w - 4.0).max(1.0);
    (((inner_w + 1.0) / 2.5).floor() as usize).max(1)
}

impl Canvas {
    pub fn new(w: u32, h: u32) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![0; (w as usize) * (h as usize) * 4],
        }
    }

    /// `color` at `alpha` over what is there, at one pixel (premultiplied-alpha Porter-Duff over).
    #[inline]
    pub fn put(&mut self, x: i32, y: i32, [r, g, b]: [u8; 3], alpha: f32) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 || alpha <= 0.0 {
            return;
        }
        let a = alpha.min(1.0);
        let i = ((y as u32 * self.w + x as u32) * 4) as usize;
        let keep = 1.0 - a;
        let p = &mut self.px[i..i + 4];
        p[0] = (f32::from(r) * a + f32::from(p[0]) * keep).round() as u8;
        p[1] = (f32::from(g) * a + f32::from(p[1]) * keep).round() as u8;
        p[2] = (f32::from(b) * a + f32::from(p[2]) * keep).round() as u8;
        p[3] = (255.0 * a + f32::from(p[3]) * keep).round() as u8;
    }

    /// Subpixel-covered axis-aligned rectangle.
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [u8; 3], alpha: f32) {
        if w <= 0.0 || h <= 0.0 || alpha <= 0.0 {
            return;
        }
        let (x1, y1) = (x + w, y + h);
        let ix0 = (x.floor() as i32).max(0);
        let iy0 = (y.floor() as i32).max(0);
        let ix1 = (x1.ceil() as i32).min(self.w as i32);
        let iy1 = (y1.ceil() as i32).min(self.h as i32);
        for py in iy0..iy1 {
            let cy = (y1.min(py as f32 + 1.0) - y.max(py as f32)).clamp(0.0, 1.0);
            for px in ix0..ix1 {
                let cx = (x1.min(px as f32 + 1.0) - x.max(px as f32)).clamp(0.0, 1.0);
                let cov = cx * cy;
                if cov > 0.0 {
                    self.put(px, py, color, alpha * cov);
                }
            }
        }
    }

    /// Anti-aliased filled rounded rectangle.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: [u8; 3],
        alpha: f32,
    ) {
        if w <= 0.0 || h <= 0.0 || alpha <= 0.0 {
            return;
        }
        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let (cx, cy, hx, hy) = (x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5);
        let ix0 = (x.floor() as i32 - 1).max(0);
        let iy0 = (y.floor() as i32 - 1).max(0);
        let ix1 = ((x + w).ceil() as i32 + 1).min(self.w as i32);
        let iy1 = ((y + h).ceil() as i32 + 1).min(self.h as i32);
        for py in iy0..iy1 {
            let sy = py as f32 + 0.5;
            for px in ix0..ix1 {
                let sx = px as f32 + 0.5;
                let d = sdf_rounded_box(sx, sy, cx, cy, hx, hy, r);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.put(px, py, color, alpha * cov);
                }
            }
        }
    }

    /// Anti-aliased rounded obsidian glass card with subtle bilinear theme corner gradient.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_glass_card(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        corners: [[f32; 3]; 4],
        alpha: f32,
    ) {
        if w <= 0.0 || h <= 0.0 || alpha <= 0.0 {
            return;
        }
        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let (cx, cy, hx, hy) = (x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5);
        let ix0 = (x.floor() as i32 - 1).max(0);
        let iy0 = (y.floor() as i32 - 1).max(0);
        let ix1 = ((x + w).ceil() as i32 + 1).min(self.w as i32);
        let iy1 = ((y + h).ceil() as i32 + 1).min(self.h as i32);
        let inv_w = 1.0 / w.max(1.0);
        let inv_h = 1.0 / h.max(1.0);
        for py in iy0..iy1 {
            let sy = py as f32 + 0.5;
            let fy = ((sy - y) * inv_h).clamp(0.0, 1.0);
            for px in ix0..ix1 {
                let sx = px as f32 + 0.5;
                let d = sdf_rounded_box(sx, sy, cx, cy, hx, hy, r);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let fx = ((sx - x) * inv_w).clamp(0.0, 1.0);
                let mut rgb = [0u8; 3];
                for c in 0..3 {
                    let top = corners[0][c] + (corners[1][c] - corners[0][c]) * fx;
                    let bot = corners[2][c] + (corners[3][c] - corners[2][c]) * fx;
                    // Ground into obsidian #0C0E16 while preserving subtle theme tint.
                    let base = (top + (bot - top) * fy) * 0.16 + [12.0, 14.0, 22.0][c];
                    rgb[c] = base.round().clamp(6.0, 36.0) as u8;
                }
                self.put(px, py, rgb, alpha * cov);
            }
        }
    }

    /// Anti-aliased inner 1px (or `thickness` px) rounded rectangle border.
    #[allow(clippy::too_many_arguments)]
    pub fn stroke_rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        thickness: f32,
        color: [u8; 3],
        alpha: f32,
    ) {
        if w <= 0.0 || h <= 0.0 || thickness <= 0.0 || alpha <= 0.0 {
            return;
        }
        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let (cx, cy, hx, hy) = (x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5);
        let ix0 = (x.floor() as i32 - 1).max(0);
        let iy0 = (y.floor() as i32 - 1).max(0);
        let ix1 = ((x + w).ceil() as i32 + 1).min(self.w as i32);
        let iy1 = ((y + h).ceil() as i32 + 1).min(self.h as i32);
        for py in iy0..iy1 {
            let sy = py as f32 + 0.5;
            for px in ix0..ix1 {
                let sx = px as f32 + 0.5;
                let d = sdf_rounded_box(sx, sy, cx, cy, hx, hy, r);
                let outer = (0.5 - d).clamp(0.0, 1.0);
                let inner = (0.5 - (d + thickness)).clamp(0.0, 1.0);
                let cov = (outer - inner).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.put(px, py, color, alpha * cov);
                }
            }
        }
    }

    /// Crisp accent bar clipped cleanly inside the top edge of a rounded card.
    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn fill_top_accent_bar(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        bar_h: f32,
        color: [u8; 3],
        alpha: f32,
    ) {
        if w <= 0.0 || bar_h <= 0.0 || alpha <= 0.0 {
            return;
        }
        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let (cx, cy, hx, hy) = (x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5);
        let y_end = y + bar_h;
        let ix0 = (x.floor() as i32 - 1).max(0);
        let iy0 = (y.floor() as i32 - 1).max(0);
        let ix1 = ((x + w).ceil() as i32 + 1).min(self.w as i32);
        let iy1 = (y_end.ceil() as i32 + 1).min(self.h as i32);
        for py in iy0..iy1 {
            let sy = py as f32 + 0.5;
            let bar_cov = (y_end - py as f32).clamp(0.0, 1.0);
            if bar_cov <= 0.0 {
                continue;
            }
            for px in ix0..ix1 {
                let sx = px as f32 + 0.5;
                let d = sdf_rounded_box(sx, sy, cx, cy, hx, hy, r);
                let cov = (0.5 - d).clamp(0.0, 1.0) * bar_cov;
                if cov > 0.0 {
                    self.put(px, py, color, alpha * cov);
                }
            }
        }
    }

    /// Crisp left accent stripe clipped cleanly inside the left edge of a rounded pill/card.
    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn fill_left_accent_stripe(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        stripe_w: f32,
        color: [u8; 3],
        alpha: f32,
    ) {
        if h <= 0.0 || stripe_w <= 0.0 || alpha <= 0.0 {
            return;
        }
        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let (cx, cy, hx, hy) = (x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5);
        let x_end = x + stripe_w;
        let ix0 = (x.floor() as i32 - 1).max(0);
        let iy0 = (y.floor() as i32 - 1).max(0);
        let ix1 = (x_end.ceil() as i32 + 1).min(self.w as i32);
        let iy1 = ((y + h).ceil() as i32 + 1).min(self.h as i32);
        for py in iy0..iy1 {
            let sy = py as f32 + 0.5;
            for px in ix0..ix1 {
                let sx = px as f32 + 0.5;
                let stripe_cov = (x_end - px as f32).clamp(0.0, 1.0);
                if stripe_cov <= 0.0 {
                    continue;
                }
                let d = sdf_rounded_box(sx, sy, cx, cy, hx, hy, r);
                let cov = (0.5 - d).clamp(0.0, 1.0) * stripe_cov;
                if cov > 0.0 {
                    self.put(px, py, color, alpha * cov);
                }
            }
        }
    }

    /// Anti-aliased circular progress ring gauge starting clockwise from 12 o'clock.
    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn draw_ring_gauge(
        &mut self,
        cx: f32,
        cy: f32,
        outer_r: f32,
        thickness: f32,
        fraction: f32,
        color: [u8; 3],
    ) {
        if outer_r <= 2.0 || thickness <= 0.5 {
            return;
        }
        let inner_r = (outer_r - thickness).max(0.0);
        let mid_r = (outer_r + inner_r) * 0.5;
        let half_t = thickness * 0.5;
        let frac = fraction.clamp(0.0, 1.0);
        let ix0 = ((cx - outer_r).floor() as i32 - 1).max(0);
        let iy0 = ((cy - outer_r).floor() as i32 - 1).max(0);
        let ix1 = ((cx + outer_r).ceil() as i32 + 1).min(self.w as i32);
        let iy1 = ((cy + outer_r).ceil() as i32 + 1).min(self.h as i32);
        let tau = std::f32::consts::TAU;
        for py in iy0..iy1 {
            let dy = py as f32 + 0.5 - cy;
            for px in ix0..ix1 {
                let dx = px as f32 + 0.5 - cx;
                let dist = (dx * dx + dy * dy).sqrt();
                let ring_d = (dist - mid_r).abs() - half_t;
                let cov = (0.5 - ring_d).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                self.put(px, py, [225, 226, 237], 0.14 * cov);
                if frac > 0.0 {
                    let mut angle = dy.atan2(dx) + std::f32::consts::FRAC_PI_2;
                    if angle < 0.0 {
                        angle += tau;
                    }
                    if angle / tau <= frac {
                        self.put(px, py, color, 0.96 * cov);
                    }
                }
            }
        }
    }

    /// Compact vertical per-core utilization bars inside a subtle recessed slot.
    /// True-zero: 0% utilization draws only the faint track with zero colored fill.
    /// When logical processors exceed `floor((inner_w + 1) / 2.5)`, groups consecutive
    /// indices proportionally and returns `true` so the caller can label `"LP groups"`.
    pub fn draw_core_bars(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        values: &[f32],
        color: [u8; 3],
    ) -> bool {
        if w < 6.0 || h < 6.0 || values.is_empty() {
            return false;
        }
        self.fill_rounded_rect(x, y, w, h, 3.0, [12, 14, 22], 0.55);
        self.stroke_rounded_rect(x, y, w, h, 3.0, 1.0, [225, 226, 237], 0.09);
        let pad = 2.0;
        let inner_w = (w - pad * 2.0).max(1.0);
        let inner_h = (h - pad * 2.0).max(1.0);
        let max_bars = max_core_bar_count(w);
        let (bars, grouped) = group_core_loads(values, max_bars);
        let n = bars.len();
        let gap = if n > 16 { 1.0 } else { 1.5 };
        let bar_w = ((inner_w - gap * (n.saturating_sub(1)) as f32) / n as f32).max(1.0);
        for (i, &pct) in bars.iter().enumerate() {
            let bx = x + pad + i as f32 * (bar_w + gap);
            self.fill_rect(bx, y + pad, bar_w, inner_h, [255, 255, 255], 0.05);
            if !(pct.is_finite() && pct > 0.0) {
                continue;
            }
            let frac = (pct / 100.0).clamp(0.0, 1.0);
            let bh = inner_h * frac;
            if bh <= 0.0 {
                continue;
            }
            let by = y + pad + inner_h - bh;
            let bar_col = if pct >= 95.0 {
                [248, 113, 113]
            } else if pct >= 85.0 {
                [251, 191, 36]
            } else {
                color
            };
            self.fill_rect(bx, by, bar_w, bh, bar_col, 0.92);
        }
        grouped
    }

    /// Anti-aliased filled circle.
    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, color: [u8; 3], alpha: f32) {
        if r <= 0.0 || alpha <= 0.0 {
            return;
        }
        let ix0 = ((cx - r).floor() as i32 - 1).max(0);
        let iy0 = ((cy - r).floor() as i32 - 1).max(0);
        let ix1 = ((cx + r).ceil() as i32 + 1).min(self.w as i32);
        let iy1 = ((cy + r).ceil() as i32 + 1).min(self.h as i32);
        for py in iy0..iy1 {
            let sy = py as f32 + 0.5;
            for px in ix0..ix1 {
                let sx = px as f32 + 0.5;
                let d = ((sx - cx).powi(2) + (sy - cy).powi(2)).sqrt() - r;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.put(px, py, color, alpha * cov);
                }
            }
        }
    }

    /// Cyan frame-time trace graph with linear cyan area fill (`0.20 -> 0`),
    /// optional amber dashed `1%` low guide + right-gutter `"1%"` label (full graph),
    /// and amber peak-tip coloring strictly above `hitch_threshold_ms` within 4 dp
    /// vertically of each peak. No invented refresh-rate guide lines.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_area_graph(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        samples: &[f32],
        hitch_threshold_ms: Option<f32>,
        low_1_ms: Option<f32>,
        k: f32,
        compact: bool,
    ) {
        const CYAN: [u8; 3] = [70, 211, 255];
        const AMBER: [u8; 3] = [251, 191, 36];

        if w < 6.0 || h < 6.0 {
            return;
        }
        let k = k.max(0.25);
        let rad = (if compact { 3.0 } else { 5.0 }) * k;
        self.fill_rounded_rect(x, y, w, h, rad, [12, 14, 22], if compact { 0.62 } else { 0.72 });
        self.stroke_rounded_rect(x, y, w, h, rad, 1.0, [225, 226, 237], 0.10);

        let pad = (if compact { 2.0 } else { 3.0 }) * k;
        let valid_low = (!compact)
            .then(|| low_1_ms.filter(|v| v.is_finite() && *v > 0.0))
            .flatten();
        let gutter_w = if valid_low.is_some() { 24.0 * k } else { 0.0 };
        let gx = x + pad;
        let gy = y + pad;
        let gw = (w - 2.0 * pad - gutter_w).max(1.0);
        let gh = (h - 2.0 * pad).max(1.0);
        // Reserve top 18% headroom on full-size graphs.
        let plot_h = if compact { gh } else { gh * 0.82 };
        let bottom_y = gy + gh;

        // Keep chronological order of finite positive samples.
        let valid: Vec<f32> = samples
            .iter()
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
            .collect();
        if valid.is_empty() {
            return;
        }

        // Proportional max-preserving bin downsampling when samples exceed plot columns.
        let cols = (gw.floor() as usize).max(1);
        let plotted: Vec<f32> = if valid.len() > cols {
            let n = valid.len();
            (0..cols)
                .map(|b| {
                    let start = b * n / cols;
                    let end = ((b + 1) * n / cols).max(start + 1).min(n);
                    valid[start..end]
                        .iter()
                        .copied()
                        .fold(0.0f32, f32::max)
                })
                .collect()
        } else {
            valid
        };

        let max_vis = plotted.iter().copied().fold(0.0f32, f32::max);
        let max_all = valid_low.map_or(max_vis, |l| max_vis.max(l));
        let top_ms = (1.05 * max_all).max(1e-3);
        let y_of = |ms: f32| bottom_y - plot_h * (ms / top_ms);

        // 1. Behind stroke: amber dashed 1% low line (4dp on / 3dp off, 1 physical px high)
        //    + right-gutter "1%" label centered vertically on the line, clamped inside well.
        if let Some(low_ms) = valid_low {
            let ly = y_of(low_ms).round().clamp(gy, (bottom_y - 1.0).max(gy));
            let dash_on = (4.0 * k).max(1.0);
            let dash_off = (3.0 * k).max(1.0);
            let step = dash_on + dash_off;
            let mut dx = gx;
            let x_end = gx + gw;
            while dx < x_end {
                let seg_w = dash_on.min(x_end - dx);
                self.fill_rect(dx, ly, seg_w, 1.0, AMBER, 0.70);
                dx += step;
            }
            let lbl_sz = 10.0 * k;
            let (_, lh) = Canvas::measure(Face::Ui, lbl_sz, 700, "1%");
            let label_y = (ly - lh * 0.5).clamp(gy, (bottom_y - lh).max(gy)).round();
            let label_x = gx + gw + gutter_w * 0.5;
            self.text(
                Face::Ui,
                label_x,
                label_y,
                lbl_sz,
                700,
                AMBER,
                0.95,
                Align::Center,
                false,
                "1%",
            );
        }

        // Build plotted points: x from inner left to last inner pixel; single point at right.
        let m = plotted.len();
        let x_span = (gw - 1.0).max(0.0);
        let pts: Vec<(f32, f32, f32)> = plotted
            .iter()
            .enumerate()
            .map(|(i, &ms)| {
                let px = if m == 1 {
                    gx + x_span
                } else {
                    gx + i as f32 * x_span / (m - 1) as f32
                };
                let py = y_of(ms).clamp(gy, bottom_y);
                (px, py, ms)
            })
            .collect();

        // 2. Cyan area fill fading linearly from 0.20 at the trace to 0 at bottom.
        let iy_bot = (bottom_y.ceil() as i32).min(self.h as i32);
        if m == 1 {
            let (px_f, curve_y, _) = pts[0];
            let px = (px_f.floor() as i32).clamp(0, (self.w as i32) - 1);
            let span = (bottom_y - curve_y).max(1.0);
            let iy_top = (curve_y.floor() as i32).max(gy.floor() as i32).max(0);
            for py in iy_top..iy_bot {
                let sy = py as f32 + 0.5;
                if sy < curve_y {
                    continue;
                }
                let t = ((sy - curve_y) / span).clamp(0.0, 1.0);
                let a = 0.20 * (1.0 - t);
                if a > 0.0 {
                    self.put(px, py, CYAN, a);
                }
            }
        } else {
            let step_x = x_span / (m - 1) as f32;
            let ix0 = (gx.floor() as i32).max(0);
            let ix1 = ((gx + gw).ceil() as i32).min(self.w as i32);
            for px in ix0..ix1 {
                let sx = px as f32 + 0.5;
                let rel = if step_x > 1e-6 {
                    ((sx - gx) / step_x).clamp(0.0, (m - 1) as f32)
                } else {
                    0.0
                };
                let i0 = (rel.floor() as usize).min(m - 1);
                let i1 = (i0 + 1).min(m - 1);
                let frac = rel - i0 as f32;
                let curve_y = pts[i0].1 + (pts[i1].1 - pts[i0].1) * frac;
                let span = (bottom_y - curve_y).max(1.0);
                let iy_top = (curve_y.floor() as i32).max(gy.floor() as i32).max(0);
                for py in iy_top..iy_bot {
                    let sy = py as f32 + 0.5;
                    if sy < curve_y {
                        continue;
                    }
                    let t = ((sy - curve_y) / span).clamp(0.0, 1.0);
                    let a = 0.20 * (1.0 - t);
                    if a > 0.0 {
                        self.put(px, py, CYAN, a);
                    }
                }
            }
        }

        // 3. Anti-aliased 1.3dp cyan top stroke along the trace.
        let half_w = (0.65 * k).max(0.5);
        let draw_seg = |this: &mut Canvas, ax: f32, ay: f32, bx: f32, by: f32, col: [u8; 3]| {
            let sx0 = (ax.min(bx) - half_w - 1.0).floor() as i32;
            let sx1 = (ax.max(bx) + half_w + 1.0).ceil() as i32;
            let sy0 = (ay.min(by) - half_w - 1.0).floor() as i32;
            let sy1 = (ay.max(by) + half_w + 1.0).ceil() as i32;
            for py in sy0.max(0)..sy1.min(this.h as i32) {
                for px in sx0.max(0)..sx1.min(this.w as i32) {
                    let d = dist_segment(px as f32 + 0.5, py as f32 + 0.5, ax, ay, bx, by);
                    let cov = (half_w + 0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        this.put(px, py, col, 0.96 * cov);
                    }
                }
            }
        };

        if m == 1 {
            self.fill_circle(pts[0].0, pts[0].1, half_w + 0.35, CYAN, 0.96);
        } else {
            for seg in pts.windows(2) {
                draw_seg(self, seg[0].0, seg[0].1, seg[1].0, seg[1].1, CYAN);
            }
        }

        // 4. Amber peak-tip coloring strictly above hitch_threshold_ms and within 4dp vertically
        //    of each qualifying peak endpoint, intersected linearly along adjacent segments.
        if let Some(thresh_ms) = hitch_threshold_ms.filter(|t| t.is_finite() && *t > 0.0) {
            let y_thresh = y_of(thresh_ms);
            let tip_depth = 4.0 * k;
            if m == 1 {
                if pts[0].2 > thresh_ms {
                    self.fill_circle(pts[0].0, pts[0].1, half_w + 0.35, AMBER, 0.96);
                }
            } else {
                for i in 0..m {
                    let (ax, ay, ms) = pts[i];
                    if ms <= thresh_ms {
                        continue;
                    }
                    // Recolor only y in [ay, min(y_thresh, ay + 4dp)].
                    let y_limit = y_thresh.min(ay + tip_depth);
                    if y_limit < ay {
                        continue;
                    }
                    for neighbor in [i.checked_sub(1), (i + 1 < m).then_some(i + 1)]
                        .into_iter()
                        .flatten()
                    {
                        let (bx, by, _) = pts[neighbor];
                        let (ex, ey) = if by <= y_limit {
                            (bx, by)
                        } else {
                            let dy = by - ay;
                            let t = if dy.abs() > 1e-6 {
                                ((y_limit - ay) / dy).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            (ax + t * (bx - ax), y_limit)
                        };
                        draw_seg(self, ax, ay, ex, ey, AMBER);
                    }
                }
            }
        }
    }

    /// Sleek horizontal progress bar (optionally segmented) with an optional target-budget tick.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_progress_bar(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        fraction: f32,
        color: [u8; 3],
        target_mark: Option<f32>,
        segmented: bool,
    ) {
        if w <= 2.0 || h <= 1.0 {
            return;
        }
        let r = h * 0.5;
        self.fill_rounded_rect(x, y, w, h, r, [255, 255, 255], 0.10);
        let fill_w = (w * fraction.clamp(0.0, 1.0)).min(w);
        if fill_w >= 1.5 {
            self.fill_rounded_rect(x, y, fill_w, h, r, color, 0.94);
        }
        // Subtle segment divider ticks for the VRAM bar.
        if segmented && w >= 40.0 {
            const SEGMENTS: usize = 8;
            for i in 1..SEGMENTS {
                let tx = x + w * (i as f32 / SEGMENTS as f32);
                self.fill_rect(tx, y, 1.0, h, [8, 12, 20], 0.55);
            }
        }
        if let Some(mark) = target_mark
            && mark > 0.0
            && mark < 1.0
        {
            let mx = (x + w * mark).clamp(x + 0.75, x + w - 0.75);
            self.fill_rect(mx - 0.75, y - 1.5, 1.5, h + 3.0, [248, 250, 252], 0.92);
        }
    }

    /// Multi-segment stacked bar for Dev memory pool overview, with optional 2px white `Target`
    /// tick mark and `Budget` tick mark.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_stacked_bar(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        parts: &[(f32, [u8; 3])],
        target_mark: Option<f32>,
        budget_mark: Option<f32>,
    ) {
        if w <= 2.0 || h <= 1.0 {
            return;
        }
        let r = h * 0.5;
        self.fill_rounded_rect(x, y, w, h, r, [255, 255, 255], 0.10);
        let (cx, cy, hx, hy) = (x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5);
        let mut acc_frac = 0.0f64;
        for &(frac, col) in parts {
            let f = f64::from(frac.max(0.0));
            if f <= 0.0 {
                continue;
            }
            let x_start = x + w * acc_frac as f32;
            acc_frac = (acc_frac + f).min(1.0);
            let x_end = (x + w * acc_frac as f32).min(x + w);
            if x_end <= x_start {
                continue;
            }
            let ix0 = (x_start.floor() as i32).max(0);
            let ix1 = (x_end.ceil() as i32).min(self.w as i32);
            let iy0 = (y.floor() as i32).max(0);
            let iy1 = ((y + h).ceil() as i32).min(self.h as i32);
            for py in iy0..iy1 {
                let sy = py as f32 + 0.5;
                for px in ix0..ix1 {
                    let sx = px as f32 + 0.5;
                    let seg_cov = (x_end.min(px as f32 + 1.0) - x_start.max(px as f32)).clamp(0.0, 1.0);
                    if seg_cov <= 0.0 {
                        continue;
                    }
                    let d = sdf_rounded_box(sx, sy, cx, cy, hx, hy, r);
                    let mask = (0.5 - d).clamp(0.0, 1.0);
                    if mask > 0.0 {
                        self.put(px, py, col, 0.92 * mask * seg_cov);
                    }
                }
            }
            if acc_frac >= 1.0 {
                break;
            }
        }
        if let Some(mark) = budget_mark
            && mark > 0.0
            && mark < 1.0
        {
            let mx = (x + w * mark).clamp(x + 0.75, x + w - 0.75);
            self.fill_rect(mx - 0.75, y - 1.5, 1.5, h + 3.0, [225, 226, 237], 0.65);
        }
        if let Some(mark) = target_mark
            && mark > 0.0
            && mark < 1.0
        {
            let mx = (x + w * mark).clamp(x + 1.0, x + w - 1.0);
            self.fill_rect(mx - 1.0, y - 2.0, 2.0, h + 4.0, [255, 255, 255], 0.96);
        }
    }

    /// Measures `(advance_width, line_height)` for `text` without drawing it.
    pub fn measure(face: Face, size: f32, weight: i32, text: &str) -> (f32, f32) {
        if text.is_empty() {
            return (0.0, size);
        }
        let resolved = if fonts::needs_cjk_fallback(text) { Face::Cjk } else { face };
        GDI.with(|g| {
            let mut g = g.borrow_mut();
            let g = g.get_or_insert_with(Gdi::new);
            g.choose(resolved);
            g.cached(size, weight, text)
                .map_or((0.0, size), |m| (m.advance, m.height as f32))
        })
    }

    /// Draws anti-aliased `text` using `face` (automatically routing wide/CJK text to system CJK
    /// fallback) with optional subtle legibility drop-shadow. Returns typographic advance width.
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        face: Face,
        x: f32,
        y: f32,
        size: f32,
        weight: i32,
        color: [u8; 3],
        alpha: f32,
        align: Align,
        strong_shadow: bool,
        text: &str,
    ) -> f32 {
        if text.is_empty() || alpha <= 0.0 {
            return 0.0;
        }
        let resolved = if fonts::needs_cjk_fallback(text) { Face::Cjk } else { face };
        let Some(found) = GDI.with(|g| {
            let mut g = g.borrow_mut();
            let g = g.get_or_insert_with(Gdi::new);
            g.choose(resolved);
            g.cached(size, weight, text)
        }) else {
            return 0.0;
        };
        let x0 = match align {
            Align::Left => x,
            Align::Right => x - found.advance,
            Align::Center => x - found.advance * 0.5,
        }
        .round() as i32;
        let y0 = y.round() as i32;

        let (w, h, mask) = (found.width, found.height, &found.mask);
        let off = (size / 16.0).round().max(1.0) as i32;
        if strong_shadow {
            // Transparent-background mode: crisp multi-direction halo for readability over bright scenes.
            for (dx, dy, a) in [
                (off, off, 0.78 * alpha),
                (off, 0, 0.50 * alpha),
                (0, off, 0.50 * alpha),
                (-off, 0, 0.28 * alpha),
                (0, -off, 0.28 * alpha),
            ] {
                self.blit_mask(x0 + dx, y0 + dy, w, h, mask, [0, 0, 0], a);
            }
        } else {
            // Obsidian glass card: subtle single drop-shadow keeps typography razor-sharp.
            self.blit_mask(x0 + 1, y0 + 1, w, h, mask, [0, 0, 0], 0.42 * alpha);
        }
        self.blit_mask(x0, y0, w, h, mask, color, alpha);
        found.advance
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_mask(
        &mut self,
        x0: i32,
        y0: i32,
        w: u32,
        h: u32,
        mask: &[u8],
        color: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.0 {
            return;
        }
        for yy in 0..h {
            let py = y0 + yy as i32;
            if py < 0 || py >= self.h as i32 {
                continue;
            }
            let row = (yy * w) as usize;
            for xx in 0..w {
                let m = mask[row + xx as usize];
                if m > 0 {
                    self.put(x0 + xx as i32, py, color, alpha * f32::from(m) / 255.0);
                }
            }
        }
    }
}

struct CachedMask {
    advance: f32,
    width: u32,
    height: u32,
    mask: Vec<u8>,
}

thread_local! {
    static GDI: RefCell<Option<Gdi>> = const { RefCell::new(None) };
}

/// A memory device context with a 32-bit DIB to super-sample TrueType text into, plus bounded cache.
struct Gdi {
    dc: windows_sys::Win32::Graphics::Gdi::HDC,
    bits: *mut u8,
    bitmap: windows_sys::Win32::Graphics::Gdi::HBITMAP,
    orig_bitmap: windows_sys::Win32::Graphics::Gdi::HGDIOBJ,
    orig_font: windows_sys::Win32::Graphics::Gdi::HGDIOBJ,
    bw: u32,
    bh: u32,
    fonts: Vec<((Face, u32, i32), windows_sys::Win32::Graphics::Gdi::HFONT)>,
    face: Face,
    cache_clock: u64,
    /// Bounded cache of `(last_used_tick, mask)` (capped at [`MAX_CACHE_ENTRIES`]).
    cache: HashMap<(Face, u32, i32, String), (u64, Rc<CachedMask>)>,
}

impl Drop for Gdi {
    fn drop(&mut self) {
        use windows_sys::Win32::Graphics::Gdi::{DeleteDC, DeleteObject, SelectObject};
        // SAFETY: deselect our bitmap/font before deleting those GDI objects, then delete the memory DC last.
        unsafe {
            if !self.dc.is_null() {
                if !self.orig_bitmap.is_null() {
                    SelectObject(self.dc, self.orig_bitmap);
                }
                if !self.orig_font.is_null() {
                    SelectObject(self.dc, self.orig_font);
                }
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            for &(_, font) in &self.fonts {
                if !font.is_null() {
                    DeleteObject(font);
                }
            }
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
        }
    }
}

impl Gdi {
    fn new() -> Gdi {
        use windows_sys::Win32::Graphics::Gdi::*;
        let _ = fonts::ensure_loaded();
        let (bw, bh) = (4096u32, 512u32);
        // SAFETY: a memory DC and a DIB section of our own, selected into it for the run.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = bw as i32;
            bi.bmiHeader.biHeight = -(bh as i32);
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            let orig_bitmap = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0x00FF_FFFF);
            Gdi {
                dc,
                bits: bits.cast(),
                bitmap: bmp,
                orig_bitmap,
                orig_font: std::ptr::null_mut(),
                bw,
                bh,
                fonts: Vec::new(),
                face: Face::Ui,
                cache_clock: 0,
                cache: HashMap::new(),
            }
        }
    }

    fn choose(&mut self, face: Face) {
        self.face = face;
    }

    fn font(&mut self, size: f32, weight: i32) {
        use windows_sys::Win32::Graphics::Gdi::*;
        let px = size.round().max(1.0) as u32;
        let key = (self.face, px, weight);
        let font = match self.fonts.iter().find(|f| f.0 == key) {
            Some(f) => f.1,
            None => {
                let face: Vec<u16> = self.face.family().encode_utf16().chain([0]).collect();
                let pitch = match self.face {
                    Face::Mono => u32::from(FIXED_PITCH | FF_MODERN),
                    Face::Ui | Face::Cjk => u32::from(VARIABLE_PITCH | FF_SWISS),
                };
                // SAFETY: plain font creation; kept for the thread's lifetime and deleted on Drop.
                let f = unsafe {
                    CreateFontW(
                        -(px as i32),
                        0,
                        0,
                        0,
                        weight,
                        0,
                        0,
                        0,
                        u32::from(DEFAULT_CHARSET),
                        u32::from(OUT_TT_PRECIS),
                        u32::from(CLIP_DEFAULT_PRECIS),
                        u32::from(ANTIALIASED_QUALITY),
                        pitch,
                        face.as_ptr(),
                    )
                };
                self.fonts.push((key, f));
                f
            }
        };
        // SAFETY: our DC and a font of ours; preserve the initial stock font for Drop.
        let prev = unsafe { SelectObject(self.dc, font) };
        if self.orig_font.is_null() {
            self.orig_font = prev;
        }
    }

    fn times(&self, size: f32) -> u32 {
        (self.bh / (size.round().max(1.0) as u32 * 2)).clamp(1, 4)
    }

    fn evict_oldest_half(&mut self) {
        let keep = MAX_CACHE_ENTRIES / 2;
        if self.cache.len() <= keep {
            return;
        }
        let mut stamps: Vec<u64> = self.cache.values().map(|(tick, _)| *tick).collect();
        let drop_count = stamps.len() - keep;
        let (_, &mut cutoff, _) = stamps.select_nth_unstable(drop_count);
        self.cache.retain(|_, (tick, _)| *tick >= cutoff);
        if self.cache.len() > keep {
            let mut extra = self.cache.len() - keep;
            let tied: Vec<_> = self
                .cache
                .iter()
                .filter_map(|(k, (tick, _))| (*tick == cutoff).then(|| k.clone()))
                .take(extra)
                .collect();
            for k in tied {
                self.cache.remove(&k);
                extra -= 1;
                if extra == 0 {
                    break;
                }
            }
        }
    }

    /// Looks up or rasterizes a string mask, enforcing the [`MAX_CACHE_ENTRIES`] upper bound.
    fn cached(&mut self, size: f32, weight: i32, text: &str) -> Option<Rc<CachedMask>> {
        let key = (
            self.face,
            (size * 4.0).round() as u32,
            weight,
            text.to_owned(),
        );
        self.cache_clock = self.cache_clock.wrapping_add(1);
        let tick = self.cache_clock;
        if let Some((used_at, found)) = self.cache.get_mut(&key) {
            *used_at = tick;
            return Some(Rc::clone(found));
        }
        if self.cache.len() >= MAX_CACHE_ENTRIES {
            self.evict_oldest_half();
        }
        let made = Rc::new(self.draw(size, weight, text)?);
        self.cache.insert(key, (tick, Rc::clone(&made)));
        Some(made)
    }

    fn draw(&mut self, size: f32, weight: i32, text: &str) -> Option<CachedMask> {
        use windows_sys::Win32::Graphics::Gdi::*;
        if self.dc.is_null() || self.bits.is_null() || text.is_empty() {
            return None;
        }
        let times = self.times(size);
        self.font(size * times as f32, weight);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut sz = windows_sys::Win32::Foundation::SIZE::default();
        // SAFETY: our DC, its DIB's memory (bw x bh x 4 bytes), the string and its length.
        unsafe {
            GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut sz);
            let advance = (sz.cx.max(0) as f32 / times as f32).min((self.bw / times) as f32);
            let (w, h) = (
                ((sz.cx.max(1) as u32).div_ceil(times) + 2).min(self.bw / times),
                ((sz.cy.max(1) as u32).div_ceil(times) + 1).min(self.bh / times),
            );
            let (lw, lh) = (w * times, h * times);
            for row in 0..lh {
                std::ptr::write_bytes(
                    self.bits.add((row * self.bw * 4) as usize),
                    0,
                    (lw * 4) as usize,
                );
            }
            TextOutW(self.dc, 0, 0, wide.as_ptr(), wide.len() as i32);
            GdiFlush();
            let mut sum = vec![0u32; (w * h) as usize];
            for row in 0..lh {
                for col in 0..lw {
                    let p = self.bits.add(((row * self.bw + col) * 4) as usize);
                    let cover = (*p).max(*p.add(1)).max(*p.add(2));
                    sum[((row / times) * w + col / times) as usize] += u32::from(cover);
                }
            }
            let whole = (times * times * 255) as f32;
            let mask = sum
                .iter()
                .map(|&v| ((v as f32 / whole).powf(0.82) * 255.0).round() as u8)
                .collect();
            Some(CachedMask {
                advance,
                width: w,
                height: h,
                mask,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_cache_stays_bounded_under_max_entries() {
        let mut gdi = Gdi::new();
        gdi.choose(Face::Mono);
        for i in 0..(MAX_CACHE_ENTRIES + 128) {
            let s = format!("{i:04}.5 ms");
            let mask = gdi.cached(14.0, 600, &s);
            assert!(mask.is_some(), "rasterization must succeed for {s}");
            assert!(
                gdi.cache.len() <= MAX_CACHE_ENTRIES,
                "cache grew to {} > {}",
                gdi.cache.len(),
                MAX_CACHE_ENTRIES
            );
        }
        assert!(gdi.cache.len() <= MAX_CACHE_ENTRIES);
    }

    #[test]
    fn glyph_cache_half_aging_evicts_oldest_half_and_retains_recent() {
        let mut gdi = Gdi::new();
        gdi.choose(Face::Mono);
        for i in 0..MAX_CACHE_ENTRIES {
            let s = format!("{i:04}.5 ms");
            assert!(gdi.cached(14.0, 600, &s).is_some());
        }
        assert_eq!(gdi.cache.len(), MAX_CACHE_ENTRIES);

        // Refresh the oldest entry so half-aging keeps it over untouched early keys.
        assert!(gdi.cached(14.0, 600, "0000.5 ms").is_some());
        // Trigger one eviction + insert.
        assert!(gdi.cached(14.0, 600, "9999.5 ms").is_some());

        assert_eq!(gdi.cache.len(), MAX_CACHE_ENTRIES / 2 + 1);
        let has = |label: &str| gdi.cache.contains_key(&(Face::Mono, 56, 600, label.to_owned()));
        assert!(has("0000.5 ms"), "refreshed entry must survive half-aging");
        assert!(has("9999.5 ms"), "newly inserted entry must be cached");
        assert!(!has("0001.5 ms"), "oldest untouched entry must be evicted");
        assert!(has(&format!("{:04}.5 ms", MAX_CACHE_ENTRIES - 1)), "recent entries must survive");
    }

    #[test]
    fn cjk_and_latin_text_rasterize_cleanly_on_canvas() {
        let mut c = Canvas::new(320, 64);
        let w_latin = c.text(Face::Ui, 8.0, 8.0, 16.0, 600, [248, 250, 252], 1.0, Align::Left, false, "1% Low");
        let w_mono = c.text(Face::Mono, 100.0, 8.0, 16.0, 600, [56, 189, 248], 1.0, Align::Left, false, "144.0");
        let w_cjk = c.text(Face::Ui, 8.0, 32.0, 16.0, 400, [248, 250, 252], 1.0, Align::Left, false, "1% 低帧 · 水平条");
        assert!(w_latin > 0.0);
        assert!(w_mono > 0.0);
        assert!(w_cjk > 0.0);
        assert!(c.px.chunks_exact(4).any(|p| p[3] > 180));
    }

    #[test]
    fn stacked_bar_accumulates_tiny_segments_and_places_interior_ticks_only() {
        // 200 tiny segments of 0.004 each = 0.80 total -> must advance and paint pixels near 80%.
        let mut c = Canvas::new(100, 16);
        let parts = vec![(0.004f32, [200, 100, 50]); 200];
        c.draw_stacked_bar(0.0, 4.0, 100.0, 8.0, &parts, None, Some(1.0));
        // Pixel at x=75, y=8 should have painted segment color (not skipped!).
        let idx75 = (8 * 100 + 75) * 4;
        assert!(c.px[idx75] > 50, "tiny segments must accumulate to x=75");
        // budget_mark == 1.0 is non-interior, so no tick at x=98..100 outside bar height.
        let idx_tick_above = (2 * 100 + 99) * 4;
        assert_eq!(c.px[idx_tick_above + 3], 0, "100% mark must not clamp/draw at 98%");

        // Interior target mark at 0.50 must draw 2px white tick above bar at x=49..50.
        let mut c2 = Canvas::new(100, 16);
        c2.draw_stacked_bar(0.0, 4.0, 100.0, 8.0, &parts, Some(0.5), Some(0.85));
        let idx_mid_above = (2 * 100 + 50) * 4;
        assert!(c2.px[idx_mid_above] > 200 && c2.px[idx_mid_above + 3] > 200, "interior 50% white target tick must draw at x=50");
        let idx_budget_above = (3 * 100 + 85) * 4;
        assert!(c2.px[idx_budget_above + 3] > 0, "interior 85% budget mark must draw at x=85");
    }

    #[test]
    fn area_graph_draws_dashes_gutter_amber_tips_only_above_threshold_and_handles_edges() {
        let is_amber = |p: &[u8]| p[0] > 140 && p[1] > 100 && p[2] < 80 && p[3] > 60;
        let is_cyan = |p: &[u8]| p[2] > 140 && p[1] > 110 && p[0] < 100 && p[3] > 60;

        // 1. Flat trace at 16 ms with threshold 25 ms and 1% low 20 ms:
        //    no amber tips on the trace, dashed 1% line + gutter label present.
        let mut flat = Canvas::new(260, 52);
        let samples = vec![16.0f32; 120];
        flat.draw_area_graph(0.0, 0.0, 260.0, 52.0, &samples, Some(25.0), Some(20.0), 1.0, false);
        assert!(flat.px.chunks_exact(4).any(is_cyan), "trace must be cyan");
        // Right gutter (x >= 233) must have amber "1%" label pixels.
        let gutter_amber = (233..257).any(|x| {
            (3..49).any(|y| {
                let i = (y * 260 + x) * 4;
                is_amber(&flat.px[i..i + 4])
            })
        });
        assert!(gutter_amber, "right gutter must draw amber 1% label when low_1_ms is valid");

        // Check dash-on / dash-off alternation along the 1% line row.
        let mut dash_row_on = 0usize;
        let mut dash_row_off = 0usize;
        for y in 3..49 {
            let mut on = 0usize;
            let mut off = 0usize;
            for x in 10..200 {
                let i = (y * 260 + x) * 4;
                if is_amber(&flat.px[i..i + 4]) {
                    on += 1;
                } else {
                    off += 1;
                }
            }
            if on > 20 && off > 20 {
                dash_row_on = on;
                dash_row_off = off;
                break;
            }
        }
        assert!(
            dash_row_on > 20 && dash_row_off > 20,
            "1% guide must be dashed (on={dash_row_on}, off={dash_row_off})"
        );

        // 2. Isolated outlier spike (150 ms) with threshold 30 ms, no 1% low:
        //    amber appears near the peak tip, NEVER in the lower fill column, and top 18% headroom stays clear.
        let mut spike_c = Canvas::new(260, 64);
        let mut spike = vec![16.0f32; 120];
        spike[60] = 150.0;
        spike_c.draw_area_graph(0.0, 0.0, 260.0, 64.0, &spike, Some(30.0), None, 1.0, false);
        let has_amber_tip = (100..160).any(|x| {
            (10..24).any(|y| {
                let i = (y * 260 + x) * 4;
                is_amber(&spike_c.px[i..i + 4])
            })
        });
        assert!(has_amber_tip, "isolated outlier spike must have an amber peak tip");
        let lower_col_amber = (100..160).any(|x| {
            (38..60).any(|y| {
                let i = (y * 260 + x) * 4;
                is_amber(&spike_c.px[i..i + 4])
            })
        });
        assert!(!lower_col_amber, "amber must NEVER color the lower column or fill below peak tip");
        let top_headroom_amber = (0..260).any(|x| {
            let i = (5 * 260 + x) * 4;
            is_amber(&spike_c.px[i..i + 4])
        });
        assert!(!top_headroom_amber, "top 18% headroom must remain clear of spikes");

        // 3. Single sample plots at right edge; downsampling preserves spikes; empty graph leaves empty well.
        let mut single = Canvas::new(120, 40);
        single.draw_area_graph(0.0, 0.0, 120.0, 40.0, &[16.7], Some(25.0), None, 1.0, false);
        let right_has_cyan = (110..118).any(|x| {
            (3..37).any(|y| {
                let i = (y * 120 + x) * 4;
                is_cyan(&single.px[i..i + 4])
            })
        });
        assert!(right_has_cyan, "single sample must plot at right edge");

        let mut down = Canvas::new(60, 32);
        let mut many = vec![16.0f32; 240];
        many[120] = 90.0;
        down.draw_area_graph(0.0, 0.0, 60.0, 32.0, &many, Some(25.0), None, 1.0, true);
        assert!(down.px.chunks_exact(4).any(is_amber), "downsampling must preserve spike tip");

        let mut empty = Canvas::new(120, 40);
        empty.draw_area_graph(0.0, 0.0, 120.0, 40.0, &[], Some(25.0), Some(20.0), 1.0, false);
        assert!(!empty.px.chunks_exact(4).any(is_cyan), "empty graph must not plot trace");
        assert!(!empty.px.chunks_exact(4).any(is_amber), "empty graph must not plot amber");
    }

    #[test]
    fn core_bars_are_true_zero_and_group_proportionally() {
        // Zero utilization must NOT draw colored fill (only faint white track).
        let mut c = Canvas::new(100, 34);
        let grouped = c.draw_core_bars(0.0, 0.0, 100.0, 34.0, &[0.0, 0.0, 0.0, 0.0], [180, 197, 255]);
        assert!(!grouped);
        let has_blue_fill = c
            .px
            .chunks_exact(4)
            .any(|p| p[2] > 100 && p[2] > p[0].saturating_add(20));
        assert!(!has_blue_fill, "0% core bars must not draw a 3% minimum colored fill");

        // Grouping when logical processors exceed max_core_bar_count.
        let max_b = max_core_bar_count(40.0); // inner_w=36 -> floor(37/2.5) = 14
        assert_eq!(max_b, 14);
        let vals: Vec<f32> = (0..32).map(|i| if i < 16 { 20.0 } else { 80.0 }).collect();
        let (grouped_vals, was_grouped) = group_core_loads(&vals, max_b);
        assert!(was_grouped);
        assert_eq!(grouped_vals.len(), 14);
        assert!((grouped_vals[0] - 20.0).abs() < 1e-3);
        assert!((grouped_vals[13] - 80.0).abs() < 1e-3);
    }
}
