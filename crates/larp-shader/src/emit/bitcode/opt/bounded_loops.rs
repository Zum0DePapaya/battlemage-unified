//! Integer-only bounded-loop watchdog removal (`Module::strip_bounded_loop_guards`).
//!
//! Adapted from `ref-tequila` (`bounded_loops.rs`) under `ASTRA_BATCH_2_SHADERS.md`
//! Item 6.7 boundaries:
//! - Integer proofs ONLY (zero-start unit counter, bit-drain masks, constant shifts
//!   `1..=31` with pre/post-update checks, exact modular arithmetic, signed countdowns,
//!   and bounded unit-step counters with unique dominating nonzero entry for `NE`).
//! - Floating-point loop proofs are EXCLUDED completely.
//! - Rejects wave votes, multiple latches, irreducible CFGs, side-effecting report
//!   exits, and sticky-flag consumers of the watchdog counter/guard.
//! - Runs unconditionally under `FOLD | DEAD` (when `!loop_report()`, zero new env vars).

use super::{
    Bin, Cast, Effect, Module, Op, Term, Tree, V, dominates, effect, for_each_operand, pred,
    successors,
};

fn invert_int_pred(p: u8) -> Option<u8> {
    Some(match p {
        pred::EQ => pred::NE,
        pred::NE => pred::EQ,
        pred::IULT => pred::IUGE,
        pred::IUGE => pred::IULT,
        pred::IULE => pred::IUGT,
        pred::IUGT => pred::IULE,
        pred::SLT => pred::SGE,
        pred::SGE => pred::SLT,
        pred::SLE => pred::SGT,
        pred::SGT => pred::SLE,
        _ => return None,
    })
}

fn swap_int_pred(p: u8) -> Option<u8> {
    Some(match p {
        pred::EQ => pred::EQ,
        pred::NE => pred::NE,
        pred::IULT => pred::IUGT,
        pred::IUGT => pred::IULT,
        pred::IULE => pred::IUGE,
        pred::IUGE => pred::IULE,
        pred::SLT => pred::SGT,
        pred::SGT => pred::SLT,
        pred::SLE => pred::SGE,
        pred::SGE => pred::SLE,
        _ => return None,
    })
}

fn eval_i32_cmp(p: u8, lhs: u32, rhs: u32) -> bool {
    match p {
        pred::EQ => lhs == rhs,
        pred::NE => lhs != rhs,
        pred::IULT => lhs < rhs,
        pred::IULE => lhs <= rhs,
        pred::IUGT => lhs > rhs,
        pred::IUGE => lhs >= rhs,
        pred::SLT => (lhs as i32) < (rhs as i32),
        pred::SLE => (lhs as i32) <= (rhs as i32),
        pred::SGT => (lhs as i32) > (rhs as i32),
        pred::SGE => (lhs as i32) >= (rhs as i32),
        _ => true,
    }
}

struct LoopProof<'a> {
    m: &'a Module,
    tree: &'a Tree,
    header: usize,
    latch: usize,
    body: Vec<bool>,
}

struct WatchdogGuard {
    phi: u32,
    next: u32,
    guard: u32,
    limit: u32,
}

