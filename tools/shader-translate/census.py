"""Write the fourth-pass census (SDWA) with a corpus-wide BEFORE/AFTER table.

Inputs (all under extract/shader-translate):
  target-rank-before-recount.json  baseline first-refusal per program
  target-rank.json                 after first-refusal per program (current code)
  translator-coverage.json         after strict/placeholder + accepted programs
  census-before.json               baseline headline numbers

Outputs:
  census.json        current census (the file integration already reads)
  census-after.json  the same data plus the machine-readable AFTER table and the
                     per-program SDWA unlock records
"""
import json
import collections
from pathlib import Path

ROOT = Path(r".")
EX = ROOT / "extract" / "shader-translate"

before_rank = json.loads((EX / "target-rank-before-recount.json").read_text(encoding="utf-8"))
after_rank = json.loads((EX / "target-rank.json").read_text(encoding="utf-8"))
cov = json.loads((EX / "translator-coverage.json").read_text(encoding="utf-8"))
before_census = json.loads((EX / "census-before.json").read_text(encoding="utf-8"))

NEW_PROVEN = [
    ("ambient_map:CS_AmbientMapClassifyClear_02d008ad_Wrapped", "0xbe090b2", "MUBUF dwordx4 store, EXEC-guarded"),
    ("indirect_diffuse_lighting:CS_ClearScreenTilesArgs_b55b1ccf_Wrapped", "0xc2c164e", "offen VGPR store, alignment-proved"),
    ("subsurfacescatter:CS_SSSCopyHistory_50b8cc89_Wrapped", "0xf2ee09b", "SRV -> UAV texture copy"),
    ("subsurfacescatter:CS_SetMaterialTileIndirectArgs_75ea851a_Wrapped", "0xf2f8307", "buffer SRV -> buffer UAV"),
    ("tiled_lighting:CS_ResetMaterialTilesIndirectArgs_03af1b11_Wrapped", "0xf397d5b", "CBV + offen store, alignment-proved"),
    ("water_tessellation_surface_primitives:CS_ResetAllocators_d6221628_Wrapped", "0xf72109d", "MUBUF x4/x2 stores, EXEC mask"),
    ("water_underwater_mask:CS_CompressUnderwaterMask_279cfca5_Wrapped", "0xf6b31af", "SDWA VOPC + image_load/store + CBV + SRV + UAV"),
    ("water_underwater_mask:CS_CompressUnderwaterMaskSingleRender_279cfca5_Wrapped", "0xf6b3d54", "image_load/store + CBV + SRV + UAV (SDWA sibling)"),
    ("im:CS_Texture2DMipmap1_RGBA_0c205662_Wrapped", "0x10549e90", "2D image_sample_l, point S#, bilinear oracle control"),
    ("im:CS_Texture2DMipmap1_RGB_20ca6d48_Wrapped", "0x1054838e", "2D image_sample_l, point S#, RGB dmask"),
    ("im:CS_Texture2DMipmap1_R_d27fbc1a_Wrapped", "0x10544fb1", "2D image_sample_l, point S#, R dmask"),
    ("EntityMask:CS_EntityMask_DepthDownsample_7445c82e_Wrapped", "0xc1263a1", "2D image_sample_lz + CBV scale + UAV broadcast"),
    ("TAA_Utilities:CS_ComputeShadingChange_993d0211_Wrapped", "0xf3139a9", "2D image_sample_lz + rcp/FMA shading-change metric"),
    ("water_micro_geom_distance_texture:CS_ResetWorkingTexture_711a8afa_Wrapped", "0xf733740", "integer wrap + v_rcp_iflag division + UAV store (64-bit HLSL fix)"),
    # Sixth pass (breadth): gather4_lz (edge-clamp approximation), a16 store,
    # and the 0x14000000 S# point form unlocked by the gather work.
    ("im:CS_DepthCopy_9c3b492b_Wrapped", "0x1054c356", "image_gather4_lz x4 + four image_store, S# 0x14000000"),
    ("im:CS_DepthDownsample_9c3b492b_Wrapped", "0x1054de08", "image_gather4_lz + 2x2 min/max + image_store"),
    ("postfx:CS_DepthUpscale_ba568097_Wrapped", "0xcd32ac3", "image_gather4_lz + EXEC mask + image_store"),
    ("ShallowWaterSim:CS_ResetMaxDisplacement_47249c60_Wrapped", "0xd4ada35", "image_store a16 (packed u16 coords)"),
    ("uiMap:CS_Screen2WorldConversion_d45f6113_Wrapped", "0xf63368d", "image_sample_lz + buffer UAV (rcp/FMA, 0 ULP observed)"),
]

