//! Pattern matcher collapsing AMD DXC's canonical RDNA2 IEEE-754 `f32` division
//! DAG (`2 × v_div_scale_f32` + `v_rcp_f32` + Newton-Raphson FMA refinement +
//! `v_div_fmas_f32` + `v_div_fixup_f32`) to a single DXIL `fdiv`.
//!
//! Lowering those ~9 console instructions individually emits ~155 DXIL
//! instructions (two 60-instruction scale ladders, a 15-instruction `fmas`, and
//! a 45-instruction `fixup`) per HLSL `a / b`. When the full canonical DAG is
//! verified in SSA IR, replacing `v_div_fixup_f32` with IEEE `Bin::SDiv(num, den)`
//! preserves normal, `0/0`, `±Inf`, `NaN`, and extreme/subnormal exponent
//! behavior while cutting ~155 DXIL instructions to 1.

use std::collections::{HashMap as FxMap, HashSet as FxSet};
use crate::gfx10::{Fields, NULL, Operand};
use crate::ir::{Inst, Program, Reg, Value};
use crate::structure::{Bool, LaneExit, Structured};

#[derive(Clone, Copy)]
struct MatchCtx<'a> {
    defs: &'a FxMap<Value, Site>,
    p: &'a Program,
    st: &'a Structured,
    fix_guard: Option<Bool>,
}

impl MatchCtx<'_> {
    #[inline]
    fn guard_compatible(self, site: Site) -> bool {
        let g = site_guard(site, self.st);
        g.is_none() || g == self.fix_guard
    }
}

#[inline]
fn site_guard(site: Site, st: &Structured) -> Option<Bool> {
    st.guards.get(site.0).and_then(|gs| gs.get(site.1)).copied().flatten()
}

pub(super) type Site = (usize, usize);

