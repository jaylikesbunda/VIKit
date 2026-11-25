"""Controls for the GS/MS stage lowering (``mesh_gs_lower.py``).

Every fixture here is authored: synthetic instruction listings, synthetic
serialized signatures and synthetic declaration records.  Nothing is copied
from the shipped archive.  The suite has three jobs:

1. prove the decoders read the native stage semantics (sendmsg emit/cut/done,
   the GSVS ring layout, the ISG1 input reads, the NGG prim/pos/param exports);
2. prove the lowering emits a real module only when a complete declaration set
   *and* a lowered body are supplied, and otherwise refuses by exact name;
3. prove that a container-only stub is never counted as a translation, and that
   the real archive is refused for the exact measured reasons (that last test
   is skipped when the archive is absent).

Run with ``python test_mesh_gs_lower.py``.
"""
import json
import struct
import sys
import tempfile
import types
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import mesh_gs  # noqa: E402
import mesh_gs_lower as lower  # noqa: E402


# --------------------------------------------------------------- fixtures
class FakeInst:
    """The subset of ``rdna2.Inst`` the decoders read."""

    def __init__(self, name, offset=0, extra=None, srcs=None, dst=(),
                 size=4, text=None):
        self.name = name
        self.offset = offset
        self.extra = extra or {}
        self.srcs = srcs or []
        self.dst = dst
        self.size = size
        self._text = text or name

    def text(self):
        return self._text


def src(kind, value):
    return types.SimpleNamespace(kind=kind, value=value)


def sendmsg(offset, message, op=0, stream=0):
    simm = message | (op << 4) | (stream << 8)
    text = {
        (2, 2): "s_sendmsg sendmsg(MSG_GS, GS_OP_EMIT, 0)",
        (2, 1): "s_sendmsg sendmsg(MSG_GS, GS_OP_CUT, 0)",
        (2, 3): "s_sendmsg sendmsg(MSG_GS, GS_OP_EMIT_CUT, 0)",
        (3, 0): "s_sendmsg sendmsg(MSG_GS_DONE, GS_OP_NOP)",
        (9, 0): "s_sendmsg sendmsg(MSG_GS_ALLOC_REQ)",
    }.get((message, op), "s_sendmsg")
    return FakeInst("s_sendmsg", offset, {"simm16": simm}, text=text)


def exp(offset, target, enabled=0xF, done=0):
    names = {12: "pos0", 13: "pos1", 20: "prim"}
    name = names.get(target, f"param{target - 32}" if target >= 32 else
                     f"target{target}")
    return FakeInst("exp", offset,
                    {"target": target, "en": enabled, "done": done,
                     "compr": 0},
                    text=f"exp {name}")


def ring_mad(offset, register, stride, lane=2, base=0):
    return FakeInst("v_mad_u32_u24", offset, {},
                    srcs=[src("literal", stride), src("vgpr", lane),
                          src("sgpr", base)],
                    dst=("vgpr", register, 1),
                    text=f"v_mad_u32_u24 v{register}, {stride:#x}, v{lane}, s{base}")


def ds_write2(offset, base, dwords, register=12):
    extra = {"vaddr": base, "offset0": dwords[0], "offset1": dwords[1],
             "gds": 0}
    return FakeInst("ds_write2_b32", offset, extra,
                    text=f"ds_write2_b32 v{base}, v0, v0 offset0:{dwords[0]} "
                         f"offset1:{dwords[1]}")


def ds_write(offset, base, byte_offset, name="ds_write_b32"):
    return FakeInst(name, offset, {"vaddr": base, "offset": byte_offset,
                                   "gds": 0},
                    text=f"{name} v{base}, v0 offset:{byte_offset}")


def ds_read2(offset, base, dwords):
    return FakeInst("ds_read2_b32", offset,
                    {"vaddr": base, "offset0": dwords[0],
                     "offset1": dwords[1], "gds": 0},
                    text=f"ds_read2_b32 v[0:1], v{base} "
                         f"offset0:{dwords[0]} offset1:{dwords[1]}")


def ds_read(offset, base, byte_offset):
    return FakeInst("ds_read_b32", offset,
                    {"vaddr": base, "offset": byte_offset, "gds": 0},
                    text=f"ds_read_b32 v0, v{base} offset:{byte_offset}")


def signature(elements, names):
    """Serialize a DxilProgramSignature with a resolved name table."""
    count = len(elements)
    table_start = 8 + 32 * count
    blob, offsets = b"", []
    for name in names:
        offsets.append(table_start + len(blob))
        blob += name.encode("ascii") + b"\0"
    out = bytearray(struct.pack("<2I", count, 8))
    for element, name_offset in zip(elements, offsets):
        out += struct.pack("<6I4B", element.get("stream", 0), name_offset,
                           element.get("index", 0), element.get("sv", 0),
                           element.get("ct", 3), element.get("reg", 0),
                           element.get("mask", 0xF), 0, 0, 0)
        out += b"\0" * 4
    out += blob
    return bytes(out)


