//! HDR10 presentation (`LARP_HDR=1`): queries the host display's HDR luminance
//! via `IDXGIOutput6::GetDesc1` for `XDisplayTryEnableHdrMode` and configures
//! the swap chain color space (`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`).
//!
//! The settings' `hdr`, `hdr_paper_white` and `hdr_peak_nits` rows (F10 and
//! `settings.ini`) ask for the same things as the variables. A variable
//! wins over its row, and that is decided in one place for all three:
//! `larp_hle::settings` gives the `ask_*` functions here the variable's
//! value where one is set, else the row's. What was asked is then taken
//! first for all three ([`hdr_wanted`], [`nits_wanted`]); the variable is
//! read here only with nothing asked (a value the settings do not take,
//! the old `DARNER_*` names).
//!
//! Ported from Darner (`host/hdr.rs`, GPL-3.0-or-later).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_TYPE, DXGI_FORMAT,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM,
    DXGI_FORMAT_R16G16B16A16_FLOAT,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, IDXGIFactory1, IDXGIOutput6, IDXGISwapChain3,
};
use windows::Win32::Graphics::Gdi::{
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint, MonitorFromWindow,
};
use windows::core::Interface;

/// Immutable startup HDR capability decision for the target display.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Capability {
    Off,
    NoDxgiOutput,
    DisplaySdr,
    Capable([f32; 3]),
}

/// Immutable startup monitor + capability choice shared between the title's
/// `XDisplayTryEnableHdrMode` query and swap-chain color-space negotiation.
#[derive(Clone, Copy, Debug, PartialEq)]
struct StartupDecision {
    monitor: Option<isize>,
    provisional: bool,
    capability: Capability,
}

static STARTUP: OnceLock<StartupDecision> = OnceLock::new();

/// Single authoritative runtime swap-chain HDR verdict (and refusal reason).
/// Only [`ChainVerdict::Active`] means PQ/BT.2020 is live for consumers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum ChainVerdict {
    Pending = 0,
    NotTenBit = 1,
    Active = 2,
    RefusedSetCs = 3,
    RefusedMonitorMismatch = 4,
    RefusedRestoreFailed = 5,
}

impl ChainVerdict {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::NotTenBit,
            2 => Self::Active,
            3 => Self::RefusedSetCs,
            4 => Self::RefusedMonitorMismatch,
            5 => Self::RefusedRestoreFailed,
            _ => Self::Pending,
        }
    }

    fn is_refused(self) -> bool {
        matches!(
            self,
            Self::RefusedSetCs | Self::RefusedMonitorMismatch | Self::RefusedRestoreFailed
        )
    }
}

static CHAIN_VERDICT: AtomicU8 = AtomicU8::new(ChainVerdict::Pending as u8);

fn load_verdict() -> ChainVerdict {
    ChainVerdict::from_u8(CHAIN_VERDICT.load(Ordering::Acquire))
}

fn store_verdict(verdict: ChainVerdict) {
    CHAIN_VERDICT.store(verdict as u8, Ordering::Release);
}

/// What the settings ask of HDR10 output: 0 nothing, 1 off, 2 on.
static HDR_ASKED: AtomicU8 = AtomicU8::new(0);
/// The paper white the settings ask for, as an `f32`'s bits; 0 nothing.
static PAPER_WHITE_ASKED: AtomicU32 = AtomicU32::new(0);
/// The peak luminance the settings ask for, as an `f32`'s bits; 0 nothing
/// (the display's own).
static MAX_NITS_ASKED: AtomicU32 = AtomicU32::new(0);

/// The settings' `hdr` row: on, off, or `None` for the layer's default
/// (the variable, else off). The swap chain's colour space is chosen once
/// ([`display_info`]), so it is for the next start.
pub fn ask_hdr(on: Option<bool>) {
    HDR_ASKED.store(
        match on {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        },
        Ordering::Relaxed,
    );
}

/// The settings' `hdr_paper_white` row, in nits; `None` for the default
/// (the variable, else 150). Live: the composer reads it at every present.
pub fn ask_paper_white(nits: Option<f32>) {
    PAPER_WHITE_ASKED.store(asked_bits(nits, PAPER_WHITE_RANGE), Ordering::Relaxed);
}

/// The settings' `hdr_peak_nits` row: the peak luminance the title is told
/// the display has, which its own tone mapping aims at; `None` for the
/// display's own (the variable, else what DXGI reports). Read once
/// ([`display_info`]), so it is for the next start.
pub fn ask_max_nits(nits: Option<f32>) {
    MAX_NITS_ASKED.store(asked_bits(nits, MAX_NITS_RANGE), Ordering::Relaxed);
}

const PAPER_WHITE_RANGE: (f32, f32) = (80.0, 500.0);
const MAX_NITS_RANGE: (f32, f32) = (200.0, 10_000.0);

/// A value asked for as kept in its atomic: within `range`, 0 for none or
/// one that is not a number.
fn asked_bits(nits: Option<f32>, range: (f32, f32)) -> u32 {
    match nits {
        Some(v) if v.is_finite() => v.clamp(range.0, range.1).to_bits(),
        _ => 0,
    }
}

/// What [`asked_bits`] kept.
fn asked_nits(bits: u32) -> Option<f32> {
    (bits != 0).then(|| f32::from_bits(bits))
}

/// A number of nits: what the settings ask (the variable's value where one
/// is set, else the row's), else the variable as read here, as
/// [`hdr_wanted`] decides on and off.
fn nits_wanted(asked: Option<f32>, env: Option<f32>) -> Option<f32> {
    asked.or(env)
}

/// The peak a `LARP_HDR_MAX_NITS` value gives: none for one that is not a
/// number, else the number within 200..=10000.
fn env_max_nits(value: Option<&str>) -> Option<f32> {
    value
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map(|n| n.clamp(MAX_NITS_RANGE.0, MAX_NITS_RANGE.1))
}

