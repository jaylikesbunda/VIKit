// Ported from Velox (GPL-3.0-or-later), adapted for larp-shader.
//! Late register-pressure sinking and handle rematerialization.
//!
//! Runs once at the end of `optimise_with_threads` (after LICM, dominator GVN,
//! LCA hoisting, and load vectorization) to shorten live ranges of cheap
//! descriptor handles (`createHandleFromHeap`, `annotateHandle`) and pure
//! integer index/offset ALU without undoing LICM or violating DXIL dominance
//! and wave-uniformity rules:
//!
//! 1. **Exact sinking (`sink_to_lca`)**: walks reachable blocks in reverse RPO
//!    and instructions bottom-to-top, moving cheap handle builders and integer
//!    offset/address ALU down to `lca(use_blocks)` whenever `lca` is strictly
//!    dominated by `def_block` and enters no new natural loop
//!    (`loops(lca) ⊆ loops(def_block)`).
//! 2. **Handle rematerialization (`rematerialize_handles`)**: when a heap handle
//!    chain (`annotateHandle(createHandleFromHeap(...))`) remains in entry
//!    block 0 or before a `dx.op.barrier` because it feeds 1..=4 distant or
//!    post-barrier use sites, clones its tiny (`<= 6`-inst) pure builder slice
//!    immediately before each post-barrier / distant use so the handle is not
//!    kept live across barriers or across the whole shader.

use std::collections::HashMap as FxMap;

use super::super::{Bin, Cast, Inst, Module, Op, Term, V, for_each_operand};
use super::{Tree, dominates, map_operands, successors};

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

/// Computes the sorted list of natural-loop headers enclosing each reachable block.
pub(super) fn compute_block_loops(m: &Module, tree: &Tree) -> Vec<Vec<usize>> {
    let n = m.blocks.len();
    let mut loops: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut stack = Vec::new();
    let mut visited = vec![false; n];
    for &b in &tree.order {
        for &s in successors(m.blocks[b].term).iter() {
            if !dominates(&tree.idom, s, b) {
                continue;
            }
            // Natural loop with header `s` and latch `b`.
            visited.fill(false);
            visited[s] = true;
            loops[s].push(s);
            if b != s {
                visited[b] = true;
                loops[b].push(s);
                stack.push(b);
                while let Some(cur) = stack.pop() {
                    for &p in &tree.preds[cur] {
                        if !visited[p] {
                            visited[p] = true;
                            loops[p].push(s);
                            stack.push(p);
                        }
                    }
                }
            }
        }
    }
    for l in &mut loops {
        l.sort_unstable();
        l.dedup();
    }
    loops
}

fn loops_subset(sub: &[usize], sup: &[usize]) -> bool {
    sub.iter().all(|h| sup.binary_search(h).is_ok())
}

impl Module {
    fn is_barrier_inst(&self, id: u32) -> bool {
        matches!(
            self.insts[id as usize].op,
            Op::Call(f, _) if self.funcs[f as usize].name == "dx.op.barrier"
        )
    }

    fn is_heap_handle_call(&self, id: u32) -> bool {
        matches!(
            self.insts[id as usize].op,
            Op::Call(f, _) if self.funcs[f as usize].name == "dx.op.createHandleFromHeap"
        )
    }

    fn is_heap_annotate_call(&self, id: u32) -> bool {
        if let Op::Call(f, ref args) = self.insts[id as usize].op
            && self.funcs[f as usize].name == "dx.op.annotateHandle"
            && let Some(&V::Inst(src)) = args.get(1)
        {
            self.is_heap_handle_call(src)
        } else {
            false
        }
    }

    fn is_pure_int_binary_call(&self, id: u32) -> bool {
        matches!(
            &self.insts[id as usize].op,
            Op::Call(f, args)
                if self.funcs[*f as usize].name == "dx.op.binary.i32"
                    && args.len() == 3
                    && self
                        .int_k(args[0])
                        .is_some_and(|(_, op)| matches!(op, 37..=40))
        )
    }

