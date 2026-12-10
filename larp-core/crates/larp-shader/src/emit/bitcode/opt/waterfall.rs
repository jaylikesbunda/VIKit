// Ported from Velox (GPL-3.0-or-later), adapted for larp-shader.
//! Exact elimination of dead empty waterfall spin-loops.
//!
//! When a console shader runs an RDNA2 waterfall loop over per-lane descriptor
//! words (`do { d = readfirstlane(k); if (d == k) { out = load(...); } } while (d != k);`),
//! earlier lowering and LICM passes often lift the loop-invariant memory/texture
//! access out of the loop (e.g. when the handle is uniform or lowered via
//! `NonUniformResourceIndex`). That leaves behind an empty self-loop whose only
//! remaining body is `dx.op.waveReadLaneFirst` + equality checks + `select(match,
//! out_inv, phi)` + loop-limit counter.
//!
//! Because `dx.op.waveReadLaneFirst` is wave-convergent, neither LLVM nor the
//! host GPU driver can remove these empty spin-loops. However, whenever:
//!
//! 1. `b` is a single-block self-loop with one external preheader `pre`,
//! 2. `b` has no side effects (only `Phi`, `Effect::Pure` ops, and
//!    `dx.op.waveReadLaneFirst` on loop-invariant operands),
//! 3. the loop's match condition `m` is a conjunction of exact integer equalities
//!    `waveReadLaneFirst(k_i) == k_i` (directly in 32-bit or packed as 64-bit
//!    pairs `or(zext(lo), shl(zext(hi), 32))`) over loop-invariant `k_i`,
//! 4. the back-edge condition is `!m` (optionally `&& counter < limit` with
//!    `counter` starting at 0, stepping +1, and `limit >= 64`), and
//! 5. every externally-used value defined in `b` is a `select(m, out_inv, phi)`
//!    (or `select(!m, phi, out_inv)`) feeding a single loop-carried `phi` with
//!    loop-invariant `out_inv`,
//!
//! at least one active lane (the lowest active lane, which matches every
//! `waveReadLaneFirst(k_i)` simultaneously) exits on every iteration. Since a
//! wave has at most 64 lanes (`<= limit`), every active lane is guaranteed to
//! exit with `m == true` and result `out_inv` without ever hitting `limit`.
//! Replacing each externally-used `select` with `out_inv` and turning `b`'s
//! terminator into an unconditional branch to the exit block is 100% exact.

use std::collections::HashMap as FxMap;

use super::super::{
    Bin, Cast, Module, Op, Term, V, for_each_operand, pred, successors,
};
use super::{Effect, map_operands};

/// Extracts `(lo_part, hi_part)` from a 64-bit pack `or(lo, hi)` where `lo` is
/// `zext(lo32)` or a low-32-bit constant, and `hi` is `shl(zext(hi32), 32)` or
/// a high-32-bit-only constant (operands in either order).
fn unpack_u64_pair(m: &Module, v: V) -> Option<(V, V)> {
    let V::Inst(id) = v else { return None };
    let Op::Bin(Bin::Or, a, b) = m.insts[id as usize].op else {
        return None;
    };
    let as_zext = |x: V| -> Option<V> {
        let V::Inst(xi) = x else { return None };
        match m.insts[xi as usize].op {
            Op::Cast(Cast::ZExt, src) if m.int_bits(m.type_of(src)) == Some(32) => Some(src),
            _ => None,
        }
    };
    let as_lo = |x: V| -> Option<V> {
        if let Some(src) = as_zext(x) {
            return Some(src);
        }
        if m.int_k(x).is_some_and(|(bits, k)| bits == 64 && (k >> 32) == 0) {
            return Some(x);
        }
        None
    };
    let as_hi = |x: V| -> Option<V> {
        if let V::Inst(xi) = x
            && let Op::Bin(Bin::Shl, inner, shift) = m.insts[xi as usize].op
            && m.int_k(shift).is_some_and(|(_, k)| k == 32)
        {
            return as_zext(inner);
        }
        if m.int_k(x).is_some_and(|(bits, k)| bits == 64 && (k & 0xffff_ffff) == 0) {
            return Some(x);
        }
        None
    };
    if let (Some(lo), Some(hi)) = (as_lo(a), as_hi(b)) {
        Some((lo, hi))
    } else if let (Some(lo), Some(hi)) = (as_lo(b), as_hi(a)) {
        Some((lo, hi))
    } else {
        None
    }
}

