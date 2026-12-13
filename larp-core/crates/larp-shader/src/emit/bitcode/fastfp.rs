//! Strict floating-point cones, adapted from the DropItLikeItsHot and vodka
//! forks (GPL-3.0-or-later).

use super::{Bin, Module, Op, TypeDef, V, for_each_operand, pred};

pub(crate) fn strict_kind(kind: u32) -> bool {
    matches!(kind, 3..=7 | 16..=19)
}

impl Module {
    pub(crate) fn set_fast_fp(&mut self, enabled: bool) {
        self.fast_fp = enabled;
    }

    pub(crate) fn set_strict_outputs(&mut self, outputs: Vec<u32>) {
        self.strict_outputs = outputs;
    }

    pub(crate) fn set_strict_all(&mut self) {
        self.strict_all = true;
    }

    fn fastfp_const(&self, value: V) -> Option<f32> {
        match value {
            V::Const(i) => match self.consts[i as usize].1 {
                super::Const::Float(bits)
                    if matches!(self.types[self.consts[i as usize].0.0 as usize], TypeDef::Float) =>
                {
                    Some(f32::from_bits(bits))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn fastfp_float(&self, i: u32) -> bool {
        matches!(self.types[self.insts[i as usize].ty.0 as usize], TypeDef::Float)
    }

    pub(crate) fn may_be_non_finite(&self, value: V, depth: u32) -> bool {
        match value {
            V::Const(_) => self.fastfp_const(value).is_some_and(|x| !x.is_finite()),
            V::Inst(i) => match &self.insts[i as usize].op {
                Op::Bin(Bin::SDiv, _, _) => self.fastfp_float(i),
                Op::Call(f, args) if self.funcs[*f as usize].name == "dx.op.unary.f32" => {
                    match args.first().and_then(|&op| self.int_value(op)) {
                        Some(21 | 23 | 25) => true,
                        Some(6) if depth > 0 => {
                            args.get(1).is_some_and(|&arg| self.may_be_non_finite(arg, depth - 1))
                        }
                        _ => false,
                    }
                }
                Op::Bin(Bin::Sub, a, b)
                    if depth > 0 && self.fastfp_float(i) && self.fastfp_const(*a) == Some(0.0) =>
                {
                    self.may_be_non_finite(*b, depth - 1)
                }
                Op::Select(_, t, f) if depth > 0 => {
                    self.may_be_non_finite(*t, depth - 1) || self.may_be_non_finite(*f, depth - 1)
                }
                Op::Phi(arms) if depth > 0 => {
                    arms.iter().any(|&(a, _)| self.may_be_non_finite(a, depth - 1))
                }
                Op::Cast(super::Cast::Bitcast, value) if depth > 0 => {
                    self.may_be_non_finite(*value, depth - 1)
                }
                _ => false,
            },
            _ => false,
        }
    }

    pub(super) fn strict_fp_insts(&self) -> Vec<bool> {
        if self.strict_all {
            return vec![true; self.insts.len()];
        }
        let mut strict = vec![false; self.insts.len()];
        let mut work = Vec::new();
        let mark = |value: V, strict: &mut [bool], work: &mut Vec<u32>| {
            if let V::Inst(i) = value && !strict[i as usize] {
                strict[i as usize] = true;
                work.push(i);
            }
        };
        let mut has_stores = false;
        for block in &self.blocks {
            for &i in &block.body {
                match &self.insts[i as usize].op {
                    Op::Store(..) => has_stores = true,
                    Op::Bin(Bin::SDiv, _, _) if self.fastfp_float(i) => strict[i as usize] = true,
                    Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, a, b)
                        if self.fastfp_float(i)
                            && (self.may_be_non_finite(*a, 2) || self.may_be_non_finite(*b, 2)) =>
                    {
                        strict[i as usize] = true;
                    }
                    Op::Cmp(p, a, b) if matches!(*p, pred::ORD | pred::UNO) => {
                        mark(*a, &mut strict, &mut work);
                        mark(*b, &mut strict, &mut work);
                    }
                    Op::Call(f, args) => {
                        let name = self.funcs[*f as usize].name.as_str();
                        if !self.strict_outputs.is_empty()
                            && (name.starts_with("dx.op.storeOutput.") || name.starts_with("dx.op.storeVertexOutput."))
                            && let Some(id) = args.get(1).and_then(|&v| self.int_value(v))
                            && u32::try_from(id).is_ok_and(|id| self.strict_outputs.contains(&id))
                            && let Some(&value) = args.get(4)
                        {
                            mark(value, &mut strict, &mut work);
                        } else if name.starts_with("dx.op.storePrimitiveOutput.") && let Some(&value) = args.get(4) {
                            mark(value, &mut strict, &mut work);
                        } else if name.starts_with("dx.op.isSpecialFloat.") && let Some(&value) = args.get(1) {
                            mark(value, &mut strict, &mut work);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut seeded_lds = false;
        while let Some(i) = work.pop() {
            if matches!(self.insts[i as usize].op, Op::Load(..)) && has_stores && !seeded_lds {
                seeded_lds = true;
                for block in &self.blocks {
                    for &s in &block.body {
                        if let Op::Store(_, value) = self.insts[s as usize].op {
                            mark(value, &mut strict, &mut work);
                        }
                    }
                }
            }
            for_each_operand(&self.insts[i as usize].op, |value| mark(value, &mut strict, &mut work));
        }
        strict
    }

    pub(super) fn fast_bin(&self, i: u32, strict: &[bool]) -> bool {
        let Op::Bin(op, a, _) = self.insts[i as usize].op else { return false };
        matches!(op, Bin::Add | Bin::Sub | Bin::Mul | Bin::SDiv)
            && self.fastfp_float(i)
            && !strict[i as usize]
            && !(op == Bin::Sub && self.fastfp_const(a) == Some(0.0))
    }

    pub(crate) fn fast_fp_census(&self) -> [u64; 5] {
        let strict = self.strict_fp_insts();
        let mut counts = [0; 5];
        for block in &self.blocks {
            for &i in &block.body {
                let Op::Bin(op, _, _) = self.insts[i as usize].op else { continue };
                if !matches!(op, Bin::Add | Bin::Sub | Bin::Mul | Bin::SDiv) || !self.fastfp_float(i) {
                    continue;
                }
                let index = if !self.fast_bin(i, &strict) {
                    4
                } else {
                    match op { Bin::Add => 0, Bin::Sub => 1, Bin::Mul => 2, _ => 3 }
                };
                counts[index] += 1;
            }
        }
        counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(value: V) -> usize {
        let V::Inst(i) = value else { panic!("expected instruction") };
        i as usize
    }

    #[test]
    fn output_kinds_and_nan_tests_are_strict() {
        for kind in [3, 4, 5, 6, 7, 16, 17, 18, 19] {
            assert!(strict_kind(kind));
        }
        assert!(!strict_kind(0));
        let mut m = Module::default();
        let block = m.new_block();
        let float = m.float();
        let global = m.global("x", float, 3);
        let x = m.load(block, global);
        let two = m.f32(2f32.to_bits());
        let product = m.bin(block, Bin::Mul, x, two);
        let sum = m.bin(block, Bin::Add, x, two);
        m.cmp(block, pred::UNO, product, x);
        let strict = m.strict_fp_insts();
        assert!(strict[index(product)]);
        assert!(!m.fast_bin(index(product) as u32, &strict));
        assert!(m.fast_bin(index(sum) as u32, &strict));
    }

    #[test]
    fn fast_flags_change_only_the_enabled_module() {
        let mut m = Module::default();
        let void = m.void();
        let ty = m.func_ty(void, Vec::new());
        m.function("main", ty, None, true);
        let block = m.new_block();
        let float = m.float();
        let global = m.global("x", float, 3);
        let x = m.load(block, global);
        let two = m.f32(2f32.to_bits());
        let product = m.bin(block, Bin::Mul, x, two);
        m.store(block, global, product);
        m.terminate(block, super::super::Term::Ret);
        let before = m.write();
        m.set_fast_fp(false);
        assert_eq!(m.write(), before);
        m.set_fast_fp(true);
        assert_ne!(m.write(), before);
        assert_eq!(m.fast_fp_census(), [0, 0, 1, 0, 0]);
    }

    #[test]
    fn strict_output_and_nonfinite_operands_stay_strict() {
        let mut m = Module::default();
        let block = m.new_block();
        let float = m.float();
        let global = m.global("x", float, 3);
        let x = m.load(block, global);
        let one = m.f32(1f32.to_bits());
        let add = m.bin(block, Bin::Add, x, one);
        let div = m.bin(block, Bin::SDiv, x, one);
        let after_div = m.bin(block, Bin::Mul, div, x);
        let void = m.void();
        let i32t = m.int(32);
        let sig = m.func_ty(void, vec![i32t, i32t, i32t, i32t, float]);
        let store = m.function("dx.op.storeOutput.f32", sig, None, false);
        let opcode = m.i32(5);
        let output = m.i32(0);
        let row = m.i32(0);
        let col = m.i32(0);
        m.call(block, store, vec![opcode, output, row, col, add]);
        m.set_strict_outputs(vec![0]);
        let strict = m.strict_fp_insts();
        assert!(strict[index(add)]);
        assert!(strict[index(div)]);
        assert!(strict[index(after_div)]);
    }

    #[test]
    fn mesh_primitive_outputs_and_nan_tests_are_strict() {
        let mut m = Module::default();
        let block = m.new_block();
        let float = m.float();
        let global = m.global("x", float, 3);
        let x = m.load(block, global);
        let one = m.f32(1f32.to_bits());
        let primitive = m.bin(block, Bin::Add, x, one);
        let class = m.bin(block, Bin::Mul, x, one);
        let void = m.void();
        let i32t = m.int(32);
        let sig = m.func_ty(void, vec![i32t, i32t, i32t, i32t, float]);
        let store = m.function("dx.op.storePrimitiveOutput.f32", sig, None, false);
        let opcode = m.i32(172);
        let zero = m.i32(0);
        m.call(block, store, vec![opcode, zero, zero, zero, primitive]);
        let strict = m.strict_fp_insts();
        assert!(strict[index(primitive)]);
        assert!(!strict[index(class)]);
        m.set_strict_all();
        let strict = m.strict_fp_insts();
        assert!(strict[index(class)]);
    }
}