# key = (stage, reason) from target-rank; friendly bucket for the report
FRIENDLY = [
    ("operand 0xf8", "inline constant 1/(2*pi) (0xf8) not modelled"),
    ("operand 0xf9", "SDWA marker (0xf9) not decoded"),
    ("VOP1 0x36", "VOP1 v_cos_f32 (not bit-exactable)"),
    ("VOP1 0x35", "VOP1 v_sin_f32 (not bit-exactable)"),
    ("SOP1 0x13", "SOP1 s_ff1_i32_b32"),
    ("SOP1 0x14", "SOP1 s_ff0_i32_b32"),
    ("SOP1 0x10", "SOP1 s_bcnt1_i32_b64"),
    ("SOP1 0x47", "SOP1 s_andn2_wrexec_b32"),
    ("SOP1 0x3d", "SOP1 s_or_saveexec_b32"),
    ("SOP1 0x3a", "SOP1 s_andn2_wrexec_b64"),
    ("DS 0x35", "DS ds_swizzle (shipped cases are wave64)"),
    ("MIMG 0x27", "sampler image_sample_lz"),
    ("MIMG 0x24", "sampler image_sample_l"),
    ("MIMG 0x47", "sampler image_gather4_lz"),
    ("MIMG 0x0", "image_load non-2D dimension"),
    ("MIMG 0x8", "image_store non-2D dimension"),
    ("MIMG 0x1", "image_load_mip"),
    ("MIMG 0x20", "sampler image_sample"),
    ("VOP3P 0x20", "VOP3P v_fma_mix_f32"),
    ("VOP3 0x11f", "VOP3 v_mac_f32_e64"),
    ("VOP3 0x311", "VOP3 v_pack_b32_f16"),
    ("VOP3 0x1aa", "VOP3 v_rcp_f32_e64"),
    ("VOP3 0x88", "VOP3 v_cmp_class_f32_e64"),
    ("VOP3 0x147", "VOP3 v_cubema_f32"),
    ("VOP3 0x30f", "VOP3 v_add_co_u32"),
    ("VOP3 0xe", "VOP3 compare not modelled"),
    ("VOP3 0x81", "VOP3 compare not modelled"),
    ("VOP2 0x28", "VOP2 v_add_co_ci_u32"),
    ("VOP2 0x2d", "VOP2 v_fmaak_f32"),
    ("VOPC 0xf5", "VOPC 64-bit compare"),
    ("MUBUF 0x32", "MUBUF buffer_atomic_add"),
    ("MUBUF 0x31", "MUBUF buffer_atomic_cmpswap"),
    ("MTBUF", "MTBUF (typed buffer) not modelled"),
    ("alignment", "dword buffer offset alignment not provable"),
    ("sampler descriptor", "sampler descriptor outside validated S# form"),
    ("sampling from a", "sampling from a non-SRV descriptor"),
    ("dynamic soffset", "descriptor-table layout (dynamic soffset)"),
    ("two descriptor fetches", "descriptor-table layout (duplicate binding)"),
    ("exactly one output UAV", "descriptor-table layout (UAV count)"),
    ("descriptor", "descriptor-table layout (role ambiguity)"),
    ("branch target", "control flow outside decoded body"),
    ("multi-wave", "multi-wave LDS/barrier reference"),
]


def bucket(reason: str) -> str:
    for key, name in FRIENDLY:
        if key in reason:
            return name
    return reason.split(":")[0][:80] if reason else "unknown"


def counts(rank, stage_filter=None):
    c = collections.Counter()
    for r in rank["records"]:
        if r["stage"] == "strict":
            continue
        c[bucket(r["reason"])] += 1
    return dict(c.most_common())


before = {r["offset"]: r for r in before_rank["records"]}
after = {r["offset"]: r for r in after_rank["records"]}

