//! Loops that count to a literal: a loop whose one back edge is taken on a
//! compare of a counter with a constant, where the counter starts at a
//! constant and is stepped by a constant once a pass, ends after a number
//! of passes the code states. The lowering leaves the iteration limit
//! (`lower::LOOP_LIMIT`) off such a loop: the limit is for a loop whose end
//! depends on data, and it cut these short where the title counts past it
//! (three pixel programs that take 1,024 samples a pixel were left after
//! 128: a run's loop report).
//!
//! The shape, on the IR's values: the header has one back edge, from a
//! block that ends in `s_cbranch_scc0` or `s_cbranch_scc1`; SCC there is
//! made by `s_cmp_*` or `s_cmpk_*` (32 bits) of a value with a constant;
//! that value is one of the header's joins plus a constant (through
//! `s_add_*`, `s_sub_*`, `s_addk_i32` of constants and plain copies: a
//! loop the title's compiler unrolled steps its counter several times a
//! pass), and the join takes a constant from every entry and itself plus a
//! constant from the back edge. The values are SSA, so each is that
//! function of the join wherever its instruction stands in the loop; a
//! scalar instruction runs in every thread that reaches it
//! (`structure::Structured::guards`), so every thread makes the same
//! passes.

use std::collections::HashMap;

use crate::gfx10::{Fields, Operand};
use crate::ir::{Exit, Inst, Program, Reg, Value};

/// The most passes a count is followed for. A loop that counts further is
/// not told from one that does not end, and keeps the limit.
const FOLLOWED: u32 = 1 << 20;

#[derive(Clone, Copy)]
enum Rel {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

fn holds(rel: Rel, signed: bool, a: u32, b: u32) -> bool {
    let order = if signed { (a as i32).cmp(&(b as i32)) } else { a.cmp(&b) };
    match rel {
        Rel::Eq => order.is_eq(),
        Rel::Ne => order.is_ne(),
        Rel::Gt => order.is_gt(),
        Rel::Ge => order.is_ge(),
        Rel::Lt => order.is_lt(),
        Rel::Le => order.is_le(),
    }
}

fn immediate(op: Operand) -> Option<u32> {
    match op {
        // (the integers 0 to 64 and -1 to -16; not the floats and the flags)
        Operand::Const(c @ 128..=208) => crate::resource::inline(c),
        Operand::Literal(n) => Some(n),
        _ => None,
    }
}

/// A 32-bit scalar compare of a register with a constant: the relation,
/// whether it is signed, the constant, and the register's value.
fn compare(inst: &Inst) -> Option<(Rel, bool, u32, Value)> {
    let name = inst.name();
    let (immediate_form, rest) = match name.strip_prefix("s_cmpk_") {
        Some(rest) => (true, rest),
        None => (false, name.strip_prefix("s_cmp_")?),
    };
    let (rel, ty) = rest.split_once('_')?;
    let signed = match ty {
        "i32" => true,
        "u32" => false,
        _ => return None,
    };
    let rel = match rel {
        "eq" => Rel::Eq,
        "lg" => Rel::Ne,
        "gt" => Rel::Gt,
        "ge" => Rel::Ge,
        "lt" => Rel::Lt,
        "le" => Rel::Le,
        _ => return None,
    };
    let Fields::Sop { src, imm, .. } = &inst.fields else { return None };
    let k = match (immediate_form, src.as_slice(), imm) {
        (true, [Operand::Scalar { dwords: 1, .. }], Some(k)) => {
            if signed {
                *k as i16 as i32 as u32
            } else {
                u32::from(*k)
            }
        }
        (false, [Operand::Scalar { dwords: 1, .. }, k], _) => immediate(*k)?,
        _ => return None,
    };
    let [(Reg::S(_), v)] = inst.reads.as_slice() else { return None };
    Some((rel, signed, k, *v))
}

fn bounded_compare(inst: &Inst) -> Option<(Rel, bool, Value, Value)> {
    let name = inst.name().strip_prefix("s_cmp_")?;
    let (rel, signed) = match name {
        "lt_u32" => (Rel::Lt, false),
        "le_u32" => (Rel::Le, false),
        "lt_i32" => (Rel::Lt, true),
        "le_i32" => (Rel::Le, true),
        _ => return None,
    };
    let Fields::Sop { src, .. } = &inst.fields else { return None };
    let [Operand::Scalar { code: a, dwords: 1 }, Operand::Scalar { code: b, dwords: 1 }] = src.as_slice() else {
        return None;
    };
    if *a >= 104 || *b >= 104 {
        return None;
    }
    Some((rel, signed, inst.read(Reg::S(*a))?, inst.read(Reg::S(*b))?))
}

/// A register stepped by a constant: the value stepped and the step.
fn stepped(inst: &Inst) -> Option<(Value, u32)> {
    let Fields::Sop { src, imm, .. } = &inst.fields else { return None };
    let [(Reg::S(_), from)] = inst.reads.as_slice() else { return None };
    let step = match (inst.name(), src.as_slice(), imm) {
        ("s_add_i32" | "s_add_u32", [Operand::Scalar { dwords: 1, .. }, k], _)
        | ("s_add_i32" | "s_add_u32", [k, Operand::Scalar { dwords: 1, .. }], _) => immediate(*k)?,
        ("s_sub_i32" | "s_sub_u32", [Operand::Scalar { dwords: 1, .. }, k], _) => immediate(*k)?.wrapping_neg(),
        ("s_addk_i32", [], Some(k)) => *k as i16 as i32 as u32,
        _ => return None,
    };
    (step != 0).then_some((*from, step))
}

/// A program's values by the instruction that makes each.
pub(super) struct Counted<'a> {
    p: &'a Program,
    made: HashMap<Value, (usize, usize)>,
}

