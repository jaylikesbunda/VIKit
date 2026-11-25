"""Controls for the permissive tier and descriptor provenance const folding.

These tests are synthetic.  They check refusal boundaries, not shipped-shader
output or GPU behaviour.
"""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "shader-decode"))
sys.path.insert(0, str(HERE))
import blocker_census as census  # noqa: E402
import image_1d_selftest as fixture  # noqa: E402
import pso_check  # noqa: E402
import rdna2  # noqa: E402
import tier_summary  # noqa: E402
import translate as tr  # noqa: E402

TRANSLATE = HERE / "translate.py"


def S(reg, count=1):
    return ("sgpr", reg, count)


def C(value):
    return rdna2.Opnd("const", value)


def G(reg):
    return rdna2.Opnd("sgpr", reg)


def provenance_program(soffset=None, soffset_setup=None, partial_copy=False):
    """Hand-built scalar/buffer stream for provenance tests (no encoding)."""
    insts = [
        rdna2.Inst(0, 4, "SOP1", 0x03, "s_mov_b32", dst=S(1), srcs=[C(0)],
                   extra={"pair": False}),
        rdna2.Inst(4, 4, "SOP1", 0x03, "s_mov_b32", dst=S(2), srcs=[C(0x40)],
                   extra={"pair": False}),
    ]
    insts += soffset_setup or []
    insts.append(rdna2.Inst(12, 8, "SMEM", 0x02, "s_load_dwordx4", dst=S(4, 4),
                            extra={"sbase": 0, "imm": 0x100, "buffer": False,
                                   "soffset": soffset}))
    copy = 2 if partial_copy else 4
    for k in range(copy):
        insts.append(rdna2.Inst(20 + 4 * k, 4, "SOP1", 0x03, "s_mov_b32",
                                dst=S(8 + k), srcs=[G(4 + k)], extra={"pair": False}))
    insts += [
        rdna2.Inst(40, 8, "MUBUF", 0x00, "buffer_load_dword", dst=S(20),
                   extra={"srsrc": 8}),
        rdna2.Inst(48, 8, "SMEM", 0x03, "s_load_dwordx8", dst=S(16, 8),
                   extra={"sbase": 0, "imm": 0x200, "buffer": False, "soffset": None}),
        rdna2.Inst(56, 12, "MIMG", 0x08, "image_store",
                   extra={"srsrc": 16, "dim": 1}),
    ]
    return insts


PROV_META = {"psv0_bindings": [
    {"type": 3, "space": 1, "low": 100, "high": 100, "kind": 10},
    {"type": 6, "space": 1, "low": 200, "high": 200, "kind": 2},
]}


def runner_accepts(ptext):
    """Mirror of the d3d12_run proof gate (kept in sync by a source check)."""
    strict = ('"gate": "strict-v1"' in ptext and '"mode": "strict"' in ptext)
    trig = ('"gate": "experimental-trig-v1"' in ptext
            and '"mode": "experimental-trig"' in ptext)
    if "LENIENT" in ptext or "PERMISSIVE" in ptext or strict == trig:
        return False
    return strict or trig


