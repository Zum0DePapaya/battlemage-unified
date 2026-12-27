//! Shared palette, glass styling, geometry scaling, and measured-cell helpers
//! for the 32-bit RGBA `F9` HUD and Benchmark pill.

use super::super::panels;
use super::super::perf::{Bound, PanelInput, PanelOpts, Size, Upscale, VramInfo};
use super::canvas::{Align, Canvas, Face};

// Exact sRGB tokens (§2).
pub(super) const O_WHITE: [u8; 3] = [255, 255, 255];
pub(super) const O_TEXT: [u8; 3] = [225, 226, 237];
pub(super) const O_LABEL: [u8; 3] = [163, 168, 186];
pub(super) const O_DIM: [u8; 3] = [195, 198, 215];
pub(super) const O_MS: [u8; 3] = [180, 197, 255];
pub(super) const O_CYAN: [u8; 3] = [70, 211, 255];
pub(super) const O_MEMORY: [u8; 3] = [244, 139, 198];
pub(super) const O_FG: [u8; 3] = [52, 211, 153];
pub(super) const O_AMBER: [u8; 3] = [251, 191, 36];
pub(super) const O_HITCH: [u8; 3] = [248, 113, 113];
#[allow(dead_code)]
pub(super) const O_BACKDROP: [u8; 3] = [12, 14, 22];
pub(super) const O_BORDER: [u8; 3] = [225, 226, 237];

/// Em dash used for unavailable required values (never substitute zeros).
pub(super) const EM_DASH: &str = "\u{2014}";

/// Minimum geometric fit scale before simplifying or falling back to Minimal/FPS-only.
pub(super) const FIT_FLOOR: f32 = 0.60;

/// Complete snapshot painted by the HUD worker.
#[derive(Clone, Debug)]
pub(crate) struct HudFrame {
    pub(crate) mode: Size,
    pub(crate) opts: PanelOpts,
    pub(crate) input: PanelInput,
    pub(crate) output: (u32, u32),
}

/// Reference height: at 1080p with 100% user scale, `k == 1.0`.
const REF_H: f32 = 1080.0;

/// Effective UI scale factor for output height and live `panels::scale()`.
pub(super) fn ui_scale(output_h: u32) -> f32 {
    (output_h as f32 / REF_H).clamp(0.65, 3.0) * panels::scale()
}

/// Result of fitting a nominal `(nom_w, nom_h)` dp layout into `output` physical pixels.
#[derive(Clone, Copy, Debug)]
pub(super) struct FitResult {
    pub(super) k: f32,
    pub(super) geom_cap: f32,
    pub(super) px_w: u32,
    pub(super) px_h: u32,
}

impl FitResult {
    /// True when geometry (not a deliberately small user `panel_scale`) pushed `k` below [`FIT_FLOOR`].
    #[inline]
    pub(super) fn below_geom_floor(self) -> bool {
        self.k < FIT_FLOOR && self.geom_cap < FIT_FLOOR
    }
}

/// Pure geometry fit resolver (§1):
/// - `geom_cap = min((W - 2m) / w, (H - 2m) / h)`
/// - Dev additionally capped by `min(0.36 * W / w, sqrt(0.24 * W * H / (w * h)))`
/// - Bar additionally capped by `0.05 * H / h`
/// - `k = min(ui_scale(H), geom_cap)`
/// - Floors final canvas dimensions and suppresses zero-sized outputs.
pub(super) fn compute_fit(
    nom_w: f32,
    nom_h: f32,
    output: (u32, u32),
    margin: u32,
    is_dev: bool,
    is_bar: bool,
) -> Option<FitResult> {
    if output.0 == 0 || output.1 == 0 || nom_w <= 0.0 || nom_h <= 0.0 {
        return None;
    }
    let avail_w = output.0.saturating_sub(margin.saturating_mul(2)) as f32;
    let avail_h = output.1.saturating_sub(margin.saturating_mul(2)) as f32;
    if avail_w <= 0.0 || avail_h <= 0.0 {
        return None;
    }
    let mut geom_cap = (avail_w / nom_w).min(avail_h / nom_h);
    if is_dev {
        let w_cap = 0.36 * output.0 as f32 / nom_w;
        let area_cap = (0.24 * output.0 as f32 * output.1 as f32 / (nom_w * nom_h)).sqrt();
        geom_cap = geom_cap.min(w_cap).min(area_cap);
    }
    if is_bar {
        let h_cap = 0.05 * output.1 as f32 / nom_h;
        geom_cap = geom_cap.min(h_cap);
    }
    if !(geom_cap.is_finite() && geom_cap > 0.0) {
        return None;
    }
    let k = ui_scale(output.1).min(geom_cap);
    if !(k.is_finite() && k > 0.0) {
        return None;
    }
    let px_w = (nom_w * k).floor().min(output.0 as f32) as u32;
    let px_h = (nom_h * k).floor().min(output.1 as f32) as u32;
    if px_w == 0 || px_h == 0 {
        return None;
    }
    Some(FitResult {
        k,
        geom_cap,
        px_w,
        px_h,
    })
}

/// Obsidian glass fill opacity mapped smoothly from `panels::opacity()` (`0.0..=1.0`).
/// Hits `0.88` at the default `panel_opacity=50` so bright sky/foliage never washes out text.
pub(super) fn glass_alpha(opacity: f32) -> f32 {
    if opacity <= 0.001 {
        0.0
    } else if opacity <= 0.5 {
        (0.58 + 0.60 * opacity).clamp(0.58, 0.88)
    } else {
        (0.88 + 0.16 * (opacity - 0.5)).clamp(0.88, 0.96)
    }
}

