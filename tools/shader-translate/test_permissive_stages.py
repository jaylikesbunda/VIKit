"""Controls for the all-stage permissive (UNVERIFIED) emitter.

The fixtures here are synthetic signature/container facts.  They exercise the
refusal boundaries and the emitted module shape; they are not shipped programs
and they prove no shipped-shader behaviour, GPU output or PSO admission.
"""
import argparse
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import permissive_stages as ps  # noqa: E402
import pso_check  # noqa: E402
import rdna2  # noqa: E402
import translate as tr  # noqa: E402

TRANSLATE = HERE / "translate.py"
ARCHIVE = Path(r"./package/shaders.rpf")
PROGRAMS = Path(r"./extract/shader-xdat/programs.tsv")


def E(semantic_hash, index=0, system=0, component=3, register=0, mask=0xF, stream=0):
    """One synthetic ISG1/OSG1 element."""
    return {"semantic_name": semantic_hash, "semantic_index": index,
            "system_value": system, "component_type": component,
            "register": register, "mask": mask, "stream": stream}


def SIG(*items):
    return {"elements": len(items), "items": list(items)}


def facts(stage, *, isg=None, osg=None, thread_group=None, decoded=True,
          refusal=None, listing=None, container_ok=True, container_error=None):
    return {
        "name": f"synthetic_{stage}",
        "payload_offset": "0x100",
        "code_sha256": "ab" * 32,
        "profile": f"{stage}_6_6",
        "stage": stage,
        "container_ok": container_ok,
        "container_error": container_error,
        "program_kind": "xdat_nobc",
        "parts": ["DXIL", "HASH", "ISG1", "OSG1", "PRIV", "PSV0", "SFI0"],
        "isg1": isg,
        "osg1": osg,
        "psg1": None,
        "psv0_bindings": [],
        "thread_group": thread_group,
        "abi": None,
        "decoded": decoded,
        "instruction_count": len(listing or []),
        "refusal": refusal,
        "listing": listing or [],
    }


VS_FACTS = facts(
    "vs",
    isg=SIG(E(40, system=6, component=1, mask=1, register=0)),
    osg=SIG(E(72, system=1, mask=0xF, register=0),
            E(84, system=0, mask=0x3, register=1)),
    listing=[(0, 4, "s_inst_prefetch"), (4, 4, "s_endpgm")])
PS_FACTS = facts(
    "ps",
    isg=SIG(E(72, system=1, mask=0xF, register=0),
            E(84, system=0, mask=0x3, register=1)),
    osg=SIG(E(40, system=64, index=0, mask=0xF, register=0),
            E(40, system=65, index=0, mask=1, register=0xFFFFFFFF)))
CS_FACTS = facts("cs", thread_group=[64, 1, 1],
                 listing=[(0, 4, "s_endpgm")])
GS_FACTS = facts(
    "gs",
    isg=SIG(E(72, system=1, mask=0xF, register=0),
            E(84, system=0, mask=0x3, register=1)),
    osg=SIG(E(168, system=1, mask=0xF, register=0),
            E(180, system=0, index=0, component=1, mask=1, register=1),
            E(180, system=0, index=1, mask=0xF, register=2)),
    decoded=False, refusal="unsupported at +0x000c: SOP2 op 0x25")
MS_FACTS = facts(
    "ms",
    isg=SIG(),
    osg=SIG(E(328, index=0, mask=0xF, register=0),
            E(328, index=1, mask=0x3, register=1),
            E(328, index=5, mask=0xC, register=1),
            E(151, system=1, mask=0xF, register=8)),
    decoded=False, refusal="unsupported at +0x03fc: VOP1 op 0x35")

ALL = {"vs": VS_FACTS, "ps": PS_FACTS, "cs": CS_FACTS,
       "gs": GS_FACTS, "ms": MS_FACTS}


_UNSET = object()


def build(stage, *, isg=_UNSET, osg=_UNSET, **overrides):
    base = dict(ALL[stage])
    if isg is not _UNSET:
        base["isg1"] = isg
    if osg is not _UNSET:
        base["osg1"] = osg
    base.update(overrides)
    return ps.build_module(stage, base)


