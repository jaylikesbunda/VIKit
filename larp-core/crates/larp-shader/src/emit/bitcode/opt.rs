//! Clean-up of a finished module before it is written: the lowering emits
//! one instruction after another as the console code names them, and
//! nothing stands between it and the driver's compiler. Every pass here is
//! exact: the module computes the same values and has the same effects for
//! every input.
//!
//! - [`DEAD`]: instructions without an effect whose result nothing reads
//!   are left out (the lowering computes every dword of every register a
//!   console instruction writes; a guarded write reads the register's old
//!   value whether anything reads the new one or not).
//! - [`FOLD`]: integer arithmetic on constants is done here, and identities
//!   (`x + 0`, `x & -1`, a select between a value and itself, a cast there
//!   and back, a join of one value) give their operand. Float arithmetic is
//!   left alone: `x + 0.0` and `x * 1.0` are not `x` for every `x`.
//! - [`REUSE`]: an instruction without an effect whose operands are those
//!   of an earlier one that every path to it has run gives that one's
//!   result (a descriptor handle made again in each block, an index clamped
//!   again, a register read as a float again).
//! - [`FACTS`]: in the blocks only one side of a branch leads to, the
//!   branch's condition is that side's constant, and so is what the
//!   condition was made of (both terms of an `and` that held, the opposite
//!   comparison). The lowering branches on a lane's condition and then
//!   guards each instruction behind the branch with the same condition.
//! - [`LOADS`]: within a block, a read of the same place as an earlier read
//!   gives that one's result while no store, atomic, barrier or other call
//!   with an effect stands between them (another thread's unsynchronised
//!   store may fall between any two reads or before both: the title's code
//!   cannot tell which).
//! - [`FIXED`]: a read of a buffer the program cannot change gives the
//!   result of the same read in a block above it (one every path to it has
//!   run), as a value without an effect does: in a program that stores to
//!   no buffer, every buffer read; in any program, the reads of the host's
//!   own tables (the lists of view slots, the views' shifts and strides).
//!   The handles and bounds made from a slot so read are then one value
//!   for [`REUSE`]. A read whose first place is inside a branch or a loop
//!   stays there. Not by the view's kind alone: a program can hold a
//!   writable view of memory its read-only views lie in (one of the whole
//!   graphics heap, where its constants are).
//!
//! Which passes run is `emit::shader_opt()` (`LARP_SHADER_OPT`), part of
//! the translation and so of the shader cache's key.

use std::collections::HashMap;

mod lca_hoist;
mod sink;
mod waterfall;

use super::{
    Attr, Bin, Cast, Const, Func, MdDef, Module, Op, Term, Ty, TypeDef, V, for_each_operand, pred,
    successors,
};
use crate::emit::shader::{ROOT_CBV_SPACE, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES};

/// Dead-code elimination.
pub const DEAD: u32 = 1;
/// Constants folded, identities removed.
pub const FOLD: u32 = 2;
/// One instruction for one value.
pub const REUSE: u32 = 4;
/// What a branch taken says about its condition.
pub const FACTS: u32 = 8;
/// One read for one place within a block, while nothing is stored.
pub const LOADS: u32 = 16;
/// One read for one place of a buffer the program cannot change, over the
/// blocks above it.
pub const FIXED: u32 = 64;
/// Not a pass over the module: the lowering of a first-lane read in a
/// wave64 program run as two host waves skips the exchange that asks which
/// half has a lane where every lane is in EXEC (`lower.rs`,
/// `v_readfirstlane_b32`).
pub const FIRST: u32 = 32;
pub const LICM: u32 = 128;
/// D2-1: barrier necessity and uniform-reachability refinement (compute).
pub const BARRIER: u32 = 256;
/// D2-2: proof-based LDS index range analysis and bounds-check elimination.
pub const LDSRANGE: u32 = 512;
/// D2-3: wave64 split-wave uniform specialization and cross-half exchange elimination.
pub const WAVESPLIT: u32 = 1024;
/// D2-4: occupancy-capped descriptor hoisting, scalar SRV load merging, and in-heap shift guards.
pub const DESCHOIST: u32 = 2048;
/// D2-5: effect-aware memory-barrier coalescing.
pub const MEMFENCE: u32 = 4096;
/// All D2 lifting passes.
pub const D2: u32 = BARRIER | LDSRANGE | WAVESPLIT | DESCHOIST | MEMFENCE;
/// The passes over the module.
pub const MODULE: u32 = DEAD | FOLD | REUSE | FACTS | LOADS | FIXED | LICM | D2;
/// Every pass.
pub const ALL: u32 = MODULE | FIRST;

/// Title-neutral structural metadata supplied by `Shader::finish` to module passes.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct OptContext {
    pub is_compute: bool,
    pub threads: Option<[u32; 3]>,
    pub wave_size: Option<u32>,
    pub host_wave: u32,
    pub title_lds_dwords: u32,
    pub total_lds_dwords: u32,
}

/// What the instructions a module writes use, of the features a shader
/// declares by flag (the validator's "flags must match usage").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Usage {
    /// A wave or quad operation.
    pub wave_ops: bool,
    /// A 64-bit integer, as a result or an operand.
    pub int64: bool,
    /// A typed load of several components from a UAV.
    pub typed_uav_loads: bool,
    /// A handle from the view heap.
    pub heap_views: bool,
    /// A handle from the sampler heap.
    pub heap_samplers: bool,
    /// A 64-bit atomic.
    pub atomic64: bool,
    pub native_16bit: bool,
}

/// What makes two instructions without an effect the same value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Bin(u8, V, V),
    Cast(u8, Ty, V),
    Cmp(u8, V, V),
    Select(V, V, V),
    Extract(V, u32),
    Call(u32, Vec<V>),
    Gep(Ty, V, Vec<V>),
    Load(V),
}

/// The blocks reached from the entry, each after the blocks that dominate
/// it, and each block's children in the dominator tree.
pub(super) struct Tree {
    pub(super) order: Vec<usize>,
    pub(super) children: Vec<Vec<usize>>,
    /// Per block: the reached blocks that branch to it, once per edge.
    pub(super) preds: Vec<Vec<usize>>,
    /// Immediate dominator per block (`usize::MAX` if unreachable).
    pub(super) idom: Vec<usize>,
    /// Position in RPO `order` (`usize::MAX` if unreachable).
    pub(super) rpo: Vec<usize>,
}

impl Tree {
    /// Whether block `a` dominates block `b` (both reachable).
    pub(super) fn dominates(&self, a: usize, mut b: usize) -> bool {
        if self.rpo[a] == usize::MAX || self.rpo[b] == usize::MAX {
            return false;
        }
        while self.rpo[b] > self.rpo[a] {
            let parent = self.idom[b];
            if parent == b || parent == usize::MAX {
                break;
            }
            b = parent;
        }
        b == a
    }
}

/// The comparison that holds exactly when `p` does not (floats 0-15,
/// integers 32-41).
fn opposite(p: u8) -> u8 {
    match p {
        0..=15 => 15 - p,
        pred::EQ => pred::NE,
        pred::NE => pred::EQ,
        pred::IUGT => pred::IULE,
        pred::IULE => pred::IUGT,
        pred::IUGE => pred::IULT,
        pred::IULT => pred::IUGE,
        pred::SGT => pred::SLE,
        pred::SLE => pred::SGT,
        pred::SGE => pred::SLT,
        _ => pred::SGE,
    }
}

/// What holds in the block being walked: values that are a known bit there,
/// and comparisons (by their operands) with a known outcome.
#[derive(Default)]
struct Facts {
    bits: HashMap<V, bool>,
    compares: HashMap<(u8, V, V), bool>,
}

/// The facts a block added, to forget when its part of the tree is done.
#[derive(Default)]
struct Learned {
    bits: Vec<V>,
    compares: Vec<(u8, V, V)>,
}

pub(super) fn mask(bits: u32) -> u64 {
    if bits >= 64 { !0 } else { (1 << bits) - 1 }
}

/// `x` of `bits` bits as a signed number.
fn signed(bits: u32, x: u64) -> i64 {
    if bits < 64 && x >> (bits - 1) & 1 != 0 {
        (x | !mask(bits)) as i64
    } else {
        x as i64
    }
}

/// What `v` stands for after the replacements so far.
pub(super) fn resolve(repl: &[Option<V>], mut v: V) -> V {
    while let V::Inst(i) = v {
        match repl[i as usize] {
            Some(r) => v = r,
            None => break,
        }
    }
    v
}

/// Whether block `a` dominates block `b` using immediate dominators `idom`.
pub(super) fn dominates(idom: &[usize], a: usize, mut b: usize) -> bool {
    if a == b {
        return true;
    }
    while b != 0 && b != usize::MAX {
        let p = idom[b];
        if p == a {
            return true;
        }
        if p == b {
            break;
        }
        b = p;
    }
    false
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct OptBounds {
    pub(super) annotate_fn: Option<u32>,
    pub(super) binding_fn: Option<u32>,
}

/// Replaces every value `op` reads by `f` of it.
pub(super) fn map_operands(op: &mut Op, mut f: impl FnMut(V) -> V) {
    match op {
        Op::Bin(_, a, b) | Op::Cmp(_, a, b) | Op::Store(a, b) | Op::AtomicRmw(_, a, b) => {
            *a = f(*a);
            *b = f(*b);
        }
        Op::Cast(_, v) | Op::Extract(v, _) | Op::Load(v) => *v = f(*v),
        Op::Select(a, b, c) | Op::CmpXchg(a, b, c) => {
            *a = f(*a);
            *b = f(*b);
            *c = f(*c);
        }
        Op::Call(_, args) => args.iter_mut().for_each(|a| *a = f(*a)),
        Op::Phi(inc) => inc.iter_mut().for_each(|x| x.0 = f(x.0)),
        Op::Gep(_, p, idx) => {
            *p = f(*p);
            idx.iter_mut().for_each(|i| *i = f(*i));
        }
    }
}

/// What a call does besides returning its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Effect {
    /// Nothing, and the result depends on the arguments alone for the whole
    /// run of the shader (arithmetic, handles, inputs, constant buffers,
    /// resource sizes).
    Pure,
    /// Nothing, but the result depends on memory a store may change
    /// (buffer and texture reads).
    Reads,
    /// Nothing, but the result depends on which lanes run the instruction
    /// (wave and quad operations).
    Lanes,
    /// Stores, atomics, barriers, outputs, discards: always kept.
    Writes,
}