/// Crisp 1px neutral hairline border alpha (`0.14` at default `panel_opacity=50`).
pub(super) fn border_alpha(opacity: f32) -> f32 {
    if opacity <= 0.001 {
        0.0
    } else {
        (0.08 + 0.12 * opacity).clamp(0.08, 0.22)
    }
}

/// Accent stripe / rule alpha (`0.88` at default `panel_opacity=50`).
pub(super) fn stripe_alpha(opacity: f32) -> f32 {
    if opacity <= 0.001 {
        0.0
    } else {
        (0.78 + 0.20 * opacity).clamp(0.75, 0.98)
    }
}

/// Draws the rounded obsidian glass backdrop + crisp 1 physical px hairline border.
/// Omitted when `opacity <= 0.001`.
pub(super) fn paint_glass_backdrop(
    c: &mut Canvas,
    w: f32,
    h: f32,
    radius: f32,
    theme: panels::Theme,
    opacity: f32,
) {
    let bg_a = glass_alpha(opacity);
    if bg_a <= 0.0 {
        return;
    }
    c.fill_glass_card(0.0, 0.0, w, h, radius, theme.background, bg_a);
    c.stroke_rounded_rect(0.0, 0.0, w, h, radius, 1.0, O_BORDER, border_alpha(opacity));
}

/// Card top accent rule: `fill_rounded_rect(12, 0, w - 24, 2, 1, theme.accent, stripe_alpha(o))`.
pub(super) fn draw_card_top_rule(c: &mut Canvas, wf: f32, k: f32, theme: panels::Theme, opacity: f32) {
    let a = stripe_alpha(opacity);
    if a <= 0.0 {
        return;
    }
    let inset = 12.0 * k;
    let rw = (wf - 2.0 * inset).max(0.0);
    if rw > 0.0 {
        c.fill_rounded_rect(inset, 0.0, rw, (2.0 * k).max(1.0), 1.0 * k, theme.accent, a);
    }
}

/// Bar bottom accent rule: `fill_rect(6, h - 1, w - 12, 1, theme.accent, stripe_alpha(o))`.
pub(super) fn draw_bar_bottom_rule(c: &mut Canvas, wf: f32, hf: f32, k: f32, theme: panels::Theme, opacity: f32) {
    let a = stripe_alpha(opacity);
    if a <= 0.0 {
        return;
    }
    let inset = 6.0 * k;
    let rw = (wf - 2.0 * inset).max(0.0);
    let rh = (1.0 * k).max(1.0);
    if rw > 0.0 {
        c.fill_rect(inset, (hf - rh).max(0.0), rw, rh, theme.accent, a);
    }
}

/// 1 physical px horizontal divider rule (`O_BORDER` @ `0.14`).
pub(super) fn draw_h_rule(c: &mut Canvas, x: f32, y: f32, w: f32) {
    c.fill_rect(x, y.round(), w, 1.0, O_BORDER, 0.14);
}

/// 1 physical px vertical pipe divider (`O_BORDER` @ `alpha`).
pub(super) fn draw_v_rule(c: &mut Canvas, x: f32, y: f32, h: f32, alpha: f32) {
    c.fill_rect(x.round(), y.round(), 1.0, h, O_BORDER, alpha);
}

/// Bullet dot separator (`radius 1.25 dp`, `O_LABEL` @ `0.85`).
pub(super) fn draw_dot(c: &mut Canvas, cx: f32, cy: f32, k: f32) {
    c.fill_circle(cx, cy, (1.25 * k).max(1.0), O_LABEL, 0.85);
}

/// Section heading with colored vertical pip `(x, y+2, 3, 14, r=1.5)` and `S` text at `x+9`.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_section_heading(
    c: &mut Canvas,
    x: f32,
    y: f32,
    h: f32,
    k: f32,
    pip_color: [u8; 3],
    title: &str,
    strong_shadow: bool,
) {
    c.fill_rounded_rect(x, y + 2.0 * k, 3.0 * k, 14.0 * k, 1.5 * k, pip_color, 1.0);
    draw_text_mid(
        c,
        Face::Ui,
        x + 9.0 * k,
        y,
        h,
        12.0 * k,
        700,
        O_TEXT,
        1.0,
        Align::Left,
        strong_shadow,
        title,
    );
}

/// Draws text centered vertically inside `[top, top + height)` using `Canvas::measure`.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_text_mid(
    c: &mut Canvas,
    face: Face,
    x: f32,
    top: f32,
    height: f32,
    size: f32,
    weight: i32,
    color: [u8; 3],
    alpha: f32,
    align: Align,
    strong_shadow: bool,
    text: &str,
) -> f32 {
    let (_, mh) = Canvas::measure(face, size, weight, text);
    let y = (top + (height - mh) * 0.5).round();
    c.text(face, x, y, size, weight, color, alpha, align, strong_shadow, text)
}

/// Semantic pill chip (`fill 0.14`, `stroke 0.38` 1 physical px, radius `h/2`, 5 dp horizontal inset).
/// Omits chip fill/stroke when `opacity <= 0.001` and enables `strong_shadow`.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_chip(
    c: &mut Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    k: f32,
    fill_rgb: [u8; 3],
    text_rgb: [u8; 3],
    opacity: f32,
    text: &str,
) {
    if w <= 2.0 || h <= 2.0 || text.is_empty() {
        return;
    }
    let strong_shadow = opacity <= 0.001;
    if !strong_shadow {
        let r = h * 0.5;
        c.fill_rounded_rect(x, y, w, h, r, fill_rgb, 0.14);
        c.stroke_rounded_rect(x, y, w, h, r, 1.0, fill_rgb, 0.38);
    }
    let inset = 5.0 * k;
    let max_tw = (w - 2.0 * inset).max(4.0);
    let sz = 10.0 * k;
    let fitted = fit_text(Face::Ui, sz, 700, text, max_tw);
    draw_text_mid(
        c,
        Face::Ui,
        x + w * 0.5,
        y,
        h,
        sz,
        700,
        text_rgb,
        1.0,
        Align::Center,
        strong_shadow,
        &fitted,
    );
}