def osg1_two():
    """SV_Position (4 components) plus one 2-component TEXCOORD."""
    raw = signature([
        {"sv": 1, "ct": 3, "reg": 0, "mask": 0xF},
        {"sv": 0, "ct": 3, "reg": 1, "mask": 0x3, "index": 0},
    ], ["SV_Position", "TEXCOORD"])
    return lower.signature(raw, (0, len(raw)))


def isg1_two():
    raw = signature([
        {"sv": 1, "ct": 3, "reg": 0, "mask": 0xF},
        {"sv": 0, "ct": 3, "reg": 1, "mask": 0x3, "index": 0},
    ], ["SV_Position", "TEXCOORD"])
    return lower.signature(raw, (0, len(raw)))


def gs_listing(emits=3, stride=None, extra_insts=(), tail_branch=None):
    """A straight-line GS listing: mad, per-emit writes, emit/cut/done.

    The two-element signature is 8 dwords (32 bytes) per vertex, so the ring
    multiplier is ``emits * 32`` bytes unless a test overrides it.
    """
    stride = emits * 32 if stride is None else stride
    listing = [ring_mad(0, 12, stride, lane=2, base=0)]
    offset = 8
    for index in range(emits):
        base = index * 8  # 8 dwords per vertex for the two-element signature
        listing.append(ds_write2(offset, 12, (base + 0, base + 1)))
        offset += 4
        listing.append(ds_write2(offset, 12, (base + 2, base + 3)))
        offset += 4
        listing.append(ds_write2(offset, 12, (base + 4, base + 5)))
        offset += 4
        if tail_branch is not None and index == emits - 1:
            listing.append(FakeInst("s_branch", offset, {},
                                    srcs=[src("literal", tail_branch)]))
            offset += 4
        listing.append(sendmsg(offset, 2, 2))
        offset += 4
    listing.append(sendmsg(offset, 2, 1))
    listing.append(sendmsg(offset + 4, 3, 0))
    listing.append(FakeInst("s_endpgm", offset + 8))
    listing.extend(extra_insts)
    return listing


def gs_input_listing():
    """Three input vertex records read as packed ISG1 (6 dwords each)."""
    listing = [
        FakeInst("v_lshlrev_b32_e32", 0, {}, srcs=[src("literal", 2),
                                                   src("vgpr", 0)],
                 dst=("vgpr", 3, 1)),
        ds_read2(4, 6, (0, 1)),
        ds_read(8, 6, 8),        # byte offset 8 -> dword 2 (position.z)
        ds_read2(12, 6, (4, 5)),
        ds_read2(16, 8, (0, 1)),
        ds_read2(20, 10, (0, 1)),
    ]
    return listing


def gs_evidence(emits=3, stride=None, declarations=None, body=None,
                listing=None, input_listing=None):
    listing = listing if listing is not None else gs_listing(emits, stride)
    input_listing = (input_listing if input_listing is not None
                     else gs_input_listing())
    insts = listing + input_listing
    facts = {"payload_offset": "0x1000", "name": "synthetic_gs",
             "profile": "gs_6_6", "code_sha256": "ab" * 32,
             "code_bytes": 4 * len(insts),
             "container_parts": ["DXIL", "ISG1", "OSG1", "PSV0"],
             "isg1": isg1_two(), "osg1": osg1_two()}
    decoded = {"decoded": True, "instructions": insts, "count": len(insts),
               "refusal": None}
    return lower.gs_evidence(facts, decoded)


def gs_declarations(evidence, **overrides):
    slots = evidence["stream_layout"]["slots"]
    declaration = {
        "input_primitive": "triangle",
        "output_topology": "triangle",
        "max_vertex_count": evidence["control"]["emitted_vertices"],
        "stream_output": [
            {"semantic": slot["semantic"],
             "semantic_index": slot["semantic_index"],
             "component_count": slot["components"],
             "start_component": 0,
             "offset": slot["slot_dwords"] * 4,
             "output_slot": 0,
             "buffer_slot": 0}
            for slot in slots],
    }
    declaration.update(overrides)
    return declaration


GS_BODY = {
    "source": "authored test fixture",
    "hlsl": "\n".join([
        "    GSOutput o;",
        "    o.position = input[0].position;",
        "    o.texcoord = input[0].texcoord;",
        "    stream.Append(o);",
        "    o.position = input[1].position;",
        "    stream.Append(o);",
        "    o.position = input[2].position;",
        "    stream.Append(o);",
        "    stream.RestartStrip();",
    ]),
}


