#!/usr/bin/env python3
"""Controls for the native NGG shape fallback (``ngg_ms.py``).

Every fixture is authored (synthetic instruction listings and OSG1 records);
the last group is a bounded read-only check against the shipped archive and is
skipped when the archive is absent.  Nothing here claims a semantic
translation: the fallback lowers the canonical NGG *shape* only.
"""
import sys
import types
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import mesh_gs  # noqa: E402
import mesh_gs_lower as lower  # noqa: E402
import ngg_ms  # noqa: E402


class FakeInst:
    def __init__(self, name, offset=0, extra=None, srcs=None, dst=()):
        self.name = name
        self.offset = offset
        self.extra = extra or {}
        self.srcs = srcs or []
        self.dst = dst
        self.size = 4

    def text(self):
        return self.name


def src(kind, value):
    return types.SimpleNamespace(kind=kind, value=value)


def s_mov(offset, dst, source):
    return FakeInst("s_mov_b32", offset, srcs=[source],
                    dst=("sgpr", dst, 1))


def s_lshl(offset, dst, source, shift):
    return FakeInst("s_lshl_b32", offset,
                    srcs=[src("sgpr", source), src("const", shift)],
                    dst=("sgpr", dst, 1))


def s_or(offset, dst, a, b):
    return FakeInst("s_or_b32", offset,
                    srcs=[src("sgpr", a), src("sgpr", b)],
                    dst=("sgpr", dst, 1))


def m0_mov(offset, register):
    return FakeInst("s_mov_b32", offset, srcs=[src("sgpr", register)],
                    dst=("special", 124, 1))


def sendmsg(offset, message=9, op=0):
    return FakeInst("s_sendmsg", offset, {"simm16": message | (op << 4)})


def exp(offset, target, enabled=0xF, vsrcs=None):
    return FakeInst("exp", offset,
                    {"target": target, "en": enabled, "done": 1, "compr": 0,
                     "vsrcs": vsrcs or [0, 0, 0, 0]})


def v_mov(offset, dst, source):
    return FakeInst("v_mov_b32_e32", offset, srcs=[source],
                    dst=("vgpr", dst, 1))


def canonical_tail(offset=0x100, shift=12, verts=6, prims=7):
    """s_lshl(sP,12) / s_or(m0) / s_mov m0 / sendmsg MSG_GS_ALLOC_REQ."""
    return [
        s_lshl(offset, 40, prims, shift),
        s_or(offset + 4, 41, 40, verts),
        m0_mov(offset + 8, 41),
        sendmsg(offset + 12),
    ]


def osg1(items):
    return {"elements": len(items), "items": items}


def item(semantic, index, system_value, register, mask, component_type=3):
    return {"semantic": semantic, "semantic_index": index,
            "system_value": system_value, "register": register, "mask": mask,
            "component_type": component_type,
            "components": bin(mask).count("1"),
            "hlsl_semantic": ("SV_Position" if system_value == 1 else None)}


def evidence(insts, osg1_record):
    return {"decoded": True, "control": {"present": True, "prim": 1},
            "osg1": osg1_record, "_instructions": insts,
            "name": "synthetic", "code_sha256": "0" * 64}


DECLARATION = {"numthreads": [64, 1, 1], "output_topology": "triangle",
               "max_vertices": 64, "max_primitives": 64,
               "vertex_count": 64, "primitive_count": 64}


class TraceM0Tests(unittest.TestCase):
    def test_canonical_shape(self):
        facts = ngg_ms.trace_m0(canonical_tail())
        self.assertTrue(facts["canonical"])
        self.assertEqual(facts["verts"]["reg"], "s6")
        self.assertEqual(facts["prims"]["reg"], "s7")
        self.assertEqual(facts["shift"], 12)
        self.assertEqual(facts["alloc_offset"], 0x10c)
        self.assertEqual(facts["m0_offset"], 0x108)

    def test_wrong_shift_is_named(self):
        facts = ngg_ms.trace_m0(canonical_tail(shift=13))
        self.assertFalse(facts["canonical"])
        self.assertIn("s_lshl_b32 by 12", facts["reason"])

    def test_immediate_m0(self):
        insts = [FakeInst("s_mov_b32", 0x10, srcs=[src("const", (9 << 12) | 5)],
                          dst=("special", 124, 1)), sendmsg(0x14)]
        facts = ngg_ms.trace_m0(insts)
        self.assertTrue(facts["canonical"])
        self.assertEqual(facts["verts"]["value"], 5)
        self.assertEqual(facts["prims"]["value"], 9)

    def test_missing_alloc_is_named(self):
        facts = ngg_ms.trace_m0(canonical_tail()[:3])
        self.assertFalse(facts["canonical"])
        self.assertIn("MSG_GS_ALLOC_REQ", facts["reason"])


