//! Rich RGBA telemetry card modes for `F9`:
//! - [`paint_normal`]: modern single-column obsidian telemetry card with 2px top accent bar,
//!   large KPI header, filled-area frame-time graph, 2-column pacing grid, and segmented VRAM bar.
//! - [`paint_dev`]: compact, wide horizontal top/bottom docked engineering strip with 4
//!   left-to-right bands: KPI/FG, compact area graph + lows, pacing/system counters, and
//!   VRAM budget + top D3D12MA pool mini-bars.

use super::super::panels;
use super::super::perf::{PanelInput, PanelOpts, VramInfo};
use super::canvas::{Align, Canvas, Face};
use super::paint::{
    O_DIM, O_FG, O_HITCH, O_LABEL, O_MS, O_TEXT, O_WHITE, commit_label, draw_fg_pill,
    draw_graph_scale_pill, dxgi_ratio_label, fg_chip_text, fg_dev_output_text, fg_output_text,
    fit_text, glass_alpha, paint_glass_backdrop, size_label, stripe_alpha, ui_scale,
    vram_bar_color, vram_pressure, vram_pressure_badge, vram_pressure_color,
};
use crate::hostmem::Pool;

const POOL_FREE: [u8; 3] = [112, 132, 162];
const POOL_OTHER: [u8; 3] = [136, 140, 150];
const POOL_UNNAMED: [u8; 3] = [84, 92, 110];
const POOL_ROW_MIN_BYTES: u64 = 64 << 20;
const MAX_DEV_STRIP_POOLS: usize = 6;

pub(super) fn pool_hud_name(pool: Pool) -> &'static str {
    let (key, fallback) = match pool {
        Pool::Streamed => ("perf.pool.streamed", "Streamed tex"),
        Pool::Textures => ("perf.pool.textures", "Tex + targets"),
        Pool::Copies => ("perf.pool.copies", "Mirrored"),
        Pool::FedHeap => ("perf.pool.fed_heap", "Game heap"),
        Pool::Geometry => ("perf.pool.geometry", "Geometry buffers"),
        Pool::RayTracing => ("perf.pool.ray_tracing", "RT data + scratch"),
        Pool::Bind => ("perf.pool.bind", "Temp/bind"),
        Pool::FrameGen => ("perf.pool.frame_gen", "FG textures"),
        Pool::Sharpen => ("perf.pool.sharpen", "Sharpen copy"),
        Pool::Upload => ("perf.pool.upload", "Upload staging"),
        Pool::ReadBack => ("perf.pool.read_back", "Readback"),
        Pool::Diagnostics => ("perf.pool.diagnostics", "Timing + capture"),
        Pool::AliasPool => ("perf.pool.alias_pool", "Aliased"),
    };
    larp_core::i18n::lookup(key).unwrap_or(fallback)
}

fn fmt_fps_from_ms(ms: Option<f32>) -> String {
    match ms {
        Some(v) if v > 0.0 => format!("{:.0}", 1000.0 / v.max(0.001)),
        _ => "--".into(),
    }
}

fn graph_cap_label(samples: &[f32]) -> Option<String> {
    let max_ms = samples
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .max_by(f32::total_cmp)?;
    if max_ms > 200.0 {
        Some("\u{2264}200 ms \u{25B2}".to_owned())
    } else {
        let cap = max_ms.max(33.3).min(200.0);
        Some(format!("\u{2264}{cap:.0} ms"))
    }
}

/// Draws a single key-value telemetry row (`Open Sans` muted label left, `JetBrains Mono` value right).
#[allow(clippy::too_many_arguments)]
fn draw_kv_row(
    c: &mut Canvas,
    x: f32,
    y: f32,
    w: f32,
    k: f32,
    label: &str,
    value: &str,
    val_color: [u8; 3],
    strong_shadow: bool,
) -> f32 {
    let lbl_sz = 11.0 * k;
    let val_sz = 11.5 * k;
    let (vw, vh) = Canvas::measure(Face::Mono, val_sz, 600, value);
    let max_lbl_w = (w - vw - 6.0 * k).max(20.0 * k);
    let lbl = fit_text(Face::Ui, lbl_sz, 400, label, max_lbl_w);
    let (_, lh) = Canvas::measure(Face::Ui, lbl_sz, 400, &lbl);
    let row_h = lh.max(vh);
    c.text(
        Face::Ui,
        x,
        y + (row_h - lh) * 0.5,
        lbl_sz,
        400,
        O_LABEL,
        1.0,
        Align::Left,
        strong_shadow,
        &lbl,
    );
    c.text(
        Face::Mono,
        x + w,
        y + (row_h - vh) * 0.5,
        val_sz,
        600,
        val_color,
        1.0,
        Align::Right,
        strong_shadow,
        value,
    );
    row_h
}

/// Draws a compact inline pill badge and returns its width.
#[allow(clippy::too_many_arguments)]
fn draw_inline_badge(
    c: &mut Canvas,
    x: f32,
    y_center: f32,
    k: f32,
    text: &str,
    color: [u8; 3],
    strong_shadow: bool,
) -> f32 {
    let sz = 10.0 * k;
    let (tw, th) = Canvas::measure(Face::Ui, sz, 700, text);
    let bw = tw + 10.0 * k;
    let bh = th + 3.0 * k;
    let by = y_center - bh * 0.5;
    let br = bh * 0.45;
    c.fill_rounded_rect(x, by, bw, bh, br, color, 0.18);
    c.stroke_rounded_rect(x, by, bw, bh, br, 1.0, color, 0.55);
    c.text(
        Face::Ui,
        x + 5.0 * k,
        by + (bh - th) * 0.5,
        sz,
        700,
        color,
        1.0,
        Align::Left,
        strong_shadow,
        text,
    );
    bw
}