def ms_listing(prim=2, params=(0, 1), pos1=False, alloc=True):
    listing = [FakeInst("s_inst_prefetch", 0)]
    if alloc:
        listing.append(sendmsg(4, 9, 0))
    listing.append(exp(8, 12, enabled=0, done=1))       # null position
    for index in range(prim):
        listing.append(exp(12 + index * 4, 20, enabled=0x1, done=1))
    for index in params:
        listing.append(exp(40 + index * 4, 32 + index, enabled=0xF))
    if pos1:
        listing.append(exp(80, 13, enabled=0xF))
    listing.append(exp(84, 12, enabled=0xF, done=1))
    listing.append(FakeInst("s_endpgm", 88))
    return listing


def ms_evidence(prim=2, params=(0, 1), pos1=False, alloc=True,
                listing=None, osg=None):
    listing = listing if listing is not None else ms_listing(prim, params, pos1,
                                                             alloc)
    facts = {"payload_offset": "0x2000", "name": "synthetic_ms",
             "profile": "ms_6_6", "code_sha256": "cd" * 32,
             "code_bytes": 4 * len(listing),
             "container_parts": ["DXIL", "ISG1", "OSG1", "PSV0"],
             "isg1": {"elements": 0, "items": []},
             "osg1": osg if osg is not None else osg1_two()}
    decoded = {"decoded": True, "instructions": listing, "count": len(listing),
               "refusal": None}
    return lower.ms_evidence(facts, decoded)


MS_BODY = {
    "source": "authored test fixture",
    "hlsl": "\n".join([
        "    MSOutput v = (MSOutput)0;",
        "    v.position = float4(0, 0, 0, 1);",
        "    verts[0] = v;",
        "    SetMeshOutputCounts(1, 0);",
    ]),
}

MS_DECLARATIONS = {"numthreads": [64, 1, 1], "output_topology": "triangle",
                   "max_vertices": 128, "max_primitives": 128}


# ------------------------------------------------------------------ tests
class SignatureTests(unittest.TestCase):
    def test_names_and_system_values_resolve(self):
        sig = osg1_two()
        self.assertEqual(sig["elements"], 2)
        self.assertEqual([item["semantic"] for item in sig["items"]],
                         ["SV_Position", "TEXCOORD"])
        self.assertEqual(sig["items"][0]["hlsl_semantic"], "SV_Position")
        self.assertEqual(sig["items"][1]["hlsl_semantic"], None)
        self.assertEqual([item["components"] for item in sig["items"]], [4, 2])
        self.assertEqual(sig["named"], 2)

    def test_missing_name_table_is_not_invented(self):
        raw = signature([{"sv": 1, "mask": 0xF}], ["SV_Position"])
        facts = lower.signature(raw[: 8 + 32], (0, 8 + 32))   # truncate table
        self.assertIsNone(facts["items"][0]["semantic"])
        self.assertEqual(facts["named"], 0)


class GsControlTests(unittest.TestCase):
    def test_emit_cut_done_decode(self):
        control = lower.gs_control(gs_listing(emits=3, stride=192))
        self.assertEqual(control["emit"], 3)
        self.assertEqual(control["cut"], 1)
        self.assertEqual(control["done"], 1)
        self.assertEqual(control["exp"], 0)
        self.assertTrue(control["stream_out_only"])
        self.assertTrue(control["present"])
        self.assertEqual(control["emitted_vertices"], 3)
        self.assertTrue(control["emitted_vertices_proven"])
        self.assertEqual(control["endpgm"], 1)

    def test_exp_breaks_stream_out_only(self):
        control = lower.gs_control(gs_listing() + [exp(900, 12)])
        self.assertFalse(control["stream_out_only"])
        self.assertEqual(control["exp"], 1)

    def test_backward_branch_in_emit_region_removes_the_bound(self):
        control = lower.gs_control(gs_listing(tail_branch=0xFFFFFFF0))
        self.assertEqual(control["backward_branches"], 1)
        self.assertEqual(control["emit_region_branches"], 1)
        self.assertFalse(control["emitted_vertices_proven"])
        self.assertIsNone(control["emitted_vertices"])

    def test_any_branch_in_the_emit_region_drops_the_bound(self):
        # A forward branch is still a branch: the emitted count is not a
        # straight-line constant, so the bound is conservatively dropped.
        control = lower.gs_control(gs_listing(tail_branch=2))
        self.assertEqual(control["backward_branches"], 0)
        self.assertEqual(control["emit_region_branches"], 1)
        self.assertFalse(control["emitted_vertices_proven"])
        self.assertIsNone(control["emitted_vertices"])