class StageSelectionTests(unittest.TestCase):
    def test_stage_of_profiles(self):
        for stage in ps.STAGES:
            self.assertEqual(ps.stage_of(f"{stage}_6_6"), stage)
        self.assertEqual(ps.stage_of("hs_6_6"), "hs")
        self.assertEqual(ps.stage_of(""), "")

    def test_every_stage_builds(self):
        for stage in ps.STAGES:
            hlsl, info = build(stage)
            self.assertEqual(info["stage"], stage)
            self.assertEqual(info["profile"], ps.STAGE_PROFILES[stage])
            self.assertTrue(info["unverified"])
            self.assertFalse(info["strict_admission"])
            self.assertFalse(info["semantic_equivalence"])

    def test_unknown_stage_is_refused(self):
        with self.assertRaisesRegex(ValueError, "not one of"):
            ps.build_module("hs", facts("hs"))

    def test_stage_list_parsing(self):
        self.assertEqual(ps._parse_stages("vs,ps"), ("vs", "ps"))
        self.assertEqual(ps._parse_stages("ms"), ("ms",))
        with self.assertRaises(argparse.ArgumentTypeError):
            ps._parse_stages("vs,hs")


class MissingMetadataTests(unittest.TestCase):
    def test_gs_missing_topology_and_stream_out(self):
        hlsl, info = build("gs")
        text = "\n".join(info["missing_metadata"])
        self.assertIn("input primitive topology", text)
        self.assertIn("output topology", text)
        self.assertIn("maxvertexcount", text)
        self.assertIn("stream-out", text)
        self.assertIn("point/1", "\n".join(info["conservative_comments"]))
        self.assertIn("MISSING METADATA: output topology", hlsl)

    def test_ms_missing_launch_and_payload(self):
        hlsl, info = build("ms")
        text = "\n".join(info["missing_metadata"])
        self.assertIn("numthreads", text)
        self.assertIn("output topology", text)
        self.assertIn("amplification-stage payload", text)
        self.assertIn("DispatchMesh", text)
        self.assertIn("1x1x1 point", "\n".join(info["conservative_comments"]))
        self.assertIn("MISSING METADATA: numthreads", hlsl)

    def test_vs_without_output_signature_uses_fallback(self):
        hlsl, info = build("vs", osg=None)
        self.assertIn("SV_Position", hlsl)
        self.assertIn("OSG1 output signature is absent",
                      "\n".join(info["missing_metadata"]))

    def test_cs_without_thread_group_uses_conservative_fallback(self):
        hlsl, info = build("cs", thread_group=None)
        self.assertIn("[numthreads(1, 1, 1)]", hlsl)
        self.assertIn("PSV0 thread group is absent",
                      "\n".join(info["missing_metadata"]))
        self.assertTrue(info["conservative_comments"])

    def test_cs_thread_group_comes_from_psv0(self):
        hlsl, _info = build("cs", thread_group=[64, 2, 1])
        self.assertIn("[numthreads(64, 2, 1)]", hlsl)


