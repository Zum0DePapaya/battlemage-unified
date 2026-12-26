//! Compact RGBA `F9` HUD pills, top-edge horizontal `Bar`, and live `Bench` pill:
//! - [`paint_minimal`]: `230×26` (or `290×26` with FG, `161×26` without SmallDetail), radius `13`.
//! - [`paint_bar`]: `940×28` top-edge strip, radius `6`, progressive simplification before fit floor.
//! - [`paint_bench_pill`]: `480×30` (or `256×30` compact) bottom-center benchmark pill using `panels::colour()`.

use super::super::bench::{
    BenchHudPhase, BenchHudSnapshot, format_fps_label, format_phase_label, format_zone_index,
    progress_fraction,
};
use super::super::panels;
use super::super::perf::{PanelInput, PanelOpts};
use super::canvas::{Align, Canvas, Face};
use super::paint::{
    EM_DASH, O_AMBER, O_BORDER, O_CYAN, O_FG, O_MS, O_TEXT, O_WHITE, compute_fit,
    draw_bar_bottom_rule, draw_chip, draw_dot, draw_kv_cell, draw_text_mid, draw_value_unit_cell,
    fit_text, format_scaler_chip, gib, glass_alpha, paint_glass_backdrop, vram_pressure,
    vram_pressure_color,
};

fn fmt_fps_int(v: Option<f64>) -> String {
    v.filter(|x| x.is_finite() && *x > 0.0)
        .map_or_else(|| EM_DASH.to_owned(), |x| format!("{x:.0}"))
}

fn fmt_ms_1(v: Option<f64>) -> String {
    v.filter(|x| x.is_finite() && *x > 0.0)
        .map_or_else(|| EM_DASH.to_owned(), |x| format!("{x:.1}"))
}

fn fmt_low_fps(low_ms: Option<f32>) -> String {
    low_ms
        .filter(|x| x.is_finite() && *x > 0.0)
        .map_or_else(|| EM_DASH.to_owned(), |ms| format!("{:.0}", 1000.0 / f64::from(ms)))
}

/// FPS-only `94×26` emergency fallback pill when Minimal cannot fit at `k >= 0.60`.
pub(super) fn paint_fps_only(input: &PanelInput, output: (u32, u32), margin: u32) -> Canvas {
    let Some(fit) = compute_fit(94.0, 26.0, output, margin, false, false) else {
        return Canvas::new(0, 0);
    };
    if fit.below_geom_floor() {
        return Canvas::new(0, 0);
    }
    let k = fit.k;
    let theme = panels::colour();
    let opacity = panels::opacity();
    let strong_shadow = glass_alpha(opacity) <= 0.0;
    let mut c = Canvas::new(fit.px_w, fit.px_h);
    let (wf, hf) = (fit.px_w as f32, fit.px_h as f32);
    paint_glass_backdrop(&mut c, wf, hf, (13.0 * k).min(hf * 0.5), theme, opacity);
    let fps_s = fmt_fps_int(input.title_fps);
    draw_value_unit_cell(
        &mut c,
        10.0 * k,
        0.0,
        74.0 * k,
        hf,
        k,
        &fps_s,
        None,
        "FPS",
        16.0,
        700,
        O_WHITE,
        strong_shadow,
    );
    c
}

/// Minimal pill (`230×26`, `290×26` with FG, `-69` without `SmallDetail`, radius `13`).
/// Falls back to `94×26` FPS-only, then hides when geometry pushes `k < 0.60`.
pub(super) fn paint_minimal(opts: PanelOpts, input: &PanelInput, output: (u32, u32)) -> Canvas {
    paint_minimal_with_margin(opts, input, output, panels::painted_margin(output.1))
}