class GsRingLayoutTests(unittest.TestCase):
    def test_proven_layout_maps_slots_to_masks(self):
        layout = lower.gs_ring_layout(gs_listing(emits=3, stride=96), osg1_two())
        self.assertTrue(layout["proven"], layout.get("reason"))
        self.assertEqual(layout["per_vertex_dwords"], 8)
        self.assertEqual(layout["ring_lane_stride_bytes"], 96)
        self.assertEqual([slot["slot_dwords"] for slot in layout["slots"]],
                         [0, 4])
        self.assertEqual([slot["components"] for slot in layout["slots"]],
                         [4, 2])
        self.assertEqual(layout["emit_groups"][0]["dwords"],
                         [0, 1, 2, 3, 4, 5])

    def test_missing_component_is_unproven(self):
        listing = gs_listing(emits=1, stride=32)
        # Replace the paired write that covers TEXCOORD.xy (dwords 4 and 5)
        # with a single write of TEXCOORD.x only.
        listing = [inst for inst in listing
                   if not (inst.name == "ds_write2_b32"
                           and inst.extra.get("offset0") == 4)]
        listing.insert(2, ds_write(2, 12, 16))
        layout = lower.gs_ring_layout(listing, osg1_two())
        self.assertFalse(layout["proven"])
        self.assertIn("missing [5]", layout["reason"])

    def test_write_outside_record_is_unproven(self):
        listing = gs_listing(emits=1, stride=32)
        listing.insert(1, ds_write2(1, 12, (8, 9)))
        layout = lower.gs_ring_layout(listing, osg1_two())
        self.assertFalse(layout["proven"])
        self.assertIn("outside", layout["reason"])

    def test_stride_must_match_element_count(self):
        # 48 bytes / 3 emits = 4 dwords per vertex, not 4 x 2 elements.
        layout = lower.gs_ring_layout(gs_listing(emits=3, stride=48), osg1_two())
        self.assertFalse(layout["proven"])
        self.assertIn("OSG1 elements", layout["reason"])

    def test_no_ring_multiplier_is_unproven(self):
        listing = [inst for inst in gs_listing()
                   if inst.name != "v_mad_u32_u24"]
        layout = lower.gs_ring_layout(listing, osg1_two())
        self.assertFalse(layout["proven"])
        self.assertIn("v_mad_u32_u24", layout["reason"])

    def test_two_base_registers_are_unproven(self):
        listing = gs_listing(emits=1, stride=32)
        listing.insert(1, ds_write2(1, 13, (0, 1)))
        layout = lower.gs_ring_layout(listing, osg1_two())
        self.assertFalse(layout["proven"])
        self.assertIn("distinct LDS base", layout["reason"])

    def test_unproven_write_form_is_refused_not_guessed(self):
        listing = gs_listing(emits=1, stride=32)
        listing.insert(1, ds_write(1, 12, 0, name="ds_write_b8"))
        layout = lower.gs_ring_layout(listing, osg1_two())
        self.assertFalse(layout["proven"])
        self.assertIn("not a proven LDS write form", layout["reason"])

    def test_non_contiguous_mask_is_refused(self):
        raw = signature([
            {"sv": 1, "ct": 3, "reg": 0, "mask": 0xF},
            {"sv": 0, "ct": 3, "reg": 1, "mask": 0xA, "index": 0},
        ], ["SV_Position", "TEXCOORD"])
        osg = lower.signature(raw, (0, len(raw)))
        layout = lower.gs_ring_layout(gs_listing(emits=1, stride=32), osg)
        self.assertFalse(layout["proven"])
        self.assertIn("contiguous", layout["reason"])


class GsInputReadTests(unittest.TestCase):
    def test_packed_isg1_reads_resolve(self):
        reads = lower.gs_input_reads(gs_input_listing(), isg1_two())
        self.assertTrue(reads["layout_resolved"])
        self.assertEqual(reads["packed_dwords"], 6)
        self.assertEqual(sorted(reads["read_dwords"]), [0, 1, 2, 4, 5])
        self.assertEqual(reads["base_register_count"], 3)

    def test_read_past_the_record_is_unresolved(self):
        listing = gs_input_listing() + [ds_read(24, 6, 40)]
        reads = lower.gs_input_reads(listing, isg1_two())
        self.assertFalse(reads["layout_resolved"])
        self.assertEqual(reads["read_dwords_outside_record"], [10])


