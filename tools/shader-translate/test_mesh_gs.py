"""Synthetic controls for the mesh/geometry stage-parity foundation.

These are authored fixtures, not shipped programs.  They exercise stage
selection, wave64 metadata, signature decoding, missing payload, an unsupported
mesh opcode, the five gates and the labelled-skeleton refusal path.
"""
import json
import contextlib
import io
import struct
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import mesh_gs  # noqa: E402

END = bytes.fromhex("000081bf")
VOP1_SIN = (0x7E000000 | (0x35 << 9) | 256).to_bytes(4, "little")


def signature(elements):
    """Serialize a DxilProgramSignature with a 24-byte tail."""
    out = bytearray(struct.pack("<2I", len(elements), 8))
    for stream, sem_name, sem_index, sys_value, comp, reg, mask, never in elements:
        out += struct.pack("<6I4B", stream, sem_name, sem_index, sys_value, comp, reg,
                           mask, never, 0, 0)
        out += b"\0" * 4
    out += b"\0" * 24
    return bytes(out)


def inventory(stage, **overrides):
    inv = {
        "stage": stage,
        "stage_label": mesh_gs.stage_label(stage),
        "source": "synthetic fixture",
        "native_programs": 2,
        "unique_programs": 2,
        "containers_parsed": 2,
        "container_errors": [],
        "container_error_count": 0,
        "parts_present": {"DXIL": 2, "HASH": 2, "ISG1": 2, "OSG1": 2, "PRIV": 2,
                          "PSV0": 2, "SFI0": 2},
        "amplification_parts": {},
        "program_kind": {"xdat_nobc": 2},
        "psv0_present": 2,
        "psv0_strides": {"24": 2},
        "psv0_rows": {"3": 2},
        "psv0_kinds": {},
        "isg1_present": 2,
        "osg1_present": 2,
        "isg1_elements": 0 if stage == "ms" else 4,
        "osg1_elements": 20 if stage == "ms" else 8,
        "isg1_element_counts": {"0": 2} if stage == "ms" else {"2": 2},
        "osg1_element_counts": {"10": 2} if stage == "ms" else {"4": 2},
        "osg1_streams": {"0": 2},
        "osg1_sv_position_programs": 2,
        "signature_errors": {},
        "thread_group": None,
        "payload": {"code_bytes_min": 64, "code_bytes_max": 64, "code_bytes_total": 128,
                    "fssm_bytes_min": 4096, "fssm_bytes_max": 4096,
                    "xdat_descriptor_counts": {"3": 2},
                    "distinct_fingerprints": 2, "variant_indices": {"0": 2}},
        "wave64": {"source": "llvm", "marked_unique": 2,
                   "markers": {"s_mov_b64": 2}, "exec_markers": {"s_mov_b64": 2},
                   "vcc_markers": {}, "unconditional_markers": {}, "declared_wave_size": None,
                   "note": "synthetic"},
        "decoded": {"source": "llvm", "unique_decoded": 2, "unique_llvm_agreed": 2,
                    "instructions": 10, "trailing_instructions": 0,
                    "no_endpgm_programs": 0},
        "encodings": {},
        "exp_targets": {},
        "sendmsg_ops": {},
        "first_refusal": {"VOP1 op 0x35": 2},
        "first_refusal_examples": {},
        "decode_failures": {},
        "programs": [],
    }
    inv.update(overrides)
    return inv


def pairing():
    return {"distinct_fingerprints_total": 2, "stage_fingerprints": 2,
            "with_vs": 2, "with_ps": 2, "with_cs": 0, "with_ms": 2, "with_gs": 0,
            "with_as": 0, "amplification_containers": 0,
            "all_stages_seen": ["gs", "ms", "ps", "vs"]}


def record(stage, decoded=True, code_sha="ab" * 32):
    return {
        "stage": stage,
        "profile": f"{stage}_6_6",
        "name": f"synthetic_{stage}",
        "payload_offset": "0x1000",
        "code_sha256": code_sha,
        "code_bytes": 64,
        "instructions": 5,
        "decode_engine": "llvm",
        "program_kind": "xdat_nobc",
        "decoded": decoded,
        "isg1_elements": 0 if stage == "ms" else 2,
        "osg1_elements": 10 if stage == "ms" else 4,
        "osg1_streams": [0],
        "wave64_markers": ["s_mov_b64"],
        "first_refusal": "VOP1 op 0x35",
    }


