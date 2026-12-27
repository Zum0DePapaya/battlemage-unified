//! Rich RGBA corner telemetry cards for `F9`:
//! - [`paint_compact`] (`Size::Normal`, `276×196` default): hero FPS/ms + bound chip,
//!   cyan area graph with amber 1% dashed guide, 3-up pacing strip, full-width VRAM pressure bar,
//!   and clean `GPU | CPU | RAM` bottom telemetry row.
//! - [`paint_dev`] (`Size::Dev`, `432×620` default): vertical single-column corner
//!   dashboard (12.92% of 1080p, capped at <=36% width and <=24% viewport area) with
//!   Pacing, Memory, Streaming, and Runtime sections.

use super::super::panels;
use super::super::perf::{PanelInput, PanelOpts, VramInfo, format_commit_id, format_uptime_hms, storage_diagnostics_supported};
use super::canvas::{Align, Canvas, Face};
use super::paint::{
    EM_DASH, O_AMBER, O_CYAN, O_FG, O_HITCH, O_LABEL, O_MEMORY, O_MS, O_TEXT, O_WHITE,
    compute_fit, draw_bound_chip, draw_card_top_rule, draw_chip, draw_fps_hero_cell, draw_h_rule,
    draw_kv_cell, draw_section_heading, draw_text_mid, draw_v_rule,
    draw_vram_bar_with_budget_tick, dxgi_ratio_label, fg_chip_text, fg_compact_badge_text,
    fg_dev_output_text, fg_shown_fps_int, fit_text, format_resolution_text, format_scaler_chip,
    gib, glass_alpha, paint_glass_backdrop, size_label, stripe_alpha, vram_pressure,
    vram_pressure_color,
};
use super::small::paint_minimal;
use crate::hostmem::Pool;

const POOL_FREE: [u8; 3] = [112, 132, 162];
const POOL_OTHER: [u8; 3] = [136, 140, 150];
const POOL_UNNAMED: [u8; 3] = [84, 92, 110];
const POOL_ROW_MIN_BYTES: u64 = 64 << 20;
const MAX_DEV_STRIP_POOLS: usize = 6;

const COMPACT_HERO_X: f32 = 21.0;
const COMPACT_HERO_W: f32 = 111.0;
const COMPACT_BOUND_W: f32 = 74.0;
const COMPACT_FG_W: f32 = 44.0;

const DEV_HERO_X: f32 = 14.0;
const DEV_HERO_W: f32 = 134.0;
const DEV_MS_X: f32 = 154.0;
const DEV_MS_MAX_W: f32 = 80.0;
const DEV_BOUND_X: f32 = 238.0;
const DEV_BOUND_W: f32 = 84.0;
const DEV_FG_X: f32 = 326.0;
const DEV_FG_W: f32 = 92.0;

pub(super) fn pool_hud_name(pool: Pool) -> &'static str {
    let (key, fallback) = match pool {
        Pool::Streamed => ("perf.pool.streamed", "World Textures"),
        Pool::Textures => ("perf.pool.textures", "Render & Tex"),
        Pool::Copies => ("perf.pool.copies", "Synced Buffers"),
        Pool::FedHeap => ("perf.pool.fed_heap", "Title Heap"),
        Pool::Geometry => ("perf.pool.geometry", "Mesh Geometry"),
        Pool::RayTracing => ("perf.pool.ray_tracing", "Ray Tracing"),
        Pool::Bind => ("perf.pool.bind", "Bind Tables"),
        Pool::FrameGen => ("perf.pool.frame_gen", "Frame Gen"),
        Pool::Sharpen => ("perf.pool.sharpen", "Sharpening"),
        Pool::Upload => ("perf.pool.upload", "Upload Staging"),
        Pool::ReadBack => ("perf.pool.read_back", "GPU Readback"),
        Pool::Diagnostics => ("perf.pool.diagnostics", "Profiler"),
        Pool::AliasPool => ("perf.pool.alias_pool", "Aliased Pool"),
    };
    larp_core::i18n::lookup(key).unwrap_or(fallback)
}

fn fmt_fps_from_ms(ms: Option<f32>) -> String {
    match ms {
        Some(v) if v.is_finite() && v > 0.0 => format!("{:.0}", 1000.0 / f64::from(v)),
        _ => EM_DASH.to_owned(),
    }
}

fn fmt_ms_opt(v: Option<f32>) -> String {
    v.filter(|x| x.is_finite() && *x > 0.0)
        .map_or_else(|| EM_DASH.to_owned(), |x| format!("{x:.1}"))
}

fn fmt_ms_f64_opt(v: Option<f64>) -> String {
    v.filter(|x| x.is_finite() && *x > 0.0)
        .map_or_else(|| EM_DASH.to_owned(), |x| format!("{x:.1}"))
}

/// Pure planned geometry for Compact card (testable without OS glyph rasterization).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CompactPlan {
    pub(super) nom_w: f32,
    pub(super) nom_h: f32,
    pub(super) show_graph: bool,
    pub(super) show_vram: bool,
}

impl CompactPlan {
    pub(super) fn compute(opts: PanelOpts) -> Self {
        let mut h = 196.0;
        if !opts.graph {
            h -= 58.0; // remove graph band
        }
        if !opts.vram {
            h -= 34.0; // remove VRAM band
        }
        Self {
            nom_w: 276.0,
            nom_h: h,
            show_graph: opts.graph,
            show_vram: opts.vram,
        }
    }
}

