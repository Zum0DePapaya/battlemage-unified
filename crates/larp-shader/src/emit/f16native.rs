//! Track B (`!is_intel()`): bit-exact short f32-to-f16 narrowing for NVIDIA and
//! AMD hosts (`(host_nvidia() || host_amd()) && !host_is_intel()`).
//!
//! Adapted from VGLALALA/vodka-rdna `b97d1a9`, with Intel completely excluded
//! (Intel keeps its `INTEL_NATIVE_F16` `!rtz` single `fptrunc` and
//! `INTEL_EXACT_F16` paths byte-for-byte unchanged) and with `a_den = UMin(a,
//! 0x3880_0000)` so the scaled `fptoui` operand stays finite and in `[0, 1024]`
//! even on unused (`!small`) paths.
//!
//! Uses only SM 6.6 operations whose results D3D fixes exactly: integer
//! arithmetic, bit casts, `Round_ne` / `Round_z` to an integer, and `fptoui` of
//! a non-negative float in `[0.0, 1024.0]`.

/// Whether the Track B short f32-to-f16 narrowing path is active for a host:
/// positive NVIDIA or AMD vendor identity, with Intel strictly excluded.
/// Unknown hosts, WARP, and Intel (native Windows or Wine) stay on their
/// existing paths.
pub(crate) fn use_short_form(nvidia: bool, amd: bool, intel: bool) -> bool {
    (nvidia || amd) && !intel
}

/// Producing 16-bit float operations whose f32 result is mathematically
/// guaranteed to already be an exact binary16 value (or an infinity or NaN)
/// when `v.omod == 0` (no output scaling modifier).
///
/// Arbitrary FP32 inputs (`v_cvt_f16_f32`, `v_cvt_pkrtz_f16_f32`, `d16` loads,
/// interpolation, arithmetic) are intentionally excluded and always round.
pub(crate) const EXACT_KINDS: &[&str] = &[
    "v_max_f16",
    "v_min_f16",
    "v_max3_f16",
    "v_min3_f16",
    "v_med3_f16",
    "v_trunc_f16",
    "v_floor_f16",
    "v_ceil_f16",
    "v_rndne_f16",
    "v_pk_max_f16",
    "v_pk_min_f16",
];

/// CPU models of the emitted sequences, operation for operation as
/// `Lower::f16_bits` (emulated fallback) and `Lower::f16_short` emit them
/// (u32 wrapping arithmetic; shifts by the low 5 bits).
#[cfg(test)]
pub(crate) mod model {
    pub fn emulated(x: u32, rtz: bool) -> u32 {
        let t = x >> 16;
        let sign = t & 0x8000;
        let a = x & 0x7FFF_FFFF;
        let rebased = a.wrapping_sub(0x3800_0000);
        let normal = if rtz {
            rebased >> 13
        } else {
            let lsb = (rebased >> 13) & 1;
            let up = rebased.wrapping_add(0xFFF).wrapping_add(lsb);
            up >> 13
        };
        let (inf, big) = (0x7C00, if rtz { 0x7BFF } else { 0x7C00 });
        let normal = if normal >= inf { big } else { normal };
        let normal = if a == 0x7F80_0000 { inf } else { normal };
        let e = a >> 23;
        let s = 126u32.wrapping_sub(e);
        let s = if s > 31 { 31 } else { s };
        let mant = (a & 0x7F_FFFF) | 0x80_0000;
        let mant = if e == 0 { 0 } else { mant };
        let q = mant.wrapping_shr(s);
        let den = if rtz {
            q
        } else {
            let s1 = s.wrapping_sub(1);
            let half = mant.wrapping_shr(s1) & 1;
            let below = 1u32.wrapping_shl(s1).wrapping_sub(1);
            let rest = u32::from(mant & below != 0);
            let lsb = q & 1;
            let tie = rest | lsb;
            let up = half & tie;
            q.wrapping_add(up)
        };
        let small = a < 0x3880_0000;
        let r = if small { den } else { normal };
        let is_nan = a > 0x7F80_0000;
        let nan = ((a >> 13) & 0x3FF) | 0x7E00;
        let r = if is_nan { nan } else { r };
        r | sign
    }

