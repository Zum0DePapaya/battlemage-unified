//! The console's integer dot products of four signed bytes,
//! `v_dot4_i32_i8` (VOP3P) and `v_dot4c_i32_i8` (VOP2), as byte extracts and
//! float multiply-adds: the host has no such instruction either.
//!
//! The four products and their sum are exact in `f32` (a byte product is at
//! most 2^14 and the sum of four at most 2^16), and the card runs the float
//! form at full rate where 32-bit integer multiplies run at a quarter (the
//! integer form took 1.7x as long in a benchmark on an RX 5600 XT, the fork
//! `rdna1`). The AMD driver's own `dot4add_i8packed` lowering is no way out:
//! it gives wrong sums for constant weights (their bytes lose the sign;
//! gfx1010).

use super::super::bitcode::{Bin, Cast, V};
use super::{Lower, Why};
use crate::gfx10::{Fields, Operand};
use crate::ir::{Inst, Reg};

impl<'a> Lower<'a> {
    /// The four signed byte products of src0 and src1 added to src2 (VOP3P)
    /// or to the destination (the VOP2 `c` form), wrapping at 32 bits.
    pub(super) fn dot4_i8(&mut self, inst: &Inst) -> Result<V, Why> {
        let Fields::Valu(v) = &inst.fields else {
            unreachable!()
        };
        if v.clamp || v.neg != 0 || v.neg_hi != 0 || v.omod != 0 || v.abs != 0 || v.sdwa.is_some() {
            return Err("modifiers on an integer dot product");
        }
        let c = self.cur;
        let (a, b, acc) = if inst.name() == "v_dot4_i32_i8" {
            // op_sel / op_sel_hi pick each 16-bit half of a source, as for
            // the other packed instructions.
            let mut ab = [None; 2];
            for (k, x) in ab.iter_mut().enumerate() {
                let lo = self.packed_src(inst, k, false, false)?;
                let hi = self.packed_src(inst, k, true, false)?;
                let k16 = self.s.m.i32(16);
                let hi = self.s.m.bin(c, Bin::Shl, hi, k16);
                *x = Some(self.s.m.bin(c, Bin::Or, lo, hi));
            }
            let [Some(a), Some(b)] = ab else {
                unreachable!()
            };
            (a, b, self.src(inst, 2)?)
        } else {
            let Some(Operand::Vector { reg, .. }) = v.dst else {
                return Err("an accumulator");
            };
            let acc = inst.read(Reg::V(reg)).ok_or("an accumulator")?;
            let acc = self.i32_of(acc)?;
            (self.src(inst, 0)?, self.src(inst, 1)?, acc)
        };
        // The four products and their sum in floats: a byte product is at most
        // 2^14 and the sum of four at most 2^16 (both exact in a float).
        let k24 = self.s.m.i32(24);
        let f32t = self.s.t.f32;
        let mut sum: Option<V> = None;
        for i in 0..4u32 {
            let byte = |l: &mut Self, x: V| {
                let up = l.s.m.i32(24 - 8 * i);
                let t = l.s.m.bin(c, Bin::Shl, x, up);
                let s = l.s.m.bin(c, Bin::AShr, t, k24);
                l.s.m.cast(c, Cast::SiToFp, s, f32t)
            };
            let (x, y) = (byte(self, a), byte(self, b));
            sum = Some(match sum {
                None => self.s.m.bin(c, Bin::Mul, x, y),
                Some(s) => self.fmad(x, y, s),
            });
        }
        let sum = self
            .s
            .m
            .cast(c, Cast::FpToSi, sum.expect("four products"), self.s.t.i32);
        Ok(self.s.m.bin(c, Bin::Add, acc, sum))
    }
}

#[cfg(test)]
mod tests {
    use crate::emit::lower::{self, Parts};
    use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
    use crate::{io, ir, resource, structure};