impl LoopProof<'_> {
    /// Require one incoming value per reachable predecessor, including a
    /// nonempty set of initial values and exactly one unconditional update.
    fn recurrence(&self, phi: V) -> Option<(Vec<V>, V)> {
        let Op::Phi(incoming) = self.m.defining_op(phi)? else {
            return None;
        };
        let mut edges = self.tree.preds[self.header].clone();
        let mut inits = Vec::new();
        let mut back = None;
        for &(v, from) in incoming {
            if self.tree.idom[from] == usize::MAX {
                continue;
            }
            let at = edges.iter().position(|&p| p == from)?;
            edges.swap_remove(at);
            if from == self.latch {
                back = Some(v);
            } else if self.body[from] {
                return None;
            } else {
                inits.push(v);
            }
        }
        if !edges.is_empty() || inits.is_empty() {
            return None;
        }
        Some((inits, back?))
    }

    fn k(&self, v: V) -> Option<u32> {
        let (32, x) = self.m.int_k(v)? else {
            return None;
        };
        Some(x as u32)
    }

    fn step(&self, phi: V, next: V) -> Option<u32> {
        match *self.m.defining_op(next)? {
            Op::Bin(Bin::Add, a, b) if a == phi => self.k(b),
            Op::Bin(Bin::Add, a, b) if b == phi => self.k(a),
            Op::Bin(Bin::Sub, a, b) if a == phi => Some(self.k(b)?.wrapping_neg()),
            _ => None,
        }
    }

    fn guard_limit(&self, guard: V, stay: bool) -> Option<WatchdogGuard> {
        let V::Inst(guard_id) = guard else {
            return None;
        };
        let Op::Cmp(p, a, b) = *self.m.defining_op(guard)? else {
            return None;
        };
        let (next, limit) = match (stay, p) {
            (true, pred::IULT) | (false, pred::IUGE) => (a, self.k(b)?),
            (true, pred::IUGT) | (false, pred::IULE) => (b, self.k(a)?),
            _ => return None,
        };
        let V::Inst(next_id) = next else {
            return None;
        };
        let Op::Bin(Bin::Add, x, y) = *self.m.defining_op(next)? else {
            return None;
        };
        let phi = if self.k(x) == Some(1) {
            y
        } else if self.k(y) == Some(1) {
            x
        } else {
            return None;
        };
        let V::Inst(phi_id) = phi else { return None };
        if !self.m.blocks[self.header].phis.contains(&phi_id) {
            return None;
        }
        let (init, back) = self.recurrence(phi)?;
        (limit > 0 && back == next && init.iter().all(|&v| self.k(v) == Some(0))).then_some(
            WatchdogGuard {
                phi: phi_id,
                next: next_id,
                guard: guard_id,
                limit,
            },
        )
    }

    /// Reject removing any watchdog whose counter, increment, or comparison
    /// feeds a sticky timeout flag, report store, or any user outside the latch.
    fn watchdog_isolated(&self, wg: &WatchdogGuard, latch_cond: V) -> bool {
        let latch_cond_id = match latch_cond {
            V::Inst(id) => Some(id),
            _ => None,
        };
        for &b in &self.tree.order {
            let blk = &self.m.blocks[b];
            for &id in blk.phis.iter().chain(&blk.body) {
                let mut bad = false;
                for_each_operand(&self.m.insts[id as usize].op, |v| {
                    let V::Inst(src) = v else { return };
                    if src == wg.phi && id != wg.next {
                        bad = true;
                    } else if src == wg.next && id != wg.phi && id != wg.guard {
                        bad = true;
                    } else if src == wg.guard && Some(id) != latch_cond_id {
                        bad = true;
                    }
                });
                if bad {
                    return false;
                }
            }
            if let Some(Term::CondBr(V::Inst(c), ..)) = blk.term {
                if c == wg.phi || c == wg.next {
                    return false;
                }
                if c == wg.guard && b != self.latch {
                    return false;
                }
            }
        }
        true
    }

    /// For a direct watchdog exit (`CondBr(guard, header, exit)` -> `Br(header)`),
    /// reject if `exit` contains any side effect other than `dx.op.discard`
    /// (for example, a loop-report UAV store or sticky-flag store).
    fn exit_is_pure_abort(&self, exit: usize) -> bool {
        for &id in &self.m.blocks[exit].body {
            match &self.m.insts[id as usize].op {
                Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => return false,
                Op::Call(f, args) => {
                    let func = &self.m.funcs[*f as usize];
                    if effect(func) == Effect::Writes {
                        let is_discard = func.name == "dx.op.discard"
                            && args.first().is_some_and(|&op| self.m.int_k(op) == Some((32, 82)));
                        if !is_discard {
                            return false;
                        }
                    }
                }
                _ => {}
            }
        }
        true
    }

    /// A dominating compare is insufficient if the zero arm can also enter.
    fn nonzero_on_entry(&self, n: V) -> bool {
        let mut b = self.header;
        while self.tree.idom[b] != b {
            b = self.tree.idom[b];
            let Some(Term::CondBr(c, t, f)) = self.m.blocks[b].term else {
                continue;
            };
            let Some(&Op::Cmp(p, x, y)) = self.m.defining_op(c) else {
                continue;
            };
            if !(x == n && self.k(y) == Some(0) || y == n && self.k(x) == Some(0)) {
                continue;
            }
            let dest = match p {
                pred::NE => t,
                pred::EQ => f,
                _ => continue,
            };
            if self.tree.preds[dest] == [b] && dominates(&self.tree.idom, dest, self.header) {
                return true;
            }
        }
        false
    }

    fn u32_upper_bound(&self, v: V, depth: u32) -> u32 {
        if depth == 0 {
            return u32::MAX;
        }
        if let Some(max) = self.m.known_u32_max(v, depth) {
            return max;
        }
        let V::Inst(id) = v else {
            return u32::MAX;
        };
        match &self.m.insts[id as usize].op {
            Op::Bin(Bin::And, a, b) => self
                .u32_upper_bound(*a, depth - 1)
                .min(self.u32_upper_bound(*b, depth - 1)),
            Op::Bin(Bin::LShr, a, b) => {
                if let Some((32, sh)) = self.m.int_k(*b)
                    && sh < 32
                {
                    self.u32_upper_bound(*a, depth - 1) >> sh
                } else {
                    u32::MAX
                }
            }
            Op::Bin(Bin::Add, a, b) => self
                .u32_upper_bound(*a, depth - 1)
                .saturating_add(self.u32_upper_bound(*b, depth - 1)),
            Op::Cast(Cast::ZExt, x) => {
                if let Some(from_bits) = self.m.int_bits(self.m.type_of(*x))
                    && from_bits < 32
                {
                    let src_max = ((1u64 << from_bits) - 1) as u32;
                    self.u32_upper_bound(*x, depth - 1).min(src_max)
                } else {
                    u32::MAX
                }
            }
            Op::Select(_, t, f) => self
                .u32_upper_bound(*t, depth - 1)
                .max(self.u32_upper_bound(*f, depth - 1)),
            Op::Call(f, args) if self.m.funcs[*f as usize].name == "dx.op.binary.i32" => {
                if let [op_v, a, b] = args.as_slice()
                    && self.m.int_k(*op_v) == Some((32, 40))
                {
                    self.u32_upper_bound(*a, depth - 1)
                        .min(self.u32_upper_bound(*b, depth - 1))
                } else {
                    u32::MAX
                }
            }
            Op::Call(f, _) if self.m.funcs[*f as usize].name == "dx.op.waveGetLaneIndex" => {
                // Rely strictly on a known maximum wave size (never assume 31 at Wave64
                // or when the host wave maximum is unknown).
                let mw = crate::emit::lower::host_max_wave();
                if mw > 0 && mw <= 64 {
                    mw - 1
                } else {
                    u32::MAX
                }
            }
            _ => u32::MAX,
        }
    }

    fn bool_not(&self, v: V) -> Option<V> {
        let Op::Bin(Bin::Xor, a, b) = *self.m.defining_op(v)? else {
            return None;
        };
        if self.m.int_k(b) == Some((1, 1)) {
            Some(a)
        } else if self.m.int_k(a) == Some((1, 1)) {
            Some(b)
        } else {
            None
        }
    }

    fn integer_exit(&self, p: u8, lhs: V, rhs: V, limit: u32) -> bool {
        for &id in &self.m.blocks[self.header].phis {
            let phi = V::Inst(id);
            if self.m.int_bits(self.m.type_of(phi)) != Some(32) {
                continue;
            }
            let Some((init, next)) = self.recurrence(phi) else {
                continue;
            };
            let post = lhs == next;
            if !post && lhs != phi {
                continue;
            }

            // For every possible starting mask each update clears at least
            // one set bit or shifts at least one bit out of the word.
            let nonzero = self.k(rhs) == Some(0) && matches!(p, pred::NE | pred::IUGT);
            let drain = match self.m.defining_op(next) {
                Some(&Op::Bin(Bin::And, a, b))
                    if (a == phi && self.step(phi, b) == Some(u32::MAX))
                        || (b == phi && self.step(phi, a) == Some(u32::MAX)) =>
                {
                    Some(32)
                }
                Some(&Op::Bin(Bin::LShr | Bin::Shl, a, shift)) if a == phi => self
                    .k(shift)
                    .filter(|s| (1..32).contains(s))
                    .map(|s| 32u32.div_ceil(s)),
                _ => None,
            };
            if nonzero && drain.is_some_and(|n| n - u32::from(post) < limit) {
                return true;
            }
            // n - (n >> 1) reaches 0 or 1 in at most 32 updates.
            if ((p == pred::IUGT && self.k(rhs) == Some(1))
                || (p == pred::IUGE && self.k(rhs) == Some(2)))
                && let Some(&Op::Bin(Bin::Sub, a, half)) = self.m.defining_op(next)
                && a == phi
                && matches!(self.m.defining_op(half), Some(&Op::Bin(Bin::LShr, v, s)) if v == phi && self.k(s) == Some(1))
                && 32 - u32::from(post) < limit
            {
                return true;
            }

            let Some(step) = self.step(phi, next).filter(|&s| s != 0) else {
                continue;
            };
            if let Some(bound) = self.k(rhs) {
                // Exact modular arithmetic, including signed comparisons. A
                // failed or exhausted search provides no proof.
                if init.iter().all(|&v| {
                    self.k(v).is_some_and(|start| {
                        (0..limit.min(4096)).any(|k| {
                            let x = start.wrapping_add(step.wrapping_mul(k + u32::from(post)));
                            !eval_i32_cmp(p, x, bound)
                        })
                    })
                }) {
                    return true;
                }
                // A nonnegative signed countdown cannot wrap before it exits.
                if bound == 0
                    && p == pred::SGT
                    && (step as i32) < 0
                    && init.iter().all(|&v| {
                        let hi = self.u32_upper_bound(v, 6);
                        hi <= i32::MAX as u32
                            && hi
                                .div_ceil(step.wrapping_neg())
                                .saturating_sub(u32::from(post))
                                < limit
                    })
                {
                    return true;
                }
            } else if step == 1 && post && init.iter().all(|&v| self.k(v) == Some(0)) {
                let hi = self.u32_upper_bound(rhs, 6);
                // At test k the IV is k (1-based). For NE also require a
                // single immutable, nonzero bound on every entry path.
                if (p == pred::IULT && hi <= limit)
                    || (p == pred::IULE && hi < limit)
                    || (p == pred::NE && hi <= 255 && hi <= limit && self.nonzero_on_entry(rhs))
                {
                    return true;
                }
            }
        }
        false
    }

    fn exits(&self, cond: V, stay: bool, limit: u32, depth: usize) -> bool {
        if depth == 0 {
            return false;
        }
        let sub = |v, polarity| self.exits(v, polarity, limit, depth - 1);
        match self.m.defining_op(cond) {
            Some(&Op::Bin(Bin::And, a, b)) if stay => sub(a, stay) || sub(b, stay),
            Some(&Op::Bin(Bin::Or, a, b)) if !stay => sub(a, stay) || sub(b, stay),
            Some(Op::Bin(Bin::Xor, ..)) => self.bool_not(cond).is_some_and(|v| sub(v, !stay)),
            Some(&Op::Cmp(p, a, b)) if self.m.int_bits(self.m.type_of(a)) == Some(32) => {
                let Some(p) = (if stay { Some(p) } else { invert_int_pred(p) }) else {
                    return false;
                };
                self.integer_exit(p, a, b, limit)
                    || swap_int_pred(p).is_some_and(|q| self.integer_exit(q, b, a, limit))
            }
            // Floating-point compares and wave votes are explicitly rejected.
            _ => false,
        }
    }

    fn rewrite(&self) -> Option<(Term, Option<usize>)> {
        let Term::CondBr(cond, t, f) = self.m.blocks[self.latch].term? else {
            return None;
        };
        let stay = t == self.header;
        let exit = if stay { f } else { t };
        if self.body[exit] {
            return None;
        }
        let pair = match *self.m.defining_op(cond)? {
            Op::Bin(Bin::And, a, b) if stay => Some((a, b)),
            Op::Bin(Bin::Or, a, b) if !stay => Some((a, b)),
            _ => None,
        };
        let (wg, real) = if let Some((a, b)) = pair {
            if let Some(wg) = self.guard_limit(b, stay) {
                (wg, Some(a))
            } else {
                (self.guard_limit(a, stay)?, Some(b))
            }
        } else {
            (self.guard_limit(cond, stay)?, None)
        };
        if !self.watchdog_isolated(&wg, cond) {
            return None;
        }
        if real.is_none() && !self.exit_is_pure_abort(exit) {
            return None;
        }
        // The latch may only use the unmasked condition as evidence. A
        // direct watchdog needs an independent dominating exit.
        let mut proven = real.is_some_and(|v| self.exits(v, stay, wg.limit, 5));
        let mut b = self.latch;
        while !proven && b != self.header {
            b = self.tree.idom[b];
            if let Some(Term::CondBr(v, yes, no)) = self.m.blocks[b].term
                && self.body[yes] != self.body[no]
            {
                proven = self.exits(v, self.body[yes], wg.limit, 5);
            }
        }
        if !proven {
            return None;
        }
        Some(match real {
            Some(v) => (Term::CondBr(v, t, f), None),
            None => (Term::Br(self.header), Some(exit)),
        })
    }
}

