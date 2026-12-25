//! Background RGBA painting worker for all four active `F9` HUD presets (`Minimal`, `Bar`,
//! `Normal`, `Dev`). The present thread only sends lightweight telemetry snapshots at 4 Hz
//! (or immediately on `F9` / `F10` style change); this worker paints onto the anti-aliased
//! 32-bit RGBA vector canvas and publishes an `Arc<PaintedStrip>` so presenting never allocates
//! or clones pixel buffers.

pub(super) mod canvas;
mod cards;
pub(super) mod paint;
mod small;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};

use super::PaintedStrip;
use super::perf::Size;

pub(super) use paint::HudFrame;

/// The output's size the panel was last asked for, as `width << 32 | height` (0: not yet).
static OUTPUT: AtomicU64 = AtomicU64::new(0);

const WORKER_QUEUE_CAP: usize = 2;

/// Active background paint worker sender, guarded so hiding/switching mode synchronizes cleanly.
static WORKER: Mutex<Option<SyncSender<HudFrame>>> = Mutex::new(None);

/// Last observed output size `(width, height)`, defaulting to 1080p before the first present.
pub(super) fn output() -> (u32, u32) {
    match OUTPUT.load(Ordering::Relaxed) {
        0 => (1920, 1080),
        v => ((v >> 32) as u32, v as u32),
    }
}

fn try_submit_to(sender: &SyncSender<HudFrame>, frame: HudFrame) -> bool {
    match sender.try_send(frame) {
        Ok(()) | Err(TrySendError::Full(_)) => true,
        Err(TrySendError::Disconnected(_)) => false,
    }
}

/// Submits a fresh HUD snapshot to the background painting thread (non-blocking).
pub(super) fn submit(frame: HudFrame) {
    if frame.mode == Size::Off {
        return;
    }
    let mut held = WORKER.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_none() {
        *held = spawn_worker();
    }
    if let Some(sender) = held.as_ref()
        && !try_submit_to(sender, frame)
    {
        // Worker exited unexpectedly; respawn cleanly on the next frame.
        *held = None;
    }
}

/// Synchronizes the background worker when `F9` or the menu changes the overlay preset.
pub(super) fn sized(size: Size) {
    let mut held = WORKER.lock().unwrap_or_else(|e| e.into_inner());
    if size == Size::Off {
        *held = None;
        super::hide_corner();
    }
}

fn spawn_worker() -> Option<SyncSender<HudFrame>> {
    let (to, from) = std::sync::mpsc::sync_channel::<HudFrame>(WORKER_QUEUE_CAP);
    std::thread::Builder::new()
        .name("larp-perf-panel".into())
        .spawn(move || paint_loop(from))
        .ok()
        .map(|_| to)
}

fn paint_loop(from: Receiver<HudFrame>) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        // SAFETY: setting our own worker thread priority below normal so HUD rasterization
        // does not preempt render/recording threads.
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
    let mut sys = SysSampler::new();
    while let Ok(mut frame) = from.recv() {
        // Always collapse any backlog to the newest snapshot.
        while let Ok(newer) = from.try_recv() {
            frame = newer;
        }
        if frame.mode == Size::Off || super::perf::size() != frame.mode {
            continue;
        }
        frame.input.sys = sys.sample(frame.mode);
        let Some(strip) = render_strip(&frame) else {
            continue;
        };
        // Synchronize under `WORKER` so a frame painted right as `F9` turned Off is never shown.
        let held = WORKER.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_some() && super::perf::size() == frame.mode {
            super::show_painted_in_corner(shows(strip));
        }
    }
}