/// If `v` is a boolean negation `xor(x, true)` (either operand order), returns `x`.
fn unwrap_not(m: &Module, v: V) -> Option<V> {
    let V::Inst(id) = v else { return None };
    let Op::Bin(Bin::Xor, a, b) = m.insts[id as usize].op else {
        return None;
    };
    if m.int_k(b).is_some_and(|(bits, k)| bits == 1 && k == 1) {
        Some(a)
    } else if m.int_k(a).is_some_and(|(bits, k)| bits == 1 && k == 1) {
        Some(b)
    } else {
        None
    }
}

/// Checks whether `cond` is a loop-counter stay guard (`next_c < limit` with
/// `limit >= 64` or `<= 63`) or, when `for_exit` is true, an exit guard
/// (`next_c >= limit` with `limit >= 64`, `> 63`, or `== limit` with `>= 64`)
/// where `next_c = add(c_phi, 1)` and `c_phi` is `phi [0, pre], [next_c, b]`.
/// Returns `(c_phi_id, next_c_id)` on match.
fn match_counter_guard(
    m: &Module,
    cond: V,
    b: usize,
    pre: usize,
    inst_block: &[usize],
    for_exit: bool,
) -> Option<(u32, u32)> {
    let V::Inst(cid) = cond else { return None };
    if inst_block[cid as usize] != b {
        return None;
    }
    let Op::Cmp(p, lhs, rhs) = m.insts[cid as usize].op else {
        return None;
    };
    let (next_v, min_limit) = if !for_exit {
        match p {
            pred::IULT => (lhs, 64u64),
            pred::IULE => (lhs, 63u64),
            _ => return None,
        }
    } else {
        match p {
            pred::IUGE | pred::EQ => (lhs, 64u64),
            pred::IUGT => (lhs, 63u64),
            _ => return None,
        }
    };
    let (_, limit) = m.int_k(rhs)?;
    if limit < min_limit {
        return None;
    }
    let V::Inst(nid) = next_v else { return None };
    if inst_block[nid as usize] != b {
        return None;
    }
    let Op::Bin(Bin::Add, a, step) = m.insts[nid as usize].op else {
        return None;
    };
    let phi_v = if m.int_k(step).is_some_and(|(_, k)| k == 1) {
        a
    } else if m.int_k(a).is_some_and(|(_, k)| k == 1) {
        step
    } else {
        return None;
    };
    let V::Inst(pid) = phi_v else { return None };
    if inst_block[pid as usize] != b {
        return None;
    }
    let Op::Phi(ref inc) = m.insts[pid as usize].op else {
        return None;
    };
    if inc.len() != 2 {
        return None;
    }
    let has_zero = inc
        .iter()
        .any(|&(v, from)| from == pre && m.int_k(v).is_some_and(|(_, k)| k == 0));
    let has_back = inc.iter().any(|&(v, from)| from == b && v == V::Inst(nid));
    (has_zero && has_back).then_some((pid, nid))
}

/// Checks whether `v` is a conjunction of exact `waveReadLaneFirst(k) == k`
/// equalities (32-bit direct or 64-bit packed pairs) over loop-invariant `k`.
fn is_waterfall_match(
    m: &Module,
    v: V,
    b: usize,
    inst_block: &[usize],
    wf_calls: &FxMap<V, V>,
    depth: u8,
) -> bool {
    if depth == 0 {
        return false;
    }
    let V::Inst(id) = v else { return false };
    if inst_block[id as usize] != b {
        return false;
    }
    match m.insts[id as usize].op {
        Op::Bin(Bin::And, x, y) => {
            is_waterfall_match(m, x, b, inst_block, wf_calls, depth - 1)
                && is_waterfall_match(m, y, b, inst_block, wf_calls, depth - 1)
        }
        Op::Cmp(pred::EQ, lhs, rhs) => {
            let direct = |wf_side: V, lane_side: V| -> bool {
                wf_calls.get(&wf_side).is_some_and(|&k| k == lane_side)
            };
            let half_ok = |wf: V, lane: V| -> bool {
                wf == lane || wf_calls.get(&wf).is_some_and(|&k| k == lane)
            };
            let packed = |wf_side: V, lane_side: V| -> bool {
                let (Some((wlo, whi)), Some((klo, khi))) =
                    (unpack_u64_pair(m, wf_side), unpack_u64_pair(m, lane_side))
                else {
                    return false;
                };
                half_ok(wlo, klo) && half_ok(whi, khi)
            };
            direct(lhs, rhs) || direct(rhs, lhs) || packed(lhs, rhs) || packed(rhs, lhs)
        }
        _ => false,
    }
}