/// Paints the `Compact` (`Size::Normal`) corner telemetry card (`276×196` default, radius `10`).
pub(super) fn paint_compact(opts: PanelOpts, input: &PanelInput, output: (u32, u32)) -> Canvas {
    let plan = CompactPlan::compute(opts);
    let margin = panels::painted_margin(output.1);
    let Some(fit) = compute_fit(plan.nom_w, plan.nom_h, output, margin, false, false) else {
        return Canvas::new(0, 0);
    };
    if fit.below_geom_floor() {
        return paint_minimal(opts, input, output);
    }

    let k = fit.k;
    let theme = panels::colour();
    let opacity = panels::opacity();
    let strong_shadow = glass_alpha(opacity) <= 0.0;
    let mut c = Canvas::new(fit.px_w, fit.px_h);
    let (wf, hf) = (fit.px_w as f32, fit.px_h as f32);

    paint_glass_backdrop(&mut c, wf, hf, (10.0 * k).min(hf * 0.45), theme, opacity);
    draw_card_top_rule(&mut c, wf, k, theme, opacity);

    let show_fg = opts.fg && input.fg_each > 1;
    let show_bound = opts.vram && input.extra.bound.is_some();
    let mut shift = 0.0f32;

    // 1. Header y=8, h=38
    {
        let y = 8.0 * k;
        let h = 38.0 * k;
        // Left 3dp theme accent bar (x=12, y=14, h=24)
        let accent_a = stripe_alpha(opacity);
        if accent_a > 0.0 {
            c.fill_rounded_rect(
                12.0 * k,
                14.0 * k,
                (3.0 * k).max(1.5),
                24.0 * k,
                1.5 * k,
                theme.accent,
                accent_a,
            );
        }

        let fps_s = input
            .title_fps
            .filter(|v| v.is_finite() && *v > 0.0)
            .map_or_else(|| EM_DASH.to_owned(), |v| format!("{v:.0}"));
        let fg_fps = fg_shown_fps_int(opts, input);
        let ms_s = input
            .title_ms
            .filter(|v| v.is_finite() && *v > 0.0)
            .map_or_else(|| format!("{EM_DASH} ms"), |v| format!("{v:.1} ms"));

        // Hero FPS (28 -> 24 -> 20 -> 17dp) + optional `→ {fg}` + `FPS` on left (x=21..132)
        draw_fps_hero_cell(
            &mut c,
            COMPACT_HERO_X * k,
            y,
            COMPACT_HERO_W * k,
            h,
            k,
            &fps_s,
            fg_fps.as_deref(),
            &[28.0, 24.0, 20.0, 17.0, 14.5, 12.0],
            4.0,
            strong_shadow,
        );

        // Right side: XX.X ms + compact bound chip + clean multiplier-only `FG ×N` chip without overlap
        let has_any_chip = show_bound || show_fg;
        let mut m_sz = 13.0 * k;
        if Canvas::measure(Face::Mono, m_sz, 600, &ms_s).0 > 96.0 * k {
            m_sz = 11.0 * k;
        }
        if has_any_chip {
            draw_text_mid(
                &mut c,
                Face::Mono,
                264.0 * k,
                8.0 * k,
                18.0 * k,
                m_sz,
                600,
                O_MS,
                1.0,
                Align::Right,
                strong_shadow,
                &ms_s,
            );
            let chip_y = 27.0 * k;
            let chip_h = 17.0 * k;
            let mut right_edge = 264.0;
            if let Some(bound) = input.extra.bound
                && opts.vram
            {
                let bw = COMPACT_BOUND_W;
                right_edge -= bw;
                draw_bound_chip(
                    &mut c,
                    right_edge * k,
                    chip_y,
                    bw * k,
                    chip_h,
                    k,
                    bound,
                    theme,
                    opacity,
                );
                right_edge -= 4.0;
            }
            if show_fg {
                let fw = COMPACT_FG_W;
                right_edge -= fw;
                let max_tw = (fw - 10.0) * k;
                if let Some(fg_lbl) = fg_compact_badge_text(opts, input.fg_each, 10.0 * k, max_tw) {
                    draw_chip(
                        &mut c,
                        right_edge * k,
                        chip_y,
                        fw * k,
                        chip_h,
                        k,
                        O_FG,
                        O_FG,
                        opacity,
                        &fg_lbl,
                    );
                }
            }
        } else {
            draw_text_mid(
                &mut c,
                Face::Mono,
                264.0 * k,
                y,
                h,
                m_sz,
                600,
                O_MS,
                1.0,
                Align::Right,
                strong_shadow,
                &ms_s,
            );
        }
    }

    // 2. Graph band y=49, h=50 (removed 58dp when !opts.graph)
    if opts.graph {
        let hitch_thresh = input.stats.hitch_threshold_ms.map(|t| t as f32);
        c.draw_area_graph(
            12.0 * k,
            49.0 * k,
            252.0 * k,
            50.0 * k,
            &input.times,
            hitch_thresh,
            input.stats.low_1_ms(),
            k,
            false,
        );
    } else {
        shift += 58.0;
    }

    // 3. 3-up pacing strip y=104, h=33 with vertical 1px pipe dividers
    {
        let y = (104.0 - shift) * k;
        let avg_lbl = input
            .stats
            .window_span_label()
            .map_or_else(|| "Avg (60s)".to_owned(), |span| format!("Avg ({span})"));
        let avg_s = input
            .stats
            .avg_ms()
            .filter(|x| x.is_finite() && *x > 0.0)
            .map_or_else(|| EM_DASH.to_owned(), |x| format!("{x:.1} ms"));
        let low1_s = input
            .stats
            .low_1_ms()
            .filter(|x| x.is_finite() && *x > 0.0)
            .map_or_else(|| EM_DASH.to_owned(), |ms| format!("{:.0} fps", 1000.0 / f64::from(ms)));
        let p99_s = input
            .stats
            .p99_ms
            .filter(|x| x.is_finite() && *x > 0.0)
            .map_or_else(|| EM_DASH.to_owned(), |x| format!("{x:.1} ms"));

        draw_v_rule(&mut c, 96.0 * k, y + 3.0 * k, 27.0 * k, 0.18);
        draw_v_rule(&mut c, 180.0 * k, y + 3.0 * k, 27.0 * k, 0.18);

        let cols = [
            (12.0, 82.0, avg_lbl.as_str(), avg_s.as_str(), O_TEXT),
            (97.0, 82.0, "1% low", low1_s.as_str(), O_AMBER),
            (182.0, 82.0, "p99", p99_s.as_str(), O_MS),
        ];
        for (cx, cw, lbl, val, col) in cols {
            let mid_x = (cx + cw * 0.5) * k;
            let fitted_lbl = fit_text(Face::Ui, 10.5 * k, 600, lbl, cw * k);
            draw_text_mid(
                &mut c,
                Face::Ui,
                mid_x,
                y,
                13.0 * k,
                10.5 * k,
                600,
                O_LABEL,
                1.0,
                Align::Center,
                strong_shadow,
                &fitted_lbl,
            );
            let mut v_sz = 14.0 * k;
            if Canvas::measure(Face::Mono, v_sz, 700, val).0 > (cw - 4.0) * k {
                v_sz = 12.0 * k;
            }
            if Canvas::measure(Face::Mono, v_sz, 700, val).0 > (cw - 4.0) * k {
                v_sz = 10.5 * k;
            }
            draw_text_mid(
                &mut c,
                Face::Mono,
                mid_x,
                y + 13.0 * k,
                20.0 * k,
                v_sz,
                700,
                col,
                1.0,
                Align::Center,
                strong_shadow,
                val,
            );
        }
    }

    // 4. VRAM band y=140..167 (removed 34dp when !opts.vram): full-width VRAM row + bar (no GPU %)
    if opts.vram {
        let y_row = (140.0 - shift) * k;
        let pressure = vram_pressure(input.vram.as_ref());
        let (vram_s, vram_short) = match &input.vram {
            Some(v) if v.budget > 0 => (
                format!("{:.1} / {:.1} GiB", gib(v.used), gib(v.budget)),
                Some(format!("{:.1}/{:.1}G", gib(v.used), gib(v.budget))),
            ),
            _ => (EM_DASH.to_owned(), None),
        };
        draw_kv_cell(
            &mut c,
            12.0 * k,
            y_row,
            252.0 * k,
            17.0 * k,
            k,
            "VRAM",
            &vram_s,
            vram_short.as_deref(),
            false,
            vram_pressure_color(pressure),
            strong_shadow,
        );

        if let Some(vram) = &input.vram
            && vram.budget > 0
        {
            draw_vram_bar_with_budget_tick(
                &mut c,
                12.0 * k,
                (160.0 - shift) * k,
                252.0 * k,
                (5.0 * k).max(3.0),
                k,
                vram,
                pressure,
            );
        }
    } else {
        shift += 34.0;
    }

    // 5. Bottom Telemetry Row y=173, h=22 separated by subtle top horizontal rule
    {
        draw_h_rule(&mut c, 12.0 * k, (172.0 - shift) * k, 252.0 * k);
        let y = (173.0 - shift) * k;
        let h = 22.0 * k;
        let div_h = 12.0 * k;
        let div_y = y + (h - div_h) * 0.5;

        let cpu_s = input
            .sys
            .proc_cpu_pct
            .filter(|v| v.is_finite())
            .map_or_else(|| EM_DASH.to_owned(), |v| format!("{v:.0}%"));
        let (ram_s, ram_short) = if input.sys.ram_ws_bytes > 0 {
            (
                format!("{:.1} GiB", gib(input.sys.ram_ws_bytes)),
                Some(format!("{:.1}G", gib(input.sys.ram_ws_bytes))),
            )
        } else {
            (EM_DASH.to_owned(), None)
        };

        if opts.vram {
            let gpu_s = input
                .gpu_busy
                .filter(|v| v.is_finite())
                .map_or_else(|| EM_DASH.to_owned(), |v| format!("{v:.0}%"));
            draw_kv_cell(&mut c, 12.0 * k, y, 70.0 * k, h, k, "GPU", &gpu_s, None, true, O_TEXT, strong_shadow);
            draw_v_rule(&mut c, 86.0 * k, div_y, div_h, 0.18);
            draw_kv_cell(&mut c, 91.0 * k, y, 70.0 * k, h, k, "CPU", &cpu_s, None, true, O_MS, strong_shadow);
            draw_v_rule(&mut c, 165.0 * k, div_y, div_h, 0.18);
            draw_kv_cell(
                &mut c,
                170.0 * k,
                y,
                94.0 * k,
                h,
                k,
                "RAM",
                &ram_s,
                ram_short.as_deref(),
                true,
                O_TEXT,
                strong_shadow,
            );
        } else {
            draw_kv_cell(&mut c, 12.0 * k, y, 120.0 * k, h, k, "CPU", &cpu_s, None, true, O_MS, strong_shadow);
            draw_v_rule(&mut c, 138.0 * k, div_y, div_h, 0.18);
            draw_kv_cell(
                &mut c,
                144.0 * k,
                y,
                120.0 * k,
                h,
                k,
                "RAM",
                &ram_s,
                ram_short.as_deref(),
                true,
                O_TEXT,
                strong_shadow,
            );
        }
    }

    c
}