pub(super) fn effect(f: &Func) -> Effect {
    let name = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
    match f.attr {
        Some(Attr::ReadNone) => Effect::Pure,
        // A shader cannot write a constant buffer or resize a resource.
        Some(Attr::ReadOnly)
            if name.starts_with("cbufferLoadLegacy") || name.starts_with("getDimensions") =>
        {
            Effect::Pure
        }
        Some(Attr::ReadOnly) if name.starts_with("wave") => Effect::Lanes,
        Some(Attr::ReadOnly) => Effect::Reads,
        // Declared with the attribute of calls that have effects, and have
        // none: they read the other lanes' values.
        _ if name.starts_with("wave") || name.starts_with("quad") => Effect::Lanes,
        _ => Effect::Writes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(v: V) -> u32 {
        let V::Inst(i) = v else { panic!("expected instruction") };
        i
    }

    #[test]
    fn wave_uniform_handles_and_rematerialization() {
        let mut m = Module::default();
        let i32t = m.int(32);
        let wave_ty = m.func_ty(i32t, vec![i32t]);
        let lane = m.function("dx.op.waveGetLaneIndex", wave_ty, Some(Attr::ReadOnly), false);
        let first_ty = m.func_ty(i32t, vec![i32t, i32t]);
        let first = m.function("dx.op.waveReadLaneFirst.i32", first_ty, Some(Attr::NoUnwind), false);
        let entry = m.new_block();
        let later = m.new_block();
        let end = m.new_block();
        let zero = m.i32(0);
        let one = m.i32(1);
        let varying = m.call(entry, lane, vec![zero]);
        let uniform = m.call(entry, first, vec![zero, varying]);
        let cheap = m.bin(entry, Bin::Add, uniform, one);
        let varying_index = m.bin(entry, Bin::Add, varying, one);
        assert!(m.is_wave_uniform(uniform));
        assert!(m.is_wave_uniform(cheap));
        assert!(!m.is_wave_uniform(varying_index));
        let use_it = m.bin(later, Bin::Mul, cheap, varying);
        m.terminate(entry, Term::Br(later));
        m.terminate(later, Term::Br(end));
        m.terminate(end, Term::Ret);
        m.rematerialize_uniforms();
        assert!(!m.blocks[entry].body.contains(&id(cheap)));
        let body = &m.blocks[later].body;
        assert!(body.iter().position(|&i| i == id(cheap)) < body.iter().position(|&i| i == id(use_it)));
    }

    #[test]
    fn wave_uniform_reuses_results_for_diamond_graphs() {
        let mut m = Module::default();
        let entry = m.new_block();
        let mut value = m.i32(1);
        for _ in 0..60 {
            value = m.bin(entry, Bin::Add, value, value);
        }
        assert!(m.is_wave_uniform(value));
    }

    #[test]
    fn rematerialization_does_not_sink_into_a_loop() {
        let mut m = Module::default();
        let entry = m.new_block();
        let header = m.new_block();
        let exit = m.new_block();
        let zero = m.i32(0);
        let one = m.i32(1);
        let cheap = m.bin(entry, Bin::Add, zero, one);
        let _used = m.bin(header, Bin::Mul, cheap, one);
        let condition = m.bool(true);
        m.terminate(entry, Term::Br(header));
        m.terminate(header, Term::CondBr(condition, header, exit));
        m.terminate(exit, Term::Ret);
        m.rematerialize_uniforms();
        assert!(m.blocks[entry].body.contains(&id(cheap)));
    }

    #[test]
    fn licm_hoists_fixed_tables_and_pure_chains_but_not_lanes_or_variants() {
        let mut m = Module::default();
        let i32t = m.int(32);
        let bind_ty = m.named_struct("bind", vec![i32t; 4]);
        let fn_ty = m.func_ty(i32t, vec![]);
        let binding = m.function("dx.op.createHandleFromBinding", fn_ty, Some(Attr::ReadNone), false);
        let annotate = m.function("dx.op.annotateHandle", fn_ty, Some(Attr::ReadNone), false);
        let heap = m.function("dx.op.createHandleFromHeap", fn_ty, Some(Attr::ReadNone), false);
        let load = m.function("dx.op.rawBufferLoad.i32", fn_ty, Some(Attr::ReadOnly), false);
        let cbuffer = m.function("dx.op.cbufferLoadLegacy.i32", fn_ty, Some(Attr::ReadOnly), false);
        let wave = m.function("dx.op.waveGetLaneIndex", fn_ty, Some(Attr::ReadNone), false);
        let store = m.function("dx.op.rawBufferStore.i32", fn_ty, Some(Attr::NoUnwind), false);
        let pre = m.new_block();
        let header = m.new_block();
        let latch = m.new_block();
        let exit = m.new_block();
        let zero = m.i32(0);
        let one = m.i32(1);
        let space = m.i32(ROOT_CBV_SPACE);
        let table = m.i32(u32::from(SLOT_TABLES));
        let shifts = m.i32(u32::from(SLOT_SHIFTS));
        let table_binding = m.aggregate(bind_ty, &[table, table, space, zero]);
        let shifts_binding = m.aggregate(bind_ty, &[shifts, shifts, space, zero]);
        let condition = m.bool(true);
        m.terminate(pre, Term::Br(header));
        m.terminate(header, Term::CondBr(condition, latch, exit));
        m.terminate(latch, Term::Br(header));
        m.terminate(exit, Term::Ret);
        let phi = m.phi(header, i32t);
        let variant = m.bin(header, Bin::Add, phi, one);
        m.set_phi(phi, vec![(zero, pre), (variant, latch)]);
        let table_handle = m.call(header, binding, vec![zero, table_binding]);
        let table_handle = m.call(header, annotate, vec![zero, table_handle]);
        let table_load = m.call(header, load, vec![zero, table_handle]);
        let clamp = m.bin(header, Bin::And, table_load, one);
        let heap_handle = m.call(header, heap, vec![zero, clamp]);
        let heap_handle = m.call(header, annotate, vec![zero, heap_handle]);
        let shift_handle = m.call(header, binding, vec![zero, shifts_binding]);
        let shift_handle = m.call(header, annotate, vec![zero, shift_handle]);
        let shift_load = m.call(header, load, vec![zero, shift_handle]);
        let cbuf = m.call(header, cbuffer, vec![zero, heap_handle]);
        let lane = m.call(header, wave, vec![zero]);
        let write = m.call(header, store, vec![zero]);
        let conditional = m.bin(latch, Bin::Add, zero, one);
        assert!(m.hoist_loops());
        for v in [table_load, clamp, heap_handle, shift_load, cbuf] {
            assert!(m.blocks[pre].body.contains(&id(v)), "{v:?}");
        }
        for v in [variant, lane, write] {
            assert!(m.blocks[header].body.contains(&id(v)), "{v:?}");
        }
        assert!(m.blocks[latch].body.contains(&id(conditional)));
        assert!(m.blocks[header].phis.contains(&id(phi)));
    }

    #[test]
    fn native_half_casts_are_encoded_and_counted() {
        let mut m = Module::default();
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let block = m.new_block();
        let f = m.f32(0x3f80_0000);
        let half = m.half();
        let i16t = m.int(16);
        let i32t = m.int(32);
        let h = m.cast(block, Cast::FpTrunc, f, half);
        let bits = m.cast(block, Cast::Bitcast, h, i16t);
        let _ = m.cast(block, Cast::ZExt, bits, i32t);
        m.terminate(block, Term::Ret);
        assert!(m.usage().native_16bit);
        assert_eq!(Cast::FpTrunc as u8, 7);
        assert_eq!(Cast::FpExt as u8, 8);
        assert!(matches!(m.types[half.0 as usize], TypeDef::Half));
        assert!(m.write().starts_with(b"BC\xC0\xDE"));
    }

    #[test]
    fn native_half_arithmetic_and_fmad_are_encoded() {
        let mut m = Module::default();
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let half = m.half();
        let i32t = m.int(32);
        let fmad_ty = m.func_ty(half, vec![i32t, half, half, half]);
        m.ptr(fmad_ty);
        let fmad = m.function("dx.op.tertiary.f16", fmad_ty, Some(Attr::ReadNone), false);
        let block = m.new_block();
        let f = m.f32(0x3f80_0000);
        let h = m.cast(block, Cast::FpTrunc, f, half);
        let sum = m.bin(block, Bin::Add, h, h);
        let product = m.bin(block, Bin::Mul, h, h);
        let opcode = m.i32(46);
        let result = m.call(block, fmad, vec![opcode, h, sum, product]);
        assert_eq!(m.type_of(sum), half);
        assert_eq!(m.type_of(product), half);
        assert_eq!(m.type_of(result), half);
        m.terminate(block, Term::Ret);
        assert!(m.usage().native_16bit);
        assert!(m.write().starts_with(b"BC\xC0\xDE"));
    }

    #[test]
    fn umin_folds_constants_and_chained_clamps() {
        let mut m = Module::default();
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let i32t = m.int(32);
        let arr = m.array(4, i32t);
        let lds = m.global("lds", arr, 3);
        let bin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        m.ptr(bin_ty);
        let bin_fn = m.function("dx.op.binary.i32", bin_ty, Some(Attr::ReadNone), false);
        let tid_ty = m.func_ty(i32t, vec![i32t, i32t]);
        m.ptr(tid_ty);
        let tid_fn = m.function("dx.op.threadIdInGroup.i32", tid_ty, Some(Attr::ReadNone), false);
        let b = m.new_block();
        let (op40, op95, zero, one, k75, k2047, k606, k999) = (
            m.i32(40),
            m.i32(95),
            m.i32(0),
            m.i32(1),
            m.i32(75),
            m.i32(2047),
            m.i32(606_782),
            m.i32(999_999),
        );
        let x = m.call(b, tid_fn, vec![op95, zero]);
        // Constant UMin(75, 2047) -> 75.
        let cmin = m.call(b, bin_fn, vec![op40, k75, k2047]);
        // Chained UMin(UMin(x, 606782), 999999) -> UMin(x, 606782).
        let m1 = m.call(b, bin_fn, vec![op40, x, k606]);
        let m2 = m.call(b, bin_fn, vec![op40, m1, k999]);
        let p0 = m.element(b, lds, zero);
        let p1 = m.element(b, lds, one);
        m.store(b, p0, cmin);
        m.store(b, p1, m2);
        m.terminate(b, Term::Ret);
        m.optimise(FOLD | DEAD);
        let umins = m.blocks[b]
            .body
            .iter()
            .filter(|&&i| matches!(m.insts[i as usize].op, Op::Call(f, _) if m.funcs[f as usize].name == "dx.op.binary.i32"))
            .count();
        assert_eq!(umins, 1, "constant UMin folded and double clamp collapsed to 1");
    }

    #[test]
    fn half_pack_unpack_folds_away_intermediate_bitcasts() {
        let mut m = Module::default();
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let i32t = m.int(32);
        let i16t = m.int(16);
        let half = m.half();
        let arr = m.array(4, i32t);
        let lds = m.global("lds", arr, 3);
        let b = m.new_block();
        let (zero, one, k16, mask16) = (m.i32(0), m.i32(1), m.i32(16), m.i32(0xffff));
        let p0 = m.element(b, lds, zero);
        let p1 = m.element(b, lds, one);
        let raw_lo = m.load(b, p0);
        let raw_hi = m.load(b, p1);
        let lo_i16 = m.cast(b, Cast::Trunc, raw_lo, i16t);
        let hi_i16 = m.cast(b, Cast::Trunc, raw_hi, i16t);
        let lo_h = m.cast(b, Cast::Bitcast, lo_i16, half);
        let hi_h = m.cast(b, Cast::Bitcast, hi_i16, half);
        // Pack `(zext(bitcast(lo_h)) | (zext(bitcast(hi_h)) << 16))`.
        let lo_b = m.cast(b, Cast::Bitcast, lo_h, i16t);
        let lo_z = m.cast(b, Cast::ZExt, lo_b, i32t);
        let hi_b = m.cast(b, Cast::Bitcast, hi_h, i16t);
        let hi_z = m.cast(b, Cast::ZExt, hi_b, i32t);
        let hi_s = m.bin(b, Bin::Shl, hi_z, k16);
        let packed = m.bin(b, Bin::Or, lo_z, hi_s);
        // Unpack both halves back to `half`.
        let u_lo = m.bin(b, Bin::And, packed, mask16);
        let u_lo_t = m.cast(b, Cast::Trunc, u_lo, i16t);
        let u_lo_h = m.cast(b, Cast::Bitcast, u_lo_t, half);
        let u_hi = m.bin(b, Bin::LShr, packed, k16);
        let u_hi_m = m.bin(b, Bin::And, u_hi, mask16);
        let u_hi_t = m.cast(b, Cast::Trunc, u_hi_m, i16t);
        let u_hi_h = m.cast(b, Cast::Bitcast, u_hi_t, half);
        let sum_h = m.bin(b, Bin::Add, u_lo_h, u_hi_h);
        let out_b = m.cast(b, Cast::Bitcast, sum_h, i16t);
        let out_z = m.cast(b, Cast::ZExt, out_b, i32t);
        m.store(b, p0, out_z);
        m.terminate(b, Term::Ret);
        m.optimise(FOLD | REUSE | DEAD);
        let pack_ors = m.blocks[b]
            .body
            .iter()
            .filter(|&&i| matches!(m.insts[i as usize].op, Op::Bin(Bin::Or | Bin::Shl | Bin::LShr | Bin::And, ..)))
            .count();
        assert_eq!(pack_ors, 0, "pack/unpack shl/or/and/lshr folded away completely");
    }
}

impl Module {
    /// Runs the clean-up passes named in `passes` ([`ALL`]: every one).
    #[allow(dead_code)]
    pub(crate) fn optimise(&mut self, passes: u32) {
        self.optimise_with(passes, &OptContext::default());
    }

    /// Runs the clean-up passes named in `passes` with title-neutral structural
    /// shader metadata (`ctx`).
    pub(crate) fn optimise_with(&mut self, passes: u32, ctx: &OptContext) {
        if passes & (FOLD | REUSE | FACTS | LOADS | FIXED | LICM) != 0 {
            // Values merged in one round can make two joins the same in
            // the next (a loop's registers that only go round), and a
            // branch that goes one way leaves blocks with one way in.
            for _ in 0..4 {
                let mut changed = self.merge(passes);
                if passes & LICM != 0 {
                    changed |= self.hoist_loops();
                }
                if passes & FOLD != 0 {
                    changed |= self.collapse_dead_waterfalls();
                    changed |= self.elide_redundant_pre_cull_emit_indices();
                    changed |= self.prune();
                }
                if !changed {
                    break;
                }
            }
            if passes & (REUSE | FIXED) != 0 && super::super::lca_hoist_enabled() {
                let t = self.dominator_tree();
                if self.hoist_sibling_invariants(&t) {
                    let _ = self.merge(passes);
                    if passes & FOLD != 0 {
                        let _ = self.elide_redundant_pre_cull_emit_indices();
                        let _ = self.prune();
                    }
                }
            }
        }
        let mut d2_changed = false;
        if passes & D2 != 0 {
            if passes & WAVESPLIT != 0 {
                d2_changed |= self.pass_wavesplit(ctx);
            }
            if passes & LDSRANGE != 0 {
                d2_changed |= self.pass_ldsrange(ctx);
            }
            if passes & DESCHOIST != 0 {
                d2_changed |= self.pass_deschoist(ctx);
            }
            if passes & BARRIER != 0 {
                d2_changed |= self.pass_barrier(ctx);
            }
            if passes & MEMFENCE != 0 {
                d2_changed |= self.pass_memfence(ctx);
            }
            if d2_changed && passes & (FOLD | REUSE | FACTS | LOADS | FIXED) != 0 {
                for _ in 0..4 {
                    let mut changed = self.merge(passes);
                    if passes & FOLD != 0 {
                        changed |= self.prune();
                    }
                    if !changed {
                        break;
                    }
                }
            }
            // Guard remaining unconditional `SLOT_SHIFTS` (`t253`) loads behind
            // wave-uniform `!in_heap` branches when opted in (`LARP_GUARD_SHIFTS=1`).
            if passes & DESCHOIST != 0 && super::super::guard_shifts() {
                d2_changed |= self.pass_guard_in_heap_shifts(ctx);
            }
        }
        if passes & LICM != 0 && super::super::remat() {
            self.rematerialize_uniforms();
        }
        if passes & FOLD != 0 {
            self.narrow_raw_loads();
        }
        if passes & (REUSE | FIXED) != 0 && super::super::sink_enabled() {
            let _ = self.sink_and_rematerialize();
        }
        if passes & DEAD != 0 {
            self.drop_dead();
        } else if d2_changed {
            self.drop_unused_functions();
            self.drop_unused_tables();
        }
    }

    pub(super) fn opt_bounds(&self, _threads: Option<[u32; 3]>, _wave_size: Option<u32>) -> OptBounds {
        let mut annotate_fn = None;
        let mut binding_fn = None;
        for (idx, f) in self.funcs.iter().enumerate() {
            if f.name == "dx.op.annotateHandle" {
                annotate_fn = Some(idx as u32);
            } else if f.name == "dx.op.createHandleFromBinding" {
                binding_fn = Some(idx as u32);
            }
        }
        OptBounds {
            annotate_fn,
            binding_fn,
        }
    }

    pub(super) fn root_srv_slot(
        &self,
        h: V,
        annotate_fn: Option<u32>,
        binding_fn: Option<u32>,
    ) -> Option<u64> {
        let (ann_id, bind_id) = (annotate_fn?, binding_fn?);
        let V::Inst(a) = h else { return None };
        let Op::Call(cf, cargs) = &self.insts[a as usize].op else {
            return None;
        };
        if *cf != ann_id {
            return None;
        }
        let V::Inst(b) = *cargs.get(1)? else {
            return None;
        };
        let Op::Call(bf, bargs) = &self.insts[b as usize].op else {
            return None;
        };
        if *bf != bind_id {
            return None;
        }
        let V::Const(bind) = *bargs.get(1)? else {
            return None;
        };
        let Const::Aggregate(fields) = &self.consts[bind as usize].1 else {
            return None;
        };
        let field = |n: usize| match self.consts[*fields.get(n)? as usize].1 {
            Const::Int(x) => Some(x as u64 & 0xffff_ffff),
            _ => None,
        };
        if field(2)? == u64::from(ROOT_CBV_SPACE) && field(3)? == 0 {
            field(0)
        } else {
            None
        }
    }

    /// Removes redundant pre-cull `dx.op.emitIndices(idx, 0, 0, 0)` calls
    /// whenever every execution path to `ret` (under the same guard condition,
    /// if guarded) is guaranteed to overwrite `idx` with a subsequent
    /// `dx.op.emitIndices(idx, _, _, _)` (ported from Velox, GPL-3.0-or-later).
    fn elide_redundant_pre_cull_emit_indices(&mut self) -> bool {
        let n = self.blocks.len();
        if n == 0 {
            return false;
        }
        let is_emit_indices = |inst_id: u32| -> Option<(V, bool)> {
            if self.dx_code(inst_id) != Some(169) {
                return None;
            }
            let Op::Call(_, args) = &self.insts[inst_id as usize].op else {
                return None;
            };
            if args.len() != 5 {
                return None;
            }
            let all_zero = self.int_k(args[2]).is_some_and(|(_, k)| k == 0)
                && self.int_k(args[3]).is_some_and(|(_, k)| k == 0)
                && self.int_k(args[4]).is_some_and(|(_, k)| k == 0);
            Some((args[1], all_zero))
        };
        let reached = self.reached();
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
        for b in 0..n {
            if !reached[b] {
                continue;
            }
            for &s in successors(self.blocks[b].term).iter() {
                if s < n && reached[s] {
                    preds[s].push(b);
                }
            }
        }
        let overwritten_from =
            |origin: usize, start_blocks: &[usize], idx: V, assumed: Option<(V, bool)>| -> bool {
                let mut seen = vec![false; n];
                let mut stack: Vec<usize> = Vec::new();
                for &s in start_blocks {
                    if s < n && reached[s] && !seen[s] {
                        seen[s] = true;
                        stack.push(s);
                    }
                }
                let mut saw_overwrite = false;
                while let Some(u) = stack.pop() {
                    if u == origin {
                        return false;
                    }
                    let redefines_tracked = self.blocks[u].phis.iter().any(|&p| {
                        let pv = V::Inst(p);
                        pv == idx || assumed.is_some_and(|(cond, _)| pv == cond)
                    });
                    if redefines_tracked {
                        return false;
                    }
                    if self.blocks[u]
                        .body
                        .iter()
                        .any(|&id| is_emit_indices(id).is_some_and(|(i2, _)| i2 == idx))
                    {
                        saw_overwrite = true;
                        continue;
                    }
                    match self.blocks[u].term {
                        None | Some(Term::Ret) => return false,
                        Some(Term::Br(s)) => {
                            if s < n && reached[s] && !seen[s] {
                                seen[s] = true;
                                stack.push(s);
                            }
                        }
                        Some(Term::CondBr(c2, t2, f2)) => {
                            if let Some((cond, val)) = assumed
                                && c2 == cond
                            {
                                let next = if val { t2 } else { f2 };
                                if next < n && reached[next] && !seen[next] {
                                    seen[next] = true;
                                    stack.push(next);
                                }
                            } else {
                                for next in [t2, f2] {
                                    if next < n && reached[next] && !seen[next] {
                                        seen[next] = true;
                                        stack.push(next);
                                    }
                                }
                            }
                        }
                    }
                }
                saw_overwrite
            };

        let mut drop: Vec<(usize, u32)> = Vec::new();
        for b in 0..n {
            if !reached[b] {
                continue;
            }
            for (pos, &inst_id) in self.blocks[b].body.iter().enumerate() {
                let Some((idx, true)) = is_emit_indices(inst_id) else {
                    continue;
                };
                if self.blocks[b].body[pos + 1..]
                    .iter()
                    .any(|&id| is_emit_indices(id).is_some_and(|(i2, _)| i2 == idx))
                {
                    drop.push((b, inst_id));
                    continue;
                }
                let mut assumed = None;
                if preds[b].len() == 1
                    && self.blocks[b].phis.is_empty()
                    && let Some(Term::Br(after)) = self.blocks[b].term
                    && let Some(Term::CondBr(cond, t, f)) = self.blocks[preds[b][0]].term
                {
                    if t == b && f == after {
                        assumed = Some((cond, true));
                    } else if f == b && t == after {
                        assumed = Some((cond, false));
                    }
                }
                let succs: Vec<usize> = successors(self.blocks[b].term).iter().copied().collect();
                if !succs.is_empty() && overwritten_from(b, &succs, idx, assumed) {
                    drop.push((b, inst_id));
                }
            }
        }
        if drop.is_empty() {
            return false;
        }
        for (b, inst_id) in drop {
            self.blocks[b].body.retain(|&id| id != inst_id);
        }
        true
    }

    /// Shrinks `dx.op.rawBufferLoad.*` trailing channel masks when every user
    /// of the load is `Op::Extract(_, ch)` with `ch < 4` and high channels are
    /// unread (`mask = (1 << (max_ch + 1)) - 1`). Bit-exact.
    fn narrow_raw_loads(&mut self) -> bool {
        let mut is_raw_load = vec![false; self.funcs.len()];
        let mut any_fn = false;
        for (idx, f) in self.funcs.iter().enumerate() {
            if f.name.starts_with("dx.op.rawBufferLoad.") {
                is_raw_load[idx] = true;
                any_fn = true;
            }
        }
        if !any_fn {
            return false;
        }
        let reached = self.reached();
        let n = self.insts.len();
        let mut used_ch = vec![0u8; n];
        let mut non_extract = vec![false; n];
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &id in blk.phis.iter().chain(&blk.body) {
                match self.insts[id as usize].op {
                    Op::Extract(V::Inst(src), ch) if ch < 4 => {
                        used_ch[src as usize] |= 1u8 << ch;
                    }
                    _ => {
                        for_each_operand(&self.insts[id as usize].op, |v| {
                            if let V::Inst(op_id) = v {
                                non_extract[op_id as usize] = true;
                            }
                        });
                    }
                }
            }
            if let Some(Term::CondBr(V::Inst(c), ..)) = blk.term {
                non_extract[c as usize] = true;
            }
        }
        let mut edits: Vec<(u32, u8)> = Vec::new();
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &id in &blk.body {
                if non_extract[id as usize] || used_ch[id as usize] == 0 {
                    continue;
                }
                if let Op::Call(f, ref args) = self.insts[id as usize].op
                    && is_raw_load[f as usize]
                    && args.len() == 6
                    && let Some((8, cur_mask)) = self.int_k(args[4])
                {
                    let hi = 8 - used_ch[id as usize].leading_zeros();
                    let need_mask = (1u8 << hi) - 1;
                    if u64::from(need_mask) < cur_mask {
                        edits.push((id, need_mask));
                    }
                }
            }
        }
        if edits.is_empty() {
            return false;
        }
        for (id, need_mask) in edits {
            let mask_v = self.i8(need_mask);
            if let Op::Call(_, ref mut args) = self.insts[id as usize].op {
                args[4] = mask_v;
            }
        }
        true
    }

    pub(crate) fn is_wave_uniform(&self, value: V) -> bool {
        self.wave_uniform_cached(value, &mut vec![0; self.insts.len()], 0)
    }

    fn wave_uniform_cached(&self, value: V, states: &mut [u8], depth: usize) -> bool {
        fn visit(m: &Module, value: V, states: &mut [u8], depth: usize) -> bool {
            if depth >= 256 {
                return false;
            }
            let V::Inst(i) = value else {
                return match value {
                    V::Const(i) => match &m.consts[i as usize].1 {
                        Const::Undef => false,
                        Const::Aggregate(items) => items.iter().all(|&n| visit(m, V::Const(n), states, depth + 1)),
                        _ => true,
                    },
                    V::Global(_) => true,
                    _ => false,
                };
            };
            match states[i as usize] {
                1 | 2 => return false,
                3 => return true,
                _ => states[i as usize] = 1,
            }
            let op = &m.insts[i as usize].op;
            let pure = match op {
                Op::Bin(..) | Op::Cast(..) | Op::Cmp(..) | Op::Select(..)
                | Op::Extract(..) | Op::Gep(..) => true,
                Op::Call(f, _) => {
                    let name = &m.funcs[*f as usize].name;
                    if name.starts_with("dx.op.waveReadLaneFirst") {
                        states[i as usize] = 3;
                        return true;
                    }
                    name.starts_with("dx.op.cbufferLoadLegacy")
                        || name == "dx.op.createHandleFromBinding"
                        || name == "dx.op.annotateHandle"
                }
                _ => false,
            };
            let mut uniform = pure;
            if pure {
                for_each_operand(op, |operand| {
                    if uniform {
                        uniform = visit(m, operand, states, depth + 1);
                    }
                });
            }
            states[i as usize] = if uniform { 3 } else { 2 };
            uniform
        }
        visit(self, value, states, depth)
    }

    fn rematerialize_uniforms(&mut self) {
        if self.blocks.is_empty() {
            return;
        }
        let tree = self.dominator_tree();
        let mut parent = vec![usize::MAX; self.blocks.len()];
        parent[0] = 0;
        for (block, children) in tree.children.iter().enumerate() {
            for &child in children {
                parent[child] = block;
            }
        }
        let dominates = |ancestor: usize, mut block: usize| {
            while block != usize::MAX {
                if block == ancestor { return true; }
                let next = parent[block];
                if next == block { break; }
                block = next;
            }
            false
        };
        let mut loops = Vec::new();
        for &block in &tree.order {
            for &header in successors(self.blocks[block].term).iter() {
                if dominates(header, block) {
                    let mut body = vec![false; self.blocks.len()];
                    body[header] = true;
                    let mut stack = vec![block];
                    while let Some(b) = stack.pop() {
                        if body[b] { continue; }
                        body[b] = true;
                        stack.extend(tree.preds[b].iter().copied());
                    }
                    loops.push(body);
                }
            }
        }
        let mut uses = vec![Vec::new(); self.insts.len()];
        let mut special = vec![false; self.insts.len()];
        for &block in &tree.order {
            for &i in &self.blocks[block].phis {
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(id) = v { special[id as usize] = true; }
                });
            }
            for &i in &self.blocks[block].body {
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(id) = v { uses[id as usize].push((block, i)); }
                });
            }
            if let Some(Term::CondBr(V::Inst(id), ..)) = self.blocks[block].term {
                special[id as usize] = true;
            }
        }
        let mut uniform_states = vec![0; self.insts.len()];
        for &from in &tree.order {
            let instructions = self.blocks[from].body.clone();
            for i in instructions {
                if special[i as usize] || uses[i as usize].is_empty() {
                    continue;
                }
                let op = &self.insts[i as usize].op;
                let cheap = match op {
                    Op::Bin(_, a, b) => matches!(a, V::Const(_)) || matches!(b, V::Const(_)),
                    Op::Cast(..) | Op::Gep(..) => true,
                    Op::Call(f, _) => matches!(self.funcs[*f as usize].name.as_str(),
                        "dx.op.createHandleFromBinding" | "dx.op.annotateHandle"),
                    _ => false,
                };
                let target = uses[i as usize][0].0;
                if !cheap || !self.wave_uniform_cached(V::Inst(i), &mut uniform_states, 0) || from == target
                    || !uses[i as usize].iter().all(|&(b, _)| b == target)
                    || !dominates(from, target)
                    || loops.iter().any(|body| body[target] && !body[from])
                {
                    continue;
                }
                let Some(first) = self.blocks[target].body.iter().position(|id| {
                    uses[i as usize].iter().any(|&(_, use_id)| use_id == *id)
                }) else { continue };
                self.blocks[from].body.retain(|&id| id != i);
                self.blocks[target].body.insert(first, i);
            }
        }
    }

    fn hoist_loops(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let mut parent = vec![usize::MAX; self.blocks.len()];
        parent[0] = 0;
        for (b, children) in tree.children.iter().enumerate() {
            for &child in children {
                parent[child] = b;
            }
        }
        let dominates = |ancestor: usize, mut block: usize| {
            while block != usize::MAX {
                if block == ancestor {
                    return true;
                }
                let next = parent[block];
                if next == block {
                    break;
                }
                block = next;
            }
            false
        };
        let mut latches: HashMap<usize, Vec<usize>> = HashMap::new();
        for &block in &tree.order {
            for &header in successors(self.blocks[block].term).iter() {
                if dominates(header, block) {
                    latches.entry(header).or_default().push(block);
                }
            }
        }
        let mut loops = Vec::new();
        for (header, latches) in latches {
            let mut body = vec![false; self.blocks.len()];
            body[header] = true;
            let mut stack = latches.clone();
            while let Some(block) = stack.pop() {
                if body[block] {
                    continue;
                }
                body[block] = true;
                stack.extend(tree.preds[block].iter().copied());
            }
            let mut outside: Vec<_> = tree.preds[header].iter().copied().filter(|&p| !body[p]).collect();
            outside.sort_unstable();
            outside.dedup();
            let [pre] = outside[..] else { continue };
            if !matches!(self.blocks[pre].term, Some(Term::Br(target)) if target == header) {
                continue;
            }
            let exits: Vec<_> = tree.order.iter().copied().filter(|&b| body[b]
                && successors(self.blocks[b].term).iter().any(|&s| !body[s])).collect();
            let candidates: Vec<_> = tree.order.iter().copied().filter(|&b| body[b]
                && latches.iter().chain(&exits).all(|&end| dominates(b, end))).collect();
            loops.push((body.iter().filter(|&&in_loop| in_loop).count(), body, pre, candidates));
        }
        loops.sort_by_key(|l| l.0);
        const MAX_LOOP_LIVE_IN: usize = 48;
        const MAX_HOIST_PER_LOOP: usize = 16;
        let effects = self.effects();
        let every = !self.stores_to_buffers();
        let mut changed = false;
        for (_, body, pre, candidates) in loops {
            let mut where_defined = vec![usize::MAX; self.insts.len()];
            for (block, data) in self.blocks.iter().enumerate() {
                for &i in data.phis.iter().chain(&data.body) {
                    where_defined[i as usize] = block;
                }
            }
            // Occupancy cap: skip hoisting when a loop already has heavy live-in pressure.
            let mut live_in = std::collections::HashSet::new();
            for (b, &in_loop) in body.iter().enumerate() {
                if !in_loop {
                    continue;
                }
                for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                    for_each_operand(&self.insts[i as usize].op, |v| {
                        if let V::Inst(def) = v {
                            let from = where_defined[def as usize];
                            if from != usize::MAX && !body[from] {
                                live_in.insert(def);
                            }
                        }
                    });
                }
            }
            if live_in.len() > MAX_LOOP_LIVE_IN {
                continue;
            }
            let mut hoisted_count = 0usize;
            loop {
                let mut moved = false;
                for &block in &candidates {
                    let instructions = std::mem::take(&mut self.blocks[block].body);
                    let mut kept = Vec::with_capacity(instructions.len());
                    for i in instructions {
                        if hoisted_count >= MAX_HOIST_PER_LOOP {
                            kept.push(i);
                            continue;
                        }
                        let op = &self.insts[i as usize].op;
                        let movable = match op {
                            Op::Bin(..) | Op::Cast(..) | Op::Cmp(..) | Op::Select(..) | Op::Extract(..) | Op::Gep(..) => true,
                            Op::Call(f, _) => {
                                let name = self.funcs[*f as usize].name.strip_prefix("dx.op.")
                                    .unwrap_or(&self.funcs[*f as usize].name);
                                !name.starts_with("wave") && !name.starts_with("quad")
                                    && (effects[*f as usize] == Effect::Pure || self.fixed_read(i, every))
                            }
                            _ => false,
                        };
                        let mut invariant = movable;
                        for_each_operand(op, |v| {
                            if let V::Inst(def) = v {
                                let from = where_defined[def as usize];
                                invariant &= from != usize::MAX && !body[from] && dominates(from, pre);
                            }
                        });
                        if invariant {
                            self.blocks[pre].body.push(i);
                            where_defined[i as usize] = pre;
                            hoisted_count += 1;
                            moved = true;
                            changed = true;
                        } else {
                            kept.push(i);
                        }
                    }
                    self.blocks[block].body = kept;
                }
                if !moved || hoisted_count >= MAX_HOIST_PER_LOOP {
                    break;
                }
            }
        }
        changed
    }

    /// Per function: what a call of it does.
    pub(super) fn effects(&self) -> Vec<Effect> {
        self.funcs.iter().map(effect).collect()
    }

    /// The blocks reached from the entry.
    pub(super) fn reached(&self) -> Vec<bool> {
        let mut seen = vec![false; self.blocks.len()];
        if self.blocks.is_empty() {
            return seen;
        }
        let mut stack = vec![0usize];
        seen[0] = true;
        while let Some(b) = stack.pop() {
            for &s in successors(self.blocks[b].term).iter() {
                if !seen[s] {
                    seen[s] = true;
                    stack.push(s);
                }
            }
        }
        seen
    }

    pub(super) fn dominator_tree(&self) -> Tree {
        let n = self.blocks.len();
        let succs = |b: usize| successors(self.blocks[b].term);
        // Reverse postorder, as `write` lays the blocks out.
        let mut seen = vec![false; n];
        let mut post = Vec::new();
        let mut stack = vec![(0usize, 0usize)];
        seen[0] = true;
        while let Some(top) = stack.last_mut() {
            let (b, k) = *top;
            top.1 += 1;
            match succs(b).get(k) {
                Some(&s) if !seen[s] => {
                    seen[s] = true;
                    stack.push((s, 0));
                }
                Some(_) => {}
                None => {
                    post.push(b);
                    stack.pop();
                }
            }
        }
        post.reverse();
        let order = post;
        let mut number = vec![usize::MAX; n];
        for (k, &b) in order.iter().enumerate() {
            number[b] = k;
        }
        let mut preds = vec![Vec::new(); n];
        for &b in &order {
            for &s in succs(b).iter() {
                preds[s].push(b);
            }
        }
        // Immediate dominators (Cooper, Harvey and Kennedy's iteration).
        let mut idom = vec![usize::MAX; n];
        idom[0] = 0;
        let mut changed = true;
        while changed {
            changed = false;
            for &b in &order[1..] {
                let mut new = usize::MAX;
                for &p in &preds[b] {
                    if idom[p] == usize::MAX {
                        continue;
                    }
                    if new == usize::MAX {
                        new = p;
                        continue;
                    }
                    let (mut x, mut y) = (p, new);
                    while x != y {
                        while number[x] > number[y] {
                            x = idom[x];
                        }
                        while number[y] > number[x] {
                            y = idom[y];
                        }
                    }
                    new = x;
                }
                if idom[b] != new {
                    idom[b] = new;
                    changed = true;
                }
            }
        }
        let mut children = vec![Vec::new(); n];
        for &b in &order[1..] {
            children[idom[b]].push(b);
        }
        Tree {
            order,
            children,
            preds,
            idom,
            rpo: number,
        }
    }

    /// Notes that `v` (an i1) is `holds` in the block being walked, and what
    /// follows from it for the values `v` was made of.
    fn learn(&self, v: V, holds: bool, facts: &mut Facts, learned: &mut Learned, depth: u32) {
        let V::Inst(i) = v else { return };
        if facts.bits.contains_key(&v) {
            return;
        }
        facts.bits.insert(v, holds);
        learned.bits.push(v);
        if depth == 0 {
            return;
        }
        match self.insts[i as usize].op {
            // Both terms of an `and` that holds hold; neither of an `or`
            // that does not.
            Op::Bin(Bin::And, a, b) if holds => {
                self.learn(a, true, facts, learned, depth - 1);
                self.learn(b, true, facts, learned, depth - 1);
            }
            Op::Bin(Bin::Or, a, b) if !holds => {
                self.learn(a, false, facts, learned, depth - 1);
                self.learn(b, false, facts, learned, depth - 1);
            }
            Op::Bin(Bin::Xor, a, b) => {
                let (x, k) = match (self.int_k(a), self.int_k(b)) {
                    (None, Some((1, k))) => (a, k),
                    (Some((1, k)), None) => (b, k),
                    _ => return,
                };
                self.learn(x, holds != (k != 0), facts, learned, depth - 1);
            }
            // The opposite comparison of the same operands.
            Op::Cmp(p, a, b) => {
                let key = (opposite(p), a, b);
                if let std::collections::hash_map::Entry::Vacant(e) = facts.compares.entry(key) {
                    e.insert(!holds);
                    learned.compares.push(key);
                }
            }
            _ => {}
        }
    }

    pub(super) fn int_bits(&self, ty: Ty) -> Option<u32> {
        match self.types[ty.0 as usize] {
            TypeDef::Int(bits) => Some(bits),
            _ => None,
        }
    }

    /// An integer constant's width and value (the bits of that width).
    pub(super) fn int_k(&self, v: V) -> Option<(u32, u64)> {
        let V::Const(i) = v else { return None };
        let (ty, Const::Int(x)) = &self.consts[i as usize] else {
            return None;
        };
        let bits = self.int_bits(*ty)?;
        Some((bits, *x as u64 & mask(bits)))
    }

    /// Whether `v` is proven to have its upper 16 bits zero (an `i16` zero-extended
    /// to `i32`, or masked by `<= 0xffff`, or a constant `<= 0xffff`).
    fn zero_upper16(&self, v: V) -> bool {
        if let Some((_, k)) = self.int_k(v) {
            return k <= 0xffff;
        }
        let V::Inst(id) = v else { return false };
        match self.insts[id as usize].op {
            Op::Cast(Cast::ZExt, src) => self.int_bits(self.type_of(src)).is_some_and(|b| b <= 16),
            Op::Bin(Bin::And, a, b) => {
                self.int_k(a).is_some_and(|(_, k)| k <= 0xffff)
                    || self.int_k(b).is_some_and(|(_, k)| k <= 0xffff)
            }
            Op::Bin(Bin::LShr, _, s) => self.int_k(s).is_some_and(|(_, k)| k >= 16),
            _ => false,
        }
    }

    /// The constant `x` of the integer type `ty`, kept sign-extended as
    /// [`Module::i32`] and [`Module::bool`] keep theirs.
    fn k(&mut self, ty: Ty, bits: u32, x: u64) -> V {
        self.int_const(ty, signed(bits, x & mask(bits)))
    }

    /// The value instruction `i` is known to have without it, if any: a
    /// constant or an earlier value. May instead give `i` simpler operands
    /// (`changed` says so).
    fn simplify(&mut self, i: u32, changed: &mut bool) -> Option<V> {
        let ty = self.insts[i as usize].ty;
        match self.insts[i as usize].op {
            Op::Bin(op, a, b) => {
                // Floats: `x + 0.0`, `x * 1.0` and the like are not `x` for
                // every `x` (a negative zero, a signalling NaN).
                let bits = self.int_bits(ty)?;
                let (ka, kb) = (self.int_k(a).map(|k| k.1), self.int_k(b).map(|k| k.1));
                let all = mask(bits);
                if let (Some(x), Some(y)) = (ka, kb) {
                    // A shift by the width or more and a division by zero
                    // have no defined result: left as they are.
                    let amount = u32::try_from(y).ok().filter(|&y| y < bits);
                    let r = match op {
                        Bin::Add => x.wrapping_add(y),
                        Bin::Sub => x.wrapping_sub(y),
                        Bin::Mul => x.wrapping_mul(y),
                        Bin::And => x & y,
                        Bin::Or => x | y,
                        Bin::Xor => x ^ y,
                        Bin::Shl => x << amount?,
                        Bin::LShr => x >> amount?,
                        Bin::AShr => (signed(bits, x) >> amount?) as u64,
                        Bin::UDiv if y != 0 => x / y,
                        Bin::URem if y != 0 => x % y,
                        _ => return None,
                    };
                    return Some(self.k(ty, bits, r));
                }
                match (op, ka, kb) {
                    (
                        Bin::Add | Bin::Sub | Bin::Or | Bin::Xor | Bin::Shl | Bin::LShr | Bin::AShr,
                        _,
                        Some(0),
                    ) => Some(a),
                    (Bin::Add | Bin::Or | Bin::Xor, Some(0), _) => Some(b),
                    (Bin::Mul | Bin::UDiv, _, Some(1)) => Some(a),
                    (Bin::Mul, Some(1), _) => Some(b),
                    (Bin::Mul | Bin::And, _, Some(0)) => Some(b),
                    (Bin::Mul | Bin::And, Some(0), _) => Some(a),
                    (Bin::And, _, Some(m)) if m == all => Some(a),
                    (Bin::And, Some(m), _) if m == all => Some(b),
                    (Bin::Or, _, Some(m)) if m == all => Some(b),
                    (Bin::Or, Some(m), _) if m == all => Some(a),
                    (Bin::And | Bin::Or, _, _) if a == b => Some(a),
                    // 16-bit half pack/unpack folding (`zext i16` masked by 0xffff is itself).
                    (Bin::And, _, Some(0xffff)) if bits == 32 && self.zero_upper16(a) => Some(a),
                    (Bin::And, Some(0xffff), _) if bits == 32 && self.zero_upper16(b) => Some(b),
                    // `lshr(or(lo16, shl(hi16, 16)), 16)` -> `hi16`, and `lshr(shl(x16, 16), 16)` -> `x16`.
                    (Bin::LShr, _, Some(16)) if bits == 32 => {
                        let V::Inst(ai) = a else { return None };
                        match self.insts[ai as usize].op {
                            Op::Bin(Bin::Shl, c, s)
                                if self.int_k(s).is_some_and(|(_, k)| k == 16)
                                    && self.zero_upper16(c) =>
                            {
                                Some(c)
                            }
                            Op::Bin(Bin::Or, x, y) => {
                                let hi_of = |lo: V, hi: V| -> Option<V> {
                                    if !self.zero_upper16(lo) {
                                        return None;
                                    }
                                    let V::Inst(hi_i) = hi else { return None };
                                    if let Op::Bin(Bin::Shl, c, s) = self.insts[hi_i as usize].op
                                        && self.int_k(s).is_some_and(|(_, k)| k == 16)
                                        && self.zero_upper16(c)
                                    {
                                        Some(c)
                                    } else {
                                        None
                                    }
                                };
                                hi_of(x, y).or_else(|| hi_of(y, x))
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            Op::Cmp(p, a, b) if p <= pred::TRUE => {
                // Two float constants compare one way (`v_mul_legacy` asks
                // whether its constant factor is zero).
                let (V::Const(x), V::Const(y)) = (a, b) else {
                    return None;
                };
                let (Const::Float(x), Const::Float(y)) =
                    (&self.consts[x as usize].1, &self.consts[y as usize].1)
                else {
                    return None;
                };
                let (x, y) = (f32::from_bits(*x), f32::from_bits(*y));
                let unordered = x.is_nan() || y.is_nan();
                // Bits 0-2 of a predicate: equal, greater, less; bit 3:
                // or unordered.
                let holds = if unordered {
                    p & 8 != 0
                } else {
                    (p & 1 != 0 && x == y) || (p & 2 != 0 && x > y) || (p & 4 != 0 && x < y)
                };
                Some(self.bool(holds))
            }
            Op::Cmp(p, a, b) => {
                if !(pred::EQ..=pred::SLE).contains(&p) {
                    return None;
                }
                let holds = |x: u64, y: u64, bits: u32| {
                    let (sx, sy) = (signed(bits, x), signed(bits, y));
                    match p {
                        pred::EQ => x == y,
                        pred::NE => x != y,
                        pred::IUGT => x > y,
                        pred::IUGE => x >= y,
                        pred::IULT => x < y,
                        pred::IULE => x <= y,
                        pred::SGT => sx > sy,
                        pred::SGE => sx >= sy,
                        pred::SLT => sx < sy,
                        _ => sx <= sy,
                    }
                };
                if let (Some((bits, x)), Some((_, y))) = (self.int_k(a), self.int_k(b)) {
                    return Some(self.bool(holds(x, y, bits)));
                }
                if a == b {
                    return Some(self.bool(holds(0, 0, 32)));
                }
                // A bit widened and tested again is the bit.
                if p == pred::NE
                    && self.int_k(b).is_some_and(|k| k.1 == 0)
                    && let V::Inst(z) = a
                    && let Op::Cast(Cast::ZExt, x) = self.insts[z as usize].op
                    && self.type_of(x) == ty
                {
                    return Some(x);
                }
                None
            }
            Op::Select(c, mut t, mut f) => {
                if let Some((_, c)) = self.int_k(c) {
                    return Some(if c != 0 { t } else { f });
                }
                // Under the same condition an inner select is one of its
                // operands (two guarded writes of one register in a row).
                let mut inner = false;
                while let V::Inst(x) = t
                    && let Op::Select(c2, t2, _) = self.insts[x as usize].op
                    && c2 == c
                {
                    (t, inner) = (t2, true);
                }
                while let V::Inst(x) = f
                    && let Op::Select(c2, _, f2) = self.insts[x as usize].op
                    && c2 == c
                {
                    (f, inner) = (f2, true);
                }
                if t == f {
                    return Some(t);
                }
                if self.int_bits(ty) == Some(1)
                    && self.int_k(t).is_some_and(|k| k.1 == 1)
                    && self.int_k(f).is_some_and(|k| k.1 == 0)
                {
                    return Some(c);
                }
                if inner {
                    self.insts[i as usize].op = Op::Select(c, t, f);
                    *changed = true;
                }
                None
            }
            Op::Cast(op, x) => {
                let from = self.type_of(x);
                let through = match x {
                    V::Inst(y) => match self.insts[y as usize].op {
                        Op::Cast(op2, z) => Some((op2, z)),
                        _ => None,
                    },
                    _ => None,
                };
                match op {
                    Cast::Bitcast => {
                        if from == ty {
                            return Some(x);
                        }
                        // There and back: the bits are the same.
                        if let Some((Cast::Bitcast, z)) = through
                            && self.type_of(z) == ty
                        {
                            return Some(z);
                        }
                        let V::Const(c) = x else { return None };
                        let to_float = matches!(self.types[ty.0 as usize], TypeDef::Float);
                        match self.consts[c as usize].1 {
                            Const::Int(bits) if to_float && self.int_bits(from) == Some(32) => {
                                Some(self.f32(bits as u32))
                            }
                            Const::Float(bits) if self.int_bits(ty) == Some(32) => {
                                Some(self.int_const(ty, i64::from(bits as i32)))
                            }
                            _ => None,
                        }
                    }
                    Cast::ZExt | Cast::SExt | Cast::Trunc => {
                        let to = self.int_bits(ty)?;
                        if let Some((bits, k)) = self.int_k(x) {
                            let k = if op == Cast::SExt {
                                signed(bits, k) as u64
                            } else {
                                k
                            };
                            return Some(self.k(ty, to, k));
                        }
                        // Widened and narrowed again.
                        if op == Cast::Trunc
                            && let Some((Cast::ZExt | Cast::SExt, z)) = through
                            && self.type_of(z) == ty
                        {
                            return Some(z);
                        }
                        // Truncating to `to` bits drops upper bits: peel `& mask` or `| (hi << >=to)`.
                        if op == Cast::Trunc
                            && to < 64
                            && let V::Inst(xi) = x
                        {
                            let lo_mask = mask(to);
                            match self.insts[xi as usize].op {
                                Op::Bin(Bin::And, a, b) => {
                                    if self.int_k(b).is_some_and(|(_, k)| k & lo_mask == lo_mask) {
                                        self.insts[i as usize].op = Op::Cast(Cast::Trunc, a);
                                        *changed = true;
                                        return None;
                                    }
                                    if self.int_k(a).is_some_and(|(_, k)| k & lo_mask == lo_mask) {
                                        self.insts[i as usize].op = Op::Cast(Cast::Trunc, b);
                                        *changed = true;
                                        return None;
                                    }
                                }
                                Op::Bin(Bin::Or, a, b) => {
                                    let shifted_out = |v: V| -> bool {
                                        let V::Inst(vi) = v else { return false };
                                        matches!(
                                            self.insts[vi as usize].op,
                                            Op::Bin(Bin::Shl, _, s)
                                                if self.int_k(s).is_some_and(|(_, k)| k >= u64::from(to))
                                        )
                                    };
                                    if shifted_out(b) {
                                        self.insts[i as usize].op = Op::Cast(Cast::Trunc, a);
                                        *changed = true;
                                        return None;
                                    }
                                    if shifted_out(a) {
                                        self.insts[i as usize].op = Op::Cast(Cast::Trunc, b);
                                        *changed = true;
                                        return None;
                                    }
                                }
                                _ => {}
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            Op::Call(f, ref args) if args.len() == 3 => {
                // Fold `dx.op.binary.i32` IMax(37), IMin(38), UMax(39), UMin(40)
                // on constants, identities, and chained `UMin(UMin(x, A), B)`.
                if self.funcs[f as usize].name != "dx.op.binary.i32" {
                    return None;
                }
                let (_, opcode) = self.int_k(args[0])?;
                if !matches!(opcode, 37..=40) {
                    return None;
                }
                let (a, b) = (args[1], args[2]);
                let (ka, kb) = (self.int_k(a).map(|k| k.1), self.int_k(b).map(|k| k.1));
                if let (Some(x), Some(y)) = (ka, kb) {
                    let r = match opcode {
                        37 => (x as i32).max(y as i32) as u32,
                        38 => (x as i32).min(y as i32) as u32,
                        39 => (x as u32).max(y as u32),
                        _ => (x as u32).min(y as u32),
                    };
                    return Some(self.i32(r));
                }
                if a == b {
                    return Some(a);
                }
                if opcode == 40 {
                    // UMin identities & chained UMin(UMin(x, k1), k2).
                    if ka == Some(0) || kb == Some(0) {
                        return Some(self.i32(0));
                    }
                    if kb == Some(u64::from(u32::MAX)) {
                        return Some(a);
                    }
                    if ka == Some(u64::from(u32::MAX)) {
                        return Some(b);
                    }
                    if let Some(k2) = kb
                        && let V::Inst(ai) = a
                        && let Op::Call(af, ref a_args) = self.insts[ai as usize].op
                        && self.funcs[af as usize].name == "dx.op.binary.i32"
                        && a_args.len() == 3
                        && self.int_k(a_args[0]).is_some_and(|(_, op)| op == 40)
                    {
                        let inner_x = a_args[1];
                        let inner_k = self.int_k(a_args[2]).map(|k| k.1);
                        if let Some(k1) = inner_k {
                            if k1 <= k2 {
                                return Some(a);
                            }
                            if let Op::Call(_, ref mut my_args) = self.insts[i as usize].op {
                                my_args[1] = inner_x;
                                *changed = true;
                            }
                        }
                    }
                } else if opcode == 39 {
                    if kb == Some(0) {
                        return Some(a);
                    }
                    if ka == Some(0) {
                        return Some(b);
                    }
                    if ka == Some(u64::from(u32::MAX)) || kb == Some(u64::from(u32::MAX)) {
                        return Some(self.i32(u32::MAX));
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// What kind of instruction `i` is for merging.
    pub(super) fn class(&self, effects: &[Effect], i: u32) -> Effect {
        match &self.insts[i as usize].op {
            Op::Bin(..)
            | Op::Cast(..)
            | Op::Cmp(..)
            | Op::Select(..)
            | Op::Extract(..)
            | Op::Gep(..) => Effect::Pure,
            Op::Load(p) => {
                // A constant table reads the same whatever is stored.
                let base = match *p {
                    V::Inst(g) => match &self.insts[g as usize].op {
                        Op::Gep(_, base, _) => *base,
                        _ => *p,
                    },
                    _ => *p,
                };
                match base {
                    V::Global(g) if self.globals[g as usize].init.is_some() => Effect::Pure,
                    _ => Effect::Reads,
                }
            }
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => Effect::Writes,
            Op::Phi(_) => Effect::Lanes,
            Op::Call(f, _) => effects[*f as usize],
        }
    }

    /// Whether the program holds a store to a buffer or an atomic (texture
    /// stores change no buffer).
    fn stores_to_buffers(&self) -> bool {
        self.blocks.iter().flat_map(|blk| &blk.body).any(|&i| {
            let Op::Call(f, _) = &self.insts[i as usize].op else {
                return false;
            };
            let name = self.funcs[*f as usize].name.as_str();
            let name = name.strip_prefix("dx.op.").unwrap_or(name);
            name.starts_with("bufferStore") || name.starts_with("rawBufferStore") || name.starts_with("atomic")
        })
    }

    /// [`FIXED`]: whether `i` reads a buffer the program cannot change:
    /// any buffer read where the program stores to none (`every`), else a
    /// read of one of the host's own tables, which no view of the title's
    /// lies in.
    fn fixed_read(&self, i: u32, every: bool) -> bool {
        let call = |v: V, name: &str| -> Option<&[V]> {
            let V::Inst(a) = v else { return None };
            let Op::Call(f, args) = &self.insts[a as usize].op else {
                return None;
            };
            (self.funcs[*f as usize].name == name).then_some(&args[..])
        };
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return false;
        };
        let name = self.funcs[*f as usize].name.as_str();
        let name = name.strip_prefix("dx.op.").unwrap_or(name);
        if !(name.starts_with("rawBufferLoad") || name.starts_with("bufferLoad")) {
            return false;
        }
        if every {
            return true;
        }
        // The handle's binding: (first, last, space, class), class 0 an SRV.
        let binding = || -> Option<bool> {
            let annotated = call(*args.get(1)?, "dx.op.annotateHandle")?;
            let made = call(*annotated.get(1)?, "dx.op.createHandleFromBinding")?;
            let V::Const(bind) = *made.get(1)? else {
                return None;
            };
            let Const::Aggregate(fields) = &self.consts[bind as usize].1 else {
                return None;
            };
            let field = |n: usize| match self.consts[*fields.get(n)? as usize].1 {
                Const::Int(x) => Some(x as u64 & 0xffff_ffff),
                _ => None,
            };
            let tables = [SLOT_TABLES, SLOT_SHIFTS, SLOT_STRIDES].map(u64::from);
            Some(tables.contains(&field(0)?) && field(2)? == u64::from(ROOT_CBV_SPACE) && field(3)? == 0)
        };
        binding().unwrap_or(false)
    }

    fn key(&self, i: u32) -> Option<Key> {
        let inst = &self.insts[i as usize];
        Some(match &inst.op {
            Op::Bin(op, a, b) => {
                // Integer sums, products and bit operations whichever way
                // round; float ones as written (which NaN an operation of
                // two NaNs gives is the hardware's choice by operand).
                let commutes = matches!(op, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                    && self.int_bits(inst.ty).is_some();
                let (a, b) = if commutes && b < a {
                    (*b, *a)
                } else {
                    (*a, *b)
                };
                Key::Bin(*op as u8, a, b)
            }
            Op::Cast(op, v) => Key::Cast(*op as u8, inst.ty, *v),
            Op::Cmp(p, a, b) => Key::Cmp(*p, *a, *b),
            Op::Select(c, t, f) => Key::Select(*c, *t, *f),
            Op::Extract(a, n) => Key::Extract(*a, *n),
            Op::Call(f, args) => Key::Call(*f, args.clone()),
            Op::Gep(ty, p, idx) => Key::Gep(*ty, *p, idx.clone()),
            Op::Load(p) => Key::Load(*p),
            _ => return None,
        })
    }

    /// [`FOLD`], [`REUSE`], [`FACTS`], [`LOADS`] and [`FIXED`]: one walk over the
    /// dominator tree. Returns whether anything changed.
    fn merge(&mut self, passes: u32) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let effects = self.effects();
        let tree = self.dominator_tree();
        let fixed = (passes & FIXED != 0).then(|| !self.stores_to_buffers());
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut changed = false;
        // Joins of one value: until none is left (one gone can leave
        // another with one value).
        if passes & FOLD != 0 {
            let mut again = true;
            while again {
                again = false;
                for &b in &tree.order {
                    for &p in &self.blocks[b].phis {
                        if repl[p as usize].is_some() {
                            continue;
                        }
                        let Op::Phi(incoming) = &self.insts[p as usize].op else {
                            continue;
                        };
                        let mut one = None;
                        let mut same = true;
                        for &(v, _) in incoming {
                            let v = resolve(&repl, v);
                            if v == V::Inst(p) {
                                continue;
                            }
                            match one {
                                None => one = Some(v),
                                Some(o) if o == v => {}
                                Some(_) => same = false,
                            }
                        }
                        if let (true, Some(v)) = (same, one) {
                            repl[p as usize] = Some(v);
                            again = true;
                            changed = true;
                        }
                    }
                }
            }
        }
        // The values every path to the block being walked has computed
        // (those of the blocks above it in the tree, and its own so far).
        let mut known: HashMap<Key, V> = HashMap::new();
        // The reads of the block being walked since its last store.
        let mut read: HashMap<Key, V> = HashMap::new();
        let mut facts = Facts::default();
        let (yes, no) = (self.bool(true), self.bool(false));
        enum Step {
            Enter(usize),
            Leave(Vec<Key>, Learned),
        }
        let mut steps = vec![Step::Enter(0)];
        while let Some(step) = steps.pop() {
            let b = match step {
                Step::Enter(b) => b,
                Step::Leave(keys, learned) => {
                    for k in keys {
                        known.remove(&k);
                    }
                    for v in learned.bits {
                        facts.bits.remove(&v);
                    }
                    for k in learned.compares {
                        facts.compares.remove(&k);
                    }
                    continue;
                }
            };
            let mut added = Vec::new();
            // Reached from one block alone, by one side of its branch: the
            // condition is that side's, here and in every block below.
            let mut learned = Learned::default();
            if passes & FACTS != 0
                && let [p] = tree.preds[b][..]
                && let Some(Term::CondBr(c, t, f)) = self.blocks[p].term
                && t != f
            {
                self.learn(resolve(&repl, c), b == t, &mut facts, &mut learned, 8);
            }
            let known_bit = |facts: &Facts, v: V| match facts.bits.get(&v) {
                Some(true) => yes,
                Some(false) => no,
                None => v,
            };
            read.clear();
            // Two joins of the same values from the same blocks are one.
            if passes & REUSE != 0 && self.blocks[b].phis.len() > 1 {
                let mut joins: HashMap<Vec<(usize, V)>, V> = HashMap::new();
                for &p in &self.blocks[b].phis {
                    if repl[p as usize].is_some() {
                        continue;
                    }
                    let ty = self.insts[p as usize].ty;
                    let Op::Phi(incoming) = &self.insts[p as usize].op else {
                        continue;
                    };
                    let mut key: Vec<(usize, V)> = incoming
                        .iter()
                        .map(|&(v, from)| (from, resolve(&repl, v)))
                        .collect();
                    key.sort();
                    // The type too: an undefined value of one type is not
                    // that of another.
                    key.push((ty.0 as usize, V::Global(u32::MAX)));
                    match joins.get(&key) {
                        Some(&first) => {
                            repl[p as usize] = Some(first);
                            changed = true;
                        }
                        None => {
                            joins.insert(key, V::Inst(p));
                        }
                    }
                }
            }
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut kept = Vec::with_capacity(body.len());
            for i in body {
                map_operands(&mut self.insts[i as usize].op, |v| {
                    let v = resolve(&repl, v);
                    let bit = known_bit(&facts, v);
                    changed |= bit != v;
                    bit
                });
                if let Op::Cmp(p, x, y) = self.insts[i as usize].op
                    && let Some(&holds) = facts.compares.get(&(p, x, y))
                {
                    repl[i as usize] = Some(if holds { yes } else { no });
                    changed = true;
                    continue;
                }
                if passes & FOLD != 0
                    && let Some(v) = self.simplify(i, &mut changed)
                {
                    repl[i as usize] = Some(v);
                    changed = true;
                    continue;
                }
                let class = self.class(&effects, i);
                let unchanging = match class {
                    Effect::Pure => passes & REUSE != 0,
                    Effect::Reads => fixed.is_some_and(|every| self.fixed_read(i, every)),
                    _ => false,
                };
                if unchanging && let Some(key) = self.key(i) {
                    if let Some(&first) = known.get(&key) {
                        repl[i as usize] = Some(first);
                        changed = true;
                        continue;
                    }
                    known.insert(key.clone(), V::Inst(i));
                    added.push(key);
                }
                // Reads of memory, and wave operations (the same lanes run
                // the whole block): the block's own earlier one.
                if passes & LOADS != 0
                    && matches!(class, Effect::Reads | Effect::Lanes)
                    && let Some(key) = self.key(i)
                {
                    if let Some(&first) = read.get(&key) {
                        repl[i as usize] = Some(first);
                        changed = true;
                        continue;
                    }
                    read.insert(key, V::Inst(i));
                }
                if class == Effect::Writes {
                    read.clear();
                }
                kept.push(i);
            }
            self.blocks[b].body = kept;
            if let Some(Term::CondBr(c, t, f)) = self.blocks[b].term {
                let c = known_bit(&facts, resolve(&repl, c));
                self.blocks[b].term = Some(Term::CondBr(c, t, f));
            }
            steps.push(Step::Leave(added, learned));
            for &c in tree.children[b].iter().rev() {
                steps.push(Step::Enter(c));
            }
        }
        if !changed {
            return false;
        }
        // Everything that read a replaced value reads its replacement
        // (joins read values from blocks walked after them).
        for blk in &mut self.blocks {
            blk.phis.retain(|&p| repl[p as usize].is_none());
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
            }
        }
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for blk in blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut insts[i as usize].op, |v| resolve(&repl, v));
            }
        }
        true
    }

    /// [`FOLD`]: a branch on a constant goes one way. The side not taken
    /// loses the branching block's values at its joins, and so do the joins
    /// of blocks that nothing reaches any more. Returns whether a branch
    /// changed.
    fn prune(&mut self) -> bool {
        let mut changed = false;
        for b in 0..self.blocks.len() {
            let Some(Term::CondBr(c, t, f)) = self.blocks[b].term else {
                continue;
            };
            // Both sides one block: two edges into it, left as they are.
            if t == f {
                continue;
            }
            let Some((_, k)) = self.int_k(c) else {
                continue;
            };
            let (taken, not) = if k != 0 { (t, f) } else { (f, t) };
            self.blocks[b].term = Some(Term::Br(taken));
            changed = true;
            for n in 0..self.blocks[not].phis.len() {
                let p = self.blocks[not].phis[n];
                if let Op::Phi(incoming) = &mut self.insts[p as usize].op {
                    incoming.retain(|&(_, from)| from != b);
                }
            }
        }
        if !changed {
            return false;
        }
        let reached = self.reached();
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for (_, blk) in blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
            for &p in &blk.phis {
                if let Op::Phi(incoming) = &mut insts[p as usize].op {
                    incoming.retain(|&(_, from)| reached[from]);
                }
            }
        }
        true
    }

    /// Whether instruction `i` must stay whatever reads it.
    fn has_effect(&self, effects: &[Effect], i: u32) -> bool {
        match &self.insts[i as usize].op {
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
            Op::Call(f, _) => effects[*f as usize] == Effect::Writes,
            _ => false,
        }
    }

    /// [`DEAD`]: keeps the instructions with an effect, the branch
    /// conditions, and what they read, transitively; the rest leave their
    /// blocks. Blocks no branch reaches are emptied (they are not written).
    fn drop_dead(&mut self) {
        let effects = self.effects();
        let reached = self.reached();
        let mut live = vec![false; self.insts.len()];
        let mut work: Vec<u32> = Vec::new();
        let mark = |live: &mut [bool], work: &mut Vec<u32>, v: V| {
            if let V::Inst(i) = v
                && !live[i as usize]
            {
                live[i as usize] = true;
                work.push(i);
            }
        };
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &i in &blk.body {
                if self.has_effect(&effects, i) {
                    mark(&mut live, &mut work, V::Inst(i));
                }
            }
            if let Some(Term::CondBr(c, ..)) = blk.term {
                mark(&mut live, &mut work, c);
            }
        }
        while let Some(i) = work.pop() {
            for_each_operand(&self.insts[i as usize].op, |v| {
                mark(&mut live, &mut work, v)
            });
        }
        for (b, blk) in self.blocks.iter_mut().enumerate() {
            if reached[b] {
                blk.body.retain(|&i| live[i as usize]);
                blk.phis.retain(|&i| live[i as usize]);
            } else {
                blk.body.clear();
                blk.phis.clear();
            }
        }
        self.drop_unused_functions();
        self.drop_unused_tables();
    }

    /// See [`Usage`]: over the blocks reached from the entry.
    pub(crate) fn usage(&self) -> Usage {
        let mut u = Usage::default();
        let reached = self.reached();
        let wide = |ty: Ty| self.types[ty.0 as usize] == TypeDef::Int(64);
        let native_16bit = |ty: Ty| matches!(self.types[ty.0 as usize], TypeDef::Half | TypeDef::Int(16));
        // The first field of a handle's annotation: its kind, with the UAV
        // bit; the second: the component type and count.
        let annotation = |h: V| -> Option<(i64, i64)> {
            let V::Inst(a) = h else { return None };
            let Op::Call(f, args) = &self.insts[a as usize].op else {
                return None;
            };
            if self.funcs[*f as usize].name != "dx.op.annotateHandle" {
                return None;
            }
            let V::Const(props) = *args.get(2)? else {
                return None;
            };
            let Const::Aggregate(fields) = &self.consts[props as usize].1 else {
                return None;
            };
            match (
                &self.consts[fields[0] as usize].1,
                &self.consts[fields[1] as usize].1,
            ) {
                (Const::Int(kind), Const::Int(components)) => Some((*kind, *components)),
                _ => None,
            }
        };
        for (_, blk) in self.blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
            for &i in blk.phis.iter().chain(&blk.body) {
                let inst = &self.insts[i as usize];
                u.int64 |= wide(inst.ty);
                u.native_16bit |= native_16bit(inst.ty);
                for_each_operand(&inst.op, |v| {
                    let ty = self.type_of(v);
                    u.int64 |= wide(ty);
                    u.native_16bit |= native_16bit(ty);
                });
                let Op::Call(f, args) = &inst.op else {
                    continue;
                };
                let name = self.funcs[*f as usize].name.as_str();
                let name = name.strip_prefix("dx.op.").unwrap_or(name);
                if name.starts_with("wave") || name.starts_with("quad") {
                    u.wave_ops = true;
                } else if name == "createHandleFromHeap" {
                    match args.get(2).and_then(|&s| self.int_k(s)) {
                        Some((_, 0)) => u.heap_views = true,
                        _ => u.heap_samplers = true,
                    }
                } else if name.starts_with("atomic") && name.ends_with(".i64") {
                    u.atomic64 = true;
                } else if name.starts_with("textureLoad") || name.starts_with("bufferLoad") {
                    u.typed_uav_loads |= args.get(1).and_then(|&h| annotation(h)).is_none_or(
                        |(kind, components)| kind & 0x1000 != 0 && components >> 8 & 0xff > 1,
                    );
                }
            }
        }
        u
    }

    /// A constant table no remaining load reads leaves the module (the
    /// validator refuses an internal declaration nothing uses). Shared
    /// memory stays declared whether it is read or not.
    fn drop_unused_tables(&mut self) {
        let mut used: Vec<bool> = self.globals.iter().map(|g| g.init.is_none()).collect();
        if used.iter().all(|&u| u) {
            return;
        }
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Global(g) = v {
                        used[g as usize] = true;
                    }
                });
            }
        }
        for md in &self.mds {
            if let MdDef::Value(_, V::Global(g)) = md {
                used[*g as usize] = true;
            }
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let mut new = vec![u32::MAX; used.len()];
        for (next, (old, _)) in used.iter().enumerate().filter(|u| *u.1).enumerate() {
            new[old] = next as u32;
        }
        let mut old = 0;
        self.globals.retain(|_| {
            old += 1;
            used[old - 1]
        });
        let renumber = |v: V| match v {
            V::Global(g) if used.get(g as usize).copied().unwrap_or(false) => V::Global(new[g as usize]),
            v => v,
        };
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut self.insts[i as usize].op, renumber);
            }
        }
        for md in &mut self.mds {
            if let MdDef::Value(_, v) = md {
                *v = renumber(*v);
            }
        }
    }

    /// Declarations no remaining call names leave the module (the validator
    /// refuses an external function nothing uses); the others keep their
    /// order, so `main` stays function 0.
    pub(super) fn drop_unused_functions(&mut self) {
        let mut used: Vec<bool> = self.funcs.iter().map(|f| f.body).collect();
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                if let Op::Call(f, _) = self.insts[i as usize].op {
                    used[f as usize] = true;
                }
            }
        }
        for md in &self.mds {
            if let MdDef::Value(_, V::Func(f)) = md {
                used[*f as usize] = true;
            }
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let mut new = vec![u32::MAX; used.len()];
        for (next, (old, _)) in used.iter().enumerate().filter(|u| *u.1).enumerate() {
            new[old] = next as u32;
        }
        let mut old = 0;
        self.funcs.retain(|_| {
            old += 1;
            used[old - 1]
        });
        self.func_ids = self
            .funcs
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.clone(), i as u32))
            .collect();
        // Instructions that left their block keep a stale number: only remap
        // live block instructions so detached calls cannot index past `used`.
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                if let Op::Call(f, _) = &mut self.insts[i as usize].op
                    && used.get(*f as usize).copied().unwrap_or(false)
                {
                    *f = new[*f as usize];
                }
            }
        }
        for md in &mut self.mds {
            if let MdDef::Value(_, V::Func(f)) = md {
                *f = new[*f as usize];
            }
        }
    }
}