class LowerGeometryTests(unittest.TestCase):
    def test_no_declarations_refuses_by_name(self):
        evidence = gs_evidence()
        result = lower.lower_geometry(evidence)
        self.assertEqual(result["status"], "refused")
        self.assertIsNone(result["hlsl"])
        codes = {refusal["code"] for refusal in result["refusals"]}
        self.assertEqual(codes, {
            "gs.input_topology_unresolved",
            "gs.output_topology_unresolved",
            "gs.max_vertex_count_unresolved",
            "gs.stream_output_declaration_unresolved",
            "gs.body_not_lowered",
        })
        self.assertEqual(result["missing_declarations"],
                         list(lower.GS_DECLARATION_KEYS))

    def test_declarations_without_body_stay_refused(self):
        evidence = gs_evidence()
        result = lower.lower_geometry(evidence, gs_declarations(evidence))
        self.assertEqual(result["status"], "refused")
        self.assertIsNone(result["hlsl"])
        self.assertEqual([r["code"] for r in result["refusals"]],
                         ["gs.body_not_lowered"])

    def test_complete_evidence_lowers_a_real_module(self):
        evidence = gs_evidence()
        result = lower.lower_geometry(evidence, gs_declarations(evidence),
                                      GS_BODY)
        self.assertEqual(result["status"], "translated")
        self.assertEqual(result["refusals"], [])
        hlsl = result["hlsl"]
        self.assertIn("[maxvertexcount(3)]", hlsl)
        self.assertIn("triangle GSInput input[3]", hlsl)
        self.assertIn("TriangleStream<GSOutput>", hlsl)
        self.assertEqual(hlsl.count("stream.Append(o);"), 3)
        self.assertIn("float4 position : SV_Position;", hlsl)
        self.assertIn("float2 texcoord : TEXCOORD0;", hlsl)
        self.assertNotIn("#error", hlsl)
        stream = result["stream_output"]
        self.assertEqual(stream["stride"], 32)
        self.assertEqual([entry["offset"] for entry in stream["entries"]],
                         [0, 16])
        self.assertEqual([entry["component_count"] for entry in stream["entries"]],
                         [4, 2])
        self.assertEqual(result["documented_gaps"], [])

    def test_max_vertex_count_below_emitted_count_is_refused(self):
        evidence = gs_evidence()
        declaration = gs_declarations(evidence, max_vertex_count=2)
        result = lower.lower_geometry(evidence, declaration, GS_BODY)
        self.assertEqual(result["status"], "refused")
        self.assertEqual([r["code"] for r in result["refusals"]],
                         ["gs.max_vertex_count_too_small"])

    def test_stream_output_declaration_must_match_the_proven_layout(self):
        evidence = gs_evidence()
        declaration = gs_declarations(evidence)
        declaration["stream_output"][1]["offset"] = 4
        result = lower.lower_geometry(evidence, declaration, GS_BODY)
        self.assertEqual(result["status"], "refused")
        self.assertEqual([r["code"] for r in result["refusals"]],
                         ["gs.stream_output_declaration_mismatch"])
        self.assertIsNone(result["hlsl"])

    def test_stream_output_must_have_every_proven_element(self):
        evidence = gs_evidence()
        declaration = gs_declarations(evidence)
        declaration["stream_output"] = declaration["stream_output"][:1]
        result = lower.lower_geometry(evidence, declaration, GS_BODY)
        self.assertEqual([r["code"] for r in result["refusals"]],
                         ["gs.stream_output_declaration_mismatch"])

    def test_input_primitive_must_supply_the_addressed_vertices(self):
        evidence = gs_evidence()
        declaration = gs_declarations(evidence, input_primitive="line")
        result = lower.lower_geometry(evidence, declaration, GS_BODY)
        self.assertEqual(result["status"], "refused")
        self.assertEqual([r["code"] for r in result["refusals"]],
                         ["gs.input_topology_too_small"])

    def test_invalid_topology_values_are_refused(self):
        evidence = gs_evidence()
        result = lower.lower_geometry(
            evidence, gs_declarations(evidence, output_topology="quad"),
            GS_BODY)
        self.assertEqual([r["code"] for r in result["refusals"]],
                         ["gs.output_topology_invalid"])

    def test_unproven_layout_blocks_even_with_declarations(self):
        listing = [inst for inst in gs_listing()
                   if inst.name != "v_mad_u32_u24"]
        evidence = gs_evidence(listing=listing)
        result = lower.lower_geometry(evidence, gs_declarations(evidence),
                                      GS_BODY)
        codes = {refusal["code"] for refusal in result["refusals"]}
        self.assertIn("gs.stream_layout_unproven", codes)
        self.assertIsNone(result["hlsl"])

    def test_not_a_stream_out_program_is_refused(self):
        listing = [FakeInst("s_mov_b32"), FakeInst("s_endpgm", 4)]
        evidence = gs_evidence(listing=listing)
        result = lower.lower_geometry(evidence)
        codes = {refusal["code"] for refusal in result["refusals"]}
        self.assertIn("gs.not_stream_out", codes)