class ModuleSyntaxTests(unittest.TestCase):
    def test_all_stage_modules_are_labelled_and_structural(self):
        for stage in ps.STAGES:
            hlsl, _info = build(stage)
            self.assertIn(tr.PERMISSIVE_MARKER, hlsl.splitlines())
            self.assertIn(ps.STAGE_MARKER, hlsl.splitlines())
            self.assertIn("PERMISSIVE UNVERIFIED", hlsl)
            self.assertNotIn("#error", hlsl)
            self.assertNotIn("LENIENT", hlsl)
            self.assertNotIn("register(", hlsl)
            ok, detail = ps.structural_validate(hlsl, stage)
            self.assertTrue(ok, f"{stage}: {detail}")

    def test_vs_uses_isg1_osg1_semantics(self):
        hlsl, _info = build("vs")
        self.assertIn("SV_VertexID", hlsl)
        self.assertIn("SV_Position", hlsl)
        self.assertIn("VICE_S00000054_0", hlsl)

    def test_ps_uses_target_and_depth(self):
        hlsl, _info = build("ps")
        self.assertIn("SV_Target0", hlsl)
        self.assertIn("SV_Depth", hlsl)

    def test_gs_uses_conservative_point_attributes(self):
        hlsl, _info = build("gs")
        self.assertIn("[maxvertexcount(1)]", hlsl)
        self.assertIn("point VICE_GSInput input[1]", hlsl)
        self.assertIn("inout PointStream<VICE_GSOutput>", hlsl)
        self.assertIn("stream.Append(output);", hlsl)
        self.assertNotIn("TriangleStream", hlsl)

    def test_ms_uses_conservative_mesh_attributes(self):
        hlsl, _info = build("ms")
        self.assertIn("[numthreads(1, 1, 1)]", hlsl)
        self.assertIn('[outputtopology("point")]', hlsl)
        self.assertIn("out vertices VICE_MSOutput", hlsl)
        self.assertIn("out indices uint3", hlsl)
        self.assertIn("out primitives VICE_MSPrimitive", hlsl)
        self.assertIn("SetMeshOutputCounts(1, 0);", hlsl)

    def test_decoded_module_lists_instructions(self):
        hlsl, _info = build("cs")
        self.assertIn("STUB BODY", hlsl)
        self.assertIn("// +0x0000  s_endpgm", hlsl)

    def test_container_only_module_lists_no_instructions(self):
        hlsl, info = build("gs")
        self.assertEqual(info["permissive_class"], "container-only")
        self.assertIn("container-only skeleton", hlsl)
        self.assertIn("decoder refusal: unsupported at +0x000c: SOP2 op 0x25", hlsl)
        self.assertNotIn("// +0x0000", hlsl)

    def test_ps_output_system_value_is_demoted_to_target(self):
        osg = SIG(E(40, system=1, mask=0xF, register=0))
        hlsl, info = build("ps", osg=osg)
        self.assertIn("SV_Target0", hlsl)
        self.assertIn("emitted as an SV_Target",
                      "\n".join(info["signature_notes"]))

    def test_invalid_stage_system_value_is_demoted_to_user_semantic(self):
        isg = SIG(E(40, system=1, mask=0xF, register=0))
        hlsl, info = build("vs", isg=isg)
        self.assertIn("not a valid vs in HLSL system semantic", "\n".join(info["signature_notes"]))
        self.assertIn("VICE_S00000028_0", hlsl)

    def test_duplicate_semantics_get_a_unique_suffix(self):
        osg = SIG(E(84, index=0, mask=0xF, register=0),
                  E(84, index=0, mask=0xF, register=1))
        hlsl, _info = build("vs", osg=osg)
        self.assertIn("VICE_S00000054_0_D1", hlsl)


class AdmissionClassTests(unittest.TestCase):
    def test_decoded_and_container_only_are_distinct(self):
        _, decoded = build("cs")
        _, skeleton = build("gs")
        self.assertEqual(decoded["permissive_class"], "decoded")
        self.assertEqual(skeleton["permissive_class"], "container-only")
        self.assertTrue(decoded["decoded"])
        self.assertFalse(skeleton["decoded"])

    def test_unparsed_container_is_refused(self):
        bad = facts("vs", container_ok=False, container_error="no wrapper")
        with self.assertRaisesRegex(ValueError, "container was not parsed"):
            ps.build_module("vs", bad)

    def test_signature_shape_ignores_refusal_but_tracks_signatures(self):
        a = dict(GS_FACTS, refusal="unsupported at +0x1: VOP1 op 0x35")
        b = dict(GS_FACTS, refusal="unsupported at +0x2: SOP2 op 0x25")
        c = dict(GS_FACTS, osg1=SIG(E(1, mask=0xF, register=0)))
        self.assertEqual(ps.signature_shape(a), ps.signature_shape(b))
        self.assertNotEqual(ps.signature_shape(a), ps.signature_shape(c))