/// Bound chip (`GPU bound` / `CPU bound`) using `theme.accent` fill/stroke and `O_MS` text.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_bound_chip(
    c: &mut Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    k: f32,
    bound: Bound,
    theme: panels::Theme,
    opacity: f32,
) {
    let full = match bound {
        Bound::Gpu => "GPU bound",
        Bound::Cpu => "CPU bound",
    };
    let short = match bound {
        Bound::Gpu => "GPU",
        Bound::Cpu => "CPU",
    };
    let max_tw = (w - 10.0 * k).max(4.0);
    let label = if Canvas::measure(Face::Ui, 10.0 * k, 700, full).0 <= max_tw {
        full
    } else {
        short
    };
    draw_chip(c, x, y, w, h, k, theme.accent, O_MS, opacity, label);
}

/// Draws `{real_fps} FPS` (or `{real_fps} → {fg_fps} FPS` when `fg_fps` is `Some`) inside
/// `(x, y, w, h)` with automatic font-size step-down so 2- and 3-digit pairs never clip or
/// overlap neighboring cells. Returns the measured horizontal advance drawn.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_fps_hero_cell(
    c: &mut Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    k: f32,
    real_fps: &str,
    fg_fps: Option<&str>,
    step_sizes_dp: &[f32],
    unit_y_offset_dp: f32,
    strong_shadow: bool,
) -> f32 {
    let Some(&min_step_dp) = step_sizes_dp.last() else {
        return 0.0;
    };

    let draw_real_only = |c: &mut Canvas| -> f32 {
        let unit_sz = 11.0 * k;
        let unit_gap = 4.0 * k;
        let unit_w = Canvas::measure(Face::Ui, unit_sz, 600, "FPS").0;
        let extra_dp = [10.0f32, 9.0, 8.0];
        let floor_dp = min_step_dp.min(8.0);
        let chosen_with_unit = step_sizes_dp
            .iter()
            .copied()
            .chain(extra_dp.iter().copied().filter(|&sz| sz < min_step_dp))
            .find(|&sz_dp| {
                Canvas::measure(Face::Mono, sz_dp * k, 700, real_fps).0 + unit_gap + unit_w <= w
            });
        let (chosen_dp, try_unit) = if let Some(sz_dp) = chosen_with_unit {
            (sz_dp, true)
        } else {
            let sz_dp = step_sizes_dp
                .iter()
                .copied()
                .chain(extra_dp.iter().copied().filter(|&sz| sz < min_step_dp))
                .find(|&sz_dp| Canvas::measure(Face::Mono, sz_dp * k, 700, real_fps).0 <= w)
                .unwrap_or(floor_dp);
            (sz_dp, false)
        };
        let fitted = if Canvas::measure(Face::Mono, chosen_dp * k, 700, real_fps).0 <= w {
            real_fps.to_owned()
        } else {
            fit_text(Face::Mono, chosen_dp * k, 700, real_fps, w)
        };
        let adv = draw_text_mid(
            c,
            Face::Mono,
            x,
            y,
            h,
            chosen_dp * k,
            700,
            O_WHITE,
            1.0,
            Align::Left,
            strong_shadow,
            &fitted,
        );
        if try_unit && adv + unit_gap + unit_w <= w {
            let u_off = if chosen_dp >= 22.0 {
                unit_y_offset_dp * k
            } else {
                0.0
            };
            let u_adv = draw_text_mid(
                c,
                Face::Ui,
                x + adv + unit_gap,
                y + u_off,
                (h - u_off).max(1.0),
                unit_sz,
                600,
                O_LABEL,
                1.0,
                Align::Left,
                strong_shadow,
                "FPS",
            );
            return adv + unit_gap + u_adv;
        }
        adv
    };

    let Some(fg_s) = fg_fps else {
        return draw_real_only(c);
    };

    struct PairMetrics {
        num_sz: f32,
        sep_sz: f32,
        unit_sz: f32,
        sep_gap: f32,
        unit_gap: f32,
        pair_w: f32,
        total_w: f32,
    }

    let measure_pair = |sz_dp: f32, sep: &str| -> PairMetrics {
        let num_sz = sz_dp * k;
        let sep_sz = (sz_dp * 0.72).clamp(6.0, 16.0) * k;
        let unit_sz = (if sz_dp >= 12.0 {
            11.0
        } else if sz_dp >= 10.0 {
            9.5
        } else {
            8.5
        }) * k;
        let sep_gap = (if sz_dp >= 18.0 {
            3.0
        } else if sz_dp >= 13.0 {
            2.0
        } else {
            1.5
        }) * k;
        let unit_gap = (if sz_dp >= 13.0 { 3.5 } else { 2.0 }) * k;
        let real_w = Canvas::measure(Face::Mono, num_sz, 700, real_fps).0;
        let sep_w = Canvas::measure(Face::Ui, sep_sz, 600, sep).0;
        let fg_w = Canvas::measure(Face::Mono, num_sz, 700, fg_s).0;
        let unit_w = Canvas::measure(Face::Ui, unit_sz, 600, "FPS").0;
        let pair_w = real_w + sep_gap + sep_w + sep_gap + fg_w;
        PairMetrics {
            num_sz,
            sep_sz,
            unit_sz,
            sep_gap,
            unit_gap,
            pair_w,
            total_w: pair_w + unit_gap + unit_w,
        }
    };

    let emergency_dp = [10.0f32, 9.0, 8.0];
    let picked = 'pick: {
        // 1. Prefer `→` across caller step sizes with `FPS` unit.
        for &sz_dp in step_sizes_dp {
            let m = measure_pair(sz_dp, "\u{2192}");
            if m.total_w <= w {
                break 'pick Some((sz_dp, "\u{2192}", true, m));
            }
        }
        // 2. Try extra small sizes with `→` before switching separator.
        for &sz_dp in &emergency_dp {
            if sz_dp < min_step_dp {
                let m = measure_pair(sz_dp, "\u{2192}");
                if m.total_w <= w {
                    break 'pick Some((sz_dp, "\u{2192}", true, m));
                }
            }
        }
        // 3. Ultra-tight fallback: switch separator from `→` to `/` with `FPS` unit.
        for &sz_dp in [min_step_dp, 10.0, 9.0, 8.0].iter() {
            if sz_dp <= min_step_dp {
                let m = measure_pair(sz_dp, "/");
                if m.total_w <= w {
                    break 'pick Some((sz_dp, "/", true, m));
                }
            }
        }
        // 4. Drop `FPS` unit with `/` before ever falling back to real-only.
        for &sz_dp in [min_step_dp, 10.0, 9.0, 8.0].iter() {
            if sz_dp <= min_step_dp {
                let m = measure_pair(sz_dp, "/");
                if m.pair_w <= w {
                    break 'pick Some((sz_dp, "/", false, m));
                }
            }
        }
        // 5. Hard max_w clamp: even the 8dp `/` floor exceeds `w` -> fall back cleanly to `{real}`.
        None
    };

    let Some((chosen_dp, chosen_sep, draw_unit, m)) = picked else {
        return draw_real_only(c);
    };

    let mut cur_x = x;
    let adv_real = draw_text_mid(
        c,
        Face::Mono,
        cur_x,
        y,
        h,
        m.num_sz,
        700,
        O_WHITE,
        1.0,
        Align::Left,
        strong_shadow,
        real_fps,
    );
    cur_x += adv_real + m.sep_gap;
    let adv_sep = draw_text_mid(
        c,
        Face::Ui,
        cur_x,
        y,
        h,
        m.sep_sz,
        600,
        O_LABEL,
        1.0,
        Align::Left,
        strong_shadow,
        chosen_sep,
    );
    cur_x += adv_sep + m.sep_gap;
    let adv_fg = draw_text_mid(
        c,
        Face::Mono,
        cur_x,
        y,
        h,
        m.num_sz,
        700,
        O_FG,
        1.0,
        Align::Left,
        strong_shadow,
        fg_s,
    );
    cur_x += adv_fg;

    if draw_unit {
        let u_off = if chosen_dp >= 22.0 {
            unit_y_offset_dp * k
        } else {
            0.0
        };
        cur_x += m.unit_gap;
        let adv_unit = draw_text_mid(
            c,
            Face::Ui,
            cur_x,
            y + u_off,
            (h - u_off).max(1.0),
            m.unit_sz,
            600,
            O_LABEL,
            1.0,
            Align::Left,
            strong_shadow,
            "FPS",
        );
        cur_x += adv_unit;
    }

    let _ = m.pair_w;
    cur_x - x
}

