//! Track B (`!is_intel()`): Windows Radeon (`amdxc64.dll`) driver branch
//! workarounds. Adapted from iceboerg00/larp-amd 5414ec2 and LeagueRaINi's
//! larp-amd #1026, via VGLALALA/vodka-rdna `b97d1a9`.
//!
//! Strictly gated to native Windows AMD (`host_amd_windows() && !host_is_intel()`):
//! Intel, NVIDIA, Wine/Proton, and unknown hosts stay on `AmdBranches::Off`
//! (0-byte DXIL delta).

use super::{Module, Op, Term, V, dominates, pred};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum AmdBranches {
    Off,
    Plain,
    Skinning,
}

impl AmdBranches {
    pub(super) fn for_shader(amd_windows: bool, intel: bool, hash: u64) -> Self {
        if !amd_windows || intel {
            return Self::Off;
        }
        match hash {
            0xdd24ff46af3ae6ee => Self::Skinning,
            // Native Windows AMD (`amdxc64.dll`) can miscompile `br i1 (xor i1 c, true)`
            // across the shadow classifier and terrain tessellation chunk-eval compute
            // permutations; rewrite genuine negated branch conditions while keeping
            // Intel, NVIDIA, Wine/Proton, and WARP untouched.
            _ => Self::Plain,
        }
    }
}

impl Module {
    /// Rewrites `br i1 (xor i1 c, true), T, F` into `br i1 c, F, T`, preserving
    /// CFG edges and PHI predecessor lists identically.
    pub(super) fn branch_on_plain_conditions(&mut self) -> bool {
        let mut changed = false;
        for b in 0..self.blocks.len() {
            let Some(Term::CondBr(mut c, mut t, mut f)) = self.blocks[b].term else {
                continue;
            };
            if t == f {
                continue;
            }
            // Unreachable blocks can contain cyclic definitions.
            for _ in 0..64 {
                let Some(inner) = self.bool_not(c) else { break };
                c = inner;
                std::mem::swap(&mut t, &mut f);
                changed = true;
            }
            self.blocks[b].term = Some(Term::CondBr(c, t, f));
        }
        changed
    }

