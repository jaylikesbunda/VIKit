#!/usr/bin/env python3
"""Tests for the mesh PSO proof driver (``mesh_pso_check.py``).

The proof itself needs a D3D12 adapter; these controls replace the runner with
a stub that writes the same JSON contract, so the whole driver - shipped
container read, NGG shape lowering, DXC compilation of both stages, provenance
check, verdict - is exercised without a GPU.  A bounded real-report check runs
when a previous proof report exists.
"""
from __future__ import annotations

import json
import sys
import textwrap
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import mesh_gs  # noqa: E402
import mesh_pso_check as proof  # noqa: E402

needs_archive = pytest.mark.skipif(
    not (mesh_gs.DEFAULT_ARCHIVE.is_file() and mesh_gs.DEFAULT_PROGRAMS.is_file()),
    reason="shipped archive not present")
needs_dxc = pytest.mark.skipif(not proof.L.tr.find_dxc(None), reason="dxc not found")
needs_ps = pytest.mark.skipif(
    not (proof.DEFAULT_PS_DIR / "ps.hlsl").is_file() or
    not (proof.DEFAULT_PS_DIR / "ps-translation.json").is_file(),
    reason="strict PS_Clear translation artifacts not present")

STUB_OK = textwrap.dedent("""
    import json, sys
    path = sys.argv[sys.argv.index("--json") + 1]
    json.dump({"schema": "vice.mesh-pso/1", "adapter": "stub", "warp": False,
               "debug_layer": True, "mesh_tier": True, "pso_created": True,
               "pso_hr": "0x00000000", "dispatched": True,
               "dispatch_hr": "0x00000000", "debug_errors": 0,
               "debug_warnings": 0, "debug_info": 0,
               "first_errors": [], "first_warnings": []}, open(path, "w"))
    print("pso: created")
""")

STUB_FAIL = textwrap.dedent("""
    import json, sys
    path = sys.argv[sys.argv.index("--json") + 1]
    json.dump({"schema": "vice.mesh-pso/1", "adapter": "stub", "warp": False,
               "debug_layer": True, "mesh_tier": True, "pso_created": False,
               "pso_hr": "0x80070057", "dispatched": False,
               "dispatch_hr": "0x80004005", "debug_errors": 0,
               "debug_warnings": 0, "debug_info": 0,
               "first_errors": [], "first_warnings": []}, open(path, "w"))
    sys.exit(12)
""")


def _stub(tmp_path: Path, body: str) -> Path:
    script = tmp_path / "stub.py"
    script.write_text(body, encoding="utf-8")
    wrapper = tmp_path / "stub.cmd"
    wrapper.write_text("@echo off" + chr(13) + chr(10) +
                       f'"{sys.executable}" "{script}" %*' +
                       chr(13) + chr(10), encoding="utf-8")
    return wrapper


def test_find_row():
    rows = [{"payload_offset": "0x10"}, {"payload_offset": "0xAB"}]
    assert proof.find_row(rows, "0xab") == {"payload_offset": "0xAB"}
    assert proof.find_row(rows, "0x99") is None


@needs_archive
@needs_dxc
@needs_ps
def test_driver_passes_with_a_stub_runner(tmp_path):
    runner = _stub(tmp_path, STUB_OK)
    out = tmp_path / "proof"
    code = proof.main(["--runner", str(runner), "--out", str(out),
                       "--skip-negative", "--no-warp"])
    assert code == 0
    report = json.loads((out / "mesh-pso-proof.json").read_text(encoding="utf-8"))
    assert report["result"] == "pass"
    assert report["mesh_stage"]["lowering_status"] == "shape"
    assert report["mesh_stage"]["gate"] == "ngg-shape-v1"
    assert report["mesh_stage"]["compile"]["ok"] is True
    assert report["pixel_stage"]["provenance_ok"] is True
    assert report["pixel_stage"]["compile"]["ok"] is True
    assert report["verdict"]["pso_created_on"] == ["rtx"]
    assert report["verdict"]["debug_layer_errors"] == {"rtx": 0}


@needs_archive
@needs_dxc
@needs_ps
def test_driver_fails_when_the_runner_fails(tmp_path):
    runner = _stub(tmp_path, STUB_FAIL)
    out = tmp_path / "proof"
    code = proof.main(["--runner", str(runner), "--out", str(out),
                       "--skip-negative", "--no-warp"])
    assert code == 1
    report = json.loads((out / "mesh-pso-proof.json").read_text(encoding="utf-8"))
    assert report["result"] == "fail"
    assert report["verdict"]["pso_created_on"] == []


@needs_archive
@needs_dxc
def test_driver_refuses_a_bad_ms_offset(tmp_path):
    runner = _stub(tmp_path, STUB_OK)
    with pytest.raises(SystemExit):
        proof.main(["--runner", str(runner), "--out", str(tmp_path / "p"),
                    "--ms-offset", "0xdeadbeef", "--no-warp"])


def test_previous_proof_report_has_the_required_shape():
    report_path = HERE / "build" / "mesh-proof" / "mesh-pso-proof.json"
    if not report_path.is_file():
        pytest.skip("no previous local proof report")
    report = json.loads(report_path.read_text(encoding="utf-8"))
    assert report["schema"] == "vice.mesh-pso-proof/1"
    assert report["mesh_stage"]["gate"] == "ngg-shape-v1"
    assert report["pixel_stage"]["provenance_ok"] is True
    if report["result"] == "pass":
        assert report["verdict"]["pso_created_on"]
        assert all(errors == 0 for errors in
                   report["verdict"]["debug_layer_errors"].values())