/// Draws a left-aligned value + unit pair inside `(x, y, w, h)`, reserving the unit width first
/// with a 4 dp gap and stepping down font size (`F->V` or `V->M`) or precision before ever overflowing.
/// Never truncates digits.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_value_unit_cell(
    c: &mut Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    k: f32,
    val_primary: &str,
    val_compact: Option<&str>,
    unit: &str,
    val_dp: f32,
    val_weight: i32,
    val_color: [u8; 3],
    strong_shadow: bool,
) {
    let gap = 4.0 * k;
    let unit_sz = 11.0 * k;
    let unit_w = if unit.is_empty() {
        0.0
    } else {
        Canvas::measure(Face::Ui, unit_sz, 600, unit).0
    };
    let step_sizes = if val_dp >= 15.5 {
        [val_dp, 13.0, 11.0]
    } else if val_dp >= 12.5 {
        [val_dp, 11.0, 9.5]
    } else {
        [val_dp, 9.5, 8.5]
    };

    let fits = |txt: &str, sz: f32| {
        let vw = Canvas::measure(Face::Mono, sz, val_weight, txt).0;
        let need = if unit.is_empty() { vw } else { vw + gap + unit_w };
        need <= w + 0.5
    };

    let (chosen_val, chosen_sz) = 'pick: {
        if fits(val_primary, step_sizes[0] * k) {
            break 'pick (val_primary, step_sizes[0] * k);
        }
        if let Some(alt) = val_compact
            && fits(alt, step_sizes[0] * k)
        {
            break 'pick (alt, step_sizes[0] * k);
        }
        for &sz_dp in &step_sizes[1..] {
            if fits(val_primary, sz_dp * k) {
                break 'pick (val_primary, sz_dp * k);
            }
            if let Some(alt) = val_compact
                && fits(alt, sz_dp * k)
            {
                break 'pick (alt, sz_dp * k);
            }
        }
        (val_compact.unwrap_or(val_primary), step_sizes[2] * k)
    };

    let adv = draw_text_mid(
        c,
        Face::Mono,
        x,
        y,
        h,
        chosen_sz,
        val_weight,
        val_color,
        1.0,
        Align::Left,
        strong_shadow,
        chosen_val,
    );
    if !unit.is_empty() && adv + gap + unit_w <= w + 2.0 {
        draw_text_mid(
            c,
            Face::Ui,
            x + adv + gap,
            y,
            h,
            unit_sz,
            600,
            O_LABEL,
            1.0,
            Align::Left,
            strong_shadow,
            unit,
        );
    }
}