/// Whether HDR10 output is on: what the settings ask (0 nothing, 1 off,
/// 2 on), else the variable.
fn hdr_wanted(asked: u8, env_on: bool) -> bool {
    match asked {
        1 => false,
        2 => true,
        _ => env_on,
    }
}

/// Whether HDR10 output was opted in, by `LARP_HDR=1` or the settings'
/// `hdr` row.
pub fn hdr_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    let env_on = *ON.get_or_init(|| {
        std::env::var("LARP_HDR").is_ok_and(|v| asked_on(&v))
            || std::env::var("DARNER_HDR").is_ok_and(|v| asked_on(&v))
    });
    hdr_wanted(HDR_ASKED.load(Ordering::Relaxed), env_on)
}

/// Whether a `LARP_HDR` value asks for HDR10: `1`, the spaces around it
/// left out (a cmd line's `set LARP_HDR=1 && ...` leaves `1 `, which kept
/// HDR off with nothing said), as `LARP_HDR_PAPER_WHITE` is read.
fn asked_on(value: &str) -> bool {
    value.trim() == "1"
}

#[cfg(test)]
mod tests {
    use super::{
        Capability, ChainVerdict, HDR_ASKED, MAX_NITS_RANGE, OutputCandidate, PAPER_WHITE_RANGE,
        ask_hdr, asked_bits, asked_nits, asked_on, chain_after, early_monitor_mismatch,
        env_max_nits, env_paper_white, hdr_wanted, nits_wanted, pick_output, status_of,
        sub_status_of, title_display_info_for,
    };
    use std::sync::atomic::Ordering;
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
    };

    #[test]
    fn the_settings_row_has_the_last_word_on_hdr_and_nothing_asked_leaves_the_variable() {
        assert!(!hdr_wanted(0, false), "off by default");
        assert!(hdr_wanted(0, true));
        assert!(!hdr_wanted(1, true));
        assert!(hdr_wanted(2, false));
    }

    #[test]
    fn on_off_paper_white_and_peak_are_decided_the_same_way() {
        // What the settings ask goes first for each (they hand over the
        // variable's value where one is set), the variable read here last.
        assert_eq!(nits_wanted(Some(203.0), Some(150.0)), Some(203.0));
        assert_eq!(nits_wanted(None, Some(150.0)), Some(150.0));
        assert_eq!(nits_wanted(None, None), None);
        for (asked, env) in [(Some(true), false), (Some(false), true), (None, true), (None, false)] {
            let code = match asked {
                None => 0,
                Some(false) => 1,
                Some(true) => 2,
            };
            let nits = nits_wanted(asked.map(|on| if on { 1.0 } else { 0.0 }), Some(if env { 1.0 } else { 0.0 }));
            assert_eq!(hdr_wanted(code, env), nits == Some(1.0), "asked {asked:?}, variable {env}");
        }
    }

    #[test]
    fn the_peak_variable_is_a_number_within_its_range_or_nothing() {
        assert_eq!(env_max_nits(None), None);
        assert_eq!(env_max_nits(Some("bright")), None);
        assert_eq!(env_max_nits(Some("NaN")), None);
        assert_eq!(env_max_nits(Some(" 1450 ")), Some(1450.0));
        assert_eq!(env_max_nits(Some("50")), Some(200.0));
        assert_eq!(env_max_nits(Some("99999")), Some(10_000.0));
    }

    #[test]
    fn the_hdr_row_is_kept_as_asked_for_the_one_read_at_the_titles_question() {
        // `larp_hle::settings::load` asks before a title thread runs; the
        // title's question (`display_info`) reads this once.
        ask_hdr(Some(true));
        assert_eq!(HDR_ASKED.load(Ordering::Relaxed), 2);
        ask_hdr(Some(false));
        assert_eq!(HDR_ASKED.load(Ordering::Relaxed), 1);
        ask_hdr(None);
        assert_eq!(HDR_ASKED.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_value_asked_for_is_kept_within_its_range_and_none_is_none() {
        assert_eq!(asked_nits(asked_bits(None, PAPER_WHITE_RANGE)), None);
        assert_eq!(asked_nits(asked_bits(Some(f32::NAN), PAPER_WHITE_RANGE)), None);
        assert_eq!(asked_nits(asked_bits(Some(203.0), PAPER_WHITE_RANGE)), Some(203.0));
        assert_eq!(asked_nits(asked_bits(Some(20.0), PAPER_WHITE_RANGE)), Some(80.0));
        assert_eq!(asked_nits(asked_bits(Some(900.0), PAPER_WHITE_RANGE)), Some(500.0));
        assert_eq!(asked_nits(asked_bits(Some(1500.0), MAX_NITS_RANGE)), Some(1500.0));
        assert_eq!(asked_nits(asked_bits(Some(50.0), MAX_NITS_RANGE)), Some(200.0));
        assert_eq!(asked_nits(asked_bits(Some(1e9), MAX_NITS_RANGE)), Some(10_000.0));
    }

    #[test]
    fn the_paper_white_is_150_unless_the_variable_says_a_number() {
        assert_eq!(env_paper_white(None), 150.0);
        assert_eq!(env_paper_white(Some("abc")), 150.0);
        assert_eq!(env_paper_white(Some("NaN")), 150.0);
        assert_eq!(env_paper_white(Some(" 203 ")), 203.0);
        assert_eq!(env_paper_white(Some("50")), 80.0);
        assert_eq!(env_paper_white(Some("2000")), 500.0);
    }

    #[test]
    fn hdr_is_asked_for_by_1_with_spaces_around_it() {
        // `set LARP_HDR=1 && larp.exe ...` in cmd leaves `1 `.
        for v in ["1", "1 ", " 1", "\t1\r\n"] {
            assert!(asked_on(v), "{v:?} asks for HDR");
        }
        for v in ["", "0", " 0 ", "10", "on"] {
            assert!(!asked_on(v), "{v:?} does not");
        }
    }

    #[test]
    fn hdr_status_reports_active_next_start_and_sdr_fallbacks() {
        let cap = Some(Capability::Capable([0.001, 1000.0, 1000.0]));
        assert_eq!(status_of(cap, ChainVerdict::Active, true), "HDR10 active");
        assert_eq!(status_of(cap, ChainVerdict::Active, false), "HDR10 active (off from next start)");
        assert!(status_of(Some(Capability::DisplaySdr), ChainVerdict::Pending, true).contains("Windows HDR is off"));
        assert!(!status_of(Some(Capability::DisplaySdr), ChainVerdict::Pending, true).contains("display 0"));
        assert!(status_of(cap, ChainVerdict::NotTenBit, true).contains("10-bit"));
        assert!(status_of(Some(Capability::NoDxgiOutput), ChainVerdict::Pending, true).contains("DXGI"));
        assert!(status_of(cap, ChainVerdict::RefusedSetCs, true).contains("SetColorSpace1"));
        assert!(status_of(cap, ChainVerdict::RefusedMonitorMismatch, true).contains("monitor"));
        assert!(status_of(cap, ChainVerdict::RefusedRestoreFailed, true).contains("SetColorSpace1"));
        assert_eq!(status_of(Some(Capability::Off), ChainVerdict::Pending, true), "SDR this run (HDR10 from next start)");
        assert_eq!(status_of(Some(Capability::Off), ChainVerdict::Pending, false), "");

        assert_eq!(sub_status_of(cap, ChainVerdict::Active, true), "HDR10 active");
        assert_eq!(sub_status_of(Some(Capability::Off), ChainVerdict::Pending, false), "inactive: HDR10 is off");
        assert!(sub_status_of(Some(Capability::DisplaySdr), ChainVerdict::Pending, true).contains("Windows HDR is off"));
    }

    #[test]
    fn pick_output_matrix() {
        let cand = |monitor, attached, hdr| OutputCandidate {
            monitor,
            attached,
            color_space: if hdr {
                DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
            } else {
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
            },
            min_nits: 0.001,
            max_nits: 1000.0,
            max_full_nits: 800.0,
        };
        let outputs = [
            cand(100, false, true),  // detached on adapter 0
            cand(200, true, false),  // attached SDR on adapter 0 output 1
            cand(300, true, true),   // attached HDR on second adapter / output
        ];

        // Exact monitor match on second adapter/output selects HDR monitor 300.
        let picked = pick_output(Some(300), &outputs).unwrap();
        assert_eq!(picked.monitor, 300);
        assert_eq!(picked.color_space, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);

        // Detached target monitor (100) must NOT match (falls back to SDR).
        assert_eq!(pick_output(Some(100), &outputs), None);

        // Known target monitor absent from DXGI enumeration must NOT fall back to another monitor.
        assert_eq!(pick_output(Some(999), &outputs), None);

        // Unknown monitor (`None`) may take the first attached output (200), skipping detached 100.
        let fallback = pick_output(None, &outputs).unwrap();
        assert_eq!(fallback.monitor, 200);

        // Empty or all-detached outputs yield None even for unknown monitor.
        assert_eq!(pick_output(None, &[cand(100, false, true)]), None);
        assert_eq!(pick_output(None, &[]), None);
    }

    #[test]
    fn early_monitor_mismatch_fails_closed() {
        let info = [0.001, 1000.0, 1000.0];
        let cap = Capability::Capable(info);

        // Same monitor matches (provisional or non-provisional).
        assert!(!early_monitor_mismatch(Some(10), true, Some(10)));
        assert!(!early_monitor_mismatch(Some(10), false, Some(10)));
        assert!(!early_monitor_mismatch(None, false, None));

        // Different monitor or provisional uncertainty fails closed.
        assert!(early_monitor_mismatch(Some(10), true, Some(20)));
        assert!(early_monitor_mismatch(Some(10), false, Some(20)));
        assert!(early_monitor_mismatch(None, true, Some(20)));
        assert!(early_monitor_mismatch(Some(10), true, None));

        // On mismatch, chain_after restores G22/709 (never PQ) and marks RefusedMonitorMismatch.
        let mut calls = Vec::new();
        let (verdict, established) = chain_after(cap, ChainVerdict::Pending, true, DXGI_FORMAT_R10G10B10A2_UNORM, |cs| {
            calls.push(cs);
            true
        });
        assert!(established);
        assert_eq!(verdict, ChainVerdict::RefusedMonitorMismatch);
        assert_eq!(calls, vec![DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709]);
        assert_eq!(title_display_info_for(cap, verdict), None);

        // If SDR restore fails on mismatch, fail closed (`established == false`).
        let (verdict_fail, established_fail) =
            chain_after(cap, ChainVerdict::Pending, true, DXGI_FORMAT_R10G10B10A2_UNORM, |_| false);
        assert!(!established_fail);
        assert_eq!(verdict_fail, ChainVerdict::RefusedRestoreFailed);
        assert_eq!(title_display_info_for(cap, verdict_fail), None);
    }

    #[test]
    fn chain_after_and_title_info() {
        let info = [0.001, 1200.0, 800.0];
        let cap = Capability::Capable(info);

        // Off / incapable always return None for title and set SDR / scRGB.
        assert_eq!(title_display_info_for(Capability::Off, ChainVerdict::Pending), None);
        assert_eq!(title_display_info_for(Capability::DisplaySdr, ChainVerdict::Pending), None);
        assert_eq!(title_display_info_for(Capability::NoDxgiOutput, ChainVerdict::Pending), None);
        let mut calls = Vec::new();
        let (v_off, est_off) = chain_after(Capability::Off, ChainVerdict::Pending, false, DXGI_FORMAT_R10G10B10A2_UNORM, |cs| {
            calls.push(cs);
            true
        });
        assert!(est_off);
        assert_eq!(v_off, ChainVerdict::Pending);
        assert_eq!(calls, vec![DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709]);

        // Pending -> 8-bit -> 10-bit: title still gets info while Pending and NotTenBit.
        assert_eq!(title_display_info_for(cap, ChainVerdict::Pending), Some(info));
        calls.clear();
        let (v_8bit, est_8bit) = chain_after(cap, ChainVerdict::Pending, false, DXGI_FORMAT_R8G8B8A8_UNORM, |cs| {
            calls.push(cs);
            true
        });
        assert!(est_8bit);
        assert_eq!(v_8bit, ChainVerdict::NotTenBit);
        assert_eq!(calls, vec![DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709]);
        assert_eq!(title_display_info_for(cap, v_8bit), Some(info));

        // Transient retry: first PQ fails, second succeeds -> Active.
        calls.clear();
        let mut attempt = 0;
        let (v_retry, est_retry) = chain_after(cap, v_8bit, false, DXGI_FORMAT_R10G10B10A2_UNORM, |cs| {
            calls.push(cs);
            attempt += 1;
            attempt >= 2
        });
        assert!(est_retry);
        assert_eq!(v_retry, ChainVerdict::Active);
        assert_eq!(
            calls,
            vec![
                DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
                DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
            ]
        );
        assert_eq!(title_display_info_for(cap, v_retry), Some(info));

        // HDR10 overlay PQ check: only Active + R10G10B10A2_UNORM means PQ.
        let overlay_pq = |fmt, v: ChainVerdict| fmt == DXGI_FORMAT_R10G10B10A2_UNORM && v == ChainVerdict::Active;
        assert!(overlay_pq(DXGI_FORMAT_R10G10B10A2_UNORM, v_retry));
        assert!(!overlay_pq(DXGI_FORMAT_R16G16B16A16_FLOAT, v_retry));

        // Refusal (both PQ attempts fail) -> restores G22/709 -> RefusedSetCs -> title gets None.
        calls.clear();
        let (v_refused, est_refused) = chain_after(cap, v_retry, false, DXGI_FORMAT_R10G10B10A2_UNORM, |cs| {
            calls.push(cs);
            cs == DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
        });
        assert!(est_refused);
        assert_eq!(v_refused, ChainVerdict::RefusedSetCs);
        assert_eq!(
            calls,
            vec![
                DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
                DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            ]
        );
        assert_eq!(title_display_info_for(cap, v_refused), None);
        assert!(!overlay_pq(DXGI_FORMAT_R10G10B10A2_UNORM, v_refused));

        // Stays refused across non-10-bit resize (8-bit and FP16), recovers on later 10-bit success.
        calls.clear();
        let (v_still_refused, est_still) = chain_after(cap, v_refused, false, DXGI_FORMAT_R8G8B8A8_UNORM, |cs| {
            calls.push(cs);
            true
        });
        assert!(est_still);
        assert_eq!(v_still_refused, ChainVerdict::RefusedSetCs);
        assert_eq!(title_display_info_for(cap, v_still_refused), None);

        calls.clear();
        let (v_recovered, est_rec) = chain_after(cap, v_still_refused, false, DXGI_FORMAT_R10G10B10A2_UNORM, |cs| {
            calls.push(cs);
            true
        });
        assert!(est_rec);
        assert_eq!(v_recovered, ChainVerdict::Active);
        assert_eq!(calls, vec![DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020]);
        assert_eq!(title_display_info_for(cap, v_recovered), Some(info));

        // Failed SDR restore after PQ refusal -> RefusedRestoreFailed, established == false.
        calls.clear();
        let (v_bad_restore, est_bad) =
            chain_after(cap, ChainVerdict::Pending, false, DXGI_FORMAT_R10G10B10A2_UNORM, |cs| {
                calls.push(cs);
                false
            });
        assert!(!est_bad);
        assert_eq!(v_bad_restore, ChainVerdict::RefusedRestoreFailed);
        assert_eq!(
            calls,
            vec![
                DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
                DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            ]
        );

        // FP16 uses linear G10/709 scRGB (never PQ, never forced G22), leaving HDR10 inactive.
        calls.clear();
        let (v_fp16, est_fp16) = chain_after(cap, ChainVerdict::Pending, false, DXGI_FORMAT_R16G16B16A16_FLOAT, |cs| {
            calls.push(cs);
            true
        });
        assert!(est_fp16);
        assert_eq!(v_fp16, ChainVerdict::NotTenBit);
        assert_eq!(calls, vec![DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709]);
        assert!(!overlay_pq(DXGI_FORMAT_R16G16B16A16_FLOAT, v_fp16));
    }

    #[test]
    fn s6_per_chain_validity_retries_failed_restore_and_revalidates_same_size_monitor_move() {
        use super::ensure_chain_valid;
        let cap = Capability::Capable([0.001, 1000.0, 1000.0]);

        // (a) Two consecutive same-tuple frames after a failed color-space restore:
        // resize succeeded into 8-bit SDR after HDR was Active, but restore fails on frame 1
        // AND still fails on frame 2 -> both frames must refuse to present, and frame 2 must
        // retry `apply` (never silently presenting on an unchanged tuple).
        let mut valid = false;
        let mut verdict = ChainVerdict::Active;
        let mut attempts = 0usize;

        let ok1 = ensure_chain_valid(&mut valid, false, || {
            attempts += 1;
            let (next, est) = chain_after(cap, verdict, false, DXGI_FORMAT_R8G8B8A8_UNORM, |_| false);
            verdict = next;
            est
        });
        assert!(!ok1);
        assert!(!valid);
        assert_eq!(verdict, ChainVerdict::RefusedRestoreFailed);
        assert_eq!(attempts, 1);

        let ok2 = ensure_chain_valid(&mut valid, false, || {
            attempts += 1;
            let (next, est) = chain_after(cap, verdict, false, DXGI_FORMAT_R8G8B8A8_UNORM, |_| false);
            verdict = next;
            est
        });
        assert!(!ok2, "second consecutive same-tuple frame must still fail closed");
        assert!(!valid);
        assert_eq!(verdict, ChainVerdict::RefusedRestoreFailed);
        assert_eq!(attempts, 2, "second frame must retry color-space restore");

        // Once restore succeeds on frame 3, validity is restored and verdict clears RefusedRestoreFailed.
        let ok3 = ensure_chain_valid(&mut valid, false, || {
            attempts += 1;
            let (next, est) = chain_after(cap, verdict, false, DXGI_FORMAT_R8G8B8A8_UNORM, |_| true);
            verdict = next;
            est
        });
        assert!(ok3);
        assert!(valid);
        assert_eq!(verdict, ChainVerdict::NotTenBit);
        assert_eq!(attempts, 3);

        // Steady frame with no output change skips redundant apply.
        let ok4 = ensure_chain_valid(&mut valid, false, || {
            attempts += 1;
            true
        });
        assert!(ok4);
        assert_eq!(attempts, 3);

        // (b) Same-size monitor move (`output_changed == true` while `valid == true`):
        // invalidates chain, forces revalidation, and fails closed to SDR on monitor mismatch.
        let mut move_calls = Vec::new();
        let ok_move = ensure_chain_valid(&mut valid, true, || {
            attempts += 1;
            let (next, est) = chain_after(
                cap,
                ChainVerdict::Active,
                true,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                |cs| {
                    move_calls.push(cs);
                    true
                },
            );
            verdict = next;
            est
        });
        assert!(ok_move);
        assert!(valid);
        assert_eq!(attempts, 4);
        assert_eq!(verdict, ChainVerdict::RefusedMonitorMismatch);
        assert_eq!(move_calls, vec![DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709]);

        // If monitor-move SDR restore fails, stays invalid and refuses present.
        let ok_move_fail = ensure_chain_valid(&mut valid, true, || {
            attempts += 1;
            let (next, est) = chain_after(
                cap,
                ChainVerdict::Active,
                true,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                |_| false,
            );
            verdict = next;
            est
        });
        assert!(!ok_move_fail);
        assert!(!valid);
        assert_eq!(verdict, ChainVerdict::RefusedRestoreFailed);
        assert_eq!(attempts, 5);
    }

    #[test]
    fn s6_live_capability_drop_on_same_monitor_falls_back_to_sdr_and_fails_closed_on_restore_error() {
        use super::{OutputCandidate, live_capability_from_outputs};
        let cap = Capability::Capable([0.001, 1000.0, 1000.0]);
        let hdr_out = OutputCandidate {
            monitor: 100,
            attached: true,
            color_space: DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
            min_nits: 0.001,
            max_nits: 1000.0,
            max_full_nits: 1000.0,
        };
        let sdr_out = OutputCandidate {
            color_space: DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            ..hdr_out
        };

        // 1. Live probe stays Capable while Windows HDR is on, drops to DisplaySdr / NoDxgiOutput
        //    when toggled off or detached on the SAME monitor (no monitor mismatch).
        assert_eq!(live_capability_from_outputs(cap, Some(100), &[hdr_out]), cap);
        let live_sdr = live_capability_from_outputs(cap, Some(100), &[sdr_out]);
        assert_eq!(live_sdr, Capability::DisplaySdr);
        assert_eq!(
            live_capability_from_outputs(cap, Some(100), &[]),
            Capability::NoDxgiOutput
        );

        // 2. Active HDR10 chain on same monitor after live drop to DisplaySdr restores G22/709
        //    instead of re-applying stale STARTUP PQ.
        let mut calls = Vec::new();
        let (v_drop, est_drop) = chain_after(
            live_sdr,
            ChainVerdict::Active,
            false,
            DXGI_FORMAT_R10G10B10A2_UNORM,
            |cs| {
                calls.push(cs);
                true
            },
        );
        assert!(est_drop);
        assert_eq!(v_drop, ChainVerdict::Pending);
        assert_eq!(calls, vec![DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709]);

        // 3. If SDR restore fails from Active (or RefusedRestoreFailed), fail closed!
        for prev in [ChainVerdict::Active, ChainVerdict::RefusedRestoreFailed] {
            let (v_fail, est_fail) = chain_after(
                live_sdr,
                prev,
                false,
                DXGI_FORMAT_R10G10B10A2_UNORM,
                |_| false,
            );
            assert!(!est_fail);
            assert_eq!(v_fail, ChainVerdict::RefusedRestoreFailed);

            let (v_fail_8, est_fail_8) = chain_after(
                live_sdr,
                prev,
                false,
                DXGI_FORMAT_R8G8B8A8_UNORM,
                |_| false,
            );
            assert!(!est_fail_8);
            assert_eq!(v_fail_8, ChainVerdict::RefusedRestoreFailed);
        }

        // 4. Never-HDR standard SDR 8-bit formats (RGBA8/BGRA8) tolerate SetColorSpace1 failure;
        //    non-SDR formats (R10G10B10A2 / FP16) require SetColorSpace1 to succeed.
        for fmt in [DXGI_FORMAT_R8G8B8A8_UNORM, super::DXGI_FORMAT_B8G8R8A8_UNORM] {
            let (v_ok, est_ok) = chain_after(Capability::DisplaySdr, ChainVerdict::Pending, false, fmt, |_| false);
            assert!(est_ok);
            assert_eq!(v_ok, ChainVerdict::Pending);
        }
        for fmt in [DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT] {
            let (v_bad, est_bad) = chain_after(Capability::DisplaySdr, ChainVerdict::Pending, false, fmt, |_| false);
            assert!(!est_bad);
            assert_eq!(v_bad, ChainVerdict::RefusedRestoreFailed);
        }
        let (v_fp16_bad, est_fp16_bad) =
            chain_after(cap, ChainVerdict::Pending, false, DXGI_FORMAT_R16G16B16A16_FLOAT, |_| false);
        assert!(!est_fp16_bad);
        assert_eq!(v_fp16_bad, ChainVerdict::RefusedRestoreFailed);
    }
}

/// Whether the swap chain is currently presenting in HDR10 (PQ / BT.2020).
pub fn hdr_active() -> bool {
    load_verdict() == ChainVerdict::Active
}

/// The paper white a `LARP_HDR_PAPER_WHITE` value gives: 150 for none or
/// one that is not a number, else the number within 80..=500.
fn env_paper_white(value: Option<&str>) -> f32 {
    value
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(150.0)
        .clamp(PAPER_WHITE_RANGE.0, PAPER_WHITE_RANGE.1)
}

/// SDR UI paper white brightness in nits on an HDR10 output: the settings'
/// `hdr_paper_white` row, else `LARP_HDR_PAPER_WHITE` (80..=500), else 150.
pub fn paper_white() -> f32 {
    static NITS: OnceLock<f32> = OnceLock::new();
    let env = || {
        *NITS.get_or_init(|| {
            let value = std::env::var("LARP_HDR_PAPER_WHITE").or_else(|_| std::env::var("DARNER_HDR_PAPER_WHITE")).ok();
            env_paper_white(value.as_deref())
        })
    };
    asked_nits(PAPER_WHITE_ASKED.load(Ordering::Relaxed)).unwrap_or_else(env)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct OutputCandidate {
    monitor: isize,
    attached: bool,
    color_space: DXGI_COLOR_SPACE_TYPE,
    min_nits: f32,
    max_nits: f32,
    max_full_nits: f32,
}

fn pick_output(target_monitor: Option<isize>, outputs: &[OutputCandidate]) -> Option<OutputCandidate> {
    match target_monitor {
        Some(mon) => outputs.iter().copied().find(|o| o.attached && o.monitor == mon),
        None => outputs.iter().copied().find(|o| o.attached),
    }
}

fn monitor_for_hwnd(hwnd: HWND) -> Option<isize> {
    if hwnd.0.is_null() {
        return None;
    }
    // SAFETY: `MonitorFromWindow` accepts any HWND and returns a valid HMONITOR or null.
    let h = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    (!h.0.is_null()).then_some(h.0 as isize)
}

fn primary_monitor() -> Option<isize> {
    // SAFETY: `MonitorFromPoint` with origin and `MONITOR_DEFAULTTOPRIMARY` queries the primary monitor.
    let h = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    (!h.0.is_null()).then_some(h.0 as isize)
}

fn enumerate_outputs() -> Vec<OutputCandidate> {
    let mut out = Vec::new();
    // SAFETY: standard DXGI1 adapter/output enumeration; bad casts or GetDesc1 errors are skipped.
    unsafe {
        let Ok(factory): windows::core::Result<IDXGIFactory1> = CreateDXGIFactory1() else {
            return out;
        };
        let mut adapter_idx = 0u32;
        loop {
            let adapter = match factory.EnumAdapters1(adapter_idx) {
                Ok(a) => a,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(_) => break,
            };
            adapter_idx = adapter_idx.wrapping_add(1);
            let mut output_idx = 0u32;
            loop {
                let output = match adapter.EnumOutputs(output_idx) {
                    Ok(o) => o,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(_) => break,
                };
                output_idx = output_idx.wrapping_add(1);
                let Ok(output6): windows::core::Result<IDXGIOutput6> = output.cast() else {
                    continue;
                };
                let Ok(desc) = output6.GetDesc1() else {
                    continue;
                };
                out.push(OutputCandidate {
                    monitor: desc.Monitor.0 as isize,
                    attached: desc.AttachedToDesktop.as_bool(),
                    color_space: desc.ColorSpace,
                    min_nits: desc.MinLuminance,
                    max_nits: desc.MaxLuminance,
                    max_full_nits: desc.MaxFullFrameLuminance,
                });
            }
        }
    }
    out
}

fn early_monitor_mismatch(startup: Option<isize>, provisional: bool, actual: Option<isize>) -> bool {
    if startup == actual {
        false
    } else {
        provisional || startup.is_some()
    }
}

/// Evaluates live DXGI output HDR capability for `actual_monitor` against the
/// immutable startup capability so same-monitor `WM_DISPLAYCHANGE` HDR toggles
/// downgrade `apply_swap_chain` to SDR without mutating `STARTUP`.
fn live_capability_from_outputs(
    startup_cap: Capability,
    actual_monitor: Option<isize>,
    outputs: &[OutputCandidate],
) -> Capability {
    let Capability::Capable(info) = startup_cap else {
        return startup_cap;
    };
    let Some(d) = pick_output(actual_monitor, outputs) else {
        return Capability::NoDxgiOutput;
    };
    if d.color_space != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
        return Capability::DisplaySdr;
    }
    Capability::Capable(info)
}

fn live_capability_for(startup_cap: Capability, actual_monitor: Option<isize>) -> Capability {
    if !hdr_enabled() || !matches!(startup_cap, Capability::Capable(_)) {
        return startup_cap;
    }
    let outputs = enumerate_outputs();
    live_capability_from_outputs(startup_cap, actual_monitor, &outputs)
}

fn startup_decision(explicit_hwnd: Option<HWND>) -> StartupDecision {
    *STARTUP.get_or_init(|| {
        if !hdr_enabled() {
            return StartupDecision {
                monitor: explicit_hwnd.and_then(monitor_for_hwnd),
                provisional: explicit_hwnd.is_none(),
                capability: Capability::Off,
            };
        }
        let (target_monitor, provisional) = match explicit_hwnd.or_else(crate::host::hdr_window) {
            Some(hwnd) => (monitor_for_hwnd(hwnd), false),
            None => (primary_monitor(), true),
        };
        let outputs = enumerate_outputs();
        let Some(d) = pick_output(target_monitor, &outputs) else {
            tracing::warn!(
                target_monitor = ?target_monitor,
                provisional,
                outputs = outputs.len(),
                "HDR: could not match target monitor to an attached DXGI output; falling back to SDR"
            );
            return StartupDecision {
                monitor: target_monitor,
                provisional,
                capability: Capability::NoDxgiOutput,
            };
        };
        tracing::info!(
            asked_by = if HDR_ASKED.load(Ordering::Relaxed) == 2 {
                "the settings (the hdr row, or LARP_HDR through it)"
            } else {
                "the variable"
            },
            monitor = format_args!("{:#x}", d.monitor),
            provisional,
            color_space = d.color_space.0,
            min_nits = d.min_nits,
            max_nits = d.max_nits,
            max_full_nits = d.max_full_nits,
            "HDR display output queried via DXGI"
        );
        if d.color_space != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
            tracing::warn!(
                monitor = format_args!("{:#x}", d.monitor),
                color_space = d.color_space.0,
                "HDR: target Windows display is not in HDR mode; falling back to SDR"
            );
            return StartupDecision {
                monitor: target_monitor.or(Some(d.monitor)),
                provisional,
                capability: Capability::DisplaySdr,
            };
        }
        let env_max = std::env::var("LARP_HDR_MAX_NITS")
            .or_else(|_| std::env::var("DARNER_HDR_MAX_NITS"))
            .ok();
        let override_max = nits_wanted(
            asked_nits(MAX_NITS_ASKED.load(Ordering::Relaxed)),
            env_max_nits(env_max.as_deref()),
        );
        let min = if d.min_nits > 0.0 && d.min_nits.is_finite() {
            d.min_nits
        } else {
            0.001
        };
        let mut max = if d.max_nits > 100.0 && d.max_nits.is_finite() {
            d.max_nits
        } else {
            1000.0
        };
        let mut max_full = if d.max_full_nits > 100.0 && d.max_full_nits.is_finite() {
            d.max_full_nits
        } else {
            max
        };
        if let Some(m) = override_max {
            max = m;
            max_full = max_full.min(m);
        }
        StartupDecision {
            monitor: target_monitor.or(Some(d.monitor)),
            provisional,
            capability: Capability::Capable([min, max, max_full]),
        }
    })
}