class FolderTests(unittest.TestCase):
    def test_scalar_and_vector_folding(self):
        insts = [
            s_mov(0, 10, src("const", 0x1F)),
            s_lshl(4, 11, 10, 5),
            s_or(8, 12, 11, 10),
            v_mov(12, 3, src("const", 1)),
            FakeInst("v_bfrev_b32_e32", 16, srcs=[src("vgpr", 3)],
                     dst=("vgpr", 4, 1)),
        ]
        folder = ngg_ms.Folder(insts).run()
        self.assertEqual(folder.sgpr[11], 0x1F << 5)
        self.assertEqual(folder.sgpr[12], (0x1F << 5) | 0x1F)
        self.assertEqual(folder.vgpr[4], 0x80000000)

    def test_bfe_matches_rfc(self):
        insts = [
            s_mov(0, 10, src("const", 0x12345678)),
            FakeInst("s_bfe_u32", 4, srcs=[src("sgpr", 10),
                                           src("const", (8 << 16) | 4)],
                     dst=("sgpr", 11, 1)),
        ]
        folder = ngg_ms.Folder(insts).run()
        self.assertEqual(folder.sgpr[11], (0x12345678 >> 4) & 0xFF)

    def test_unmodelled_write_invalidates(self):
        insts = [
            s_mov(0, 10, src("const", 7)),
            FakeInst("s_buffer_load_dword", 4, srcs=[],
                     dst=("sgpr", 10, 1)),
        ]
        folder = ngg_ms.Folder(insts).run()
        self.assertIsNone(folder.sgpr.get(10))

    def test_export_snapshot_survives_register_reuse(self):
        # v22 = 0x80000000 at the exp; a later write must not change the export.
        insts = [
            FakeInst("v_bfrev_b32_e32", 0x10, srcs=[src("const", 1)],
                     dst=("vgpr", 22, 1)),
            exp(0x14, 20, vsrcs=[22, 0, 0, 0]),
            FakeInst("v_bfe_u32", 0x20, srcs=[src("vgpr", 14),
                                              src("const", 10),
                                              src("const", 10)],
                     dst=("vgpr", 22, 1)),
        ]
        folder = ngg_ms.Folder(insts).run()
        self.assertIsNone(folder.vgpr.get(22))
        self.assertEqual(folder.at_exp[0x14][22], 0x80000000)


class ExportShapeTests(unittest.TestCase):
    def test_register_order_mapping_position_first(self):
        insts = [exp(0x10, 12, vsrcs=[1, 2, 3, 4]),
                 exp(0x14, 32, vsrcs=[5, 6, 7, 8])]
        record = osg1([item("SV_Position", 0, 1, 0, 15),
                       item("TEXCOORD", 0, 0, 1, 15)])
        shape = ngg_ms.export_shape(insts, record)
        sources = [element["source"] for element in shape["elements"]]
        self.assertEqual(sources, ["pos0", "param0"])

    def test_shared_register_keeps_component_masks(self):
        insts = [exp(0x10, 32, vsrcs=[1, 2, 3, 4]),
                 exp(0x14, 33, vsrcs=[5, 6, 7, 8]),
                 exp(0x18, 12, vsrcs=[9, 10, 11, 12])]
        record = osg1([item("TEXCOORD", 1, 0, 0, 0x3),
                       item("TEXCOORD", 5, 0, 0, 0xC),
                       item("SV_Position", 0, 1, 1, 15)])
        shape = ngg_ms.export_shape(insts, record)
        self.assertEqual([e["source"] for e in shape["elements"]],
                         ["param0", "param0", "pos0"])
        self.assertEqual(shape["elements"][1]["mask"], 0xC)

    def test_null_prim_marker_is_dropped(self):
        insts = [
            FakeInst("v_bfrev_b32_e32", 0x10, srcs=[src("const", 1)],
                     dst=("vgpr", 6, 1)),
            exp(0x14, 20, vsrcs=[6, 0, 0, 0]),
            v_mov(0x18, 7, src("const", 0x00080201)),
            exp(0x1C, 20, vsrcs=[7, 0, 0, 0]),
        ]
        record = osg1([item("SV_Position", 0, 1, 0, 15)])
        shape = ngg_ms.export_shape(insts, record)
        self.assertEqual(len(shape["prim_exports"]), 2)
        self.assertTrue(shape["prim_exports"][0]["null_marker"])
        self.assertEqual(len(shape["real_prim_exports"]), 1)
        self.assertEqual(shape["real_prim_exports"][0]["value"], 0x00080201)