class LowerMeshTests(unittest.TestCase):
    def test_no_declarations_refuses_by_name(self):
        result = lower.lower_mesh(ms_evidence())
        self.assertEqual(result["status"], "refused")
        self.assertIsNone(result["hlsl"])
        codes = {refusal["code"] for refusal in result["refusals"]}
        self.assertEqual(codes, {
            "ms.launch_shape_unresolved",
            "ms.output_topology_unresolved",
            "ms.max_output_counts_unresolved",
            "ms.body_not_lowered",
        })
        gaps = {gap["code"] for gap in result["documented_gaps"]}
        self.assertEqual(gaps, {"ms.export_mapping_unresolved",
                                "ms.amplification_payload_absent"})

    def test_declarations_without_body_stay_refused(self):
        result = lower.lower_mesh(ms_evidence(), MS_DECLARATIONS)
        self.assertEqual([r["code"] for r in result["refusals"]],
                         ["ms.body_not_lowered"])
        self.assertIsNone(result["hlsl"])

    def test_complete_evidence_lowers_a_real_module(self):
        result = lower.lower_mesh(ms_evidence(), MS_DECLARATIONS, MS_BODY)
        self.assertEqual(result["status"], "translated")
        hlsl = result["hlsl"]
        self.assertIn("[numthreads(64, 1, 1)]", hlsl)
        self.assertIn('[outputtopology("triangle")]', hlsl)
        self.assertIn("out vertices MSOutput verts[128]", hlsl)
        self.assertIn("out indices uint3 prims[128]", hlsl)
        self.assertIn("SetMeshOutputCounts", hlsl)
        self.assertIn("float4 position : SV_Position;", hlsl)
        self.assertNotIn("#error", hlsl)

    def test_launch_shape_over_the_mesh_limit_is_refused(self):
        declaration = dict(MS_DECLARATIONS, numthreads=[128, 2, 1])
        result = lower.lower_mesh(ms_evidence(), declaration, MS_BODY)
        self.assertEqual([r["code"] for r in result["refusals"]],
                         ["ms.launch_shape_invalid"])

    def test_bad_topology_is_refused(self):
        declaration = dict(MS_DECLARATIONS, output_topology="quad")
        result = lower.lower_mesh(ms_evidence(), declaration, MS_BODY)
        self.assertEqual([r["code"] for r in result["refusals"]],
                         ["ms.output_topology_invalid"])

    def test_zero_max_output_counts_are_refused(self):
        declaration = dict(MS_DECLARATIONS, max_primitives=0)
        result = lower.lower_mesh(ms_evidence(), declaration, MS_BODY)
        self.assertEqual([r["code"] for r in result["refusals"]],
                         ["ms.max_output_counts_invalid"])

    def test_without_alloc_req_it_is_not_ngg(self):
        result = lower.lower_mesh(ms_evidence(alloc=False))
        codes = {refusal["code"] for refusal in result["refusals"]}
        self.assertIn("ms.not_ngg", codes)

    def test_without_prim_export_it_is_refused(self):
        result = lower.lower_mesh(ms_evidence(prim=0))
        codes = {refusal["code"] for refusal in result["refusals"]}
        self.assertIn("ms.no_prim_export", codes)

    def test_ngg_control_decode(self):
        control = lower.ngg_control(ms_listing(prim=2, params=(0, 1, 2),
                                               pos1=True))
        self.assertEqual(control["alloc_req"], 1)
        self.assertEqual(control["prim"], 2)
        self.assertEqual(control["params"], {0: 1, 1: 1, 2: 1})
        self.assertEqual(control["positions"], {"pos0": 2, "pos1": 1})
        self.assertEqual(control["null_positions"], 1)
        self.assertTrue(control["ngg_shape"])

    def test_output_shape_counts_but_never_proves_the_mapping(self):
        shape = lower.ngg_output_shape(osg1_two(),
                                       lower.ngg_control(ms_listing()))
        self.assertEqual(shape["non_position_registers"], [1])
        self.assertEqual(shape["param_targets"], [0, 1])
        self.assertFalse(shape["param_count_matches_registers"])
        self.assertFalse(shape["mapping_proven"])