/// Status line for the `hdr` settings row.
pub fn status() -> String {
    status_of(STARTUP.get().map(|d| d.capability), load_verdict(), hdr_enabled()).to_owned()
}

/// Status line for HDR sub-settings (`hdr_paper_white`, `hdr_peak_nits`).
pub fn sub_status() -> String {
    sub_status_of(STARTUP.get().map(|d| d.capability), load_verdict(), hdr_enabled()).to_owned()
}

fn status_of(cap: Option<Capability>, verdict: ChainVerdict, wanted: bool) -> &'static str {
    match (cap, verdict, wanted) {
        (Some(Capability::Capable(_)), ChainVerdict::Active, true) => "HDR10 active",
        (Some(Capability::Capable(_)), ChainVerdict::Active, false) => {
            "HDR10 active (off from next start)"
        }
        (Some(Capability::NoDxgiOutput), _, _) => "SDR fallback: could not query DXGI output",
        (Some(Capability::DisplaySdr), _, _) => "SDR fallback: Windows HDR is off on target display",
        (Some(Capability::Capable(_)), ChainVerdict::NotTenBit, _) => {
            "SDR fallback: back buffer is not 10-bit"
        }
        (Some(Capability::Capable(_)), ChainVerdict::RefusedSetCs, _) => {
            "SDR fallback: SetColorSpace1(HDR10) failed"
        }
        (Some(Capability::Capable(_)), ChainVerdict::RefusedMonitorMismatch, _) => {
            "SDR fallback: swap chain monitor differs from HDR display"
        }
        (Some(Capability::Capable(_)), ChainVerdict::RefusedRestoreFailed, _) => {
            "SDR fallback: SetColorSpace1(HDR10) failed; SDR restore failed"
        }
        (Some(Capability::Capable(_)), ChainVerdict::Pending, true) => {
            "HDR10 ready (waiting for 10-bit swap chain)"
        }
        (Some(Capability::Off), _, true) => "SDR this run (HDR10 from next start)",
        (None, _, true) => "HDR10 from next start",
        _ => "",
    }
}