pub(super) fn paint_minimal_with_margin(
    opts: PanelOpts,
    input: &PanelInput,
    output: (u32, u32),
    margin: u32,
) -> Canvas {
    let base_w: f32 = if opts.small_detail { 230.0 } else { 161.0 };
    let show_fg = opts.fg && input.fg_each > 1;
    let nom_w = base_w + if show_fg { 60.0 } else { 0.0 };
    let nom_h = 26.0;

    let Some(fit) = compute_fit(nom_w, nom_h, output, margin, false, false) else {
        return Canvas::new(0, 0);
    };
    if fit.below_geom_floor() {
        return paint_fps_only(input, output, margin);
    }

    let k = fit.k;
    let theme = panels::colour();
    let opacity = panels::opacity();
    let strong_shadow = glass_alpha(opacity) <= 0.0;
    let mut c = Canvas::new(fit.px_w, fit.px_h);
    let (wf, hf) = (fit.px_w as f32, fit.px_h as f32);
    paint_glass_backdrop(&mut c, wf, hf, (13.0 * k).min(hf * 0.5), theme, opacity);

    let fps_s = fmt_fps_int(input.title_fps);
    let ms_s = fmt_ms_1(input.title_ms);

    // x=10..78: F title FPS + L FPS
    draw_value_unit_cell(
        &mut c,
        10.0 * k,
        0.0,
        68.0 * k,
        hf,
        k,
        &fps_s,
        None,
        "FPS",
        16.0,
        700,
        O_WHITE,
        strong_shadow,
    );

    // dot x=84 y=13
    draw_dot(&mut c, 84.0 * k, 13.0 * k, k);

    // x=90..151: V ms + L ms
    draw_value_unit_cell(
        &mut c,
        90.0 * k,
        0.0,
        61.0 * k,
        hf,
        k,
        &ms_s,
        None,
        "ms",
        13.0,
        600,
        O_MS,
        strong_shadow,
    );

    if opts.small_detail {
        // dot x=157 y=13
        draw_dot(&mut c, 157.0 * k, 13.0 * k, k);
        // x=163..220: L 1% + V low FPS
        let low_s = fmt_low_fps(input.stats.low_1_ms());
        draw_kv_cell(
            &mut c,
            163.0 * k,
            0.0,
            57.0 * k,
            hf,
            k,
            "1%",
            &low_s,
            None,
            false,
            O_WHITE,
            strong_shadow,
        );
    }

    if show_fg {
        let full = format!("FG \u{00D7}{}", input.fg_each);
        let chip_w = 54.0 * k;
        let max_tw = (chip_w - 10.0 * k).max(4.0);
        let txt = if Canvas::measure(Face::Ui, 10.0 * k, 700, &full).0 <= max_tw {
            full.as_str()
        } else {
            "FG"
        };
        draw_chip(
            &mut c,
            (base_w - 4.0) * k,
            4.0 * k,
            chip_w,
            18.0 * k,
            k,
            O_FG,
            O_FG,
            opacity,
            txt,
        );
    }

    c
}

/// Planned Bar column visibility and nominal width (pure geometry, testable without GDI).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct BarPlan {
    pub(super) show_graph: bool,
    pub(super) show_vram: bool,
    pub(super) show_ram: bool,
    pub(super) show_fg: bool,
    pub(super) show_scaler: bool,
    pub(super) nom_w: f32,
    pub(super) nom_h: f32,
}

impl BarPlan {
    pub(super) fn nominal_width(
        show_graph: bool,
        show_vram: bool,
        show_ram: bool,
        show_fg: bool,
        show_scaler: bool,
    ) -> f32 {
        // 12..100 (88) + 100..184 (84) + 184..262 (78) + 600..684 CPU (84) + 24 outer margins = 358
        let mut w = 12.0 + 88.0 + 84.0 + 78.0 + 84.0 + 12.0;
        if show_graph {
            w += 136.0;
        }
        if show_vram {
            w += 202.0; // GPU 84 + VRAM 118
        }
        if show_ram {
            w += 114.0;
        }
        if show_fg {
            w += 60.0;
        }
        if show_scaler {
            w += 130.0;
        }
        w
    }

    pub(super) fn build(opts: PanelOpts, has_fg: bool, has_scaler: bool, output: (u32, u32)) -> Option<(Self, super::paint::FitResult)> {
        let mut show_graph = opts.graph;
        let mut show_vram = opts.vram;
        let mut show_ram = true;
        let show_fg = opts.fg && has_fg;
        let mut show_scaler = has_scaler;

        loop {
            let nom_w = Self::nominal_width(show_graph, show_vram, show_ram, show_fg, show_scaler);
            let fit = compute_fit(nom_w, 28.0, output, 0, false, true)?;
            if !fit.below_geom_floor() {
                return Some((
                    Self {
                        show_graph,
                        show_vram,
                        show_ram,
                        show_fg,
                        show_scaler,
                        nom_w,
                        nom_h: 28.0,
                    },
                    fit,
                ));
            }
            // Constrained-width simplification order (§3): scaler -> RAM -> graph -> VRAM.
            if show_scaler {
                show_scaler = false;
            } else if show_ram {
                show_ram = false;
            } else if show_graph {
                show_graph = false;
            } else if show_vram {
                show_vram = false;
            } else {
                return None;
            }
        }
    }
}