# Per-program SDWA unlock table: every program whose baseline first refusal was
# the SDWA marker or the unmodelled 1/(2*pi) inline constant.
unlocked = []
for off, b in before.items():
    if b["stage"] == "strict":
        continue
    if "operand 0xf8" not in b["reason"] and "operand 0xf9" not in b["reason"]:
        continue
    a = after.get(off)
    if a is None:
        continue
    kind = "sdwa" if "0xf9" in b["reason"] else "inline-0xf8"
    unlocked.append({
        "offset": off, "name": b["name"], "kind": kind,
        "before_reason": b["reason"],
        "after_stage": a["stage"], "after_reason": a["reason"],
        "after_bucket": "strict" if a["stage"] == "strict" else bucket(a["reason"]),
        "instructions": b["instructions"],
    })

# The 0xf8/0xf9 groups were the SDWA gate.  Count how far they moved.
gate = collections.Counter()
for u in unlocked:
    gate[u["kind"] + " -> " + u["after_bucket"]] += 1

# Sampler gate: baseline first refusal was image_sample_l / image_sample_lz.
sampler_unlocked = []
for off, b in before.items():
    if b["stage"] == "strict":
        continue
    if "MIMG 0x24" not in b["reason"] and "MIMG 0x27" not in b["reason"]:
        continue
    a = after.get(off)
    if a is None:
        continue
    sampler_unlocked.append({
        "offset": off, "name": b["name"],
        "baseline_op": "image_sample_l" if "0x24" in b["reason"] else "image_sample_lz",
        "before_reason": b["reason"],
        "after_stage": a["stage"], "after_reason": a["reason"],
        "after_bucket": "strict" if a["stage"] == "strict" else bucket(a["reason"]),
        "instructions": b["instructions"],
    })
sampler_gate = collections.Counter()
for u in sampler_unlocked:
    sampler_gate[u["baseline_op"] + " -> " + u["after_bucket"]] += 1

after_refusals = counts(after_rank)
newly_strict = [r for r in after_rank["records"] if r["stage"] == "strict"]

# All-stage inventory (decode-only).  It is deliberately separate from the
# compute strict/proven gate.
stage_census_summary = None
sc_path = EX / "stage-census.json"
if sc_path.exists():
    sc = json.loads(sc_path.read_text(encoding="utf-8"))
    stage_census_summary = {
        "report": "stage-census.json",
        "kind": sc.get("kind"),
        "stage_counts": sc.get("stage_counts"),
        "unique_code_by_stage": sc.get("unique_code_by_stage"),
        "decoded_programs_by_stage": sc.get("decoder", {}).get("decoded_programs_by_stage"),
        "wave64_marked_by_stage": sc.get("decoder", {}).get("wave64_marked_by_stage"),
        "first_refusal_top": {s: dict(list(c.items())[:8]) for s, c in
                              sc.get("decoder", {}).get("first_refusal_by_stage", {}).items()},
        "psv0_present_by_stage": sc.get("metadata", {}).get("psv0_present_by_stage"),
        "isg1_elements_by_stage": sc.get("metadata", {}).get("isg1_elements_by_stage"),
        "osg1_elements_by_stage": sc.get("metadata", {}).get("osg1_elements_by_stage"),
    }