fn sub_status_of(cap: Option<Capability>, verdict: ChainVerdict, wanted: bool) -> &'static str {
    match (cap, verdict) {
        (Some(Capability::Capable(_)), ChainVerdict::Active) => "HDR10 active",
        (Some(Capability::NoDxgiOutput | Capability::DisplaySdr), _)
        | (
            Some(Capability::Capable(_)),
            ChainVerdict::NotTenBit
            | ChainVerdict::RefusedSetCs
            | ChainVerdict::RefusedMonitorMismatch
            | ChainVerdict::RefusedRestoreFailed,
        ) => status_of(cap, verdict, wanted),
        _ => "inactive: HDR10 is off",
    }
}

/// Raw startup display HDR luminance `[min, max, max_full_frame]` in nits when
/// HDR10 is opted in and the target Windows display is in HDR mode.
pub fn display_info() -> Option<[f32; 3]> {
    match startup_decision(None).capability {
        Capability::Capable(info) => Some(info),
        _ => None,
    }
}

fn title_display_info_for(cap: Capability, verdict: ChainVerdict) -> Option<[f32; 3]> {
    let Capability::Capable(info) = cap else {
        return None;
    };
    match verdict {
        ChainVerdict::Pending | ChainVerdict::NotTenBit | ChainVerdict::Active => Some(info),
        ChainVerdict::RefusedSetCs
        | ChainVerdict::RefusedMonitorMismatch
        | ChainVerdict::RefusedRestoreFailed => None,
    }
}