class FoldTests(unittest.TestCase):
    def fold(self, inst, prov):
        return tr.fold_scalar_const(inst, prov)

    def test_exact_32_bit_folds(self):
        prov = {2: ("const", 0x40)}
        add = rdna2.Inst(0, 4, "SOP2", 0x00, "s_add_u32", dst=S(3),
                         srcs=[G(2), C(0x20)], extra={"pair": False})
        shl = rdna2.Inst(0, 4, "SOP2", 0x1E, "s_lshl_b32", dst=S(3),
                         srcs=[G(2), C(4)], extra={"pair": False})
        ashr = rdna2.Inst(0, 4, "SOP2", 0x22, "s_ashr_i32", dst=S(3),
                          srcs=[C(0xFFFFFFF0), C(1)], extra={"pair": False})
        mul = rdna2.Inst(0, 4, "SOP2", 0x26, "s_mul_i32", dst=S(3),
                         srcs=[G(2), C(3)], extra={"pair": False})
        movk = rdna2.Inst(0, 4, "SOPK", 0x00, "s_movk_i32", dst=S(3),
                          extra={"simm16": 0xFFFE})
        addk = rdna2.Inst(0, 4, "SOPK", 0x0F, "s_addk_i32", dst=S(3),
                          extra={"simm16": 0x0002})
        brev = rdna2.Inst(0, 4, "SOP1", 0x0B, "s_brev_b32", dst=S(3),
                          srcs=[C(1)], extra={"pair": False})
        self.assertEqual(self.fold(add, prov), 0x60)
        self.assertEqual(self.fold(shl, prov), 0x400)
        self.assertEqual(self.fold(ashr, prov), 0xFFFFFFF8)
        self.assertEqual(self.fold(mul, prov), 0xC0)
        self.assertEqual(self.fold(movk, {}), 0xFFFFFFFE)
        self.assertEqual(self.fold(addk, {3: ("const", 0x40)}), 0x42)
        self.assertEqual(self.fold(brev, {}), 0x80000000)

    def test_scc_dependent_forms_are_not_folded(self):
        prov = {2: ("const", 1)}
        for enc, op, name in (("SOP2", 0x04, "s_addc_u32"),
                              ("SOP2", 0x05, "s_subb_u32"),
                              ("SOP2", 0x0A, "s_cselect_b32")):
            inst = rdna2.Inst(0, 4, enc, op, name, dst=S(3),
                              srcs=[G(2), C(1)], extra={"pair": False})
            self.assertIsNone(self.fold(inst, prov), name)

    def test_pair_forms_are_not_folded(self):
        inst = rdna2.Inst(0, 4, "SOP2", 0x0F, "s_and_b64", dst=S(2, 2),
                          srcs=[C(0xFFFFFFFF), C(0xFFFFFFFF)], extra={"pair": True})
        self.assertIsNone(self.fold(inst, {}))


class ProvenanceTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        path = Path(self.tmp.name)
        fixture.write(path, False)
        d = path / "image_1d_load"
        self.abi = rdna2.launch_abi((d / "fssm.bin").read_bytes())

    def tearDown(self):
        self.tmp.cleanup()

    def test_const_folded_soffset_maps_to_static_offset(self):
        setup = [rdna2.Inst(8, 4, "SOP2", 0x00, "s_add_u32", dst=S(3),
                            srcs=[G(2), C(0x20)], extra={"pair": False})]
        resources = tr.map_resources(PROV_META, provenance_program(soffset=3, soffset_setup=setup),
                                     self.abi)
        buffer = next(r for r in resources if r["cls"] == "buffer")
        self.assertEqual(buffer["key"], (0, 0x160))

    def test_non_constant_soffset_is_refused(self):
        setup = [rdna2.Inst(8, 4, "SOP1", 0x03, "s_mov_b32", dst=S(3),
                            srcs=[G(0)], extra={"pair": False})]
        with self.assertRaisesRegex(tr.Refused, "dynamic soffset"):
            tr.map_resources(PROV_META, provenance_program(soffset=3, soffset_setup=setup),
                             self.abi)

    def test_copied_vsharp_provenance_is_accepted(self):
        resources = tr.map_resources(PROV_META, provenance_program(), self.abi)
        buffer = next(r for r in resources if r["cls"] == "buffer")
        self.assertEqual(buffer["key"], (0, 0x100))

    def test_partial_vsharp_copy_is_refused(self):
        with self.assertRaisesRegex(tr.Refused, "not one V#"):
            tr.map_resources(PROV_META, provenance_program(partial_copy=True), self.abi)

    def shadow(self, insts):
        blockers = {}
        stream = [(ins.offset, b"\x00\x00\x00\x00", ins) for ins in insts]
        census.shadow_resource_gates(PROV_META, self.abi, stream, blockers)
        return blockers

    def test_census_shadow_agrees_on_folded_soffset_and_copied_vsharp(self):
        setup = [rdna2.Inst(8, 4, "SOP2", 0x00, "s_add_u32", dst=S(3),
                            srcs=[G(2), C(0x20)], extra={"pair": False})]
        self.assertEqual(self.shadow(provenance_program(soffset=3, soffset_setup=setup)), {})
        self.assertEqual(self.shadow(provenance_program()), {})

    def test_census_shadow_refuses_non_constant_soffset_and_partial_copy(self):
        setup = [rdna2.Inst(8, 4, "SOP1", 0x03, "s_mov_b32", dst=S(3),
                            srcs=[G(0)], extra={"pair": False})]
        self.assertIn("descriptor dynamic soffset",
                      self.shadow(provenance_program(soffset=3, soffset_setup=setup)))
        self.assertIn("descriptor buffer base not one V#",
                      self.shadow(provenance_program(partial_copy=True)))


class PermissiveTierTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.path = Path(self.tmp.name)
        fixture.write(self.path, False)
        self.dir = self.path / "image_1d_load"
        meta = json.loads((self.dir / "meta.json").read_text(encoding="utf-8"))
        # Remove the UAV so strict translation refuses for a semantic reason
        # while the native program still decodes end-to-end.
        meta["psv0_bindings"] = [{"type": 3, "space": 1, "low": 267, "high": 267, "kind": 1}]
        (self.dir / "meta.json").write_text(json.dumps(meta), encoding="utf-8")

    def tearDown(self):
        self.tmp.cleanup()

    def run_translate(self, *args):
        return subprocess.run([sys.executable, str(TRANSLATE), "translate",
                               str(self.dir), *args],
                              cwd=HERE, capture_output=True, text=True, timeout=120)

    def test_strict_refuses_and_permissive_is_distinct_and_labelled(self):
        strict = self.run_translate()
        self.assertEqual(strict.returncode, 3, strict.stdout + strict.stderr)
        perm = self.run_translate("--permissive")
        self.assertEqual(perm.returncode, 0, perm.stdout + perm.stderr)
        hlsl = (self.dir / "out.hlsl").read_text(encoding="utf-8")
        self.assertIn(tr.PERMISSIVE_MARKER, hlsl.splitlines())
        # A permissive artifact is a compilable stub, not an #error placeholder.
        self.assertNotIn("#error", hlsl)
        self.assertRegex(hlsl, r"(?m)^\[numthreads\(\d+, \d+, \d+\)\]$")
        self.assertRegex(hlsl, r"(?m)^void main\(uint3 gid : SV_GroupID, "
                               r"uint3 tid : SV_GroupThreadID\)$")
        self.assertIn("STUB BODY", hlsl)
        self.assertIn("NO semantic-equivalence claim", hlsl)
        self.assertNotIn("LENIENT", hlsl)
        self.assertNotIn("[WaveSize(32)]", hlsl)
        proof = json.loads((self.dir / "translation.json").read_text(encoding="utf-8"))
        self.assertEqual((proof["gate"], proof["mode"]),
                         (tr.PERMISSIVE_GATE, tr.PERMISSIVE_MODE))
        self.assertFalse(tr.strict_proof_ok(proof))
        self.assertTrue((self.dir / "permissive.json").is_file())
        self.assertFalse((self.dir / "resources.json").exists())
        self.assertFalse((self.dir / "binding.txt").exists())

    def test_permissive_module_has_no_error_and_validates_separately(self):
        self.assertEqual(self.run_translate("--permissive").returncode, 0)
        hlsl = (self.dir / "out.hlsl").read_text(encoding="utf-8")
        self.assertNotIn("#error", hlsl)
        # The descriptor mapping was not proven for this fixture, so the module
        # must not declare a resource binding.
        self.assertNotIn("register(", hlsl)
        validate = subprocess.run(
            [sys.executable, str(TRANSLATE), "validate", str(self.dir)],
            cwd=HERE, capture_output=True, text=True, timeout=120)
        self.assertEqual(validate.returncode, 0, validate.stdout + validate.stderr)
        record = json.loads((self.dir / "permissive-validation.json")
                            .read_text(encoding="utf-8"))
        self.assertTrue(record["validated"], record)
        self.assertIn(record["tool"], ("dxc", "structural"))
        self.assertFalse(record["strict_admission"])
        self.assertFalse(record["semantic_equivalence"])
        self.assertTrue(record["unverified"])
        # The strict proof is still untouched by validation.
        proof = json.loads((self.dir / "translation.json").read_text(encoding="utf-8"))
        self.assertEqual((proof["gate"], proof["mode"]),
                         (tr.PERMISSIVE_GATE, tr.PERMISSIVE_MODE))

    def test_permissive_resource_declarations_only_when_proven(self):
        insts = [rdna2.Inst(0, 4, "SOP1", 0x03, "s_endpgm")]
        meta = {"psv0_thread_group": [8, 8, 1]}
        unproven, _, _, _ = tr._permissive_skeleton(meta, insts, "gate")
        self.assertNotIn("register(", unproven)
        self.assertIn("No resource binding is declared", unproven)
        proven = [{"name": "tex", "role": "uav", "cls": "texture", "reg": 0,
                   "space": 1, "kind": 10, "key": (4, 0), "view": "float"}]
        withres, _, res, _ = tr._permissive_skeleton(meta, insts, "gate", proven)
        self.assertIn("RWTexture2D<float4> tex : register(u0, space1);", withres)
        self.assertEqual(res, proven)

    def test_undecodable_program_still_refuses_permissive(self):
        other = self.path / "undecodable"
        other.mkdir()
        import shutil
        shutil.copytree(self.dir, other / "image_1d_load")
        d = other / "image_1d_load"
        code = bytearray((d / "code.bin").read_bytes())
        sin = (0x7E000000 | (0x35 << 9) | 256).to_bytes(4, "little")
        code[-4:-4] = sin          # v_sin_f32_e32 before s_endpgm (not decoded here)
        (d / "code.bin").write_bytes(code)
        proc = subprocess.run([sys.executable, str(TRANSLATE), "translate",
                               str(d), "--permissive"],
                              cwd=HERE, capture_output=True, text=True, timeout=120)
        self.assertEqual(proc.returncode, 3, proc.stdout + proc.stderr)
        self.assertTrue((d / "refused.txt").is_file())
        self.assertFalse((d / "permissive.json").exists())
        self.assertFalse((d / "out.hlsl").exists())

    def test_strict_verify_refuses_permissive_output(self):
        self.assertEqual(self.run_translate("--permissive").returncode, 0)
        # Even after a successful permissive validation, strict verify refuses.
        validate = subprocess.run([sys.executable, str(TRANSLATE), "validate", str(self.dir)],
                                  cwd=HERE, capture_output=True, text=True, timeout=120)
        self.assertEqual(validate.returncode, 0, validate.stdout + validate.stderr)
        verify = subprocess.run([sys.executable, str(TRANSLATE), "verify", str(self.dir)],
                                cwd=HERE, capture_output=True, text=True, timeout=120)
        self.assertEqual(verify.returncode, 3, verify.stdout + verify.stderr)
        self.assertIn("permissive", verify.stdout.lower())

    def test_runner_and_pso_preflight_refuse_permissive_output(self):
        self.assertEqual(self.run_translate("--permissive").returncode, 0)
        subprocess.run([sys.executable, str(TRANSLATE), "validate", str(self.dir)],
                       cwd=HERE, capture_output=True, text=True, timeout=120)
        ptext = (self.dir / "translation.json").read_text(encoding="utf-8")
        self.assertFalse(runner_accepts(ptext))
        src = (HERE / "d3d12_run.cpp").read_text(encoding="utf-8")
        self.assertIn('ptext.find("PERMISSIVE")', src)
        self.assertIn("permissive-v1", src)
        self.assertIn("strict-v1", src)
        record = pso_check.check_case(None, None, self.dir, 0, self.path / "case", False)
        self.assertEqual(record["stages"]["input"]["result"], "fail")
        self.assertIn("resources.json", record["stages"]["input"]["detail"])

    def test_strict_admission_is_unchanged_without_the_flag(self):
        # The same fixture without the UAV mutation is a strict admission.
        other = self.path / "strict"
        other.mkdir()
        fixture.write(other, False)
        d = other / "image_1d_load"
        proc = subprocess.run([sys.executable, str(TRANSLATE), "translate", str(d)],
                              cwd=HERE, capture_output=True, text=True, timeout=120)
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        proof = json.loads((d / "translation.json").read_text(encoding="utf-8"))
        self.assertEqual((proof["gate"], proof["mode"]), (tr.STRICT_GATE, "strict"))
        self.assertTrue(tr.strict_proof_ok(proof))

    def test_validate_refuses_a_strict_artifact(self):
        other = self.path / "strictvalidate"
        other.mkdir()
        fixture.write(other, False)
        d = other / "image_1d_load"
        self.assertEqual(subprocess.run(
            [sys.executable, str(TRANSLATE), "translate", str(d)],
            cwd=HERE, capture_output=True, text=True, timeout=120).returncode, 0)
        proc = subprocess.run([sys.executable, str(TRANSLATE), "validate", str(d)],
                              cwd=HERE, capture_output=True, text=True, timeout=120)
        self.assertEqual(proc.returncode, 3, proc.stdout + proc.stderr)
        self.assertIn("not a permissive", proc.stdout)

    def test_structural_validator_records_the_exact_reason(self):
        bad = tr.PERMISSIVE_MARKER + "\n#error not a module\n"
        ok, detail = tr.structural_validate(bad)
        self.assertFalse(ok)
        self.assertIn("#error", detail)
        record = tr.validate_permissive(
            bad, {"gate": tr.PERMISSIVE_GATE, "mode": tr.PERMISSIVE_MODE})
        self.assertFalse(record["validated"])
        self.assertEqual(record["tool"], "structural")
        self.assertIn("#error", record["detail"])

    def test_validation_falls_back_to_structural_when_dxc_absent(self):
        good = (tr.PERMISSIVE_MARKER + "\n"
                "[numthreads(8, 8, 1)]\n"
                "void main(uint3 gid : SV_GroupID, uint3 tid : SV_GroupThreadID)\n"
                "{\n}\n")
        with patch.object(tr, "find_dxc", return_value=None):
            record = tr.validate_permissive(
                good, {"gate": tr.PERMISSIVE_GATE, "mode": tr.PERMISSIVE_MODE})
        self.assertTrue(record["validated"], record)
        self.assertEqual(record["tool"], "structural")
        self.assertIn("dxc not found", record["detail"])