class LowerNggTests(unittest.TestCase):
    def _evidence(self, extra_insts=(), record=None):
        insts = list(canonical_tail()) + list(extra_insts)
        record = record or osg1([item("SV_Position", 0, 1, 0, 15),
                                 item("TEXCOORD", 0, 0, 1, 15)])
        return evidence(insts, record)

    def test_shape_module_is_labelled_and_uses_the_canonical_lowering(self):
        insts = [v_mov(0x200, 1, src("const", 0x3F800000)),
                 v_mov(0x204, 2, src("const", 0)),
                 v_mov(0x208, 3, src("const", 0)),
                 v_mov(0x20C, 4, src("const", 0x3F800000)),
                 v_mov(0x210, 5, src("const", 0x3F000000)),
                 exp(0x214, 12, vsrcs=[1, 2, 3, 4]),
                 exp(0x218, 32, vsrcs=[5, 5, 5, 5]),
                 v_mov(0x21C, 9, src("const", 0x00080201)),
                 exp(0x220, 20, vsrcs=[9, 0, 0, 0])]
        result = ngg_ms.lower_ngg(self._evidence(insts), dict(DECLARATION))
        self.assertEqual(result["status"], "shape")
        self.assertEqual(result["gate"], "ngg-shape-v1")
        body = result["hlsl_body"]
        self.assertIn("SetMeshOutputCounts(ngg_verts, ngg_prims)", body)
        self.assertIn("ngg_ballot64", body)
        self.assertIn("prims[lane] = uint3(", body)
        self.assertIn("0x00080201u", body)
        self.assertIn("0x3f800000u", body)
        self.assertEqual(result["payload_resolved"], 8)
        self.assertEqual(result["payload_components"], 8)
        self.assertEqual(result["real_prim_exports"], 1)
        self.assertIn("m0=(prims<<12)|verts", result["summary"])

    def test_missing_runtime_counts_refuse(self):
        declaration = dict(DECLARATION)
        declaration.pop("vertex_count")
        insts = [v_mov(0x200, 1, src("const", 0x3F800000)),
                 exp(0x204, 12, vsrcs=[1, 1, 1, 1]),
                 v_mov(0x208, 2, src("const", 0x3F000000)),
                 exp(0x20C, 32, vsrcs=[2, 2, 2, 2]),
                 v_mov(0x210, 9, src("const", 0x00080201)),
                 exp(0x214, 20, vsrcs=[9, 0, 0, 0])]
        result = ngg_ms.lower_ngg(self._evidence(insts), declaration)
        self.assertEqual(result["status"], "refused")
        self.assertEqual(result["refusals"][0]["code"],
                         "ms.ngg_runtime_metadata_missing")

    def test_multiple_real_prims_refuse(self):
        insts = [v_mov(0x200, 9, src("const", 0x00080201)),
                 exp(0x204, 20, vsrcs=[9, 0, 0, 0]),
                 v_mov(0x208, 10, src("const", 0x00080402)),
                 exp(0x20C, 20, vsrcs=[10, 0, 0, 0])]
        result = ngg_ms.lower_ngg(self._evidence(insts), dict(DECLARATION))
        self.assertEqual(result["status"], "refused")
        codes = {refusal["code"] for refusal in result["refusals"]}
        self.assertIn("ms.ngg_multiple_prim_exports", codes)

    def test_unmapped_output_register_refuses(self):
        record = osg1([item("SV_Position", 0, 1, 0, 15),
                       item("TEXCOORD", 0, 0, 4, 15)])
        result = ngg_ms.lower_ngg(
            evidence(list(canonical_tail()) + [exp(0x200, 12, vsrcs=[1, 2, 3, 4])],
                     record), dict(DECLARATION))
        self.assertEqual(result["status"], "refused")
        self.assertEqual(result["refusals"][0]["code"],
                         "ms.ngg_export_register_unmapped")

    def test_missing_position_export_refuses(self):
        insts = [exp(0x200, 12, enabled=0)]
        result = ngg_ms.lower_ngg(self._evidence(insts), dict(DECLARATION))
        self.assertEqual(result["status"], "refused")
        self.assertEqual(result["refusals"][0]["code"],
                         "ms.ngg_position_export_missing")

    def test_launch_shape_must_be_one_wave(self):
        declaration = dict(DECLARATION)
        declaration["numthreads"] = [128, 1, 1]
        result = ngg_ms.lower_ngg(self._evidence(), declaration)
        self.assertEqual(result["status"], "refused")
        self.assertIn("ms.ngg_launch_shape_mismatch",
                      {refusal["code"] for refusal in result["refusals"]})

    def test_counts_above_max_refuse(self):
        declaration = dict(DECLARATION)
        declaration["vertex_count"] = 128
        result = ngg_ms.lower_ngg(self._evidence(), declaration)
        self.assertEqual(result["status"], "refused")
        self.assertIn("ms.ngg_runtime_metadata_invalid",
                      {refusal["code"] for refusal in result["refusals"]})

    def test_non_float_component_type_refuses(self):
        record = osg1([item("SV_Position", 0, 1, 0, 15),
                       item("TEXCOORD", 0, 0, 1, 15, component_type=6)])
        result = ngg_ms.lower_ngg(
            evidence(list(canonical_tail()) + [exp(0x200, 12, vsrcs=[1, 2, 3, 4])],
                     record), dict(DECLARATION))
        self.assertEqual(result["status"], "refused")
        self.assertIn("ms.ngg_component_type",
                      {refusal["code"] for refusal in result["refusals"]})

    def test_describe_reports_shape_facts(self):
        described = ngg_ms.describe(self._evidence())
        self.assertTrue(described["m0"]["canonical"])
        self.assertEqual(described["elements"][0]["source"], "pos0")
        self.assertEqual(described["elements"][1]["source"], "param0")


