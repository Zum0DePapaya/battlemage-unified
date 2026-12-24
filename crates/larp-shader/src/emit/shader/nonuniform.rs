//! Track B (`!is_intel()`): AMD RDNA 2 heap non-uniform resource index fix.
//! Adapted from ka1qux/clancy-larp d2050385 via VGLALALA/vodka-rdna `b97d1a9`.
//!
//! Hard-gated to verified native Windows AMD RDNA 2 (`!host_is_intel()`) AND
//! exact program `3e28ebd6128bd351` only — no environment override can bypass
//! the vendor/generation/program gate. Applied BEFORE first-lane scalarization
//! (`waveReadLaneFirst`) so dynamic per-lane indices survive, while constants
//! and already per-lane indices are preserved verbatim.

use super::super::{bitcode::V, by_hash, lower};

pub(super) const RDNA2_PROGRAM: u64 = 0x3e28_ebd6_128b_d351;

/// Hard gate: `true` strictly on verified native Windows AMD RDNA 2 (`!intel`)
/// for program `3e28ebd6128bd351`.
pub(super) fn applies(hash: u64, amd_rdna2: bool, intel: bool) -> bool {
    amd_rdna2 && !intel && hash == RDNA2_PROGRAM
}

/// Decides whether `Shader::heap_handle` marks `index` as `NonUniformResourceIndex`.
pub(super) fn for_index(index: V, per_lane: bool) -> bool {
    for_index_with(
        index,
        per_lane,
        by_hash::current_hash(),
        lower::host_amd_rdna2(),
        lower::host_is_intel(),
    )
}

pub(super) fn for_index_with(
    index: V,
    per_lane: bool,
    hash: u64,
    amd_rdna2: bool,
    intel: bool,
) -> bool {
    if per_lane || matches!(index, V::Const(_)) {
        return per_lane;
    }
    applies(hash, amd_rdna2, intel)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTHER: u64 = 0x3e7c_51f5_a390_d0f0;

    #[test]
    fn constant_indices_and_explicit_lane_flags_are_preserved() {
        assert!(!for_index_with(V::Const(0), false, RDNA2_PROGRAM, true, false));
        assert!(for_index_with(V::Const(0), true, RDNA2_PROGRAM, true, false));
        assert!(for_index_with(V::Const(0), true, OTHER, false, true));
        assert!(for_index_with(V::Inst(0), true, OTHER, false, false));
        assert!(for_index_with(V::Inst(0), true, RDNA2_PROGRAM, false, true));
    }

    #[test]
    fn hard_gate_requires_verified_amd_rdna2_not_intel_and_exact_program() {
        // Positive: verified AMD RDNA 2, not Intel, exact program, dynamic index.
        assert!(applies(RDNA2_PROGRAM, true, false));
        assert!(for_index_with(V::Inst(7), false, RDNA2_PROGRAM, true, false));

        // Negative: Intel (even if amd_rdna2 were erroneously true).
        assert!(!applies(RDNA2_PROGRAM, false, true));
        assert!(!applies(RDNA2_PROGRAM, true, true));
        assert!(!for_index_with(V::Inst(7), false, RDNA2_PROGRAM, true, true));

        // Negative: NVIDIA / RDNA 3 / RDNA 4 / Wine / unknown (`amd_rdna2 == false`).
        assert!(!applies(RDNA2_PROGRAM, false, false));
        assert!(!for_index_with(V::Inst(7), false, RDNA2_PROGRAM, false, false));

        // Negative: any other program hash, including 0.
        for h in [0, OTHER, 0xdd24_ff46_af3a_e6ee, 0x52a8_6f2c_41d1_882b] {
            assert!(!applies(h, true, false), "hash {h:#018x} must not match");
            assert!(!for_index_with(V::Inst(7), false, h, true, false));
        }
    }
}
