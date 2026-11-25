"""Translate a shipped RDNA2 compute program into HLSL, and run a CPU reference.

Commands
  extract <archive> <payload_offset> <outdir>      code.bin, fssm.bin, meta.json (read-only on the archive)
  translate <outdir> [--uav REG --space SPACE]     out.hlsl (binding defaults to PSV0)
  translate <outdir> --permissive                  labelled UNVERIFIED stub for a decodable program
  validate <outdir> [--dxc PATH]                   DXC/structural check of a permissive stub (separate record)
  reference <outdir> --tex WxH --dispatch X,Y,Z    expected.bin (RGBA32 bits, row-major)
  compare <expected.bin> <gpu.bin>                 exit 0 only on bit-exact match
  sweep <archive> <programs.tsv> <out.json>        how many compute programs the subset accepts
  mutate <outdir> <newdir> <hexoffset> <hexbytes>  patched copy of code.bin (for controls)
"""

from __future__ import annotations

import argparse
import csv
import glob
import hashlib
import json
import mmap
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import rdna2  # noqa: E402
import gfx10_formats as gfx10  # noqa: E402
import xdat_audit as xa  # noqa: E402
from shader_audit import dxil_parts, psv_bindings  # noqa: E402
from psv_records import decode_part  # noqa: E402

SHADER_AUDIT = HERE.parents[1] / "extract" / "shader-audit"
SENTINEL = (0x3E800000, 0x3F000000, 0x3F400000, 0x3F800000)   # 0.25, 0.5, 0.75, 1.0
PSV_UAV_TYPED, PSV_TEXTURE2D = 6, 2


# ------------------------------------------------------------------ extract
def _tsv_row(path: Path, offset: str):
    with path.open(encoding="utf-8", newline="") as f:
        return [r for r in csv.DictReader(f, delimiter="\t") if r["payload_offset"] == offset]


def load_program(data, offset: int, want_raw=False):
    tag = offset - 16 - len(xa.TAG)
    if tag < 0 or data[tag:tag + len(xa.RECORD_MARKER)] != xa.RECORD_MARKER:
        raise ValueError(f"no shader wrapper at {offset:#x}")
    raw, _ = xa.inflate(data, *xa.read_wrapper(data, tag))
    profile, _, fingerprint, programs = xa.parse_container(raw)
    out = []
    for p in programs:
        _, _, stored, _ = xa.XBCH_HEADER.unpack_from(raw, p.xbch_offset)
        start = p.xbch_offset + xa.XBCH_HEADER.size
        fssm = zlib.decompress(raw[start:start + stored])
        out.append((p, fssm))
    if want_raw:
        return profile, fingerprint, out, raw
    return profile, fingerprint, out


class UnresolvedPsvLayout(ValueError):
    """PSV declares resources but does not establish the native table ABI."""


def psv_meta(raw, profile, key):
    """PSV0 bindings + thread group straight from the container (may be absent)."""
    _, _, _, parts = dxil_parts(raw)
    if b"PSV0" not in parts:
        raise ValueError("no PSV0 part")
    try:
        table = decode_part(raw, parts[b"PSV0"])
        if any(row.lower > row.upper for row in table.rows):
            raise ValueError("reversed PSV binding range")
    except ValueError as exc:
        raise UnresolvedPsvLayout(f"invalid or unsupported PSV bindings: {exc}") from exc
    if table.stride == 20:
        raise UnresolvedPsvLayout(
            "20-byte PSV bindings are decodable, but native root/descriptor "
            "layout is unresolved; do not infer bindings from resource classes")
    try:
        rows, tg = psv_bindings(raw, parts[b"PSV0"], profile.startswith("cs_"))
    except ValueError as exc:
        raise UnresolvedPsvLayout(f"invalid or unsupported PSV bindings: {exc}") from exc
    binds = [{"payload_offset": key, "index": i, "type": t, "space": s, "low": l,
              "high": h, "kind": k, "flags": f}
             for i, (t, s, l, h, k, f) in enumerate(r[:6] for r in rows)]
    tgv = [int(x) for x in tg.split(",")] if tg else None
    return binds, tgv