/// Paints the `Standard` (formerly `Normal`) compact corner telemetry card:
/// 288k wide × max 126k tall, 272×28 plot, `1% / 0.1% / Hitches N/Ws`, `Queue busy` + inline pressure,
/// and `DXGI X/Y GiB` + 4px usage rail alongside. Hidden rows and their gaps collapse.
pub(super) fn paint_normal(opts: PanelOpts, input: &PanelInput, output: (u32, u32)) -> Canvas {
    let theme = panels::colour();
    let opacity = panels::opacity();
    let strong_shadow = glass_alpha(opacity) <= 0.0;

    let mut k = ui_scale(output.1);
    let max_w = (output.0 as f32 * 0.94).max(240.0);
    let base_w = 288.0;
    if base_w * k > max_w {
        k = (max_w / base_w).clamp(0.45, 3.0);
    }

    let pad_x = 8.0 * k;
    let pad_y = 6.0 * k;
    let row_gap = 3.0 * k;
    let inner_w = base_w * k - 2.0 * pad_x;

    let pressure = if opts.vram {
        vram_pressure(input.vram.as_ref())
    } else {
        super::paint::VramPressure::Unavailable
    };
    let pressure_badge = vram_pressure_badge(pressure);
    let fg_badge = fg_chip_text(opts, input.fg_each, input.fg_backend);
    let fg_out = fg_output_text(opts, input);

    let show_busy_row = opts.vram && (input.gpu_busy.is_some() || pressure_badge.is_some());
    let show_dxgi_row = opts.vram && input.vram.is_some();

    let row1_h = 22.0 * k;
    let row2_h = if opts.graph { 38.0 * k } else { 0.0 };
    let row3_h = 18.0 * k;
    let row4_h = if show_busy_row { 16.0 * k } else { 0.0 };
    let row5_h = if show_dxgi_row { 16.0 * k } else { 0.0 };

    let mut total_h = pad_y + 2.0 * k + row1_h;
    if opts.graph {
        total_h += row_gap + row2_h;
    }
    total_h += row_gap + row3_h;
    if show_busy_row {
        total_h += row_gap + row4_h;
    }
    if show_dxgi_row {
        total_h += row_gap + row5_h;
    }
    total_h += pad_y;

    let w = (base_w * k).ceil().min(output.0.max(1) as f32) as u32;
    let h = total_h.ceil().min(output.1.max(1) as f32) as u32;
    let (wf, hf) = (w as f32, h as f32);
    let radius = 8.0 * k;

    let mut c = Canvas::new(w, h);
    paint_glass_backdrop(&mut c, wf, hf, radius, theme, opacity);
    let sa = stripe_alpha(opacity);
    if sa > 0.0 {
        c.fill_top_accent_bar(0.0, 0.0, wf, hf, radius, (2.0 * k).max(1.5), theme.accent, sa);
    }

    let mut y = pad_y + 2.0 * k;

    // Row 1: 60 FPS  ~120  16.7 ms  [XeFG ×2]
    {
        let fps_str = input
            .title_fps
            .map_or_else(|| "--".to_owned(), |v| format!("{v:.0}"));
        let ms_str = input
            .title_ms
            .map_or_else(|| "--.- ms".to_owned(), |v| format!("{v:.1} ms"));

        let mut cx = pad_x;
        let fps_sz = 18.0 * k;
        let (_, fh) = Canvas::measure(Face::Mono, fps_sz, 700, &fps_str);
        cx += c.text(
            Face::Mono,
            cx,
            y + (row1_h - fh) * 0.5,
            fps_sz,
            700,
            O_WHITE,
            1.0,
            Align::Left,
            strong_shadow,
            &fps_str,
        );
        let unit_sz = 11.0 * k;
        let (_, uh) = Canvas::measure(Face::Ui, unit_sz, 600, "FPS");
        cx += 3.5 * k;
        cx += c.text(
            Face::Ui,
            cx,
            y + (row1_h - uh) * 0.5 + 1.0 * k,
            unit_sz,
            600,
            O_LABEL,
            1.0,
            Align::Left,
            strong_shadow,
            "FPS",
        );

        let val_sz = 13.0 * k;
        if let Some(out_s) = &fg_out {
            cx += 6.0 * k;
            cx += draw_fg_pill(&mut c, cx, y + row1_h * 0.5, 11.0 * k, k, out_s, strong_shadow);
        }

        let (_, mh) = Canvas::measure(Face::Mono, val_sz, 600, &ms_str);
        cx += 6.0 * k;
        c.text(
            Face::Mono,
            cx,
            y + (row1_h - mh) * 0.5,
            val_sz,
            600,
            O_MS,
            1.0,
            Align::Left,
            strong_shadow,
            &ms_str,
        );

        if let Some(chip) = &fg_badge {
            let sz = 10.0 * k;
            let (tw, _) = Canvas::measure(Face::Ui, sz, 700, chip);
            let bw = tw + 10.0 * k;
            let bx = (pad_x + inner_w - bw).max(pad_x);
            draw_inline_badge(&mut c, bx, y + row1_h * 0.5, k, chip, O_FG, strong_shadow);
        }
        y += row1_h;
    }

    // Row 2: 272×28 plot
    if opts.graph {
        y += row_gap;
        let hitch_thresh = input.stats.hitch_threshold_ms.map(|t| t as f32);
        c.draw_area_graph(
            pad_x,
            y,
            inner_w,
            row2_h,
            &input.times,
            hitch_thresh,
            theme.accent,
            O_HITCH,
            false,
        );
        if let Some(cap) = graph_cap_label(&input.times) {
            draw_graph_scale_pill(&mut c, pad_x + inner_w - 3.0 * k, y + 2.0 * k, k, 9.0 * k, &cap, strong_shadow);
        }
        y += row2_h;
    }

    // Row 3: 1% 48   0.1% 35   Hitches 2/60s
    {
        y += row_gap;
        let lbl_sz = 11.0 * k;
        let val_sz = 12.0 * k;
        let low1 = fmt_fps_from_ms(input.stats.low_1_ms());
        let low01 = fmt_fps_from_ms(input.stats.low_01_ms());
        let win_s = input.stats.window_seconds();
        let hitch_val = if win_s > 0 {
            format!("{}/{}s", input.stats.hitches, win_s)
        } else {
            "--".to_owned()
        };
        let hitch_col = if input.stats.hitches > 0 { O_HITCH } else { O_DIM };

        let mut cx = pad_x;
        let lbl_1 = larp_core::i18n::text("perf.1pct_low");
        let lbl_01 = larp_core::i18n::text("perf.01pct_low");
        let (_, lh) = Canvas::measure(Face::Ui, lbl_sz, 600, lbl_1);
        let (_, vh) = Canvas::measure(Face::Mono, val_sz, 600, &low1);

        cx += c.text(Face::Ui, cx, y + (row3_h - lh) * 0.5, lbl_sz, 600, O_LABEL, 1.0, Align::Left, strong_shadow, lbl_1);
        cx += 3.0 * k;
        cx += c.text(Face::Mono, cx, y + (row3_h - vh) * 0.5, val_sz, 600, O_WHITE, 1.0, Align::Left, strong_shadow, &low1);

        cx += 10.0 * k;
        cx += c.text(Face::Ui, cx, y + (row3_h - lh) * 0.5, lbl_sz, 600, O_LABEL, 1.0, Align::Left, strong_shadow, lbl_01);
        cx += 3.0 * k;
        c.text(Face::Mono, cx, y + (row3_h - vh) * 0.5, val_sz, 600, O_WHITE, 1.0, Align::Left, strong_shadow, &low01);

        let (hvw, hvh) = Canvas::measure(Face::Mono, val_sz, 600, &hitch_val);
        c.text(
            Face::Mono,
            pad_x + inner_w,
            y + (row3_h - hvh) * 0.5,
            val_sz,
            600,
            hitch_col,
            1.0,
            Align::Right,
            strong_shadow,
            &hitch_val,
        );
        let h_lbl = fit_text(Face::Ui, lbl_sz, 600, larp_core::i18n::text("perf.hitches"), 72.0 * k);
        let (hlw, hlh) = Canvas::measure(Face::Ui, lbl_sz, 600, &h_lbl);
        c.text(
            Face::Ui,
            pad_x + inner_w - hvw - 4.0 * k - hlw,
            y + (row3_h - hlh) * 0.5,
            lbl_sz,
            600,
            O_LABEL,
            1.0,
            Align::Left,
            strong_shadow,
            &h_lbl,
        );
        y += row3_h;
    }

    // Row 4: Queue busy 84% + inline pressure text (collapsed when absent)
    if show_busy_row {
        y += row_gap;
        let lbl_sz = 11.0 * k;
        let val_sz = 12.0 * k;
        if let Some(busy) = input.gpu_busy {
            let busy_lbl = fit_text(Face::Ui, lbl_sz, 600, larp_core::i18n::text("perf.queue_busy"), 120.0 * k);
            let (lw, lh) = Canvas::measure(Face::Ui, lbl_sz, 600, &busy_lbl);
            let busy_val = format!("{busy:.0}%");
            let (_, vh) = Canvas::measure(Face::Mono, val_sz, 600, &busy_val);
            c.text(Face::Ui, pad_x, y + (row4_h - lh) * 0.5, lbl_sz, 600, O_LABEL, 1.0, Align::Left, strong_shadow, &busy_lbl);
            c.text(
                Face::Mono,
                pad_x + lw + 5.0 * k,
                y + (row4_h - vh) * 0.5,
                val_sz,
                600,
                O_WHITE,
                1.0,
                Align::Left,
                strong_shadow,
                &busy_val,
            );
        }
        if let Some((badge_text, badge_col)) = pressure_badge {
            let sz = 10.0 * k;
            let (tw, _) = Canvas::measure(Face::Ui, sz, 700, badge_text);
            let bw = tw + 10.0 * k;
            let bx = (pad_x + inner_w - bw).max(pad_x);
            draw_inline_badge(&mut c, bx, y + row4_h * 0.5, k, badge_text, badge_col, strong_shadow);
        }
        y += row4_h;
    }

    // Row 5: VRAM X/Y GiB + semantic 4px usage rail alongside
    if show_dxgi_row && let Some(vram) = &input.vram {
        y += row_gap;
        let lbl_sz = 11.0 * k;
        let val_sz = 12.0 * k;
        let vram_lbl = larp_core::i18n::text("perf.local_budget");
        let (lw, lh) = Canvas::measure(Face::Ui, lbl_sz, 600, vram_lbl);
        let ratio_s = dxgi_ratio_label(vram.used, vram.budget);
        let (vw, vh) = Canvas::measure(Face::Mono, val_sz, 600, &ratio_s);
        let vram_col = vram_pressure_color(pressure);

        c.text(Face::Ui, pad_x, y + (row5_h - lh) * 0.5, lbl_sz, 600, O_LABEL, 1.0, Align::Left, strong_shadow, vram_lbl);
        let val_x = pad_x + lw + 4.0 * k;
        c.text(Face::Mono, val_x, y + (row5_h - vh) * 0.5, val_sz, 600, vram_col, 1.0, Align::Left, strong_shadow, &ratio_s);

        let rail_x = val_x + vw + 8.0 * k;
        let rail_w = (pad_x + inner_w - rail_x).max(0.0);
        if rail_w >= 24.0 * k && vram.budget > 0 {
            let scale_bytes = vram.budget.max(vram.used).max(1);
            let frac = (vram.used as f64 / scale_bytes as f64) as f32;
            let target_mark = (vram.target > 0 && vram.target < scale_bytes)
                .then_some((vram.target as f64 / scale_bytes as f64) as f32);
            let bar_col = vram_bar_color(pressure);
            let bar_h = (4.0 * k).max(4.0);
            c.draw_progress_bar(rail_x, y + (row5_h - bar_h) * 0.5, rail_w, bar_h, frac, bar_col, target_mark, false);
        }
    }

    c
}