class ValidationTests(unittest.TestCase):
    def test_structural_rejects_error_and_placeholders(self):
        hlsl, _info = build("vs")
        for bad, needle in (
                (hlsl.replace(tr.PERMISSIVE_MARKER, "// x"), "legacy permissive"),
                (hlsl.replace(ps.STAGE_MARKER, "// x"), "all-stage permissive"),
                (hlsl.replace("VICE_VSOutput main(", "void main("), "entry point"),
                (hlsl + "\n#error nope\n", "#error"),
                (hlsl + "\n// LENIENT UNVERIFIED\n", "LENIENT"),
                (hlsl + "\nRWTexture2D<float4> t : register(u0);\n", "resource binding")):
            ok, detail = ps.structural_validate(bad, "vs")
            self.assertFalse(ok, needle)
            self.assertIn(needle, detail)

    def test_structural_rejects_bad_numthreads(self):
        hlsl, _info = build("cs")
        ok, detail = ps.structural_validate(
            hlsl.replace("[numthreads(64, 1, 1)]", "[numthreads(2048, 1, 1)]"), "cs")
        self.assertFalse(ok)
        self.assertIn("invalid numthreads", detail)

    def test_validation_falls_back_to_structural_without_dxc(self):
        hlsl, _info = build("gs")
        with patch.object(tr, "find_dxc", return_value=None):
            record = ps.validate_module(hlsl, "gs")
        self.assertTrue(record["validated"], record)
        self.assertEqual(record["tool"], "structural")
        self.assertIn("dxc not found", record["detail"])
        self.assertFalse(record["strict_admission"])
        self.assertFalse(record["semantic_equivalence"])
        self.assertTrue(record["unverified"])

    def test_dxc_compiles_each_stage_when_available(self):
        if tr.find_dxc() is None:
            self.skipTest("dxc not available")
        for stage in ps.STAGES:
            hlsl, _info = build(stage)
            record = ps.validate_module(hlsl, stage)
            self.assertTrue(record["validated"], f"{stage}: {record['detail']}")
            self.assertEqual(record["tool"], "dxc")
            self.assertFalse(record["strict_admission"])

    def test_validate_texts_collapses_duplicate_text(self):
        hlsl, _info = build("cs")
        jobs = [("a", hlsl, "cs"), ("a", hlsl, "cs")]
        with patch.object(ps, "validate_module", wraps=ps.validate_module) as spy:
            results = ps._validate_texts(jobs, None, workers=1)
        self.assertEqual(len(results), 1)
        self.assertEqual(spy.call_count, 1)


class StrictRefusalTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, stage):
        hlsl, info = build(stage)
        directory = self.root / stage
        paths = ps.write_artifact(directory, ALL[stage], hlsl, info)
        return directory, paths

    def test_artifact_never_writes_a_runnable_binding(self):
        for stage in ps.STAGES:
            directory, _paths = self.write(stage)
            self.assertFalse((directory / "resources.json").exists())
            self.assertFalse((directory / "binding.txt").exists())
            proof = json.loads((directory / "translation.json").read_text(encoding="utf-8"))
            self.assertEqual((proof["gate"], proof["mode"]),
                             (ps.STAGE_GATE, ps.STAGE_MODE))
            self.assertFalse(proof["strict_admission"])
            self.assertFalse(proof["semantic_equivalence"])
            self.assertTrue(proof["permissive"])
            self.assertFalse(tr.strict_proof_ok(proof))

    def test_strict_verify_refuses_every_stage(self):
        for stage in ps.STAGES:
            directory, _paths = self.write(stage)
            proc = subprocess.run(
                [sys.executable, str(TRANSLATE), "verify", str(directory)],
                cwd=HERE, capture_output=True, text=True, timeout=120)
            self.assertEqual(proc.returncode, 3, f"{stage}: {proc.stdout}{proc.stderr}")
            self.assertIn("permissive", proc.stdout.lower())

    def test_runner_proof_gate_refuses_every_stage(self):
        # Mirror of d3d12_run's proof gate, kept in sync by a source check.
        def runner_accepts(ptext):
            strict = ('"gate": "strict-v1"' in ptext
                      and '"mode": "strict"' in ptext)
            trig = ('"gate": "experimental-trig-v1"' in ptext
                    and '"mode": "experimental-trig"' in ptext)
            if "LENIENT" in ptext or "PERMISSIVE" in ptext or strict == trig:
                return False
            return strict or trig

        for stage in ps.STAGES:
            directory, _paths = self.write(stage)
            ptext = (directory / "translation.json").read_text(encoding="utf-8")
            self.assertFalse(runner_accepts(ptext), stage)
        src = (HERE / "d3d12_run.cpp").read_text(encoding="utf-8")
        self.assertIn('ptext.find("PERMISSIVE")', src)
        self.assertIn("permissive-v1", src)
        self.assertIn("strict-v1", src)

    def test_pso_preflight_stops_at_missing_resources(self):
        directory, _paths = self.write("cs")
        record = pso_check.check_case(None, None, directory, 0,
                                      self.root / "case", False)
        self.assertEqual(record["stages"]["input"]["result"], "fail")
        self.assertIn("resources.json", record["stages"]["input"]["detail"])