impl Module {
    /// Collapses dead side-effect-free single-block waterfall spin-loops into
    /// unconditional branches to their exit block.
    pub(super) fn collapse_dead_waterfalls(&mut self) -> bool {
        let n_blocks = self.blocks.len();
        if n_blocks == 0 {
            return false;
        }
        let effects = self.effects();
        let reached = self.reached();

        // Map each instruction to its owning block, and build predecessor lists.
        let mut inst_block = vec![usize::MAX; self.insts.len()];
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n_blocks];
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &id in &blk.phis {
                inst_block[id as usize] = b;
            }
            for &id in &blk.body {
                inst_block[id as usize] = b;
            }
            for &s in successors(blk.term).iter() {
                preds[s].push(b);
            }
        }

        // Track which instructions are read outside their own defining block.
        let mut used_outside = vec![false; self.insts.len()];
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &id in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v
                        && inst_block[u as usize] != b
                    {
                        used_outside[u as usize] = true;
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(u), _, _)) = blk.term
                && inst_block[u as usize] != b
            {
                used_outside[u as usize] = true;
            }
        }

        let mut repl: FxMap<V, V> = FxMap::default();
        let mut collapsed_blocks: Vec<(usize, usize)> = Vec::new();

        for b in 0..n_blocks {
            if !reached[b] {
                continue;
            }
            let Some(Term::CondBr(cond_v, t_blk, f_blk)) = self.blocks[b].term else {
                continue;
            };
            let (stay_v, exit_blk, inverted) = if t_blk == b && f_blk != b {
                (cond_v, f_blk, false)
            } else if f_blk == b && t_blk != b {
                (cond_v, t_blk, true)
            } else {
                continue;
            };
            if preds[b].len() != 2 {
                continue;
            }
            let pre = if preds[b][0] == b {
                preds[b][1]
            } else if preds[b][1] == b {
                preds[b][0]
            } else {
                continue;
            };
            if pre == b {
                continue;
            }

            // Collect `waveReadLaneFirst(118, k)` calls in `b` and verify `b` is
            // otherwise completely pure (no memory/texture loads, stores, atomics,
            // barriers, discards, or other wave/quad ops).
            let mut wf_calls: FxMap<V, V> = FxMap::default();
            let mut pure_ok = true;
            for &id in &self.blocks[b].body {
                match &self.insts[id as usize].op {
                    Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) | Op::Load(..) => {
                        pure_ok = false;
                        break;
                    }
                    Op::Call(f, args) => {
                        let fname = self.funcs[*f as usize].name.as_str();
                        if fname.starts_with("dx.op.waveReadLaneFirst")
                            && args.len() == 2
                            && self.int_k(args[0]).is_some_and(|(_, op)| op == 118)
                        {
                            let arg = args[1];
                            let invariant = match arg {
                                V::Inst(aid) => inst_block[aid as usize] != b,
                                _ => true,
                            };
                            if !invariant || used_outside[id as usize] {
                                pure_ok = false;
                                break;
                            }
                            wf_calls.insert(V::Inst(id), arg);
                        } else if effects[*f as usize] != Effect::Pure {
                            pure_ok = false;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if !pure_ok || wf_calls.is_empty() {
                continue;
            }

            // Parse the back-edge condition into `(match_cond, optional_counter_phi)`.
            let parsed_exit = if !inverted {
                if let Some(m_cond) = unwrap_not(self, stay_v) {
                    Some((m_cond, None))
                } else if let V::Inst(sid) = stay_v
                    && inst_block[sid as usize] == b
                    && let Op::Bin(Bin::And, x, y) = self.insts[sid as usize].op
                {
                    if let (Some(m_cond), Some(ctr)) = (
                        unwrap_not(self, x),
                        match_counter_guard(self, y, b, pre, &inst_block, false),
                    ) {
                        Some((m_cond, Some(ctr)))
                    } else if let (Some(m_cond), Some(ctr)) = (
                        unwrap_not(self, y),
                        match_counter_guard(self, x, b, pre, &inst_block, false),
                    ) {
                        Some((m_cond, Some(ctr)))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else if let V::Inst(sid) = stay_v
                && inst_block[sid as usize] == b
                && let Op::Bin(Bin::Or, x, y) = self.insts[sid as usize].op
            {
                if let Some(ctr) = match_counter_guard(self, y, b, pre, &inst_block, true) {
                    Some((x, Some(ctr)))
                } else if let Some(ctr) = match_counter_guard(self, x, b, pre, &inst_block, true) {
                    Some((y, Some(ctr)))
                } else {
                    Some((stay_v, None))
                }
            } else {
                // `CondBr(cond_v, exit_blk, b)` with no counter: `stay = !cond_v` so `cond_v == match_cond`.
                Some((stay_v, None))
            };
            let Some((match_cond, counter)) = parsed_exit else {
                continue;
            };
            if !is_waterfall_match(self, match_cond, b, &inst_block, &wf_calls, 16) {
                continue;
            }

            // Every phi in `b` must be either the dead counter or a loop-carried
            // output `back = select(match_cond, out_inv, phi)` with no external
            // uses of the phi itself.
            let mut block_repl: Vec<(V, V)> = Vec::new();
            let mut allowed_outside: Vec<u32> = Vec::new();
            let mut phis_ok = true;
            for &pid in &self.blocks[b].phis {
                if used_outside[pid as usize] {
                    phis_ok = false;
                    break;
                }
                if let Some((c_phi, c_next)) = counter
                    && pid == c_phi
                {
                    if used_outside[c_next as usize] {
                        phis_ok = false;
                        break;
                    }
                    continue;
                }
                let Op::Phi(ref inc) = self.insts[pid as usize].op else {
                    phis_ok = false;
                    break;
                };
                if inc.len() != 2 {
                    phis_ok = false;
                    break;
                }
                let back_v = if inc[0].1 == b && inc[1].1 == pre {
                    inc[0].0
                } else if inc[1].1 == b && inc[0].1 == pre {
                    inc[1].0
                } else {
                    phis_ok = false;
                    break;
                };
                let V::Inst(bid) = back_v else {
                    phis_ok = false;
                    break;
                };
                if inst_block[bid as usize] != b {
                    phis_ok = false;
                    break;
                }
                let Op::Select(sel_c, sel_t, sel_f) = self.insts[bid as usize].op else {
                    phis_ok = false;
                    break;
                };
                let out_v = if sel_c == match_cond && sel_f == V::Inst(pid) {
                    sel_t
                } else if unwrap_not(self, sel_c) == Some(match_cond) && sel_t == V::Inst(pid) {
                    sel_f
                } else {
                    phis_ok = false;
                    break;
                };
                let out_invariant = match out_v {
                    V::Inst(oid) => inst_block[oid as usize] != b,
                    _ => true,
                };
                if !out_invariant {
                    phis_ok = false;
                    break;
                }
                allowed_outside.push(bid);
                block_repl.push((V::Inst(bid), out_v));
            }
            if !phis_ok {
                continue;
            }

            // Ensure no other instruction in `b` escapes outside `b`.
            let all_escaped_ok = self.blocks[b]
                .body
                .iter()
                .all(|&id| !used_outside[id as usize] || allowed_outside.contains(&id));
            if !all_escaped_ok {
                continue;
            }

            for (from, to) in block_repl {
                repl.insert(from, to);
            }
            collapsed_blocks.push((b, exit_blk));
        }

        if collapsed_blocks.is_empty() {
            return false;
        }

        // Resolve transitive replacements (in case one dead waterfall fed another).
        let resolve_map = |mut v: V, map: &FxMap<V, V>| -> V {
            while let Some(&next) = map.get(&v) {
                if next == v {
                    break;
                }
                v = next;
            }
            v
        };

        for (b, exit_blk) in &collapsed_blocks {
            self.blocks[*b].phis.clear();
            self.blocks[*b].body.clear();
            self.blocks[*b].term = Some(Term::Br(*exit_blk));
        }

        if !repl.is_empty() {
            for blk in &mut self.blocks {
                for &id in blk.phis.iter().chain(&blk.body) {
                    map_operands(&mut self.insts[id as usize].op, |v| resolve_map(v, &repl));
                }
                if let Some(Term::CondBr(ref mut c, _, _)) = blk.term {
                    *c = resolve_map(*c, &repl);
                }
            }
        }

        true
    }
}