/// Pure delta helper for Windows `GetSystemTimes` / per-core counters (`kernel` includes `idle`).
pub(super) fn cpu_pct_from_deltas(idle_delta: u64, kernel_delta: u64, user_delta: u64) -> Option<f32> {
    let total = kernel_delta.saturating_add(user_delta);
    if total == 0 {
        return None;
    }
    let busy = total.saturating_sub(idle_delta.min(total));
    Some((busy as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32)
}

/// Pure delta helper for process CPU share against total system CPU time across all cores.
pub(super) fn proc_cpu_pct_from_deltas(proc_delta: u64, sys_total_delta: u64) -> Option<f32> {
    if sys_total_delta == 0 {
        return None;
    }
    Some((proc_delta as f64 / sys_total_delta as f64 * 100.0).clamp(0.0, 100.0) as f32)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SystemProcessorPerfInfo {
    idle_time: i64,
    kernel_time: i64,
    user_time: i64,
    dpc_time: i64,
    interrupt_time: i64,
    interrupt_count: u32,
    _pad: u32,
}

#[cfg(windows)]
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(
        system_information_class: u32,
        system_information: *mut std::ffi::c_void,
        system_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

/// Off-render-thread sampler for host CPU (system, process, per-core) and RAM counters.
/// Runs exclusively on `larp-perf-panel` (`THREAD_PRIORITY_BELOW_NORMAL`) at ~2–4 Hz when visible.
struct SysSampler {
    prev_sys: Option<(u64, u64, u64)>,
    prev_proc: Option<(u64, u64)>,
    prev_cores: Vec<(u64, u64, u64)>,
    core_buf: Vec<SystemProcessorPerfInfo>,
    core_count: usize,
    cpu_brand: String,
    last: super::perf::SystemMetrics,
}

impl SysSampler {
    fn new() -> Self {
        #[cfg(windows)]
        let (core_count, cpu_brand) = {
            use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
            let mut info = SYSTEM_INFO::default();
            // SAFETY: plain query into a local `SYSTEM_INFO`.
            unsafe { GetSystemInfo(&mut info) };
            let cores = (info.dwNumberOfProcessors as usize).clamp(1, 64);
            (cores, read_cpu_brand())
        };
        #[cfg(not(windows))]
        let (core_count, cpu_brand) = (0, String::new());
        Self {
            prev_sys: None,
            prev_proc: None,
            prev_cores: Vec::new(),
            core_buf: vec![SystemProcessorPerfInfo::default(); core_count],
            core_count,
            cpu_brand,
            last: super::perf::SystemMetrics::default(),
        }
    }

    fn sample(&mut self, mode: Size) -> super::perf::SystemMetrics {
        if !matches!(mode, Size::Bar | Size::Dev) {
            return super::perf::SystemMetrics::default();
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::FILETIME;
            use windows_sys::Win32::System::ProcessStatus::{
                K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
            };
            use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
            use windows_sys::Win32::System::Threading::{
                GetCurrentProcess, GetProcessTimes, GetSystemTimes,
            };

            let ft = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
            let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
            let mut sys_total_delta = 0u64;
            // SAFETY: plain queries into valid stack `FILETIME`s.
            if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0 {
                let cur = (ft(idle), ft(kernel), ft(user));
                if let Some(prev) = self.prev_sys {
                    let di = cur.0.saturating_sub(prev.0);
                    let dk = cur.1.saturating_sub(prev.1);
                    let du = cur.2.saturating_sub(prev.2);
                    sys_total_delta = dk.saturating_add(du);
                    if let Some(pct) = cpu_pct_from_deltas(di, dk, du) {
                        self.last.sys_cpu_pct = Some(pct);
                    }
                }
                self.prev_sys = Some(cur);
            }

            let (mut c_t, mut e_t, mut pk, mut pu) = (
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
            );
            // SAFETY: current process handle, valid stack `FILETIME`s.
            if unsafe { GetProcessTimes(GetCurrentProcess(), &mut c_t, &mut e_t, &mut pk, &mut pu) } != 0 {
                let cur = (ft(pk), ft(pu));
                if let Some(prev) = self.prev_proc {
                    let dp = cur.0.saturating_sub(prev.0).saturating_add(cur.1.saturating_sub(prev.1));
                    if let Some(pct) = proc_cpu_pct_from_deltas(dp, sys_total_delta) {
                        self.last.proc_cpu_pct = Some(pct);
                    }
                }
                self.prev_proc = Some(cur);
            }

            if mode == Size::Dev {
                if self.core_count > 0 && !self.core_buf.is_empty() {
                    const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: u32 = 8;
                    let len = (self.core_buf.len() * size_of::<SystemProcessorPerfInfo>()) as u32;
                    let mut ret_len = 0u32;
                    // SAFETY: `core_buf` holds `core_count` 48-byte `SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION` structs.
                    let status = unsafe {
                        NtQuerySystemInformation(
                            SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION,
                            self.core_buf.as_mut_ptr().cast(),
                            len,
                            &mut ret_len,
                        )
                    };
                    if status == 0 {
                        let n = ((ret_len as usize) / size_of::<SystemProcessorPerfInfo>())
                            .min(self.core_buf.len())
                            .min(32);
                        if self.prev_cores.len() == n {
                            self.last.per_core_pct.clear();
                            for i in 0..n {
                                let c = self.core_buf[i];
                                let (pi, pk, pu) = self.prev_cores[i];
                                let di = (c.idle_time.max(0) as u64).saturating_sub(pi);
                                let dk = (c.kernel_time.max(0) as u64).saturating_sub(pk);
                                let du = (c.user_time.max(0) as u64).saturating_sub(pu);
                                self.last
                                    .per_core_pct
                                    .push(cpu_pct_from_deltas(di, dk, du).unwrap_or(0.0));
                            }
                        }
                        self.prev_cores.clear();
                        for i in 0..n {
                            let c = self.core_buf[i];
                            self.prev_cores.push((
                                c.idle_time.max(0) as u64,
                                c.kernel_time.max(0) as u64,
                                c.user_time.max(0) as u64,
                            ));
                        }
                    }
                }

                let mut mem = MEMORYSTATUSEX {
                    dwLength: size_of::<MEMORYSTATUSEX>() as u32,
                    ..Default::default()
                };
                // SAFETY: `dwLength` initialized to struct size.
                if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 {
                    self.last.ram_total_bytes = mem.ullTotalPhys;
                    self.last.ram_sys_used_bytes = mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys);
                }
                let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
                    cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
                    ..Default::default()
                };
                // SAFETY: `cb` initialized to `PROCESS_MEMORY_COUNTERS_EX` size.
                if unsafe {
                    K32GetProcessMemoryInfo(
                        GetCurrentProcess(),
                        (&raw mut pmc).cast(),
                        pmc.cb,
                    )
                } != 0
                {
                    self.last.ram_ws_bytes = pmc.WorkingSetSize as u64;
                    self.last.ram_commit_bytes = pmc.PrivateUsage as u64;
                }
                if self.last.cpu_brand.is_empty() && !self.cpu_brand.is_empty() {
                    self.last.cpu_brand.clone_from(&self.cpu_brand);
                }
            }
        }
        self.last.clone()
    }
}

#[cfg(windows)]
fn read_cpu_brand() -> String {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let subkey: Vec<u16> = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0\0".encode_utf16().collect();
    let value: Vec<u16> = "ProcessorNameString\0".encode_utf16().collect();
    let mut buf = [0u16; 128];
    let mut size = (buf.len() * size_of::<u16>()) as u32;
    // SAFETY: null-terminated UTF-16 registry strings and writable output buffer.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if rc != 0 {
        return String::new();
    }
    let len = (size as usize / 2).min(buf.len());
    let end = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
    String::from_utf16_lossy(&buf[..end]).trim().to_owned()
}