impl Module {
    /// Returns true iff removing all dominator back edges `(u -> v)` (`dominates(idom, v, u)`)
    /// leaves an acyclic graph (Hecht–Ullman reducibility criterion).
    fn is_reducible_cfg(&self, tree: &Tree) -> bool {
        let n = self.blocks.len();
        let mut color = vec![0u8; n]; // 0 = unvisited, 1 = on stack, 2 = done
        let mut stack: Vec<(usize, usize)> = Vec::new();
        for &start in &tree.order {
            if color[start] != 0 {
                continue;
            }
            color[start] = 1;
            stack.push((start, 0));
            while let Some((b, idx)) = stack.last_mut() {
                let u = *b;
                let succs = successors(self.blocks[u].term);
                if *idx < succs.len() {
                    let v = succs[*idx];
                    *idx += 1;
                    if dominates(&tree.idom, v, u) {
                        continue; // natural-loop back edge
                    }
                    match color[v] {
                        0 => {
                            color[v] = 1;
                            stack.push((v, 0));
                        }
                        1 => return false, // non-back-edge cycle => irreducible CFG
                        _ => {}
                    }
                } else {
                    color[u] = 2;
                    stack.pop();
                }
            }
        }
        true
    }

    pub(crate) fn strip_bounded_loop_guards(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        if !self.is_reducible_cfg(&tree) {
            return false;
        }
        let mut changes = Vec::new();
        for &header in &tree.order[1..] {
            let mut latches = tree.preds[header]
                .iter()
                .copied()
                .filter(|&p| dominates(&tree.idom, header, p));
            let Some(latch) = latches.next() else {
                continue;
            };
            if latches.next().is_some() {
                continue;
            }
            let mut body = vec![false; self.blocks.len()];
            body[header] = true;
            let mut work = vec![latch];
            while let Some(b) = work.pop() {
                if !std::mem::replace(&mut body[b], true) {
                    work.extend(&tree.preds[b]);
                }
            }
            let proof = LoopProof {
                m: self,
                tree: &tree,
                header,
                latch,
                body,
            };
            if let Some((term, removed)) = proof.rewrite() {
                changes.push((latch, term, removed));
            }
        }
        if changes.is_empty() {
            return false;
        }
        for (latch, term, removed) in changes {
            self.blocks[latch].term = Some(term);
            if let Some(exit) = removed {
                for &id in &self.blocks[exit].phis {
                    if let Op::Phi(edges) = &mut self.insts[id as usize].op {
                        edges.retain(|&(_, p)| p != latch);
                    }
                }
            }
        }
        let reached = self.reached();
        for (b, block) in self.blocks.iter().enumerate() {
            if reached[b] {
                for &id in &block.phis {
                    if let Op::Phi(edges) = &mut self.insts[id as usize].op {
                        edges.retain(|&(_, p)| reached[p]);
                    }
                }
            }
        }
        self.drop_dead_insts(&self.effects());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::bitcode::Attr;

    fn strip(mask: u32, enter: u8, again: u8, extra: bool, step: u32, limit: u32) -> bool {
        let mut m = Module::default();
        let [entry, pre, head, latch, done, abort] = std::array::from_fn(|_| m.new_block());
        let ty = m.int(32);
        let z = m.i32(0);
        let one = m.i32(1);
        let max = m.i32(mask);
        let step = m.i32(step);
        let cap = m.i32(limit);
        let n = m.bin(entry, Bin::And, max, max);
        let cond = m.cmp(entry, enter, n, z);
        m.terminate(entry, Term::CondBr(cond, pre, done));
        m.terminate(pre, Term::Br(head));
        let watchdog = m.phi(head, ty);
        let count = m.phi(head, ty);
        let next = m.bin(head, Bin::Add, count, step);
        let more = m.cmp(head, again, next, n);
        let end = if extra { m.new_block() } else { done };
        m.terminate(head, Term::CondBr(more, latch, end));
        let tick = m.bin(latch, Bin::Add, watchdog, one);
        let safe = m.cmp(latch, pred::IULT, tick, cap);
        m.terminate(latch, Term::CondBr(safe, head, abort));
        let mut iv = vec![(z, pre), (next, latch)];
        let mut tags = vec![(z, pre), (tick, latch)];
        if extra {
            m.terminate(end, Term::CondBr(cond, head, done));
            iv.push((next, end));
            tags.push((watchdog, end));
        }
        m.set_phi(count, iv);
        m.set_phi(watchdog, tags);
        m.terminate(done, Term::Ret);
        m.terminate(abort, Term::Ret);
        m.strip_bounded_loop_guards()
    }

    #[test]
    fn byte_loop_requires_a_dominating_nonzero_edge_and_one_unit_latch() {
        assert!(strip(255, pred::NE, pred::NE, false, 1, 256));
        assert!(!strip(0, pred::EQ, pred::NE, false, 1, 256));
        assert!(!strip(255, pred::EQ, pred::NE, false, 1, 256));
        assert!(!strip(256, pred::NE, pred::NE, false, 1, 256));
        assert!(!strip(255, pred::NE, pred::EQ, false, 1, 256));
        assert!(!strip(255, pred::NE, pred::NE, true, 1, 256));
        assert!(!strip(255, pred::NE, pred::NE, false, 2, 256));
        assert!(!strip(255, pred::NE, pred::NE, false, 1, 128));
    }

    fn masked(start: u32, step: u32, end: u32, limit: u32, inverted: bool) -> bool {
        let mut m = Module::default();
        let [entry, h, exit] = std::array::from_fn(|_| m.new_block());
        let ty = m.int(32);
        let (zero, one) = (m.i32(0), m.i32(1));
        let (start, step, end, limit) = (m.i32(start), m.i32(step), m.i32(end), m.i32(limit));
        m.terminate(entry, Term::Br(h));
        let counter = m.phi(h, ty);
        let iv = m.phi(h, ty);
        let next = m.bin(h, Bin::Add, iv, step);
        let check = m.cmp(h, if inverted { pred::EQ } else { pred::NE }, next, end);
        let tick = m.bin(h, Bin::Add, counter, one);
        let guard = m.cmp(
            h,
            if inverted { pred::IUGE } else { pred::IULT },
            tick,
            limit,
        );
        let cond = m.bin(h, if inverted { Bin::Or } else { Bin::And }, check, guard);
        m.set_phi(counter, vec![(zero, entry), (tick, h)]);
        m.set_phi(iv, vec![(start, entry), (next, h)]);
        let (t, f) = if inverted { (exit, h) } else { (h, exit) };
        m.terminate(h, Term::CondBr(cond, t, f));
        m.terminate(exit, Term::Ret);
        let changed = m.strip_bounded_loop_guards();
        let expected = if changed { check } else { cond };
        assert!(
            matches!(m.blocks[h].term, Some(Term::CondBr(c, a, b)) if c == expected && a == t && b == f)
        );
        changed
    }

    #[test]
    fn masked_counter_proof_agrees_with_modular_execution() {
        for inverted in [false, true] {
            for start in [0u32, u32::MAX - 1] {
                for step in [0u32, 1, 2, u32::MAX] {
                    for end in [0, 1, 4, 5, 9] {
                        let mut x = start;
                        let exits = (0..4).any(|_| {
                            x = x.wrapping_add(step);
                            x == end
                        });
                        assert_eq!(masked(start, step, end, 4, inverted), exits && step != 0);
                    }
                }
            }
        }
    }

    #[test]
    fn direct_watchdog_never_proves_its_own_removal() {
        let mut m = Module::default();
        let [entry, h, abort] = std::array::from_fn(|_| m.new_block());
        let ty = m.int(32);
        let (z, one, cap) = (m.i32(0), m.i32(1), m.i32(128));
        m.terminate(entry, Term::Br(h));
        let count = m.phi(h, ty);
        let tick = m.bin(h, Bin::Add, count, one);
        m.set_phi(count, vec![(z, entry), (tick, h)]);
        let ok = m.cmp(h, pred::IULT, tick, cap);
        m.terminate(h, Term::CondBr(ok, h, abort));
        m.terminate(abort, Term::Ret);
        assert!(!m.strip_bounded_loop_guards());
        assert!(matches!(m.blocks[h].term, Some(Term::CondBr(v, ..)) if v == ok));
    }

    #[test]
    fn float_loops_including_exact_nan_and_ftz_are_always_rejected() {
        // Floating-point loop proofs are excluded completely per Astra Item 6.
        for delta in [0.5f32, 0.1, f32::NAN, f32::from_bits(1)] {
            let mut m = Module::default();
            let [entry, h, exit] = std::array::from_fn(|_| m.new_block());
            let (ty, ft) = (m.int(32), m.float());
            let (z, one, cap) = (m.i32(0), m.i32(1), m.i32(128));
            let (initial, step, bound) = (m.f32(0), m.f32(delta.to_bits()), m.f32(2f32.to_bits()));
            m.terminate(entry, Term::Br(h));
            let count = m.phi(h, ty);
            let value = m.phi(h, ft);
            let tick = m.bin(h, Bin::Add, count, one);
            let next = m.bin(h, Bin::Add, value, step);
            m.set_phi(count, vec![(z, entry), (tick, h)]);
            m.set_phi(value, vec![(initial, entry), (next, h)]);
            let ok = m.cmp(h, pred::IULT, tick, cap);
            let real = m.cmp(h, pred::OLT, next, bound);
            let both = m.bin(h, Bin::And, real, ok);
            m.terminate(h, Term::CondBr(both, h, exit));
            m.terminate(exit, Term::Ret);
            assert!(
                !m.strip_bounded_loop_guards(),
                "float loop delta={delta:?} must keep watchdog"
            );
        }
    }

    #[test]
    fn mask_drain_pre_and_post_update_requires_exact_budget() {
        for (pre_update, shift, limit, expected) in [
            (false, 1, 32, true),
            (false, 1, 31, false),
            (false, 2, 16, true),
            (false, 0, 128, false),
            (false, 32, 128, false),
            // Pre-update test needs limit > ceil(32 / shift) (strictly greater).
            (true, 1, 33, true),
            (true, 1, 32, false),
            (true, 2, 17, true),
            (true, 2, 16, false),
        ] {
            let mut m = Module::default();
            let [entry, h, exit] = std::array::from_fn(|_| m.new_block());
            let ty = m.int(32);
            let (zero, one, full) = (m.i32(0), m.i32(1), m.i32(u32::MAX));
            let (step, cap) = (m.i32(shift), m.i32(limit));
            m.terminate(entry, Term::Br(h));
            let mask = m.phi(h, ty);
            let counter = m.phi(h, ty);
            let next = m.bin(h, Bin::LShr, mask, step);
            let tick = m.bin(h, Bin::Add, counter, one);
            m.set_phi(mask, vec![(full, entry), (next, h)]);
            m.set_phi(counter, vec![(zero, entry), (tick, h)]);
            let tested = if pre_update { mask } else { next };
            let again = m.cmp(h, pred::NE, tested, zero);
            let ok = m.cmp(h, pred::IULT, tick, cap);
            let both = m.bin(h, Bin::And, again, ok);
            m.terminate(h, Term::CondBr(both, h, exit));
            m.terminate(exit, Term::Ret);
            assert_eq!(
                m.strip_bounded_loop_guards(),
                expected,
                "pre_update={pre_update}, shift={shift}, limit={limit}"
            );
        }
    }

    #[test]
    fn wave_lane_index_bound_respects_host_max_wave() {
        let build = |limit: u32| {
            let mut m = Module::default();
            let [entry, h, exit] = std::array::from_fn(|_| m.new_block());
            let ty = m.int(32);
            let fn_ty = m.func_ty(ty, vec![]);
            let lane_fn = m.function("dx.op.waveGetLaneIndex", fn_ty, Some(Attr::ReadOnly), false);
            let (z, one, cap) = (m.i32(0), m.i32(1), m.i32(limit));
            let bound = m.call(entry, lane_fn, vec![]);
            m.terminate(entry, Term::Br(h));
            let counter = m.phi(h, ty);
            let iv = m.phi(h, ty);
            let next = m.bin(h, Bin::Add, iv, one);
            let tick = m.bin(h, Bin::Add, counter, one);
            m.set_phi(counter, vec![(z, entry), (tick, h)]);
            m.set_phi(iv, vec![(z, entry), (next, h)]);
            let again = m.cmp(h, pred::IULT, next, bound);
            let ok = m.cmp(h, pred::IULT, tick, cap);
            let both = m.bin(h, Bin::And, again, ok);
            m.terminate(h, Term::CondBr(both, h, exit));
            m.terminate(exit, Term::Ret);
            m
        };
        let prev = crate::emit::lower::TEST_HOST_WAVE32.replace(Some(false));
        // Wave64: lane index max is 63 -> limit 31 MUST be rejected, limit 63 accepted.
        assert!(!build(31).strip_bounded_loop_guards());
        assert!(build(63).strip_bounded_loop_guards());
        // Wave32: lane index max is 31 -> limit 31 accepted.
        crate::emit::lower::TEST_HOST_WAVE32.set(Some(true));
        assert!(build(31).strip_bounded_loop_guards());
        crate::emit::lower::TEST_HOST_WAVE32.set(prev);
    }

    #[test]
    fn rejects_votes_sticky_flags_report_exits_and_competing_or_stays() {
        // 1. Wave vote (`dx.op.waveActiveAnyTrue`) must be rejected.
        {
            let mut m = Module::default();
            let [entry, h, exit] = std::array::from_fn(|_| m.new_block());
            let (ty, i1t) = (m.int(32), m.int(1));
            let fn_ty = m.func_ty(i1t, vec![i1t]);
            let vote_fn = m.function("dx.op.waveActiveAnyTrue", fn_ty, Some(Attr::NoUnwind), false);
            let (z, one, cap, end) = (m.i32(0), m.i32(1), m.i32(16), m.i32(4));
            m.terminate(entry, Term::Br(h));
            let counter = m.phi(h, ty);
            let iv = m.phi(h, ty);
            let next = m.bin(h, Bin::Add, iv, one);
            let tick = m.bin(h, Bin::Add, counter, one);
            m.set_phi(counter, vec![(z, entry), (tick, h)]);
            m.set_phi(iv, vec![(z, entry), (next, h)]);
            let lane_cond = m.cmp(h, pred::IULT, next, end);
            let voted = m.call(h, vote_fn, vec![lane_cond]);
            let ok = m.cmp(h, pred::IULT, tick, cap);
            let both = m.bin(h, Bin::And, voted, ok);
            m.terminate(h, Term::CondBr(both, h, exit));
            m.terminate(exit, Term::Ret);
            assert!(!m.strip_bounded_loop_guards(), "wave vote must not prove bounded loop");
        }

        // 2. Competing `Or(bounded, unbounded)` stay condition must be rejected.
        {
            let mut m = Module::default();
            let [entry, h, exit] = std::array::from_fn(|_| m.new_block());
            let ty = m.int(32);
            let read_ty = m.func_ty(ty, vec![]);
            let read_fn = m.function("dx.op.loadInput.i32", read_ty, Some(Attr::ReadNone), false);
            let (z, one, cap, end) = (m.i32(0), m.i32(1), m.i32(16), m.i32(4));
            let dyn_v = m.call(entry, read_fn, vec![]);
            m.terminate(entry, Term::Br(h));
            let counter = m.phi(h, ty);
            let iv = m.phi(h, ty);
            let next = m.bin(h, Bin::Add, iv, one);
            let tick = m.bin(h, Bin::Add, counter, one);
            m.set_phi(counter, vec![(z, entry), (tick, h)]);
            m.set_phi(iv, vec![(z, entry), (next, h)]);
            let bounded = m.cmp(h, pred::IULT, next, end);
            let unbounded = m.cmp(h, pred::NE, dyn_v, z);
            let stay_or = m.bin(h, Bin::Or, bounded, unbounded);
            let ok = m.cmp(h, pred::IULT, tick, cap);
            let both = m.bin(h, Bin::And, stay_or, ok);
            m.terminate(h, Term::CondBr(both, h, exit));
            m.terminate(exit, Term::Ret);
            assert!(!m.strip_bounded_loop_guards(), "competing Or stay must be rejected");
        }

        // 3. Sticky timeout flag consuming watchdog guard must be rejected.
        {
            let mut m = Module::default();
            let [entry, h, exit] = std::array::from_fn(|_| m.new_block());
            let (ty, i1t, void) = (m.int(32), m.int(1), m.void());
            let sink_ty = m.func_ty(void, vec![i1t]);
            let sink = m.function("sink", sink_ty, Some(Attr::NoUnwind), false);
            let (z, one, cap, end, no) = (m.i32(0), m.i32(1), m.i32(16), m.i32(4), m.bool(false));
            m.terminate(entry, Term::Br(h));
            let counter = m.phi(h, ty);
            let iv = m.phi(h, ty);
            let stuck = m.phi(h, i1t);
            let next = m.bin(h, Bin::Add, iv, one);
            let tick = m.bin(h, Bin::Add, counter, one);
            let bounded = m.cmp(h, pred::IULT, next, end);
            let ok = m.cmp(h, pred::IULT, tick, cap);
            let stuck_next = m.bin(h, Bin::Or, stuck, ok);
            m.set_phi(counter, vec![(z, entry), (tick, h)]);
            m.set_phi(iv, vec![(z, entry), (next, h)]);
            m.set_phi(stuck, vec![(no, entry), (stuck_next, h)]);
            let both = m.bin(h, Bin::And, bounded, ok);
            m.terminate(h, Term::CondBr(both, h, exit));
            m.call(exit, sink, vec![stuck_next]);
            m.terminate(exit, Term::Ret);
            assert!(!m.strip_bounded_loop_guards(), "sticky flag consumer must be rejected");
        }

        // 4. Side-effecting report exit on a direct watchdog must be rejected.
        {
            let mut m = Module::default();
            let [entry, h, latch, done, abort] = std::array::from_fn(|_| m.new_block());
            let (ty, void) = (m.int(32), m.void());
            let report_ty = m.func_ty(void, vec![ty]);
            let report_fn = m.function("dx.op.rawBufferStore.i32", report_ty, Some(Attr::NoUnwind), false);
            let (z, one, cap, end) = (m.i32(0), m.i32(1), m.i32(16), m.i32(4));
            m.terminate(entry, Term::Br(h));
            let watchdog = m.phi(h, ty);
            let count = m.phi(h, ty);
            let next = m.bin(h, Bin::Add, count, one);
            let more = m.cmp(h, pred::IULT, next, end);
            m.terminate(h, Term::CondBr(more, latch, done));
            let tick = m.bin(latch, Bin::Add, watchdog, one);
            let safe = m.cmp(latch, pred::IULT, tick, cap);
            m.terminate(latch, Term::CondBr(safe, h, abort));
            m.set_phi(count, vec![(z, entry), (next, latch)]);
            m.set_phi(watchdog, vec![(z, entry), (tick, latch)]);
            m.terminate(done, Term::Ret);
            m.call(abort, report_fn, vec![one]);
            m.terminate(abort, Term::Ret);
            assert!(!m.strip_bounded_loop_guards(), "side-effecting report exit must be rejected");
        }
    }

    #[test]
    fn optimise_all_preserves_side_effecting_stores_after_bounded_loop_strip() {
        let mut m = Module::default();
        let [entry, pre, head, latch, done, abort] = std::array::from_fn(|_| m.new_block());
        let (ty, void) = (m.int(32), m.void());
        let unused_ty = m.func_ty(ty, vec![ty]);
        let store_ty = m.func_ty(void, vec![ty]);
        let atomic_ty = m.func_ty(ty, vec![ty]);

        // An unused pure function before the side-effecting DXIL intrinsics:
        // compacting `self.funcs` early used to shift these call indices down
        // against a stale `effects` table and delete the stores.
        let _unused_pure = m.function("dx.op.unary.f32", unused_ty, Some(Attr::ReadNone), false);
        let tex_store = m.function("dx.op.textureStore.f32", store_ty, Some(Attr::NoUnwind), false);
        let buf_store = m.function("dx.op.bufferStore.f32", store_ty, Some(Attr::NoUnwind), false);
        let atomic = m.function("dx.op.atomicBinOp.i32", atomic_ty, Some(Attr::NoUnwind), false);

        let (z, one, mask, cap) = (m.i32(0), m.i32(1), m.i32(7), m.i32(16));
        let n = m.bin(entry, Bin::And, mask, mask);
        let enter = m.cmp(entry, pred::NE, n, z);
        m.terminate(entry, Term::CondBr(enter, pre, done));
        m.terminate(pre, Term::Br(head));
        let watchdog = m.phi(head, ty);
        let count = m.phi(head, ty);
        let next = m.bin(head, Bin::Add, count, one);
        let more = m.cmp(head, pred::IULT, next, n);
        m.terminate(head, Term::CondBr(more, latch, done));
        let tick = m.bin(latch, Bin::Add, watchdog, one);
        let safe = m.cmp(latch, pred::IULT, tick, cap);
        m.terminate(latch, Term::CondBr(safe, head, abort));
        m.set_phi(count, vec![(z, pre), (next, latch)]);
        m.set_phi(watchdog, vec![(z, pre), (tick, latch)]);
        m.terminate(abort, Term::Ret);

        m.call(done, tex_store, vec![one]);
        m.call(done, buf_store, vec![one]);
        m.call(done, atomic, vec![one]);
        m.terminate(done, Term::Ret);

        m.optimise(super::super::ALL);

        let called: Vec<&str> = m
            .blocks
            .iter()
            .flat_map(|b| b.body.iter())
            .filter_map(|&id| match m.insts[id as usize].op {
                Op::Call(f, _) => Some(m.funcs[f as usize].name.as_str()),
                _ => None,
            })
            .collect();
        assert!(called.contains(&"dx.op.textureStore.f32"), "textureStore dropped: {called:?}");
        assert!(called.contains(&"dx.op.bufferStore.f32"), "bufferStore dropped: {called:?}");
        assert!(called.contains(&"dx.op.atomicBinOp.i32"), "atomicBinOp dropped: {called:?}");
        assert!(
            !m.funcs.iter().any(|f| f.name == "dx.op.unary.f32"),
            "unused pure function should still be dropped at end of optimise(ALL)"
        );
        // The bounded loop's watchdog guard must have been stripped.
        assert!(
            !m.blocks.iter().any(|b| matches!(b.term, Some(Term::CondBr(_, t, f)) if t == abort || f == abort)),
            "expected strip_bounded_loop_guards() to fire"
        );
    }
}