    /// Returns `(half_bits, fptoui_input)` so tests can also assert the scaled
    /// `fptoui` operand stays finite and in `[0.0, 1024.0]` for every `x`.
    pub fn short_with_scaled(x: u32, rtz: bool, exact: bool) -> (u32, f32) {
        let t = x >> 16;
        let sign = t & 0x8000;
        let a = x & 0x7FFF_FFFF;
        let rebased = a.wrapping_sub(0x3800_0000);
        let normal = if exact || rtz {
            rebased >> 13
        } else {
            let lsb = (rebased >> 13) & 1;
            let up = rebased.wrapping_add(0xFFF).wrapping_add(lsb);
            up >> 13
        };
        let inf = 0x7C00;
        let over = normal >= inf;
        let normal = if rtz && !exact {
            let big = if over { 0x7BFF } else { normal };
            if a == 0x7F80_0000 { inf } else { big }
        } else if over {
            inf
        } else {
            normal
        };
        let a_den = a.min(0x3880_0000);
        let f = f32::from_bits(a_den.wrapping_add(0x0C00_0000));
        let f = if exact {
            f
        } else if rtz {
            f.trunc()
        } else {
            f.round_ties_even()
        };
        debug_assert!(f.is_finite() && (0.0..=1024.0).contains(&f));
        let den = f as u32;
        let small = a < 0x3880_0000;
        let r = if small { den } else { normal };
        let is_nan = a > 0x7F80_0000;
        let nan = ((a >> 13) & 0x3FF) | 0x7E00;
        let r = if is_nan { nan } else { r };
        (r | sign, f)
    }

    pub fn short(x: u32, rtz: bool, exact: bool) -> u32 {
        short_with_scaled(x, rtz, exact).0
    }
}

#[cfg(test)]
mod tests {
    use super::model::{emulated, short, short_with_scaled};
    use super::use_short_form;

    #[test]
    fn short_form_gate_requires_nv_or_amd_and_excludes_intel() {
        assert!(use_short_form(true, false, false));
        assert!(use_short_form(false, true, false));
        assert!(use_short_form(true, true, false));
        assert!(!use_short_form(false, false, false));
        assert!(!use_short_form(false, false, true));
        assert!(!use_short_form(true, false, true));
        assert!(!use_short_form(false, true, true));
        assert!(!use_short_form(true, true, true));
    }

    /// The f32 of half `h`, exactly, built in f64 (independent of both forms).
    fn widen(h: u32) -> u32 {
        let sign = (h & 0x8000) << 16;
        let e = (h >> 10) & 0x1F;
        let m = h & 0x3FF;
        if e == 0x1F {
            return sign | 0x7F80_0000 | m << 13;
        }
        let v = if e == 0 {
            f64::from(m) * 2f64.powi(-24)
        } else {
            f64::from(m + 1024) * 2f64.powi(e as i32 - 25)
        };
        (v as f32).to_bits() | sign
    }

    /// IEEE binary16 of the f32 `x`, from its exact value in f64: to nearest
    /// even, or toward zero (`rtz`: an overflow gives the largest half). As the
    /// console narrows: an f32 denormal reads as zero; a NaN keeps the top of
    /// its payload, quieted.
    fn ieee(x: u32, rtz: bool) -> u32 {
        let sign = (x >> 16) & 0x8000;
        let a = x & 0x7FFF_FFFF;
        if a > 0x7F80_0000 {
            return sign | 0x7E00 | ((a >> 13) & 0x3FF);
        }
        if a == 0x7F80_0000 {
            return sign | 0x7C00;
        }
        if a < 0x80_0000 {
            return sign;
        }
        sign | ieee_magnitude(f64::from(f32::from_bits(a)), rtz)
    }