/// Renders one `HudFrame` on the 32-bit premultiplied RGBA canvas and converts it to a
/// straight-alpha [`PaintedStrip`] ready for the overlay blend shader.
pub(super) fn render_strip(frame: &HudFrame) -> Option<Arc<PaintedStrip>> {
    let canvas = match frame.mode {
        Size::Off => return None,
        Size::Minimal => small::paint_minimal(frame.opts, &frame.input, frame.output),
        Size::Bar => small::paint_bar(frame.opts, &frame.input, frame.output),
        Size::Normal => cards::paint_normal(frame.opts, &frame.input, frame.output),
        Size::Dev => cards::paint_dev(frame.opts, &frame.input, frame.output),
    };
    if canvas.w == 0 || canvas.h == 0 {
        return None;
    }
    let strip = PaintedStrip::new(canvas.w, canvas.h, straight(&canvas.px))
        .centered_x(matches!(frame.mode, Size::Bar | Size::Dev));
    Some(Arc::new(strip))
}

/// Renders the obsidian/cobalt benchmark HUD pill into a straight-alpha [`PaintedStrip`].
pub(crate) fn render_bench_strip(
    snap: &super::bench::BenchHudSnapshot,
    output: (u32, u32),
) -> Option<Arc<PaintedStrip>> {
    let canvas = small::paint_bench_pill(snap, output);
    if canvas.w == 0 || canvas.h == 0 {
        return None;
    }
    Some(Arc::new(
        PaintedStrip::new(canvas.w, canvas.h, straight(&canvas.px)).centered_x(true),
    ))
}