#[derive(Default)]
pub(super) struct FdivMatches {
    /// `v_div_fixup_f32` sites that collapse directly to `Bin::SDiv(num, den)`.
    pub(super) fixups: FxSet<Site>,
    /// Intermediate sites in matched fdiv DAGs whose written values have zero
    /// live readers outside `dead` (and are not `fixup`'s `den`/`num` inputs),
    /// so lowering may skip them completely.
    pub(super) dead: FxSet<Site>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum F32Base {
    Val(Value),
    Const(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct F32Src {
    base: F32Base,
    abs: bool,
    neg: bool,
}

impl F32Src {
    fn from_const(bits: u32, abs: bool, neg: bool) -> Self {
        let mut b = bits;
        if abs {
            b &= 0x7FFF_FFFF;
        }
        if neg {
            b ^= 0x8000_0000;
        }
        Self {
            base: F32Base::Const(b),
            abs: false,
            neg: false,
        }
    }

    fn apply(self, abs: bool, neg: bool) -> Self {
        match self.base {
            F32Base::Const(b) => Self::from_const(b, abs, neg),
            F32Base::Val(v) => {
                // Inner modifiers apply first, then outer `abs`, then outer `neg`.
                let new_abs = self.abs || abs;
                let new_neg = if abs { neg } else { self.neg ^ neg };
                Self {
                    base: F32Base::Val(v),
                    abs: new_abs,
                    neg: new_neg,
                }
            }
        }
    }

    fn negated(self) -> Self {
        self.apply(false, true)
    }

    fn plain_val(self) -> Option<Value> {
        match self {
            Self {
                base: F32Base::Val(v),
                abs: false,
                neg: false,
            } => Some(v),
            _ => None,
        }
    }

    fn same_mag(self, other: Self) -> bool {
        match (self.base, other.base) {
            (F32Base::Const(a), F32Base::Const(b)) => (a & 0x7FFF_FFFF) == (b & 0x7FFF_FFFF),
            (F32Base::Val(a), F32Base::Val(b)) => a == b && self.abs == other.abs,
            _ => false,
        }
    }
}

fn inline_f32_bits(code: u8) -> Option<u32> {
    match code {
        128..=192 => Some(u32::from(code - 128)),
        193..=208 => Some((192i32 - i32::from(code)) as u32),
        240..=248 => {
            const INLINE_F32: [f32; 9] = [
                0.5,
                -0.5,
                1.0,
                -1.0,
                2.0,
                -2.0,
                4.0,
                -4.0,
                1.0 / std::f32::consts::TAU,
            ];
            Some(INLINE_F32[usize::from(code - 240)].to_bits())
        }
        _ => None,
    }
}

fn operand_src(
    inst: &Inst,
    op: Operand,
    abs: bool,
    neg: bool,
    ctx: MatchCtx<'_>,
    depth: u8,
) -> Option<F32Src> {
    let raw = match op {
        Operand::Vector { reg, .. } => {
            let v = inst.read(Reg::V(reg))?;
            F32Src {
                base: F32Base::Val(v),
                abs: false,
                neg: false,
            }
        }
        Operand::Scalar { code, .. } if code != NULL => {
            let v = inst.read(Reg::S(code))?;
            F32Src {
                base: F32Base::Val(v),
                abs: false,
                neg: false,
            }
        }
        Operand::Literal(bits) => F32Src::from_const(bits, false, false),
        Operand::Const(c) => F32Src::from_const(inline_f32_bits(c)?, false, false),
        _ => return None,
    };
    let mut cur = raw.apply(abs, neg);
    if depth == 0 {
        return Some(cur);
    }
    if let F32Base::Val(v) = cur.base
        && let Some(&(db, di)) = ctx.defs.get(&v)
        && ctx.guard_compatible((db, di))
    {
        let def = &ctx.p.blocks[db].insts[di];
        match def.name() {
            "v_mov_b32" => {
                if let Fields::Valu(dv) = &def.fields
                    && !dv.clamp
                    && dv.omod == 0
                    && dv.sdwa.is_none()
                    && dv.dpp.is_none()
                    && let Some(&inner_op) = dv.src.first()
                    && let Some(inner) = operand_src(
                        def,
                        inner_op,
                        dv.abs & 1 != 0,
                        dv.neg & 1 != 0,
                        ctx,
                        depth - 1,
                    )
                {
                    cur = inner.apply(cur.abs, cur.neg);
                }
            }
            "s_mov_b32" => {
                if let Fields::Sop { src, .. } = &def.fields
                    && let Some(&inner_op) = src.first()
                    && let Some(inner) =
                        operand_src(def, inner_op, false, false, ctx, depth - 1)
                {
                    cur = inner.apply(cur.abs, cur.neg);
                }
            }
            "v_xor_b32" => {
                if let Fields::Valu(dv) = &def.fields
                    && !dv.clamp
                    && dv.omod == 0
                    && dv.sdwa.is_none()
                    && dv.dpp.is_none()
                    && dv.src.len() >= 2
                {
                    let a = operand_src(def, dv.src[0], false, false, ctx, depth - 1);
                    let b = operand_src(def, dv.src[1], false, false, ctx, depth - 1);
                    if let (Some(a), Some(b)) = (a, b) {
                        if a.base == F32Base::Const(0x8000_0000) {
                            cur = b.negated().apply(cur.abs, cur.neg);
                        } else if b.base == F32Base::Const(0x8000_0000) {
                            cur = a.negated().apply(cur.abs, cur.neg);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some(cur)
}

fn valu_src(inst: &Inst, k: usize, ctx: MatchCtx<'_>) -> Option<F32Src> {
    let Fields::Valu(v) = &inst.fields else {
        return None;
    };
    let op = *v.src.get(k)?;
    operand_src(
        inst,
        op,
        (v.abs >> k) & 1 != 0,
        (v.neg >> k) & 1 != 0,
        ctx,
        6,
    )
}

fn extract_fma(inst: &Inst, ctx: MatchCtx<'_>) -> Option<(F32Src, F32Src, F32Src)> {
    let Fields::Valu(v) = &inst.fields else {
        return None;
    };
    if v.clamp || v.omod != 0 || v.sdwa.is_some() || v.dpp.is_some() {
        return None;
    }
    match inst.name() {
        "v_fma_f32" | "v_fmaak_f32" | "v_fmamk_f32" => Some((
            valu_src(inst, 0, ctx)?,
            valu_src(inst, 1, ctx)?,
            valu_src(inst, 2, ctx)?,
        )),
        "v_fmac_f32" => {
            let Operand::Vector { reg, .. } = v.dst? else {
                return None;
            };
            let a = valu_src(inst, 0, ctx)?;
            let b = valu_src(inst, 1, ctx)?;
            let acc = operand_src(
                inst,
                Operand::Vector { reg, dwords: 1 },
                (v.abs >> 2) & 1 != 0,
                (v.neg >> 2) & 1 != 0,
                ctx,
                6,
            )?;
            Some((a, b, acc))
        }
        _ => None,
    }
}

fn extract_mul(inst: &Inst, ctx: MatchCtx<'_>) -> Option<(F32Src, F32Src)> {
    let Fields::Valu(v) = &inst.fields else {
        return None;
    };
    if inst.name() != "v_mul_f32" || v.clamp || v.omod != 0 || v.sdwa.is_some() || v.dpp.is_some() {
        return None;
    }
    Some((valu_src(inst, 0, ctx)?, valu_src(inst, 1, ctx)?))
}

fn extract_rcp(inst: &Inst, ctx: MatchCtx<'_>) -> Option<F32Src> {
    let Fields::Valu(v) = &inst.fields else {
        return None;
    };
    if !matches!(inst.name(), "v_rcp_f32" | "v_rcp_iflag_f32")
        || v.clamp
        || v.omod != 0
        || v.sdwa.is_some()
        || v.dpp.is_some()
    {
        return None;
    }
    valu_src(inst, 0, ctx)
}

fn pair_is_neg_product(a: F32Src, b: F32Src, x: F32Src, y: F32Src) -> bool {
    (a == x.negated() && b == y)
        || (b == x.negated() && a == y)
        || (a == x && b == y.negated())
        || (b == x && a == y.negated())
}

/// Checks whether `r_val` is `v_rcp_f32(d_s)` followed by `0..=3` Newton-Raphson
/// reciprocal refinement steps (`r' = fma(fma(-d_s, r, 1.0), r, r)` or
/// `r' = mul(r, fma(-d_s, r, 2.0))`), collecting the intermediate sites into `dag`.
fn matches_rcp_chain(
    r_val: Value,
    d_s: F32Src,
    ctx: MatchCtx<'_>,
    depth: u8,
    dag: &mut Vec<Site>,
) -> bool {
    let Some(&site) = ctx.defs.get(&r_val) else {
        return false;
    };
    if !ctx.guard_compatible(site) {
        return false;
    }
    let inst = &ctx.p.blocks[site.0].insts[site.1];
    if let Some(rcp_arg) = extract_rcp(inst, ctx) {
        if rcp_arg == d_s {
            dag.push(site);
            return true;
        }
        return false;
    }
    if depth == 0 {
        return false;
    }
    // Standard AMDGPU NR step: `r' = fma(e, r, r)` where `e = fma(-d_s, r, 1.0)`.
    if let Some((a, b, c)) = extract_fma(inst, ctx)
        && let Some(prev_r_val) = c.plain_val()
    {
        let err_src = if a == c {
            Some(b)
        } else if b == c {
            Some(a)
        } else {
            None
        };
        if let Some(err_val) = err_src.and_then(F32Src::plain_val)
            && let Some(&err_site) = ctx.defs.get(&err_val)
            && ctx.guard_compatible(err_site)
            && let Some((ea, eb, ec)) =
                extract_fma(&ctx.p.blocks[err_site.0].insts[err_site.1], ctx)
            && ec == F32Src::from_const(1.0f32.to_bits(), false, false)
            && pair_is_neg_product(ea, eb, d_s, c)
        {
            let before = dag.len();
            dag.push(site);
            dag.push(err_site);
            if matches_rcp_chain(prev_r_val, d_s, ctx, depth - 1, dag) {
                return true;
            }
            dag.truncate(before);
        }
    }
    // Alternative NR step: `r' = mul(r, fma(-d_s, r, 2.0))`.
    if let Some((a, b)) = extract_mul(inst, ctx) {
        for (r_cand, e_cand) in [(a, b), (b, a)] {
            if let Some(prev_r_val) = r_cand.plain_val()
                && let Some(err_val) = e_cand.plain_val()
                && let Some(&err_site) = ctx.defs.get(&err_val)
                && ctx.guard_compatible(err_site)
                && let Some((ea, eb, ec)) =
                    extract_fma(&ctx.p.blocks[err_site.0].insts[err_site.1], ctx)
                && ec == F32Src::from_const(2.0f32.to_bits(), false, false)
                && pair_is_neg_product(ea, eb, d_s, r_cand)
            {
                let before = dag.len();
                dag.push(site);
                dag.push(err_site);
                if matches_rcp_chain(prev_r_val, d_s, ctx, depth - 1, dag) {
                    return true;
                }
                dag.truncate(before);
            }
        }
    }
    false
}

fn carry_matches_vcc(
    scale_inst: &Inst,
    fmas_inst: &Inst,
    defs: &FxMap<Value, Site>,
    p: &Program,
    st: &Structured,
    copies: &mut Vec<Site>,
) -> bool {
    let Fields::Valu(sv) = &scale_inst.fields else {
        return false;
    };
    let Some(Operand::Scalar { code, .. }) = sv.carry else {
        return false;
    };
    let Some(scale_carry) = scale_inst.write(Reg::S(code)) else {
        return false;
    };
    let Some(fmas_vcc) = fmas_inst.read(Reg::S(crate::ir::VCC)) else {
        return false;
    };
    if scale_carry == fmas_vcc {
        return true;
    }
    // Follow simple scalar copy chains (`s_mov_b64` / `s_mov_b32`).
    let mut cur = fmas_vcc;
    let before = copies.len();
    for _ in 0..4 {
        let Some(&(db, di)) = defs.get(&cur) else {
            break;
        };
        let def = &p.blocks[db].insts[di];
        if (def.name() == "s_mov_b64" || (!p.wave64 && def.name() == "s_mov_b32"))
            && let Fields::Sop { src, .. } = &def.fields
            && let Some(&Operand::Scalar { code: sc, .. }) = src.first()
            && let Some(next) = def.read(Reg::S(sc))
        {
            copies.push((db, di));
            if next == scale_carry {
                return true;
            }
            cur = next;
        } else {
            break;
        }
    }
    copies.truncate(before);
    if let (Some(&m1), Some(&m2)) = (st.masks.get(&scale_carry), st.masks.get(&fmas_vcc))
        && m1 == m2
    {
        return true;
    }
    false
}

fn check_scale(
    site: Site,
    want_a_is_den: bool,
    fixup_den: F32Src,
    fixup_num: F32Src,
    ctx: MatchCtx<'_>,
) -> Option<(F32Src, F32Src)> {
    if !ctx.guard_compatible(site) {
        return None;
    }
    let inst = &ctx.p.blocks[site.0].insts[site.1];
    if inst.name() != "v_div_scale_f32" {
        return None;
    }
    let Fields::Valu(v) = &inst.fields else {
        return None;
    };
    if v.clamp || v.omod != 0 || v.sdwa.is_some() || v.dpp.is_some() {
        return None;
    }
    let a = valu_src(inst, 0, ctx)?;
    let den = valu_src(inst, 1, ctx)?;
    let num = valu_src(inst, 2, ctx)?;
    let expected_a = if want_a_is_den { den } else { num };
    if a != expected_a || !den.same_mag(fixup_den) || !num.same_mag(fixup_num) {
        return None;
    }
    Some((den, num))
}

fn reads_of_fixup_div(inst: &Inst) -> Vec<Value> {
    let Fields::Valu(v) = &inst.fields else {
        return Vec::new();
    };
    let mut out = Vec::new();
    // Collapsed `v_div_fixup_f32` only reads `src1` (den), `src2` (num), and (if
    // guarded) its old destination VGPR; it no longer reads `src0` (`q_fmas`).
    for op in v.src.iter().skip(1) {
        match *op {
            Operand::Vector { reg, .. } => {
                if let Some(val) = inst.read(Reg::V(reg)) {
                    out.push(val);
                }
            }
            Operand::Scalar { code, .. } if code != NULL => {
                if let Some(val) = inst.read(Reg::S(code)) {
                    out.push(val);
                }
            }
            _ => {}
        }
    }
    if let Some(Operand::Vector { reg, .. }) = v.dst
        && let Some(old) = inst.read(Reg::V(reg))
    {
        out.push(old);
    }
    out
}

pub(super) fn find(p: &Program, st: &Structured) -> FdivMatches {
    let mut defs: FxMap<Value, Site> = FxMap::default();
    let mut has_fixup = false;
    for (b, block) in p.blocks.iter().enumerate() {
        for (i, inst) in block.insts.iter().enumerate() {
            if inst.name() == "v_div_fixup_f32" {
                has_fixup = true;
            }
            for &(_, w) in &inst.writes {
                defs.insert(w, (b, i));
            }
        }
    }
    if !has_fixup {
        return FdivMatches::default();
    }

    let mut matches = FdivMatches::default();
    let mut dead: FxSet<Site> = FxSet::default();

    for (b, block) in p.blocks.iter().enumerate() {
        for (i, inst) in block.insts.iter().enumerate() {
            if inst.name() != "v_div_fixup_f32" {
                continue;
            }
            let Fields::Valu(fv) = &inst.fields else {
                continue;
            };
            // Reject modifiers on `src0` (the quotient input); `clamp`/`omod` on
            // the fixup result and `abs`/`neg` on `den`/`num` are preserved by
            // `lower.rs` when emitting `Bin::SDiv(num, den)`.
            if fv.abs & 1 != 0 || fv.neg & 1 != 0 || fv.sdwa.is_some() || fv.dpp.is_some() {
                continue;
            }
            let ctx = MatchCtx {
                defs: &defs,
                p,
                st,
                fix_guard: site_guard((b, i), st),
            };
            let Some(q_fmas_val) = valu_src(inst, 0, ctx).and_then(F32Src::plain_val) else {
                continue;
            };
            let Some(den_src) = valu_src(inst, 1, ctx) else {
                continue;
            };
            let Some(num_src) = valu_src(inst, 2, ctx) else {
                continue;
            };
            let Some(&fmas_site) = defs.get(&q_fmas_val) else {
                continue;
            };
            if !ctx.guard_compatible(fmas_site) {
                continue;
            }
            let fmas_inst = &p.blocks[fmas_site.0].insts[fmas_site.1];
            if fmas_inst.name() != "v_div_fmas_f32" {
                continue;
            }
            let Fields::Valu(mv) = &fmas_inst.fields else {
                continue;
            };
            if mv.clamp || mv.omod != 0 || mv.sdwa.is_some() || mv.dpp.is_some() {
                continue;
            }
            let (Some(fa), Some(fb), Some(fc)) = (
                valu_src(fmas_inst, 0, ctx),
                valu_src(fmas_inst, 1, ctx),
                valu_src(fmas_inst, 2, ctx),
            ) else {
                continue;
            };
            let Some(q0_val) = fc.plain_val() else {
                continue;
            };
            let Some(&q0_site) = defs.get(&q0_val) else {
                continue;
            };
            if !ctx.guard_compatible(q0_site) {
                continue;
            }
            let Some((m0, m1)) = extract_mul(&p.blocks[q0_site.0].insts[q0_site.1], ctx) else {
                continue;
            };

            let mut matched_dag: Option<Vec<Site>> = None;
            for (rem_src, rk_src) in [(fa, fb), (fb, fa)] {
                let (Some(rem_val), Some(rk_val)) = (rem_src.plain_val(), rk_src.plain_val())
                else {
                    continue;
                };
                // `q0 = mul(n_s, r_k)`
                let n_s_src = if m0 == rk_src {
                    m1
                } else if m1 == rk_src {
                    m0
                } else {
                    continue;
                };
                let Some(ns_val) = n_s_src.plain_val() else {
                    continue;
                };
                let Some(&s_num_site) = defs.get(&ns_val) else {
                    continue;
                };
                let Some((ns_den, ns_num)) = check_scale(s_num_site, false, den_src, num_src, ctx)
                else {
                    continue;
                };

                // `rem = fma(-d_s, q0, n_s)` (or `fma(d_s, -q0, n_s)`)
                let Some(&rem_site) = defs.get(&rem_val) else {
                    continue;
                };
                if !ctx.guard_compatible(rem_site) {
                    continue;
                }
                let Some((ra, rb, rc)) = extract_fma(&p.blocks[rem_site.0].insts[rem_site.1], ctx)
                else {
                    continue;
                };
                if rc != n_s_src {
                    continue;
                }
                let d_s_src = if ra == fc {
                    rb.negated()
                } else if rb == fc {
                    ra.negated()
                } else if ra == fc.negated() {
                    rb
                } else if rb == fc.negated() {
                    ra
                } else {
                    continue;
                };
                let Some(ds_val) = d_s_src.plain_val() else {
                    continue;
                };
                let Some(&s_den_site) = defs.get(&ds_val) else {
                    continue;
                };
                let Some((ds_den, ds_num)) = check_scale(s_den_site, true, den_src, num_src, ctx)
                else {
                    continue;
                };
                if ds_den != ns_den || ds_num != ns_num {
                    continue;
                }
                let mut copies = Vec::new();
                if !carry_matches_vcc(
                    &p.blocks[s_den_site.0].insts[s_den_site.1],
                    fmas_inst,
                    &defs,
                    p,
                    st,
                    &mut copies,
                ) {
                    continue;
                }

                let mut dag = Vec::new();
                if !matches_rcp_chain(rk_val, d_s_src, ctx, 3, &mut dag) {
                    continue;
                }
                dag.push(fmas_site);
                dag.push(q0_site);
                dag.push(rem_site);
                dag.push(s_den_site);
                dag.push(s_num_site);
                dag.extend(copies);
                matched_dag = Some(dag);
                break;
            }

            if let Some(dag) = matched_dag {
                matches.fixups.insert((b, i));
                dead.extend(dag);
            }
        }
    }

    // Never skip a fixup itself even if one fdiv fed another's operands.
    for &fix in &matches.fixups {
        dead.remove(&fix);
    }
    if dead.is_empty() {
        return matches;
    }

    // Fixed-point prune of `dead`: keep a site in `dead` only if NONE of its
    // written values (or lane-mask atoms) are read by any live instruction, phi,
    // guard, or branch outside `dead`.
    let mut fixed_live: FxSet<Value> = FxSet::default();
    for (b, block) in p.blocks.iter().enumerate() {
        for phi in &block.phis {
            for &arg in &phi.args {
                fixed_live.insert(arg);
            }
        }
        for (i, _) in block.insts.iter().enumerate() {
            if let Some(g) = st.guards.get(b).and_then(|gs| gs.get(i)).copied().flatten() {
                for atom in st.bools.support(g) {
                    for v in atom.values() {
                        fixed_live.insert(v);
                    }
                }
            }
        }
        if let Some(LaneExit::Branch { when, .. }) = st.exits.get(b) {
            for atom in st.bools.support(*when) {
                for v in atom.values() {
                    fixed_live.insert(v);
                }
            }
        }
    }

    loop {
        let mut live_reads = fixed_live.clone();
        for (b, block) in p.blocks.iter().enumerate() {
            for (i, inst) in block.insts.iter().enumerate() {
                if dead.contains(&(b, i)) {
                    continue;
                }
                if matches.fixups.contains(&(b, i)) {
                    for r in reads_of_fixup_div(inst) {
                        live_reads.insert(r);
                    }
                    continue;
                }
                for &(_, r) in &inst.reads {
                    live_reads.insert(r);
                    if let Some(&mask) = st.masks.get(&r) {
                        for atom in st.bools.support(mask) {
                            for v in atom.values() {
                                live_reads.insert(v);
                            }
                        }
                    }
                }
            }
        }
        let before = dead.len();
        dead.retain(|&(b, i)| {
            p.blocks[b].insts[i]
                .writes
                .iter()
                .all(|&(_, w)| !live_reads.contains(&w))
        });
        if dead.len() == before {
            break;
        }
    }

    matches.dead = dead;
    matches
}