def cmd_extract(a):
    off = int(a.offset, 0)
    key = f"{off:#x}"
    with open(a.archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        profile, fp, progs, raw = load_program(data, off, True)
    if not profile.startswith("cs_"):
        raise SystemExit(f"{key} is {profile}, not a compute program")
    prog, fssm = progs[0]
    idx = _tsv_row(HERE.parents[1] / "extract" / "shader-xdat" / "programs.tsv", key)
    if not idx or hashlib.sha256(prog.code).hexdigest() != idx[0]["code_sha256"]:
        raise SystemExit("code hash differs from extract/shader-xdat/programs.tsv")
    abi = rdna2.launch_abi(fssm)
    binds, tgv = None, None
    try:
        binds, tgv = psv_meta(raw, profile, key)
    except UnresolvedPsvLayout:
        raise
    except Exception:
        pass
    if tgv is not None:
        tg = tuple(tgv)
    else:
        shader = _tsv_row(SHADER_AUDIT / "shaders.tsv", key)
        tg = tuple(int(x) for x in shader[0]["thread_group"].split(",")) if shader \
            else (abi.numthreads_x, 1, 1)
    if binds is None:
        binds = _tsv_row(SHADER_AUDIT / "bindings.tsv", key)
    if abi.numthreads_x != tg[0]:
        raise SystemExit(f"FSSM numthreads {abi.numthreads_x} != PSV0 {tg[0]}")
    meta = {
        "payload_offset": key, "name": idx[0]["name"], "profile": profile,
        "code_sha256": idx[0]["code_sha256"], "code_bytes": len(prog.code),
        "psv0_thread_group": tg,
        "psv0_bindings": [{k: (int(v) if isinstance(v, str) and v.isdigit() else v)
                           for k, v in b.items()} for b in binds],
        "fssm_rsrc2": f"{struct.unpack_from('<I', fssm, rdna2.FSSM_RSRC2_OFFSET)[0]:#x}",
        "launch_abi": {"user_sgprs": abi.user_sgprs, "tgid_enable": abi.tgid,
                       "tidig_comp_cnt": abi.tidig_comp_cnt, "numthreads_x": abi.numthreads_x},
    }
    out = Path(a.outdir)
    out.mkdir(parents=True, exist_ok=True)
    (out / "code.bin").write_bytes(prog.code)
    (out / "fssm.bin").write_bytes(fssm)
    (out / "meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(meta, indent=2))


# ------------------------------------------------------------------ translate
class Refused(Exception):
    pass


STRICT_GATE = "strict-v1"

# Paired LDS ops and shared-memory atomics/RMW ops whose lowering is not yet
# verified against native output.  Fail closed rather than emit unproven HLSL.
UNVERIFIED_LDS_OPS = frozenset((
    'ds_read2st64_b32', 'ds_read2_b64', 'ds_read2st64_b64',
    'ds_write2st64_b32', 'ds_write2_b64', 'ds_write2st64_b64',
    'ds_sub_u32', 'ds_rsub_u32', 'ds_inc_u32', 'ds_dec_u32',
    'ds_min_i32', 'ds_max_i32', 'ds_min_u32', 'ds_max_u32',
    'ds_and_b32', 'ds_or_b32', 'ds_xor_b32')) | frozenset(rdna2.DS_RTN.values())


def require_checked_lds(insts):
    for ins in insts:
        if ins.enc == 'DS' and ins.name in UNVERIFIED_LDS_OPS:
            raise Refused(f'+0x{ins.offset:04x}: {ins.name} lacks verified LDS pair/atomic semantics')


BOUNDED_LDS_OPS = frozenset(("ds_read2_b32", "ds_write2_b32",
                              "ds_write2st64_b32", "ds_add_u32"))


def checked_lds_bytes(meta, insts):
    if not any(i.name in BOUNDED_LDS_OPS for i in insts):
        return None
    try:
        rsrc2 = int(meta["fssm_rsrc2"], 0)
    except (KeyError, TypeError, ValueError):
        raise Refused("paired/atomic LDS needs an explicit FSSM allocation")
    size = ((rsrc2 >> 15) & 0x1FF) * 512
    if not 0 < size <= 32768:
        raise Refused(f"paired/atomic LDS needs a 1..32768 byte FSSM allocation (got {size})")
    return size


TRIG_GATE = 'experimental-trig-v1'
TRIG_MODE = 'experimental-trig'
TRIG_MARKER = '// VICE_EXPERIMENTAL_TRIG_V1'
TRIG_OPS = frozenset(rdna2.APPROX_TRIG_VOP1.values())

# A separate, deliberately unverified tier.  It emits a structurally complete
# HLSL skeleton for a fully decodable program whose semantic gate is unproven,
# but it is never a translation: verify, the D3D12 runner, the PSO preflight
# and the strict census all reject this gate/mode and the marker below.
PERMISSIVE_GATE = 'permissive-v1'
PERMISSIVE_MODE = 'permissive'
PERMISSIVE_MARKER = '// VICE_PERMISSIVE_UNVERIFIED_V1'


def proof_gate(mode):
    if mode == TRIG_MODE:
        return TRIG_GATE
    if mode == "strict":
        return STRICT_GATE
    if mode == PERMISSIVE_MODE:
        return PERMISSIVE_GATE
    return "none"


def proof_record(meta, mode, hlsl, reason=None):
    return {
        "gate": proof_gate(mode),
        "mode": mode,
        "program": meta.get("name"),
        "payload_offset": meta.get("payload_offset"),
        "code_sha256": meta.get("code_sha256"),
        "hlsl_sha256": hashlib.sha256(hlsl.encode("utf-8")).hexdigest(),
        "fp_mode": "explicit-ftz" if "// MODE[3:2]=0" in hlsl else "default",
        "ulp_tolerance": None if mode in (TRIG_MODE, PERMISSIVE_MODE) else
            (2 if any(k in hlsl for k in ("1.0f / sqrt", "sqrt(", "log2(", "exp2(",
                                             "_vice_log2_e64(")) else 0),
        "reason": reason,
    }


def strict_proof_ok(record):
    return (record.get("gate") == STRICT_GATE and record.get("mode") == "strict"
            and bool(record.get("code_sha256")) and bool(record.get("hlsl_sha256")))


def _load(outdir: Path):
    meta = json.loads((outdir / "meta.json").read_text(encoding="utf-8"))
    code = (outdir / "code.bin").read_bytes()
    abi = rdna2.launch_abi((outdir / "fssm.bin").read_bytes())
    return meta, code, abi


def resolve_binding(meta, uav, space):
    uavs = [b for b in meta["psv0_bindings"] if b["type"] == PSV_UAV_TYPED]
    if len(meta["psv0_bindings"]) != 1 or len(uavs) != 1 or uavs[0]["kind"] != PSV_TEXTURE2D:
        raise Refused("only a single typed Texture2D UAV binding is modelled")
    b = uavs[0]
    if uav is not None and (uav, space) != (b["low"], b["space"]):
        raise Refused(f"requested u{uav} space{space} but PSV0 declares u{b['low']} space{b['space']}")
    return b["low"], b["space"]


WAVE_ONLY = {"s_and_saveexec_b64", "s_or_saveexec_b64", "s_xor_saveexec_b64",
             "s_and_b64", "s_or_b64", "s_xor_b64", "v_readfirstlane_b32"}


def uses_wave(insts):
    return any(i.enc in ("VOPC", "DS", "MUBUF", "MTBUF", "VOP3P") or i.name in WAVE_ONLY
               or i.name == "image_load" or i.name.startswith("image_sample")
               or i.name == "image_gather4_lz"
               or i.extra.get("sdwa")
               or i.name.startswith(("v_cmp", "v_rcp", "v_rsq", "v_sqrt", "s_cbranch",
                                     "s_buffer_load"))
               or i.name in TRIG_OPS
               or i.name == "v_log_f32_e64"
               or i.name == "v_subrev_nc_u32_e64"
               or i.name == "s_setreg_imm32_b32" for i in insts)


def _s_expr(o, prov):
    if o.kind == "sgpr":
        p = prov.get(o.value)
        if p is None:
            raise Refused(f"read of undefined s{o.value}")
        if p[0] in ("user", "desc", "bufdesc"):
            raise Refused(f"s{o.value} ({p[0]}) used as a value; pointer arithmetic not modelled")
        return f"s{o.value}"
    if o.kind == "vgpr":
        return f"v{o.value}"
    if o.kind == "special":
        if o.value == 106: return "vcc"
        if o.value == 126: return "exec"
        if o.value == 125: return "0u"
        if o.value == 253: return "(scc ? 1u : 0u)"
        raise Refused(f"scalar source {o.text()} not modelled")
    return f"0x{o.value:08x}u"


def _pair_expr(o, prov):
    if o.kind == "sgpr":
        _s_expr(o, prov)
        return (f"s{o.value}", f"s{o.value + 1}")
    if o.kind == "special":
        if o.value == 106: return ("vcc", "0u")
        if o.value == 126: return ("exec", "0u")
        if o.value == 125: return ("0u", "0u")
    if o.kind in ("const", "literal"):
        return (f"0x{o.value:08x}u", "0u")
    raise Refused(f"64-bit scalar source {o.text()} not modelled")


def _const_src(o, prov):
    """Return the exact 32-bit value of a scalar source, or None if unknown."""
    if o.kind in ("const", "literal"):
        return int(o.value) & 0xFFFFFFFF
    if o.kind == "sgpr":
        p = prov.get(o.value)
        if isinstance(p, tuple) and p and p[0] == "const":
            return int(p[1]) & 0xFFFFFFFF
    return None


def _sext_bits(x, bits):
    sign = 1 << (bits - 1)
    x &= (1 << bits) - 1
    return x - (1 << bits) if x & sign else x


def fold_scalar_const(ins, prov):
    """Exact 32-bit constant for a SOP1/SOP2/SOPK write, else None.

    This is the single implementation shared by the translator
    (``map_resources``/``translate_wave``) and ``blocker_census.py`` so the two
    tiers cannot disagree about a descriptor soffset.  Only operations whose
    32-bit integer result is unambiguous are folded.  SCC-dependent ops
    (``s_addc``/``s_subb``/``s_cselect``), 64-bit pair forms and unmodelled
    forms are deliberately not folded: callers must keep refusing them rather
    than guessing a descriptor-table offset.
    """
    if not ins.dst or ins.dst[0] != "sgpr" or ins.dst[2] != 1:
        return None
    n = ins.name
    if ins.enc == "SOPK":
        simm = ins.extra.get("simm16", 0)
        sx = simm - 0x10000 if simm & 0x8000 else simm
        if n == "s_movk_i32":
            return sx & 0xFFFFFFFF
        if n in ("s_addk_i32", "s_mulk_i32"):
            cur = prov.get(ins.dst[1])
            if not (isinstance(cur, tuple) and cur and cur[0] == "const"):
                return None
            v = int(cur[1]) & 0xFFFFFFFF
            return ((v + sx) if n == "s_addk_i32" else (v * sx)) & 0xFFFFFFFF
        return None
    if ins.enc == "SOP1":
        a = _const_src(ins.srcs[0], prov) if ins.srcs else None
        if a is None:
            return None
        if n == "s_mov_b32":
            return a
        if n == "s_not_b32":
            return (~a) & 0xFFFFFFFF
        if n == "s_brev_b32":
            return int(f"{a:032b}"[::-1], 2)
        if n == "s_bcnt0_i32_b32":
            return 32 - bin(a).count("1")
        if n == "s_bcnt1_i32_b32":
            return bin(a).count("1")
        if n == "s_abs_i32":
            return abs(_sext_bits(a, 32)) & 0xFFFFFFFF
        return None
    if ins.enc == "SOP2":
        if len(ins.srcs) < 2:
            return None
        a = _const_src(ins.srcs[0], prov)
        b = _const_src(ins.srcs[1], prov)
        if a is None or b is None:
            return None
        if n == "s_add_u32" or n == "s_add_i32":
            return (a + b) & 0xFFFFFFFF
        if n == "s_sub_u32" or n == "s_sub_i32":
            return (a - b) & 0xFFFFFFFF
        if n == "s_min_i32":
            return min(_sext_bits(a, 32), _sext_bits(b, 32)) & 0xFFFFFFFF
        if n == "s_max_i32":
            return max(_sext_bits(a, 32), _sext_bits(b, 32)) & 0xFFFFFFFF
        if n == "s_min_u32":
            return min(a, b)
        if n == "s_max_u32":
            return max(a, b)
        if n == "s_and_b32":
            return a & b
        if n == "s_or_b32":
            return a | b
        if n == "s_xor_b32":
            return a ^ b
        if n == "s_andn2_b32":
            return a & ~b & 0xFFFFFFFF
        if n == "s_orn2_b32":
            return (a | ~b) & 0xFFFFFFFF
        if n == "s_nand_b32":
            return (~(a & b)) & 0xFFFFFFFF
        if n == "s_nor_b32":
            return (~(a | b)) & 0xFFFFFFFF
        if n == "s_xnor_b32":
            return (~(a ^ b)) & 0xFFFFFFFF
        if n == "s_lshl_b32":
            return (a << (b & 31)) & 0xFFFFFFFF
        if n == "s_lshr_b32":
            return (a & 0xFFFFFFFF) >> (b & 31)
        if n == "s_ashr_i32":
            return (_sext_bits(a, 32) >> (b & 31)) & 0xFFFFFFFF
        if n == "s_mul_i32":
            return (a * b) & 0xFFFFFFFF
        if n == "s_mul_hi_u32":
            return ((a * b) >> 32) & 0xFFFFFFFF
        if n == "s_mul_hi_i32":
            return ((_sext_bits(a, 32) * _sext_bits(b, 32)) >> 32) & 0xFFFFFFFF
        if n == "s_absdiff_i32":
            return abs(_sext_bits(a, 32) - _sext_bits(b, 32)) & 0xFFFFFFFF
        return None
    return None


BIND_CLASS = {1: "sampler", 2: "cbv", 3: "srv", 4: "srv", 5: "srv",
              6: "uav", 7: "uav", 8: "uav"}


def _binding_class(b):
    return BIND_CLASS.get(int(b["type"]))


def _unique_binding_assignment(cand_lists):
    keys = [[(int(b['space']), int(b['low'])) for b in rows] for rows in cand_lists]

    def match(skip=None):
        owner = {}
        assignments = [-1] * len(keys)

        def augment(i, seen):
            for j, key in enumerate(keys[i]):
                if (i, j) == skip or key in seen:
                    continue
                seen.add(key)
                if key not in owner or augment(owner[key], seen):
                    owner[key] = i
                    assignments[i] = j
                    return True
            return False

        for i in range(len(keys)):
            if not augment(i, set()):
                return None
        return assignments

    first = match()
    if first is None:
        raise Refused('descriptor roles/classes cannot be matched to distinct PSV0 bindings')
    # A different perfect assignment must omit at least one selected edge.
    for i, j in enumerate(first):
        if match((i, j)) is not None:
            raise Refused('descriptor-table layout is ambiguous: more than one role/class-valid assignment of PSV0 bindings')
    return [cand_lists[i][j] for i, j in enumerate(first)]


def map_resources(meta, insts, abi):
    """Map each descriptor fetch to its PSV0 binding by how the shader uses it.

    A descriptor used only by image_load is an SRV; one used by image_store is
    a UAV (a descriptor used by both is a UAV). If the role leaves more than one
    PSV0 candidate, the runtime table layout would be a guess, so we refuse.
    """
    prov = {i: ("user", i) for i in range(abi.user_sgprs)}
    for axis in range(3):
        r = abi.tgid_sgpr(axis)
        if r is not None:
            prov[r] = ("tgid", axis)
    descs = {}
    for ins in insts:
        if ins.name == "s_mov_b32":
            src = ins.srcs[0]
            if src.kind == "sgpr" and prov.get(src.value, ("x",))[0] in ("user", "desc", "bufdesc"):
                prov[ins.dst[1]] = prov[src.value]
            elif src.kind == "sgpr" and prov.get(src.value, ("x",))[0] == "const":
                prov[ins.dst[1]] = prov[src.value]
            elif src.kind in ("const", "literal"):
                prov[ins.dst[1]] = ("const", src.value)
            else:
                prov[ins.dst[1]] = ("val",)
        elif ins.enc == "SMEM":
            e = ins.extra
            if e.get("buffer"):
                sb = e["sbase"]
                ps = [prov.get(sb + k) for k in range(4)]
                if not all(p and p[0] == "bufdesc" for p in ps) or len({p[1] for p in ps}) != 1:
                    raise Refused(f"+0x{ins.offset:04x}: buffer load base s[{sb}:{sb+3}] is not one V#")
                key = ps[0][1]
                descs.setdefault(key, {"uses": set(), "offset": ins.offset})["uses"].add("cbv")
            elif ins.op in (0x2, 0x3):      # 4- or 8-dword descriptor fetch from user data
                sb = e["sbase"]
                lo, hi = prov.get(sb), prov.get(sb + 1)
                if not (lo and lo[0] == "user" and hi == ("const", 0)):
                    raise Refused(f"+0x{ins.offset:04x}: load base s[{sb}:{sb+1}] is {lo},{hi}, "
                                  "not a 32-bit user-data pointer")
                delta = 0
                if e.get("soffset") is not None:
                    sp = prov.get(e["soffset"])
                    if not (sp and sp[0] == "const"):
                        raise Refused(f"+0x{ins.offset:04x}: dynamic soffset s{e['soffset']} "
                                      "cannot be mapped statically")
                    delta = sp[1]
                key = (lo[1], e["imm"] + delta)
                kind = "desc" if ins.op == 0x3 else "bufdesc"
                for k in range(ins.dst[2]):
                    prov[ins.dst[1] + k] = (kind, key, e["imm"] + delta + 4 * k)
                descs.setdefault(key, {"uses": set(), "offset": ins.offset})
            else:
                raise Refused(f"+0x{ins.offset:04x}: scalar SMEM load not modelled")
        elif ins.enc in ("MUBUF", "MTBUF"):
            e = ins.extra
            sb = e["srsrc"]
            ps = [prov.get(sb + k) for k in range(4)]
            if not all(p and p[0] == "bufdesc" for p in ps) or len({p[1] for p in ps}) != 1:
                raise Refused(f"+0x{ins.offset:04x}: buffer base s[{sb}:{sb+3}] is not one V#")
            key = ps[0][1]
            info = descs.setdefault(key, {"uses": set(), "offset": ins.offset})
            info["uses"].add("bufstore" if ins.name.startswith("buffer_store")
                             or ins.name.startswith("tbuffer_store") else "bufload")
        elif ins.enc == "MIMG":
            e = ins.extra
            ps = [prov.get(e["srsrc"] + k) for k in range(8)]
            if not all(p and p[0] == "desc" for p in ps) or len({p[1] for p in ps}) != 1 \
                    or [p[2] for p in ps] != [ps[0][2] + 4 * k for k in range(8)]:
                raise Refused(f"+0x{ins.offset:04x}: image descriptor s[{e['srsrc']}:{e['srsrc']+7}] "
                              "is not one whole 8-dword fetch")
            descs.setdefault(ps[0][1], {"uses": set(), "offset": ins.offset})
            descs[ps[0][1]]["uses"].add("store" if ins.name == "image_store" else "load")
            descs[ps[0][1]].setdefault("image_dims", set()).add(e["dim"])
            if ins.name.startswith("image_sample") or ins.name == "image_gather4_lz":
                ss = [prov.get(e["ssamp"] + k) for k in range(4)]
                if not all(p and p[0] == "const" for p in ss):
                    raise Refused(f"+0x{ins.offset:04x}: sampler descriptor s[{e['ssamp']}:"
                                  f"{e['ssamp']+3}] is not constant; runtime S# provenance "
                                  "is not modelled")
                vals = tuple(int(p[1]) & 0xFFFFFFFF for p in ss)
                skey = ("sampler", vals)
                ins.extra["sampler_key"] = skey
                info = descs.setdefault(skey, {"uses": set(), "offset": ins.offset,
                                               "values": list(vals)})
                info["uses"].add("sample")
        elif ins.enc == "SOPK":
            if ins.name == "s_setreg_imm32_b32":
                continue
            folded = fold_scalar_const(ins, prov)
            for k in range(ins.dst[2]):
                prov[ins.dst[1] + k] = ("const", folded) if (folded is not None and k == 0) else ("val",)
        elif ins.enc in ("SOP1", "SOP2"):
            folded = fold_scalar_const(ins, prov)
            for k in range(ins.dst[2]):
                prov[ins.dst[1] + k] = ("const", folded) if (folded is not None and k == 0) else ("val",)
        elif ins.enc == "VOP3" and ins.dst[0] == "sgpr":
            for k in range(ins.dst[2]):
                prov[ins.dst[1] + k] = ("val",)
        elif ins.enc == "VOP1" and ins.name == "v_readfirstlane_b32":
            prov[ins.dst[1]] = ("val",)

    srv = [b for b in meta["psv0_bindings"] if _binding_class(b) == "srv"]
    uav = [b for b in meta["psv0_bindings"] if _binding_class(b) == "uav"]
    cbv = [b for b in meta["psv0_bindings"] if _binding_class(b) == "cbv"]
    smp = [b for b in meta["psv0_bindings"] if _binding_class(b) == "sampler"]
    # Programs whose descriptors live only in user data have no PSV0 rows. For a
    # standalone test we may assign our own HLSL registers per descriptor slot;
    # the harness binds the same assignment. This is marked synthetic and does
    # not claim to recover the title's original binding layout.
    synthetic = not meta["psv0_bindings"]
    resources, used = [], set()
    entries = []            # (key, info, role, cls) for the real-binding path
    for key, info in descs.items():
        if not info["uses"]:
            continue
        if key[0] == "sampler":
            if len(smp) != 1:
                raise Refused(f"a sampler descriptor is used, but PSV0 has {len(smp)} "
                              "sampler bindings; runtime layout needed")
            if len([r for r in resources if r["role"] == "sampler"]) >= 1:
                raise Refused("more than one sampler binding is not modelled")
            try:
                sd = rdna2.decode_sampler_descriptor(info["values"])
            except ValueError as err:
                raise Refused(f"sampler descriptor: {err}")
            ident = (int(smp[0]["space"]), int(smp[0]["low"]))
            if ident in used:
                raise Refused("two descriptor fetches map to the same PSV0 binding")
            used.add(ident)
            resources.append({"key": key, "role": "sampler", "cls": "sampler",
                              "binding": smp[0], "reg": int(smp[0]["low"]),
                              "space": int(smp[0]["space"]), "kind": int(smp[0]["kind"]),
                              "synthetic": False, "sampler": sd})
            continue
        uses = info["uses"]
        buffer = bool(uses & {"bufload", "bufstore"})
        if buffer:
            cls = "buffer"
            role = "uav" if "bufstore" in uses else "srv"
        else:
            cls = "texture"
            zero = not (uses & {"load", "store"})
            role = "cbv" if zero else ("uav" if "store" in uses else "srv")
        dims = info.get("image_dims", set())
        if len(dims) > 1:
            raise Refused("image descriptor is used with multiple dimensions")
        image_dim = next(iter(dims), 1)
        image_array = image_dim == 5
        if image_array:
            image_dim = 1
        if image_dim == 0:
            if cls != "texture" or role != "srv":
                raise Refused("1D image loads require an SRV texture binding")
            if meta.get("image_view") not in ("float", "uint", "sint"):
                raise Refused("1D image load requires an explicit numeric image view")
        if synthetic:
            reg = sum(1 for r in resources if r["cls"] == cls)
            resources.append({"key": key, "role": role, "cls": cls, "binding": None,
                              "reg": reg, "space": 0,
                              "kind": 13 if role == "cbv" else (11 if buffer else
                                                               (1 if image_dim == 0 else 2)),
                              "synthetic": True, "view": meta.get("image_view", "float"),
                              "image_dim": image_dim, "image_array": image_array,
                              "image_format": int(meta.get("image_format", 0)),
                              **({"dst_sel": 0xFAC} if cls == "buffer" else {})})
            continue
        entries.append((key, info, role, cls))

    if entries:
        # Evidence-based binding assignment.  A descriptor's PSV0 candidates are
        # filtered by role and resource class (buffer vs texture), then a
        # unique perfect bipartite matching is computed.  Only a UNIQUE
        # assignment is accepted: if two descriptors of the same role/class can
        # be swapped, the runtime table layout would be a guess and we refuse.
        pools = {"srv": srv, "uav": uav, "cbv": cbv}

        def kind_ok(cls, kind):
            if cls == "buffer":
                return kind in (10, 11, 12)
            if cls == "texture":
                return kind in (2, 3, 4, 5)
            return False

        def cands(role, cls, info):
            if role == "cbv":
                return [b for b in pools["cbv"] if int(b["type"]) == 2]
            out = []
            for b in pools[role]:
                t = int(b["type"])
                k = int(b["kind"])
                if cls == "buffer" and (kind_ok("buffer", k) or t in (7, 8)):
                    out.append(b)
                elif cls == "texture" and (k == 1 if info.get("image_dims") == {0}
                                            else kind_ok("texture", k)):
                    out.append(b)
            return out

        cand_lists = [cands(role, cls, info) for _, info, role, cls in entries]
        for (key, info, role, cls), cl in zip(entries, cand_lists):
            if not cl:
                raise Refused(f"descriptor at user s{key[0]}+{key[1]:#x} is used as "
                              f"{role}{'/' + cls if role != 'cbv' else ''}, but PSV0 has "
                              "0 candidates; runtime table layout needed")
        bindings = _unique_binding_assignment(cand_lists)
        for (key, info, role, cls), b in zip(entries, bindings):
            ident = (int(b["space"]), int(b["low"]))
            if ident in used:
                raise Refused("two descriptor fetches map to the same PSV0 binding")
            used.add(ident)
            t = int(b["type"])
            if role == "cbv":
                if t != 2:
                    raise Refused("CBV descriptor is not a constant buffer")
            elif cls == "buffer":
                if not (3 <= t <= 8):
                    raise Refused(f"buffer {role} is bound as PSV0 type {t}, not a buffer view")
            else:
                if t not in (3, 4, 5, 6, 7, 8):
                    raise Refused(f"texture {role} is bound as PSV0 type {t}")
            idims = info.get("image_dims", set())
            idim = next(iter(idims), 1)
            iarr = idim == 5
            if iarr:
                idim = 1
            resources.append({"key": key, "role": role, "cls": cls, "binding": b,
                              "reg": int(b["low"]), "space": int(b["space"]),
                              "kind": int(b["kind"]), "synthetic": False,
                              "image_dim": idim, "image_array": iarr,
                              "view": meta.get("image_view", "float"),
                              "image_format": int(meta.get("image_format", 0)),
                              **({"dst_sel": 0xFAC} if cls == "buffer" else {})})
    uavs = [r for r in resources if r["role"] == "uav"]
    if len(uavs) != 1:
        raise Refused(f"exactly one output UAV is modelled (got {len(uavs)})")
    for i, r in enumerate([r for r in resources if r["role"] == "srv" and r["cls"] == "texture"]):
        r["name"] = f"T{i}"
    for i, r in enumerate([r for r in resources if r["role"] == "srv" and r["cls"] == "buffer"]):
        r["name"] = f"B{i}"
    for i, r in enumerate([r for r in resources if r["role"] == "cbv"]):
        r["name"] = f"C{i}"
    for i, r in enumerate([r for r in resources if r["role"] == "sampler"]):
        r["name"] = f"S{i}"
    for i, r in enumerate(uavs):
        r["name"] = f"U{i}" if r["cls"] == "texture" else f"BU{i}"
    return resources


def _select_uav(resources, uav=None, space=None):
    uavs = [r for r in resources if r["role"] == "uav"]
    if len(uavs) != 1:
        raise Refused("exactly one output UAV is modelled")
    r = uavs[0]
    if uav is not None and (uav, space) != (r["reg"], r["space"]):
        raise Refused(f"requested u{uav} space{space} but PSV0 declares "
                      f"u{r['reg']} space{r['space']}")
    return r


def _cmp_expr(name, a, b):
    if "cmp_f_" in name: return "false"
    if "cmp_t_" in name or "cmp_tru_" in name: return "true"
    for token, op in (("neq", "!="), ("nge", "<"), ("ngt", "<="), ("nle", ">"),
                      ("nlg", "=="), ("nlt", ">="),
                      ("lt", "<"), ("le", "<="), ("lg", "!="), ("gt", ">"),
                      ("ge", ">="), ("eq", "=="), ("ne", "!=")):
        if token in name:
            return f"{a} {op} {b}"
    raise Refused(f"comparison {name} not modelled")


def _bits(o, prov):
    base = f"v{o.value}" if o.kind == "vgpr" else _s_expr(o, prov)
    if o.sdwa is None:
        return base
    sel, sext, abs_, neg, _kind = o.sdwa
    if sel <= 3:
        expr, width = f"(({base} >> {8 * sel}u) & 0xFFu)", 8
    elif sel <= 5:
        expr, width = f"(({base} >> {16 * (sel - 4)}u) & 0xFFFFu)", 16
    else:
        expr, width = f"({base})", 32
    if sext and width < 32:
        expr = f"asuint((asint({expr} << {32 - width}u) >> {32 - width}u))"
    if abs_:
        expr = f"(({expr}) & 0x7fffffffu)"
    if neg:
        expr = f"(({expr}) ^ 0x80000000u)"
    return expr


def _modbits(b, i, e):
    if e.get("abs", 0) & (1 << i):
        b = f"(({b}) & 0x7fffffffu)"
    if e.get("neg", 0) & (1 << i):
        b = f"(({b}) ^ 0x80000000u)"
    return b


def _fexpr(o, i, e, prov, ftz=False):
    b = _modbits(_bits(o, prov), i, e)
    return f"asfloat(_ftzb({b}))" if ftz else f"asfloat({b})"


def _fout(expr, e, ftz=False):
    if e.get("omod") == 1: expr = f"(({expr}) * 2.0)"
    elif e.get("omod") == 2: expr = f"(({expr}) * 4.0)"
    elif e.get("omod") == 3: expr = f"(({expr}) * 0.5)"
    if e.get("clamp"):
        expr = f"clamp(({expr}), 0.0, 1.0)"
    return f"_ftzo({expr})" if ftz else f"asuint({expr})"


HLSL_FTZ_HELPERS = [
    "// MODE[2] = 0 (flush-to-zero denormals). FTZ is applied explicitly so the",
    "// result does not depend on the host compiler's /denorm flag.",
    "uint _ftzb(uint b) { return (((b & 0x7f800000u) == 0u) && ((b & 0x007fffffu) != 0u))",
    "    ? (b & 0x80000000u) : b; }",
    "float _ftzf(float x) { return asfloat(_ftzb(asuint(x))); }",
    "uint _ftzo(float x) { return _ftzb(asuint(x)); }",
    "uint _wqm(uint m) { uint r = 0u; [unroll] for (int q = 0; q < 32; q += 4)",
    "    if ((m & (0xfu << q)) != 0u) r |= (0xfu << q); return r; }",
    "// SDWA destination merge: write the selected byte/word of v into old.",
    "// unused: 0 = pad with zero, 1 = sign-extend the field, 2 = preserve old.",
    "// res16: v is a 16-bit half result, so dst_sel places the half itself.",
    "uint _sdwa_merge(uint old, uint v, uint sel, uint unused, bool res16) {",
    "    uint sh, mask, width;",
    "    if (sel < 4u) { sh = sel * 8u; mask = 0xFFu; width = 8u; }",
    "    else if (sel < 6u) { sh = (sel - 4u) * 16u; mask = 0xFFFFu; width = 16u; }",
    "    else return v;",
    "    uint field = res16 ? ((sel < 4u) ? ((v >> (8u * sel)) & 0xFFu) : (v & 0xFFFFu))",
    "                      : ((v >> sh) & mask);",
    "    uint base;",
    "    if (unused == 0u) base = 0u;",
    "    else if (unused == 1u) base = (((field >> (width - 1u)) & 1u) != 0u) ? 0xFFFFFFFFu : 0u;",
    "    else base = old;",
    "    return (base & ~(mask << sh)) | (field << sh);",
    "}",
]


def _nomods(e):
    return not any(e.get(k) for k in ("abs", "opsel", "clamp", "omod", "neg"))


FLOAT_MOD_OK = {"v_add_f32_e32", "v_add_f32_e64", "v_fmac_f32_e32",
                "v_sub_f32_e32", "v_subrev_f32_e32",
                "v_mul_f32_e32", "v_mul_legacy_f32_e32", "v_min_f32_e32",
                "v_max_f32_e32", "v_fma_f32", "v_cvt_f32_u32_e32",
                "v_cvt_f32_u32_e64", "v_cvt_f32_i32_e32",
                "v_cvt_u32_f32_e32", "v_cvt_i32_f32_e32", "v_fma_mix_f32",
                "v_log_f32_e64",
                # VOP3 float forms whose lowering already applies _fexpr and
                # _fout.  Keep this list explicit: every entry must have a
                # proven source-modifier and output-modifier path.
                "v_sub_f32_e64", "v_subrev_f32_e64",
                "v_min_f32_e64", "v_max_f32_e64",
                "v_fmac_f32_e64", "v_mul_f32_e64",
                "v_mul_legacy_f32_e64", "v_mac_f32_e64",
                "v_mad_f32", "v_mad_legacy_f32",
                "v_cndmask_b32_e64",
                "v_rcp_f32_e64", "v_rcp_iflag_f32_e64",
                "v_rsq_f32_e64", "v_sqrt_f32_e64"}

# SDWA forms whose result is a half-precision arithmetic value.  They decode
# (so the census and the LLVM cross-check see them) but are refused rather than
# approximated: HLSL f16 arithmetic has different rounding than a f32
# round-trip, and no proof has been produced for it.
_SDWA_F16_ARITH = {"v_add_f16", "v_sub_f16", "v_mul_f16", "v_min_f16", "v_max_f16",
                   "v_rcp_f16", "v_sqrt_f16", "v_exp_f16", "v_cmp_eq_f16"}


def _ctz32(x):
    x &= 0xFFFFFFFF
    return (x & -x).bit_length() - 1 if x else 32


def _opnd_align(o, sal, val):
    if o.kind in ("const", "literal"):
        return min(_ctz32(o.value), 4)
    if o.kind == "sgpr":
        return sal.get(o.value, 0)
    if o.kind == "vgpr":
        return val.get(o.value, 0)
    return 0


def align_facts(insts, abi):
    """Must-alignment (trailing zero bits, capped at 4) for every SGPR/VGPR.

    D3D ByteAddressBuffer needs 4-byte alignment for 32-bit accesses while AMD
    MUBUF accepts a byte-granular address, so a dword buffer access is only
    translated when the effective address is provably a multiple of 4.  This is
    a conservative forward fixed point: every write to a register is met with
    min() (starting from "aligned to 16") and anything not modelled becomes 0.
    """
    sal = {i: 4 for i in range(128)}
    val = {i: 4 for i in range(256)}
    for i in range(abi.user_sgprs):
        sal[i] = 0
    for axis in range(3):
        r = abi.tgid_sgpr(axis)
        if r is not None:
            sal[r] = 0
    for k in range(abi.tidig_comp_cnt + 1):
        val[k] = 0

    def ra(o):
        return _opnd_align(o, sal, val)

    def c8(o):
        c = o.value & 0xFFFFFFFF if o.kind in ("const", "literal") else None
        return c

    for _ in range(8):
        changed = False
        for ins in insts:
            n, e = ins.name, ins.extra
            if not ins.dst or ins.dst[0] not in ("sgpr", "vgpr"):
                continue
            kind, base, count = ins.dst
            news = {}
            if ins.enc == "SOP1" and n == "s_mov_b32":
                news[base] = ra(ins.srcs[0])
            elif ins.enc == "SOP2":
                a, b = ins.srcs
                if n in ("s_add_u32", "s_sub_u32", "s_add_i32", "s_sub_i32"):
                    news[base] = min(ra(a), ra(b))
                elif n == "s_lshl_b32":
                    sh = c8(a)
                    news[base] = (ra(b) + (sh & 31)) if sh is not None else 0
                elif n in ("s_and_b32", "s_or_b32", "s_xor_b32"):
                    ca, cb = c8(a), c8(b)
                    if n == "s_and_b32" and cb is not None:
                        news[base] = min(_ctz32(cb), 4)
                    elif n == "s_and_b32" and ca is not None:
                        news[base] = min(_ctz32(ca), 4)
                    else:
                        news[base] = min(ra(a), ra(b))
                elif n in ("s_mul_i32", "s_mul_hi_u32"):
                    news[base] = min(4, ra(a) + ra(b))
                elif n == "s_cselect_b32":
                    news[base] = min(ra(a), ra(b))
            elif ins.enc == "SOPK":
                simm = e.get("simm16", 0)
                sx = simm - 0x10000 if simm & 0x8000 else simm
                if n == "s_movk_i32":
                    news[base] = min(_ctz32(sx), 4)
                elif n == "s_addk_i32":
                    news[base] = min(sal.get(base, 0), _ctz32(sx))
                elif n == "s_mulk_i32":
                    news[base] = min(4, sal.get(base, 0) + _ctz32(sx))
            elif ins.enc in ("VOP1", "VOP2", "VOP3"):
                if e.get("sdwa"):
                    pass  # sub-dword results: no alignment fact
                elif n in ("v_mov_b32_e32", "v_mov_b32_e64"):
                    news[base] = ra(ins.srcs[0])
                elif n in ("v_add_nc_u32_e32", "v_sub_nc_u32_e32", "v_subrev_nc_u32_e32",
                           "v_add_nc_u32_e64", "v_sub_nc_u32_e64", "v_subrev_nc_u32_e64",
                           "v_or_b32_e32", "v_or_b32_e64",
                           "v_xor_b32_e32", "v_xor_b32_e64"):
                    news[base] = min(ra(ins.srcs[0]), ra(ins.srcs[1]))
                elif n in ("v_lshlrev_b32_e32", "v_lshlrev_b32_e64"):
                    sh = c8(ins.srcs[0])
                    news[base] = (ra(ins.srcs[1]) + (sh & 31)) if sh is not None else 0
                elif n == "v_lshl_add_u32":
                    a, b, c = ins.srcs
                    sh = c8(b)
                    news[base] = min((ra(a) + (sh & 31)) if sh is not None else 0, ra(c))
                elif n == "v_lshl_or_b32":
                    a, b, c = ins.srcs
                    sh = c8(b)
                    news[base] = min((ra(a) + (sh & 31)) if sh is not None else 0, ra(c))
                elif n == "v_add_lshl_u32":
                    a, b, c = ins.srcs
                    sh = c8(c)
                    news[base] = (min(ra(a), ra(b)) + (sh & 31)) if sh is not None else 0
                elif n in ("v_and_b32_e32", "v_and_b32_e64"):
                    cb = c8(ins.srcs[1])
                    ca = c8(ins.srcs[0])
                    if cb is not None:
                        news[base] = min(_ctz32(cb), 4)
                    elif ca is not None:
                        news[base] = min(_ctz32(ca), 4)
                    else:
                        news[base] = min(ra(ins.srcs[0]), ra(ins.srcs[1]))
                elif n in ("v_mul_lo_u32", "v_mul_lo_i32"):
                    news[base] = min(4, ra(ins.srcs[0]) + ra(ins.srcs[1]))
            if ins.enc in ("SMEM", "MIMG", "MUBUF", "DS"):
                for k in range(count):
                    news[base + k] = 0
            for k in range(count):
                if kind == "sgpr":
                    nv = min(sal.get(base + k, 4), news.get(base + k, 0))
                    if nv != sal.get(base + k):
                        sal[base + k] = nv
                        changed = True
                else:
                    nv = min(val.get(base + k, 4), news.get(base + k, 0))
                    if nv != val.get(base + k):
                        val[base + k] = nv
                        changed = True
        if not changed:
            break
    return sal, val


def _hlsl_f32(x: float) -> str:
    bits = struct.unpack("<I", struct.pack("<f", x))[0]
    return f"asfloat(0x{bits:08x}u)"


def _fmt_component(fmt, words, i):
    """HLSL expression for component i of a typed-buffer element.

    `words` are expressions for the element's dwords (little-endian).  Returns
    a uint expression: float bits for FLOAT/normalised/scaled kinds, raw integer
    bits for UINT/SINT.  Missing components follow the D3D rule (0, except
    alpha = 1).
    """
    name, kind, widths, _ = gfx10.info(fmt)
    if not widths:
        raise Refused(f"GFX10 format {fmt} is INVALID")
    if i >= len(widths):
        return "0x3F800000u" if i == 3 else "0u"
    bit = sum(widths[:i])
    w = widths[i]
    wi, sh = bit // 32, bit % 32
    if wi >= len(words):
        raise Refused(f"GFX10 format {name} needs more dwords than supplied")
    raw = f"(({words[wi]} >> {sh}u) & 0x{(1 << w) - 1:x}u)"
    if kind == "FLOAT":
        if w == 32:
            return raw
        if w == 16:
            return f"f16tof32({raw})"
        raise Refused(f"float format {name} with {w}-bit components is not modelled")
    if kind == "UINT":
        return raw
    if kind == "SINT":
        return f"asuint((asint({raw} << {32 - w}u) >> {32 - w}u))"
    if kind == "USCALED":
        return f"asuint((float)({raw}))"
    if kind == "SSCALED":
        signed = f"asint(({raw} << {32 - w}u) >> {32 - w}u)"
        return f"asuint((float){signed})"
    if kind == "UNORM":
        return f"asuint((float)({raw}) * {_hlsl_f32(1.0 / ((1 << w) - 1))})"
    if kind == "SNORM":
        signed = f"asint(({raw} << {32 - w}u) >> {32 - w}u)"
        return (f"asuint(max((float){signed} * "
                f"{_hlsl_f32(1.0 / ((1 << (w - 1)) - 1))}, -1.0f))")
    raise Refused(f"GFX10 format {name} ({kind}) is not modelled")


def _fmt_encode(fmt, comps):
    """Inverse of _fmt_component for MTBUF stores; returns dword expressions."""
    name, kind, widths, bits = gfx10.info(fmt)
    if not widths:
        raise Refused(f"GFX10 format {fmt} is INVALID")
    words = [f"0u"] * gfx10.element_dwords(fmt)
    for i, w in enumerate(widths):
        c = comps[i] if i < len(comps) else "0u"
        if kind == "UINT":
            field = c
        elif kind == "SINT":
            field = c
        elif kind == "FLOAT":
            field = c if w == 32 else f"f32tof16({c})"
        elif kind == "UNORM":
            field = (f"asuint(min(max(asfloat({c}), 0.0f), 1.0f) * "
                     f"{(1 << w) - 1}.0f + 0.5f)")
        elif kind == "SNORM":
            field = (f"asuint(min(max(asfloat({c}), -1.0f), 1.0f) * "
                     f"{(1 << (w - 1)) - 1}.0f + (((asint({c}) < 0) ? -0.5f : 0.5f)))")
        elif kind in ("USCALED", "SSCALED"):
            field = f"asuint((int)asfloat({c}))"
        else:
            raise Refused(f"GFX10 format {name} ({kind}) is not modelled")
        bit = sum(widths[:i])
        wi, sh = bit // 32, bit % 32
        mask = f"0x{(1 << w) - 1:x}u"
        words[wi] = f"({words[wi]} | (({field} & {mask}) << {sh}u))"
        if sh + w > 32:
            words[wi + 1] = f"({words[wi + 1]} | (({field} & {mask}) >> {32 - sh}u))"
    return words


def _resource_declarations(resources):
    """HLSL resource declarations for resources whose mapping was proven.

    Shared by the strict wave translator and the permissive stub so the two
    tiers declare a binding identically.  A resource only appears here after
    ``map_resources`` proved its descriptor provenance; the permissive tier
    passes an empty list when that proof is unavailable.
    """
    res_decl = []
    for r in resources:
        if r["role"] == "sampler":
            sd = r["sampler"]
            res_decl.append(f"// SAMPLER from shipped S# word0..3 "
                            f"{', '.join(f'0x{v:08x}' for v in sd['values'])} "
                            f"-> s{r['reg']} space{r['space']} "
                            f"(min_lod {sd['min_lod']}, max_lod {sd['max_lod']}, "
                            f"bias {sd['lod_bias']})")
            sampler_cls = "SamplerComparisonState" if sd.get("comparison") else "SamplerState"
            res_decl.append(f"{sampler_cls} {r['name']} : register(s{r['reg']}, space{r['space']});")
            continue
        if r["role"] == "cbv":
            res_decl.append(f"// CBV from user s{r['key'][0]}+{r['key'][1]:#x} "
                            f"-> PSV0 b{r['reg']} space{r['space']}")
            res_decl.append(f"cbuffer {r['name']}Block : register(b{r['reg']}, space{r['space']}) "
                            f"{{ uint4 {r['name']}v[256]; }};")
            continue
        pref = "u" if r["role"] == "uav" else "t"
        if r["cls"] == "buffer":
            cls = "RWByteAddressBuffer" if r["role"] == "uav" else "ByteAddressBuffer"
        else:
            if r["role"] == "uav":
                cls = ("RWTexture2DArray" if r.get("image_array") else
                       ("RWTexture2D" if r.get("image_dim") != 0 else "RWTexture1D"))
            else:
                cls = ("Texture2DArray" if r.get("image_array") else
                       ("Texture1D" if r.get("image_dim") == 0 else "Texture2D"))
        tag = " [synthetic test binding]" if r.get("synthetic") else ""
        res_decl.append(f"// {r['role'].upper()} from user s{r['key'][0]}+{r['key'][1]:#x} "
                        f"-> {pref}{r['reg']} space{r['space']}{tag}")
        if r["cls"] == "buffer":
            res_decl.append(f"{cls} {r['name']} : register({pref}{r['reg']}, space{r['space']});")
        else:
            vt = {"float": "float4", "uint": "uint4", "sint": "int4"}.get(
                r.get("view", "float"), "float4")
            if r.get("view", "float") != "float":
                res_decl.append(f"// declared {r['view']} image view (proof contract)")
            res_decl.append(f"{cls}<{vt}> {r['name']} : register({pref}{r['reg']}, space{r['space']});")
    return res_decl


def translate_wave(meta, code, abi, insts, resources, uav=None, space=None, buf_stride=None):
    """Wave32 translation: basic blocks in a switch(pc) loop, EXEC-guarded writes."""
    lds_bytes = checked_lds_bytes(meta, insts)
    uavres = _select_uav(resources, uav, space)
    res_by_key = {r["key"]: r for r in resources}
    salm, valm = align_facts(insts, abi)
    prov = {i: ("user", i) for i in range(abi.user_sgprs)}
    for axis in range(3):
        r = abi.tgid_sgpr(axis)
        if r is not None:
            prov[r] = ("tgid", axis)
    ftz = False          # MODE[2]; set by s_setreg_imm32_b32

    # Descriptor provenance is tracked in program order while emitting, so each
    # instruction sees the state that precedes it.
    loads, stores, image_ops = [], [], []

    # Basic blocks: leaders are entry, branch targets and the word after a branch.
    by_off = {i.offset: i for i in insts}
    leaders = {insts[0].offset}
    for ins in insts:
        if ins.name == "s_branch" or ins.name.startswith("s_cbranch"):
            tgt = ins.offset + ins.size + 4 * ins.extra["simm16"]
            if tgt not in by_off:
                raise Refused(f"+0x{ins.offset:04x}: branch target 0x{tgt:x} is outside the decoded body")
            leaders.add(tgt)
            leaders.add(ins.offset + ins.size)
    blocks, cur = [], []
    for ins in insts:
        if ins.offset in leaders and cur:
            blocks.append(cur)
            cur = []
        cur.append(ins)
    if cur:
        blocks.append(cur)

    smax = 7
    vmax = 0
    for ins in insts:
        if ins.dst and ins.dst[0] in ("sgpr", "vgpr"):
            smax = max(smax, ins.dst[1] + ins.dst[2] - 1) if ins.dst[0] == "sgpr" else smax
            vmax = max(vmax, ins.dst[1] + ins.dst[2] - 1) if ins.dst[0] == "vgpr" else vmax
        for o in ins.srcs:
            if o.kind == "sgpr": smax = max(smax, o.value)
            elif o.kind == "vgpr": vmax = max(vmax, o.value)
        if ins.enc == "MIMG":
            smax = max(smax, ins.extra["srsrc"] + 7)
            nd = bin(ins.extra["dmask"]).count("1")
            if ins.name == "image_gather4_lz":
                vmax = max(vmax, ins.extra["vdata"] + 3)
            else:
                vmax = max(vmax, ins.extra["vdata"] + nd - 1)
            vmax = max(vmax, max(ins.extra["addrs"]))
            if not ins.extra["nsa"]:
                nwords = 1 if ins.extra["dim"] == 0 else (
                    3 if ins.name in ("image_load_mip", "image_sample_l") else 2)
                if ins.extra.get("a16"):
                    nwords = 1
                vmax = max(vmax, ins.extra["addrs"][0] + nwords - 1)
        elif ins.enc in ("MUBUF", "MTBUF"):
            e_ = ins.extra
            vmax = max(vmax, e_["vdata"] + e_["count"] - 1)
            if e_["idxen"] or e_["offen"]:
                vmax = max(vmax, e_["vaddr"])
        elif ins.enc == "DS":
            e_ = ins.extra
            vmax = max(vmax, e_["vaddr"], e_["vdst"], e_["vdata0"], e_["vdata1"])
            if ins.name == "ds_read2_b32":
                vmax = max(vmax, e_["vdst"] + 1)
        elif ins.enc == "EXP":
            vmax = max(vmax, max(ins.extra["vsrcs"]))

    tg = meta["psv0_thread_group"]
    body, indent = [], "            "

    def ve(o):
        return _bits(o, prov)

    def i32(e_):
        return f"asint({e_})"
    for block in blocks:
        body.append(f"        case {block[0].offset:#x}u:")
        for ins in block:
            n, e = ins.name, ins.extra
            body.append(f"{indent}// +0x{ins.offset:04x}  {ins.text()}")
            if ins.enc == "SOPP":
                if n == "s_barrier":
                    body.append(f"{indent}GroupMemoryBarrierWithGroupSync();")
                continue
            if ins.enc == "SOP1":
                d = ins.dst[1]
                src = ins.srcs[0]
                if n == "s_mov_b32":
                    p = prov.get(src.value) if src.kind == "sgpr" else None
                    if ins.dst[0] == "special":
                        val = _s_expr(src, prov)
                        if d == 126:
                            body.append(f"{indent}exec = {val};")
                        elif d == 106:
                            body.append(f"{indent}vcc = {val};")
                        elif d != 125:
                            raise Refused(f"wave path lacks write to {ins.dst}")
                    elif p and p[0] in ("user", "desc", "bufdesc"):
                        # Descriptor provenance (including a copied V#) is tracked
                        # statically; the register copy itself has no host effect.
                        body.append(f"{indent}s{d} = s{src.value};")
                        prov[d] = p
                    elif p and p[0] == "const":
                        body.append(f"{indent}s{d} = s{src.value};")
                        prov[d] = p
                    else:
                        body.append(f"{indent}s{d} = {_s_expr(src, prov)};")
                        prov[d] = ("const", src.value) if src.kind in ("const", "literal") else ("val",)
                elif n == "s_mov_b64":
                    a0, a1 = _pair_expr(src, prov)
                    if ins.dst[0] == "special":
                        if d == 106:
                            body.append(f"{indent}vcc = {a0};")
                        elif d == 126:
                            body.append(f"{indent}exec = {a0};")
                        elif d != 125:
                            raise Refused(f"wave path lacks write to {ins.dst}")
                    else:
                        body.append(f"{indent}s{d} = {a0}; s{d + 1} = {a1};")
                        prov[d], prov[d + 1] = ("val",), ("val",)
                elif n in ("s_and_saveexec_b64", "s_or_saveexec_b64", "s_xor_saveexec_b64",
                           "s_and_saveexec_b32", "s_or_saveexec_b32", "s_xor_saveexec_b32",
                           "s_andn2_saveexec_b32"):
                    is32 = n.endswith("_b32")
                    lo = _s_expr(ins.srcs[0], prov) if is32 else _pair_expr(ins.srcs[0], prov)[0]
                    op = {"s_and_saveexec_b64": "&", "s_or_saveexec_b64": "|",
                          "s_xor_saveexec_b64": "^", "s_and_saveexec_b32": "&",
                          "s_or_saveexec_b32": "|", "s_xor_saveexec_b32": "^",
                          "s_andn2_saveexec_b32": "&~"}[n]
                    body.append(f"{indent}{{ uint t0 = exec; uint t1 = {lo};")
                    if is32:
                        body.append(f"{indent}  s{d} = t0; exec = t0 {op} t1; }}")
                        prov[d] = ("val",)
                    else:
                        body.append(f"{indent}  s{d} = t0; s{d + 1} = 0u; exec = t0 {op} t1; }}")
                        prov[d], prov[d + 1] = ("val",), ("val",)
                elif n == "s_not_b64":
                    lo, hi = _pair_expr(src, prov)
                    if ins.dst[0] == "sgpr":
                        body.append(f"{indent}s{d} = ~({lo}); s{d + 1} = ~({hi});")
                        prov[d], prov[d + 1] = ("val",), ("val",)
                    elif ins.dst[0] == "special":
                        if d == 126:
                            body.append(f"{indent}exec = ~({lo});")
                        elif d == 106:
                            body.append(f"{indent}vcc = ~({lo});")
                        elif d != 125:
                            raise Refused(f"wave path lacks write to {ins.dst}")
                    else:
                        raise Refused(f"wave path lacks write to {ins.dst}")
                elif n in ("s_bitset0_b32", "s_bitset1_b32"):
                    a = _s_expr(ins.srcs[0], prov)
                    if n == "s_bitset0_b32":
                        body.append(f"{indent}s{d} = s{d} & ~(1u << ({a} & 31u));")
                    else:
                        body.append(f"{indent}s{d} = s{d} | (1u << ({a} & 31u));")
                    prov[d] = ("val",)
                elif n in ("s_bcnt1_i32_b64", "s_ff1_i32_b64"):
                    lo, hi = _pair_expr(ins.srcs[0], prov)
                    if n == "s_bcnt1_i32_b64":
                        body.append(f"{indent}s{d} = asuint(countbits({lo}) + countbits({hi}));")
                    else:
                        body.append(f"{indent}s{d} = ({lo} != 0u) ? firstbitlow({lo}) : "
                                    f"(({hi} != 0u) ? (32u + asuint(firstbitlow({hi}))) "
                                    f": 0xFFFFFFFFu);")
                    prov[d] = ("val",)
                elif n in ("s_not_b32", "s_bcnt0_i32_b32", "s_bcnt1_i32_b32",
                           "s_ff0_i32_b32", "s_ff1_i32_b32", "s_flbit_i32_b32",
                           "s_flbit_i32", "s_abs_i32", "s_brev_b32"):
                    a = _s_expr(ins.srcs[0], prov)
                    if n == "s_not_b32":
                        expr = f"~({a})"
                    elif n == "s_bcnt0_i32_b32":
                        expr = f"asuint(countbits(~({a})))"
                    elif n == "s_bcnt1_i32_b32":
                        expr = f"asuint(countbits({a}))"
                    elif n == "s_ff0_i32_b32":
                        expr = f"firstbitlow(~({a}))"
                    elif n == "s_ff1_i32_b32":
                        expr = f"firstbitlow({a})"
                    elif n == "s_flbit_i32_b32":
                        expr = (f"(({a}) == 0u ? 0xFFFFFFFFu : "
                                f"(31u - asuint(firstbithigh({a}))))")
                    elif n == "s_flbit_i32":
                        body.append(f"{indent}{{ uint t = ({a} & 0x80000000u) ? ~({a}) : ({a});")
                        body.append(f"{indent}  s{d} = (t == 0u) ? 0xFFFFFFFFu : "
                                    f"(31u - asuint(firstbithigh(t))); }}")
                        prov[d] = ("val",)
                        continue
                    elif n == "s_brev_b32":
                        expr = f"reversebits({a})"
                    else:
                        expr = f"asuint(abs(asint({a})))"
                    body.append(f"{indent}s{d} = {expr};")
                    prov[d] = ("val",)
                elif n in ("s_wqm_b32", "s_wqm_b64"):
                    src = _s_expr(ins.srcs[0], prov)
                    val = f"_wqm({src})"
                    if ins.dst[0] == "special":
                        if d == 126:
                            body.append(f"{indent}exec = {val};")
                        elif d == 106:
                            body.append(f"{indent}vcc = {val};")
                        elif d != 125:
                            raise Refused(f"wave path lacks write to {ins.dst}")
                    else:
                        body.append(f"{indent}s{d} = {val};")
                        prov[d] = ("val",)
                elif n in ("s_swappc_b64", "s_getpc_b64"):
                    body.append(f"{indent}// {n}: return-address bookkeeping, no reachable reader")
                    if ins.dst[0] == "sgpr":
                        prov[d], prov[d + 1] = ("val",), ("val",)
                else:
                    raise Refused(f"wave path lacks {n}")
                # Exact constant folding is provenance-only: the emitted register
                # arithmetic above still runs, but later descriptor soffsets can
                # be resolved to a static byte offset when every source is const.
                if ins.dst[0] == "sgpr" and ins.dst[2] == 1:
                    folded = fold_scalar_const(ins, prov)
                    if folded is not None:
                        prov[d] = ("const", folded)
                continue
            if ins.enc == "SOP2":
                d = ins.dst[1]
                a, b = ins.srcs
                if n in ("s_and_b64", "s_or_b64", "s_xor_b64", "s_andn2_b64", "s_orn2_b64",
                         "s_nand_b64", "s_nor_b64", "s_xnor_b64"):
                    a0, a1 = _pair_expr(a, prov)
                    b0, b1 = _pair_expr(b, prov)
                    op = {"s_and_b64": "&", "s_or_b64": "|", "s_xor_b64": "^",
                          "s_andn2_b64": "&~", "s_orn2_b64": "|~", "s_nand_b64": "&",
                          "s_nor_b64": "|", "s_xnor_b64": "^"}[n]
                    body.append(f"{indent}{{ uint t0 = {a0}, t1 = {a1}, t2 = {b0}, t3 = {b1};")
                    if op == "&~":
                        body.append(f"{indent}  s{d} = t0 & ~t2; s{d + 1} = t1 & ~t3; }}")
                    elif op == "|~":
                        body.append(f"{indent}  s{d} = t0 | ~t2; s{d + 1} = t1 | ~t3; }}")
                    elif n.startswith("s_nand"):
                        body.append(f"{indent}  s{d} = ~(t0 & t2); s{d + 1} = ~(t1 & t3); }}")
                    elif n.startswith("s_nor"):
                        body.append(f"{indent}  s{d} = ~(t0 | t2); s{d + 1} = ~(t1 | t3); }}")
                    elif n.startswith("s_xnor"):
                        body.append(f"{indent}  s{d} = ~(t0 ^ t2); s{d + 1} = ~(t1 ^ t3); }}")
                    else:
                        body.append(f"{indent}  s{d} = t0 {op} t2; s{d + 1} = t1 {op} t3; }}")
                elif n in ("s_lshl_b64", "s_lshr_b64", "s_ashr_i64"):
                    a0, a1 = _pair_expr(a, prov)
                    sh = _s_expr(b, prov)
                    body.append(f"{indent}{{ uint64_t t = ((uint64_t){a1} << 32) | {a0}; uint sh = {sh} & 63u;")
                    if n == "s_lshl_b64":
                        body.append(f"{indent}  t <<= sh;")
                    elif n == "s_lshr_b64":
                        body.append(f"{indent}  t >>= sh;")
                    else:
                        body.append(f"{indent}  t = (uint64_t)(((int64_t)t) >> sh);")
                    body.append(f"{indent}  s{d} = (uint)t; s{d + 1} = (uint)(t >> 32); }}")
                elif n == "s_cselect_b32":
                    body.append(f"{indent}s{d} = scc ? {_s_expr(a, prov)} : {_s_expr(b, prov)};")
                elif n in ("s_addc_u32", "s_subb_u32"):
                    av, bv = _s_expr(a, prov), _s_expr(b, prov)
                    if n == "s_addc_u32":
                        body.append(f"{indent}{{ uint64_t t = (uint64_t){av} + (uint64_t){bv} + (scc ? 1ull : 0ull);")
                        body.append(f"{indent}  s{d} = (uint)t; scc = (t >> 32) != 0ul; }}")
                    else:
                        body.append(f"{indent}{{ int64_t t = (int64_t){av} - (int64_t){bv} - (scc ? 1ll : 0ll);")
                        body.append(f"{indent}  s{d} = (uint)t; scc = t < 0; }}")
                else:
                    av, bv = _s_expr(a, prov), _s_expr(b, prov)
                    expr = {
                        "s_add_u32": f"{av} + {bv}", "s_sub_u32": f"{av} - {bv}",
                        "s_add_i32": f"asuint(asint({av}) + asint({bv}))",
                        "s_sub_i32": f"asuint(asint({av}) - asint({bv}))",
                        "s_mul_i32": f"asuint(asint({av}) * asint({bv}))",
                        "s_and_b32": f"{av} & {bv}", "s_or_b32": f"{av} | {bv}",
                        "s_xor_b32": f"{av} ^ {bv}",
                        "s_lshl_b32": f"{av} << ({bv} & 31u)",
                        "s_lshr_b32": f"{av} >> ({bv} & 31u)",
                        "s_ashr_i32": f"asuint(asint({av}) >> ({bv} & 31u))",
                        "s_min_i32": f"asuint(min(asint({av}), asint({bv})))",
                        "s_max_i32": f"asuint(max(asint({av}), asint({bv})))",
                        "s_min_u32": f"min({av}, {bv})", "s_max_u32": f"max({av}, {bv})",
                        "s_mul_hi_u32": f"asuint((uint)(((uint64_t)({av}) * (uint64_t)({bv})) >> 32))",
                        "s_mul_hi_i32": f"asuint((int)(((int64_t)(asint({av})) * (int64_t)(asint({bv}))) >> 32))",
                        "s_absdiff_i32": f"asuint(abs(asint({av}) - asint({bv})))",
                    }.get(n)
                    if expr is None:
                        raise Refused(f"wave path lacks {n}")
                    body.append(f"{indent}s{d} = {expr};")
                folded = fold_scalar_const(ins, prov)
                for k in range(ins.dst[2]):
                    prov[d + k] = ("const", folded) if (folded is not None and k == 0) else ("val",)
                continue
            if ins.enc == "SOPC":
                a, b = ins.srcs
                if n in rdna2.SOPC_PAIR:
                    alo, ahi = _pair_expr(a, prov)
                    blo, bhi = _pair_expr(b, prov)
                    if n == "s_cmp_eq_u64":
                        body.append(f"{indent}scc = (({alo}) == ({blo})) && "
                                    f"(({ahi}) == ({bhi}));")
                    else:
                        body.append(f"{indent}scc = (({alo}) != ({blo})) || "
                                    f"(({ahi}) != ({bhi}));")
                    continue
                av, bv = _s_expr(a, prov), _s_expr(b, prov)
                if "_i32" in n:
                    av, bv = f"asint({av})", f"asint({bv})"
                body.append(f"{indent}scc = ({_cmp_expr(n, av, bv)});")
                continue
            if ins.enc == "SOPK":
                simm = e["simm16"]
                sx = simm - 0x10000 if simm & 0x8000 else simm
                d = ins.dst[1]
                if n == "s_movk_i32":
                    body.append(f"{indent}s{d} = 0x{sx & 0xFFFFFFFF:08x}u;")
                elif n == "s_addk_i32":
                    body.append(f"{indent}s{d} = s{d} + 0x{sx & 0xFFFFFFFF:08x}u;")
                elif n == "s_mulk_i32":
                    body.append(f"{indent}s{d} = asuint(asint(s{d}) * {sx});")
                elif n == "s_setreg_imm32_b32":
                    hid, off, size, val = (e[k] for k in
                                           ("hwreg", "hwreg_off", "hwreg_size", "value"))
                    if hid in (20, 21):
                        body.append(f"{indent}// {ins.text()} (scratch pointer, no arithmetic effect)")
                    elif hid == 1:
                        if off == 2 and size == 2:
                            if val & 3:
                                raise Refused(f"+0x{ins.offset:04x}: MODE denorm bits {val & 3:#x} "
                                              "not modelled")
                            ftz = True
                            body.append(f"{indent}// MODE[3:2]=0: flush-to-zero f32 denormals")
                        else:
                            raise Refused(f"+0x{ins.offset:04x}: only MODE[3:2] is modelled")
                    else:
                        raise Refused(f"+0x{ins.offset:04x}: {e['hwreg_text']} not modelled")
                else:
                    body.append(f"{indent}// {n} (no host effect)")
                if ins.dst[0] == "sgpr" and ins.dst[2] == 1:
                    folded = fold_scalar_const(ins, prov)
                    if folded is not None:
                        prov[d] = ("const", folded)
                continue
            if ins.enc == "SMEM":
                if e.get("buffer"):
                    sb = e["sbase"]
                    ps = [prov.get(sb + k) for k in range(4)]
                    if not all(p and p[0] == "bufdesc" for p in ps) or len({p[1] for p in ps}) != 1:
                        raise Refused(f"+0x{ins.offset:04x}: buffer base s[{sb}:{sb+3}] is not one V#")
                    key = ps[0][1]
                    res = res_by_key.get(key)
                    if not res or res["role"] != "cbv":
                        raise Refused(f"+0x{ins.offset:04x}: V# is not bound as a CBV")
                    soff = e["soffset"]
                    d = ins.dst[1]
                    for k in range(ins.dst[2]):
                        byte = e["imm"] + 4 * k
                        be = f"(s{soff} + {byte}u)" if soff is not None else f"{byte}u"
                        body.append(f"{indent}s{d + k} = {res['name']}v[({be}) >> 4]"
                                    f"[(({be}) >> 2) & 3u];")
                        prov[d + k] = ("val",)
                    continue
                sb = e["sbase"]
                lo, hi = prov.get(sb), prov.get(sb + 1)
                if not (lo and lo[0] == "user" and hi == ("const", 0)):
                    raise Refused(f"+0x{ins.offset:04x}: load base s[{sb}:{sb+1}] is {lo},{hi}, "
                                  "not a 32-bit user-data pointer")
                key = (lo[1], e["imm"])
                delta = 0
                if e.get("soffset") is not None:
                    sp = prov.get(e["soffset"])
                    if not (sp and sp[0] == "const"):
                        raise Refused(f"+0x{ins.offset:04x}: dynamic soffset s{e['soffset']} "
                                      "cannot be mapped statically")
                    delta = int(sp[1]) & 0xFFFFFFFF
                    key = (lo[1], e["imm"] + delta)
                if ins.op == 0x2:
                    if key not in res_by_key:
                        raise Refused(f"+0x{ins.offset:04x}: 4-dword SMEM load is not a V#")
                    for k in range(ins.dst[2]):
                        prov[ins.dst[1] + k] = ("bufdesc", key, e["imm"] + delta + 4 * k)
                    loads.append((lo[1], e["imm"] + delta, 4))
                    body.append(f"{indent}// V# fetch elided (bound statically)")
                elif ins.op == 0x3:
                    for k in range(ins.dst[2]):
                        prov[ins.dst[1] + k] = ("desc", key, e["imm"] + delta + 4 * k)
                    loads.append((lo[1], e["imm"] + delta, ins.dst[2]))
                    body.append(f"{indent}// T# fetch elided (bound statically)")
                else:
                    raise Refused(f"+0x{ins.offset:04x}: scalar SMEM load not modelled")
                continue
            if ins.enc in ("VOP1", "VOP2", "VOP3", "VOPC", "VOP3P"):
                if n == "v_nop":
                    continue
                if e.get("interp"):
                    raise Refused(
                        f"{n}: 16-bit interpolation needs the parameter-cache "
                        "words (P10/P20/P0) for its attribute, which this path "
                        "does not model")
                if n in rdna2.VOP3P_HALF_MIX:
                    raise Refused(
                        f"{n}: packed half-precision mixed FMA has no bit-exact "
                        "HLSL form")
                if n in rdna2.VOP3_NO_RULE:
                    raise Refused(f"{n}: {rdna2.VOP3_NO_RULE[n]}")
                if e.get("sdwa") and e.get("core") in _SDWA_F16_ARITH:
                    raise Refused(f"{e['core']}_sdwa: 16-bit SDWA arithmetic/compare not modelled")
                if n == "v_readfirstlane_b32":
                    lo = _s_expr(ins.srcs[0], prov) if ins.srcs[0].kind != "vgpr" \
                        else f"v{ins.srcs[0].value}"
                    body.append(f"{indent}s{ins.dst[1]} = WaveReadLaneAt({lo}, "
                                f"firstbitlow(exec & (0u - exec)));")
                    prov[ins.dst[1]] = ("val",)
                elif n.startswith("v_cmp"):
                    a, b = ins.srcs[:2]
                    if "_f16" in n:
                        raise Refused(f"{n}: 16-bit float compare not modelled")
                    if n == "v_cmp_class_f32_e64":
                        av, bv = _bits(a, prov), _bits(b, prov)
                    elif "_f32" in n:
                        if e.get("omod") or e.get("clamp"):
                            raise Refused("compare with omod/clamp")
                        av, bv = _fexpr(a, 0, e, prov, ftz), _fexpr(b, 1, e, prov, ftz)
                    elif "_i32" in n:
                        if not _nomods(e):
                            raise Refused("integer compare with float modifiers")
                        av, bv = f"asint({_bits(a, prov)})", f"asint({_bits(b, prov)})"
                    elif "_i16" in n:
                        av = f"asint(({_bits(a, prov)} << 16u) >> 16u)"
                        bv = f"asint(({_bits(b, prov)} << 16u) >> 16u)"
                    elif "_u16" in n:
                        av, bv = f"({_bits(a, prov)} & 0xFFFFu)", f"({_bits(b, prov)} & 0xFFFFu)"
                    else:
                        if not _nomods(e):
                            raise Refused("integer compare with float modifiers")
                        av, bv = _bits(a, prov), _bits(b, prov)
                    cond = (f'((_class_f32({av}) & {bv}) != 0u)'
                            if n == "v_cmp_class_f32_e64" else _cmp_expr(n, av, bv))
                    body.append(f"{indent}{{ uint m = WaveActiveBallot(({cond}) && "
                                f"(((exec >> lane) & 1u) != 0u)).x;")
                    if n.startswith("v_cmpx_"):
                        body.append(f"{indent}  exec = m; }}")
                    elif ins.dst[0] == "sgpr":
                        d = ins.dst[1]
                        if ins.dst[2] == 1:
                            body.append(f"{indent}  s{d} = m; }}")
                            prov[d] = ("val",)
                        else:
                            body.append(f"{indent}  s{d} = m; s{d + 1} = 0u; }}")
                            prov[d], prov[d + 1] = ("val",), ("val",)
                    else:
                        body.append(f"{indent}  vcc = m; }}")
                else:
                    d = ins.dst[1]
                    if not _nomods(e) and n not in FLOAT_MOD_OK:
                        raise Refused(f"modifiers on {n} not modelled")
                    if n == "v_mov_b32_e32":
                        val = f"v{ins.srcs[0].value}" if ins.srcs[0].kind == "vgpr" \
                            else _s_expr(ins.srcs[0], prov)
                    elif n == "v_lshl_add_u32":
                        a, b, c = ins.srcs
                        ae = ve(a)
                        be = ve(b)
                        ce = ve(c)
                        val = f"({ae} << ({be} & 31u)) + {ce}"
                    elif n == "v_add_nc_u32_e32":
                        a, b = ins.srcs
                        ae = ve(a)
                        be = ve(b)
                        val = f"{ae} + {be}"
                    elif n == "v_mul_lo_u32":
                        a, b = ins.srcs
                        ae = ve(a)
                        be = ve(b)
                        val = f"{ae} * {be}"
                    elif n in ("v_add_f32_e32", "v_add_f32_e64", "v_sub_f32_e32", "v_mul_f32_e32"):
                        a, b = ins.srcs[:2]
                        ae, be = _fexpr(a, 0, e, prov, ftz), _fexpr(b, 1, e, prov, ftz)
                        op = {"v_add_f32_e32": "+", "v_add_f32_e64": "+", "v_sub_f32_e32": "-",
                              "v_mul_f32_e32": "*"}[n]
                        val = _fout(f"{ae} {op} {be}", e, ftz)
                    elif n in TRIG_OPS:
                        ae = _fexpr(ins.srcs[0], 0, e, prov, ftz)
                        cos_flag = 'true' if n == 'v_cos_f32_e32' else 'false'
                        val = _fout(f'_vice_trig_turns({ae}, {cos_flag})', e, ftz)
                    elif n in ("v_rcp_f32_e32", "v_rcp_iflag_f32_e32", "v_rsq_f32_e32",
                               "v_sqrt_f32_e32", "v_rcp_f32_e64", "v_rcp_iflag_f32_e64",
                               "v_rsq_f32_e64", "v_sqrt_f32_e64"):
                        a = ins.srcs[0]
                        if e.get("opsel"):
                            raise Refused(f"{n} with opsel not modelled")
                        ae = _fexpr(a, 0, e, prov, ftz)
                        if n in ("v_rcp_f32_e32", "v_rcp_iflag_f32_e32",
                                 "v_rcp_f32_e64", "v_rcp_iflag_f32_e64"):
                            expr = f"(1.0f / {ae})"
                        elif n in ("v_rsq_f32_e32", "v_rsq_f32_e64"):
                            expr = f"(1.0f / sqrt({ae}))"
                        else:
                            expr = f"sqrt({ae})"
                        val = _fout(expr, e, ftz)
                    elif n in ("v_cvt_f32_ubyte0_e32", "v_cvt_f32_ubyte1_e32",
                               "v_cvt_f32_ubyte2_e32", "v_cvt_f32_ubyte3_e32"):
                        a = ins.srcs[0]
                        shift = {"v_cvt_f32_ubyte0_e32": 0, "v_cvt_f32_ubyte1_e32": 8,
                                 "v_cvt_f32_ubyte2_e32": 16, "v_cvt_f32_ubyte3_e32": 24}[n]
                        val = _fout(f"(float)(({ve(a)} >> {shift}) & 0xFFu)", e, ftz)
                    elif n in ("v_cvt_f16_f32_e32",):
                        val = f"f32tof16({_fexpr(ins.srcs[0], 0, e, prov, ftz)})"
                    elif n in ("v_cvt_f32_f16_e32", "v_cvt_f32_f16_e64"):
                        val = _fout(f"f16tof32({ve(ins.srcs[0])})", e, ftz)
                    elif n == "v_log_f32_e64":
                        val = _fout(f"_vice_log2_e64({_fexpr(ins.srcs[0], 0, e, prov, ftz)})", e, ftz)
                    elif n in ("v_fract_f32_e32", "v_fract_f32_e64", "v_trunc_f32_e32",
                               "v_ceil_f32_e32",
                               "v_rndne_f32_e32", "v_floor_f32_e32",
                               "v_exp_f32_e32", "v_log_f32_e32",
                               "v_trunc_f32_e64", "v_exp_f32_e64"):
                        ae = _fexpr(ins.srcs[0], 0, e, prov, ftz)
                        fn = {"v_fract_f32_e32": "frac", "v_fract_f32_e64": "frac",
                              "v_trunc_f32_e32": "trunc",
                              "v_trunc_f32_e64": "trunc",
                              "v_ceil_f32_e32": "ceil", "v_rndne_f32_e32": "round",
                              "v_floor_f32_e32": "floor", "v_exp_f32_e32": "exp2",
                              "v_exp_f32_e64": "exp2",
                              "v_log_f32_e32": "log2"}[n]
                        val = _fout(f"{fn}({ae})", e, ftz)
                    elif n == "v_not_b32_e32":
                        val = f"~({ve(ins.srcs[0])})"
                    elif n == "v_bfrev_b32_e32":
                        val = f"reversebits({ve(ins.srcs[0])})"
                    elif n in ("v_ffbh_u32_e32", "v_ffbl_b32_e32", "v_ffbh_i32_e32"):
                        a = ve(ins.srcs[0])
                        if n == "v_ffbh_u32_e32":
                            val = f"asuint(firstbithigh({a}))"
                        elif n == "v_ffbl_b32_e32":
                            val = f"asuint(firstbitlow({a}))"
                        else:
                            val = (f"asuint(({a} & 0x80000000u) ? firstbithigh(~({a})) : "
                                   f"firstbithigh({a}))")
                    elif n in ("v_mul_legacy_f32_e64", "v_mul_f32_e64"):
                        a, b = ins.srcs[:2]
                        ae = _fexpr(a, 0, e, prov, ftz)
                        be = _fexpr(b, 1, e, prov, ftz)
                        val = _fout(f"{ae} * {be}", e, ftz)
                    elif n in ("v_mad_f32", "v_mad_legacy_f32"):
                        a, b, c = ins.srcs[:3]
                        val = _fout(f"mad({_fexpr(a,0,e,prov,ftz)}, {_fexpr(b,1,e,prov,ftz)}, "
                                    f"{_fexpr(c,2,e,prov,ftz)})", e, ftz)
                    elif n == "v_sub_f32_e64":
                        a, b = ins.srcs[:2]
                        val = _fout(f"{_fexpr(a,0,e,prov,ftz)} - {_fexpr(b,1,e,prov,ftz)}", e, ftz)
                    elif n == "v_subrev_f32_e64":
                        a, b = ins.srcs[:2]
                        val = _fout(f"{_fexpr(b,1,e,prov,ftz)} - {_fexpr(a,0,e,prov,ftz)}", e, ftz)
                    elif n == "v_fmac_f32_e64":
                        a, b = ins.srcs[:2]
                        val = _fout(f"mad({_fexpr(a,0,e,prov,ftz)}, {_fexpr(b,1,e,prov,ftz)}, "
                                    f"asfloat(v{d}))", e, ftz)
                    elif n in ("v_mac_f32_e32", "v_mac_legacy_f32_e32", "v_mac_f32_e64"):
                        a, b = ins.srcs[:2]
                        val = _fout(f"mad({_fexpr(a,0,e,prov,ftz)}, {_fexpr(b,1,e,prov,ftz)}, "
                                    f"asfloat(v{d}))", e, ftz)
                    elif n in ("v_madmk_f32_e32", "v_madak_f32_e32", "v_fmaak_f32"):
                        a = ve(ins.srcs[0])
                        lit = e["immediate"]
                        if n == "v_madmk_f32_e32":
                            val = _fout(f"mad(asfloat({a}), asfloat(0x{lit:08x}u), asfloat(v{d}))", e, ftz)
                        else:
                            b = ve(ins.srcs[1])
                            val = _fout(f"mad(asfloat({a}), asfloat({b}), asfloat(0x{lit:08x}u))", e, ftz)
                    elif n in ("v_mul_i32_i24_e32", "v_mul_hi_i32_i24_e32",
                               "v_mul_u32_u24_e32", "v_mul_hi_u32_u24_e32",
                               "v_mul_u32_u24_e64"):
                        a, b = (ve(x) for x in ins.srcs)
                        if "i32_i24" in n:
                            ae = f"((asint({a}) << 8) >> 8)"
                            be = f"((asint({b}) << 8) >> 8)"
                        else:
                            ae, be = f"({a} & 0xFFFFFFu)", f"({b} & 0xFFFFFFu)"
                        if "hi" in n:
                            val = f"asuint((int)(((int64_t)({ae}) * (int64_t)({be})) >> 32))"
                        else:
                            val = f"asuint((int)({ae}) * (int)({be}))"
                    elif n in ("v_bfe_u32", "v_bfe_i32"):
                        a, b, c = (ve(x) for x in ins.srcs)
                        val = (f"(({a} >> ({b} & 31u)) & (0xFFFFFFFFu >> (31u - ({c} & 31u))))")
                        if n == "v_bfe_i32":
                            val = f"asuint((asint({val} << (31u - ({c} & 31u))) >> (31u - ({c} & 31u))))"
                    elif n == "v_bfi_b32":
                        a, b, m = (ve(x) for x in ins.srcs)
                        val = f"(({a} & {m}) | ({b} & ~{m}))"
                    elif n == "v_alignbit_b32":
                        a, b, sh = (ve(x) for x in ins.srcs)
                        sh = f"({sh} & 31u)"
                        val = (f"((({sh}) == 0u) ? ({b}) : "
                               f"((({b}) >> ({sh})) | (({a}) << (32u - ({sh})))))")
                    elif n in ("v_mad_u32_u24", "v_mad_i32_i24"):
                        a, b, c = (ve(x) for x in ins.srcs)
                        if n == "v_mad_i32_i24":
                            ae = f"((asint({a}) << 8) >> 8)"
                            be = f"((asint({b}) << 8) >> 8)"
                        else:
                            ae, be = f"({a} & 0xFFFFFFu)", f"({b} & 0xFFFFFFu)"
                        val = f"asuint((int)({ae}) * (int)({be}) + asint({c}))"
                    elif n in ("v_mul_hi_u32", "v_mul_lo_i32", "v_mul_hi_i32"):
                        a, b = (ve(x) for x in ins.srcs)
                        if n == "v_mul_hi_u32":
                            val = f"asuint((uint)(((uint64_t)({a}) * (uint64_t)({b})) >> 32))"
                        elif n == "v_mul_lo_i32":
                            val = f"asuint((int)({a}) * (int)({b}))"
                        else:
                            val = f"asuint((int)(((int64_t)(asint({a})) * (int64_t)(asint({b}))) >> 32))"
                    elif n == "v_add3_u32":
                        a, b, c = (ve(x) for x in ins.srcs)
                        val = f"({a} + {b} + {c})"
                    elif n == "v_lshl_or_b32":
                        a, b, c = (ve(x) for x in ins.srcs)
                        val = f"(({a} << ({b} & 31u)) | {c})"
                    elif n == "v_and_or_b32":
                        a, b, c = (ve(x) for x in ins.srcs)
                        val = f"(({a} & {b}) | {c})"
                    elif n == "v_or3_b32":
                        a, b, c = (ve(x) for x in ins.srcs)
                        val = f"({a} | {b} | {c})"
                    elif n == "v_xad_u32":
                        a, b, c = (ve(x) for x in ins.srcs)
                        val = f"(({a} ^ {b}) + {c})"
                    elif n in ("v_sub_nc_i32", "v_add_nc_i32"):
                        a, b = (ve(x) for x in ins.srcs)
                        val = (f"asuint(asint({a}) - asint({b}))" if n == "v_sub_nc_i32"
                               else f"asuint(asint({a}) + asint({b}))")
                    elif n in ("v_sub_f32_e64",):
                        a, b = ins.srcs[:2]
                        val = _fout(f"{_fexpr(a,0,e,prov,ftz)} - {_fexpr(b,1,e,prov,ftz)}", e, ftz)
                    elif n in ("v_cvt_f32_u32_e32", "v_cvt_f32_u32_e64"):
                        a = ins.srcs[0]
                        if e.get("abs") or e.get("neg"):
                            raise Refused("integer-to-float conversion with abs/neg")
                        val = _fout(f"(float)({_bits(a, prov)})", e, ftz)
                    elif n in ("v_cvt_f32_i32_e32", "v_cvt_f32_i32_e64"):
                        a = ins.srcs[0]
                        if e.get("abs") or e.get("neg"):
                            raise Refused("integer-to-float conversion with abs/neg")
                        val = _fout(f"(float)asint({_bits(a, prov)})", e, ftz)
                    elif n == "v_cvt_u32_f32_e32":
                        a = ins.srcs[0]
                        if e.get("omod") or e.get("clamp"):
                            raise Refused("float-to-integer conversion with omod/clamp")
                        val = f"((uint)({_fexpr(a, 0, e, prov, ftz)}))"
                    elif n == "v_cvt_i32_f32_e32":
                        a = ins.srcs[0]
                        if e.get("omod") or e.get("clamp"):
                            raise Refused("float-to-integer conversion with omod/clamp")
                        val = f"asuint((int)({_fexpr(a, 0, e, prov, ftz)}))"
                    elif n in ("v_lshlrev_b32_e32", "v_lshrrev_b32_e32", "v_ashrrev_i32_e32"):
                        a, b = ins.srcs
                        ae = ve(a)
                        be = ve(b)
                        if n == "v_lshlrev_b32_e32":
                            val = f"({be} << ({ae} & 31u))"
                        elif n == "v_lshrrev_b32_e32":
                            val = f"({be} >> ({ae} & 31u))"
                        else:
                            val = f"asuint(asint({be}) >> ({ae} & 31u))"
                    elif n in ("v_and_b32_e32", "v_or_b32_e32", "v_xor_b32_e32", "v_xnor_b32_e32"):
                        a, b = ins.srcs
                        ae = ve(a)
                        be = ve(b)
                        if n == "v_xnor_b32_e32":
                            val = f"~({ae} ^ {be})"
                        else:
                            op = {"v_and_b32_e32": "&", "v_or_b32_e32": "|",
                                  "v_xor_b32_e32": "^"}[n]
                            val = f"({ae} {op} {be})"
                    elif n in ("v_sub_nc_u32_e32", "v_subrev_nc_u32_e32", "v_subrev_nc_u32_e64"):
                        a, b = ins.srcs
                        ae = ve(a)
                        be = ve(b)
                        val = f"({ae} - {be})" if n == "v_sub_nc_u32_e32" else f"({be} - {ae})"
                    elif n == "v_fmac_f32_e32":
                        a, b = ins.srcs[:2]
                        ae, be = _fexpr(a, 0, e, prov, ftz), _fexpr(b, 1, e, prov, ftz)
                        val = _fout(f"mad({ae}, {be}, asfloat(v{d}))", e, ftz)
                    elif n == "v_fma_f32":
                        a, b, c = ins.srcs
                        ae = _fexpr(a, 0, e, prov, ftz)
                        be = _fexpr(b, 1, e, prov, ftz)
                        ce = _fexpr(c, 2, e, prov, ftz)
                        val = _fout(f"mad({ae}, {be}, {ce})", e, ftz)
                    elif n == "v_fma_mix_f32":
                        a, b, c = ins.srcs

                        def _mix(o, i):
                            bits = ve(o)
                            sel = (e["opsel"] >> i) & 1
                            hi = (e["opsel_hi"] >> i) & 1
                            if hi:
                                x = f"asfloat(_ftzb({bits}))" if ftz else f"asfloat({bits})"
                                nb = (e["neg"] >> i) & 1
                            else:
                                x = f"f16tof32(({bits} >> {16 * sel}u) & 0xFFFFu)"
                                nb = ((e["neg"] >> i) & 1) if sel == 0 \
                                    else ((e["neg_hi"] >> i) & 1)
                            return f"-({x})" if nb else x
                        val = _fout(f"mad({_mix(a, 0)}, {_mix(b, 1)}, {_mix(c, 2)})", e, ftz)
                    elif n == "v_add_lshl_u32":
                        a, b, c = ins.srcs
                        ae = ve(a)
                        be = ve(b)
                        ce = ve(c)
                        val = f"asuint(({ae} + {be}) << ({ce} & 31u))"
                    elif n == "v_subrev_f32_e32":
                        a, b = ins.srcs
                        ae, be = _fexpr(a, 0, e, prov, ftz), _fexpr(b, 1, e, prov, ftz)
                        val = _fout(f"{be} - {ae}", e, ftz)
                    elif n == "v_cndmask_b32_e32":
                        a, b = ins.srcs
                        ae = ve(a)
                        be = ve(b)
                        val = f"(((vcc >> lane) & 1u) != 0u ? ({ae}) : ({be}))"
                    elif n == "v_cndmask_b32_e64":
                        a, b, m = ins.srcs
                        if m.kind == "vgpr":
                            raise Refused("v_cndmask with a VGPR mask is not modelled")
                        me = _s_expr(m, prov)
                        if _nomods(e):
                            ae = ve(a)
                            be = ve(b)
                            val = f"(((({me}) >> lane) & 1u) != 0u ? ({ae}) : ({be}))"
                        else:
                            if e.get("opsel"):
                                raise Refused("v_cndmask opsel not modelled")
                            ae = _fexpr(a, 0, e, prov, ftz)
                            be = _fexpr(b, 1, e, prov, ftz)
                            val = _fout(
                                f"(((({me}) >> lane) & 1u) != 0u ? ({ae}) : ({be}))",
                                e, ftz)
                    elif n == "v_mul_legacy_f32_e32":
                        a, b = ins.srcs
                        ae = _modbits(_bits(a, prov), 0, e)
                        be = _modbits(_bits(b, prov), 1, e)
                        val = (f"(((({ae}) & 0x7fffffffu) == 0u) || "
                               f"((({be}) & 0x7fffffffu) == 0u) "
                               f"? 0u : {_fout(f'asfloat({ae}) * asfloat({be})', e, ftz)})")
                    elif n in ("v_min_f32_e32", "v_max_f32_e32"):
                        a, b = ins.srcs
                        ae, be = _fexpr(a, 0, e, prov, ftz), _fexpr(b, 1, e, prov, ftz)
                        fn = "min" if n.startswith("v_min") else "max"
                        val = _fout(f"{fn}({ae}, {be})", e, ftz)
                    elif n in ("v_min_i32_e32", "v_max_i32_e32",
                               "v_min_u32_e32", "v_max_u32_e32"):
                        a, b = ins.srcs
                        ae = ve(a)
                        be = ve(b)
                        fn = "min" if n.startswith("v_min") else "max"
                        if "_i32" in n:
                            val = f"asuint({fn}(asint({ae}), asint({be})))"
                        else:
                            val = f"{fn}({ae}, {be})"
                    elif n in ("v_min3_f32", "v_max3_f32", "v_med3_f32",
                               "v_min3_i32", "v_max3_i32", "v_med3_i32",
                               "v_min3_u32", "v_max3_u32", "v_med3_u32"):
                        a, b, c = ins.srcs[:3]
                        if "_f32" in n:
                            ae, be, ce = (_fexpr(x, i, e, prov, ftz)
                                          for i, x in enumerate((a, b, c)))
                        elif "_i32" in n:
                            ae, be, ce = (f"asint({ve(x)})" for x in (a, b, c))
                        else:
                            ae, be, ce = (ve(x) for x in (a, b, c))
                        if "_f32" in n:
                            expr = (f"min(min({ae}, {be}), {ce})" if "min3" in n else
                                    f"max(max({ae}, {be}), {ce})" if "max3" in n else
                                    f"min(max(min({ae}, {be}), {ce}), max({ae}, {be}))")
                            val = _fout(expr, e, ftz)
                        else:
                            expr = (f"min(min({ae}, {be}), {ce})" if "min3" in n else
                                    f"max(max({ae}, {be}), {ce})" if "max3" in n else
                                    f"min(max(min({ae}, {be}), {ce}), max({ae}, {be}))")
                            val = f"asuint({expr})"
                    elif n == "v_bcnt_u32_b32":
                        a, b = ins.srcs[:2]
                        val = f"asuint(countbits({ve(a)})) + {ve(b)}"
                    elif n in ("v_mbcnt_lo_u32_b32", "v_mbcnt_hi_u32_b32"):
                        a, b = ins.srcs[:2]
                        if n == "v_mbcnt_lo_u32_b32":
                            expr = (f"(asuint(countbits({ve(a)} & ((1u << lane) - 1u))) + {ve(b)})")
                        else:
                            expr = ve(b)
                        val = expr
                    elif n in ("v_lshlrev_b32_e64", "v_lshrrev_b32_e64", "v_ashrrev_i32_e64"):
                        a, b = ins.srcs[:2]
                        ae, be = ve(a), ve(b)
                        if n == "v_lshlrev_b32_e64":
                            val = f"({be} << ({ae} & 31u))"
                        elif n == "v_lshrrev_b32_e64":
                            val = f"({be} >> ({ae} & 31u))"
                        else:
                            val = f"asuint(asint({be}) >> ({ae} & 31u))"
                    elif n in ("v_min_f32_e64", "v_max_f32_e64"):
                        a, b = ins.srcs[:2]
                        fn = "min" if n.startswith("v_min") else "max"
                        val = _fout(f"{fn}({_fexpr(a,0,e,prov,ftz)}, {_fexpr(b,1,e,prov,ftz)})", e, ftz)
                    elif n in ("v_min_i32_e64", "v_max_i32_e64",
                               "v_min_u32_e64", "v_max_u32_e64"):
                        a, b = ins.srcs[:2]
                        fn = "min" if n.startswith("v_min") else "max"
                        if "_i32" in n:
                            val = f"asuint({fn}(asint({ve(a)}), asint({ve(b)})))"
                        else:
                            val = f"{fn}({ve(a)}, {ve(b)})"
                    else:
                        raise Refused(f"wave path lacks {n}")
                    if e.get("sdwa_dst"):
                        sel_, unused_ = e["sdwa_dst"]
                        r16 = "true" if e.get("res16") else "false"
                        body.append(f"{indent}if (((exec >> lane) & 1u) != 0u) {{ uint _r = {val}; "
                                    f"v{d} = _sdwa_merge(v{d}, _r, {sel_}u, {unused_}u, {r16}); }}")
                    else:
                        body.append(f"{indent}if (((exec >> lane) & 1u) != 0u) v{d} = {val};")
                continue
            if ins.enc == "DS":
                va = f"(v{e['vaddr']}"
                if e.get("offset") and n not in ("ds_read2_b32", "ds_write2_b32",
                                                  "ds_write2st64_b32"):
                    va += f" + {e['offset']}u"
                va += ")"
                if n == "ds_swizzle_b32":
                    ctl = e["swizzle"]
                    if ctl["kind"] == "QUAD_PERM":
                        sel = ctl["sel"]
                        sl = (f"((lane & 0xFFFFFFFCu) + "
                              f"((lane & 3u) == 0u ? {sel[0]}u : (lane & 3u) == 1u ? "
                              f"{sel[1]}u : (lane & 3u) == 2u ? {sel[2]}u : {sel[3]}u))")
                    elif ctl["kind"] == "BROADCAST":
                        size = ctl["size"]
                        sl = f"((lane & 0x{0xFFFFFFFF ^ (size - 1):08x}u) + {ctl['index']}u)"
                    else:
                        sl = (f"((((lane & 0x{ctl['and']:02x}u) | "
                              f"0x{ctl['or']:02x}u) ^ 0x{ctl['xor']:02x}u) & 31u)")
                    vd = e["vdst"]
                    body.append(f"{indent}{{ uint _sl = {sl}; "
                                f"uint _sv = WaveReadLaneAt(v{e['vaddr']}, _sl);")
                    body.append(f"{indent}  if (((exec >> lane) & 1u) != 0u) "
                                f"v{vd} = (((exec >> _sl) & 1u) != 0u) ? _sv : 0u; }}")
                    body.append(f"{indent}// ds_swizzle pattern {ctl['text']} "
                                "(within 32-lane groups; no cross-wave op)")
                    continue
                body.append(f"{indent}if (((exec >> lane) & 1u) != 0u) {{")
                vd, d0 = e["vdst"], e["vdata0"]
                simple_read = {"ds_read_b32": 1, "ds_read_u8": 1, "ds_read_i8": 1,
                               "ds_read_u16": 1, "ds_read_i16": 1, "ds_read_b64": 2,
                               "ds_read_b96": 3, "ds_read_b128": 4}
                simple_write = {"ds_write_b32": 1, "ds_write_b8": 1, "ds_write_b16": 1,
                                "ds_write_b64": 2, "ds_write_b96": 3, "ds_write_b128": 4}
                if n in simple_read:
                    body.append(f"{indent}uint a = {va} >> 2;")
                    if n in ("ds_read_b32",):
                        body.append(f"{indent}v{vd} = LDS[a];")
                    elif n == "ds_read_u8":
                        body.append(f"{indent}v{vd} = LDS[a] & 0xFFu;")
                    elif n == "ds_read_i8":
                        body.append(f"{indent}v{vd} = asuint(asint(LDS[a] << 24) >> 24);")
                    elif n == "ds_read_u16":
                        body.append(f"{indent}v{vd} = LDS[a] & 0xFFFFu;")
                    elif n == "ds_read_i16":
                        body.append(f"{indent}v{vd} = asuint(asint(LDS[a] << 16) >> 16);")
                    else:
                        for k in range(simple_read[n]):
                            body.append(f"{indent}v{vd + k} = LDS[a + {k}];")
                elif n in ("ds_read2_b32", "ds_read2st64_b32"):
                    mul = 64 if "st64" in n else 4
                    body.append(f"{indent}uint a = {va};")
                    body.append(f"{indent}v{vd} = LDS[(a + {e['offset0']}u * {mul}u) >> 2];")
                    body.append(f"{indent}v{vd + 1} = LDS[(a + {e['offset1']}u * {mul}u) >> 2];")
                elif n in ("ds_write_b32", "ds_write_b64", "ds_write_b96", "ds_write_b128"):
                    cntw = simple_write[n]
                    body.append(f"{indent}uint a = {va} >> 2;")
                    for k in range(cntw):
                        body.append(f"{indent}LDS[a + {k}] = v{d0 + k};")
                elif n == "ds_write_b8":
                    body.append(f"{indent}{{ uint a = {va}; uint sh = (a & 3u) * 8u;")
                    body.append(f"{indent}  LDS[a >> 2] = (LDS[a >> 2] & ~(0xFFu << sh)) | ((v{d0} & 0xFFu) << sh); }}")
                elif n == "ds_write_b16":
                    body.append(f"{indent}{{ uint a = {va}; uint sh = (a & 2u) * 8u;")
                    body.append(f"{indent}  LDS[a >> 2] = (LDS[a >> 2] & ~(0xFFFFu << sh)) | ((v{d0} & 0xFFFFu) << sh); }}")
                elif n in ("ds_write2_b32", "ds_write2st64_b32"):
                    mul = 256 if "st64" in n else 4
                    body.append(f"{indent}LDS[({va} + {e['offset0']}u * {mul}u) >> 2] = v{d0};")
                    body.append(f"{indent}LDS[({va} + {e['offset1']}u * {mul}u) >> 2] = v{e['vdata1']};")
                elif n == "ds_add_u32":
                    body.append(f"{indent}InterlockedAdd(LDS[{va} >> 2], v{d0});")
                elif n in ("ds_add_u32", "ds_sub_u32", "ds_and_b32", "ds_or_b32", "ds_xor_b32",
                           "ds_min_u32", "ds_max_u32", "ds_min_i32", "ds_max_i32"):
                    body.append(f"{indent}{{ uint a = {va} >> 2; uint x = v{d0};")
                    op = {"ds_add_u32": "LDS[a] + x", "ds_sub_u32": "LDS[a] - x",
                          "ds_and_b32": "LDS[a] & x", "ds_or_b32": "LDS[a] | x",
                          "ds_xor_b32": "LDS[a] ^ x",
                          "ds_min_u32": "min(LDS[a], x)", "ds_max_u32": "max(LDS[a], x)",
                          "ds_min_i32": "asuint(min(asint(LDS[a]), asint(x)))",
                          "ds_max_i32": "asuint(max(asint(LDS[a]), asint(x)))"}[n]
                    body.append(f"{indent}  LDS[a] = {op}; }}")
                else:
                    raise Refused(f"wave path lacks DS {n}")
                body.append(f"{indent}}}")
                continue

            if ins.enc == "MUBUF":
                ps = [prov.get(e["srsrc"] + k) for k in range(4)]
                if not all(p and p[0] == "bufdesc" for p in ps) or len({p[1] for p in ps}) != 1:
                    raise Refused(f"+0x{ins.offset:04x}: buffer base s[{e['srsrc']}:{e['srsrc']+3}] "
                                  "is not one whole V# fetch")
                res = res_by_key.get(ps[0][1])
                if res is None:
                    raise Refused(f"V# at user s{ps[0][1][0]}+{ps[0][1][1]:#x} has no mapped resource")
                if e["idxen"]:
                    if buf_stride is None:
                        raise Refused(f"+0x{ins.offset:04x}: indexed buffer access needs a "
                                      "declared stride (synthetic test binding)")
                    off = f"({e['offset']}u + {buf_stride}u * v{e['vaddr']}"
                else:
                    off = f"({e['offset']}u"
                if e.get("soffset") is not None:
                    off += f" + s{e['soffset']}"
                elif e["offen"]:
                    off += f" + v{e['vaddr']}"
                off += ")"
                vd, cnt = e["vdata"], e["count"]
                # D3D ByteAddressBuffer needs 4-byte-aligned 32-bit accesses. AMD
                # MUBUF allows a byte-granular address, so a dword/x2/x3/x4 access
                # whose alignment cannot be proven is refused rather than mapped
                # to an undefined (aligned-down) D3D access.
                word = not ins.name.endswith(("byte", "ubyte", "sbyte", "short",
                                              "ushort", "sshort"))
                if word:
                    aligned = e["offset"] % 4 == 0
                    if e.get("soffset") is not None:
                        aligned = aligned and salm.get(e["soffset"], 0) >= 2
                    if e["idxen"]:
                        aligned = aligned and buf_stride % 4 == 0
                    if e["offen"]:
                        aligned = aligned and valm.get(e["vaddr"], 0) >= 2
                    if not aligned:
                        raise Refused(f"+0x{ins.offset:04x}: dword buffer access offset "
                                      "alignment cannot be proven (D3D ByteAddressBuffer "
                                      "requires 4-byte alignment)")
                body.append(f"{indent}if (((exec >> lane) & 1u) != 0u) {{ uint o = {off};")
                if ins.name.startswith("buffer_load"):
                    if cnt == 1:
                        body.append(f"{indent}  uint x = {res['name']}.Load(o & ~3u);")
                        if ins.name.endswith("ubyte"):
                            body.append(f"{indent}  v{vd} = (x >> (((o & 3u) * 8u))) & 0xFFu;")
                        elif ins.name.endswith("sbyte"):
                            body.append(f"{indent}  v{vd} = asuint(asint((x >> ((o & 3u) * 8u)) << 24) >> 24);")
                        elif ins.name.endswith("ushort"):
                            body.append(f"{indent}  v{vd} = (x >> (((o & 3u) * 8u))) & 0xFFFFu;")
                        elif ins.name.endswith("sshort"):
                            body.append(f"{indent}  v{vd} = asuint(asint((x >> ((o & 3u) * 8u)) << 16) >> 16);")
                        else:
                            body.append(f"{indent}  v{vd} = {res['name']}.Load(o);")
                    elif cnt == 2:
                        body.append(f"{indent}  uint2 x = {res['name']}.Load2(o);")
                        body.append(f"{indent}  v{vd} = x.x; v{vd + 1} = x.y;")
                    elif cnt == 3:
                        body.append(f"{indent}  uint3 x = {res['name']}.Load3(o);")
                        body.append(f"{indent}  v{vd} = x.x; v{vd + 1} = x.y; v{vd + 2} = x.z;")
                    else:
                        body.append(f"{indent}  uint4 x = {res['name']}.Load4(o);")
                        body.append(f"{indent}  v{vd} = x.x; v{vd + 1} = x.y; v{vd + 2} = x.z; v{vd + 3} = x.w;")
                else:
                    if res["role"] != "uav":
                        raise Refused(f"+0x{ins.offset:04x}: buffer_store against an SRV binding")
                    if ins.name == "buffer_store_byte":
                        body.append(f"{indent}  uint sh = (o & 3u) * 8u;")
                        body.append(f"{indent}  uint x = {res['name']}.Load(o & ~3u);")
                        body.append(f"{indent}  x = (x & ~(0xFFu << sh)) | ((v{vd} & 0xFFu) << sh);")
                        body.append(f"{indent}  {res['name']}.Store(o & ~3u, x);")
                    elif ins.name == "buffer_store_short":
                        body.append(f"{indent}  uint sh = (o & 2u) * 8u;")
                        body.append(f"{indent}  uint x = {res['name']}.Load(o & ~3u);")
                        body.append(f"{indent}  x = (x & ~(0xFFFFu << sh)) | ((v{vd} & 0xFFFFu) << sh);")
                        body.append(f"{indent}  {res['name']}.Store(o & ~3u, x);")
                    elif cnt == 1:
                        body.append(f"{indent}  {res['name']}.Store(o, v{vd});")
                    elif cnt == 2:
                        body.append(f"{indent}  {res['name']}.Store2(o, uint2(v{vd}, v{vd + 1}));")
                    elif cnt == 3:
                        body.append(f"{indent}  {res['name']}.Store3(o, uint3(v{vd}, v{vd + 1}, v{vd + 2}));")
                    else:
                        body.append(f"{indent}  {res['name']}.Store4(o, uint4(v{vd}, v{vd + 1}, v{vd + 2}, v{vd + 3}));")
                    stores.append(ins)
                body.append(f"{indent}}}")
                continue

            if ins.enc == "MTBUF":
                ps = [prov.get(e["srsrc"] + k) for k in range(4)]
                if not all(p and p[0] == "bufdesc" for p in ps) or len({p[1] for p in ps}) != 1:
                    raise Refused(f"+0x{ins.offset:04x}: buffer base s[{e['srsrc']}:"
                                  f"{e['srsrc']+3}] is not one whole V# fetch")
                res = res_by_key.get(ps[0][1])
                if res is None:
                    raise Refused(f"V# at user s{ps[0][1][0]}+{ps[0][1][1]:#x} has no "
                                  "mapped resource")
                fmt = e["format"]
                name, kind, widths, bits = gfx10.info(fmt)
                if not widths:
                    raise Refused(f"+0x{ins.offset:04x}: MTBUF format {fmt} is INVALID")
                if e["idxen"]:
                    if buf_stride is None:
                        raise Refused(f"+0x{ins.offset:04x}: indexed typed buffer access "
                                      "needs a declared stride (synthetic test binding)")
                    off = f"({e['offset']}u + {buf_stride}u * v{e['vaddr']}"
                else:
                    off = f"({e['offset']}u"
                if e.get("soffset") is not None:
                    off += f" + s{e['soffset']}"
                elif e["offen"]:
                    off += f" + v{e['vaddr']}"
                off += ")"
                vd, cnt = e["vdata"], e["count"]
                nwords = gfx10.element_dwords(fmt)
                body.append(f"{indent}if (((exec >> lane) & 1u) != 0u) {{ uint o = {off};")
                if ins.name.startswith("tbuffer_load"):
                    body.append(f"{indent}  uint a = o & ~3u; uint sh = (o & 3u) * 8u;")
                    for k in range(nwords + 1):
                        body.append(f"{indent}  uint w{k} = {res['name']}.Load(a + {4*k}u);")
                    for k in range(nwords):
                        nxtw = f"w{k+1}"
                        body.append(f"{indent}  uint e{k} = (sh == 0u) ? w{k} : "
                                    f"((w{k} >> sh) | ({nxtw} << (32u - sh)));")
                    words = [f"e{k}" for k in range(nwords)]
                    comps = [_fmt_component(fmt, words, j) for j in range(4)]
                    body.append(f"{indent}  uint dsel = 0x{res.get('dst_sel', 0xFAC):03x}u;")
                    for j in range(cnt):
                        body.append(f"{indent}  uint sel{j} = (dsel >> {3*j}u) & 7u;")
                        body.append(f"{indent}  v{vd + j} = (sel{j} == 0u) ? 0u : "
                                    f"(sel{j} == 1u) ? 0x3F800000u : "
                                    f"(sel{j} == 4u) ? ({comps[0]}) : "
                                    f"(sel{j} == 5u) ? ({comps[1]}) : "
                                    f"(sel{j} == 6u) ? ({comps[2]}) : "
                                    f"(sel{j} == 7u) ? ({comps[3]}) : 0u;")
                else:
                    if res["role"] != "uav":
                        raise Refused(f"+0x{ins.offset:04x}: tbuffer_store against an SRV binding")
                    if bits % 32:
                        raise Refused(f"+0x{ins.offset:04x}: MTBUF store format {name} is "
                                      "not a whole number of dwords")
                    cexpr = [f"v{vd + j}" for j in range(4)]
                    ewords = _fmt_encode(fmt, cexpr)
                    for k, w in enumerate(ewords):
                        body.append(f"{indent}  {res['name']}.Store(o + {4*k}u, {w});")
                    stores.append(ins)
                body.append(f"{indent}}}")
                continue

            if ins.enc == "MIMG":
                ps = [prov.get(e["srsrc"] + k) for k in range(8)]
                if not all(p and p[0] == "desc" for p in ps) or len({p[1] for p in ps}) != 1 \
                        or [p[2] for p in ps] != [ps[0][2] + 4 * k for k in range(8)]:
                    raise Refused(f"+0x{ins.offset:04x}: image descriptor s[{e['srsrc']}:{e['srsrc']+7}] "
                                  "is not one whole 8-dword fetch")
                key = ps[0][1]
                res = res_by_key.get(key)
                if res is None:
                    raise Refused(f"descriptor at user s{key[0]}+{key[1]:#x} has no mapped resource")
                view = res.get("view", "float")
                if e["dim"] == 0:
                    ax, ay = f"v{e['addrs'][0]}", "0u"
                elif e["nsa"]:
                    ax, ay = f"v{e['addrs'][0]}", f"v{e['addrs'][1]}"
                elif e.get("a16"):
                    body.append(f"{indent}uint _p = v{e['addrs'][0]};")
                    ax, ay = "(_p & 0xFFFFu)", "(_p >> 16u)"
                else:
                    a0 = e["addrs"][0]
                    ax, ay = f"v{a0}", f"v{a0 + 1}"
                slice_expr = None
                if e["dim"] == 5:
                    slice_expr = (f"v{e['addrs'][2]}" if e["nsa"]
                                  else f"v{e['addrs'][0] + 2}")
                addr = (f"uint3({ax}, {ay}, {slice_expr})" if slice_expr is not None
                        else f"uint2({ax}, {ay})")
                comps = [k for k in range(4) if (e["dmask"] >> k) & 1]
                vd = e["vdata"]
                if n in ("image_sample", "image_sample_l", "image_sample_lz"):
                    if view != "float":
                        raise Refused(f"+0x{ins.offset:04x}: sampling through a {view} "
                                      "image view is not modelled")
                    if res["role"] != "srv":
                        raise Refused(f"+0x{ins.offset:04x}: sampling from a {res['role']} "
                                      "descriptor is not modelled")
                    sres = res_by_key.get(e.get("sampler_key"))
                    if sres is None:
                        raise Refused(f"+0x{ins.offset:04x}: sample has no mapped sampler")
                    if e["dim"] == 5:
                        uv = (f"float3(asfloat({ax}), asfloat({ay}), "
                              f"(float)asuint({slice_expr}))")
                    else:
                        uv = f"float2(asfloat({ax}), asfloat({ay}))"
                    if n == "image_sample_l":
                        lod_reg = (f"v{e['addrs'][3 if e['dim'] == 5 else 2]}" if e["nsa"]
                                   else f"v{e['addrs'][0] + (3 if e['dim'] == 5 else 2)}")
                        lod = f"asfloat({lod_reg})"
                        sample = f"{res['name']}.SampleLevel({sres['name']}, {uv}, {lod})"
                    elif n == "image_sample":
                        sample = f"{res['name']}.Sample({sres['name']}, {uv})"
                    else:
                        sample = f"{res['name']}.SampleLevel({sres['name']}, {uv}, 0.0)"
                    body.append(f"{indent}if (((exec >> lane) & 1u) != 0u) {{")
                    body.append(f"{indent}  float4 t = {sample};")
                    for j, c in enumerate(comps):
                        body.append(f"{indent}  v{vd + j} = asuint(t.{'xyzw'[c]});")
                    body.append(f"{indent}}}")
                    image_ops.append(ins)
                    continue
                if n in ("image_sample_c", "image_sample_c_lz"):
                    if view != "float":
                        raise Refused(f"+0x{ins.offset:04x}: comparison sampling through a "
                                      f"{view} image view is not modelled")
                    if res["role"] != "srv":
                        raise Refused(f"+0x{ins.offset:04x}: comparison sampling from a "
                                      f"{res['role']} descriptor is not modelled")
                    sres = res_by_key.get(e.get("sampler_key"))
                    if sres is None or not (sres.get("sampler") or {}).get("comparison"):
                        raise Refused(f"+0x{ins.offset:04x}: {n} needs a comparison sampler; "
                                      "the bound S# is not a comparison descriptor")
                    if e["dim"] == 5:
                        uv = (f"float3(asfloat({ax}), asfloat({ay}), "
                              f"(float)asuint({slice_expr}))")
                    else:
                        uv = f"float2(asfloat({ax}), asfloat({ay}))"
                    cidx = 2 + (1 if e["dim"] == 5 else 0)
                    cref_reg = (f"v{e['addrs'][cidx]}" if e["nsa"]
                                else f"v{e['addrs'][0] + cidx}")
                    cref = f"asfloat({cref_reg})"
                    if n == "image_sample_c_lz":
                        sample = (f"{res['name']}.SampleCmpLevelZero({sres['name']}, "
                                  f"{uv}, {cref})")
                    else:
                        sample = f"{res['name']}.SampleCmp({sres['name']}, {uv}, {cref})"
                    body.append(f"{indent}if (((exec >> lane) & 1u) != 0u) {{")
                    body.append(f"{indent}  float4 t = {sample};")
                    for j, c in enumerate(comps):
                        body.append(f"{indent}  v{vd + j} = asuint(t.{'xyzw'[c]});")
                    body.append(f"{indent}}}")
                    image_ops.append(ins)
                    continue
                if n == "image_gather4_lz":
                    # DECLARED APPROXIMATION: four explicit texel fetches at the
                    # rounded base LOD (level 0) with EDGE CLAMP.  Exact for a
                    # CLAMP sampler on a single-mip resource; wrap/mirror at the
                    # border is NOT reproduced.
                    if res["role"] != "srv":
                        raise Refused(f"+0x{ins.offset:04x}: gather from a {res['role']} "
                                      "descriptor is not modelled")
                    sres = res_by_key.get(e.get("sampler_key"))
                    if sres is None:
                        raise Refused(f"+0x{ins.offset:04x}: gather has no mapped sampler")
                    ch = comps[0]
                    cname = "xyzw"[ch]
                    body.append(f"{indent}// DECLARED APPROXIMATION: 2x2 gather via four texel fetches")
                    body.append(f"{indent}// at mip 0 with EDGE CLAMP. Exact for CLAMP on a single-mip")
                    body.append(f"{indent}// resource; wrap/mirror at the border is NOT reproduced.")
                    body.append(f"{indent}if (((exec >> lane) & 1u) != 0u) {{")
                    body.append(f"{indent}  uint tw, th; {res['name']}.GetDimensions(tw, th);")
                    body.append(f"{indent}  float2 f = float2(asfloat({ax}), asfloat({ay})) "
                                f"* float2((float)tw, (float)th) - 0.5f;")
                    body.append(f"{indent}  int2 b = int2(floor(f));")
                    body.append(f"{indent}  int2 hi = int2((int)tw - 1, (int)th - 1);")
                    body.append(f"{indent}  int2 p00 = clamp(b, int2(0, 0), hi);")
                    body.append(f"{indent}  int2 p10 = clamp(b + int2(1, 0), int2(0, 0), hi);")
                    body.append(f"{indent}  int2 p01 = clamp(b + int2(0, 1), int2(0, 0), hi);")
                    body.append(f"{indent}  int2 p11 = clamp(b + int2(1, 1), int2(0, 0), hi);")
                    if view == "float":
                        fetch = (f"{res['name']}.Load(int3(P.x, P.y, 0)).{cname}")
                        conv = "asuint"
                    elif view == "uint":
                        fetch = (f"{res['name']}.Load(int3(P.x, P.y, 0)).{cname}")
                        conv = None
                    elif view == "sint":
                        fetch = (f"{res['name']}.Load(int3(P.x, P.y, 0)).{cname}")
                        conv = "asuint"
                    else:
                        raise Refused(f"gather through a {view} image view is not modelled")
                    # Gather order: (x0,y1) (x1,y1) (x1,y0) (x0,y0).
                    for j, p in enumerate(("p01", "p11", "p10", "p00")):
                        expr = fetch.replace("P", p)
                        if conv:
                            expr = f"{conv}({expr})"
                        body.append(f"{indent}  v{vd + j} = {expr};")
                    body.append(f"{indent}}}")
                    image_ops.append(ins)
                    continue
                if n == "image_load":
                    if n == "image_load" and res["role"] == "uav":
                        # A UAV load can observe earlier stores in the wave. The shipped
                        # code orders those with s_waitcnt_vscnt (wave-scoped). HLSL has
                        # no wave barrier, so a one-wave group uses a device barrier; an
                        # SRV load is read-only and needs no ordering.
                        if tg[0] * tg[1] * tg[2] > 32:
                            raise Refused("UAV image_load in a multi-wave group: no HLSL wave barrier")
                        body.append(f"{indent}DeviceMemoryBarrierWithGroupSync();")
                    if e.get("d16"):
                        fmtcode = int(res.get("image_format", 0))
                        kind = gfx10.info(fmtcode)[1] if fmtcode else "FLOAT"
                        typ = {"float": "float4", "half": "float4",
                               "uint": "uint4", "sint": "int4"}.get(view)
                        if typ is None:
                            raise Refused(f"image_load d16 through a {view} view is not modelled")
                        body.append(f"{indent}if (((exec >> lane) & 1u) != 0u) {{")
                        body.append(f"{indent}  {typ} t = {res['name']}.Load(int3({ax}, {ay}, 0));")
                        names = "xyzw"
                        for p in range(0, len(comps), 2):
                            def h(c):
                                e2 = f"t.{names[c]}"
                                return f"({e2} & 0xFFFFu)" if kind in ("UINT", "SINT") \
                                    else f"(f32tof16({e2}) & 0xFFFFu)"
                            lo = h(comps[p])
                            hi = h(comps[p + 1]) if p + 1 < len(comps) else "0u"
                            body.append(f"{indent}  v{vd + p // 2} = {lo} | ({hi} << 16u);")
                        body.append(f"{indent}}}")
                        image_ops.append(ins)
                        continue
                    body.append(f"{indent}if (((exec >> lane) & 1u) != 0u) {{")
                    typ = {"float": "float4", "uint": "uint4", "sint": "int4"}.get(view)
                    if typ is None:
                        raise Refused(f"image_load through a {view} view is not modelled")
                    if res["role"] == "srv":
                        coord = (f"int4({ax}, {ay}, {slice_expr}, 0)" if slice_expr is not None
                                 else (f"int2({ax}, 0)" if e["dim"] == 0
                                       else f"int3({ax}, {ay}, 0)"))
                        body.append(f"{indent}  {typ} t = {res['name']}.Load({coord});")
                    else:
                        body.append(f"{indent}  {typ} t = {res['name']}[{addr}];")
                    for j, c in enumerate(comps):
                        if view == "float":
                            body.append(f"{indent}  v{vd + j} = asuint(t.{'xyzw'[c]});")
                        elif view == "sint":
                            body.append(f"{indent}  v{vd + j} = asuint(t.{'xyzw'[c]});")
                        else:
                            body.append(f"{indent}  v{vd + j} = t.{'xyzw'[c]};")
                    body.append(f"{indent}}}")
                    image_ops.append(ins)
                elif n == "image_store":
                    if res["role"] != "uav":
                        raise Refused("image_store against an SRV binding")
                    if e.get("d16"):
                        raise Refused(f"+0x{ins.offset:04x}: image_store d16 needs a 16-bit "
                                      "resource model")
                    body.append(f"{indent}if (((exec >> lane) & 1u) != 0u) {{")
                    for j, c in enumerate(comps):
                        if view == "float":
                            rhs = f"asfloat(v{vd + j})"
                        elif view == "sint":
                            rhs = f"asint(v{vd + j})"
                        elif view == "uint":
                            rhs = f"v{vd + j}"
                        else:
                            raise Refused(f"image_store through a {view} view is not modelled")
                        body.append(f"{indent}  {res['name']}[{addr}].{'xyzw'[c]} = {rhs};")
                    body.append(f"{indent}}}")
                    stores.append(ins)
                    image_ops.append(ins)
                else:
                    raise Refused(f"wave path lacks {n}")
                continue
            if ins.enc == "VINTRP":
                raise Refused(
                    f"{n}: fragment interpolation needs the parameter-cache words "
                    "(P10/P20/P0) for its attribute, which this path does not model")
            raise Refused(f"wave path lacks {ins.enc} {n}")

        last = block[-1]
        nxt = last.offset + last.size
        if last.name == "s_endpgm":
            body.append(f"{indent}return;")
        elif last.name == "s_branch":
            body.append(f"{indent}pc = {last.offset + last.size + 4 * last.extra['simm16']:#x}u; break;")
        elif last.name.startswith("s_cbranch"):
            tgt = last.offset + last.size + 4 * last.extra["simm16"]
            cond = {"s_cbranch_scc0": "!scc", "s_cbranch_scc1": "scc",
                    "s_cbranch_vccz": "vcc == 0u", "s_cbranch_vccnz": "vcc != 0u",
                    "s_cbranch_execz": "exec == 0u", "s_cbranch_execnz": "exec != 0u"}[last.name]
            body.append(f"{indent}pc = ({cond}) ? {tgt:#x}u : {nxt:#x}u; break;")
        elif nxt in by_off:
            body.append(f"{indent}pc = {nxt:#x}u; break;")
        else:
            body.append(f"{indent}return;")

    if not image_ops and any(i.name in ("image_load", "image_store") for i in insts):
        raise Refused("wave path has image instructions but no image_load/image_store was emitted")
    if not loads and any(i.enc == "SMEM" for i in insts):
        raise Refused("wave path needs a descriptor fetch")

    init = []
    for start in range(0, smax + 1, 12):
        names = ", ".join(f"s{i} = 0u" for i in range(start, min(start + 12, smax + 1)))
        init.append(f"    uint {names};")
    for start in range(0, vmax + 1, 12):
        names = ", ".join(f"v{i} = 0u" for i in range(start, min(start + 12, vmax + 1)))
        init.append(f"    uint {names};")
    for axis, comp in enumerate("xyz"):
        r = abi.tgid_sgpr(axis)
        if r is not None:
            init.append(f"    s{r} = gid.{comp};")
    for k in range(abi.tidig_comp_cnt + 1):
        init.append(f"    v{k} = tid.{'xyz'[k]};")
    init += [
        "    uint lane = WaveGetLaneIndex();",
        "    uint exec = WaveActiveBallot(true).x;",
        "    uint vcc = 0u;",
        "    bool scc = false;",
        "    uint pc = 0u;",
        "    [loop]",
        "    while (true)",
        "    {",
        "        switch (pc)",
        "        {",
    ]
    res_decl = _resource_declarations(resources)
    hdr = [
        f"// Translated from {meta['name']} ({meta['payload_offset']}, sha256 {meta['code_sha256'][:16]})",
        f"// by tools/shader-translate/translate.py. RDNA2 wave32 -> HLSL wave model.",
        f"// RSRC2 {meta['fssm_rsrc2']}: user_sgprs={abi.user_sgprs} tgid={abi.tgid} "
        f"tidig_comp_cnt={abi.tidig_comp_cnt}",
    ] + res_decl + HLSL_FTZ_HELPERS + (
        ([f"// LDS: {lds_bytes} bytes from FSSM (one dword per entry).",
          f"groupshared uint LDS[{lds_bytes // 4}];"] if lds_bytes is not None else
         ["// LDS: 64 KiB workgroup shared memory (one dword per entry).",
          "groupshared uint LDS[16384];"]) if any(i.enc == "DS" for i in insts) else []
    ) + (
        ["uint _class_f32(uint b) {",
         "    uint e = (b >> 23) & 255u, f = b & 0x7fffffu; bool n = (b >> 31) != 0u;",
         "    if (e == 255u) return f != 0u ? ((f & 0x400000u) != 0u ? 2u : 1u) : (n ? 4u : 512u);",
         "    if (e == 0u) return f != 0u ? (n ? 16u : 128u) : (n ? 32u : 64u);",
         "    return n ? 8u : 256u;",
         "}"]
        if any(i.name == "v_cmp_class_f32_e64" for i in insts) else []
    ) + (
        [TRIG_MARKER,
         "float _vice_trig_turns(float turns, bool cosine) {",
         "    uint magnitude = asuint(turns) & 0x7fffffffu;",
         "    if (magnitude > 0x43800000u) return asfloat(0x7fc00000u);",
         "    if (!cosine && magnitude == 0u) return turns;",
         "    int q = (int)round(turns * 4.0f);",
         "    precise float x = (turns - (float)q * 0.25f) * asfloat(0x40c90fdbu);",
         "    precise float z = x * x;",
         "    precise float s = x * (1.0f + z * (-0.16666666666666667f + z * (0.008333333333333333f + z * (-0.0001984126984126984f + z * 0.0000027557319223985893f))));",
         "    precise float c = 1.0f + z * (-0.5f + z * (0.041666666666666664f + z * (-0.001388888888888889f + z * (0.0000248015873015873f - z * 0.0000002755731922398589f))));",
         "    uint phase = (asuint(q) + (cosine ? 1u : 0u)) & 3u;",
         "    return phase == 0u ? s : (phase == 1u ? c : (phase == 2u ? -s : -c));",
         "}"]
        if any(i.name in TRIG_OPS for i in insts) else []
    ) + (
        ["float _vice_log2_e64(float x) {",
         "    uint u = asuint(x), mag = u & 0x7fffffffu;",
         "    if (mag == 0u) return asfloat(0xff800000u);",
         "    if ((u >> 31) != 0u || mag > 0x7f800000u) return asfloat(0x7fc00000u);",
         "    if (mag == 0x7f800000u) return x;",
         "    int e = int(mag >> 23) - 127;",
         "    uint f = mag & 0x007fffffu;",
         "    if (e == -127) {",
         "        int leading = int(firstbithigh(f));",
         "        e = leading - 149;",
         "        f = (f << (23 - leading)) & 0x007fffffu;",
         "    }",
         "    // Reduce mantissa around 1, then use the odd atanh series.",
         "    float m = asfloat(0x3f800000u | f);",
         "    if (m > asfloat(0x3fb504f3u)) { m *= 0.5f; ++e; }",
         "    precise float t = (m - 1.0f) / (m + 1.0f);",
         "    precise float t2 = t * t;",
         "    precise float p = 1.0f + t2 * (0.33333333333333333f + t2 * (0.2f + t2 * (0.14285714285714286f + t2 * (0.11111111111111111f + t2 * 0.09090909090909091f))));",
         "    precise float result = (t * 2.8853900817779268f) * p + float(e);",
         "    return result;",
         "}"]
        if any(i.name == "v_log_f32_e64" for i in insts) else []
    ) + [
        "// EXEC is emulated: one HLSL thread per lane, [WaveSize(32)]. VALU writes are",
        "// guarded by the lane's EXEC bit; comparisons use WaveActiveBallot.",
        "",
        f"[numthreads({tg[0]}, {tg[1]}, {tg[2]})]",
        "[WaveSize(32)]",
        "void main(uint3 gid : SV_GroupID, uint3 tid : SV_GroupThreadID)",
        "{",
    ]
    tail = ["        }", "    }", "}", ""]
    return "\n".join(hdr + init + body + tail), insts, resources, loads


def _translate_program(meta, code, abi, uav=None, space=None, buf_stride=None, *, approx_trig=False):
    insts = rdna2.decode(code, approx_trig=approx_trig)
    require_checked_lds(insts)
    resources = map_resources(meta, insts, abi)
    if uses_wave(insts):
        return translate_wave(meta, code, abi, insts, resources, uav, space, buf_stride)
    uavres = _select_uav(resources, uav, space)
    tg = meta["psv0_thread_group"]
    # provenance of every SGPR: ('user', i) | ('tgid', axis) | ('val',) | ('desc', user_reg, byte)
    prov = {i: ("user", i) for i in range(abi.user_sgprs)}
    for axis in range(3):
        r = abi.tgid_sgpr(axis)
        if r is not None:
            prov[r] = ("tgid", axis)
    loads = []
    body = []
    vmax = abi.tidig_comp_cnt

    def s_expr(o):
        if o.kind == "sgpr":
            p = prov.get(o.value)
            if p is None:
                raise Refused(f"read of undefined s{o.value}")
            if p[0] in ("desc", "user"):
                raise Refused(f"s{o.value} ({p[0]}) used as a value; descriptor/pointer arithmetic not modelled")
            return f"s{o.value}"
        if o.kind == "vgpr":
            return f"v{o.value}"
        return f"0x{o.value:08x}u"

    for ins in insts:
        line = f"    // +0x{ins.offset:04x}  {ins.text()}"
        n = ins.name
        if ins.enc == "SOPP":
            body.append(line + "   (no-op on the host)")
            continue
        if n == "s_mov_b32":
            d, src = ins.dst[1], ins.srcs[0]
            if src.kind == "sgpr" and prov.get(src.value, ("x",))[0] in ("user", "desc", "bufdesc"):
                prov[d] = prov[src.value]
                body.append(line + "   (pointer/descriptor copy, tracked statically)")
            elif src.kind == "sgpr" and prov.get(src.value, ("x",))[0] == "const":
                prov[d] = prov[src.value]
                body.append(line)
                body.append(f"    s{d} = {s_expr(src)};")
            else:
                if src.kind in ("const", "literal"):
                    prov[d] = ("const", src.value)
                else:
                    prov[d] = ("val",)
                body.append(line)
                body.append(f"    s{d} = {s_expr(src)};")
            continue
        if ins.enc == "SMEM":
            sb = ins.extra["sbase"]
            lo, hi = prov.get(sb), prov.get(sb + 1)
            if not (lo and lo[0] == "user" and hi == ("const", 0)):
                raise Refused(f"+0x{ins.offset:04x}: load base s[{sb}:{sb+1}] is {lo},{hi}, "
                              "not a 32-bit user-data pointer")
            delta = 0
            if ins.extra.get("soffset") is not None:
                sp = prov.get(ins.extra["soffset"])
                if not (sp and sp[0] == "const"):
                    raise Refused(f"+0x{ins.offset:04x}: dynamic soffset "
                                  f"s{ins.extra['soffset']} cannot be mapped statically")
                delta = int(sp[1]) & 0xFFFFFFFF
            key = (lo[1], ins.extra["imm"] + delta)
            for k in range(ins.dst[2]):
                prov[ins.dst[1] + k] = ("desc", key, ins.extra["imm"] + delta + 4 * k)
            loads.append((lo[1], ins.extra["imm"] + delta, ins.dst[2]))
            body.append(line + f"   (descriptor fetch from user s{lo[1]} "
                               f"+{ins.extra['imm'] + delta}, bound statically)")
            continue
        if n == "v_mov_b32_e32":
            d = ins.dst[1]
            vmax = max(vmax, d)
            body.append(line)
            body.append(f"    v{d} = {s_expr(ins.srcs[0])};")
            continue
        if n == "v_lshl_add_u32":
            d = ins.dst[1]
            vmax = max(vmax, d)
            a, b, c = (s_expr(x) for x in ins.srcs)
            body.append(line)
            body.append(f"    v{d} = ({a} << ({b} & 31u)) + {c};")
            continue
        if n == "image_store":
            e = ins.extra
            ps = [prov.get(e["srsrc"] + k) for k in range(8)]
            if not all(p and p[0] == "desc" for p in ps) or len({p[1] for p in ps}) != 1 \
                    or [p[2] for p in ps] != [ps[0][2] + 4 * k for k in range(8)]:
                raise Refused(f"+0x{ins.offset:04x}: image descriptor s[{e['srsrc']}:{e['srsrc']+7}] "
                              "is not one whole 8-dword fetch")
            if e["nsa"] or e["dmask"] != 0xF:
                raise Refused(f"+0x{ins.offset:04x}: straight-line path needs non-NSA dmask 0xf")
            vd, va = e["vdata"], e["addrs"][0]
            vmax = max(vmax, vd + 3, va + 1)
            body.append(line)
            body.append(f"    {uavres['name']}[uint2(v{va}, v{va+1})] = float4(asfloat(v{vd}), "
                        f"asfloat(v{vd+1}), asfloat(v{vd+2}), asfloat(v{vd+3}));")
            continue
        raise Refused(f"no HLSL rule for {n}")

    sdecl = sorted(r for r, p in prov.items() if p[0] in ("tgid", "val", "const"))
    init = []
    for axis, comp in enumerate("xyz"):
        r = abi.tgid_sgpr(axis)
        if r is not None:
            init.append(f"    uint s{r} = gid.{comp};   // TGID_{comp.upper()} (RSRC2 user_sgpr={abi.user_sgprs})")
    tgid_regs = {abi.tgid_sgpr(a) for a in range(3)}
    for r in sdecl:
        if r not in tgid_regs:
            init.append(f"    uint s{r} = 0u;")
    for k in range(vmax + 1):
        src = f"tid.{'xyz'[k]}" if k <= abi.tidig_comp_cnt else "0u"
        init.append(f"    uint v{k} = {src};")
    hdr = [
        f"// Translated from {meta['name']} ({meta['payload_offset']}, sha256 {meta['code_sha256'][:16]})",
        f"// by tools/shader-translate/translate.py. RDNA2 wave32 -> HLSL, one lane per HLSL thread.",
        f"// RSRC2 {meta['fssm_rsrc2']}: user_sgprs={abi.user_sgprs} tgid={abi.tgid} "
        f"tidig_comp_cnt={abi.tidig_comp_cnt}",
        f"// Binding: descriptor at user s{loads[0][0]}+{loads[0][1]} -> PSV0 "
        f"u{uavres['reg']} space{uavres['space']} (Texture2D UAV).",
        f"// View type float4 assumes a float/unorm/snorm image format (the format lives in the",
        f"// runtime T# descriptor, which the title builds; not visible in the shader).",
        f"RWTexture2D<float4> {uavres['name']} : register(u{uavres['reg']}, space{uavres['space']});",
        "",
        f"[numthreads({tg[0]}, {tg[1]}, {tg[2]})]",
        "void main(uint3 gid : SV_GroupID, uint3 tid : SV_GroupThreadID)",
        "{",
    ]
    return "\n".join(hdr + init + body + ["}", ""]), insts, resources, loads


def _translate_strict(meta, code, abi, uav=None, space=None, buf_stride=None):
    return _translate_program(meta, code, abi, uav, space, buf_stride)


def _skeleton(meta, err, listing):
    """Coverage-only output: compilable no-op body plus the shipped listing.

    This is explicitly unverified. It exists so the census can distinguish
    "strictly translated" from "known but not modelled yet"; nothing here
    claims to reproduce the shipped program's behaviour.
    """
    tg = meta.get("psv0_thread_group") or [1, 1, 1]
    lines = [
        f"// LENIENT UNVERIFIED: strict translator refused: {err}",
        "// Body is a no-op skeleton; the shipped instructions are listed below.",
        "#error LENIENT UNVERIFIED placeholder: this is not a translation and cannot run",
        "",
    ]
    for off, hx, text in listing:
        lines.append(f"// +0x{off:04x}  {hx}  {text}")
    lines += [
        f"[numthreads({tg[0]}, {tg[1]}, {tg[2]})]",
        "void main(uint3 gid : SV_GroupID, uint3 tid : SV_GroupThreadID)",
        "{",
        "    // no modelled instructions",
        "}",
        "",
    ]
    insts = [rdna2.Inst(off, len(hx) // 2, "UNK", 0, text, extra={"placeholder": True})
             for off, hx, text in listing]
    return "\n".join(lines), insts, [], []


def _permissive_skeleton(meta, insts, err, resources=()):
    """Structurally valid, labelled HLSL module for a fully decodable program.

    This is a separate tier from the strict translation and from the LENIENT
    placeholder.  It exists so a decodable program with an unproven semantic
    gate still produces a labelled, machine-readable artifact that a compiler
    can *parse and validate* (a syntax/ABI shape check), not execute.

    It carries the permissive marker and the ``gate=permissive-v1`` /
    ``mode=permissive`` proof, makes no semantic-equivalence claim, and is
    still refused by ``translate.py verify``, ``d3d12_run``, the PSO
    preflight and the strict census.  A validated module is an UNVERIFIED
    stub, never a strict admission or a runnable translation.
    """
    tg = [max(1, int(x)) for x in (meta.get("psv0_thread_group") or [1, 1, 1])[:3]]
    while len(tg) < 3:
        tg.append(1)
    lines = [
        PERMISSIVE_MARKER,
        f"// PERMISSIVE UNVERIFIED (gate {PERMISSIVE_GATE}, mode {PERMISSIVE_MODE})",
        f"// strict semantic gate unproven: {err}",
        "// This module is NOT a translation and makes NO semantic-equivalence claim.",
        "// It is a labelled structural stub: it is emitted only so the artifact can be",
        "// parsed and validated for syntax/ABI shape. It must never be executed, run,",
        "// or counted as a strict admission. translate.py verify, d3d12_run, the PSO",
        "// preflight and the strict census all refuse this gate/mode/marker.",
    ]
    if resources:
        lines += [
            "// The resource declarations below are emitted ONLY where descriptor",
            "// provenance was proven; the stub body deliberately does not use them.",
        ]
        lines += _resource_declarations(resources)
    else:
        lines.append("// No resource binding is declared: descriptor mapping was not proven.")
    lines += [
        "",
        f"[numthreads({tg[0]}, {tg[1]}, {tg[2]})]",
        "void main(uint3 gid : SV_GroupID, uint3 tid : SV_GroupThreadID)",
        "{",
        "    // STUB BODY: does not reproduce the shipped program.",
    ]
    for ins in insts:
        lines.append(f"    // +0x{ins.offset:04x}  {ins.text()}")
    lines += [
        "    // end stub; no semantic equivalence is claimed",
        "}",
        "",
    ]
    return "\n".join(lines), insts, list(resources), []


def translate_permissive(meta, code, abi, err, *, approx_trig=False):
    """Emit the permissive module, but only for a fully decodable program.

    A program that does not decode end-to-end is not a permissive admission;
    the decoder's ``Unsupported`` propagates so the caller still refuses.
    Resource declarations are included only when ``map_resources`` proves the
    descriptor provenance; otherwise none are emitted.
    """
    insts = rdna2.decode(code, approx_trig=approx_trig)
    try:
        resources = map_resources(meta, insts, abi)
    except Exception:
        resources = []
    return _permissive_skeleton(meta, insts, err, resources)


def translate(meta, code, abi, uav=None, space=None, lenient=False, listing=None,
              buf_stride=None, *, approx_trig=False, permissive=False):
    try:
        return _translate_program(meta, code, abi, uav, space, buf_stride, approx_trig=approx_trig)
    except (rdna2.Unsupported, Refused) as e:
        if permissive:
            return translate_permissive(meta, code, abi, e, approx_trig=approx_trig)
        if not lenient or listing is None:
            raise
        return _skeleton(meta, e, listing)


def cmd_translate(a):
    outdir = Path(a.outdir)
    meta, code, abi = _load(outdir)
    if getattr(a, "image_view", None):
        meta["image_view"] = a.image_view
        (outdir / "meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")
    for stale in ("refused.txt", "permissive.json", "permissive-validation.json"):
        p = outdir / stale
        if p.exists():
            p.unlink()
    reason = None
    try:
        hlsl, insts, resources, _ = translate(meta, code, abi, a.uav, a.space,
                                              buf_stride=a.buf_stride,
                                              permissive=getattr(a, "permissive", False),
                                              approx_trig=getattr(a, "allow_approx_trig", False))
    except (rdna2.Unsupported, Refused) as e:
        print(f"REFUSED: {e}")
        (outdir / "refused.txt").write_text(str(e) + "\n", encoding="utf-8")
        return 3
    if PERMISSIVE_MARKER in hlsl:
        mode = PERMISSIVE_MODE
        reason = next((ln.split("unproven: ", 1)[1] for ln in hlsl.splitlines()
                       if "strict semantic gate unproven: " in ln), None)
    else:
        mode = TRIG_MODE if any(i.name in TRIG_OPS for i in insts) else "strict"
    (outdir / "out.hlsl").write_text(hlsl, encoding="utf-8")
    (outdir / "branch.txt").write_text(
        "permissive\n" if mode == PERMISSIVE_MODE else
        ("wave\n" if "[WaveSize(32)]" in hlsl else "straight\n"), encoding="utf-8")
    (outdir / "translation.json").write_text(
        json.dumps(proof_record(meta, mode, hlsl, reason), indent=2) + "\n", encoding="utf-8")
    (outdir / "disasm.txt").write_text(
        "\n".join(f"{i.offset:06x}  {code[i.offset:i.offset+i.size].hex():24}  {i.text()}" for i in insts) + "\n",
        encoding="utf-8")
    if mode == PERMISSIVE_MODE:
        # No runnable binding is claimed for a permissive module.  Resource
        # declarations may still appear in the HLSL when provenance was proven,
        # but no resources.json/binding.txt is written, so the PSO preflight
        # and the runner cannot consume it.
        (outdir / "permissive.json").write_text(json.dumps({
            "gate": PERMISSIVE_GATE, "mode": PERMISSIVE_MODE, "unverified": True,
            "reason": reason, "decoded_instructions": len(insts),
            "semantic_equivalence": False,
            "declared_resources": [
                {"name": r["name"], "role": r["role"], "cls": r["cls"],
                 "reg": r["reg"], "space": r["space"], "kind": r["kind"]}
                for r in resources],
        }, indent=2) + "\n", encoding="utf-8")
        print(hlsl)
        return 0
    out_uav = _select_uav(resources)
    (outdir / "binding.txt").write_text(f"{out_uav['reg']} {out_uav['space']}\n", encoding="utf-8")
    samplers = [r for r in resources if r["role"] == "sampler"]
    if samplers:
        s = samplers[0]
        sd = s["sampler"]
        (outdir / "sampler.json").write_text(json.dumps({
            "name": s["name"], "register": s["reg"], "space": s["space"],
            "values": [f"0x{v:08x}" for v in sd["values"]],
            "min_lod": sd["min_lod"], "max_lod": sd["max_lod"],
            "lod_bias": sd["lod_bias"], "filters": sd["filters"],
            "address": sd["address"], "d3d_filter": sd["d3d_filter"],
            "clamp": sd["clamp"],
        }, indent=2) + "\n", encoding="utf-8")
    (outdir / "resources.json").write_text(json.dumps([
        {"name": r["name"], "role": r["role"], "cls": r["cls"], "reg": r["reg"],
         "space": r["space"], "kind": r["kind"],
         "synthetic": bool(r.get("synthetic")),
         **({"view": r.get("view", "float")} if r["cls"] == "texture" else {}),
         **({"sampler": r["sampler"]} if r["role"] == "sampler" else {})}
        for r in resources], indent=1) + "\n",
        encoding="utf-8")
    print(hlsl)
    return 0


# ------------------------------------------------------------------ reference
def cmd_reference(a):
    outdir = Path(a.outdir)
    meta, code, abi = _load(outdir)
    # Use the translator's descriptor provenance instead of assuming user s4.
    # It also proves the program is within the modelled subset.
    _, insts, resources, loads = translate(meta, code, abi, buf_stride=a.buf_stride)
    w, h = (int(x) for x in a.tex.split("x"))
    dx, dy, dz = (int(x) for x in a.dispatch.split(","))
    tg = meta["psv0_thread_group"]
    uavres = _select_uav(resources)
    # One interpreter-local descriptor table per pointer register (tables live
    # in the low 4 GiB, as the shipped code requires). Record k sits at imm.
    # SRV images get the deterministic source pattern; UAV images start sentinel.
    mem, user, next_table = {}, [0] * abi.user_sgprs, 0x1000
    BUF_BYTES = 4096
    # Constant-buffer blob: dword i = i + 1. Must match d3d12_run.cpp.
    cb_base = 0x400000
    if getattr(a, "cbv_file", None):
        blob = Path(a.cbv_file).read_bytes()
        if len(blob) != 4096:
            raise Refused(f"--cbv-file is {len(blob)} bytes, expected 4096")
        for i in range(1024):
            mem[cb_base + 4 * i] = struct.unpack_from("<I", blob, 4 * i)[0]
    else:
        for i in range(1024):
            mem[cb_base + 4 * i] = (0x3F800000 + i) if a.cbv_float else (i + 1)
    roles = {r["key"]: r for r in resources}
    bases, images = {}, {}
    for i, r in enumerate(resources):
        if r["role"] == "cbv":
            bases[r["key"]] = cb_base
            continue
        base = 0x100000 + 0x100000 * i
        bases[r["key"]] = base
        if r["cls"] == "buffer":
            # Byte-addressed buffer: dword i = i + 1, same as the runner.
            for k in range(BUF_BYTES // 4):
                mem[base + 4 * k] = k + 1
        else:
            v = r.get("view", "float")
            fmt = int(r.get("image_format", 0))
            images[base] = (rdna2.Image.pattern(w, 1 if r.get("image_dim") == 0 else h,
                                                fmt=fmt, view=v) if r["role"] == "srv"
                            else rdna2.Image.filled(w, h, SENTINEL, fmt=fmt, view=v))
    for reg, imm, count in loads:
        key = (reg, imm)
        if key not in bases:
            raise Refused(f"descriptor at user s{reg}+{imm:#x} was not mapped")
        if not user[reg]:
            user[reg] = next_table
            next_table += 0x1000
        r = roles[key]
        if r["role"] == "cbv":
            desc = [cb_base, 0, 4096, 0]
        elif r["cls"] == "buffer":
            stride = a.buf_stride or 4
            desc = [bases[key], (stride & 0x3FFF) << 16, BUF_BYTES // 4 - 1, 0xFAC, 0, 0, 0, 0]
        else:
            desc = [bases[key], w, h, 0, 0, 0, 0, 0]
        for k in range(min(count, len(desc))):
            mem[user[reg] + imm + 4 * k] = desc[k]
    if uses_wave(insts):
        sf = ({"point": 0, "linear": 1}[a.sampler_filter]
              if getattr(a, "sampler_filter", None) else None)
        nthreads = tg[0] * tg[1] * tg[2]
        lds_bytes = checked_lds_bytes(meta, insts)
        for gz in range(dz):
            for gy in range(dy):
                for gx in range(dx):
                    shared = {}
                    waves = []
                    for start in range(0, nthreads, 32):
                        tids = []
                        for linear in range(start, min(start + 32, nthreads)):
                            tids.append((linear % tg[0], (linear // tg[0]) % tg[1],
                                         linear // (tg[0] * tg[1])))
                        interp = rdna2.WaveInterpreter(insts, abi, mem, images, user, shared,
                                                       sampler_filter=sf, lds_bytes=lds_bytes)
                        waves.append(interp.run_wave_steps((gx, gy, gz), tids))
                    finished = object()
                    while waves:
                        barriers = [next(wave, finished) for wave in waves]
                        if all(barrier is finished for barrier in barriers):
                            break
                        if any(barrier is finished for barrier in barriers) or len(set(barriers)) != 1:
                            raise Refused("workgroup waves did not converge at the same barrier")
    else:
        interp = rdna2.Interpreter(insts, abi, mem, images, user)
        for gz in range(dz):
            for gy in range(dy):
                for gx in range(dx):
                    for tz in range(tg[2]):
                        for ty in range(tg[1]):
                            for tx in range(tg[0]):
                                interp.run_lane((gx, gy, gz), (tx, ty, tz))
    if uavres["cls"] == "buffer":
        base = bases[uavres["key"]]
        blob = b"".join(struct.pack("<I", mem.get(base + 4 * i, 0))
                        for i in range(BUF_BYTES // 4))
        Path(a.out).write_bytes(blob)
        changed = sum(1 for i in range(BUF_BYTES // 4)
                      if mem.get(base + 4 * i, 0) != i + 1)
        print(f"reference buffer: {BUF_BYTES} bytes, dispatch {dx},{dy},{dz} x numthreads {tg}, "
              f"dwords changed={changed}, sha256={hashlib.sha256(blob).hexdigest()[:16]}")
        return
    img = images[bases[uavres["key"]]]
    blob = b"".join(struct.pack("<4I", *img.texels[y][x]) for y in range(h) for x in range(w))
    Path(a.out).write_bytes(blob)
    changed = sum(img.texels[y][x] != SENTINEL for y in range(h) for x in range(w))
    print(f"reference: {w}x{h}, dispatch {dx},{dy},{dz} x numthreads {tg}, texels written={changed}, "
          f"sha256={hashlib.sha256(blob).hexdigest()[:16]}")


# --------------------------------------------------------------- permissive validate
def find_dxc(explicit=None):
    """Locate ``dxc``: explicit path, ``$DXC``, PATH, then the SDK/VS layouts."""
    if explicit:
        p = Path(explicit)
        return p if p.is_file() else None
    env = os.environ.get("DXC")
    if env and Path(env).is_file():
        return Path(env)
    found = shutil.which("dxc") or shutil.which("dxc.exe")
    if found:
        return Path(found)
    patterns = (
        "C:/Program Files (x86)/Windows Kits/*/bin/*/x64/dxc.exe",
        "C:/Program Files (x86)/Windows Kits/*/Redist/D3D/x64/dxc.exe",
        "C:/Program Files/Microsoft Visual Studio/*/*/VC/Tools/dxc/*/dxc.exe",
    )
    for pattern in patterns:
        hits = sorted(glob.glob(pattern))
        if hits:
            return Path(hits[-1])
    return None


def structural_validate(hlsl):
    """Lightweight syntax/shape check used when DXC is unavailable.

    This is not a compiler.  It only proves the artifact is a labelled
    permissive module with a valid thread group, a ``main`` entry point and
    balanced braces, and that no ``#error``/placeholder text remains.
    """
    problems = []
    if PERMISSIVE_MARKER not in hlsl.splitlines():
        problems.append("missing permissive marker")
    if "#error" in hlsl:
        problems.append("contains #error")
    if "LENIENT" in hlsl:
        problems.append("contains LENIENT placeholder text")
    match = re.search(r"(?m)^\[numthreads\((\d+),\s*(\d+),\s*(\d+)\)\]$", hlsl)
    if not match:
        problems.append("missing or malformed [numthreads(x, y, z)]")
    else:
        dims = [int(x) for x in match.groups()]
        if any(d < 1 for d in dims) or dims[0] * dims[1] * dims[2] > 1024:
            problems.append(f"invalid numthreads dimensions {dims}")
    if not re.search(r"(?m)^void main\s*\(", hlsl):
        problems.append("missing void main(...) entry point")
    if hlsl.count("{") != hlsl.count("}"):
        problems.append("unbalanced braces")
    return (not problems), ("structural checks passed" if not problems
                            else "; ".join(problems))


def validate_permissive(hlsl, proof, dxc_path=None, *, profile="cs_6_0"):
    """Validate a permissive module and return a separate pass/fail record.

    The record never claims semantic equivalence or a strict admission.  DXC
    is used when available; otherwise the structural validator records its
    exact reason.  The caller writes the record separately from
    ``translation.json``.
    """
    record = {
        "gate": proof.get("gate"),
        "mode": proof.get("mode"),
        "validated": False,
        "tool": None,
        "tool_path": None,
        "profile": profile,
        "detail": None,
        "semantic_equivalence": False,
        "strict_admission": False,
        "unverified": True,
    }
    ok, detail = structural_validate(hlsl)
    if not ok:
        record["tool"] = "structural"
        record["detail"] = detail
        return record
    dxc = find_dxc(dxc_path)
    if dxc is None:
        record["tool"] = "structural"
        record["validated"] = True
        record["detail"] = "dxc not found; " + detail
        return record
    record["tool"] = "dxc"
    record["tool_path"] = str(dxc)
    with tempfile.TemporaryDirectory(prefix="vice-permissive-") as td:
        src = Path(td) / "out.hlsl"
        cso = Path(td) / "out.cso"
        src.write_text(hlsl, encoding="utf-8")
        try:
            proc = subprocess.run(
                [str(dxc), "-nologo", "-T", profile, "-E", "main",
                 "-Fo", str(cso), str(src)],
                capture_output=True, text=True, encoding="utf-8",
                errors="replace", timeout=120)
        except (OSError, subprocess.SubprocessError) as exc:
            record["detail"] = f"dxc invocation failed: {exc}"
            return record
        output = (proc.stdout + proc.stderr).strip().splitlines()
        if proc.returncode == 0 and cso.is_file() and cso.stat().st_size > 0:
            record["validated"] = True
            record["detail"] = "dxc exit 0"
        else:
            tail = output[-1] if output else f"exit {proc.returncode}"
            record["detail"] = f"dxc exit {proc.returncode}: {tail}"
    return record


def cmd_validate(a):
    d = Path(a.outdir)
    try:
        hlsl = (d / "out.hlsl").read_text(encoding="utf-8")
        proof = json.loads((d / "translation.json").read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        print(f"REFUSED: cannot read validation inputs: {exc}")
        return 3
    if not isinstance(proof, dict):
        print("REFUSED: translation.json is not a proof object")
        return 3
    if not (proof.get("gate") == PERMISSIVE_GATE
            and proof.get("mode") == PERMISSIVE_MODE
            and PERMISSIVE_MARKER in hlsl.splitlines()):
        print("REFUSED: not a permissive UNVERIFIED artifact; "
              "strict artifacts are checked by 'verify'")
        return 3
    record = validate_permissive(hlsl, proof, getattr(a, "dxc", None))
    record.update({
        "program": proof.get("program"),
        "payload_offset": proof.get("payload_offset"),
        "code_sha256": proof.get("code_sha256"),
        "hlsl_sha256": hashlib.sha256(hlsl.encode("utf-8")).hexdigest(),
    })
    (d / "permissive-validation.json").write_text(
        json.dumps(record, indent=2) + "\n", encoding="utf-8")
    print(f"permissive validation: {'pass' if record['validated'] else 'fail'} "
          f"({record['tool']}: {record['detail']})")
    return 0 if record["validated"] else 1


def cmd_verify(a):
    d = Path(a.outdir)
    try:
        hlsl = (d / "out.hlsl").read_text(encoding="utf-8")
        proof = json.loads((d / "translation.json").read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        print(f"REFUSED: cannot read translation inputs: {exc}")
        return 3
    if not isinstance(proof, dict):
        print("REFUSED: translation.json is not a proof object")
        return 3
    experimental = proof.get('gate') == TRIG_GATE and proof.get('mode') == TRIG_MODE
    permissive = (proof.get('gate') == PERMISSIVE_GATE or proof.get('mode') == PERMISSIVE_MODE
                  or PERMISSIVE_MARKER in hlsl.splitlines()
                  or "PERMISSIVE UNVERIFIED" in hlsl)
    problems = []
    if permissive:
        problems.append("translation.json/out.hlsl is a permissive UNVERIFIED artifact, "
                        "not a strict translation")
    if "LENIENT UNVERIFIED" in hlsl or "placeholder" in hlsl.lower():
        problems.append("out.hlsl is a placeholder")
    if not strict_proof_ok(proof) and not (getattr(a, 'allow_approx_trig', False) and experimental):
        problems.append("translation.json is not a strict proof")
    if hashlib.sha256(hlsl.encode("utf-8")).hexdigest() != proof.get("hlsl_sha256"):
        problems.append("hlsl_sha256 does not match out.hlsl")
    if (TRIG_MARKER in hlsl.splitlines()) != experimental:
        problems.append('experimental trig marker does not match proof')
    if problems:
        print("REFUSED: " + "; ".join(problems))
        return 3
    native = []
    try:
        code = (d / "code.bin").read_bytes()
    except OSError:
        native.append("code.bin is required for native verification")
    else:
        if hashlib.sha256(code).hexdigest() != proof.get("code_sha256"):
            native.append("code_sha256 does not match code.bin")
        else:
            try:
                insts = rdna2.decode(code, approx_trig=experimental)
                require_checked_lds(insts)
                if any(i.name in BOUNDED_LDS_OPS for i in insts):
                    fssm = (d / "fssm.bin").read_bytes()
                    rsrc2 = struct.unpack_from("<I", fssm, rdna2.FSSM_RSRC2_OFFSET)[0]
                    size = checked_lds_bytes({"fssm_rsrc2": f"{rsrc2:#x}"}, insts)
                    if f"groupshared uint LDS[{size // 4}];" not in hlsl.splitlines():
                        native.append("HLSL LDS allocation differs from FSSM")
                if experimental and not any(i.name in TRIG_OPS for i in insts):
                    native.append('experimental trig proof has no supported trig instruction')
            except (rdna2.Unsupported, Refused, OSError, struct.error) as exc:
                native.append(str(exc))
    if native:
        print("REFUSED: " + "; ".join(native))
        return 3
    if experimental:
        print(f"experimental-trig-v1 gate ok: {proof.get('program')} ({proof.get('payload_offset')})")
    else:
        print(f"strict gate ok: {proof.get('program')} ({proof.get('payload_offset')})")
    return 0


def cmd_compare_ulp(a):
    e, g = Path(a.expected).read_bytes(), Path(a.gpu).read_bytes()
    if len(e) != len(g):
        print(f"MISMATCH: size {len(e)} vs {len(g)}")
        return 1
    def ord_key(bits):
        return bits if bits < 0x80000000 else 0x80000000 - (bits - 0x80000000)
    bad, worst, over = 0, 0, 0
    for i in range(0, len(e), 4):
        eb = struct.unpack_from("<I", e, i)[0]
        gb = struct.unpack_from("<I", g, i)[0]
        d = abs(ord_key(eb) - ord_key(gb))
        worst = max(worst, d)
        if d > a.max_ulp:
            over += 1
        elif d != 0:
            bad += 1
    total = len(e) // 4
    if over:
        print(f"ULP MISMATCH: {over}/{total} dwords exceed {a.max_ulp} ULP (worst {worst})")
        return 1
    print(f"ULP MATCH: {total} dwords within {a.max_ulp} ULP "
          f"({bad} within tolerance, worst {worst})")
    return 0


def cmd_compare(a):
    e, g = Path(a.expected).read_bytes(), Path(a.gpu).read_bytes()
    if len(e) != len(g):
        print(f"MISMATCH: size {len(e)} vs {len(g)}")
        return 1
    w = a.width
    bad = []
    for i in range(0, len(e), 16):
        if e[i:i + 16] != g[i:i + 16]:
            bad.append(i // 16)
    he, hg = hashlib.sha256(e).hexdigest()[:16], hashlib.sha256(g).hexdigest()[:16]
    if bad:
        t = bad[0]
        print(f"MISMATCH: {len(bad)} texels differ; first at ({t % w},{t // w}) "
              f"expected {struct.unpack_from('<4f', e, t*16)} got {struct.unpack_from('<4f', g, t*16)}")
        return 1
    print(f"MATCH: {len(e)//16} texels bit-identical (expected {he} == gpu {hg})")
    return 0


# ------------------------------------------------------------------ sweep / mutate
def cmd_sweep(a):
    rows = []
    with open(a.programs, encoding="utf-8", newline="") as f:
        rows = [r for r in csv.DictReader(f, delimiter="\t") if r["profile"].startswith("cs_")]
    seen = set()
    first_block = Counter()
    decoded_ok = translated = 0
    total = 0
    with open(a.archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for r in rows:
            if r["code_sha256"] in seen:
                continue
            seen.add(r["code_sha256"])
            total += 1
            off = int(r["payload_offset"], 16)
            _, _, progs = load_program(data, off)
            p, fssm = progs[int(r["variant_index"])]
            try:
                rdna2.decode(p.code)
                decoded_ok += 1
            except rdna2.Unsupported as e:
                first_block[f"{e.enc} 0x{e.op:x}"] += 1
    rep = {"unique_compute_programs": total, "accepted_by_subset_decoder": decoded_ok,
           "first_unsupported_instruction_top25": first_block.most_common(25)}
    Path(a.out).write_text(json.dumps(rep, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(rep, indent=2))


def cmd_mutate(a):
    src, dst = Path(a.outdir), Path(a.newdir)
    dst.mkdir(parents=True, exist_ok=True)
    code = bytearray((src / "code.bin").read_bytes())
    off, new = int(a.offset, 16), bytes.fromhex(a.bytes)
    old = bytes(code[off:off + len(new)])
    code[off:off + len(new)] = new
    (dst / "code.bin").write_bytes(code)
    (dst / "fssm.bin").write_bytes((src / "fssm.bin").read_bytes())
    meta = json.loads((src / "meta.json").read_text(encoding="utf-8"))
    meta["mutation"] = {"offset": f"0x{off:x}", "old": old.hex(), "new": new.hex()}
    (dst / "meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")
    print(f"mutated +0x{off:x}: {old.hex()} -> {new.hex()}")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("extract"); p.add_argument("archive"); p.add_argument("offset"); p.add_argument("outdir")
    p = sub.add_parser("translate"); p.add_argument("outdir")
    p.add_argument("--uav", type=int); p.add_argument("--space", type=int, default=1)
    p.add_argument("--buf-stride", type=int, default=None,
                   help="synthetic element stride for indexed MUBUF loads")
    p.add_argument("--image-view", choices=("float", "uint", "sint"), default=None,
                   help="declared numeric class of the bound texture views "
                        "(proof contract; default float)")
    p.add_argument("--allow-approx-trig", action="store_true",
                   help="opt-in experimental approx sin/cos (VOP1 e32)")
    p.add_argument("--permissive", action="store_true",
                   help="on a strict semantic refusal, emit a labelled UNVERIFIED "
                        "permissive module for a fully decodable program "
                        "(never accepted by verify/runner/PSO/census)")
    p = sub.add_parser("reference"); p.add_argument("outdir"); p.add_argument("--tex", required=True)
    p.add_argument("--dispatch", required=True); p.add_argument("--out", required=True)
    p.add_argument("--buf-stride", type=int, default=None)
    p.add_argument("--cbv-float", action="store_true",
                   help="CBV dword i is float(1.0)+i bits (0x3F800000+i), not i+1")
    p.add_argument("--cbv-file", default=None,
                   help="4096-byte CBV blob shared with d3d12_run --cbv-file")
    p.add_argument("--sampler-filter", choices=("point", "linear"), default=None,
                   help="override the S# filter (control); default uses the shipped S#")
    p = sub.add_parser("compare"); p.add_argument("expected"); p.add_argument("gpu")
    p.add_argument("--width", type=int, required=True)
    p = sub.add_parser("verify"); p.add_argument("outdir")
    p.add_argument("--allow-approx-trig", action="store_true",
                   help="opt-in experimental approx sin/cos proof")
    p = sub.add_parser("validate"); p.add_argument("outdir")
    p.add_argument("--dxc", default=None,
                   help="path to dxc; default $DXC, PATH, then the Windows SDK")
    p = sub.add_parser("compare-ulp"); p.add_argument("expected"); p.add_argument("gpu")
    p.add_argument("--max-ulp", type=int, default=2)
    p = sub.add_parser("sweep"); p.add_argument("archive"); p.add_argument("programs"); p.add_argument("out")
    p = sub.add_parser("mutate"); p.add_argument("outdir"); p.add_argument("newdir")
    p.add_argument("offset"); p.add_argument("bytes")
    a = ap.parse_args()
    fn = {"extract": cmd_extract, "translate": cmd_translate, "reference": cmd_reference,
          "compare": cmd_compare, "verify": cmd_verify, "validate": cmd_validate,
          "compare-ulp": cmd_compare_ulp,
          "sweep": cmd_sweep, "mutate": cmd_mutate}[a.cmd]
    sys.exit(fn(a) or 0)


if __name__ == "__main__":
    main()