/// Top-edge horizontal `Bar` (`940×28`, radius `6`, bottom accent rule).
/// Simplifies scaler -> RAM -> graph -> VRAM before falling back to Minimal (top-edge) -> FPS-only -> hide.
pub(super) fn paint_bar(opts: PanelOpts, input: &PanelInput, output: (u32, u32)) -> Canvas {
    let has_fg = input.fg_each > 1;
    let has_scaler = input.extra.upscale.is_some();
    let Some((plan, fit)) = BarPlan::build(opts, has_fg, has_scaler, output) else {
        return paint_minimal_with_margin(opts, input, output, 0);
    };

    let k = fit.k;
    let theme = panels::colour();
    let opacity = panels::opacity();
    let strong_shadow = glass_alpha(opacity) <= 0.0;
    let mut c = Canvas::new(fit.px_w, fit.px_h);
    let (wf, hf) = (fit.px_w as f32, fit.px_h as f32);
    paint_glass_backdrop(&mut c, wf, hf, (6.0 * k).min(hf * 0.45), theme, opacity);
    draw_bar_bottom_rule(&mut c, wf, hf, k, theme, opacity);

    let div_h = 14.0 * k;
    let div_y = ((hf - div_h) * 0.5).round();
    let mut x = 12.0 * k;
    let mut first = true;
    let mut draw_sep = |c: &mut Canvas, at_x: f32| {
        if !first {
            c.fill_rect(at_x.round(), div_y, 1.0, div_h, O_BORDER, 0.14);
        }
        first = false;
    };

    // 1. 12..100 (w=88): FPS
    draw_sep(&mut c, x);
    let fps_s = fmt_fps_int(input.title_fps);
    draw_value_unit_cell(
        &mut c,
        x + 4.0 * k,
        0.0,
        80.0 * k,
        hf,
        k,
        &fps_s,
        None,
        "FPS",
        16.0,
        700,
        O_WHITE,
        strong_shadow,
    );
    x += 88.0 * k;

    // 2. 100..184 (w=84): title ms
    draw_sep(&mut c, x);
    let ms_s = fmt_ms_1(input.title_ms);
    draw_value_unit_cell(
        &mut c,
        x + 4.0 * k,
        0.0,
        76.0 * k,
        hf,
        k,
        &ms_s,
        None,
        "ms",
        13.0,
        600,
        O_MS,
        strong_shadow,
    );
    x += 84.0 * k;

    // 3. 184..262 (w=78): 1% low FPS (independent of Minimal's SmallDetail)
    draw_sep(&mut c, x);
    let low_s = fmt_low_fps(input.stats.low_1_ms());
    draw_kv_cell(
        &mut c,
        x + 4.0 * k,
        0.0,
        70.0 * k,
        hf,
        k,
        "1%",
        &low_s,
        None,
        false,
        O_WHITE,
        strong_shadow,
    );
    x += 78.0 * k;

    // 4. 262..398 (w=136): sparkline at (x+4, 5, 128, 18)
    if plan.show_graph {
        draw_sep(&mut c, x);
        let hitch_thresh = input.stats.hitch_threshold_ms.map(|t| t as f32);
        c.draw_area_graph(
            x + 4.0 * k,
            5.0 * k,
            128.0 * k,
            18.0 * k,
            &input.times,
            hitch_thresh,
            None,
            k,
            true,
        );
        x += 136.0 * k;
    }

    // 5. 398..482 (w=84): GPU busy %  &  6. 482..600 (w=118): VRAM used GiB
    if plan.show_vram {
        draw_sep(&mut c, x);
        let gpu_s = input
            .gpu_busy
            .filter(|v| v.is_finite())
            .map_or_else(|| EM_DASH.to_owned(), |v| format!("{v:.0}%"));
        draw_kv_cell(
            &mut c,
            x + 4.0 * k,
            0.0,
            76.0 * k,
            hf,
            k,
            "GPU",
            &gpu_s,
            None,
            false,
            O_TEXT,
            strong_shadow,
        );
        x += 84.0 * k;

        draw_sep(&mut c, x);
        let pressure = vram_pressure(input.vram.as_ref());
        let (vram_s, vram_short) = match &input.vram {
            Some(v) if v.budget > 0 => (
                format!("{:.1} GiB", gib(v.used)),
                Some(format!("{:.1}G", gib(v.used))),
            ),
            _ => (EM_DASH.to_owned(), None),
        };
        draw_kv_cell(
            &mut c,
            x + 4.0 * k,
            0.0,
            110.0 * k,
            hf,
            k,
            "VRAM",
            &vram_s,
            vram_short.as_deref(),
            false,
            vram_pressure_color(pressure),
            strong_shadow,
        );
        x += 118.0 * k;
    }

    // 7. 600..684 (w=84): process CPU %
    draw_sep(&mut c, x);
    let cpu_s = input
        .sys
        .proc_cpu_pct
        .filter(|v| v.is_finite())
        .map_or_else(|| EM_DASH.to_owned(), |v| format!("{v:.0}%"));
    draw_kv_cell(
        &mut c,
        x + 4.0 * k,
        0.0,
        76.0 * k,
        hf,
        k,
        "CPU",
        &cpu_s,
        None,
        false,
        O_MS,
        strong_shadow,
    );
    x += 84.0 * k;

    // 8. 684..798 (w=114): RAM working set GiB
    if plan.show_ram {
        draw_sep(&mut c, x);
        let (ram_s, ram_short) = if input.sys.ram_ws_bytes > 0 {
            (
                format!("{:.1} GiB", gib(input.sys.ram_ws_bytes)),
                Some(format!("{:.1}G", gib(input.sys.ram_ws_bytes))),
            )
        } else {
            (EM_DASH.to_owned(), None)
        };
        draw_kv_cell(
            &mut c,
            x + 4.0 * k,
            0.0,
            106.0 * k,
            hf,
            k,
            "RAM",
            &ram_s,
            ram_short.as_deref(),
            false,
            O_TEXT,
            strong_shadow,
        );
        x += 114.0 * k;
    }

    // Optional FG chip (60 dp before scaler, 54×18 chip at y=5)
    if plan.show_fg {
        let full = format!("FG \u{00D7}{}", input.fg_each);
        let chip_w = 54.0 * k;
        let max_tw = (chip_w - 10.0 * k).max(4.0);
        let txt = if Canvas::measure(Face::Ui, 10.0 * k, 700, &full).0 <= max_tw {
            full.as_str()
        } else {
            "FG"
        };
        draw_chip(
            &mut c,
            x + 3.0 * k,
            5.0 * k,
            chip_w,
            18.0 * k,
            k,
            O_FG,
            O_FG,
            opacity,
            txt,
        );
        x += 60.0 * k;
    }

    // 9. 798..928 (w=130): scaler + scale chip at (x+4, 5, 122, 18)
    if plan.show_scaler
        && let Some(u) = input.extra.upscale
    {
        let chip_w = 122.0 * k;
        let label = format_scaler_chip(u, (chip_w - 10.0 * k).max(4.0), k);
        draw_chip(
            &mut c,
            x + 4.0 * k,
            5.0 * k,
            chip_w,
            18.0 * k,
            k,
            O_CYAN,
            O_CYAN,
            opacity,
            &label,
        );
    }

    c
}