    fn lower_dot_cs(body: &[u32]) -> Result<Vec<u8>, crate::ShaderError> {
        let mut words = vec![
            0xBE80_0380u32 | (5 << 16), // s_mov_b32 s5, 0
            (0x3Du32 << 26) | (0x02 << 18) | (8 << 6) | (4 >> 1),
            (125u32 << 25), // s_load_dwordx4 s[8:11], s[4:5], 0
            0x7E02_0200, // v_mov_b32 v1, s0
            0x7E04_0201, // v_mov_b32 v2, s1
            0x7E06_0202, // v_mov_b32 v3, s2
        ];
        words.extend_from_slice(body);
        words.extend_from_slice(&[
            (0x38u32 << 26) | (0x1Cu32 << 18), // buffer_store_dword v0, off, s[8:11], 0
            (128u32 << 24) | ((8u32 >> 2) << 16),
            0xBF81_0000, // s_endpgm
        ]);
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 4,
            layout: vec![
                RootParam {
                    root: RootType::Constants,
                    table_offset_dwords: 0,
                    sgprs: 3,
                    base_register: 0,
                    user_data: 0,
                    slot: 0,
                },
                RootParam {
                    root: RootType::Table,
                    table_offset_dwords: 0,
                    sgprs: 1,
                    base_register: 0,
                    user_data: 4,
                    slot: 1,
                },
            ],
            used: vec![UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 4,
                slot: 1,
            }],
            io: StageIo::Cs(ComputeIo {
                rsrc2: 5 << 1,
                threads: [1, 1, 1],
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs)?;
        let st = structure::structure(&p)?;
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
        let stage_io = io::raise(&p, &native)?;
        lower::lower(&Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        })
        .map(|l| l.dxil)
    }

    #[test]
    fn dot4_lowers_unmodified_and_rejects_modifiers() {
        // v_mov_b32 v0, v3; v_dot4c_i32_i8 v0, v1, v2
        let dot4c = lower_dot_cs(&[0x7E00_0303, 0x1A00_0501]).expect("v_dot4c_i32_i8");
        assert!(!dot4c.is_empty());

        // v_dot4_i32_i8 v0, v1, v2, v3 (op_sel_hi:[1,1,1])
        let dot4 = lower_dot_cs(&[0xCC16_4000, 0x1C0E_0501]).expect("v_dot4_i32_i8");
        assert!(!dot4.is_empty());

        // op_sel / op_sel_hi swapped produces distinct DXIL from default selector
        let swapped = lower_dot_cs(&[0xCC16_5000, 0x0C0E_0501]).expect("v_dot4_i32_i8 swapped");
        assert_ne!(dot4, swapped);

        // VOP3P clamp (bit 15 in word 0) must be rejected.
        let clamped = lower_dot_cs(&[0xCC16_C000, 0x1C0E_0501]);
        assert!(clamped.is_err(), "clamped v_dot4_i32_i8 must be rejected");

        // VOP3P neg (bit 29 in word 1) must be rejected.
        let neg = lower_dot_cs(&[0xCC16_4000, 0x3C0E_0501]);
        assert!(neg.is_err(), "negated v_dot4_i32_i8 must be rejected");

        // VOP3P neg_hi (bit 8 in word 0) must be rejected.
        let neg_hi = lower_dot_cs(&[0xCC16_4100, 0x1C0E_0501]);
        assert!(neg_hi.is_err(), "neg_hi v_dot4_i32_i8 must be rejected");
    }

    #[test]
    fn dot4c_retains_old_destination_in_keep_old() {
        // Case A: guarded write to v0 followed by unguarded `v_dot4c_i32_i8 v0, v1, v2`:
        // because `v_dot4c_i32_i8` reads its old destination `v0` as an accumulator
        // (`keep_old::writes_whole` returns false for `dot`), the earlier guarded write
        // MUST keep its old-lane select!
        let words_a: &[u32] = &[
            0x7E00_0280, // v_mov_b32 v0, 0
            0x7D8A_0201, // v_cmp_ne_u32 vcc_lo, s1, v1
            0xBE8A_3C6A, // s_and_saveexec_b32 s10, vcc_lo
            0x4A00_0681, // v_add_nc_u32 v0, 1, v3 (guarded write to v0)
            0xBEFE_030A, // s_mov_b32 exec_lo, s10
            0x1A00_0501, // v_dot4c_i32_i8 v0, v1, v2 (reads old v0!)
            0x4A04_0081, // v_add_nc_u32 v2, 1, v0 (reads result)
            0xBF81_0000, // s_endpgm
        ];
        let bytes_a: Vec<u8> = words_a.iter().flat_map(|w| w.to_le_bytes()).collect();
        let pa = ir::build(&bytes_a, false, 4).expect("ir");
        let sta = structure::structure(&pa).expect("st");
        let free_a = super::super::keep_old::free_writes(&pa, &sta);
        for blk in &pa.blocks {
            for inst in &blk.insts {
                if inst.name() == "v_add_nc_u32" && inst.write(crate::ir::Reg::V(0)).is_some() {
                    for &(_, w) in &inst.writes {
                        assert!(
                            !free_a.contains(&w),
                            "guarded write feeding unguarded v_dot4c_i32_i8 accumulator must keep old value"
                        );
                    }
                }
            }
        }

        // Case B: guarded `v_dot4c_i32_i8 v0, v1, v2` whose result is read unguarded afterwards.
        let words_b: &[u32] = &[
            0x7E00_0280, // v_mov_b32 v0, 0
            0x7D8A_0201, // v_cmp_ne_u32 vcc_lo, s1, v1
            0xBE8A_3C6A, // s_and_saveexec_b32 s10, vcc_lo
            0x1A00_0501, // v_dot4c_i32_i8 v0, v1, v2 (guarded accumulator write!)
            0xBEFE_030A, // s_mov_b32 exec_lo, s10
            0x4A04_0081, // v_add_nc_u32 v2, 1, v0 (unguarded read of v0!)
            0xBF81_0000, // s_endpgm
        ];
        let bytes_b: Vec<u8> = words_b.iter().flat_map(|w| w.to_le_bytes()).collect();
        let pb = ir::build(&bytes_b, false, 4).expect("ir");
        let stb = structure::structure(&pb).expect("st");
        let free_b = super::super::keep_old::free_writes(&pb, &stb);
        for blk in &pb.blocks {
            for inst in &blk.insts {
                if inst.name() == "v_dot4c_i32_i8" {
                    for &(_, w) in &inst.writes {
                        assert!(
                            !free_b.contains(&w),
                            "guarded v_dot4c_i32_i8 read unguarded afterwards must keep old destination"
                        );
                    }
                }
            }
        }
    }
}