/// Premultiplied RGBA bytes as straight-alpha pixels (exact blend-pass upload convention).
fn straight(px: &[u8]) -> Vec<[u8; 4]> {
    px.chunks_exact(4)
        .map(|p| {
            let a = p[3];
            if a == 0 {
                [0, 0, 0, 0]
            } else {
                let un =
                    |c: u8| ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8;
                [un(p[0]), un(p[1]), un(p[2]), a]
            }
        })
        .collect()
}

/// A painter for the overlay sharing `strip` by `Arc` (zero pixel-buffer allocation/copy per present).
fn shows(strip: Arc<PaintedStrip>) -> super::Painter {
    Arc::new(move |w, h| {
        OUTPUT.store((u64::from(w) << 32) | u64::from(h), Ordering::Relaxed);
        (strip.width > 0 && strip.height > 0 && strip.width <= w && strip.height <= h)
            .then(|| Arc::clone(&strip))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hostmem::Pool;
    use crate::overlay::perf::{PanelInput, PanelOpts, VramInfo, compute_ring_stats};

    pub(super) fn sample_input(fg_each: u32, over_target: bool) -> PanelInput {
        let mut times = vec![16.5f32; 60];
        times[25] = 42.0; // Hitch spike
        PanelInput {
            title_fps: Some(60.0),
            title_ms: Some(16.7),
            shown_fps: (fg_each > 1).then_some(60.0 * f64::from(fg_each)),
            fg_each,
            fg_backend: if fg_each > 1 { "XeSS" } else { "" },
            fg_proxy: fg_each > 1,
            times,
            stats: compute_ring_stats(vec![16.7; 120]),
            dropped: 2,
            gpu_busy: Some(84.0),
            copied_mb: Some(12.0),
            commit_bytes: 6 << 30,
            vram: Some(VramInfo {
                used: if over_target { 9 << 30 } else { 6 << 30 },
                target: 8 << 30,
                budget: 11 << 30,
                over_target,
                shared_used: 1 << 30,
                shared_budget: 8 << 30,
                pools: vec![
                    (Pool::Textures, 4 << 30, [255, 146, 72]),
                    (Pool::Streamed, 2 << 30, [86, 156, 255]),
                    (Pool::Geometry, 512 << 20, [184, 124, 255]),
                ],
                heaps_free: 512 << 20,
                named_total: (6 << 30) + (1024 << 20),
            }),
            pipelines: [120, 480, 2, 7],
            sys: crate::overlay::perf::SystemMetrics {
                sys_cpu_pct: Some(51.0),
                proc_cpu_pct: Some(43.0),
                per_core_pct: vec![20.0, 65.0, 88.0, 35.0, 12.0, 96.0, 50.0, 40.0],
                ram_ws_bytes: 12 << 30,
                ram_commit_bytes: 18 << 30,
                ram_total_bytes: 32 << 30,
                ram_sys_used_bytes: 20 << 30,
                cpu_brand: "Test CPU".to_owned(),
            },
        }
    }

    #[test]
    fn shows_shares_painted_strip_via_arc_without_cloning_pixels() {
        let strip = Arc::new(PaintedStrip::new(4, 2, vec![[10, 20, 30, 200]; 8]));
        let painter = shows(Arc::clone(&strip));
        let first = painter(1920, 1080).expect("strip fits 1080p");
        let second = painter(1920, 1080).expect("strip fits 1080p again");
        assert!(Arc::ptr_eq(&strip, &first), "PaintedStrip must share Arc, not clone");
        assert!(Arc::ptr_eq(&first, &second), "repeated presents must return same Arc");
        assert!(Arc::ptr_eq(&strip.pixels, &second.pixels), "pixel buffer must not be copied");
        assert!(painter(2, 2).is_none(), "oversized strip must be rejected cleanly");
    }

    #[test]
    fn rgba_smoke_tests_render_all_four_f9_presets_across_resolutions() {
        let all_on = PanelOpts { small_detail: true, graph: true, vram: true, fg: true };
        let all_off = PanelOpts { small_detail: false, graph: false, vram: false, fg: false };

        for output in [(1920, 1080), (2560, 1440), (3840, 2160), (2560, 1080)] {
            for mode in [Size::Minimal, Size::Bar, Size::Normal, Size::Dev] {
                for (opts, fg, over) in [(all_on, 2, true), (all_off, 0, false)] {
                    let frame = HudFrame {
                        mode,
                        opts,
                        input: sample_input(fg, over),
                        output,
                    };
                    let strip = render_strip(&frame)
                        .unwrap_or_else(|| panic!("render_strip failed for {mode:?} at {output:?}"));
                    assert!(strip.width > 0 && strip.height > 0);
                    assert!(
                        strip.width <= output.0 && strip.height <= output.1,
                        "{mode:?} clipped at {output:?}: got {}x{}",
                        strip.width,
                        strip.height
                    );
                    assert_eq!(strip.pixels.len(), (strip.width * strip.height) as usize);
                    assert_eq!(strip.centered_x, matches!(mode, Size::Bar | Size::Dev));
                    assert!(
                        strip.pixels.iter().any(|p| p[3] > 150),
                        "{mode:?} must paint visible foreground pixels"
                    );
                    assert!(
                        strip.pixels.iter().any(|p| p[3] > 0 && p[3] < 255),
                        "{mode:?} must preserve anti-aliased/translucent RGBA alpha"
                    );
                }
            }
        }
        assert!(render_strip(&HudFrame {
            mode: Size::Off,
            opts: all_on,
            input: sample_input(0, false),
            output: (1920, 1080),
        })
        .is_none());
    }

    #[test]
    fn xefg_honest_displayed_fps_tracks_actual_frames_presented() {
        // `frames_presented == 1`: XeFG off/paused/error -> no FG badge.
        assert_eq!(super::super::perf::generation_from(true, 1, false, 1, None), (0, "", false, true));
        // `frames_presented == 2`: XeFG actually presented 2x.
        assert_eq!(super::super::perf::generation_from(true, 2, false, 1, None), (2, "XeSS", false, true));
        // `frames_presented == 3`: XeFG actually presented 3x.
        assert_eq!(super::super::perf::generation_from(true, 3, false, 1, None), (3, "XeSS", false, true));
    }

    #[test]
    fn paint_dev_renders_two_column_card_within_viewport_bounds() {
        let all_on = PanelOpts { small_detail: true, graph: true, vram: true, fg: true };
        let all_off = PanelOpts { small_detail: false, graph: false, vram: false, fg: false };

        for output in [(1920, 1080), (2560, 1440)] {
            let wide = render_strip(&HudFrame {
                mode: Size::Dev,
                opts: all_on,
                input: sample_input(2, true),
                output,
            })
            .unwrap_or_else(|| panic!("Dev 2-column card failed at {output:?}"));
            assert!(wide.width <= output.0 && wide.height <= output.1);
            assert!(
                wide.width > wide.height,
                "Dev 2-column card must be wider than tall at {output:?}: {}x{}",
                wide.width,
                wide.height
            );
            assert!(
                wide.height <= (output.1 as f32 * 0.45).ceil() as u32,
                "Dev card height {} exceeded 45% of {} at {output:?}",
                wide.height,
                output.1
            );

            let narrow = render_strip(&HudFrame {
                mode: Size::Dev,
                opts: all_off,
                input: sample_input(0, false),
                output,
            })
            .unwrap_or_else(|| panic!("Dev 1-column fallback failed at {output:?}"));
            assert!(narrow.width <= output.0 && narrow.height <= output.1);
            assert!(
                narrow.width < wide.width,
                "panel_vram=off must collapse Dev card to 1 column at {output:?}"
            );
        }
    }

    #[test]
    fn bounded_worker_queue_collapses_burst_without_blocking_or_respawn() {
        let (to, from) = std::sync::mpsc::sync_channel::<HudFrame>(WORKER_QUEUE_CAP);
        let opts = PanelOpts { small_detail: true, graph: true, vram: true, fg: true };
        for _ in 0..16 {
            let frame = HudFrame {
                mode: Size::Dev,
                opts,
                input: sample_input(2, false),
                output: (1920, 1080),
            };
            assert!(try_submit_to(&to, frame), "full queue must collapse without respawn");
        }
        let mut received = 0usize;
        while from.try_recv().is_ok() {
            received += 1;
        }
        assert!(received <= WORKER_QUEUE_CAP);
        drop(from);
        let frame = HudFrame {
            mode: Size::Dev,
            opts,
            input: sample_input(0, false),
            output: (1920, 1080),
        };
        assert!(!try_submit_to(&to, frame), "disconnected receiver must request respawn");
    }

    #[test]
    fn compact_layouts_fit_across_resolutions_toggles_and_reflow_dev_when_vram_off() {
        let all_on = PanelOpts { small_detail: true, graph: true, vram: true, fg: true };
        let vram_off = PanelOpts { small_detail: true, graph: true, vram: false, fg: true };
        let all_off = PanelOpts { small_detail: false, graph: false, vram: false, fg: false };

        for output in [
            (1280, 720),
            (1920, 1080),
            (2560, 1440),
            (2560, 1080),
            (3440, 1440),
            (3840, 2160),
        ] {
            for mode in [Size::Minimal, Size::Bar, Size::Normal, Size::Dev] {
                for opts in [all_on, vram_off, all_off] {
                    let frame = HudFrame {
                        mode,
                        opts,
                        input: sample_input(2, true),
                        output,
                    };
                    let strip = render_strip(&frame)
                        .unwrap_or_else(|| panic!("render_strip failed for {mode:?} {opts:?} at {output:?}"));
                    assert!(
                        strip.width <= output.0 && strip.height <= output.1,
                        "{mode:?} overflowed {output:?}: {}x{}",
                        strip.width,
                        strip.height
                    );
                }
            }
        }

        // At 1080p, Dev with panel_vram=off drops memory column (576 vs 960).
        let dev_on = render_strip(&HudFrame {
            mode: Size::Dev,
            opts: all_on,
            input: sample_input(2, false),
            output: (1920, 1080),
        })
        .unwrap();
        let dev_no_vram = render_strip(&HudFrame {
            mode: Size::Dev,
            opts: vram_off,
            input: sample_input(2, false),
            output: (1920, 1080),
        })
        .unwrap();
        assert!(dev_no_vram.width < dev_on.width, "panel_vram=off must drop Dev memory column");
        assert!(dev_on.width <= 980, "dev_on.width={}", dev_on.width);
        assert!(dev_no_vram.width <= 596, "dev_no_vram.width={}", dev_no_vram.width);

        // At 1080p, Standard height <= 140 (includes 38px graph w/ 82% ceiling), Minimal <= 26, Bar <= 30 (includes 18px sparkline).
        let std_strip = render_strip(&HudFrame {
            mode: Size::Normal,
            opts: all_on,
            input: sample_input(2, true),
            output: (1920, 1080),
        })
        .unwrap();
        assert!(std_strip.width <= 290 && std_strip.height <= 140, "Standard got {}x{}", std_strip.width, std_strip.height);

        let min_strip = render_strip(&HudFrame {
            mode: Size::Minimal,
            opts: all_on,
            input: sample_input(2, false),
            output: (1920, 1080),
        })
        .unwrap();
        assert!(min_strip.height <= 26, "Minimal height got {}", min_strip.height);

        let bar_strip = render_strip(&HudFrame {
            mode: Size::Bar,
            opts: all_on,
            input: sample_input(2, true),
            output: (1920, 1080),
        })
        .unwrap();
        assert!(bar_strip.height <= 30, "Bar height got {}", bar_strip.height);
    }

    #[test]
    fn cpu_and_proc_delta_math_clamps_and_handles_zero_total() {
        assert_eq!(cpu_pct_from_deltas(0, 0, 0), None);
        assert_eq!(proc_cpu_pct_from_deltas(100, 0), None);
        // Windows kernel includes idle -> idle=75, kernel=100, user=0 => 25% busy.
        assert!((cpu_pct_from_deltas(75, 100, 0).unwrap() - 25.0).abs() < 1e-4);
        assert!((cpu_pct_from_deltas(50, 100, 100).unwrap() - 75.0).abs() < 1e-4);
        assert!((cpu_pct_from_deltas(300, 100, 0).unwrap() - 0.0).abs() < 1e-4);
        assert!((proc_cpu_pct_from_deltas(50, 200).unwrap() - 25.0).abs() < 1e-4);
        assert!((proc_cpu_pct_from_deltas(500, 200).unwrap() - 100.0).abs() < 1e-4);
    }
}