class DxcValidationTests(unittest.TestCase):
    """A translated module must actually compile when dxc is available."""

    @classmethod
    def setUpClass(cls):
        import translate as tr
        cls.dxc = tr.find_dxc(None)

    def test_geometry_module_compiles(self):
        if not self.dxc:
            self.skipTest("dxc not available")
        evidence = gs_evidence()
        result = lower.lower_geometry(evidence, gs_declarations(evidence),
                                      GS_BODY, self.dxc)
        self.assertEqual(result["status"], "translated")
        self.assertTrue(result["validation"]["validated"],
                        result["validation"]["detail"])

    def test_mesh_module_compiles(self):
        if not self.dxc:
            self.skipTest("dxc not available")
        result = lower.lower_mesh(ms_evidence(), MS_DECLARATIONS, MS_BODY,
                                  self.dxc)
        self.assertEqual(result["status"], "translated")
        self.assertTrue(result["validation"]["validated"],
                        result["validation"]["detail"])

    def test_a_broken_body_fails_validation(self):
        if not self.dxc:
            self.skipTest("dxc not available")
        body = {"source": "fixture", "hlsl": "    this is not hlsl;"}
        evidence = gs_evidence()
        result = lower.lower_geometry(evidence, gs_declarations(evidence),
                                      body, self.dxc)
        self.assertEqual(result["status"], "translated")
        self.assertFalse(result["validation"]["validated"])


class ReportTests(unittest.TestCase):
    def record(self, stage, lowering):
        evidence = gs_evidence() if stage == "gs" else ms_evidence()
        return {
            "payload_offset": evidence["payload_offset"],
            "name": evidence["name"],
            "profile": evidence["profile"],
            "code_sha256": evidence["code_sha256"],
            "code_bytes": evidence["code_bytes"],
            "sha_matches_row": True,
            "container_parts": evidence["container_parts"],
            "decoded": evidence["decoded"],
            "instructions": evidence["instructions"],
            "isg1_elements": evidence["isg1"]["elements"],
            "osg1_elements": evidence["osg1"]["elements"],
            "wave64_markers": ["s_mov_b64"],
            "stage_evidence": lower._compact_evidence(stage, evidence),
            "lowering": lowering,
        }

    def test_counts_separate_refusal_from_translation(self):
        evidence = gs_evidence()
        refused = lower.lower_geometry(evidence)
        translated = lower.lower_geometry(evidence, gs_declarations(evidence),
                                          GS_BODY)
        stage_data = {"gs": {"stage": "gs", "stage_label": "geometry",
                             "native_programs": 2, "unique_programs": 2,
                             "records": [self.record("gs", refused),
                                         self.record("gs", translated)]}}
        report = lower.build_report(stage_data, {"archive": "fixture"})
        summary = report["summary"]["stages"]["gs"]
        self.assertEqual(summary["decoded"], 2)
        self.assertEqual(summary["translated"], 1)
        self.assertEqual(summary["validated"], 0)     # no dxc in this test
        self.assertEqual(summary["refused"], 1)
        self.assertEqual(summary["stream_layout_proven"], 2)
        self.assertEqual(summary["refusal_codes"]["gs.body_not_lowered"], 1)
        self.assertEqual(report["schema"], lower.SCHEMA)
        self.assertEqual(report["summary"]["totals"]["translated"], 1)

    def test_stub_is_never_counted_as_translated(self):
        evidence = ms_evidence()
        refused = lower.lower_mesh(evidence)
        self.assertIsNone(refused["hlsl"])
        stage_data = {"ms": {"stage": "ms", "stage_label": "mesh",
                             "native_programs": 1, "unique_programs": 1,
                             "records": [self.record("ms", refused)]}}
        report = lower.build_report(stage_data, {})
        summary = report["summary"]["stages"]["ms"]
        self.assertEqual(summary["translated"], 0)
        self.assertEqual(summary["validated"], 0)
        self.assertEqual(summary["refused"], 1)
        self.assertEqual(summary["documented_gaps"]["ms.export_mapping_unresolved"],
                         1)

    def test_markdown_lists_refusals_and_gaps(self):
        evidence = ms_evidence()
        stage_data = {"ms": {"stage": "ms", "stage_label": "mesh",
                             "native_programs": 1, "unique_programs": 1,
                             "records": [self.record("ms",
                                                     lower.lower_mesh(evidence))]}}
        report = lower.build_report(stage_data, {})
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "report.md"
            lower.write_markdown(path, report)
            body = path.read_text(encoding="utf-8")
        self.assertIn("ms.launch_shape_unresolved", body)
        self.assertIn("ms.export_mapping_unresolved", body)
        self.assertIn("Not claimed", body)

    def test_declaration_lookup_accepts_sha_and_wildcard(self):
        self.assertEqual(lower._decl_for({"*": {"a": 1}}, "deadbeef"),
                         {"a": 1})
        self.assertEqual(lower._decl_for({"x": {"b": 2}}, "x"), {"b": 2})
        self.assertIsNone(lower._decl_for({"x": {"b": 2}}, "y"))
        self.assertEqual(lower._body_for({"*": "body"}, "deadbeef"),
                         {"hlsl": "body", "source": "external-authored"})
        self.assertIsNone(lower._body_for({}, "deadbeef"))