class StageSelectionTests(unittest.TestCase):
    def test_stage_of(self):
        self.assertEqual(mesh_gs.stage_of("ms_6_6"), "ms")
        self.assertEqual(mesh_gs.stage_of("gs_6_6"), "gs")
        self.assertEqual(mesh_gs.stage_of("cs_6_6"), "cs")
        self.assertEqual(mesh_gs.stage_of("as_6_6"), "as")
        self.assertEqual(mesh_gs.stage_label("ms"), "mesh")
        self.assertEqual(mesh_gs.stage_label("gs"), "geometry")

    def test_unique_programs_deduplicates_code(self):
        rows = [{"profile": "ms_6_6", "code_sha256": "a"},
                {"profile": "ms_6_6", "code_sha256": "a"},
                {"profile": "ms_6_6", "code_sha256": "b"},
                {"profile": "gs_6_6", "code_sha256": "c"}]
        self.assertEqual([r["code_sha256"] for r in mesh_gs.unique_programs(rows, "ms")],
                         ["a", "b"])
        self.assertEqual([r["code_sha256"] for r in mesh_gs.unique_programs(rows, "gs")],
                         ["c"])


class Wave64Tests(unittest.TestCase):
    def test_markers_from_listing(self):
        listing = [[0, 4, "s_bfm_b64 exec, s0, 0"],
                   [4, 4, "v_mbcnt_hi_u32_b32 v2, -1, v2"],
                   [8, 4, "s_and_b64 s[0:1], vcc, s[4:5]"],
                   [12, 4, "s_mov_b32 s0, 1"],
                   [16, 4, "s_mov_b64 exec, s[6:7]"],
                   [20, 4, "s_mov_b64 s[2:3], -1"]]
        self.assertEqual(mesh_gs.wave64_markers(listing),
                         ["s_and_b64", "s_bfm_b64", "s_mov_b64",
                          "v_mbcnt_hi_u32_b32"])

    def test_wave32_listing_has_no_markers(self):
        listing = [[0, 4, "v_mov_b32_e32 v0, v1"], [4, 4, "s_mov_b32 s0, 1"]]
        self.assertEqual(mesh_gs.wave64_markers(listing), [])

    def test_evidence_splits_exec_vcc_and_unconditional(self):
        listing = [[0, 4, "s_and_b64 s[0:1], vcc, s[4:5]"],
                   [4, 4, "s_or_b64 exec, s[0:1], s[2:3]"],
                   [8, 4, "v_mbcnt_hi_u32_b32 v2, -1, v2"]]
        evidence = mesh_gs.wave64_evidence(listing)
        self.assertEqual(dict(evidence["vcc"]), {"s_and_b64": 1})
        self.assertEqual(dict(evidence["exec"]), {"s_or_b64": 1})
        self.assertEqual(dict(evidence["unconditional"]), {"v_mbcnt_hi_u32_b32": 1})


class SignatureTests(unittest.TestCase):
    def test_streams_and_elements(self):
        raw = signature([(0, 0x148, 0, 0, 3, 0, 0xF, 0),
                         (1, 0x148, 1, 0, 3, 1, 0x3, 0xC),
                         (0, 0x151, 0, 1, 3, 2, 0xF, 0)])
        facts = mesh_gs.parse_signature(raw, (0, len(raw)))
        self.assertEqual(facts["elements"], 3)
        self.assertEqual(facts["streams"], [0, 1])
        self.assertEqual(facts["system_values"], [0, 1])
        self.assertEqual(facts["tail_bytes"], 24)
        self.assertEqual(facts["items"][1]["register"], 1)

    def test_truncated_signature_is_reported(self):
        raw = struct.pack("<2I", 4, 8)
        facts = mesh_gs.parse_signature(raw, (0, len(raw)))
        self.assertIn("truncated", facts["error"])


