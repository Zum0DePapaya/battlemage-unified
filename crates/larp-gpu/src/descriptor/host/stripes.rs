//! LARP_DESCRIPTOR_STRIPES selects the mapping once per heap. Native Windows
//! Intel Arc B580 (`0xe20b`) and B570 (`0xe20c`) default to mode 1 (at most
//! 1024 hashed stripes, 64 KiB max per large heap); every other host keeps the
//! original 64 low-bit locks (mode 0). Mode 2 hashes into at most 16384
//! cache-line-sized locks (1 MiB per large heap).

/// Selects the descriptor stripe mode for a new `HostHeap`.
///
/// Explicit `LARP_DESCRIPTOR_STRIPES` values that parse as `u8` always win
/// (including `"0"`). Otherwise native Windows Intel Arc B580 (`0xe20b`) and
/// B570 (`0xe20c`) default to mode `1`; every other host (NVIDIA, AMD,
/// Alchemist, Intel UMA, unknown device ID `0`, and Wine) stays at mode `0`.
pub(super) fn default_stripes_mode(
    env_override: Option<&str>,
    on_wine: bool,
    is_intel: bool,
    device_id: u32,
) -> u8 {
    if let Some(mode) = env_override.and_then(|v| v.parse::<u8>().ok()) {
        return mode;
    }
    if !on_wine && is_intel && matches!(device_id, 0xe20b | 0xe20c) {
        1
    } else {
        0
    }
}

// Adapted from Darner 710852a (descriptor/host.rs), based on ReVIctory
// 74ff043. The mapping is fixed for each heap's entire lifetime. Every
// reader, writer, eviction check and try-lock must choose the same stripe.
pub(super) struct Stripes {
    bits: u32,
    hash: bool,
}
impl Stripes {
    pub(super) fn new(count: usize, mode: u8) -> Self {
        let cap = match mode {
            1 => 10,
            2 => 14,
            _ => 6,
        };
        let bits = count
            .min(1 << cap)
            .next_power_of_two()
            .trailing_zeros()
            .clamp(6, cap);
        Self {
            bits,
            hash: cap != 6,
        }
    }
    pub(super) fn len(&self) -> usize {
        1usize << self.bits
    }
    #[inline]
    pub(super) fn at(&self, index: u32) -> usize {
        if self.hash {
            (index.wrapping_mul(0x9e37_79b1) >> (32 - self.bits)) as usize
        } else {
            index as usize & 63
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn descriptor_stripes_are_bounded_and_spread_regular_strides() {
        for size in [0, 1, 63, 128, 4096, 1000000, u32::MAX as usize] {
            for mode in [0, 1, 2] {
                let map = Stripes::new(size, mode);
                assert!((64..=16384).contains(&map.len()));
                for i in 0..10000 {
                    assert!(map.at(i) < map.len());
                }
                if mode == 0 {
                    assert_eq!(map.at(128), 0);
                }
            }
        }
        let m = Stripes::new(1 << 20, 2);
        assert!(
            (0..256)
                .map(|i| m.at(i * 64))
                .collect::<std::collections::HashSet<_>>()
                .len()
                > 200
        );
    }

    #[test]
    fn default_stripes_mode_gates_strictly_to_native_b580_and_honors_overrides() {
        // Native Windows Intel Arc B580 (0xe20b) and B570 (0xe20c) default to mode 1 (1024 hashed stripes).
        assert_eq!(default_stripes_mode(None, false, true, 0xe20b), 1);
        assert_eq!(default_stripes_mode(None, false, true, 0xe20c), 1);

        // Non-B580/B570 hosts and Wine stay on mode 0 (64 low-bit stripes).
        for (label, on_wine, is_intel, dev) in [
            ("NVIDIA RTX 5060", false, false, 0x2d04),
            ("AMD RDNA 3", false, false, 0x744c),
            ("Intel Alchemist A770", false, true, 0x56a0),
            ("Intel Xe-LPG UMA", false, true, 0x7d55),
            ("Intel B390 Xe3 UMA", false, true, 0xb080),
            ("Intel 130V Lunar Lake UMA", false, true, 0x64a0),
            ("Intel unknown device id", false, true, 0),
            ("Intel B580 on Wine", true, true, 0xe20b),
            ("Intel B570 on Wine", true, true, 0xe20c),
            ("non-Intel 0xe20b", false, false, 0xe20b),
            ("non-Intel 0xe20c", false, false, 0xe20c),
        ] {
            assert_eq!(
                default_stripes_mode(None, on_wine, is_intel, dev),
                0,
                "{label} must keep default mode 0"
            );
        }

        // Explicit env overrides win everywhere, including "0" on B580/B570.
        assert_eq!(default_stripes_mode(Some("0"), false, true, 0xe20b), 0);
        assert_eq!(default_stripes_mode(Some("0"), false, true, 0xe20c), 0);
        assert_eq!(default_stripes_mode(Some("1"), false, false, 0x2d04), 1);
        assert_eq!(default_stripes_mode(Some("2"), false, true, 0xe20b), 2);
        assert_eq!(default_stripes_mode(Some("2"), false, true, 0xe20c), 2);
        assert_eq!(default_stripes_mode(Some("2"), true, true, 0xe20b), 2);

        // Unparseable env values fall back to the host default.
        assert_eq!(default_stripes_mode(Some("invalid"), false, true, 0xe20b), 1);
        assert_eq!(default_stripes_mode(Some("invalid"), false, true, 0xe20c), 1);
        assert_eq!(default_stripes_mode(Some("invalid"), false, false, 0x2d04), 0);
    }

    #[test]
    fn default_and_unknown_modes_keep_the_original_mapping() {
        for mode in [0, 3, 255] {
            let m = Stripes::new(1_000_000, mode);
            assert_eq!(m.len(), 64);
            for i in [0, 1, 63, 64, 999_999, u32::MAX] {
                assert_eq!(m.at(i), i as usize & 63);
            }
        }
        assert_eq!(Stripes::new(1_000_000, 1).len(), 1024);
        assert_eq!(Stripes::new(1_000_000, 2).len(), 16384);
    }
}
