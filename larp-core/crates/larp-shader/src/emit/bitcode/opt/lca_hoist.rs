// Ported from Velox (GPL-3.0-or-later), adapted for larp-shader.
//! Dominator-tree LCA hoisting for duplicated host-table reads and descriptor
//! handle setup across non-dominating sibling branches.
//!
//! `REUSE` and `FIXED` deduplicate along dominator chains, so identical
//! `SLOT_TABLES` (`t252`), `SLOT_SHIFTS` (`t253`), `SLOT_STRIDES` (`t255`),
//! `cbufferLoadLegacy`, `createHandleFromHeap`, and `annotateHandle` chains
//! emitted in sibling `if`/`else` branches remain duplicated (100+ redundant
//! copies in large shaders).
//!
//! This pass assigns structural value numbers to safe-to-speculate host-table
//! reads, handle builders, and their pure address/index subexpressions. When a
//! high-value root appears in two or more blocks with no single occurrence
//! dominating the others, it hoists one copy (and any non-dominating pure
//! subexpressions it depends on) to the dominator-tree LCA of its occurrences.
//! Because every opaque SSA leaf shared by structurally identical expressions
//! dominates every occurrence, it is mathematically guaranteed to dominate
//! their LCA.

use crate::emit::shader::{SLOT_SHIFTS, SLOT_STRIDES, SLOT_STRIDES_COUNT, SLOT_TABLES};
use std::collections::HashMap as FxMap;