/// Prepares the grouped pool breakdown rows and stacked bar segments from ONE unified list.
/// Only purpose pools fold into `Other pools ({0})`; `Heap slack` and `DXGI gap` stay independent.
/// Zero categories are omitted and their slots reclaimed.
pub(super) fn collect_pool_rows(
    vram: &VramInfo,
) -> (Vec<(String, u64, [u8; 3])>, Vec<(f32, [u8; 3])>, u64, u64) {
    let mut purpose: Vec<(Pool, u64, [u8; 3])> = vram
        .pools
        .iter()
        .copied()
        .filter(|&(_, bytes, _)| bytes > 0)
        .collect();
    purpose.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| (a.0 as usize).cmp(&(b.0 as usize))));

    let gap = vram.used.saturating_sub(vram.named_total);
    let tracked_excess = vram.named_total.saturating_sub(vram.used);
    let indep_count = usize::from(vram.heaps_free > 0) + usize::from(gap > 0);
    let max_purpose_slots = MAX_DEV_STRIP_POOLS.saturating_sub(indep_count).max(1);

    let mut large: Vec<(Pool, u64, [u8; 3])> = Vec::new();
    let mut other_bytes = 0u64;
    let mut other_count = 0usize;
    for item in purpose {
        if item.1 >= POOL_ROW_MIN_BYTES {
            large.push(item);
        } else {
            other_bytes += item.1;
            other_count += 1;
        }
    }

    if large.len() + usize::from(other_count > 0) > max_purpose_slots {
        let keep = max_purpose_slots.saturating_sub(1);
        for item in large.drain(keep..) {
            other_bytes += item.1;
            other_count += 1;
        }
    }

    // Build ONE grouped list for both labels and stacked bar.
    let mut rows: Vec<(String, u64, [u8; 3])> = large
        .into_iter()
        .map(|(pool, bytes, col)| (pool_hud_name(pool).to_owned(), bytes, col))
        .collect();

    if other_count > 0 && other_bytes > 0 {
        rows.push((
            larp_core::i18n::format("perf.other_pools", &[&other_count]),
            other_bytes,
            POOL_OTHER,
        ));
    }
    if vram.heaps_free > 0 {
        rows.push((
            larp_core::i18n::text("perf.heaps_free").to_owned(),
            vram.heaps_free,
            POOL_FREE,
        ));
    }
    if gap > 0 {
        rows.push((
            larp_core::i18n::text("perf.unnamed_vram").to_owned(),
            gap,
            POOL_UNNAMED,
        ));
    }

    let scale = vram.budget.max(vram.used).max(vram.named_total).max(1);
    let stacked: Vec<(f32, [u8; 3])> = rows
        .iter()
        .map(|(_, bytes, col)| ((*bytes as f64 / scale as f64) as f32, *col))
        .collect();

    (rows, stacked, scale, tracked_excess)
}