class DecodeTests(unittest.TestCase):
    def test_encoding_histogram(self):
        code = bytes.fromhex("00000000") + END
        listing = [[0, 4, "v_mov_b32_e32 v0, v1"], [4, 4, "s_endpgm"]]
        self.assertEqual(mesh_gs.encoding_histogram(listing, code),
                         {"SOPP": 1, "VOP2": 1})

    def test_split_at_endpgm_keeps_trailing_span(self):
        listing = [[0, 4, "v_mov_b32_e32 v0, v1"], [4, 4, "s_endpgm"],
                   [8, 4, "<unknown>"]]
        entry, trailing = mesh_gs.split_at_endpgm(listing)
        self.assertEqual(len(entry), 2)
        self.assertEqual(len(trailing), 1)

    def test_unsupported_mesh_opcode_is_refused(self):
        admission = mesh_gs.translator_admission(VOP1_SIN, "ms")
        self.assertFalse(admission["decoded"])
        self.assertFalse(admission["admitted"])
        self.assertFalse(admission["stage_admitted"])
        self.assertEqual(admission["first_refusal"], "VOP1 op 0x35")
        self.assertEqual(admission["refusal_encoding"], "VOP1")
        self.assertEqual(admission["refusal_opcode"], 0x35)
        self.assertEqual(admission["stage_gate"], "compute-only")


class GateTests(unittest.TestCase):
    def test_exactly_five_gates_with_valid_results(self):
        for stage in ("gs", "ms"):
            gates = mesh_gs.build_gates(inventory(stage), pairing())
            self.assertEqual(tuple(gates), mesh_gs.GATE_NAMES)
            for name, gate in gates.items():
                self.assertIn(gate["result"], mesh_gs.GATE_RESULTS, name)
                self.assertIn("evidence", gate)
            self.assertEqual(gates["container_decode"]["result"], "pass")
            self.assertEqual(gates["stage_metadata"]["result"], "pass")
            self.assertEqual(gates["translator_admission"]["result"], "refused")
            self.assertEqual(gates["translator_admission"]["evidence"]["admitted"], 0)
            self.assertEqual(gates["module_validation"]["result"], "blocked")
            self.assertEqual(gates["pso_path"]["result"], "blocked")

    def test_unmeasured_wave64_makes_metadata_partial(self):
        inv = inventory("ms")
        inv["wave64"] = {"source": "artifact", "marked_unique": 0, "markers": {},
                         "declared_wave_size": None, "note": "unmeasured"}
        gates = mesh_gs.build_gates(inv, pairing())
        self.assertEqual(gates["stage_metadata"]["result"], "partial")

    def test_missing_payload_fails_metadata_and_blocks_skeleton(self):
        inv = inventory("ms", psv0_present=0, isg1_present=0, osg1_present=0,
                        parts_present={"DXIL": 2})
        gates = mesh_gs.build_gates(inv, pairing())
        self.assertEqual(gates["stage_metadata"]["result"], "fail")
        text, reason = mesh_gs.skeleton_text(record("ms"), gates)
        self.assertIsNone(text)
        self.assertIn("metadata", reason)

    def test_partial_container_decode_blocks_skeleton(self):
        inv = inventory("ms", containers_parsed=1)
        gates = mesh_gs.build_gates(inv, pairing())
        self.assertEqual(gates["container_decode"]["result"], "partial")
        text, reason = mesh_gs.skeleton_text(record("ms"), gates)
        self.assertIsNone(text)
        self.assertIn("container", reason)


class SkeletonTests(unittest.TestCase):
    def test_mesh_skeleton_is_labelled_error_without_attributes(self):
        gates = mesh_gs.build_gates(inventory("ms"), pairing())
        text, reason = mesh_gs.skeleton_text(record("ms"), gates,
                                             listing=[[0, 4, "s_endpgm"]])
        self.assertIsNone(reason)
        self.assertIn("MESH STAGE SKELETON", text)
        self.assertIn("NOT A TRANSLATION", text)
        self.assertIn("#error", text)
        self.assertIn("VOP1 op 0x35", text)
        self.assertIn("amplification_payload: UNRESOLVED", text)
        self.assertIn("output_topology: UNRESOLVED", text)
        for forbidden in ("[numthreads]", "[outputtopology]", "[maxvertexcount]",
                          "[WaveSize]", "void main", "SV_Position"):
            self.assertNotIn(forbidden, text)

    def test_geometry_skeleton_is_labelled_and_refuses_stream_out(self):
        gates = mesh_gs.build_gates(inventory("gs"), pairing())
        text, reason = mesh_gs.skeleton_text(record("gs"), gates)
        self.assertIsNone(reason)
        self.assertIn("GEOMETRY STAGE SKELETON", text)
        self.assertIn("stream_out: UNRESOLVED", text)
        self.assertIn("#error", text)
        for forbidden in ("[numthreads]", "[maxvertexcount]", "void main"):
            self.assertNotIn(forbidden, text)

    def test_undecoded_program_has_no_skeleton(self):
        gates = mesh_gs.build_gates(inventory("ms"), pairing())
        text, reason = mesh_gs.skeleton_text(record("ms", decoded=False), gates)
        self.assertIsNone(text)
        self.assertIn("not decoded", reason)

    def test_missing_code_payload_has_no_skeleton(self):
        gates = mesh_gs.build_gates(inventory("ms"), pairing())
        text, reason = mesh_gs.skeleton_text(record("ms", code_sha=None), gates)
        self.assertIsNone(text)
        self.assertIn("code payload", reason)

    def test_emit_skeletons_writes_only_decoded_programs(self):
        gates = mesh_gs.build_gates(inventory("ms"), pairing())
        with tempfile.TemporaryDirectory() as tmp:
            written, refused = mesh_gs.emit_skeletons(
                Path(tmp), "ms", [record("ms"), record("ms", decoded=False, code_sha="cd" * 32)],
                gates, {}, 0)
            self.assertEqual(len(written), 1)
            self.assertEqual(len(refused), 1)
            self.assertEqual(len(list(Path(tmp).iterdir())), 1)
            body = Path(written[0]).read_text(encoding="utf-8")
            self.assertIn("#error MESH SKELETON", body)