class LowerMeshIntegrationTests(unittest.TestCase):
    def test_lower_mesh_emits_shape_module(self):
        insts = list(canonical_tail()) + [
            v_mov(0x200, 1, src("const", 0x3F800000)),
            exp(0x204, 12, vsrcs=[1, 1, 1, 1]),
            v_mov(0x208, 2, src("const", 0x3F000000)),
            exp(0x20C, 32, vsrcs=[2, 2, 2, 2]),
            v_mov(0x210, 9, src("const", 0x00080201)),
            exp(0x214, 20, vsrcs=[9, 0, 0, 0]),
        ]
        record = osg1([item("SV_Position", 0, 1, 0, 15),
                       item("TEXCOORD", 0, 0, 1, 15)])
        result = lower.lower_mesh(evidence(insts, record), dict(DECLARATION),
                                  None, None, ngg_fallback=True)
        self.assertEqual(result["status"], "shape")
        self.assertIn("NGG_SHAPE_V1", result["hlsl"])
        self.assertIn("groupshared uint g_ngg_stage", result["hlsl"])
        self.assertIn("[outputtopology(\"triangle\")]", result["hlsl"])
        self.assertFalse(result["semantic_equivalence"])
        self.assertEqual(result["gate"], "ngg-shape-v1")

    def test_without_fallback_or_body_refuses(self):
        insts = list(canonical_tail()) + [exp(0x200, 12, vsrcs=[1, 2, 3, 4])]
        record = osg1([item("SV_Position", 0, 1, 0, 15)])
        result = lower.lower_mesh(evidence(insts, record), dict(DECLARATION),
                                  None, None, ngg_fallback=False)
        self.assertEqual(result["status"], "refused")
        self.assertIn("ms.body_not_lowered",
                      {refusal["code"] for refusal in result["refusals"]})


@unittest.skipUnless(mesh_gs.DEFAULT_ARCHIVE.is_file() and
                     mesh_gs.DEFAULT_PROGRAMS.is_file(),
                     "shipped archive not present")
class ArchiveTests(unittest.TestCase):
    """Bounded read-only check against the first unique shipped ms_6_6."""

    @classmethod
    def setUpClass(cls):
        import mmap
        rows = mesh_gs.read_tsv(mesh_gs.DEFAULT_PROGRAMS)
        cls.row = mesh_gs.unique_programs(rows, "ms")[0]
        with mesh_gs.DEFAULT_ARCHIVE.open("rb") as file, mmap.mmap(
                file.fileno(), 0, access=mmap.ACCESS_READ) as data:
            cls.facts = lower.probe_container(data, cls.row)
        cls.decoded = lower.decode_code(cls.facts["code"])
        cls.evidence = lower.ms_evidence(cls.facts, cls.decoded)

    def test_canonical_m0_and_single_real_prim(self):
        facts = ngg_ms.trace_m0(self.decoded["instructions"])
        self.assertTrue(facts["canonical"])
        shape = ngg_ms.export_shape(self.decoded["instructions"],
                                    self.facts["osg1"])
        self.assertEqual(len(shape["real_prim_exports"]), 1)
        self.assertTrue(any(element["source_present"]
                            for element in shape["elements"]
                            if element["system_value"] == 1))

    def test_shape_lowering_validates_with_dxc(self):
        dxc = lower.tr.find_dxc(None)
        result = lower.lower_mesh(self.evidence, dict(DECLARATION), None, dxc,
                                  ngg_fallback=True)
        self.assertEqual(result["status"], "shape")
        if dxc:
            self.assertTrue(result["validation"]["validated"],
                            result["validation"]["detail"])
        else:
            self.assertFalse(result["validation"]["validated"])


if __name__ == "__main__":
    unittest.main()