    /// The binary16 bits of a finite `v >= 0` (no sign), rounded once from `v`.
    fn ieee_magnitude(v: f64, rtz: bool) -> u32 {
        if v.is_infinite() {
            return 0x7C00;
        }
        let round = |q: f64| if rtz { q.trunc() } else { q.round_ties_even() };
        if v < 2f64.powi(-14) {
            return round(v * 2f64.powi(24)) as u32;
        }
        let mut e = v.log2().floor() as i32;
        if 2f64.powi(e) > v {
            e -= 1;
        }
        let mut m = round(v / 2f64.powi(e - 10)) as u32;
        if m == 2048 {
            m = 1024;
            e += 1;
        }
        if e > 15 {
            return if rtz { 0x7BFF } else { 0x7C00 };
        }
        ((e + 15) as u32) << 10 | (m - 1024)
    }

    /// Every half, widened, narrows back to itself in every form; NaNs as the console's.
    #[test]
    fn every_half_round_trips_in_every_form() {
        for h in 0..=0xFFFFu32 {
            let x = widen(h);
            let nan = (h & 0x7FFF) > 0x7C00;
            let want = if nan { (h & 0x8000) | 0x7E00 | (h & 0x3FF) } else { h };
            for rtz in [false, true] {
                assert_eq!(ieee(x, rtz), want, "reference h={h:#06x} rtz={rtz}");
                assert_eq!(emulated(x, rtz), want, "emulation h={h:#06x} rtz={rtz}");
                assert_eq!(short(x, rtz, false), want, "short h={h:#06x} rtz={rtz}");
                assert_eq!(short(x, rtz, true), want, "short exact h={h:#06x} rtz={rtz}");
            }
        }
    }