class CensusTierTests(unittest.TestCase):
    def test_permissive_requires_a_full_decode(self):
        self.assertTrue(census.permissive_admitted({}, []))
        self.assertTrue(census.permissive_admitted(
            {"descriptor dynamic soffset": {"count": 1}}, ["descriptor gate stopped subsequent binding"]))
        self.assertFalse(census.permissive_admitted({"decode VOP1 0x35": {"count": 1}}, []))
        self.assertFalse(census.permissive_admitted(
            {}, ["LLVM boundary or bytes do not match native code"]))
        self.assertFalse(census.permissive_admitted({}, ["LLVM corpus listing missing"]))

    def test_gate_labels_are_separate(self):
        self.assertEqual(census.record_gate("strict", True), "strict")
        self.assertEqual(census.record_gate(tr.TRIG_MODE, True), "experimental-trig")
        self.assertEqual(census.record_gate(None, True), "permissive")
        self.assertEqual(census.record_gate(None, False), "none")

    def test_report_counts_permissive_separately(self):
        records = [
            {"admission": "strict", "permissive": True, "gate": "strict",
             "blockers": {}, "incomplete_reasons": []},
            {"admission": None, "permissive": True, "gate": "permissive",
             "blockers": {}, "incomplete_reasons": [],
             "permissive_validation": {"validated": True, "dir": "x"}},
            {"admission": None, "permissive": True, "gate": "permissive",
             "blockers": {}, "incomplete_reasons": [],
             "permissive_validation": {"validated": False, "dir": "y"}},
            {"admission": None, "permissive": False, "gate": "none",
             "blockers": {"decode VOP1 0x35": {"count": 1}},
             "incomplete_reasons": ["unsupported or unverified instruction prevents complete "
                                    "descriptor and lowering analysis"]},
        ]
        doc = census.report(records, "strict")
        self.assertEqual(doc["strict_admissions"], 1)
        self.assertEqual(doc["permissive_admissions"], 2)
        self.assertEqual(doc["permissive_total_decodable"], 3)
        self.assertEqual(doc["permissive_validated"], 1)
        self.assertEqual(doc["permissive_validation_failed"], 1)
        self.assertEqual(doc["gate_counts"], {"strict": 1, "permissive": 2, "none": 1})
        # A validated permissive stub is never a strict admission.
        self.assertEqual(doc["permissive_validated_files"][0]["dir"], "x")
        summary = tier_summary.summarise(doc)
        self.assertEqual(summary["strict_admissions"], 1)
        self.assertEqual(summary["permissive_validated"], 1)
        self.assertEqual(summary["permissive_validation_failed"], 1)

    def test_strict_regression_control(self):
        self.assertFalse(census.strict_regression(
            {"strict_admissions": 57}, {"strict_admissions": 56})["decreased"])
        self.assertFalse(census.strict_regression(
            {"strict_admissions": 56}, {"strict_admissions": 56})["decreased"])
        self.assertTrue(census.strict_regression(
            {"strict_admissions": 55}, {"strict_admissions": 56})["decreased"])


if __name__ == "__main__":
    unittest.main()