use super::super::{Bin, Cast, Inst, Module, Op, Term, Ty, V, for_each_operand, pred};
use super::{Tree, dominates, map_operands};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum OpVn {
    Vn(u32),
    Raw(V),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum StructKey {
    Bin(u8, Ty, OpVn, OpVn),
    Cast(u8, Ty, OpVn),
    Cmp(u8, OpVn, OpVn),
    Select(Ty, OpVn, OpVn, OpVn),
    Extract(OpVn, u32),
    Call(u32, Vec<OpVn>),
}

fn dom_depths(tree: &Tree, n_blocks: usize) -> Vec<u32> {
    let mut depth = vec![0u32; n_blocks];
    for &b in &tree.order {
        if b != 0 && tree.idom[b] != usize::MAX {
            depth[b] = depth[tree.idom[b]] + 1;
        }
    }
    depth
}

fn dom_lca(idom: &[usize], depth: &[u32], mut a: usize, mut b: usize) -> usize {
    while depth[a] > depth[b] {
        a = idom[a];
    }
    while depth[b] > depth[a] {
        b = idom[b];
    }
    while a != b {
        a = idom[a];
        b = idom[b];
    }
    a
}

fn canonical_pair(a: OpVn, b: OpVn) -> (OpVn, OpVn) {
    if a <= b { (a, b) } else { (b, a) }
}

impl Module {
    /// Checks whether `v` is a `cbufferLoadLegacy` extract (possibly bitcast to i32),
    /// or a constant, or `Add` of those — the exact fixed-offset shape emitted by
    /// `lower.rs::fixed_table_slot` for `SLOT_TABLES` (`t252`).
    fn is_safe_table_offset(&self, v: V, depth: u8) -> bool {
        if self.int_k(v).is_some() {
            return true;
        }
        if depth == 0 {
            return false;
        }
        let V::Inst(id) = v else { return false };
        match &self.insts[id as usize].op {
            Op::Cast(Cast::Bitcast, x) => self.is_safe_table_offset(*x, depth - 1),
            Op::Extract(V::Inst(src), _) => {
                if let Op::Call(f, _) = &self.insts[*src as usize].op {
                    self.funcs[*f as usize]
                        .name
                        .starts_with("dx.op.cbufferLoadLegacy")
                } else {
                    false
                }
            }
            Op::Bin(Bin::Add | Bin::Shl | Bin::LShr | Bin::And | Bin::Or, a, b) => {
                (self.int_k(*b).is_some() && self.is_safe_table_offset(*a, depth - 1))
                    || (self.int_k(*a).is_some() && self.is_safe_table_offset(*b, depth - 1))
            }
            _ => false,
        }
    }

    /// Checks whether `v` is guaranteed `< SLOT_STRIDES_COUNT * 4` (clamped by
    /// `UMin(_, k)` with `k < SLOT_STRIDES_COUNT` before `<< 2`, or a small constant)
    /// so speculating a `SLOT_SHIFTS` / `SLOT_STRIDES` root-SRV load is always in bounds.
    fn is_safe_clamped_slot_byte(&self, v: V) -> bool {
        if let Some((32, k)) = self.int_k(v) {
            return k < u64::from(SLOT_STRIDES_COUNT) * 4;
        }
        let V::Inst(id) = v else { return false };
        let Op::Bin(Bin::Shl, idx, sh) = self.insts[id as usize].op else {
            return false;
        };
        if !self.int_k(sh).is_some_and(|(_, s)| s == 2) {
            return false;
        }
        if let Some((32, k)) = self.int_k(idx) {
            return k < u64::from(SLOT_STRIDES_COUNT);
        }
        let V::Inst(uid) = idx else { return false };
        let Op::Call(f, args) = &self.insts[uid as usize].op else {
            return false;
        };
        self.funcs[*f as usize].name == "dx.op.binary.i32"
            && args.len() == 3
            && self.int_k(args[0]).is_some_and(|(_, op)| op == 40)
            && (self
                .int_k(args[1])
                .is_some_and(|(_, k)| k < u64::from(SLOT_STRIDES_COUNT))
                || self
                    .int_k(args[2])
                    .is_some_and(|(_, k)| k < u64::from(SLOT_STRIDES_COUNT)))
    }

    /// Hoists duplicated host-table loads and uniform descriptor handle chains
    /// from sibling branches to their dominator-tree LCA.
    pub(super) fn hoist_sibling_invariants(&mut self, tree: &Tree) -> bool {
        if tree.order.len() < 3 {
            return false;
        }
        let n_insts = self.insts.len();
        let n_blocks = self.blocks.len();

        let bounds = self.opt_bounds(None, None);
        let annotate_fn = bounds.annotate_fn;
        let binding_fn = bounds.binding_fn;

        let mut def_block = vec![usize::MAX; n_insts];
        for &b in &tree.order {
            for &id in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                def_block[id as usize] = b;
            }
        }
        let depth = dom_depths(tree, n_blocks);

        // Assign structural value numbers in RPO order.
        let mut inst_vn: Vec<Option<u32>> = vec![None; n_insts];
        let mut vn_map: FxMap<StructKey, u32> = FxMap::default();
        // Root priority: 0 = not a root, 1 = cheap handle builder, 2 = memory/table read.
        let mut vn_priority: Vec<u8> = Vec::new();
        let mut vn_insts: Vec<Vec<u32>> = Vec::new();

        // Track workgroup/memory barriers so register-pressure budgeting never stretches
        // cheap handle live ranges across a barrier.
        let mut block_has_barrier = vec![false; n_blocks];
        let mut inst_after_barrier = vec![false; n_insts];
        for &b in &tree.order {
            let mut seen_barrier = false;
            for &id in &self.blocks[b].body {
                if seen_barrier {
                    inst_after_barrier[id as usize] = true;
                }
                if let Op::Call(f, _) = self.insts[id as usize].op
                    && self.funcs[f as usize].name == "dx.op.barrier"
                {
                    seen_barrier = true;
                    block_has_barrier[b] = true;
                }
            }
        }

        for &b in &tree.order {
            for &id in &self.blocks[b].body {
                let inst = &self.insts[id as usize];
                if self.is_void(inst.ty) {
                    continue;
                }
                let to_vn = |v: V| -> OpVn {
                    match v {
                        V::Inst(oi) => match inst_vn[oi as usize] {
                            Some(vn) => OpVn::Vn(vn),
                            None => OpVn::Raw(v),
                        },
                        other => OpVn::Raw(other),
                    }
                };

                let (key, priority) = match &inst.op {
                    Op::Bin(op, a, b_op)
                        if self.int_bits(inst.ty).is_some()
                            && matches!(
                                op,
                                Bin::Add
                                    | Bin::Sub
                                    | Bin::Shl
                                    | Bin::LShr
                                    | Bin::And
                                    | Bin::Or
                                    | Bin::Xor
                            ) =>
                    {
                        let (va, vb) = (to_vn(*a), to_vn(*b_op));
                        let (va, vb) = if matches!(op, Bin::Add | Bin::And | Bin::Or | Bin::Xor) {
                            canonical_pair(va, vb)
                        } else {
                            (va, vb)
                        };
                        (StructKey::Bin(*op as u8, inst.ty, va, vb), 0u8)
                    }
                    Op::Cast(op, x)
                        if matches!(
                            op,
                            Cast::Bitcast | Cast::ZExt | Cast::SExt | Cast::Trunc
                        ) =>
                    {
                        (StructKey::Cast(*op as u8, inst.ty, to_vn(*x)), 0u8)
                    }
                    Op::Cmp(p, a, b_op) => {
                        let (va, vb) = (to_vn(*a), to_vn(*b_op));
                        let (va, vb) = if matches!(*p, pred::EQ | pred::NE | pred::OEQ | pred::UNE) {
                            canonical_pair(va, vb)
                        } else {
                            (va, vb)
                        };
                        (StructKey::Cmp(*p, va, vb), 0u8)
                    }
                    Op::Select(c, t, f) => (
                        StructKey::Select(inst.ty, to_vn(*c), to_vn(*t), to_vn(*f)),
                        0u8,
                    ),
                    Op::Extract(src, ch) => (StructKey::Extract(to_vn(*src), *ch), 0u8),
                    Op::Call(f, args) => {
                        let full = self.funcs[*f as usize].name.as_str();
                        let name = full.strip_prefix("dx.op.").unwrap_or(full);
                        if name == "binary.i32"
                            && args.len() == 3
                            && self.int_k(args[0]).is_some_and(|(_, op)| op == 40)
                        {
                            let (va, vb) = canonical_pair(to_vn(args[1]), to_vn(args[2]));
                            (StructKey::Call(*f, vec![to_vn(args[0]), va, vb]), 0u8)
                        } else if name.starts_with("cbufferLoadLegacy")
                            || name.starts_with("getDimensions")
                        {
                            (
                                StructKey::Call(*f, args.iter().map(|&a| to_vn(a)).collect()),
                                2u8,
                            )
                        } else if name == "annotateHandle" {
                            (
                                StructKey::Call(*f, args.iter().map(|&a| to_vn(a)).collect()),
                                1u8,
                            )
                        } else if name == "createHandleFromHeap"
                            && args.len() == 4
                            && self.int_k(args[3]).is_some_and(|(_, nu)| nu == 0)
                            && self.is_wave_uniform(args[1])
                        {
                            (
                                StructKey::Call(*f, args.iter().map(|&a| to_vn(a)).collect()),
                                1u8,
                            )
                        } else if name == "rawBufferLoad.f32"
                            && args.len() == 6
                            && self.int_k(args[0]).is_some_and(|(_, op)| op == 139)
                            && let Some(slot) =
                                self.root_srv_slot(args[1], annotate_fn, binding_fn)
                        {
                            let safe = match u8::try_from(slot) {
                                Ok(SLOT_TABLES) => self.is_safe_table_offset(args[2], 8),
                                Ok(SLOT_SHIFTS | SLOT_STRIDES) => {
                                    self.is_safe_clamped_slot_byte(args[2])
                                }
                                _ => false,
                            };
                            if !safe {
                                continue;
                            }
                            (
                                StructKey::Call(*f, args.iter().map(|&a| to_vn(a)).collect()),
                                2u8,
                            )
                        } else {
                            continue;
                        }
                    }
                    _ => continue,
                };

                let vn = if let Some(&existing) = vn_map.get(&key) {
                    vn_priority[existing as usize] = vn_priority[existing as usize].max(priority);
                    existing
                } else {
                    let vn = vn_insts.len() as u32;
                    vn_map.insert(key.clone(), vn);
                    vn_priority.push(priority);
                    vn_insts.push(Vec::new());
                    vn
                };
                inst_vn[id as usize] = Some(vn);
                vn_insts[vn as usize].push(id);
            }
        }

        let num_vns = vn_insts.len();
        if num_vns == 0 {
            return false;
        }

        // Collect eligible root VNs and apply a live-value register-pressure budget so
        // hoisting deduplicates high-value memory reads without flooding entry block 0
        // or stretching cheap handle live ranges across barriers/distant branches.
        const MAX_HOIST_ENTRY: u32 = 10;
        const MAX_HOIST_PER_LCA: u32 = 12;
        const MAX_HOIST_TOTAL: u32 = 32;

        let crosses_barrier = |lca: usize, inst_id: u32| -> bool {
            let b = def_block[inst_id as usize];
            if inst_after_barrier[inst_id as usize] {
                return true;
            }
            let mut cur = tree.idom[b];
            while cur != lca && cur != usize::MAX {
                if block_has_barrier[cur] {
                    return true;
                }
                cur = tree.idom[cur];
            }
            false
        };

        struct Cand {
            vn: usize,
            lca: usize,
            priority: u8,
            occs: usize,
            max_dist: u32,
        }
        let mut cands: Vec<Cand> = Vec::new();
        for vn in 0..num_vns {
            let priority = vn_priority[vn];
            if priority == 0 || vn_insts[vn].len() < 2 {
                continue;
            }
            let first_b = def_block[vn_insts[vn][0] as usize];
            let mut lca = first_b;
            for &id in &vn_insts[vn][1..] {
                lca = dom_lca(&tree.idom, &depth, lca, def_block[id as usize]);
            }
            // If an occurrence already lives in `lca`, dominator GVN (`REUSE`/`FIXED`)
            // handles it without moving anything.
            if vn_insts[vn].iter().any(|&id| def_block[id as usize] == lca) {
                continue;
            }
            let max_dist = vn_insts[vn]
                .iter()
                .map(|&id| depth[def_block[id as usize]].saturating_sub(depth[lca]))
                .max()
                .unwrap_or(0);
            let any_barrier = vn_insts[vn].iter().any(|&id| crosses_barrier(lca, id));
            // Cheap descriptor handle builders (`createHandleFromHeap`, `annotateHandle`):
            // never stretch live ranges across workgroup barriers or > 2 dom-tree levels.
            if priority == 1 && (any_barrier || max_dist > 2) {
                continue;
            }
            // Memory reads: avoid hoisting 2-3 occurrence loads across a barrier all the
            // way into entry block 0.
            if priority == 2 && lca == 0 && any_barrier && vn_insts[vn].len() < 4 {
                continue;
            }
            cands.push(Cand {
                vn,
                lca,
                priority,
                occs: vn_insts[vn].len(),
                max_dist,
            });
        }
        if cands.is_empty() {
            return false;
        }
        cands.sort_unstable_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| b.occs.cmp(&a.occs))
                .then_with(|| a.max_dist.cmp(&b.max_dist))
                .then_with(|| a.vn.cmp(&b.vn))
        });

        let mut need_block: Vec<Option<usize>> = vec![None; num_vns];
        let mut block_count = vec![0u32; n_blocks];
        let mut total_hoisted = 0u32;
        let mut any_needed = false;
        for c in cands {
            let cap = if c.lca == 0 {
                MAX_HOIST_ENTRY
            } else {
                MAX_HOIST_PER_LCA
            };
            if total_hoisted >= MAX_HOIST_TOTAL || block_count[c.lca] >= cap {
                continue;
            }
            need_block[c.vn] = Some(c.lca);
            block_count[c.lca] += 1;
            total_hoisted += 1;
            any_needed = true;
        }
        if !any_needed {
            return false;
        }

        // Propagate hoisting demand backwards (high VN -> low VN) to eligible
        // operand VNs that do not already have an occurrence dominating the user's target.
        for vn in (0..num_vns).rev() {
            let Some(target) = need_block[vn] else {
                continue;
            };
            let rep = vn_insts[vn][0];
            for_each_operand(&self.insts[rep as usize].op, |v| {
                let V::Inst(op_id) = v else { return };
                let Some(op_vn) = inst_vn[op_id as usize] else {
                    return;
                };
                // If an existing occurrence of `op_vn` already dominates `target`,
                // we can reuse it directly without hoisting `op_vn`.
                if vn_insts[op_vn as usize]
                    .iter()
                    .any(|&cand| dominates(&tree.idom, def_block[cand as usize], target))
                {
                    return;
                }
                // Otherwise `op_vn` must also be hoisted to a block dominating both
                // `target` and all of `op_vn`'s own occurrences.
                let mut op_lca = target;
                for &cand in &vn_insts[op_vn as usize] {
                    op_lca = dom_lca(&tree.idom, &depth, op_lca, def_block[cand as usize]);
                }
                need_block[op_vn as usize] = Some(match need_block[op_vn as usize] {
                    Some(prev) => dom_lca(&tree.idom, &depth, prev, op_lca),
                    None => op_lca,
                });
            });
        }

        // Hoist in ascending VN order (dependencies before users).
        let mut hoisted_val: Vec<Option<V>> = vec![None; num_vns];
        let mut repl: Vec<Option<V>> = vec![None; n_insts];
        let mut any_hoisted = false;

        for vn in 0..num_vns {
            let Some(target) = need_block[vn] else {
                continue;
            };
            let rep = vn_insts[vn][0];
            let rep_ty = self.insts[rep as usize].ty;
            let mut new_op = self.insts[rep as usize].op.clone();

            let mut operands_ok = true;
            map_operands(&mut new_op, |v| {
                let V::Inst(op_id) = v else {
                    return v;
                };
                if let Some(op_vn) = inst_vn[op_id as usize] {
                    if let Some(hv) = hoisted_val[op_vn as usize] {
                        return hv;
                    }
                    if let Some(&dom_id) = vn_insts[op_vn as usize]
                        .iter()
                        .find(|&&cand| dominates(&tree.idom, def_block[cand as usize], target))
                    {
                        return V::Inst(dom_id);
                    }
                    operands_ok = false;
                    return v;
                }
                if !dominates(&tree.idom, def_block[op_id as usize], target) {
                    operands_ok = false;
                }
                v
            });
            if !operands_ok {
                continue;
            }

            let new_id = self.insts.len() as u32;
            self.insts.push(Inst {
                ty: rep_ty,
                op: new_op,
            });
            self.blocks[target].body.push(new_id);
            let hv = V::Inst(new_id);
            hoisted_val[vn] = Some(hv);
            for &old_id in &vn_insts[vn] {
                repl[old_id as usize] = Some(hv);
            }
            any_hoisted = true;
        }

        if !any_hoisted {
            return false;
        }

        let repl_len = repl.len();
        let resolve_old = |v: V| -> V {
            let mut cur = v;
            while let V::Inst(i) = cur {
                if (i as usize) >= repl_len {
                    break;
                }
                match repl[i as usize] {
                    Some(r) => cur = r,
                    None => break,
                }
            }
            cur
        };

        for blk in &mut self.blocks {
            blk.body
                .retain(|&i| (i as usize) >= repl_len || repl[i as usize].is_none());
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve_old(c), t, f));
            }
        }
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for blk in blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut insts[i as usize].op, resolve_old);
            }
        }
        true
    }
}