    /// A fixed sample of f32 bit patterns: every top 19 bits (sign, exponent,
    /// top 10 mantissa bits) with the low 13 bits at the rounding edges and
    /// two pseudo-random values.
    fn sample() -> impl Iterator<Item = u32> {
        const LOW: [u32; 12] = [
            0, 1, 0x7FF, 0x800, 0x801, 0xFFE, 0xFFF, 0x1000, 0x1001, 0x17FF, 0x1800, 0x1FFF,
        ];
        let mut seed = 0x9E37_79B9u32;
        (0..1u32 << 19).flat_map(move |hi| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let r = seed >> 19;
            LOW.iter().copied().chain([r, r ^ 0x1555]).map(move |lo| hi << 13 | lo)
        })
    }

    /// The emulation is IEEE (to nearest even and toward zero) and the short
    /// form is the emulation, bit for bit, on the sample.
    #[test]
    fn sampled_f32_short_form_is_the_emulation_is_ieee() {
        for x in sample() {
            for rtz in [false, true] {
                let e = emulated(x, rtz);
                assert_eq!(e, ieee(x, rtz), "emulation vs IEEE x={x:#010x} rtz={rtz}");
                let (s, scaled) = short_with_scaled(x, rtz, false);
                assert!(
                    scaled.is_finite() && (0.0..=1024.0).contains(&scaled),
                    "scaled fptoui input must stay defined on unused paths: x={x:#010x} scaled={scaled}"
                );
                assert_eq!(s, e, "short vs emulation x={x:#010x} rtz={rtz}");
            }
        }
    }

    /// The exact form equals the emulation on every NaN payload (sampled) and infinity,
    /// and its scaled `fptoui` input stays finite (`1024.0`) even on the unused denormal arm.
    #[test]
    fn exact_form_on_nans_and_infinities() {
        for m in (1..0x80_0000u32)
            .step_by(7)
            .chain([0x40_0000, 0x7F_FFFF, 0x1FFF, 0x2000])
        {
            for s in [0, 0x8000_0000] {
                let x = s | 0x7F80_0000 | m;
                for rtz in [false, true] {
                    let (got, scaled) = short_with_scaled(x, rtz, true);
                    assert_eq!(scaled, 1024.0, "NaN must clamp fptoui operand to 1024.0");
                    assert_eq!(got, emulated(x, rtz), "x={x:#010x} rtz={rtz}");
                }
            }
        }
        for x in [0x7F80_0000u32, 0xFF80_0000, 0x7400_0000, 0xF400_0000, 0x4F00_0000] {
            for rtz in [false, true] {
                let (got, scaled) = short_with_scaled(x, rtz, false);
                assert_eq!(scaled, 1024.0, "large/Inf must clamp fptoui operand to 1024.0");
                assert_eq!(got, emulated(x, rtz));
            }
        }
    }

    /// Per producing operation: f32 results made as the lowering makes them
    /// (from halves, in f32), narrowed by both forms; the IEEE half operation
    /// on the exact values for sums, differences and products.
    #[test]
    fn per_operation_kind_sampled() {
        let f = |h: u32| f32::from_bits(widen(h));
        let mut seed = 0x1234_5678u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 16
        };
        for _ in 0..400_000 {
            let (ha, hb, hc) = (next(), next(), next());
            let (a, b, c) = (f(ha), f(hb), f(hc));
            let nan_in = [ha, hb, hc].iter().any(|h| (h & 0x7FFF) > 0x7C00);
            let rounded: [(&str, f32); 7] = [
                ("v_add_f16", a + b),
                ("v_sub_f16", a - b),
                ("v_mul_f16", a * b),
                ("v_fma_f16", a.mul_add(b, c)),
                ("v_mad_f16", a * b + c),
                ("v_rcp_f16", 1.0 / a),
                ("v_sqrt_f16", a.abs().sqrt()),
            ];
            for (kind, r) in rounded {
                let x = r.to_bits();
                for rtz in [false, true] {
                    assert_eq!(
                        short(x, rtz, false),
                        emulated(x, rtz),
                        "{kind} x={x:#010x} rtz={rtz}"
                    );
                }
                if !nan_in && matches!(kind, "v_add_f16" | "v_sub_f16" | "v_mul_f16") {
                    let (a, b) = (f64::from(a), f64::from(b));
                    let exact = match kind {
                        "v_add_f16" => a + b,
                        "v_sub_f16" => a - b,
                        _ => a * b,
                    };
                    if !exact.is_nan() {
                        let s = if exact.is_sign_negative() { 0x8000 } else { 0 };
                        let want = s | ieee_magnitude(exact.abs(), false);
                        assert_eq!(short(x, false, false), want, "{kind} IEEE x={x:#010x}");
                    }
                }
            }
            let exact_kinds: [(&str, f32); 7] = [
                ("v_max_f16", a.max(b)),
                ("v_min_f16", a.min(b)),
                ("v_med3_f16", a.max(b).min(a.min(b).max(c))),
                ("v_trunc_f16", a.trunc()),
                ("v_floor_f16", a.floor()),
                ("v_ceil_f16", a.ceil()),
                ("v_rndne_f16", a.round_ties_even()),
            ];
            for (kind, r) in exact_kinds {
                let x = r.to_bits();
                for rtz in [false, true] {
                    let e = emulated(x, rtz);
                    assert_eq!(short(x, rtz, true), e, "{kind} exact x={x:#010x} rtz={rtz}");
                    assert_eq!(short(x, rtz, false), e, "{kind} x={x:#010x} rtz={rtz}");
                }
            }
            let any = next() << 16 | next();
            for rtz in [false, true] {
                assert_eq!(
                    short(any, rtz, false),
                    emulated(any, rtz),
                    "any x={any:#010x} rtz={rtz}"
                );
            }
        }
    }

    /// Every f32 bit pattern, both roundings: `cargo test --release -p larp-shader
    /// -- --ignored f16_every_f32`.
    #[test]
    #[ignore = "2^32 inputs; run with --release"]
    fn f16_every_f32() {
        for x in 0..=u32::MAX {
            for rtz in [false, true] {
                assert_eq!(short(x, rtz, false), emulated(x, rtz), "x={x:#010x} rtz={rtz}");
            }
        }
    }
}