/// Title-facing display HDR luminance for `XDisplayTryEnableHdrMode`:
/// returns `None` when HDR is off, the display is incapable, or the swap chain
/// refused HDR10 / hit a startup monitor mismatch.
pub fn title_display_info() -> Option<[f32; 3]> {
    let decision = startup_decision(None);
    title_display_info_for(decision.capability, load_verdict())
}

fn non_hdr_color_space(format: DXGI_FORMAT) -> DXGI_COLOR_SPACE_TYPE {
    if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
        DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709
    } else {
        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
    }
}

fn is_standard_sdr_format(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM
    )
}

fn chain_after(
    cap: Capability,
    prev: ChainVerdict,
    monitor_mismatch: bool,
    format: DXGI_FORMAT,
    mut set_cs: impl FnMut(DXGI_COLOR_SPACE_TYPE) -> bool,
) -> (ChainVerdict, bool) {
    let fallback_cs = non_hdr_color_space(format);
    let was_hdr_or_broken = matches!(prev, ChainVerdict::Active | ChainVerdict::RefusedRestoreFailed);
    if !matches!(cap, Capability::Capable(_)) {
        let restored = set_cs(fallback_cs);
        if !restored && (was_hdr_or_broken || !is_standard_sdr_format(format)) {
            return (ChainVerdict::RefusedRestoreFailed, false);
        }
        return (ChainVerdict::Pending, true);
    }
    if monitor_mismatch {
        if set_cs(fallback_cs) {
            return (ChainVerdict::RefusedMonitorMismatch, true);
        }
        return (ChainVerdict::RefusedRestoreFailed, false);
    }
    if format == DXGI_FORMAT_R10G10B10A2_UNORM {
        let ok = set_cs(DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
            || set_cs(DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
        if ok {
            return (ChainVerdict::Active, true);
        }
        if set_cs(DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709) {
            return (ChainVerdict::RefusedSetCs, true);
        }
        return (ChainVerdict::RefusedRestoreFailed, false);
    }
    let restored = set_cs(fallback_cs);
    if !restored && (was_hdr_or_broken || !is_standard_sdr_format(format)) {
        return (ChainVerdict::RefusedRestoreFailed, false);
    }
    let next = if prev == ChainVerdict::RefusedRestoreFailed {
        ChainVerdict::NotTenBit
    } else if prev.is_refused() {
        prev
    } else {
        ChainVerdict::NotTenBit
    };
    (next, true)
}

/// Ensures per-chain HDR/SDR color-space validity before any present (including FG paths).
/// Clears `*valid` on output changes (HMONITOR move or `WM_DISPLAYCHANGE`), re-runs `apply`
/// whenever invalid, and fails closed (`false`) if `apply` cannot establish a valid state.
pub(crate) fn ensure_chain_valid(
    valid: &mut bool,
    output_changed: bool,
    apply: impl FnOnce() -> bool,
) -> bool {
    if output_changed {
        *valid = false;
    }
    if !*valid {
        *valid = apply();
    }
    *valid
}

/// Configures the swap chain color space at creation or after a successful
/// `ResizeBuffers`. Returns `false` if HDR was refused or exited and the
/// explicit SDR/linear color-space restore also failed (fail closed).
pub(crate) fn apply_swap_chain(swap_chain: &IDXGISwapChain3, hwnd: HWND, format: DXGI_FORMAT) -> bool {
    let decision = startup_decision(Some(hwnd));
    let actual_monitor = monitor_for_hwnd(hwnd);
    let mismatch = matches!(decision.capability, Capability::Capable(_))
        && early_monitor_mismatch(decision.monitor, decision.provisional, actual_monitor);
    let live_cap = if mismatch {
        decision.capability
    } else {
        live_capability_for(decision.capability, actual_monitor)
    };
    let prev = load_verdict();
    let (next, established) = chain_after(live_cap, prev, mismatch, format, |cs| {
        // SAFETY: live swap chain at creation or immediately after successful ResizeBuffers.
        unsafe { swap_chain.SetColorSpace1(cs) }.is_ok()
    });
    store_verdict(next);
    if matches!(decision.capability, Capability::Capable(_))
        && !mismatch
        && !matches!(live_cap, Capability::Capable(_))
    {
        tracing::warn!(
            monitor = ?actual_monitor,
            live_capability = ?live_cap,
            "swap chain: Windows HDR is no longer active on target display; falling back to SDR"
        );
    }
    match next {
        ChainVerdict::Active => {
            tracing::info!("swap chain: HDR10 (DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020) active");
        }
        ChainVerdict::RefusedSetCs => {
            tracing::warn!("swap chain: SetColorSpace1(HDR10) failed after retry; restored G22/709 SDR");
        }
        ChainVerdict::RefusedMonitorMismatch => {
            tracing::warn!(
                startup_monitor = ?decision.monitor,
                actual_monitor = ?actual_monitor,
                provisional = decision.provisional,
                "swap chain: target monitor differs from startup HDR monitor; failing closed to SDR"
            );
        }
        ChainVerdict::RefusedRestoreFailed => {
            tracing::error!(
                format = format.0,
                "swap chain: SetColorSpace1 failed and SDR/linear restore could not be established; stopping present"
            );
        }
        ChainVerdict::NotTenBit if format == DXGI_FORMAT_R16G16B16A16_FLOAT => {
            tracing::info!("swap chain: FP16 linear scRGB (DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)");
        }
        _ => {}
    }
    established
}