class ReportTests(unittest.TestCase):
    def test_first_refusal_bucket(self):
        self.assertEqual(
            ps._first_refusal_bucket({"refusal": "unsupported at +0x000c: SOP2 op 0x25"}),
            "SOP2 op 0x25")
        self.assertEqual(
            ps._first_refusal_bucket({"refusal": "unsupported at +0x03fc: VOP1 op 0x35 x"}),
            "VOP1 op 0x35")
        self.assertEqual(ps._first_refusal_bucket({"refusal": None}), "none")
        self.assertEqual(ps._first_refusal_bucket({"refusal": "other"}), "other")

    def test_markdown_states_zero_strict_admissions(self):
        report = {
            "stages": ["vs"], "totals": {
                "native_programs": 1, "unique_code_spans": 1, "containers_parsed": 1,
                "decoded": 1, "permissive_decoded_modules": 1,
                "permissive_decoded_validated_dxc": 1, "container_only_spans": 0,
                "container_only_signature_groups": 0,
                "container_only_validated_dxc": 0},
            "per_stage": {"vs": {
                "stage_label": "vertex", "profile": "vs_6_6", "native_programs": 1,
                "unique_code_spans": 1, "containers_parsed": 1, "decoded": 1,
                "permissive_decoded_modules": 1, "permissive_decoded_validated_dxc": 1,
                "container_only_spans": 0, "container_only_signature_groups": 0,
                "container_only_validated_dxc": 0, "first_decode_refusal": {},
                "container_error_examples": {}, "structural_failures": [],
                "dxc_failures": [], "missing_metadata": {}}}}
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "out.md"
            ps.write_markdown(path, report)
            text = path.read_text(encoding="utf-8")
        self.assertIn("strict_admissions", text)
        self.assertIn("| vertex (`vs_6_6`) |", text)


@unittest.skipUnless(ARCHIVE.is_file() and PROGRAMS.is_file(),
                     "shipped archive/programs.tsv not present")
class RealContainerTests(unittest.TestCase):
    """Five real container loads, one per stage.  Read-only."""

    def test_one_real_program_per_stage(self):
        import csv
        import mmap

        rows = list(csv.DictReader(PROGRAMS.open(encoding="utf-8", newline=""),
                                   delimiter="\t"))
        picked = {}
        for row in rows:
            stage = ps.stage_of(row["profile"])
            if stage in ps.STAGES and stage not in picked:
                picked[stage] = row
            if len(picked) == len(ps.STAGES):
                break
        self.assertEqual(set(picked), set(ps.STAGES))
        with ARCHIVE.open("rb") as f, mmap.mmap(f.fileno(), 0,
                                                access=mmap.ACCESS_READ) as data:
            for stage, row in picked.items():
                found = ps.collect_facts(data, row)
                self.assertTrue(found["container_ok"], found.get("container_error"))
                self.assertEqual(found["code_sha256"], row["code_sha256"])
                self.assertIn("ISG1", found["parts"])
                self.assertIn("OSG1", found["parts"])
                hlsl, info = ps.build_module(stage, found)
                ok, detail = ps.structural_validate(hlsl, stage)
                self.assertTrue(ok, f"{stage}: {detail}")
                self.assertEqual(info["permissive_class"],
                                 "decoded" if found["decoded"] else "container-only")


if __name__ == "__main__":
    unittest.main()