/// Draws a key-value cell (`L` label left, right-aligned `V` or `M` value right).
/// Never truncates numeric digits; shortens only the label via [`fit_text`].
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_kv_cell(
    c: &mut Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    k: f32,
    label: &str,
    val_primary: &str,
    val_compact: Option<&str>,
    dense: bool,
    val_color: [u8; 3],
    strong_shadow: bool,
) {
    let gap = 4.0 * k;
    let lbl_sz = 11.0 * k;
    let mut val_sz = (if dense { 11.0 } else { 13.0 }) * k;
    let mut val_str = val_primary;
    let min_lbl_w = (w * 0.25).min(28.0 * k);

    let mut vw = Canvas::measure(Face::Mono, val_sz, 600, val_str).0;
    if vw + gap + min_lbl_w > w {
        if let Some(alt) = val_compact {
            let aw = Canvas::measure(Face::Mono, val_sz, 600, alt).0;
            if aw < vw {
                val_str = alt;
                vw = aw;
            }
        }
        if vw + gap + min_lbl_w > w && !dense {
            val_sz = 11.0 * k;
            vw = Canvas::measure(Face::Mono, val_sz, 600, val_str).0;
        }
        if vw + gap + min_lbl_w > w {
            val_sz = 9.5 * k;
            vw = Canvas::measure(Face::Mono, val_sz, 600, val_str).0;
        }
    }

    draw_text_mid(
        c,
        Face::Mono,
        x + w,
        y,
        h,
        val_sz,
        600,
        val_color,
        1.0,
        Align::Right,
        strong_shadow,
        val_str,
    );

    let max_lbl_w = (w - vw - gap).max(0.0);
    if max_lbl_w >= 8.0 * k && !label.is_empty() {
        let lbl = fit_text(Face::Ui, lbl_sz, 600, label, max_lbl_w);
        draw_text_mid(
            c,
            Face::Ui,
            x,
            y,
            h,
            lbl_sz,
            600,
            O_LABEL,
            1.0,
            Align::Left,
            strong_shadow,
            &lbl,
        );
    }
}

/// Draws the VRAM pressure bar with denominator `max(used, budget, valid_target)` and a
/// crisp 1 physical px white (`0.92`) budget tick extending 2 dp vertically above and below.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_vram_bar_with_budget_tick(
    c: &mut Canvas,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    k: f32,
    vram: &VramInfo,
    pressure: VramPressure,
) {
    if vram.budget == 0 || w <= 2.0 || h <= 1.0 {
        return;
    }
    let valid_target = if vram.target_known { vram.target } else { 0 };
    let den = vram.used.max(vram.budget).max(valid_target).max(1);
    let frac = (vram.used as f64 / den as f64) as f32;
    c.draw_progress_bar(x, y, w, h, frac, vram_bar_color(pressure), None, false);
    let bx = (x + w * (vram.budget as f64 / den as f64) as f32)
        .round()
        .clamp(x, (x + w - 1.0).max(x));
    let ext = 2.0 * k;
    c.fill_rect(bx, y - ext, 1.0, h + 2.0 * ext, O_WHITE, 0.92);
}

/// Formats scaler chip text (`"{backend} {pct}%"` when it fits, else `"{backend}"`).
/// Never guesses Quality/Balanced presets; uses measured horizontal scale `round(100*rw/ow)%`.
pub(super) fn format_scaler_chip(u: Upscale, max_w: f32, k: f32) -> String {
    let pct = if u.output[0] > 0 {
        (f64::from(u.render[0]) * 100.0 / f64::from(u.output[0])).round() as u32
    } else {
        0
    };
    let full = if pct > 0 {
        format!("{} {pct}%", u.backend)
    } else {
        u.backend.to_owned()
    };
    if Canvas::measure(Face::Ui, 10.0 * k, 700, &full).0 <= max_w {
        full
    } else {
        u.backend.to_owned()
    }
}

/// Formats resolution footer text without ever guessing `"Native"`:
/// - Confirmed upscale dispatch: exact `W×H → W×H` if it fits, else `Hp → Hp` (progressive output),
///   else `H→Hp`.
/// - Without confirmed dispatch: actual backbuffer `Out W×H` or `Out Hp` (omitted when output is 0).
pub(super) fn format_resolution_text(
    upscale: Option<Upscale>,
    output: (u32, u32),
    max_w: f32,
    face: Face,
    size: f32,
    weight: i32,
) -> Option<String> {
    if let Some(u) = upscale
        && u.render[0] > 0
        && u.render[1] > 0
        && u.output[0] > 0
        && u.output[1] > 0
    {
        let candidates = [
            format!(
                "{}\u{00D7}{} \u{2192} {}\u{00D7}{}",
                u.render[0], u.render[1], u.output[0], u.output[1]
            ),
            format!("{}p \u{2192} {}p", u.render[1], u.output[1]),
            format!("{}\u{2192}{}p", u.render[1], u.output[1]),
        ];
        for cand in candidates {
            if Canvas::measure(face, size, weight, &cand).0 <= max_w {
                return Some(cand);
            }
        }
        return None;
    }
    if output.0 > 0 && output.1 > 0 {
        let candidates = [
            format!("Out {}\u{00D7}{}", output.0, output.1),
            format!("Out {}p", output.1),
        ];
        for cand in candidates {
            if Canvas::measure(face, size, weight, &cand).0 <= max_w {
                return Some(cand);
            }
        }
    }
    None
}

pub(super) fn gib(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1u32 << 30)
}

/// Formats bytes as binary `X.X GiB` from 1 GiB up, else `XXX MiB` (never `0 MiB` for nonzero tails).
pub(super) fn size_label(bytes: u64) -> String {
    if bytes == 0 {
        "0 MiB".to_owned()
    } else if bytes >= 1 << 30 {
        format!("{:.1} GiB", gib(bytes))
    } else {
        let mib = (bytes as f64 / f64::from(1u32 << 20)).round().max(1.0) as u64;
        format!("{mib} MiB")
    }
}