    fn is_pure_unary_or_cbv_call(&self, id: u32) -> bool {
        let Op::Call(f, ref args) = self.insts[id as usize].op else {
            return false;
        };
        let Some(func) = self.funcs.get(f as usize) else {
            return false;
        };
        let name = func.name.as_str();
        let short = name.strip_prefix("dx.op.").unwrap_or(name);
        if short.starts_with("cbufferLoadLegacy.") {
            // Only constant-row CBV loads (0 VGPR operands, foldable into c[bank][imm]).
            return args.get(2).is_some_and(|&row| self.int_k(row).is_some());
        }
        if short.starts_with("unaryBits.")
            || short.starts_with("isSpecialFloat.")
            || matches!(short, "legacyF16ToF32" | "legacyF32ToF16")
        {
            return true;
        }
        if short.starts_with("unary.") {
            // Exclude quad derivatives (DerivCoarseX/Y=83..84, DerivFineX/Y=85..86),
            // which must never sink across divergent branches in pixel shaders.
            return !args
                .first()
                .and_then(|&a| self.int_k(a))
                .is_some_and(|(_, op)| matches!(op, 83..=86));
        }
        false
    }

    fn is_const_cbuf_extract(&self, src: V) -> bool {
        let V::Inst(sid) = src else {
            return false;
        };
        matches!(
            self.insts.get(sid as usize).map(|i| &i.op),
            Some(Op::Call(f, args))
                if self
                    .funcs
                    .get(*f as usize)
                    .is_some_and(|func| func.name.starts_with("dx.op.cbufferLoadLegacy."))
                    && args.get(2).is_some_and(|&row| self.int_k(row).is_some())
        )
    }

    /// Cheap, pure, lane-safe ops that may be sunk downward to `lca(use_blocks)`.
    /// In `expanded` mode, extra ops are restricted to `<= 1` VGPR operand so
    /// sinking is strictly monotonic with respect to live register count.
    fn is_sinkable_op(&self, id: u32, expanded: bool) -> bool {
        let inst = &self.insts[id as usize];
        if self.is_void(inst.ty) {
            return false;
        }
        match &inst.op {
            Op::Bin(
                Bin::Add
                | Bin::Sub
                | Bin::Shl
                | Bin::LShr
                | Bin::AShr
                | Bin::And
                | Bin::Or
                | Bin::Xor,
                a,
                b,
            ) => {
                self.int_bits(inst.ty).is_some()
                    || (expanded && (!matches!(a, V::Inst(_)) || !matches!(b, V::Inst(_))))
            }
            Op::Bin(Bin::Mul, a, b) if expanded => {
                !matches!(a, V::Inst(_)) || !matches!(b, V::Inst(_))
            }
            Op::Bin(Bin::SDiv, a, b) if expanded => {
                self.int_bits(inst.ty).is_none()
                    && (!matches!(a, V::Inst(_)) || !matches!(b, V::Inst(_)))
            }
            Op::Cast(Cast::Bitcast | Cast::ZExt | Cast::SExt | Cast::Trunc, _) => true,
            Op::Cast(_, _) if expanded => true,
            Op::Cmp(_, a, b) => {
                self.int_bits(self.type_of(*a)).is_some()
                    || (expanded && (!matches!(a, V::Inst(_)) || !matches!(b, V::Inst(_))))
            }
            Op::Select(_, t, f) => {
                self.int_bits(inst.ty).is_some()
                    || (expanded && !matches!(t, V::Inst(_)) && !matches!(f, V::Inst(_)))
            }
            Op::Extract(src, _) if expanded => self.is_const_cbuf_extract(*src),
            Op::Call(_, _) => {
                self.is_heap_handle_call(id)
                    || self.is_heap_annotate_call(id)
                    || self.is_pure_int_binary_call(id)
                    || (expanded && self.is_pure_unary_or_cbv_call(id))
            }
            _ => false,
        }
    }

    /// Cheap handle-setup op allowed inside a `<= 6`-inst rematerialization slice.
    fn is_remat_slice_op(&self, id: u32) -> bool {
        if self.is_heap_handle_call(id)
            || self.is_heap_annotate_call(id)
            || self.is_pure_int_binary_call(id)
        {
            return true;
        }
        let inst = &self.insts[id as usize];
        match &inst.op {
            Op::Select(_, _, _) => self.int_bits(inst.ty).is_some(),
            Op::Cmp(_, a, _) => self.int_bits(self.type_of(*a)).is_some(),
            Op::Cast(Cast::Bitcast | Cast::ZExt | Cast::SExt | Cast::Trunc, _) => true,
            Op::Bin(
                Bin::Add | Bin::Sub | Bin::Shl | Bin::LShr | Bin::And | Bin::Or | Bin::Xor,
                a,
                b,
            ) if self.int_bits(inst.ty).is_some() => {
                self.int_k(*a).is_some() || self.int_k(*b).is_some()
            }
            _ => false,
        }
    }