/// Groups VRAM pools into 4 clean top-level stacked-bar buckets conserving total bytes:
/// `Streamed`, `Textures`, `Buffers/RT`, and `Driver & other`.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn group_vram_buckets(
    vram: &VramInfo,
) -> (Vec<(&'static str, u64, [u8; 3])>, Vec<(f32, [u8; 3])>, u64) {
    let mut streamed = 0u64;
    let mut textures = 0u64;
    let mut buffers_rt = 0u64;
    for &(pool, bytes, _) in &vram.pools {
        match pool {
            Pool::Streamed => streamed = streamed.saturating_add(bytes),
            Pool::Textures | Pool::AliasPool => textures = textures.saturating_add(bytes),
            _ => buffers_rt = buffers_rt.saturating_add(bytes),
        }
    }
    let gap = vram.used.saturating_sub(vram.named_total);
    let other = vram.heaps_free.saturating_add(gap);
    let raw = [
        ("Streamed", streamed, [86, 156, 255]),
        ("Textures", textures, [255, 146, 72]),
        ("Buffers/RT", buffers_rt, [184, 124, 255]),
        ("Driver & other", other, POOL_UNNAMED),
    ];
    let buckets: Vec<(&'static str, u64, [u8; 3])> =
        raw.into_iter().filter(|&(_, b, _)| b > 0).collect();
    let scale = vram.budget.max(vram.used).max(vram.named_total).max(1);
    let stacked: Vec<(f32, [u8; 3])> = buckets
        .iter()
        .map(|&(_, b, col)| ((b as f64 / scale as f64) as f32, col))
        .collect();
    (buckets, stacked, scale)
}

pub(super) fn format_pipelines_line(pipelines: [u64; 4]) -> String {
    let [made, loaded, making, waiting] = pipelines;
    let queued = waiting.saturating_sub(making);
    if queued > 0 {
        format!("{making} making · {} made ({queued} queued)", made + loaded)
    } else {
        format!("{making} making · {} made", made + loaded)
    }
}

/// Pure planned geometry for single-column Dev card (testable without GDI).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DevPlan {
    pub(super) nom_w: f32,
    pub(super) nom_h: f32,
    pub(super) show_graph: bool,
    pub(super) show_vram: bool,
    pub(super) show_dstorage: bool,
}

impl DevPlan {
    pub(super) fn compute(opts: PanelOpts, show_dstorage: bool) -> Self {
        let mut h = 620.0;
        if !opts.graph {
            h -= 70.0; // remove 72..142
        }
        if !opts.vram {
            h -= 108.0; // remove 348..456
        }
        if !show_dstorage {
            h -= 20.0; // remove 498..518
        }
        Self {
            nom_w: 432.0,
            nom_h: h,
            show_graph: opts.graph,
            show_vram: opts.vram,
            show_dstorage,
        }
    }
}

/// Paints the vertical single-column corner `Dev` dashboard (`432×620` default, radius `12`).
/// Constrained to `<= 36%` viewport width and `<= 24%` viewport area before rounding down.
pub(super) fn paint_dev(opts: PanelOpts, input: &PanelInput, output: (u32, u32)) -> Canvas {
    paint_dev_with_dstorage(opts, input, output, storage_diagnostics_supported())
}

pub(super) fn paint_dev_with_dstorage(
    opts: PanelOpts,
    input: &PanelInput,
    output: (u32, u32),
    show_dstorage: bool,
) -> Canvas {
    let plan = DevPlan::compute(opts, show_dstorage);
    let margin = panels::painted_margin(output.1);
    let Some(fit) = compute_fit(plan.nom_w, plan.nom_h, output, margin, true, false) else {
        return Canvas::new(0, 0);
    };
    if fit.below_geom_floor() {
        return paint_minimal(opts, input, output);
    }

    let k = fit.k;
    let theme = panels::colour();
    let opacity = panels::opacity();
    let strong_shadow = glass_alpha(opacity) <= 0.0;
    let mut c = Canvas::new(fit.px_w, fit.px_h);
    let (wf, hf) = (fit.px_w as f32, fit.px_h as f32);

    paint_glass_backdrop(&mut c, wf, hf, (12.0 * k).min(hf * 0.45), theme, opacity);
    draw_card_top_rule(&mut c, wf, k, theme, opacity);

    let x_l = 14.0 * k;
    let half_w = 198.0 * k;
    let x_r = 220.0 * k;
    let full_w = 404.0 * k;
    let third_x = [14.0 * k, 152.0 * k, 290.0 * k];
    let third_w = 128.0 * k;

    let mut shift = 0.0f32;
    let pools_data = if opts.vram {
        input.vram.as_ref().map(collect_pool_rows)
    } else {
        None
    };

    // ==================== PACING ====================
    // y=10, h=18: Pacing pip, right M actual ring span
    {
        let y = 10.0 * k;
        draw_section_heading(&mut c, x_l, y, 18.0 * k, k, O_CYAN, "Pacing", strong_shadow);
        let span_s = input
            .stats
            .window_span_label()
            .unwrap_or_else(|| EM_DASH.to_owned());
        draw_text_mid(
            &mut c,
            Face::Mono,
            418.0 * k,
            y,
            18.0 * k,
            11.0 * k,
            600,
            O_LABEL,
            1.0,
            Align::Right,
            strong_shadow,
            &span_s,
        );
    }

    // y=30, h=40: H FPS (+ optional `→ {fg}`) x14..148, V title ms 154..234, bound chip (238,40,84,20), FG chip (326,40,92,20)
    {
        let y = 30.0 * k;
        let h = 40.0 * k;
        let fps_s = input
            .title_fps
            .filter(|v| v.is_finite() && *v > 0.0)
            .map_or_else(|| EM_DASH.to_owned(), |v| format!("{v:.0}"));
        let fg_fps = fg_shown_fps_int(opts, input);
        let ms_s = input
            .title_ms
            .filter(|v| v.is_finite() && *v > 0.0)
            .map_or_else(|| format!("{EM_DASH} ms"), |v| format!("{v:.1} ms"));

        draw_fps_hero_cell(
            &mut c,
            DEV_HERO_X * k,
            y,
            DEV_HERO_W * k,
            h,
            k,
            &fps_s,
            fg_fps.as_deref(),
            &[32.0, 24.0, 20.0, 18.0, 15.0, 12.5],
            0.0,
            strong_shadow,
        );

        let mut m_sz = 13.0 * k;
        if Canvas::measure(Face::Mono, m_sz, 600, &ms_s).0 > DEV_MS_MAX_W * k {
            m_sz = 11.0 * k;
        }
        draw_text_mid(
            &mut c,
            Face::Mono,
            DEV_MS_X * k,
            y,
            h,
            m_sz,
            600,
            O_MS,
            1.0,
            Align::Left,
            strong_shadow,
            &ms_s,
        );

        if opts.vram
            && let Some(bound) = input.extra.bound
        {
            draw_bound_chip(
                &mut c,
                DEV_BOUND_X * k,
                40.0 * k,
                DEV_BOUND_W * k,
                20.0 * k,
                k,
                bound,
                theme,
                opacity,
            );
        }
        if let Some(fg_chip) = fg_chip_text(opts, input.fg_each, input.fg_backend) {
            draw_chip(
                &mut c,
                DEV_FG_X * k,
                40.0 * k,
                DEV_FG_W * k,
                20.0 * k,
                k,
                O_FG,
                O_FG,
                opacity,
                &fg_chip,
            );
        }
    }

    // y=74, h=64: graph x14 w404 (remove 70dp at 72..142 when !opts.graph)
    if opts.graph {
        let hitch_thresh = input.stats.hitch_threshold_ms.map(|t| t as f32);
        c.draw_area_graph(
            x_l,
            74.0 * k,
            full_w,
            64.0 * k,
            &input.times,
            hitch_thresh,
            input.stats.low_1_ms(),
            k,
            false,
        );
    } else {
        shift += 70.0;
    }

    // y=144, h=20: thirds Avg ms / 1% FPS / 0.1% FPS
    // y=165, h=20: thirds Min ms / Max ms / p99 ms
    // Subtle vertical dividers at x=147, x=285 (alpha 0.12) across both stat rows.
    {
        let y_top = (144.0 - shift) * k;
        draw_v_rule(&mut c, 147.0 * k, y_top + 2.0 * k, 37.0 * k, 0.12);
        draw_v_rule(&mut c, 285.0 * k, y_top + 2.0 * k, 37.0 * k, 0.12);

        let avg_s = fmt_ms_f64_opt(input.stats.avg_ms());
        let low1_s = fmt_fps_from_ms(input.stats.low_1_ms());
        let low01_s = fmt_fps_from_ms(input.stats.low_01_ms());
        draw_kv_cell(&mut c, third_x[0], y_top, third_w, 20.0 * k, k, "Avg ms", &avg_s, None, false, O_TEXT, strong_shadow);
        draw_kv_cell(&mut c, third_x[1], y_top, third_w, 20.0 * k, k, "1% FPS", &low1_s, None, false, O_AMBER, strong_shadow);
        draw_kv_cell(&mut c, third_x[2], y_top, third_w, 20.0 * k, k, "0.1% FPS", &low01_s, None, false, O_WHITE, strong_shadow);

        let y_bot = (165.0 - shift) * k;
        let min_s = fmt_ms_opt(input.stats.min_ms);
        let max_s = fmt_ms_opt(input.stats.worst_ms());
        let p99_s = fmt_ms_opt(input.stats.p99_ms);
        draw_kv_cell(&mut c, third_x[0], y_bot, third_w, 20.0 * k, k, "Min ms", &min_s, None, false, O_TEXT, strong_shadow);
        draw_kv_cell(&mut c, third_x[1], y_bot, third_w, 20.0 * k, k, "Max ms", &max_s, None, false, O_AMBER, strong_shadow);
        draw_kv_cell(&mut c, third_x[2], y_bot, third_w, 20.0 * k, k, "p99 ms", &p99_s, None, false, O_MS, strong_shadow);
    }

    // y=190, h=18: thirds Frame / Prep / GPU wait in ms
    // y=211, h=6: three aligned timing rails, one per third (hidden on missing interval)
    {
        let y_lbl = (190.0 - shift) * k;
        let y_rail = (211.0 - shift) * k;
        let (f_s, p_s, g_s) = match input.extra.meter {
            Some(m) => (
                format!("{:.1}", m.frame_ms),
                format!("{:.1}", m.prepare_ms),
                format!("{:.1}", m.gpu_wait_ms),
            ),
            None => (EM_DASH.to_owned(), EM_DASH.to_owned(), EM_DASH.to_owned()),
        };
        let gpu_wait_col = match input.extra.meter {
            Some(m) if m.gpu_wait_ms >= 0.5 => O_AMBER,
            _ => O_LABEL,
        };
        draw_kv_cell(&mut c, third_x[0], y_lbl, third_w, 18.0 * k, k, "Frame", &f_s, None, true, O_CYAN, strong_shadow);
        draw_kv_cell(&mut c, third_x[1], y_lbl, third_w, 18.0 * k, k, "Prep", &p_s, None, true, O_MS, strong_shadow);
        draw_kv_cell(&mut c, third_x[2], y_lbl, third_w, 18.0 * k, k, "GPU wait", &g_s, None, true, gpu_wait_col, strong_shadow);

        if let Some(m) = input.extra.meter {
            let den = m.frame_ms.max(m.prepare_ms).max(m.gpu_wait_ms).max(1e-3);
            let rh = (6.0 * k).max(3.0);
            c.draw_progress_bar(third_x[0], y_rail, third_w, rh, m.frame_ms / den, O_CYAN, None, false);
            c.draw_progress_bar(third_x[1], y_rail, third_w, rh, m.prepare_ms / den, O_MS, None, false);
            c.draw_progress_bar(third_x[2], y_rail, third_w, rh, m.gpu_wait_ms / den, gpu_wait_col, None, false);
        }
    }

    // y=225, h=18: CPU process / system % left, logical CPU count right
    // y=246, h=34: draw_core_bars(14, 246, 404, 34, values, O_MS)
    {
        let y_cpu = (225.0 - shift) * k;
        let y_bars = (246.0 - shift) * k;
        let grouped = c.draw_core_bars(x_l, y_bars, full_w, 34.0 * k, &input.sys.per_core_pct, O_MS);
        let proc_s = input
            .sys
            .proc_cpu_pct
            .filter(|v| v.is_finite())
            .map_or_else(|| EM_DASH.to_owned(), |v| format!("{v:.0}%"));
        let sys_s = input
            .sys
            .sys_cpu_pct
            .filter(|v| v.is_finite())
            .map_or_else(|| EM_DASH.to_owned(), |v| format!("{v:.0}%"));
        let cpu_val = format!("{proc_s} / {sys_s}");
        draw_kv_cell(&mut c, x_l, y_cpu, half_w, 18.0 * k, k, "CPU proc / sys", &cpu_val, None, true, O_MS, strong_shadow);
        let lp_n = input.sys.per_core_pct.len();
        let lp_s = if lp_n == 0 {
            EM_DASH.to_owned()
        } else if grouped {
            format!("LP groups ({lp_n})")
        } else {
            format!("{lp_n} LPs")
        };
        draw_text_mid(
            &mut c,
            Face::Mono,
            418.0 * k,
            y_cpu,
            18.0 * k,
            11.0 * k,
            600,
            O_LABEL,
            1.0,
            Align::Right,
            strong_shadow,
            &lp_s,
        );
    }

    // ==================== MEMORY ====================
    draw_h_rule(&mut c, x_l, (284.0 - shift) * k, full_w);
    // y=289, h=18: Memory pip, right GPU busy % (or "tracked +{size}" if tracked_excess > 0)
    {
        let y = (289.0 - shift) * k;
        draw_section_heading(&mut c, x_l, y, 18.0 * k, k, O_MEMORY, "Memory", strong_shadow);
        if opts.vram {
            let excess = pools_data.as_ref().map_or(0, |(_, _, _, ex)| *ex);
            let right_s = if excess > 0 {
                format!("tracked +{}", size_label(excess))
            } else {
                input
                    .gpu_busy
                    .filter(|v| v.is_finite())
                    .map_or_else(|| format!("GPU {EM_DASH}"), |v| format!("GPU {v:.0}%"))
            };
            draw_text_mid(
                &mut c,
                Face::Mono,
                418.0 * k,
                y,
                18.0 * k,
                11.0 * k,
                600,
                O_TEXT,
                1.0,
                Align::Right,
                strong_shadow,
                &right_s,
            );
        }
    }

    // y=310, h=18: WS / private commit, halves
    {
        let y = (310.0 - shift) * k;
        let ws_s = if input.sys.ram_ws_bytes > 0 {
            size_label(input.sys.ram_ws_bytes)
        } else {
            EM_DASH.to_owned()
        };
        let cmt_s = if input.sys.ram_commit_bytes > 0 {
            size_label(input.sys.ram_commit_bytes)
        } else {
            EM_DASH.to_owned()
        };
        draw_kv_cell(&mut c, x_l, y, half_w, 18.0 * k, k, "Game RAM", &ws_s, None, true, O_TEXT, strong_shadow);
        draw_kv_cell(&mut c, x_r, y, half_w, 18.0 * k, k, "RAM Commit", &cmt_s, None, true, O_TEXT, strong_shadow);
    }

    // y=330, h=18: system used / total RAM, shared used / budget, halves
    {
        let y = (330.0 - shift) * k;
        let sys_ram_s = if input.sys.ram_total_bytes > 0 {
            format!(
                "{:.1}/{:.1} GiB",
                gib(input.sys.ram_sys_used_bytes),
                gib(input.sys.ram_total_bytes)
            )
        } else {
            EM_DASH.to_owned()
        };
        draw_kv_cell(&mut c, x_l, y, half_w, 18.0 * k, k, "System RAM", &sys_ram_s, None, true, O_TEXT, strong_shadow);
        if opts.vram {
            let (sh_s, sh_col) = match &input.vram {
                Some(v) if v.shared_budget > 0 => (
                    dxgi_ratio_label(v.shared_used, v.shared_budget),
                    if v.shared_used > v.shared_budget { O_AMBER } else { O_TEXT },
                ),
                _ => (EM_DASH.to_owned(), O_TEXT),
            };
            draw_kv_cell(&mut c, x_r, y, half_w, 18.0 * k, k, "Shared VRAM", &sh_s, None, true, sh_col, strong_shadow);
        }
    }

    // y=350..456: VRAM band (removed 108dp when !opts.vram)
    if opts.vram {
        let pressure = vram_pressure(input.vram.as_ref());
        // y=350, h=18: local used / budget left, target right
        {
            let y = (350.0 - shift) * k;
            let local_s = match &input.vram {
                Some(v) if v.budget > 0 => dxgi_ratio_label(v.used, v.budget),
                _ => EM_DASH.to_owned(),
            };
            let target_s = match &input.vram {
                Some(v) if v.target_known && v.target > 0 => size_label(v.target),
                _ => EM_DASH.to_owned(),
            };
            draw_kv_cell(
                &mut c,
                x_l,
                y,
                half_w,
                18.0 * k,
                k,
                "Local VRAM",
                &local_s,
                None,
                true,
                vram_pressure_color(pressure),
                strong_shadow,
            );
            draw_kv_cell(
                &mut c,
                x_r,
                y,
                half_w,
                18.0 * k,
                k,
                "VRAM Target",
                &target_s,
                None,
                true,
                O_TEXT,
                strong_shadow,
            );
        }

        // y=372, h=6: VRAM pressure rail x14 w404
        if let Some(vram) = &input.vram
            && vram.budget > 0
        {
            draw_vram_bar_with_budget_tick(
                &mut c,
                x_l,
                (372.0 - shift) * k,
                full_w,
                (6.0 * k).max(3.0),
                k,
                vram,
                pressure,
            );
        }

        // y=385, h=8: pool segments x14 w404
        // y=398, h=54: six pool slots, row-major 2x3 halves, 18 high
        if let Some((rows, stacked, _scale, _excess)) = &pools_data {
            if !stacked.is_empty() {
                c.draw_stacked_bar(
                    x_l,
                    (385.0 - shift) * k,
                    full_w,
                    (8.0 * k).max(4.0),
                    stacked,
                    None,
                    None,
                );
            }
            for (idx, (name, bytes, col)) in rows.iter().take(MAX_DEV_STRIP_POOLS).enumerate() {
                let row = idx / 2;
                let col_i = idx % 2;
                let cx = if col_i == 0 { x_l } else { x_r };
                let cy = (398.0 + row as f32 * 18.0 - shift) * k;
                c.fill_rounded_rect(cx, cy + 6.0 * k, 6.0 * k, 6.0 * k, 1.5 * k, *col, 0.96);
                let val_s = size_label(*bytes);
                let vw = Canvas::measure(Face::Mono, 11.0 * k, 600, &val_s).0;
                draw_text_mid(
                    &mut c,
                    Face::Mono,
                    cx + half_w,
                    cy,
                    18.0 * k,
                    11.0 * k,
                    600,
                    O_TEXT,
                    1.0,
                    Align::Right,
                    strong_shadow,
                    &val_s,
                );
                let max_nw = (half_w - vw - 14.0 * k).max(16.0 * k);
                let lbl = fit_text(Face::Ui, 11.0 * k, 600, name, max_nw);
                draw_text_mid(
                    &mut c,
                    Face::Ui,
                    cx + 10.0 * k,
                    cy,
                    18.0 * k,
                    11.0 * k,
                    600,
                    O_LABEL,
                    1.0,
                    Align::Left,
                    strong_shadow,
                    &lbl,
                );
            }
        }
    } else {
        shift += 108.0;
    }

    // ==================== STREAMING ====================
    draw_h_rule(&mut c, x_l, (456.0 - shift) * k, full_w);
    // y=460, h=18: Streaming pip, right copy MB/f (hidden when !opts.vram)
    {
        let y = (460.0 - shift) * k;
        draw_section_heading(&mut c, x_l, y, 18.0 * k, k, O_FG, "Streaming", strong_shadow);
        if opts.vram {
            let copy_s = input
                .copied_mb
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map_or_else(|| format!("Copy {EM_DASH}"), |mb| format!("{mb:.1} MB/f"));
            draw_text_mid(
                &mut c,
                Face::Mono,
                418.0 * k,
                y,
                18.0 * k,
                11.0 * k,
                600,
                O_TEXT,
                1.0,
                Align::Right,
                strong_shadow,
                &copy_s,
            );
        }
    }

    // y=480, h=18: streamed card pool / arena committed, halves
    {
        let y = (480.0 - shift) * k;
        if opts.vram {
            let streamed_bytes = input.vram.as_ref().and_then(|v| {
                v.pools
                    .iter()
                    .find(|&&(p, _, _)| p == Pool::Streamed)
                    .map(|&(_, b, _)| b)
            });
            let st_s = streamed_bytes.map_or_else(|| EM_DASH.to_owned(), size_label);
            draw_kv_cell(&mut c, x_l, y, half_w, 18.0 * k, k, "Streamed pool", &st_s, None, true, O_TEXT, strong_shadow);
        }
        let arena_s = input
            .extra
            .arena_committed
            .map_or_else(|| EM_DASH.to_owned(), size_label);
        let arena_x = if opts.vram { x_r } else { x_l };
        draw_kv_cell(&mut c, arena_x, y, half_w, 18.0 * k, k, "Arena committed", &arena_s, None, true, O_TEXT, strong_shadow);
    }

    // y=500, h=18: DStorage requests/s left, destination MB/s right (removed 20dp if non-diagnostics)
    if show_dstorage {
        let y = (500.0 - shift) * k;
        let (req_s, mb_s) = match input.extra.storage {
            Some(s) => (
                format!("{:.0} req/s", s.requests_s),
                format!("{:.1} MB/s", s.destination_mb_s),
            ),
            None => (EM_DASH.to_owned(), EM_DASH.to_owned()),
        };
        draw_kv_cell(&mut c, x_l, y, half_w, 18.0 * k, k, "DStorage", &req_s, None, true, O_FG, strong_shadow);
        draw_kv_cell(&mut c, x_r, y, half_w, 18.0 * k, k, "Dest", &mb_s, None, true, O_TEXT, strong_shadow);
    } else {
        shift += 20.0;
    }

    // ==================== RUNTIME ====================
    draw_h_rule(&mut c, x_l, (522.0 - shift) * k, full_w);
    // y=526, h=18: Runtime pip, right stutters / actual span
    {
        let y = (526.0 - shift) * k;
        draw_section_heading(&mut c, x_l, y, 18.0 * k, k, O_MS, "Runtime", strong_shadow);
        let stutter_s = match input.stats.window_span_label() {
            Some(span) => format!("{} / {span}", input.stats.hitches),
            None => EM_DASH.to_owned(),
        };
        let s_col = if input.stats.hitches > 0 { O_HITCH } else { O_LABEL };
        draw_text_mid(
            &mut c,
            Face::Mono,
            418.0 * k,
            y,
            18.0 * k,
            11.0 * k,
            600,
            s_col,
            1.0,
            Align::Right,
            strong_shadow,
            &stutter_s,
        );
    }

    // y=546, h=18: pipelines making, made and queued across full width
    {
        let y = (546.0 - shift) * k;
        let pipes_s = format_pipelines_line(input.pipelines);
        let pipe_col = if input.pipelines[3] > 0 { O_AMBER } else { O_WHITE };
        draw_kv_cell(&mut c, x_l, y, full_w, 18.0 * k, k, "Pipelines", &pipes_s, None, true, pipe_col, strong_shadow);
    }

    // y=566, h=18: draws + dispatches skipped left ("Skipped since reset"), FG output right
    {
        let y = (566.0 - shift) * k;
        let drop_s = format!("{}", input.dropped);
        let drop_col = if input.dropped > 0 { O_HITCH } else { O_TEXT };
        let fg_out = fg_dev_output_text(opts, input);
        if let Some(fg_s) = fg_out {
            let fg_w = Canvas::measure(Face::Mono, 11.0 * k, 600, &fg_s).0;
            let left_w = (full_w - fg_w - 10.0 * k).max(half_w * 0.85);
            draw_kv_cell(&mut c, x_l, y, left_w, 18.0 * k, k, "Skipped since reset", &drop_s, None, true, drop_col, strong_shadow);
            draw_text_mid(
                &mut c,
                Face::Mono,
                418.0 * k,
                y,
                18.0 * k,
                11.0 * k,
                600,
                O_FG,
                1.0,
                Align::Right,
                strong_shadow,
                &fg_s,
            );
        } else {
            draw_kv_cell(&mut c, x_l, y, full_w, 18.0 * k, k, "Skipped since reset", &drop_s, None, true, drop_col, strong_shadow);
        }
    }

    // y=586, h=22: M build ID and uptime left, resolution / scaler / latency right
    {
        let y = (586.0 - shift) * k;
        let h = 22.0 * k;
        let mut left_parts = Vec::new();
        if let Some(id) = input.extra.commit.and_then(format_commit_id) {
            left_parts.push(id);
        }
        if let Some(up) = input.extra.uptime_s {
            left_parts.push(format_uptime_hms(up));
        }
        let left_s = left_parts.join(" · ");
        let left_w = if left_s.is_empty() {
            0.0
        } else {
            Canvas::measure(Face::Mono, 11.0 * k, 600, &left_s).0
        };
        if !left_s.is_empty() {
            draw_text_mid(
                &mut c,
                Face::Mono,
                x_l,
                y,
                h,
                11.0 * k,
                600,
                O_LABEL,
                1.0,
                Align::Left,
                strong_shadow,
                &left_s,
            );
        }

        // Right footer: prefer exact dimensions -> vertical px pair -> omit resolution before dropping latency.
        let right_budget = if left_w > 0.0 {
            (full_w - left_w - 8.0 * k).max(0.0)
        } else {
            full_w
        };
        let lat = input.extra.latency;
        let scaler = input
            .extra
            .upscale
            .map(|u| format_scaler_chip(u, right_budget, k));

        let build_right = |res: Option<String>, sc: Option<&str>, la: Option<&str>| -> String {
            let mut parts = Vec::new();
            if let Some(r) = res {
                parts.push(r);
            }
            if let Some(s) = sc {
                parts.push(s.to_owned());
            }
            if let Some(l) = la {
                parts.push(l.to_owned());
            }
            parts.join(" · ")
        };

        let mut right_s = String::new();
        // Try full dimensions, then vertical px pair, then omit resolution while keeping scaler + latency, then latency only.
        let res_full = format_resolution_text(input.extra.upscale, output, right_budget, Face::Mono, 11.0 * k, 600);
        let cand1 = build_right(res_full, scaler.as_deref(), lat);
        if !cand1.is_empty() && Canvas::measure(Face::Mono, 11.0 * k, 600, &cand1).0 <= right_budget {
            right_s = cand1;
        } else {
            let res_short = input.extra.upscale.map(|u| format!("{}p \u{2192} {}p", u.render[1], u.output[1]));
            let cand2 = build_right(res_short, scaler.as_deref(), lat);
            if !cand2.is_empty() && Canvas::measure(Face::Mono, 11.0 * k, 600, &cand2).0 <= right_budget {
                right_s = cand2;
            } else {
                let cand3 = build_right(None, scaler.as_deref(), lat);
                if !cand3.is_empty() && Canvas::measure(Face::Mono, 11.0 * k, 600, &cand3).0 <= right_budget {
                    right_s = cand3;
                } else if let Some(l) = lat {
                    if Canvas::measure(Face::Mono, 11.0 * k, 600, l).0 <= right_budget {
                        right_s = l.to_owned();
                    }
                }
            }
        }

        if !right_s.is_empty() {
            draw_text_mid(
                &mut c,
                Face::Mono,
                418.0 * k,
                y,
                h,
                11.0 * k,
                600,
                O_TEXT,
                1.0,
                Align::Right,
                strong_shadow,
                &right_s,
            );
        }
    }

    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hostmem::POOLS;

    fn mk_vram(
        pools: Vec<(Pool, u64, [u8; 3])>,
        heaps_free: u64,
        used: u64,
        named_total: u64,
        budget: u64,
    ) -> VramInfo {
        VramInfo {
            used,
            target: budget,
            target_known: budget > 0,
            budget,
            over_target: false,
            shared_used: 0,
            shared_budget: 0,
            pools,
            heaps_free,
            named_total,
        }
    }

    #[test]
    fn collect_pool_rows_conserves_purposes_and_keeps_slack_and_gap_independent() {
        let m = 1u64 << 20;
        let pools = vec![
            (Pool::Streamed, 100 * m, [1, 1, 1]),
            (Pool::Textures, 100 * m, [2, 2, 2]),
            (Pool::Copies, 100 * m, [3, 3, 3]),
            (Pool::FedHeap, 100 * m, [4, 4, 4]),
            (Pool::Geometry, 100 * m, [5, 5, 5]),
            (Pool::RayTracing, 100 * m, [6, 6, 6]),
        ];
        let named_total = 640 * m;
        let used = 660 * m;
        let vram = mk_vram(pools, 40 * m, used, named_total, 1000 * m);
        let (rows, stacked, _scale, excess) = collect_pool_rows(&vram);

        assert_eq!(excess, 0);
        assert_eq!(rows.len(), 6);
        assert_eq!(stacked.len(), rows.len());
        assert_eq!(rows[0].0, pool_hud_name(Pool::Streamed));
        assert_eq!(rows[1].0, pool_hud_name(Pool::Textures));
        assert_eq!(rows[2].0, pool_hud_name(Pool::Copies));
        assert_eq!(rows[3].1, 300 * m);
        assert!(rows[3].0.contains("(3)"), "got {}", rows[3].0);
        assert_eq!(rows[4].1, 40 * m);
        assert_eq!(rows[4].2, POOL_FREE);
        assert_eq!(rows[5].1, 20 * m);
        assert_eq!(rows[5].2, POOL_UNNAMED);

        let total_bytes: u64 = rows.iter().map(|r| r.1).sum();
        assert_eq!(total_bytes, used);
        for (r, s) in rows.iter().zip(&stacked) {
            assert_eq!(r.2, s.1);
        }
    }

    #[test]
    fn collect_pool_rows_handles_empty_all_13_64mib_boundary_and_tracked_excess() {
        let m = 1u64 << 20;
        let empty = mk_vram(Vec::new(), 0, 0, 0, 0);
        let (rows, stacked, _scale, excess) = collect_pool_rows(&empty);
        assert!(rows.is_empty());
        assert!(stacked.is_empty());
        assert_eq!(excess, 0);

        let mut all13 = Vec::new();
        for (i, &p) in POOLS.iter().enumerate() {
            let bytes = if i < 2 { 64 * m } else { 64 * m - 1 };
            all13.push((p, bytes, [i as u8 + 10, 100, 150]));
        }
        let named_total: u64 = all13.iter().map(|p| p.1).sum();
        let used = named_total - 10 * m;
        let vram = mk_vram(all13, 0, used, named_total, 2000 * m);
        let (rows, stacked, _, excess) = collect_pool_rows(&vram);
        assert_eq!(excess, 10 * m);
        assert_eq!(rows.len(), 3);
        assert_eq!(stacked.len(), 3);
        assert!(rows[2].0.contains("(11)"), "got {}", rows[2].0);
        let sum: u64 = rows.iter().map(|r| r.1).sum();
        assert_eq!(sum, named_total);
    }

    #[test]
    fn group_vram_buckets_and_pipelines_line_conserve_bytes() {
        let m = 1u64 << 20;
        let pools = vec![
            (Pool::Streamed, 100 * m, [1, 1, 1]),
            (Pool::Textures, 200 * m, [2, 2, 2]),
            (Pool::AliasPool, 50 * m, [3, 3, 3]),
            (Pool::RayTracing, 75 * m, [4, 4, 4]),
            (Pool::Geometry, 25 * m, [5, 5, 5]),
        ];
        let vram = mk_vram(pools, 30 * m, 500 * m, 480 * m, 1000 * m);
        let (buckets, stacked, scale) = group_vram_buckets(&vram);
        assert_eq!(scale, 1000 * m);
        assert_eq!(buckets.len(), 4);
        assert_eq!(stacked.len(), 4);
        assert_eq!(buckets[0], ("Streamed", 100 * m, [86, 156, 255]));
        assert_eq!(buckets[1].0, "Textures");
        assert_eq!(buckets[1].1, 250 * m);
        assert_eq!(buckets[2].0, "Buffers/RT");
        assert_eq!(buckets[2].1, 100 * m);
        assert_eq!(buckets[3].0, "Driver & other");
        assert_eq!(buckets[3].1, 50 * m);
        let sum: u64 = buckets.iter().map(|b| b.1).sum();
        assert_eq!(sum, vram.used);

        assert_eq!(format_pipelines_line([100, 20, 0, 0]), "0 making · 120 made");
        assert_eq!(format_pipelines_line([100, 20, 2, 5]), "2 making · 120 made (3 queued)");
    }

    #[test]
    fn compact_and_dev_plans_collapse_exact_band_deltas() {
        let all_on = PanelOpts { small_detail: true, graph: true, vram: true, fg: true };
        assert_eq!(CompactPlan::compute(all_on).nom_w, 276.0);
        assert_eq!(CompactPlan::compute(all_on).nom_h, 196.0);
        assert_eq!(CompactPlan::compute(PanelOpts { graph: false, ..all_on }).nom_h, 138.0);
        assert_eq!(CompactPlan::compute(PanelOpts { vram: false, ..all_on }).nom_h, 162.0);
        assert_eq!(CompactPlan::compute(PanelOpts { graph: false, vram: false, ..all_on }).nom_h, 104.0);

        assert_eq!(DevPlan::compute(all_on, true).nom_w, 432.0);
        assert_eq!(DevPlan::compute(all_on, true).nom_h, 620.0);
        assert_eq!(DevPlan::compute(PanelOpts { graph: false, ..all_on }, true).nom_h, 550.0);
        assert_eq!(DevPlan::compute(PanelOpts { vram: false, ..all_on }, true).nom_h, 512.0);
        assert_eq!(DevPlan::compute(all_on, false).nom_h, 600.0);
        assert_eq!(DevPlan::compute(PanelOpts { vram: false, ..all_on }, false).nom_w, 432.0);
    }

    #[test]
    fn normal_and_dev_cards_render_generated_fps_in_hero_slot_and_degrade_when_none() {
        let _guard = super::super::PANEL_STYLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use crate::overlay::painted::paint::has_fg_green_pixels;
        use crate::overlay::perf::{Bound, HudExtra, SystemMetrics, compute_ring_stats};

        let all_on = PanelOpts { small_detail: true, graph: true, vram: true, fg: true };
        let fg_off = PanelOpts { fg: false, ..all_on };
        let make_input = |title_fps: f64, shown_fps: Option<f64>, fg_proxy: bool, bound: Option<Bound>| PanelInput {
            title_fps: Some(title_fps),
            title_ms: Some(1000.0 / title_fps.max(1.0)),
            shown_fps,
            fg_each: 2,
            fg_backend: "XeSS",
            fg_proxy,
            times: vec![35.7; 32],
            stats: compute_ring_stats(vec![35.7; 32]),
            dropped: 0,
            gpu_busy: Some(98.0),
            copied_mb: None,
            commit_bytes: 0,
            vram: None,
            pipelines: [10, 20, 0, 0],
            sys: SystemMetrics::default(),
            extra: HudExtra {
                bound,
                ..HudExtra::default()
            },
        };

        for (real, shown) in [(2.0, 4.0), (28.0, 56.0), (30.0, 60.0), (120.0, 240.0)] {
            for bound in [Some(Bound::Gpu), None] {
                let norm_proxy = paint_compact(all_on, &make_input(real, Some(shown), true, bound), (1920, 1080));
                let norm_meas = paint_compact(all_on, &make_input(real, Some(shown), false, bound), (1920, 1080));
                let norm_none = paint_compact(all_on, &make_input(real, None, true, bound), (1920, 1080));
                let norm_off = paint_compact(fg_off, &make_input(real, Some(shown), true, bound), (1920, 1080));
                assert_eq!((norm_proxy.w, norm_proxy.h), (norm_none.w, norm_none.h));
                assert_ne!(
                    norm_proxy.px, norm_meas.px,
                    "Normal hero pair must distinguish fg_proxy=true (`~`) from measured fg_proxy=false"
                );
                assert_ne!(norm_proxy.px, norm_none.px, "Normal must render shown_fps differently from warm-up");
                assert!(
                    has_fg_green_pixels(&norm_proxy, 21, 8, 132, 46),
                    "Normal must draw O_FG pixels in hero FPS cell for {real} -> {shown}"
                );
                assert!(
                    !has_fg_green_pixels(&norm_proxy, 134, 8, 141, 46),
                    "Normal hero FPS must not overlap right-side chip gap for {real} -> {shown}"
                );
                assert!(!has_fg_green_pixels(&norm_none, 21, 8, 132, 46));
                assert!(!has_fg_green_pixels(&norm_off, 21, 8, 132, 46));
            }

            let dev_fps = paint_dev_with_dstorage(all_on, &make_input(real, Some(shown), false, Some(Bound::Gpu)), (1920, 1080), false);
            let dev_proxy = paint_dev_with_dstorage(all_on, &make_input(real, Some(shown), true, Some(Bound::Gpu)), (1920, 1080), false);
            let dev_none = paint_dev_with_dstorage(all_on, &make_input(real, None, false, Some(Bound::Gpu)), (1920, 1080), false);
            let dev_off = paint_dev_with_dstorage(fg_off, &make_input(real, Some(shown), false, Some(Bound::Gpu)), (1920, 1080), false);
            assert_eq!((dev_fps.w, dev_fps.h), (dev_none.w, dev_none.h));
            assert_ne!(dev_fps.px, dev_none.px, "Dev must render shown_fps differently from warm-up");
            // Bottom Runtime row retains `FG ~N` vs `FG N` distinction while header uses exact integer.
            assert_ne!(dev_fps.px, dev_proxy.px, "Dev Runtime row keeps proxy vs measured detail");

            let row_stride = dev_fps.w as usize * 4;
            let hdr_start = 30usize * row_stride;
            let hdr_end = 70usize.min(dev_fps.h as usize) * row_stride;
            assert_ne!(
                &dev_fps.px[hdr_start..hdr_end],
                &dev_proxy.px[hdr_start..hdr_end],
                "Dev header hero pair must distinguish fg_proxy=true (`~`) from measured fg_proxy=false"
            );
            assert_ne!(
                &dev_fps.px[hdr_start..hdr_end],
                &dev_none.px[hdr_start..hdr_end],
                "Dev header hero FPS must render generated FPS distinctly from warm-up"
            );
            assert!(
                has_fg_green_pixels(&dev_fps, 14, 30, 148, 70),
                "Dev must draw O_FG pixels in hero FPS cell for {real} -> {shown}"
            );
            assert!(
                !has_fg_green_pixels(&dev_fps, 150, 30, 237, 70),
                "Dev hero FPS must not leak O_FG pixels into ms slot for {real} -> {shown}"
            );
            assert!(!has_fg_green_pixels(&dev_none, 14, 30, 148, 70));
            assert!(!has_fg_green_pixels(&dev_off, 14, 30, 148, 70));
        }
    }

    #[test]
    fn normal_and_dev_header_chips_have_zero_overlap_and_fit_multiplier_badges() {
        // Normal header: hero x=21..132, right chips FG (44dp) + 4dp + bound (74dp) = x=142..264.
        let compact_fg_x = 264.0 - COMPACT_BOUND_W - 4.0 - COMPACT_FG_W;
        assert!(COMPACT_HERO_X + COMPACT_HERO_W + 10.0 <= compact_fg_x);

        // Dev header: strict horizontal separation across hero, ms, bound chip, and FG chip inside 14..418dp.
        assert!(DEV_HERO_X + DEV_HERO_W <= DEV_MS_X - 6.0);
        assert!(DEV_MS_X + DEV_MS_MAX_W <= DEV_BOUND_X - 4.0);
        assert!(DEV_BOUND_X + DEV_BOUND_W <= DEV_FG_X - 4.0);
        assert!(DEV_FG_X + DEV_FG_W <= 418.0);

        let on = PanelOpts { small_detail: true, graph: true, vram: true, fg: true };
        let compact_fg_max_tw = COMPACT_FG_W - 10.0;
        let dev_fg_max_tw = DEV_FG_W - 10.0;
        for each in [2, 3, 4] {
            let compact_lbl = fg_compact_badge_text(on, each, 10.0, compact_fg_max_tw).unwrap();
            assert_eq!(compact_lbl, format!("FG \u{00D7}{each}"));
            assert!(Canvas::measure(Face::Ui, 10.0, 700, &compact_lbl).0 <= compact_fg_max_tw);
        }
        for (backend, each, expected) in [
            ("XeSS", 2, "XeFG \u{00D7}2"),
            ("XeSS", 3, "XeFG \u{00D7}3"),
            ("DLSS", 2, "DLSS FG \u{00D7}2"),
            ("FSR", 2, "FSR FG \u{00D7}2"),
            ("MVFG", 3, "MVFG \u{00D7}3"),
            ("DittoSR", 2, "DittoSR FG \u{00D7}2"),
            ("", 2, "FG \u{00D7}2"),
        ] {
            let lbl = fg_chip_text(on, each, backend).unwrap();
            assert_eq!(lbl, expected);
            assert!(
                Canvas::measure(Face::Ui, 10.0, 700, &lbl).0 <= dev_fg_max_tw,
                "Dev FG badge `{lbl}` must fit cleanly inside {dev_fg_max_tw}dp"
            );
        }
    }
}