/// Formats the zone label for Bench pill while ellipsizing ONLY the zone name
/// so the `{index}/{count}` prefix (or route fallback) stays intact.
fn fit_bench_zone(snap: &BenchHudSnapshot, max_w: f32, size: f32) -> String {
    if snap.zone_count > 0 && snap.zone_index > 0 {
        let prefix = format!("{}/{}", snap.zone_index, snap.zone_count);
        if snap.zone_name.is_empty() {
            return prefix;
        }
        let full = format!("{prefix} {}", snap.zone_name);
        if Canvas::measure(Face::Ui, size, 600, &full).0 <= max_w {
            return full;
        }
        let pref_sp = format!("{prefix} ");
        let pref_w = Canvas::measure(Face::Ui, size, 600, &pref_sp).0;
        let rem = max_w - pref_w;
        if rem <= 10.0 {
            return prefix;
        }
        let fitted_name = fit_text(Face::Ui, size, 600, &snap.zone_name, rem);
        format!("{pref_sp}{fitted_name}")
    } else if !snap.route_name.is_empty() {
        fit_text(Face::Ui, size, 600, &snap.route_name, max_w)
    } else {
        "route".to_owned()
    }
}

/// Live bottom-center Benchmark pill (`480×30`, radius `15`) using `panels::colour()`
/// and `panels::opacity()`. Compact fallback `256×30`, then scales or hides rather than clipping.
pub(super) fn paint_bench_pill(snap: &BenchHudSnapshot, output: (u32, u32)) -> Canvas {
    let margin = panels::bench_margin(output.1);
    let theme = panels::colour();
    let opacity = panels::opacity();
    let strong_shadow = glass_alpha(opacity) <= 0.0;

    // Pick full (480x30) if geom_cap >= 0.60, else compact (256x30).
    let (compact_mode, fit) = match compute_fit(480.0, 30.0, output, margin, false, false) {
        Some(f) if !f.below_geom_floor() => (false, f),
        _ => match compute_fit(256.0, 30.0, output, margin, false, false) {
            Some(f) if f.k >= 0.35 => (true, f),
            _ => return Canvas::new(0, 0),
        },
    };

    let k = fit.k;
    let mut c = Canvas::new(fit.px_w, fit.px_h);
    let (wf, hf) = (fit.px_w as f32, fit.px_h as f32);
    paint_glass_backdrop(&mut c, wf, hf, (15.0 * k).min(hf * 0.5), theme, opacity);

    let (phase_text_col, rail_col) = match snap.phase {
        BenchHudPhase::WaitFadeIn | BenchHudPhase::Settle | BenchHudPhase::Warmup => {
            (O_AMBER, O_AMBER)
        }
        BenchHudPhase::Sampling => (O_WHITE, theme.accent),
        BenchHudPhase::Done => (O_FG, O_FG),
    };

    let phase_s = format_phase_label(snap);
    let fps_s = format!("{} FPS", format_fps_label(snap.running_fps));
    let row_y = 5.0 * k;
    let row_h = 18.0 * k;

    if !compact_mode {
        // B BENCH x=12..60
        draw_chip(
            &mut c,
            12.0 * k,
            row_y,
            48.0 * k,
            row_h,
            k,
            theme.accent,
            O_WHITE,
            opacity,
            "BENCH",
        );
        // L zone x=66..244 (w=178)
        let zone_s = fit_bench_zone(snap, 178.0 * k, 11.0 * k);
        draw_text_mid(
            &mut c,
            Face::Ui,
            66.0 * k,
            row_y,
            row_h,
            11.0 * k,
            600,
            O_TEXT,
            1.0,
            Align::Left,
            strong_shadow,
            &zone_s,
        );
        // S phase x=250..370 (w=120)
        let phase_fit = fit_text(Face::Ui, 12.0 * k, 700, &phase_s, 120.0 * k);
        draw_text_mid(
            &mut c,
            Face::Ui,
            250.0 * k,
            row_y,
            row_h,
            12.0 * k,
            700,
            phase_text_col,
            1.0,
            Align::Left,
            strong_shadow,
            &phase_fit,
        );
        // M running FPS x=376..468 right
        draw_text_mid(
            &mut c,
            Face::Mono,
            468.0 * k,
            row_y,
            row_h,
            11.0 * k,
            600,
            O_WHITE,
            1.0,
            Align::Right,
            strong_shadow,
            &fps_s,
        );
        // Phase progress rail (18, 25, 444, 2)
        if let Some(frac) = progress_fraction(snap) {
            c.draw_progress_bar(18.0 * k, 25.0 * k, 444.0 * k, (2.0 * k).max(1.0), frac, rail_col, None, false);
        }
    } else {
        // Compact 256×30: zone index 12..70, phase 74..174, FPS 178..244, rail w=220
        let idx_s = fit_text(Face::Ui, 11.0 * k, 600, &format_zone_index(snap), 58.0 * k);
        draw_text_mid(
            &mut c,
            Face::Ui,
            12.0 * k,
            row_y,
            row_h,
            11.0 * k,
            600,
            O_TEXT,
            1.0,
            Align::Left,
            strong_shadow,
            &idx_s,
        );
        let phase_fit = fit_text(Face::Ui, 11.0 * k, 700, &phase_s, 100.0 * k);
        draw_text_mid(
            &mut c,
            Face::Ui,
            74.0 * k,
            row_y,
            row_h,
            11.0 * k,
            700,
            phase_text_col,
            1.0,
            Align::Left,
            strong_shadow,
            &phase_fit,
        );
        draw_text_mid(
            &mut c,
            Face::Mono,
            244.0 * k,
            row_y,
            row_h,
            10.5 * k,
            600,
            O_WHITE,
            1.0,
            Align::Right,
            strong_shadow,
            &fps_s,
        );
        if let Some(frac) = progress_fraction(snap) {
            c.draw_progress_bar(18.0 * k, 25.0 * k, 220.0 * k, (2.0 * k).max(1.0), frac, rail_col, None, false);
        }
    }

    c
}