impl<'a> Counted<'a> {
    pub(super) fn new(p: &'a Program) -> Self {
        let mut made = HashMap::new();
        for (b, block) in p.blocks.iter().enumerate() {
            for (i, inst) in block.insts.iter().enumerate() {
                for &(_, v) in &inst.writes {
                    made.insert(v, (b, i));
                }
            }
        }
        Self { p, made }
    }

    fn inst(&self, v: Value) -> Option<&'a Inst> {
        let &(b, i) = self.made.get(&v)?;
        Some(&self.p.blocks[b].insts[i])
    }

    /// `v`, or the value it is a plain copy of (`s_mov_b32` of a register).
    fn source(&self, mut v: Value) -> Value {
        for _ in 0..8 {
            let Some(inst) = self.inst(v) else { break };
            let Fields::Sop { src, .. } = &inst.fields else { break };
            let ("s_mov_b32", [Operand::Scalar { dwords: 1, .. }], [(Reg::S(_), from)]) =
                (inst.name(), src.as_slice(), inst.reads.as_slice())
            else {
                break;
            };
            v = *from;
        }
        v
    }

    /// `v` as a value plus a constant: the value under its constant steps
    /// and plain copies.
    fn plus(&self, v: Value) -> (Value, u32) {
        let (mut v, mut by) = (self.source(v), 0u32);
        for _ in 0..64 {
            let Some((from, step)) = self.inst(v).and_then(stepped) else { break };
            by = by.wrapping_add(step);
            v = self.source(from);
        }
        (v, by)
    }

    /// The constant `v` is, where one instruction says so.
    fn constant(&self, v: Value) -> Option<u32> {
        let inst = self.inst(self.source(v))?;
        let Fields::Sop { src, imm, .. } = &inst.fields else { return None };
        match (inst.name(), src.as_slice(), imm) {
            ("s_mov_b32", [k], _) => immediate(*k),
            ("s_movk_i32", [], Some(k)) => Some(*k as i16 as i32 as u32),
            _ => None,
        }
    }

    fn bounded(&self, v: Value, loop_blocks: &[bool]) -> Option<u32> {
        let v = self.source(v);
        let &(block, _) = self.made.get(&v)?;
        if loop_blocks[block] {
            return None;
        }
        let inst = self.inst(v)?;
        let Fields::Sop { src, .. } = &inst.fields else { return None };
        let bound = match (inst.name(), src.as_slice()) {
            ("s_min_u32" | "s_and_b32", [a, b]) => immediate(*a).or_else(|| immediate(*b))?,
            ("s_lshr_b32", [_, shift]) => {
                let shift = immediate(*shift)? & 31;
                if shift < 12 { return None; }
                u32::MAX >> shift
            }
            ("s_bfe_u32", [_, field]) => {
                let width = (immediate(*field)? >> 16) & 0x7f;
                if width > 20 { return None; }
                (1u32 << width) - 1
            }
            _ => return None,
        };
        (bound <= FOLLOWED).then_some(bound)
    }

    fn vector_constant(&self, value: Value) -> Option<u32> {
        let inst = self.inst(value)?;
        let Fields::Valu(v) = &inst.fields else { return None };
        if inst.name() != "v_mov_b32" || v.neg != 0 || v.abs != 0 || v.opsel != 0
            || v.omod != 0 || v.clamp || v.sdwa.is_some() || v.dpp.is_some()
        {
            return None;
        }
        let [constant] = v.src.as_slice() else { return None };
        immediate(*constant)
    }

    fn vector_passes(&self, header: usize, latch: usize, at: usize, stays_nonzero: bool) -> Option<u32> {
        if !stays_nonzero {
            return None;
        }
        let h = &self.p.blocks[header];
        let l = &self.p.blocks[latch];
        let branch = l.insts.last()?;
        let low = branch.read(Reg::S(crate::ir::VCC))?;
        let where_cmp = *self.made.get(&low)?;
        if self.p.wave64 && *self.made.get(&branch.read(Reg::S(crate::ir::VCC + 1))?)? != where_cmp {
            return None;
        }
        if where_cmp.0 != latch {
            return None;
        }
        let cmp = self.inst(low)?;
        let rest = cmp.name().strip_prefix("v_cmp_")?;
        let (relation, ty) = rest.split_once('_')?;
        let signed = match ty { "u32" => false, "i32" => true, _ => return None };
        let mut rel = match relation {
            "eq" => Rel::Eq, "ne" => Rel::Ne, "gt" => Rel::Gt,
            "ge" => Rel::Ge, "lt" => Rel::Lt, "le" => Rel::Le, _ => return None,
        };
        let Fields::Valu(v) = &cmp.fields else { return None };
        if v.neg != 0 || v.abs != 0 || v.opsel != 0 || v.omod != 0
            || v.clamp || v.sdwa.is_some() || v.dpp.is_some()
        {
            return None;
        }
        let [a, b] = v.src.as_slice() else { return None };
        let (reg, bound) = match (a, b) {
            (Operand::Vector { reg, dwords: 1 }, k) => (*reg, immediate(*k)?),
            (k, Operand::Vector { reg, dwords: 1 }) => {
                rel = match rel {
                    Rel::Lt => Rel::Gt, Rel::Le => Rel::Ge,
                    Rel::Gt => Rel::Lt, Rel::Ge => Rel::Le, x => x,
                };
                (*reg, immediate(*k)?)
            }
            _ => return None,
        };
        let tested = cmp.read(Reg::V(reg))?;
        let mut body = vec![false; self.p.blocks.len()];
        body[header] = true;
        let mut pending = vec![latch];
        while let Some(b) = pending.pop() {
            if body[b] { continue; }
            body[b] = true;
            pending.extend(self.p.blocks[b].preds.iter().copied());
        }
        if self.p.blocks.iter().enumerate().any(|(b, block)| body[b] && block.insts.iter().any(|i|
            i.writes.iter().any(|(r, _)| matches!(r, Reg::S(n) if *n == crate::ir::EXEC || *n == crate::ir::EXEC + 1))))
        {
            return None;
        }
        for join in &h.phis {
            if !matches!(join.reg, Reg::V(_)) || join.args.len() != h.preds.len() {
                continue;
            }
            let stepped = join.args[at];
            let Some(&(block, _)) = self.made.get(&stepped) else { continue };
            if block != latch { continue; }
            let Some(inst) = self.inst(stepped) else { continue };
            let Fields::Valu(op) = &inst.fields else { continue };
            if op.neg != 0 || op.abs != 0 || op.opsel != 0 || op.omod != 0
                || op.clamp || op.sdwa.is_some() || op.dpp.is_some()
            {
                continue;
            }
            let [a, b] = op.src.as_slice() else { continue };
            let step = match (inst.name(), a, b) {
                ("v_add_nc_u32", Operand::Vector { reg, dwords: 1 }, k)
                | ("v_add_nc_u32", k, Operand::Vector { reg, dwords: 1 })
                    if inst.read(Reg::V(*reg)) == Some(join.value) => immediate(*k),
                ("v_sub_nc_u32", Operand::Vector { reg, dwords: 1 }, k)
                    if inst.read(Reg::V(*reg)) == Some(join.value) => immediate(*k).map(u32::wrapping_neg),
                _ => None,
            };
            let Some(step) = step.filter(|&step| step != 0) else { continue };
            let ahead = if tested == join.value { 0 } else if tested == stepped { step } else { continue };
            let mut start = None;
            for (i, &arg) in join.args.iter().enumerate() {
                if i == at { continue; }
                let &(block, index) = self.made.get(&arg)?;
                if block != h.preds[i] || self.p.blocks[block].insts[index + 1..].iter().any(|inst|
                    inst.writes.iter().any(|(r, _)| matches!(r, Reg::S(n) if *n == crate::ir::EXEC || *n == crate::ir::EXEC + 1)))
                {
                    return None;
                }
                let value = self.vector_constant(arg)?;
                if start.is_some_and(|s| s != value) { return None; }
                start = Some(value);
            }
            let mut c = start?;
            for n in 1..=FOLLOWED {
                if !holds(rel, signed, c.wrapping_add(ahead), bound) {
                    return Some(n);
                }
                c = c.wrapping_add(step);
            }
            return None;
        }
        None
    }

    /// The passes the loop at `header` makes each time it is entered, if it
    /// counts to a literal (the module's comment). `back` tells the
    /// header's predecessors that are back edges.
    #[cfg(test)]
    fn passes(&self, header: usize, back: impl Fn(usize) -> bool) -> Option<u32> {
        self.passes_with(header, back, true)
    }

    pub(super) fn passes_with(&self, header: usize, back: impl Fn(usize) -> bool, extended: bool) -> Option<u32> {
        let h = &self.p.blocks[header];
        let mut latches = h.preds.iter().enumerate().filter(|&(_, &q)| back(q));
        let (at, &latch) = latches.next()?;
        if latches.next().is_some() {
            return None;
        }
        let l = &self.p.blocks[latch];
        let Exit::Branch { taken, not_taken } = l.exit else { return None };
        if (taken == header) == (not_taken == header) {
            return None;
        }
        let branch = l.insts.last()?;
        if matches!(branch.name(), "s_cbranch_vccz" | "s_cbranch_vccnz") {
            if !extended {
                return None;
            }
            let nonzero = if branch.name() == "s_cbranch_vccnz" { taken == header } else { not_taken == header };
            return self.vector_passes(header, latch, at, nonzero);
        }
        let on = match branch.name() {
            "s_cbranch_scc1" => true,
            "s_cbranch_scc0" => false,
            _ => return None,
        };
        // The back edge is taken while the compare gives this.
        let stays = on == (taken == header);
        let scc = branch.reads.iter().find(|r| r.0 == Reg::Scc)?.1;
        let comparison = self.inst(scc)?;
        let (rel, signed, k, tested, dynamic) = match compare(comparison) {
            Some((rel, signed, k, tested)) => (rel, signed, k, tested, None),
            None => {
                if !extended {
                    return None;
                }
                let (rel, signed, tested, bound) = bounded_compare(comparison)?;
                (rel, signed, 0, tested, Some(bound))
            }
        };
        // The join the test reads, and what the back edge gives it.
        let (join, ahead) = self.plus(tested);
        let join = h.phis.iter().find(|f| f.value == join)?;
        if join.args.len() != h.preds.len() {
            return None;
        }
        let (mut start, mut step) = (None, 0);
        for (i, &arg) in join.args.iter().enumerate() {
            if i == at {
                let (from, by) = self.plus(arg);
                if from != join.value || by == 0 {
                    return None;
                }
                step = by;
            } else {
                let c = self.constant(arg)?;
                if start.is_some_and(|s| s != c) {
                    return None;
                }
                start = Some(c);
            }
        }
        let mut c = start?;
        if let Some(bound) = dynamic {
            if !stays || c != 0 || step == 0 || step > FOLLOWED || ahead > step {
                return None;
            }
            let mut loop_blocks = vec![false; self.p.blocks.len()];
            loop_blocks[header] = true;
            let mut pending = vec![latch];
            while let Some(block) = pending.pop() {
                if loop_blocks[block] { continue; }
                loop_blocks[block] = true;
                pending.extend(self.p.blocks[block].preds.iter().copied());
            }
            let bound = self.bounded(bound, &loop_blocks)?;
            let worst = bound.checked_add(2)?;
            return (worst <= FOLLOWED).then_some(worst);
        }
        for n in 1..=FOLLOWED {
            if holds(rel, signed, c.wrapping_add(ahead), k) != stays {
                return Some(n);
            }
            c = c.wrapping_add(step);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx10::{Encoding, Instruction, Valu};
    use crate::ir::{Block, Phi};

    fn sop(encoding: Encoding, opcode: u16, src: Vec<Operand>, reads: Vec<(Reg, Value)>, writes: Vec<(Reg, Value)>) -> Inst {
        Inst {
            machine: Instruction { offset: 0, encoding, opcode, words: Vec::new() },
            fields: Fields::Sop { dst: None, src, imm: None },
            reads,
            writes,
        }
    }

    fn program(bounded: bool, bound_inside: bool) -> Program {
        let scalar = |code| Operand::Scalar { code, dwords: 1 };
        let start = sop(Encoding::Sop1, 0x003, vec![Operand::Literal(0)], vec![], vec![(Reg::S(0), Value(0))]);
        let bound = if bounded {
            sop(Encoding::Sop2, 0x00e, vec![scalar(2), Operand::Literal(7)],
                vec![(Reg::S(2), Value(9))], vec![(Reg::S(1), Value(1))])
        } else {
            sop(Encoding::Sop1, 0x003, vec![scalar(2)],
                vec![(Reg::S(2), Value(9))], vec![(Reg::S(1), Value(1))])
        };
        let step = sop(Encoding::Sop2, 0x000, vec![scalar(0), Operand::Literal(1)],
            vec![(Reg::S(0), Value(2))], vec![(Reg::S(0), Value(3))]);
        let cmp = sop(Encoding::Sopc, 0x00a, vec![scalar(0), scalar(1)],
            vec![(Reg::S(0), Value(3)), (Reg::S(1), Value(1))], vec![(Reg::Scc, Value(4))]);
        let branch = Inst {
            machine: Instruction { offset: 0, encoding: Encoding::Sopp, opcode: 0x005, words: Vec::new() },
            fields: Fields::Sopp { imm: 0 },
            reads: vec![(Reg::Scc, Value(4))],
            writes: Vec::new(),
        };
        let mut pre = vec![start];
        let mut latch = vec![step, cmp, branch];
        if bound_inside { latch.insert(0, bound); } else { pre.push(bound); }
        Program {
            wave64: false,
            vgprs: 0,
            inputs: vec![(Reg::S(2), Value(9))],
            blocks: vec![
                Block { offset: 0, preds: vec![], phis: vec![], insts: pre, exit: Exit::Jump(1) },
                Block { offset: 0, preds: vec![0, 2], phis: vec![Phi { reg: Reg::S(0), value: Value(2), args: vec![Value(0), Value(3)] }], insts: vec![], exit: Exit::Jump(2) },
                Block { offset: 0, preds: vec![1], phis: vec![], insts: latch, exit: Exit::Branch { taken: 1, not_taken: 3 } },
                Block { offset: 0, preds: vec![2], phis: vec![], insts: vec![], exit: Exit::End },
            ],
        }
    }

    #[test]
    fn bounded_invariant_counts_but_dynamic_and_variant_bounds_do_not() {
        let p = program(true, false);
        assert_eq!(Counted::new(&p).passes(1, |b| b == 2), Some(9));
        assert_eq!(Counted::new(&p).passes_with(1, |b| b == 2, false), None);
        let mut literal = program(true, false);
        let cmp = &mut literal.blocks[2].insts[1];
        if let Fields::Sop { src, .. } = &mut cmp.fields {
            src[1] = Operand::Literal(7);
        } else {
            panic!("scalar comparison expected");
        }
        cmp.reads.retain(|(reg, _)| *reg != Reg::S(1));
        assert!(Counted::new(&literal).passes_with(1, |b| b == 2, false).is_some());
        let p = program(false, false);
        assert_eq!(Counted::new(&p).passes(1, |b| b == 2), None);
        let p = program(true, true);
        assert_eq!(Counted::new(&p).passes(1, |b| b == 2), None);
    }

    fn valu(encoding: Encoding, opcode: u16, src: Vec<Operand>, reads: Vec<(Reg, Value)>, writes: Vec<(Reg, Value)>) -> Inst {
        Inst {
            machine: Instruction { offset: 0, encoding, opcode, words: Vec::new() },
            fields: Fields::Valu(Valu { src, ..Default::default() }),
            reads,
            writes,
        }
    }

    fn vector_program() -> Program {
        let mut p = program(true, false);
        let v0 = Operand::Vector { reg: 0, dwords: 1 };
        p.blocks[0].insts = vec![valu(Encoding::Vop1, 0x001, vec![Operand::Literal(0)],
            vec![], vec![(Reg::V(0), Value(0))])];
        p.blocks[1].phis[0].reg = Reg::V(0);
        p.blocks[2].insts = vec![
            valu(Encoding::Vop2, 0x025, vec![Operand::Literal(1), v0],
                vec![(Reg::V(0), Value(2))], vec![(Reg::V(0), Value(3))]),
            valu(Encoding::Vopc, 0x0c1, vec![v0, Operand::Literal(3)],
                vec![(Reg::V(0), Value(3))], vec![(Reg::S(crate::ir::VCC), Value(4))]),
            Inst {
                machine: Instruction { offset: 0, encoding: Encoding::Sopp, opcode: 0x007, words: Vec::new() },
                fields: Fields::Sopp { imm: 0 },
                reads: vec![(Reg::S(crate::ir::VCC), Value(4))],
                writes: Vec::new(),
            },
        ];
        p
    }

    #[test]
    fn vector_counter_requires_constant_bound_and_stable_exec() {
        let p = vector_program();
        assert_eq!(Counted::new(&p).passes(1, |b| b == 2), Some(3));
        let mut p = vector_program();
        p.blocks[2].insts[2].machine.opcode = 0x006;
        assert_eq!(Counted::new(&p).passes(1, |b| b == 2), None);
        let mut p = vector_program();
        p.blocks[2].insts.insert(0, sop(Encoding::Sop1, 0x003, vec![Operand::Literal(0)],
            vec![], vec![(Reg::S(crate::ir::EXEC), Value(10))]));
        assert_eq!(Counted::new(&p).passes(1, |b| b == 2), None);
        let mut p = vector_program();
        if let Fields::Valu(v) = &mut p.blocks[2].insts[1].fields {
            v.src[1] = Operand::Scalar { code: 2, dwords: 1 };
        }
        assert_eq!(Counted::new(&p).passes(1, |b| b == 2), None);
    }
}