class BlockerTests(unittest.TestCase):
    def test_mesh_blockers_cover_required_topics(self):
        ids = {b["id"] for b in mesh_gs.next_blockers("ms", inventory("ms"), pairing())}
        self.assertTrue({"mesh.amplification_shape", "mesh.no_ia",
                         "mesh.output_topology", "mesh.rdna2_lowering"} <= ids)

    def test_geometry_blockers_cover_required_topics(self):
        ids = {b["id"] for b in mesh_gs.next_blockers("gs", inventory("gs"), pairing())}
        self.assertTrue({"geometry.stream_out", "geometry.output_topology",
                         "geometry.input_topology"} <= ids)

    def test_pairing_counts_amplification(self):
        rows = [{"profile": "ms_6_6", "xdat_fingerprint": "f1"},
                {"profile": "ps_6_6", "xdat_fingerprint": "f1"},
                {"profile": "gs_6_6", "xdat_fingerprint": "f2"},
                {"profile": "vs_6_6", "xdat_fingerprint": "f2"},
                {"profile": "ps_6_6", "xdat_fingerprint": "f2"},
                {"profile": "as_6_6", "xdat_fingerprint": "f3"}]
        mesh = mesh_gs.stage_pairing(rows, "ms")
        self.assertEqual(mesh["stage_fingerprints"], 1)
        self.assertEqual(mesh["with_ps"], 1)
        self.assertEqual(mesh["amplification_containers"], 1)
        geometry = mesh_gs.stage_pairing(rows, "gs")
        self.assertEqual(geometry["with_vs"], 1)
        self.assertEqual(geometry["with_ps"], 1)