class ShippedArchiveTests(unittest.TestCase):
    """Negative controls on the real corpus (skipped without the archive)."""

    @classmethod
    def setUpClass(cls):
        cls.archive = lower.DEFAULT_ARCHIVE
        cls.rows = (mesh_gs.read_tsv(lower.DEFAULT_PROGRAMS)
                    if lower.DEFAULT_PROGRAMS.is_file() else None)
        if not cls.archive.is_file() or not cls.rows:
            raise unittest.SkipTest("shipped archive/programs.tsv not present")

    def test_geometry_is_decoded_proven_and_refused(self):
        data, _ = lower.run_stage("gs", self.archive, self.rows)
        self.assertEqual(data["unique_programs"], 4)
        summary = lower.summarise(data)
        self.assertEqual(summary["decoded"], 4)
        self.assertEqual(summary["stream_out_only"], 4)
        self.assertEqual(summary["stream_layout_proven"], 4)
        self.assertEqual(summary["translated"], 0)
        self.assertEqual(summary["refused"], 4)
        self.assertEqual(summary["sendmsg"], {
            "MSG_GS/GS_OP_EMIT": 12,
            "MSG_GS/GS_OP_CUT": 4,
            "MSG_GS_DONE/GS_OP_NOP": 4,
        })
        self.assertEqual(summary["per_vertex_dwords"], {20: 3, 16: 1})
        for record in data["records"]:
            codes = {r["code"] for r in record["lowering"]["refusals"]}
            self.assertEqual(codes, {
                "gs.input_topology_unresolved",
                "gs.output_topology_unresolved",
                "gs.max_vertex_count_unresolved",
                "gs.stream_output_declaration_unresolved",
                "gs.body_not_lowered",
            })
            self.assertIsNone(record["lowering"]["hlsl"])
            layout = record["stage_evidence"]["stream_layout"]
            self.assertTrue(layout["proven"])
            self.assertEqual(layout["per_vertex_dwords"],
                             4 * record["osg1_elements"])
            self.assertTrue(
                record["stage_evidence"]["input_reads"]["layout_resolved"])

    def test_mesh_is_ngg_and_refused(self):
        data, _ = lower.run_stage("ms", self.archive, self.rows, limit=24)
        summary = lower.summarise(data)
        self.assertEqual(summary["unique_programs"], 24)
        self.assertEqual(summary["decoded"], 24)
        self.assertEqual(summary["ngg_shape"], 24)
        self.assertEqual(summary["translated"], 0)
        self.assertEqual(summary["refused"], 24)
        self.assertEqual(summary["alloc_req"], {1: 24})
        for record in data["records"]:
            codes = {r["code"] for r in record["lowering"]["refusals"]}
            self.assertEqual(codes, {
                "ms.launch_shape_unresolved",
                "ms.output_topology_unresolved",
                "ms.max_output_counts_unresolved",
                "ms.body_not_lowered",
            })
            gaps = {g["code"] for g in record["lowering"]["documented_gaps"]}
            self.assertIn("ms.export_mapping_unresolved", gaps)
            self.assertIsNone(record["lowering"]["hlsl"])

    def test_declarations_alone_do_not_translate_the_shipped_programs(self):
        # Build the declaration record from the shipped program's own proven
        # layout, so the only remaining gap is the un-lowered body.
        probe, _ = lower.run_stage("gs", self.archive, self.rows, limit=1)
        record = probe["records"][0]
        slots = record["stage_evidence"]["stream_layout"]["slots"]
        declaration = {
            "input_primitive": "triangle",
            "output_topology": "triangle",
            "max_vertex_count": record["stage_evidence"]["control"][
                "emitted_vertices"],
            "stream_output": [
                {"semantic": slot["semantic"],
                 "semantic_index": slot["semantic_index"],
                 "component_count": slot["components"],
                 "offset": slot["slot_dwords"] * 4,
                 "start_component": 0,
                 "output_slot": 0,
                 "buffer_slot": 0}
                for slot in slots],
        }
        data, _ = lower.run_stage(
            "gs", self.archive, self.rows, limit=1,
            declarations={record["code_sha256"]: declaration})
        record = data["records"][0]
        self.assertEqual([r["code"] for r in record["lowering"]["refusals"]],
                         ["gs.body_not_lowered"])
        self.assertIsNone(record["lowering"]["hlsl"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