    /// Sinks cheap descriptor handles and integer offset ALU to `lca(uses)` and
    /// rematerializes block-0 / pre-barrier heap handle chains at distant or
    /// post-barrier uses.
    pub(super) fn sink_and_rematerialize(&mut self) -> bool {
        if self.blocks.is_empty() || self.insts.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        if tree.order.is_empty() {
            return false;
        }
        let block_loops = compute_block_loops(self, &tree);
        let depth = dom_depths(&tree, self.blocks.len());

        let expanded = crate::emit::sink_expand();
        let sunk = if tree.order.len() >= 2 {
            let mut moved = self.sink_to_lca(&tree, &depth, &block_loops, expanded);
            if moved && expanded {
                moved |= self.sink_to_lca(&tree, &depth, &block_loops, expanded);
            }
            moved
        } else {
            false
        };
        let remat = self.rematerialize_handles(&tree, &depth, &block_loops);
        sunk || remat
    }

    fn sink_to_lca(
        &mut self,
        tree: &Tree,
        depth: &[u32],
        block_loops: &[Vec<usize>],
        expanded: bool,
    ) -> bool {
        let n_insts = self.insts.len();
        let n_blocks = self.blocks.len();

        let mut def_block = vec![usize::MAX; n_insts];
        // Per instruction: list of `(user_inst_or_sentinel, use_block)`.
        // `u32::MAX` marks a Phi or Terminator use whose block cannot change.
        let mut use_sites: Vec<Vec<(u32, usize)>> = vec![Vec::new(); n_insts];

        for &b in &tree.order {
            for &id in &self.blocks[b].phis {
                def_block[id as usize] = b;
                if let Op::Phi(ref inc) = self.insts[id as usize].op {
                    for &(v, pred_b) in inc {
                        if let V::Inst(op_id) = v
                            && (op_id as usize) < n_insts
                        {
                            use_sites[op_id as usize].push((u32::MAX, pred_b));
                        }
                    }
                }
            }
            for &id in &self.blocks[b].body {
                def_block[id as usize] = b;
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(op_id) = v
                        && (op_id as usize) < n_insts
                    {
                        use_sites[op_id as usize].push((id, b));
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(c_id), _, _)) = self.blocks[b].term
                && (c_id as usize) < n_insts
            {
                use_sites[c_id as usize].push((u32::MAX, b));
            }
        }

        let mut moved = vec![false; n_insts];
        let mut prepend: Vec<Vec<u32>> = vec![Vec::new(); n_blocks];
        let mut any_moved = false;

        // Walk reverse RPO and reverse body order so users sink before their operands.
        for &b in tree.order.iter().rev() {
            for &id in self.blocks[b].body.iter().rev() {
                if !self.is_sinkable_op(id, expanded) {
                    continue;
                }
                let sites = &use_sites[id as usize];
                if sites.is_empty() {
                    continue;
                }
                let mut lca = sites[0].1;
                let mut valid = lca < n_blocks && (lca == 0 || tree.idom[lca] != usize::MAX);
                for &(_, ub) in &sites[1..] {
                    if ub >= n_blocks || (ub != 0 && tree.idom[ub] == usize::MAX) {
                        valid = false;
                        break;
                    }
                    lca = dom_lca(&tree.idom, depth, lca, ub);
                }
                if !valid || lca == b {
                    continue;
                }
                if !dominates(&tree.idom, b, lca) {
                    continue;
                }
                if !loops_subset(&block_loops[lca], &block_loops[b]) {
                    continue;
                }

                moved[id as usize] = true;
                def_block[id as usize] = lca;
                prepend[lca].push(id);
                any_moved = true;

                // Update every operand's use site for `id` so operands can cascade downward.
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(op_id) = v
                        && (op_id as usize) < n_insts
                    {
                        for (user, ub) in &mut use_sites[op_id as usize] {
                            if *user == id {
                                *ub = lca;
                            }
                        }
                    }
                });
            }
        }

        if !any_moved {
            return false;
        }

        for &b in &tree.order {
            if self.blocks[b].body.iter().any(|&id| moved[id as usize]) {
                self.blocks[b].body.retain(|&id| !moved[id as usize]);
            }
            if !prepend[b].is_empty() {
                prepend[b].reverse();
                let mut new_body = Vec::with_capacity(prepend[b].len() + self.blocks[b].body.len());
                new_body.extend_from_slice(&prepend[b]);
                new_body.extend_from_slice(&self.blocks[b].body);
                self.blocks[b].body = new_body;
            }
        }
        true
    }

    fn rematerialize_handles(
        &mut self,
        tree: &Tree,
        _depth: &[u32],
        block_loops: &[Vec<usize>],
    ) -> bool {
        const MAX_REMAT_TARGETS: usize = 2;
        const MAX_SLICE_INSTS: usize = 4;

        let n_insts = self.insts.len();
        let n_blocks = self.blocks.len();

        let mut def_block = vec![usize::MAX; n_insts];
        let mut def_pos = vec![0usize; n_insts];
        let mut block_barriers: Vec<Vec<usize>> = vec![Vec::new(); n_blocks];
        let mut phi_used = vec![false; n_insts];
        // Per instruction: list of `(user_block, user_pos, user_id)` in body order.
        let mut body_uses: Vec<Vec<(usize, usize, u32)>> = vec![Vec::new(); n_insts];
        // Track whether a `createHandleFromHeap` is wrapped by an `annotateHandle`.
        let mut wrapped_handle = vec![false; n_insts];

        for &b in &tree.order {
            for &id in &self.blocks[b].phis {
                def_block[id as usize] = b;
                if let Op::Phi(ref inc) = self.insts[id as usize].op {
                    for &(v, _) in inc {
                        if let V::Inst(op_id) = v
                            && (op_id as usize) < n_insts
                        {
                            phi_used[op_id as usize] = true;
                        }
                    }
                }
            }
            for (pos, &id) in self.blocks[b].body.iter().enumerate() {
                def_block[id as usize] = b;
                def_pos[id as usize] = pos;
                if self.is_barrier_inst(id) {
                    block_barriers[b].push(pos);
                }
                if self.is_heap_annotate_call(id)
                    && let Op::Call(_, ref args) = self.insts[id as usize].op
                    && let V::Inst(src) = args[1]
                    && (src as usize) < n_insts
                {
                    wrapped_handle[src as usize] = true;
                }
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(op_id) = v
                        && (op_id as usize) < n_insts
                    {
                        body_uses[op_id as usize].push((b, pos, id));
                    }
                });
            }
        }

        let crosses_barrier = |def_b: usize, def_p: usize, use_b: usize, use_p: usize| -> bool {
            if use_b == def_b {
                return block_barriers[def_b]
                    .iter()
                    .any(|&bp| bp > def_p && bp < use_p);
            }
            if block_barriers[def_b].iter().any(|&bp| bp > def_p) {
                return true;
            }
            if block_barriers[use_b].iter().any(|&bp| bp < use_p) {
                return true;
            }
            let mut cur = tree.idom[use_b];
            while cur != def_b && cur != usize::MAX {
                if !block_barriers[cur].is_empty() {
                    return true;
                }
                cur = tree.idom[cur];
            }
            false
        };

        // Plan insertions per block: `(insert_before_pos, cloned_inst_ids)` plus
        // per-user operand replacements `(user_id, old_v, new_v)`.
        let mut inserts: Vec<Vec<(usize, Vec<u32>)>> = vec![Vec::new(); n_blocks];
        let mut rewrites: Vec<(u32, V, V)> = Vec::new();
        let mut any_remat = false;

        for &def_b in &tree.order {
            let body_len = self.blocks[def_b].body.len();
            for pos in 0..body_len {
                let root = self.blocks[def_b].body[pos];
                let is_cand = self.is_heap_annotate_call(root)
                    || (self.is_heap_handle_call(root) && !wrapped_handle[root as usize]);
                if !is_cand || phi_used[root as usize] {
                    continue;
                }
                let uses = &body_uses[root as usize];
                if uses.is_empty() {
                    continue;
                }

                // Only rematerialize handle chains that genuinely cross a `dx.op.barrier`
                // (never clone entry-block handles across ordinary non-barrier branches,
                // which bloated Mesh shader DXIL handle counts 3x and hurt L1I cache).
                let mut targets: Vec<(usize, usize, Vec<u32>)> = Vec::new();
                let mut by_block: FxMap<usize, (usize, Vec<u32>)> = FxMap::default();
                for &(ub, up, uid) in uses {
                    if !loops_subset(&block_loops[ub], &block_loops[def_b]) {
                        continue;
                    }
                    if !crosses_barrier(def_b, pos, ub, up) {
                        continue;
                    }
                    let entry = by_block.entry(ub).or_insert_with(|| (up, Vec::new()));
                    entry.0 = entry.0.min(up);
                    entry.1.push(uid);
                }
                if by_block.is_empty() || by_block.len() > MAX_REMAT_TARGETS {
                    continue;
                }
                for (ub, (min_pos, uids)) in by_block {
                    targets.push((ub, min_pos, uids));
                }
                targets.sort_unstable_by_key(|&(ub, min_pos, _)| (ub, min_pos));

                // Collect the tiny pure handle-builder slice inside `def_b` feeding `root`.
                let mut slice: Vec<u32> = Vec::new();
                let mut stack = vec![root];
                let mut slice_ok = true;
                while let Some(cur) = stack.pop() {
                    if slice.contains(&cur) {
                        continue;
                    }
                    if slice.len() >= MAX_SLICE_INSTS {
                        slice_ok = false;
                        break;
                    }
                    slice.push(cur);
                    for_each_operand(&self.insts[cur as usize].op, |v| {
                        if let V::Inst(op_id) = v
                            && (op_id as usize) < n_insts
                            && def_block[op_id as usize] == def_b
                            && self.is_remat_slice_op(op_id)
                        {
                            stack.push(op_id);
                        }
                    });
                }
                if !slice_ok {
                    continue;
                }
                // All slice instructions belong to `def_b`, so `def_pos` order is topological.
                slice.sort_unstable_by_key(|&id| def_pos[id as usize]);

                for (ub, insert_pos, uids) in targets {
                    let mut clone_map: FxMap<u32, V> = FxMap::default();
                    let mut cloned_ids = Vec::with_capacity(slice.len());
                    for &sid in &slice {
                        let ty = self.insts[sid as usize].ty;
                        let mut op = self.insts[sid as usize].op.clone();
                        map_operands(&mut op, |v| match v {
                            V::Inst(oi) => clone_map.get(&oi).copied().unwrap_or(v),
                            other => other,
                        });
                        let new_id = self.insts.len() as u32;
                        self.insts.push(Inst { ty, op });
                        clone_map.insert(sid, V::Inst(new_id));
                        cloned_ids.push(new_id);
                    }
                    let new_root = clone_map[&root];
                    inserts[ub].push((insert_pos, cloned_ids));
                    for uid in uids {
                        rewrites.push((uid, V::Inst(root), new_root));
                    }
                    any_remat = true;
                }
            }
        }

        if !any_remat {
            return false;
        }

        for (uid, old_v, new_v) in rewrites {
            map_operands(&mut self.insts[uid as usize].op, |v| {
                if v == old_v { new_v } else { v }
            });
        }

        for &b in &tree.order {
            if inserts[b].is_empty() {
                continue;
            }
            inserts[b].sort_unstable_by_key(|&(pos, _)| pos);
            let old_body = std::mem::take(&mut self.blocks[b].body);
            let extra: usize = inserts[b].iter().map(|(_, ids)| ids.len()).sum();
            let mut new_body = Vec::with_capacity(old_body.len() + extra);
            let mut ins_idx = 0usize;
            for (pos, id) in old_body.into_iter().enumerate() {
                while ins_idx < inserts[b].len() && inserts[b][ins_idx].0 == pos {
                    new_body.extend_from_slice(&inserts[b][ins_idx].1);
                    ins_idx += 1;
                }
                new_body.push(id);
            }
            while ins_idx < inserts[b].len() {
                new_body.extend_from_slice(&inserts[b][ins_idx].1);
                ins_idx += 1;
            }
            self.blocks[b].body = new_body;
        }

        true
    }
}