class ArtifactModeTests(unittest.TestCase):
    def write_fixtures(self, root):
        columns = ("payload_offset", "name", "marker", "profile",
                   "xdat_descriptor_count", "xdat_fingerprint", "variant_index",
                   "xbch_offset_in_dxbc", "xbch_stored_bytes", "fssm_bytes",
                   "fssm_region_offset", "fssm_region_bytes", "fssm_code_offset",
                   "code_bytes", "code_sha256")
        rows = [
            ("0x1000", "GS_A", "2", "gs_6_6", "3", "fp1", "0", "0x240", "100",
             "4096", "0x2f8", "256", "0x320", "64", "aa" * 32),
            ("0x2000", "GS_B", "2", "gs_6_6", "3", "fp2", "0", "0x240", "100",
             "4096", "0x2f8", "256", "0x320", "64", "bb" * 32),
            ("0x3000", "MS_A", "2", "ms_6_6", "3", "fp3", "0", "0x240", "100",
             "4096", "0x2f8", "256", "0x320", "64", "cc" * 32),
            ("0x4000", "MS_B", "2", "ms_6_6", "3", "fp4", "0", "0x240", "100",
             "4096", "0x2f8", "256", "0x320", "64", "dd" * 32),
        ]
        with (root / "programs.tsv").open("w", encoding="utf-8", newline="") as f:
            f.write("\t".join(columns) + "\n")
            for row in rows:
                f.write("\t".join(row) + "\n")
        census = {
            "programs": 4,
            "stage_counts": {"gs": 2, "ms": 2},
            "unique_code_by_stage": {"gs": 2, "ms": 2},
            "decoder": {
                "decoded_programs_by_stage": {"gs": 0, "ms": 0},
                "wave64_marked_by_stage": {"gs": 0, "ms": 0},
                "first_refusal_by_stage": {"gs": {"SOP2 op 0x25": 2},
                                           "ms": {"VOP1 op 0x35": 2}},
                "first_refusal_examples": {"ms: VOP1 op 0x35": {
                    "offset": "0x3000", "name": "MS_A", "words": 16}},
            },
            "metadata": {
                "psv0_present_by_stage": {"gs": 2, "ms": 2},
                "psv0_binding_rows_by_stage": {"gs": 4, "ms": 6},
                "psv0_type_kind_by_stage": {"ms:type5/kind12": 3},
                "isg1_present_by_stage": {"gs": 2, "ms": 2},
                "osg1_present_by_stage": {"gs": 2, "ms": 2},
                "isg1_elements_by_stage": {"gs": 4, "ms": 0},
                "osg1_elements_by_stage": {"gs": 8, "ms": 20},
                "parts_by_stage": {
                    "gs:DXIL": 2, "gs:PSV0": 2, "gs:ISG1": 2, "gs:OSG1": 2,
                    "ms:DXIL": 2, "ms:PSV0": 2, "ms:ISG1": 2, "ms:OSG1": 2},
                "errors": {},
            },
        }
        decode = {"stages": {
            "gs": {"native": 2, "unique": 2, "decoded": 2, "llvm_agreed": 2,
                   "instructions": 20},
            "ms": {"native": 2, "unique": 2, "decoded": 2, "llvm_agreed": 2,
                   "instructions": 40}}}
        (root / "stage-census.json").write_text(json.dumps(census), encoding="utf-8")
        (root / "decode-census.json").write_text(json.dumps(decode), encoding="utf-8")

    def test_artifact_report_has_five_gates_and_no_admission(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.write_fixtures(root)
            out = root / "report.json"
            with contextlib.redirect_stdout(io.StringIO()):
                rc = mesh_gs.main(["--programs", str(root / "programs.tsv"),
                                   "--stage-census", str(root / "stage-census.json"),
                                   "--decode-census", str(root / "decode-census.json"),
                                   "--out", str(out),
                                   "--markdown", str(root / "report.md")])
            self.assertEqual(rc, 0)
            report = json.loads(out.read_text(encoding="utf-8"))
            self.assertEqual(report["schema"], mesh_gs.SCHEMA)
            self.assertEqual(set(report["stages"]), {"gs", "ms"})
            self.assertEqual(report["summary"]["admitted_translations"], 0)
            for stage in ("gs", "ms"):
                gates = report["stages"][stage]["gates"]
                self.assertEqual(tuple(gates), mesh_gs.GATE_NAMES)
                self.assertEqual(gates["container_decode"]["result"], "pass")
                self.assertEqual(gates["stage_metadata"]["result"], "partial")
                self.assertEqual(gates["translator_admission"]["result"], "refused")
                self.assertEqual(gates["pso_path"]["result"], "blocked")
            self.assertEqual(report["stages"]["ms"]["inventory"]["isg1_elements"], 0)
            self.assertEqual(report["stages"]["gs"]["inventory"]["osg1_elements"], 8)
            self.assertIn("Exact next blockers", (root / "report.md").read_text(
                encoding="utf-8"))

    def test_artifact_mode_skeletons_are_refused_without_code(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.write_fixtures(root)
            with contextlib.redirect_stdout(io.StringIO()):
                rc = mesh_gs.main(["--programs", str(root / "programs.tsv"),
                                   "--stage-census", str(root / "stage-census.json"),
                                   "--decode-census", str(root / "decode-census.json"),
                                   "--out", str(root / "report.json"),
                                   "--markdown", str(root / "report.md"),
                                   "--emit-skeletons", str(root / "sk")])
            self.assertEqual(rc, 0)
            report = json.loads((root / "report.json").read_text(encoding="utf-8"))
            for stage in ("gs", "ms"):
                skeletons = report["stages"][stage]["skeletons"]
                self.assertEqual(skeletons["written"], [])
                self.assertTrue(skeletons["refused"])


if __name__ == "__main__":
    unittest.main()