/// Formats DXGI `used/budget GiB`, or em dash when budget is zero/unavailable.
pub(super) fn dxgi_ratio_label(used: u64, budget: u64) -> String {
    if budget == 0 {
        EM_DASH.to_owned()
    } else {
        format!("{:.1}/{:.1} GiB", gib(used), gib(budget))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VramPressure {
    Normal,
    OverTarget,
    OverBudget,
    Unavailable,
}

/// Unified VRAM pressure classification evaluated on raw bytes before formatting.
pub(super) fn vram_pressure(vram: Option<&VramInfo>) -> VramPressure {
    let Some(v) = vram else {
        return VramPressure::Unavailable;
    };
    if v.budget == 0 {
        return VramPressure::Unavailable;
    }
    if v.used > v.budget {
        VramPressure::OverBudget
    } else if v.over_target {
        VramPressure::OverTarget
    } else {
        VramPressure::Normal
    }
}

pub(super) fn vram_pressure_color(pressure: VramPressure) -> [u8; 3] {
    match pressure {
        VramPressure::OverBudget => O_HITCH,
        VramPressure::OverTarget => O_AMBER,
        VramPressure::Normal | VramPressure::Unavailable => O_TEXT,
    }
}

/// Semantic VRAM fill bar color: Emerald `<Target`, Amber `VRAM high`, Coral Red `Over VRAM`.
pub(super) fn vram_bar_color(pressure: VramPressure) -> [u8; 3] {
    match pressure {
        VramPressure::OverBudget => O_HITCH,
        VramPressure::OverTarget => O_AMBER,
        VramPressure::Normal => O_FG,
        VramPressure::Unavailable => O_DIM,
    }
}

/// Returns the rounded integer generated FPS string when `panel_fg` is enabled, FG is active
/// (`fg_each > 1`), and `shown_fps` is finite and positive. Prefixes `~` ONLY when
/// `input.fg_proxy` is true (proxy estimate); measured FG (`fg_proxy == false`, e.g., XeSS-FG)
/// stays 100% clean without `~`.
pub(super) fn fg_shown_fps_int(opts: PanelOpts, input: &PanelInput) -> Option<String> {
    if !opts.fg || input.fg_each <= 1 {
        return None;
    }
    input
        .shown_fps
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|fps| {
            if input.fg_proxy {
                format!("~{fps:.0}")
            } else {
                format!("{fps:.0}")
            }
        })
}

/// Formats an honest FG generator identity badge (`XeFG ×2`, `DLSS FG ×2`, `FSR FG ×2`,
/// `MVFG ×2`, `DittoSR FG ×2`, or fallback `FG ×2`). Returns `None` when `panel_fg` is off or FG inactive.
pub(super) fn fg_chip_text(opts: PanelOpts, fg_each: u32, fg_backend: &str) -> Option<String> {
    if !opts.fg || fg_each <= 1 {
        return None;
    }
    let prefix = match fg_backend {
        "XeSS" => "XeFG",
        "DLSS" => "DLSS FG",
        "FSR" => "FSR FG",
        "MVFG" => "MVFG",
        "DittoSR" => "DittoSR FG",
        _ => "FG",
    };
    Some(format!("{prefix} \u{00D7}{fg_each}"))
}

/// Formats a compact multiplier-only FG pill (`FG ×2`, or `×2` if narrower).
/// Returns `None` when `panel_fg` is off or FG inactive.
pub(super) fn fg_compact_badge_text(
    opts: PanelOpts,
    fg_each: u32,
    font_sz: f32,
    max_tw: f32,
) -> Option<String> {
    if !opts.fg || fg_each <= 1 {
        return None;
    }
    let full = format!("FG \u{00D7}{fg_each}");
    if Canvas::measure(Face::Ui, font_sz, 700, &full).0 <= max_tw {
        return Some(full);
    }
    Some(format!("\u{00D7}{fg_each}"))
}

/// Formats the Dev mode FG output readout (`FG 118`, or `FG 118 (~120)` when both measured
/// and ideal cadence apply and differ by at least 1 FPS, or `FG ~120` when proxy-only).
pub(super) fn fg_dev_output_text(opts: PanelOpts, input: &PanelInput) -> Option<String> {
    if !opts.fg || input.fg_each <= 1 {
        return None;
    }
    if input.fg_proxy {
        return Some(
            input
                .shown_fps
                .map_or_else(|| "FG ~--".to_owned(), |fps| format!("FG ~{fps:.0}")),
        );
    }
    let Some(measured) = input.shown_fps else {
        return Some("FG --".to_owned());
    };
    if let Some(title_fps) = input.title_fps {
        let ideal = title_fps * f64::from(input.fg_each);
        if (measured.round() - ideal.round()).abs() >= 1.0 {
            return Some(format!("FG {measured:.0} (~{ideal:.0})"));
        }
    }
    Some(format!("FG {measured:.0}"))
}

/// Truncates a label with `…` so it fits within `max_w` pixels.
pub(super) fn fit_text(
    face: Face,
    size: f32,
    weight: i32,
    text: &str,
    max_w: f32,
) -> String {
    if max_w <= 4.0 {
        return String::new();
    }
    if Canvas::measure(face, size, weight, text).0 <= max_w {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    for n in (1..chars.len()).rev() {
        let mut s: String = chars[..n].iter().collect();
        while s.ends_with(' ') {
            s.pop();
        }
        s.push('…');
        if Canvas::measure(face, size, weight, &s).0 <= max_w {
            return s;
        }
    }
    "…".to_owned()
}

#[cfg(test)]
pub(super) fn has_fg_green_pixels(c: &Canvas, x0: u32, y0: u32, x1: u32, y1: u32) -> bool {
    let x1 = x1.min(c.w);
    let y1 = y1.min(c.h);
    for y in y0.min(y1)..y1 {
        for x in x0.min(x1)..x1 {
            let idx = ((y * c.w + x) * 4) as usize;
            let r = c.px[idx];
            let g = c.px[idx + 1];
            let b = c.px[idx + 2];
            let a = c.px[idx + 3];
            if a >= 120
                && g >= 100
                && i16::from(g) >= i16::from(r) + 55
                && i16::from(g) >= i16::from(b) + 15
            {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::perf::HudExtra;

    fn opts(fg: bool) -> PanelOpts {
        PanelOpts {
            small_detail: true,
            graph: true,
            vram: true,
            fg,
        }
    }

    #[test]
    fn fg_badges_and_output_honestly_format_and_respect_panel_fg() {
        let on = opts(true);
        let off = opts(false);
        assert_eq!(fg_chip_text(on, 2, "XeSS").as_deref(), Some("XeFG \u{00D7}2"));
        assert_eq!(fg_chip_text(on, 2, "DLSS").as_deref(), Some("DLSS FG \u{00D7}2"));
        assert_eq!(fg_chip_text(on, 2, "FSR").as_deref(), Some("FSR FG \u{00D7}2"));
        assert_eq!(fg_chip_text(on, 3, "MVFG").as_deref(), Some("MVFG \u{00D7}3"));
        assert_eq!(fg_chip_text(on, 2, "DittoSR").as_deref(), Some("DittoSR FG \u{00D7}2"));
        assert_eq!(fg_chip_text(on, 2, "").as_deref(), Some("FG \u{00D7}2"));
        assert_eq!(fg_chip_text(on, 1, "XeSS"), None);
        assert_eq!(fg_chip_text(off, 2, "XeSS"), None);

        // Multiplier-only compact pill (no FPS numbers inside pill).
        assert_eq!(
            fg_compact_badge_text(on, 2, 10.0, 34.0).as_deref(),
            Some("FG \u{00D7}2")
        );
        assert_eq!(
            fg_compact_badge_text(on, 3, 10.0, 34.0).as_deref(),
            Some("FG \u{00D7}3")
        );
        assert_eq!(
            fg_compact_badge_text(on, 2, 10.0, 12.0).as_deref(),
            Some("\u{00D7}2")
        );
        assert_eq!(fg_compact_badge_text(on, 1, 10.0, 34.0), None);
        assert_eq!(fg_compact_badge_text(off, 2, 10.0, 34.0), None);

        let mut input = PanelInput {
            title_fps: Some(60.0),
            title_ms: Some(16.7),
            shown_fps: Some(120.4),
            fg_each: 2,
            fg_backend: "XeSS",
            fg_proxy: true,
            times: Vec::new(),
            stats: crate::overlay::perf::compute_ring_stats(std::iter::empty()),
            dropped: 0,
            gpu_busy: None,
            copied_mb: None,
            commit_bytes: 0,
            vram: None,
            pipelines: [0; 4],
            sys: crate::overlay::perf::SystemMetrics::default(),
            extra: HudExtra::default(),
        };
        assert_eq!(fg_shown_fps_int(on, &input).as_deref(), Some("~120"));
        assert_eq!(fg_shown_fps_int(off, &input), None);
        assert_eq!(fg_dev_output_text(on, &input).as_deref(), Some("FG ~120"));
        assert_eq!(fg_dev_output_text(off, &input), None);

        // Measured FG (`fg_proxy == false`, e.g. XeSS-FG) must stay 100% clean without `~`.
        input.fg_proxy = false;
        assert_eq!(fg_shown_fps_int(on, &input).as_deref(), Some("120"));
        input.fg_proxy = true;

        input.shown_fps = None;
        assert_eq!(fg_shown_fps_int(on, &input), None);
        input.fg_proxy = false;
        assert_eq!(fg_dev_output_text(on, &input).as_deref(), Some("FG --"));

        input.shown_fps = Some(0.0);
        assert_eq!(fg_shown_fps_int(on, &input), None);
        input.shown_fps = Some(f64::NAN);
        assert_eq!(fg_shown_fps_int(on, &input), None);
        input.shown_fps = Some(f64::INFINITY);
        assert_eq!(fg_shown_fps_int(on, &input), None);

        input.shown_fps = Some(118.0);
        assert_eq!(fg_shown_fps_int(on, &input).as_deref(), Some("118"));
        assert_eq!(fg_dev_output_text(on, &input).as_deref(), Some("FG 118 (~120)"));
        input.shown_fps = Some(120.0);
        assert_eq!(fg_dev_output_text(on, &input).as_deref(), Some("FG 120"));

        input.fg_each = 1;
        assert_eq!(fg_shown_fps_int(on, &input), None);
    }

    fn has_foreground_pixels(c: &Canvas, x0: u32, y0: u32, x1: u32, y1: u32) -> bool {
        let x1 = x1.min(c.w);
        let y1 = y1.min(c.h);
        for y in y0.min(y1)..y1 {
            for x in x0.min(x1)..x1 {
                let idx = ((y * c.w + x) * 4) as usize;
                let r = c.px[idx];
                let g = c.px[idx + 1];
                let b = c.px[idx + 2];
                let a = c.px[idx + 3];
                if a >= 64 && (r > 0 || g > 0 || b > 0) {
                    return true;
                }
            }
        }
        false
    }

    #[test]
    fn draw_fps_hero_cell_fits_pairs_without_overflow_and_renders_fg_emerald() {
        let cases: &[(&str, f32, &[f32])] = &[
            ("Minimal", 108.0, &[16.0, 14.0, 12.5, 11.0, 9.5]),
            ("Bar", 104.0, &[16.0, 14.0, 12.5, 11.0, 9.5]),
            ("Normal", 111.0, &[28.0, 24.0, 20.0, 17.0, 14.5, 12.0]),
            ("Dev", 134.0, &[32.0, 24.0, 20.0, 18.0, 15.0, 12.5]),
        ];
        for &(label, w, steps) in cases {
            for &(real_s, fg_s) in &[
                ("2", "4"),
                ("28", "56"),
                ("30", "120"),
                ("30", "~120"),
                ("100", "400"),
                ("100", "~400"),
                ("120", "240"),
                ("1234", "2468"),
            ] {
                for &k in &[0.75f32, 1.0, 1.25, 1.5] {
                    let wk = w * k;
                    let cw = (10.0 + wk + 80.0).ceil() as u32;
                    let ch = (44.0 * k).ceil() as u32;
                    let mut c = Canvas::new(cw, ch);
                    let adv = draw_fps_hero_cell(
                        &mut c,
                        10.0,
                        2.0,
                        wk,
                        ch as f32 - 4.0,
                        k,
                        real_s,
                        Some(fg_s),
                        steps,
                        0.0,
                        false,
                    );
                    let x_end = 10 + wk.ceil() as u32;
                    assert!(
                        adv <= wk + 0.5,
                        "{label} k={k} pair `{real_s} -> {fg_s}` overflowed cell width {wk}: adv={adv}"
                    );
                    assert!(
                        has_fg_green_pixels(&c, 10, 2, x_end, ch - 2),
                        "{label} k={k} pair `{real_s} -> {fg_s}` must render O_FG pixels inside hero cell"
                    );
                    assert!(
                        !has_fg_green_pixels(&c, x_end, 2, cw, ch - 2),
                        "{label} k={k} pair `{real_s} -> {fg_s}` leaked O_FG pixels past cell right edge {x_end}"
                    );
                    assert!(
                        !has_foreground_pixels(&c, x_end, 2, cw, ch - 2),
                        "{label} k={k} pair `{real_s} -> {fg_s}` leaked foreground pixels past cell right edge {x_end}"
                    );
                }
            }

            let mut c_none = Canvas::new(220, 44);
            let adv_none = draw_fps_hero_cell(
                &mut c_none,
                10.0,
                2.0,
                w,
                40.0,
                1.0,
                "60",
                None,
                steps,
                0.0,
                false,
            );
            assert!(adv_none <= w + 0.5);
            assert!(
                !has_fg_green_pixels(&c_none, 0, 0, 220, 44),
                "{label} without fg_fps must not draw O_FG pixels"
            );
            assert!(
                !has_foreground_pixels(&c_none, 10 + w.ceil() as u32, 2, 220, 42),
                "{label} without fg_fps leaked foreground pixels past cell right edge"
            );
        }

        // Hard max_w clamp: when even the 8dp `/` floor exceeds `w`, fall back cleanly to `{real}`
        // with zero pixel bleed past `w`.
        let tight_w = 34.0;
        let mut c_tight = Canvas::new(160, 44);
        let adv_tight = draw_fps_hero_cell(
            &mut c_tight,
            10.0,
            2.0,
            tight_w,
            40.0,
            1.0,
            "100",
            Some("~400"),
            &[16.0, 14.0, 12.5, 11.0, 9.5],
            0.0,
            false,
        );
        let x_end = 10 + tight_w.ceil() as u32;
        assert!(
            adv_tight <= tight_w + 0.5,
            "tight fallback overflowed {tight_w}: adv={adv_tight}"
        );
        assert!(
            !has_fg_green_pixels(&c_tight, 0, 0, 160, 44),
            "tight fallback must drop FG instead of overflowing"
        );
        assert!(
            has_foreground_pixels(&c_tight, 10, 2, x_end, 42),
            "tight fallback must still render real FPS inside cell"
        );
        assert!(
            !has_foreground_pixels(&c_tight, x_end, 2, 160, 42),
            "tight fallback leaked foreground pixels past {x_end}"
        );
    }

    #[test]
    fn glass_alpha_hits_088_at_default_and_tokens_match_spec() {
        assert_eq!(glass_alpha(0.0), 0.0);
        assert!((glass_alpha(0.5) - 0.88).abs() < 1e-6);
        assert!((border_alpha(0.5) - 0.14).abs() < 1e-6);
        assert!((stripe_alpha(0.5) - 0.88).abs() < 1e-6);
        assert_eq!(vram_bar_color(VramPressure::Normal), O_FG);
        assert_eq!(vram_bar_color(VramPressure::OverTarget), O_AMBER);
        assert_eq!(vram_bar_color(VramPressure::OverBudget), O_HITCH);
        assert_eq!(O_LABEL, [163, 168, 186]);
        assert_eq!(O_MS, [180, 197, 255]);
        assert_eq!(O_CYAN, [70, 211, 255]);
        assert_eq!(O_MEMORY, [244, 139, 198]);
        assert_eq!(O_FG, [52, 211, 153]);
        assert_eq!(O_AMBER, [251, 191, 36]);
        assert_eq!(O_HITCH, [248, 113, 113]);
    }

    #[test]
    fn format_resolution_text_uses_p_not_px() {
        let up = Upscale {
            render: [1280, 720],
            output: [1920, 1080],
            backend: "XeSS",
        };
        let target = "720p \u{2192} 1080p";
        let mid_w = Canvas::measure(Face::Ui, 10.0, 700, target).0 + 1.0;
        let full_w = Canvas::measure(Face::Ui, 10.0, 700, "1280\u{00D7}720 \u{2192} 1920\u{00D7}1080").0;
        assert!(mid_w < full_w, "compact vertical pair must be narrower than full dimensions");

        let got = format_resolution_text(Some(up), (1920, 1080), mid_w, Face::Ui, 10.0, 700);
        assert_eq!(got.as_deref(), Some(target));
        assert!(!got.unwrap().contains("px"));
    }
}