    // Adapted from hodenbaer's #1489 (44b30536). Strictly gated to Windows AMD + 0xdd24ff46af3ae6ee.
    /// RDNA 3 can take the wrong side of a repeated count test after a record
    /// search (LeagueRaINi, larp-amd#1026, VGLALALA, vodka#1162). A record
    /// other than -1 (`u32::MAX`) proves every non-sentinel incoming edge
    /// originated on the non-empty arm of the dominating count test (`c`). Fold
    /// only the repeated identical SSA branch (`test == c`) dominated by
    /// `found`, retaining the skip edge into `join` and rejecting re-entry
    /// ambiguity (`preds[arm] == [first]`, `preds[found] == [join]`, `first != join`).
    pub(super) fn fold_ped_search(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let compare = |test: V, k: u32| {
            let V::Inst(i) = test else { return None };
            let Op::Cmp(op, a, b) = self.insts[i as usize].op else {
                return None;
            };
            if !matches!(op, pred::EQ | pred::NE) {
                return None;
            }
            let constant = Some((32, u64::from(k)));
            if self.int_k(a) == constant {
                Some((b, op == pred::EQ))
            } else if self.int_k(b) == constant {
                Some((a, op == pred::EQ))
            } else {
                None
            }
        };
        for &join in &tree.order {
            let Some(Term::CondBr(test, yes, no)) = self.blocks[join].term else {
                continue;
            };
            let Some((V::Inst(phi), equal)) = compare(test, u32::MAX) else {
                continue;
            };
            let found = if equal { no } else { yes };
            if yes == no
                || found == 0
                || tree.preds[found][..] != [join]
                || !self.blocks[join].phis.contains(&phi)
            {
                continue;
            }
            let Op::Phi(incoming) = &self.insts[phi as usize].op else {
                continue;
            };
            let missing = |v| self.int_k(v) == Some((32, u64::from(u32::MAX)));
            if !incoming.iter().any(|&(v, _)| missing(v))
                || incoming.len() != tree.preds[join].len()
                || incoming
                    .iter()
                    .any(|&(_, from)| !tree.preds[join].contains(&from))
                || tree.preds[join]
                    .iter()
                    .any(|p| !incoming.iter().any(|(_, from)| from == p))
            {
                continue;
            }
            // Every incoming edge that could supply a non-sentinel record must
            // originate on the non-empty arm of the same count test.
            let Some(mut arm) = incoming
                .iter()
                .filter_map(|&(v, from)| (!missing(v)).then_some(from))
                .reduce(|a, b| tree.common(a, b))
            else {
                continue;
            };
            while arm != 0 {
                if let [first] = tree.preds[arm][..]
                    && first != join
                    && dominates(&tree.idom, first, join)
                    && !dominates(&tree.idom, arm, join)
                    && let Some(Term::CondBr(c, t, f)) = self.blocks[first].term
                    && t != f
                    && let Some((V::Inst(_), empty)) = compare(c, 0)
                    && arm == (if empty { f } else { t })
                    && let Some((again, t, f)) =
                        tree.order.iter().find_map(|&b| match self.blocks[b].term {
                            Some(Term::CondBr(test, t, f))
                                if test == c && t != f && dominates(&tree.idom, found, b) =>
                            {
                                Some((b, t, f))
                            }
                            _ => None,
                        })
                {
                    let known = self.bool(!empty);
                    self.blocks[again].term = Some(Term::CondBr(known, t, f));
                    return true;
                }
                arm = tree.idom[arm];
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DEAD, FACTS, FOLD};
    use super::*;
    use crate::emit::bitcode::{Attr, Bin};

    /// Cut-down shape of `dd24ff46af3ae6ee`'s two record searches: `count == 0`
    /// skips the first search with sentinel `-1`, the join tests `record != -1`,
    /// and the found arm re-tests `count == 0` (or another value when
    /// `!second_on_same_test`). Returns `(module, [skip, body, work, exit])`.
    fn searches(second_on_same_test: bool) -> (Module, [usize; 4]) {
        let mut m = Module::default();
        let i32t = m.int(32);
        let tid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let tid_fn = m.function("dx.op.threadId.i32", tid_ty, Some(Attr::ReadNone), false);
        let void_ty = m.void();
        let barrier_ty = m.func_ty(void_ty, vec![i32t, i32t]);
        let barrier_fn = m.function("dx.op.barrier", barrier_ty, Some(Attr::NoUnwind), false);
        let [entry, skip, search, join, body, skip2, work, exit] =
            [(); 8].map(|_| m.new_block());
        let (op_tid, op_bar, zero, one, seven, none) = (
            m.i32(93),
            m.i32(80),
            m.i32(0),
            m.i32(1),
            m.i32(7),
            m.i32(u32::MAX),
        );
        let count = m.call(entry, tid_fn, vec![op_tid, zero]);
        let empty = m.cmp(entry, pred::EQ, count, zero);
        m.terminate(entry, Term::CondBr(empty, skip, search));
        m.terminate(skip, Term::Br(join));
        let found = m.bin(search, Bin::Add, count, one);
        m.terminate(search, Term::Br(join));
        let record = m.phi(join, i32t);
        m.set_phi(record, vec![(none, skip), (found, search)]);
        let some = m.cmp(join, pred::NE, none, record);
        m.terminate(join, Term::CondBr(some, body, exit));
        let again = if second_on_same_test {
            empty
        } else {
            m.cmp(body, pred::EQ, count, seven)
        };
        m.bin(body, Bin::Add, record, one);
        m.terminate(body, Term::CondBr(again, skip2, work));
        m.terminate(skip2, Term::Br(exit));
        m.call(work, barrier_fn, vec![op_bar, one]);
        m.terminate(work, Term::Br(exit));
        m.terminate(exit, Term::Ret);
        (m, [skip, body, work, exit])
    }

    fn optimised(second_on_same_test: bool, amd_windows: bool, intel: bool) -> (Module, [usize; 4]) {
        let (mut m, blocks) = searches(second_on_same_test);
        m.optimise_with_branches(
            FOLD | FACTS,
            AmdBranches::for_shader(amd_windows, intel, 0xdd24ff46af3ae6ee),
        );
        (m, blocks)
    }

    #[test]
    fn a_test_made_again_behind_a_not_found_join_is_folded_on_amd() {
        let (m, [skip, body, _, exit]) = optimised(true, true, false);
        let (orig, _) = searches(true);
        let Some(Term::Br(join)) = orig.blocks[skip].term else {
            unreachable!()
        };
        assert!(
            matches!(m.blocks[skip].term, Some(Term::Br(to)) if to == join),
            "the skip still joins the record search"
        );
        let reached = m.reached();
        let barriers: Vec<_> = m
            .blocks
            .iter()
            .enumerate()
            .filter(|(b, _)| reached[*b])
            .flat_map(|(b, block)| block.body.iter().map(move |&i| (b, i)))
            .filter_map(|(b, i)| match m.insts[i as usize].op {
                Op::Call(f, _) if m.funcs[f as usize].name == "dx.op.barrier" => Some(b),
                _ => None,
            })
            .collect();
        assert_eq!(barriers, [body]);
        assert!(matches!(m.blocks[body].term, Some(Term::Br(to)) if to == exit));
    }

    #[test]
    fn intel_and_nvidia_keep_the_test_made_again() {
        // NVIDIA / Wine / unknown (`amd_windows = false`)
        let (nv, [_, body, ..]) = optimised(true, false, false);
        assert!(matches!(nv.blocks[body].term, Some(Term::CondBr(..))));
        // Intel (`intel = true`), even if `amd_windows` were mistakenly true
        for amd_win in [false, true] {
            let (intel, [_, body, ..]) = optimised(true, amd_win, true);
            assert!(matches!(intel.blocks[body].term, Some(Term::CondBr(..))));
        }
    }

    #[test]
    fn a_not_found_join_without_a_test_made_again_is_left_alone() {
        let (m, [skip, body, ..]) = optimised(false, true, false);
        let (unchanged, _) = searches(false);
        assert!(matches!(
            (m.blocks[skip].term, unchanged.blocks[skip].term),
            (Some(Term::Br(a)), Some(Term::Br(b))) if a == b
        ));
        assert!(matches!(m.blocks[body].term, Some(Term::CondBr(..))));
    }

    #[test]
    fn workarounds_are_scoped_to_the_vendor_and_program() {
        use AmdBranches::{Off, Plain, Skinning};
        for (hash, expected) in [
            (0xdd24ff46af3ae6ee, Skinning),
            (0x9991e29feaa26e3e, Plain),
            (0xd4138679ab986ea5, Plain),
            (0x4a61ecb2d9d2b19e, Plain),
            (0, Plain),
        ] {
            assert_eq!(AmdBranches::for_shader(true, false, hash), expected);
            assert_eq!(AmdBranches::for_shader(false, false, hash), Off);
            assert_eq!(AmdBranches::for_shader(false, true, hash), Off);
            assert_eq!(AmdBranches::for_shader(true, true, hash), Off);
        }
    }

    #[test]
    fn plain_branch_walk_stops_after_64_negations() {
        let (mut m, _) = searches(true);
        let Some(Term::CondBr(c, t, f)) = m.term(0) else {
            unreachable!()
        };
        let yes = m.bool(true);
        let first = m.bin(0, Bin::Xor, c, yes);
        let chain = (0..64).fold(first, |v, _| m.bin(0, Bin::Xor, v, yes));
        m.blocks[0].term = Some(Term::CondBr(chain, t, f));
        assert!(m.branch_on_plain_conditions());
        assert!(matches!(m.term(0), Some(Term::CondBr(v, a, b)) if (v, a, b) == (first, t, f)));
        assert!(m.branch_on_plain_conditions());
        assert!(matches!(m.term(0), Some(Term::CondBr(v, a, b)) if (v, a, b) == (c, f, t)));
    }

    #[test]
    fn final_cleanup_normalizes_late_negations_only_for_plain_branches() {
        for mode in [AmdBranches::Plain, AmdBranches::Off] {
            let (mut m, _) = searches(true);
            let Some(Term::CondBr(c, t, f)) = m.term(0) else {
                unreachable!()
            };
            let yes = m.bool(true);
            let not = m.bin(0, Bin::Xor, c, yes);
            m.blocks[0].term = Some(Term::CondBr(not, t, f));
            m.finish_control_flow(FOLD | DEAD, mode);

            let expected = if mode == AmdBranches::Plain {
                (c, f, t)
            } else {
                (not, t, f)
            };
            assert!(matches!(m.term(0), Some(Term::CondBr(v, a, b)) if (v, a, b) == expected));
            let V::Inst(id) = not else { unreachable!() };
            assert_eq!(m.blocks[0].body.contains(&id), mode == AmdBranches::Off);
        }
    }

    #[test]
    fn classifier_exchanges_targets_and_preserves_the_loop_phi() {
        let mut m = Module::default();
        let [entry, head, end] = [(); 3].map(|_| m.new_block());
        let i1 = m.int(1);
        let cond = m.phi(head, i1);
        let yes = m.bool(true);
        m.terminate(entry, Term::Br(head));
        let not = m.bin(head, Bin::Xor, yes, cond);
        m.set_phi(cond, vec![(yes, entry), (not, head)]);
        m.terminate(head, Term::CondBr(not, head, end));
        m.terminate(end, Term::Ret);
        assert!(m.branch_on_plain_conditions());
        assert!(
            matches!(m.term(head), Some(Term::CondBr(c, t, f)) if (c, t, f) == (cond, end, head))
        );
        assert!(!m.branch_on_plain_conditions());
        let V::Inst(p) = cond else { unreachable!() };
        assert!(
            matches!(&m.insts[p as usize].op, Op::Phi(inc) if inc.as_slice() == [(yes, entry), (not, head)])
        );
    }

    #[test]
    fn an_empty_search_that_can_still_supply_a_record_keeps_the_count_test() {
        let (mut m, [skip, body, ..]) = searches(true);
        let Some(Term::Br(join)) = m.term(skip) else {
            unreachable!()
        };
        let extra = m.new_block();
        let zero = m.i32(0);
        let one = m.i32(1);
        let Op::Phi(ref mut incoming) = m.insts[m.blocks[join].phis[0] as usize].op else {
            unreachable!()
        };
        incoming.push((one, extra));
        let gate = m.cmp(skip, pred::EQ, zero, one);
        m.blocks[skip].term = Some(Term::CondBr(gate, join, extra));
        m.terminate(extra, Term::Br(join));

        let Some(Term::CondBr(before, ..)) = m.term(body) else {
            unreachable!()
        };
        assert!(!m.fold_ped_search());
        assert!(matches!(m.term(body), Some(Term::CondBr(after, ..)) if after == before));
    }

    #[test]
    fn reentry_into_nonempty_arm_is_rejected() {
        // Adding a back-edge into `search` makes `preds[search].len() == 2`,
        // rejecting re-entry ambiguity cleanly.
        let (mut m, [skip, body, ..]) = searches(true);
        let Some(Term::CondBr(_, _, search)) = m.term(0) else {
            unreachable!()
        };
        let Some(Term::Br(join)) = m.term(skip) else {
            unreachable!()
        };
        let zero = m.i32(0);
        let one = m.i32(1);
        let cond = m.cmp(search, pred::NE, zero, one);
        m.blocks[search].term = Some(Term::CondBr(cond, search, join));

        let Some(Term::CondBr(before, ..)) = m.term(body) else {
            unreachable!()
        };
        assert!(!m.fold_ped_search());
        assert!(matches!(m.term(body), Some(Term::CondBr(after, ..)) if after == before));
    }

    #[test]
    fn the_fold_preserves_exit_phis_and_join_values_used_after_the_search() {
        let (mut m, [skip, _, _, exit]) = searches(true);
        let Some(Term::Br(join)) = m.term(skip) else {
            unreachable!()
        };
        let i32t = m.int(32);
        let z = m.i32(0);
        let p = m.phi(exit, i32t);
        let tree = m.dominator_tree();
        let expected: Vec<_> = tree.preds[exit].iter().map(|&from| (z, from)).collect();
        m.set_phi(p, expected.clone());
        let record = V::Inst(m.blocks[join].phis[0]);
        let one = m.i32(1);
        let sum = m.bin(exit, Bin::Add, record, one);
        assert!(m.fold_ped_search());
        assert!(matches!(m.term(skip), Some(Term::Br(b)) if b == join));
        let V::Inst(phi) = p else { unreachable!() };
        let Op::Phi(incoming) = &m.insts[phi as usize].op else {
            unreachable!()
        };
        assert_eq!(incoming, &expected);
        let V::Inst(add) = sum else { unreachable!() };
        assert!(matches!(m.insts[add as usize].op, Op::Bin(Bin::Add, v, _) if v == record));
    }
}