out = {
    "date": "2026-11-21",
    "pass": 6,
    "compute_programs": len(after_rank["records"]),
    "before": {
        "strict": before_census["strict"],
        "placeholder": before_census["placeholder"],
        "proven_compute": before_census["proven_compute"],
        "proven_raster_pairs": before_census["proven_raster_pairs"],
        "strict_first_refusals": before_census["strict_first_refusals"],
    },
    "after": {
        "strict": cov["strict"],
        "placeholder": cov["lenient"],
        "proven_compute": before_census["proven_compute"] + len(NEW_PROVEN),
        "proven_raster_pairs": 1,
        "strict_first_refusals": after_refusals,
    },
    "strict": cov["strict"],
    "placeholder": cov["lenient"],
    "proven_compute": before_census["proven_compute"] + len(NEW_PROVEN),
    "proven_raster_pairs": 1,
    "proven": before_census["proven"] + [
        {"name": n, "offset": o, "note": "sixth pass, " + note} for n, o, note in NEW_PROVEN],
    "strict_first_refusals": after_refusals,
    "sdwa_gate": {
        "baseline_gate_programs": len(unlocked),
        "explain": "baseline bucket 'operand 0xf8' was the unmodelled inline constant "
                   "1/(2*pi); 'operand 0xf9' was the VOP1/VOP2/VOPC SDWA marker",
        "moved": gate,
        "unlocked_programs": unlocked,
    },
    "capabilities": {
        "sdwa": "VOP1/VOP2/VOPC sub-dword src select (BYTE/WORD/DWORD, sext, abs/neg), "
                "dst_sel/dst_unused (PAD/SEXT/PRESERVE), 16-bit result placement, "
                "VOPC SDWA-B SGPR destination; f16 arithmetic returns explicitly refused",
        "inline_constants": "248 = 0.15915494 (1/(2*pi))",
        "vop3p": "v_fma_mix_f32 with op_sel/op_sel_hi/neg",
        "exec_guarding": "MUBUF/DS memory accesses are EXEC-guarded like the reference",
        "alignment": "dword buffer accesses require provable 4-byte alignment",
        "samplers": "2D image_sample_l / image_sample_lz with the shipped constant S# "
                    "(clamp/point, min_lod 0, max_lod 12); a real D3D12 sampler is built "
                    "from the decoded fields; CPU point oracle is 0 ULP, bilinear oracle "
                    "uses 8-bit weights with one final rounding (RTX 0 ULP, WARP <=2 ULP)",
        "ds_swizzle": "ds_swizzle_b32 BITMASK_PERM/SWAP/REVERSE/BROADCAST/QUAD_PERM decoded "
                      "and lowered to WaveReadLaneAt inside 32-lane groups; synthetic control "
                      "is RTX-only because this WARP build reports WaveGetLaneCount()==4",
        "mtbuf": "MTBUF typed buffers: GFX10 unified format in instruction bits [25:19], "
                 "8/16/32-bit integer, float and normalized decode, DST_SEL from the declared "
                 "V# word3 (0xFAC = XYZW), byte-granular address merge; tbuffer stores encode "
                 "whole-dword formats",
        "gather4_lz": "image_gather4_lz: four explicit fetches at mip 0 in gather order with "
                      "EDGE CLAMP. Declared approximation: exact for a CLAMP sampler on a "
                      "single-mip resource, wrap/mirror is NOT reproduced",
        "typed_images": "uint/sint/float image views selected by the proof contract "
                        "(uint/sint/float), with a16 packed-u16 coordinates and d16 packing "
                        "(two 16-bit components per VGPR) for image_load; typed image views "
                        "whose T# format is unknown are declared, never guessed",
        "descriptor_layout": "role/class-filtered bipartite matching of descriptor fetches to "
                             "PSV0 bindings; accepted only when the perfect matching is unique",
    },
    "stage_census": stage_census_summary,
    "breadth_controls": {
        "synthetic_not_shipped": True,
        "ds_swizzle": "ds_swizzle_selftest (+SWAP,1->SWAP,2 mutation); RTX 0 ULP",
        "mtbuf": "mtbuf_selftest (+2_10_10_10->8_8_8_8 mutation); RTX and WARP 0 ULP",
        "typed_images": "image_{uint,sint,float}_selftest; RTX and WARP 0 ULP; uint mutation "
                        "shifts x by one and both sides follow",
        "d16": "image_d16_selftest (R16G16B16A16_FLOAT source); RTX and WARP 0 ULP",
        "warp_wave_size": "this WARP build reports WaveGetLaneCount()==4 and rejects "
                          "[WaveSize(32)] at pipeline creation; 32-lane ds_swizzle patterns "
                          "are therefore RTX-only, not hidden as a pass",
    },
    "sampler_gate": {
        "baseline_gate_programs": len(sampler_unlocked),
        "explain": "baseline first refusal 'MIMG 0x24/0x27' (image_sample_l / _lz decode)",
        "moved": dict(sampler_gate.most_common()),
        "unlocked_programs": sampler_unlocked,
    },
    "raster_pair": before_census["raster_pair"],
    "pipeline_cache": before_census["pipeline_cache"],
}
(EX / "census.json").write_text(json.dumps(out, indent=2) + "\n", encoding="utf-8")
(EX / "census-after.json").write_text(json.dumps(out, indent=2) + "\n", encoding="utf-8")
print(json.dumps({
    "compute_programs": out["compute_programs"],
    "before": {k: out["before"][k] for k in ("strict", "placeholder", "proven_compute")},
    "after": {k: out["after"][k] for k in ("strict", "placeholder", "proven_compute")},
    "strict": cov["strict"], "placeholder": cov["lenient"],
    "proven_compute": out["proven_compute"],
    "sdwa_gate_moved": dict(gate.most_common(12)),
    "sampler_gate_moved": dict(sampler_gate.most_common(12)),
}, indent=2))