/// Prepares the grouped pool breakdown rows and stacked bar segments from ONE unified list.
/// Only purpose pools fold into `Other pools ({0})`; `Heap slack` and `DXGI gap` stay independent.
/// Zero categories are omitted and their slots reclaimed.
pub(super) fn collect_pool_rows(vram: &VramInfo) -> (Vec<(String, u64, [u8; 3])>, Vec<(f32, [u8; 3])>, u64, u64) {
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
pub(super) fn group_vram_buckets(vram: &VramInfo) -> (Vec<(&'static str, u64, [u8; 3])>, Vec<(f32, [u8; 3])>, u64) {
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
    let buckets: Vec<(&'static str, u64, [u8; 3])> = raw.into_iter().filter(|&(_, b, _)| b > 0).collect();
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

/// Paints the Detailed 2-column translucent dark `Dev` card (inspired by structured hardware
/// telemetry layouts; original Battlemage Unified styling):
/// - Left column: FPS/ms header, area frametime graph, 2×3 pacing stats, CPU Process & System
///   ring gauges + per-core utilization bars, and RAM Working Set + Commit bar.
/// - Right column (omitted when `panel_vram` is off): VRAM budget bar, 4-bucket stacked VRAM
///   pools bar + top individual pool breakdown, and Runtime telemetry (Pipelines, Draws skipped,
///   GPU/Copy/Submit).
pub(super) fn paint_dev(opts: PanelOpts, input: &PanelInput, output: (u32, u32)) -> Canvas {
    let theme = panels::colour();
    let opacity = panels::opacity();
    let strong_shadow = glass_alpha(opacity) <= 0.0;

    let mut k = ui_scale(output.1);
    let max_w = (output.0 as f32 * 0.94).max(320.0);
    let max_h = (output.1 as f32 * 0.62).max(240.0);

    let has_right_col = opts.vram && input.vram.is_some();
    let pools_data = if has_right_col {
        input.vram.as_ref().map(collect_pool_rows)
    } else {
        None
    };
    let buckets_data = if has_right_col {
        input.vram.as_ref().map(group_vram_buckets)
    } else {
        None
    };

    let pad_x_base = 12.0;
    let pad_y_base = 10.0;
    let col_gap_base = 14.0;
    let left_base = 296.0;
    let right_base = 304.0;

    let active_base_w = if has_right_col {
        2.0 * pad_x_base + left_base + col_gap_base + right_base // 638
    } else {
        2.0 * pad_x_base + left_base // 320
    };
    if active_base_w * k > max_w {
        k = (max_w / active_base_w).clamp(0.45, 3.0);
    }

    let pool_detail_rows = pools_data
        .as_ref()
        .map_or(0, |(rows, _, _, _)| rows.len().div_ceil(2));
    let bucket_rows = buckets_data
        .as_ref()
        .map_or(0, |(b, _, _)| b.len().div_ceil(2));

    let compute_h = |k: f32| -> (f32, f32, f32) {
        let pad_y = pad_y_base * k;
        let graph_h = if opts.graph { 48.0 * k + 6.0 * k } else { 0.0 };
        let left_h = 30.0 * k // KPI header
            + graph_h
            + 2.0 * (25.0 * k) // 2x3 pacing grid
            + 10.0 * k // divider
            + 16.0 * k // CPU heading
            + 50.0 * k // ring gauges + per-core bars
            + 10.0 * k // divider
            + 16.0 * k + 6.0 * k + 6.0 * k; // RAM label + bar
        let right_h = if has_right_col {
            16.0 * k + 15.0 * k + 4.0 * k + 7.0 * k + 8.0 * k // VRAM header + bar
                + 16.0 * k + 4.0 * k + 7.0 * k + 6.0 * k // Stacked pools header + bar
                + bucket_rows as f32 * 14.5 * k
                + 4.0 * k
                + pool_detail_rows as f32 * 14.0 * k
                + 10.0 * k // divider
                + 15.0 * k // Runtime header
                + 5.0 * (16.5 * k) // Pipelines, Draws, GPU busy, Copy, Shared
                + if fg_dev_output_text(opts, input).is_some() { 18.0 * k } else { 0.0 }
        } else {
            0.0
        };
        (pad_y + 2.0 * k + left_h.max(right_h) + pad_y, left_h, right_h)
    };

    let (mut hf, _left_h, _right_h) = compute_h(k);
    if hf > max_h {
        k *= (max_h / hf).clamp(0.45, 1.0);
        (hf, _, _) = compute_h(k);
    }

    let w = (active_base_w * k).ceil().min(output.0.max(1) as f32) as u32;
    let h = hf.ceil().min(output.1.max(1) as f32) as u32;
    let (wf, hf) = (w as f32, h as f32);
    let pad_x = pad_x_base * k;
    let pad_y = pad_y_base * k;
    let col_gap = col_gap_base * k;
    let left_w = left_base * k;
    let right_w = right_base * k;
    let radius = 9.0 * k;
    let content_top = pad_y + 2.0 * k;

    let mut c = Canvas::new(w, h);
    paint_glass_backdrop(&mut c, wf, hf, radius, theme, opacity);
    let sa = stripe_alpha(opacity);
    if sa > 0.0 {
        c.fill_top_accent_bar(0.0, 0.0, wf, hf, radius, (2.0 * k).max(1.5), theme.accent, sa);
    }

    let x_l = pad_x;
    let x_r = x_l + left_w + col_gap;
    if has_right_col {
        c.fill_rect(
            x_l + left_w + col_gap * 0.5,
            content_top + 2.0 * k,
            1.0,
            (hf - content_top - pad_y - 4.0 * k).max(1.0),
            [225, 226, 237],
            0.10,
        );
    }

    // ==================== LEFT COLUMN: PACING + CPU + RAM ====================
    let mut y = content_top;
    {
        // Header: Big FPS left | frame ms + GPU busy right
        let fps_str = input.title_fps.map_or_else(|| "--".to_owned(), |v| format!("{v:.0}"));
        let ms_str = input.title_ms.map_or_else(|| "--.- ms".to_owned(), |v| format!("{v:.1} ms"));
        let (_, fh) = Canvas::measure(Face::Mono, 24.0 * k, 700, &fps_str);
        let mut cx = x_l;
        cx += c.text(Face::Mono, cx, y + (28.0 * k - fh) * 0.5, 24.0 * k, 700, O_WHITE, 1.0, Align::Left, strong_shadow, &fps_str);
        let (_, uh) = Canvas::measure(Face::Ui, 10.0 * k, 600, "FPS");
        c.text(Face::Ui, cx + 4.0 * k, y + (28.0 * k - uh) * 0.5 + 3.0 * k, 10.0 * k, 600, O_LABEL, 1.0, Align::Left, strong_shadow, "FPS");
        let (_, mh) = Canvas::measure(Face::Mono, 13.0 * k, 600, &ms_str);
        c.text(Face::Mono, x_l + left_w, y + 1.0 * k, 13.0 * k, 600, O_MS, 1.0, Align::Right, strong_shadow, &ms_str);
        let gpu_sub = input
            .gpu_busy
            .map_or_else(|| "GPU --".to_owned(), |b| format!("GPU {b:.0}%"));
        let (_, _) = (mh, uh);
        c.text(Face::Mono, x_l + left_w, y + 16.0 * k, 10.0 * k, 400, O_LABEL, 1.0, Align::Right, strong_shadow, &gpu_sub);
        y += 30.0 * k;

        // Frametime sparkline / area graph
        if opts.graph {
            let gh = 48.0 * k;
            let hitch_thresh = input.stats.hitch_threshold_ms.map(|t| t as f32);
            c.draw_area_graph(x_l, y, left_w, gh, &input.times, hitch_thresh, theme.accent, O_HITCH, false);
            if let Some(cap) = graph_cap_label(&input.times) {
                draw_graph_scale_pill(&mut c, x_l + left_w - 3.0 * k, y + 2.0 * k, k, 8.5 * k, &cap, strong_shadow);
            }
            y += gh + 6.0 * k;
        }

        // 2×3 pacing stats grid (Avg / 1% low / 0.1% low, Min / Max / p99 ms)
        let avg_s = input.title_ms.map_or_else(|| "--".to_owned(), |v| format!("{v:.1}"));
        let low1_s = fmt_fps_from_ms(input.stats.low_1_ms());
        let low01_s = fmt_fps_from_ms(input.stats.low_01_ms());
        let min_s = input.stats.min_ms.map_or_else(|| "--".to_owned(), |v| format!("{v:.1}"));
        let max_s = input.stats.worst_ms().map_or_else(|| "--".to_owned(), |v| format!("{v:.1}"));
        let p99_s = input.stats.p99_ms.map_or_else(|| "--".to_owned(), |v| format!("{v:.1}"));
        let cells = [
            [(avg_s.as_str(), "Avg ms", O_WHITE), (low1_s.as_str(), "1% low fps", O_TEXT), (low01_s.as_str(), "0.1% low fps", O_TEXT)],
            [(min_s.as_str(), "Min ms", O_TEXT), (max_s.as_str(), "Max ms", O_HITCH), (p99_s.as_str(), "99th pct ms", O_MS)],
        ];
        let cell_w = left_w / 3.0;
        for row in &cells {
            for (ci, &(val, lbl, col)) in row.iter().enumerate() {
                let cx = x_l + ci as f32 * cell_w;
                c.text(Face::Mono, cx, y, 12.0 * k, 700, col, 1.0, Align::Left, strong_shadow, val);
                c.text(Face::Ui, cx, y + 13.0 * k, 9.5 * k, 400, O_LABEL, 1.0, Align::Left, strong_shadow, lbl);
            }
            y += 25.0 * k;
        }

        // Divider + CPU section
        c.fill_rect(x_l, y + 4.0 * k, left_w, 1.0, [225, 226, 237], 0.10);
        y += 10.0 * k;
        c.text(Face::Ui, x_l, y, 10.0 * k, 700, O_MS, 1.0, Align::Left, strong_shadow, "CPU");
        if !input.sys.cpu_brand.is_empty() {
            let brand = fit_text(Face::Ui, 9.5 * k, 400, &input.sys.cpu_brand, left_w - 42.0 * k);
            c.text(Face::Ui, x_l + left_w, y, 9.5 * k, 400, O_LABEL, 1.0, Align::Right, strong_shadow, &brand);
        }
        y += 16.0 * k;

        let ring_r = 18.0 * k;
        let ring_t = (3.6 * k).max(2.5);
        let ring_cy = y + ring_r + 1.0 * k;
        let p_cx = x_l + ring_r + 1.0 * k;
        let s_cx = p_cx + ring_r * 2.0 + 14.0 * k;
        let proc_pct = input.sys.proc_cpu_pct.unwrap_or(0.0);
        let sys_pct = input.sys.sys_cpu_pct.unwrap_or(0.0);
        c.draw_ring_gauge(p_cx, ring_cy, ring_r, ring_t, proc_pct / 100.0, O_FG);
        let proc_txt = input.sys.proc_cpu_pct.map_or_else(|| "--".to_owned(), |v| format!("{v:.0}%"));
        let (_, pth) = Canvas::measure(Face::Mono, 10.5 * k, 700, &proc_txt);
        c.text(Face::Mono, p_cx, ring_cy - pth * 0.5, 10.5 * k, 700, O_WHITE, 1.0, Align::Center, strong_shadow, &proc_txt);
        c.text(Face::Ui, p_cx, ring_cy + ring_r + 2.0 * k, 8.8 * k, 400, O_LABEL, 1.0, Align::Center, strong_shadow, "Process");

        c.draw_ring_gauge(s_cx, ring_cy, ring_r, ring_t, sys_pct / 100.0, theme.accent);
        let sys_txt = input.sys.sys_cpu_pct.map_or_else(|| "--".to_owned(), |v| format!("{v:.0}%"));
        let (_, sth) = Canvas::measure(Face::Mono, 10.5 * k, 700, &sys_txt);
        c.text(Face::Mono, s_cx, ring_cy - sth * 0.5, 10.5 * k, 700, O_WHITE, 1.0, Align::Center, strong_shadow, &sys_txt);
        c.text(Face::Ui, s_cx, ring_cy + ring_r + 2.0 * k, 8.8 * k, 400, O_LABEL, 1.0, Align::Center, strong_shadow, "System");

        let bars_x = s_cx + ring_r + 12.0 * k;
        let bars_w = (x_l + left_w - bars_x).max(0.0);
        if bars_w >= 28.0 * k && !input.sys.per_core_pct.is_empty() {
            c.draw_core_bars(bars_x, y + 3.0 * k, bars_w, ring_r * 2.0 - 4.0 * k, &input.sys.per_core_pct, theme.accent);
            c.text(
                Face::Ui,
                bars_x + bars_w * 0.5,
                ring_cy + ring_r + 2.0 * k,
                8.8 * k,
                400,
                O_LABEL,
                1.0,
                Align::Center,
                strong_shadow,
                &format!("{} threads", input.sys.per_core_pct.len()),
            );
        }
        y += 50.0 * k;

        // Divider + RAM Working Set + Commit GB bar
        c.fill_rect(x_l, y + 4.0 * k, left_w, 1.0, [225, 226, 237], 0.10);
        y += 10.0 * k;
        let ws = input.sys.ram_ws_bytes;
        let commit = if input.sys.ram_commit_bytes > 0 {
            input.sys.ram_commit_bytes
        } else {
            input.commit_bytes
        };
        let total = input.sys.ram_total_bytes;
        let ram_summary = if total > 0 {
            format!("WS {} · Cmt {} / {}", size_label(ws), size_label(commit), size_label(total))
        } else {
            format!("Cmt {}", commit_label(commit))
        };
        c.text(Face::Ui, x_l, y, 10.0 * k, 700, O_MS, 1.0, Align::Left, strong_shadow, "RAM");
        c.text(Face::Mono, x_l + left_w, y, 9.8 * k, 600, O_TEXT, 1.0, Align::Right, strong_shadow, &ram_summary);
        y += 16.0 * k;
        let bar_h = (6.0 * k).max(4.0);
        let ram_scale = total.max(input.sys.ram_sys_used_bytes).max(commit).max(1) as f64;
        let ws_f = (ws as f64 / ram_scale) as f32;
        let sys_extra_f = (input.sys.ram_sys_used_bytes.saturating_sub(ws) as f64 / ram_scale) as f32;
        c.draw_stacked_bar(
            x_l,
            y + 2.0 * k,
            left_w,
            bar_h,
            &[(ws_f, O_FG), (sys_extra_f, [112, 132, 162])],
            None,
            None,
        );
    }

    // ==================== RIGHT COLUMN: VRAM + POOLS + RUNTIME ====================
    if has_right_col
        && let (Some(vram), Some((rows, _old_stacked, _old_scale, tracked_excess)), Some((buckets, b_stacked, b_scale))) =
            (&input.vram, &pools_data, &buckets_data)
    {
        let mut yr = content_top;
        let pressure = vram_pressure(Some(vram));
        let vram_col = vram_pressure_color(pressure);

        // VRAM header + progress bar
        let vram_lbl = larp_core::i18n::text("perf.local_budget");
        let (vlw, _) = Canvas::measure(Face::Ui, 10.0 * k, 700, vram_lbl);
        c.text(Face::Ui, x_r, yr, 10.0 * k, 700, O_MS, 1.0, Align::Left, strong_shadow, vram_lbl);
        if let Some((badge_text, badge_col)) = vram_pressure_badge(pressure) {
            draw_inline_badge(&mut c, x_r + vlw + 6.0 * k, yr + 6.0 * k, k, badge_text, badge_col, strong_shadow);
        }
        let ratio_s = dxgi_ratio_label(vram.used, vram.budget);
        c.text(Face::Mono, x_r + right_w, yr, 11.0 * k, 600, vram_col, 1.0, Align::Right, strong_shadow, &ratio_s);
        yr += 16.0 * k;

        let target_s = if vram.target > 0 {
            format!("{} {}", larp_core::i18n::text("perf.target"), size_label(vram.target))
        } else {
            format!("{} --", larp_core::i18n::text("perf.target"))
        };
        c.text(Face::Ui, x_r, yr, 9.5 * k, 400, O_LABEL, 1.0, Align::Left, strong_shadow, &target_s);
        if *tracked_excess > 0 {
            let ex_s = larp_core::i18n::format("perf.tracked_excess", &[&size_label(*tracked_excess)]);
            c.text(Face::Mono, x_r + right_w, yr, 9.5 * k, 600, O_LABEL, 1.0, Align::Right, strong_shadow, &ex_s);
        }
        yr += 15.0 * k + 4.0 * k;

        let bar_h = (7.0 * k).max(5.0);
        let scale_bytes = vram.budget.max(vram.used).max(1);
        let target_mark = (vram.target > 0 && vram.target < scale_bytes)
            .then_some((vram.target as f64 / scale_bytes as f64) as f32);
        c.draw_progress_bar(
            x_r,
            yr,
            right_w,
            bar_h,
            (vram.used as f64 / scale_bytes as f64) as f32,
            vram_bar_color(pressure),
            target_mark,
            false,
        );
        yr += bar_h + 8.0 * k;

        // 4-bucket stacked VRAM pools bar (`Streamed`, `Textures`, `Buffers/RT`, `Driver & other`)
        c.text(Face::Ui, x_r, yr, 10.0 * k, 700, O_MS, 1.0, Align::Left, strong_shadow, "VRAM pools");
        let pool_total_s = format!("{} / {}", size_label(vram.used), size_label(vram.budget));
        c.text(Face::Mono, x_r + right_w, yr, 9.8 * k, 600, O_LABEL, 1.0, Align::Right, strong_shadow, &pool_total_s);
        yr += 16.0 * k + 4.0 * k;
        let b_target_mark = (vram.target > 0 && vram.target < *b_scale)
            .then_some((vram.target as f64 / *b_scale as f64) as f32);
        let b_budget_mark = (vram.budget > 0 && vram.budget < *b_scale)
            .then_some((vram.budget as f64 / *b_scale as f64) as f32);
        c.draw_stacked_bar(x_r, yr, right_w, bar_h, b_stacked, b_target_mark, b_budget_mark);
        yr += bar_h + 6.0 * k;

        // Bucket legend (2 cols)
        let cell_gap = 10.0 * k;
        let cell_w = (right_w - cell_gap) * 0.5;
        let dot_r = (2.5 * k).max(2.0);
        for pair in buckets.chunks(2) {
            for (ci, &(name, bytes, col)) in pair.iter().enumerate() {
                let cx = x_r + ci as f32 * (cell_w + cell_gap);
                let val = size_label(bytes);
                let (vw, vh) = Canvas::measure(Face::Mono, 9.8 * k, 600, &val);
                let max_nw = (cell_w - vw - dot_r * 2.0 - 8.0 * k).max(18.0 * k);
                let lbl = fit_text(Face::Ui, 9.8 * k, 600, name, max_nw);
                let (_, nh) = Canvas::measure(Face::Ui, 9.8 * k, 600, &lbl);
                c.fill_circle(cx + dot_r, yr + 7.2 * k, dot_r, col, 0.96);
                c.text(Face::Ui, cx + dot_r * 2.0 + 4.0 * k, yr + (14.5 * k - nh) * 0.5, 9.8 * k, 600, O_TEXT, 1.0, Align::Left, strong_shadow, &lbl);
                c.text(Face::Mono, cx + cell_w, yr + (14.5 * k - vh) * 0.5, 9.8 * k, 600, O_WHITE, 1.0, Align::Right, strong_shadow, &val);
            }
            yr += 14.5 * k;
        }
        yr += 4.0 * k;

        // Individual pool details (2 cols, muted)
        for pair in rows.chunks(2) {
            for (ci, (name, bytes, col)) in pair.iter().enumerate() {
                let cx = x_r + ci as f32 * (cell_w + cell_gap);
                let val = size_label(*bytes);
                let (vw, vh) = Canvas::measure(Face::Mono, 9.5 * k, 400, &val);
                let max_nw = (cell_w - vw - dot_r * 2.0 - 8.0 * k).max(18.0 * k);
                let lbl = fit_text(Face::Ui, 9.5 * k, 400, name, max_nw);
                let (_, nh) = Canvas::measure(Face::Ui, 9.5 * k, 400, &lbl);
                c.fill_circle(cx + dot_r, yr + 7.0 * k, dot_r * 0.85, *col, 0.88);
                c.text(Face::Ui, cx + dot_r * 2.0 + 4.0 * k, yr + (14.0 * k - nh) * 0.5, 9.5 * k, 400, O_LABEL, 1.0, Align::Left, strong_shadow, &lbl);
                c.text(Face::Mono, cx + cell_w, yr + (14.0 * k - vh) * 0.5, 9.5 * k, 400, O_DIM, 1.0, Align::Right, strong_shadow, &val);
            }
            yr += 14.0 * k;
        }

        // Divider + Runtime telemetry
        c.fill_rect(x_r, yr + 4.0 * k, right_w, 1.0, [225, 226, 237], 0.10);
        yr += 10.0 * k;
        c.text(Face::Ui, x_r, yr, 10.0 * k, 700, O_MS, 1.0, Align::Left, strong_shadow, "Runtime");
        yr += 15.0 * k;

        let pipes_s = format_pipelines_line(input.pipelines);
        let pipe_col = if input.pipelines[3] > 0 { super::paint::O_AMBER } else { O_WHITE };
        yr += draw_kv_row(&mut c, x_r, yr, right_w, k, "Pipelines", &pipes_s, pipe_col, strong_shadow) + 2.0 * k;

        let drop_col = if input.dropped > 0 { O_HITCH } else { O_DIM };
        yr += draw_kv_row(&mut c, x_r, yr, right_w, k, "Draws skipped", &format!("{}", input.dropped), drop_col, strong_shadow) + 2.0 * k;

        let gpu_s = input.gpu_busy.map_or_else(|| "--".to_owned(), |b| format!("{b:.0}%"));
        let copy_s = input.copied_mb.map_or_else(|| "--".to_owned(), |mb| format!("{mb:.1} MB/f"));
        let submit_s = format!("{gpu_s} · {copy_s}");
        yr += draw_kv_row(&mut c, x_r, yr, right_w, k, "GPU / Copy", &submit_s, O_TEXT, strong_shadow) + 2.0 * k;

        let sh_col = if vram.shared_budget > 0 && vram.shared_used > vram.shared_budget {
            super::paint::O_AMBER
        } else {
            O_TEXT
        };
        yr += draw_kv_row(&mut c, x_r, yr, right_w, k, larp_core::i18n::text("perf.shared"), &dxgi_ratio_label(vram.shared_used, vram.shared_budget), sh_col, strong_shadow) + 2.0 * k;

        let win_s = input.stats.window_seconds();
        let hitch_val = if win_s > 0 { format!("{}/{}s", input.stats.hitches, win_s) } else { "--".to_owned() };
        let hitch_col = if input.stats.hitches > 0 { O_HITCH } else { O_DIM };
        yr += draw_kv_row(&mut c, x_r, yr, right_w, k, larp_core::i18n::text("perf.hitches"), &hitch_val, hitch_col, strong_shadow) + 2.0 * k;

        if let Some(fg_s) = fg_dev_output_text(opts, input) {
            draw_fg_pill(&mut c, x_r, yr + 9.0 * k, 10.5 * k, k, &fg_s, strong_shadow);
        }
    }

    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hostmem::POOLS;

    fn mk_vram(pools: Vec<(Pool, u64, [u8; 3])>, heaps_free: u64, used: u64, named_total: u64, budget: u64) -> VramInfo {
        VramInfo {
            used,
            target: budget,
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
        // Audit §2 example: six 100 MiB purposes + 40 MiB slack + 20 MiB gap ->
        // 3 named + Other pools (3) 300 MiB + Heap slack 40 MiB + DXGI gap 20 MiB.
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
        let used = 660 * m; // +20 MiB DXGI gap
        let vram = mk_vram(pools, 40 * m, used, named_total, 1000 * m);
        let (rows, stacked, _scale, excess) = collect_pool_rows(&vram);

        assert_eq!(excess, 0);
        assert_eq!(rows.len(), 6);
        assert_eq!(stacked.len(), rows.len());
        // Tie-break by Pool order: Streamed, Textures, Copies kept first.
        assert_eq!(rows[0].0, pool_hud_name(Pool::Streamed));
        assert_eq!(rows[1].0, pool_hud_name(Pool::Textures));
        assert_eq!(rows[2].0, pool_hud_name(Pool::Copies));
        assert_eq!(rows[3].1, 300 * m);
        assert!(rows[3].0.contains("(3)"), "got {}", rows[3].0);
        assert_eq!(rows[4].1, 40 * m);
        assert_eq!(rows[4].2, POOL_FREE);
        assert_eq!(rows[5].1, 20 * m);
        assert_eq!(rows[5].2, POOL_UNNAMED);

        // Exact byte conservation and color parity between rows and stacked bar.
        let total_bytes: u64 = rows.iter().map(|r| r.1).sum();
        assert_eq!(total_bytes, used);
        for (r, s) in rows.iter().zip(&stacked) {
            assert_eq!(r.2, s.1);
        }
    }

    #[test]
    fn collect_pool_rows_handles_empty_all_13_64mib_boundary_and_tracked_excess() {
        let m = 1u64 << 20;
        // Empty account with zero used.
        let empty = mk_vram(Vec::new(), 0, 0, 0, 0);
        let (rows, stacked, _scale, excess) = collect_pool_rows(&empty);
        assert!(rows.is_empty());
        assert!(stacked.is_empty());
        assert_eq!(excess, 0);

        // All 13 pools with 64 MiB +/- 1 byte and tracked_excess > 0.
        let mut all13 = Vec::new();
        for (i, &p) in POOLS.iter().enumerate() {
            let bytes = if i < 2 { 64 * m } else { 64 * m - 1 };
            all13.push((p, bytes, [i as u8 + 10, 100, 150]));
        }
        let named_total: u64 = all13.iter().map(|p| p.1).sum();
        let used = named_total - 10 * m; // Negative reconciliation -> Tracked +10 MiB, gap = 0.
        let vram = mk_vram(all13, 0, used, named_total, 2000 * m);
        let (rows, stacked, _, excess) = collect_pool_rows(&vram);
        assert_eq!(excess, 10 * m);
        assert_eq!(rows.len(), 3); // 2 >= 64 MiB + Other pools (11)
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
}
