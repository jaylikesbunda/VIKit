#!/usr/bin/env python3
"""Tests for the SPIR-V backend probe and its license gate.

The license gate is tested against the vendored external-translator LICENSE (GPL-3.0 text)
and synthetic GPL-2.0/MIT samples.  The pipeline plumbing is tested with stub
executables so the test does not need external-translator, SPIRV-Tools or SPIRV-Cross; a
bounded real-tool check runs only when those binaries are present.
"""
from __future__ import annotations

import json
import re
import sys
import textwrap
import types
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import mesh_gs  # noqa: E402
import spirv_probe as probe  # noqa: E402

TOOLCHAIN = (HERE.parents[1] / "extract" / "shader-translate" / "spirv-toolchain")
CROSS = TOOLCHAIN / "build-cross" / "spirv-cross.exe"
TOOLS = TOOLCHAIN / "build-tools" / "tools"


# --------------------------------------------------------------- licences
def test_gpl2_sample_is_detected_and_incompatible(tmp_path):
    path = tmp_path / "LICENSE"
    path.write_text("GNU GENERAL PUBLIC LICENSE\n Version 2, June 1991\n")
    assert probe.detect_license(path) == "GPL-2.0-only"
    assert probe.BACKENDS["xcl"]["compatible_with_gpl3"] is False
    assert probe.BACKENDS["xcl"]["spdx"] == "GPL-2.0-only"


def test_gpl3_sample_and_mit(tmp_path):
    gpl3 = tmp_path / "gpl3"
    gpl3.write_text("GNU GENERAL PUBLIC LICENSE\n Version 3, 29 June 2007\n")
    assert probe.detect_license(gpl3) == "GPL-3.0"
    mit = tmp_path / "mit"
    mit.write_text("MIT License\n\nPermission is hereby granted, free of charge, "
                   "to any person obtaining a copy\n")
    assert probe.detect_license(mit) == "MIT"
    assert probe.detect_license(tmp_path / "missing") is None


@pytest.mark.skipif(not (probe.external-translator / "LICENSE").is_file(),
                    reason="vendored external-translator clone not present")
def test_vendored_leonida_license_is_verified_gpl3():
    report = probe.license_report()
    external-translator = report["external-translator"]
    assert external-translator["detected_spdx"] == "GPL-3.0"
    assert external-translator["verified"] is True
    assert external-translator["compatible_with_gpl3"] is True
    assert external-translator["commit"] == probe.LEONIDA_COMMIT
    assert report["xcl"]["verified"] is None       # not vendored: no local text
    assert report["xcl"]["compatible_with_gpl3"] is False


def test_license_gate_lists_exactly_one_usable_backend():
    report = probe.license_report()
    compatible = [name for name, row in report.items()
                  if row["compatible_with_gpl3"]]
    assert compatible == ["external-translator"]


# ------------------------------------------------------------- listing format
HDR = re.compile(r"^;\s*(\S+)\s+code 0x([0-9a-f]+)\.\.0x([0-9a-f]+)")
ENC = re.compile(r";\s*encoding:\s*\[([^\]]*)\]")


def test_listing_matches_the_leonida_parser_format(monkeypatch):
    code = bytes(range(16))

    class FakeLLVM:
        def __enter__(self):
            return self

        def __exit__(self, *_exc):
            pass

        def disassemble(self, blob):
            return [(0, 4, "s_mov_b32 s0, s1"),
                    (4, 8, "s_setreg_imm32_b32 hwreg(HW_REG_FLAT_SCR_LO), 0")]

    monkeypatch.setitem(sys.modules, "llvm_mc",
                        types.SimpleNamespace(LLVMDisassembler=FakeLLVM))
    lines, count = probe.disassembly_lines(code, "ms_deadbeef")
    assert count == 2
    assert HDR.match(lines[0]).group(1) == "ms_deadbeef"
    assert lines[0].endswith("code 0x0..0x10")
    for line in lines[1:]:
        assert line.startswith("\t")
        match = ENC.search(line)
        assert match is not None
        encoding = bytes(int(value, 16) for value in match.group(1).split(","))
        assert len(encoding) in (4, 8)


# ------------------------------------------------------------ stub pipeline
STUB_LEONIDA = textwrap.dedent("""
    import os, sys
    src, out = sys.argv[1], sys.argv[3]
    os.makedirs(out, exist_ok=True)
    name = os.path.splitext(sorted(os.listdir(src))[0])[0]
    open(os.path.join(out, name + ".spv"), "wb").write(b"stub")
    open(os.path.join(out, name + ".spvasm"), "w").write(
        "OpCapability MeshShadingEXT\\nOpMemoryModel PhysicalStorageBuffer64 GLSL450\\n")
    print("1 shaders: 1 translated, 1 pass spirv-val")
""")

STUB_CROSS_OK = textwrap.dedent("""
    import sys
    sys.stdout.write("struct MSOut { float4 pos : SV_Position; };\\n"
                     "[numthreads(64,1,1)] [outputtopology(\\"triangle\\")]\\n"
                     "void main(uint3 g : SV_GroupThreadID, out vertices MSOut v[1],"
                     " out indices uint3 p[1]) { SetMeshOutputCounts(0,0); }\\n")
""")

STUB_CROSS_FAIL = textwrap.dedent("""
    import sys
    sys.stderr.write("SPIRV-Cross threw an exception: Only Logical addressing "
                     "model can be used with HLSL.\\n")
    sys.exit(1)
""")

STUB_DXC_OK = textwrap.dedent("""
    import sys
    args = sys.argv[1:]
    out = args[args.index("-Fo") + 1]
    open(out, "wb").write(b"DXBCstub")
    sys.exit(0)
""")


def _py_stub(tmp_path: Path, name: str, body: str) -> Path:
    """A .py implementation (the translator is invoked as `python <script>`)."""
    script = tmp_path / f"{name}.py"
    script.write_text(body, encoding="utf-8")
    return script


def _exe_stub(tmp_path: Path, name: str, body: str) -> Path:
    """A .py implementation plus a .cmd wrapper so it is an executable path."""
    script = _py_stub(tmp_path, name, body)
    wrapper = tmp_path / f"{name}.cmd"
    wrapper.write_text("@echo off" + chr(13) + chr(10) +
                       f'"{sys.executable}" "{script}" %*' +
                       chr(13) + chr(10), encoding="utf-8")
    return wrapper


def _probe_with_stubs(tmp_path, cross_body):
    external-translator = _stub(tmp_path / "external-translator.py", STUB_LEONIDA)
    cross = _stub(tmp_path / "spirv-cross.py", cross_body)
    dxc = _stub(tmp_path / "dxc.py", STUB_DXC_OK)
    rows = [{"payload_offset": "0x10", "name": "synthetic", "profile": "ms_6_6",
             "code_sha256": "a" * 64, "code_bytes": "8"}]

    class FakeProbe:
        def __init__(self):
            self.facts = {"code": b"\0" * 16, "code_sha256": "a" * 64,
                          "code_bytes": 16, "name": "synthetic",
                          "osg1": {"elements": 1}}

    def fake_container(archive, rows, offset, work, leonida_path, tools, cross_path, dxc_path):
        work.mkdir(parents=True, exist_ok=True)
        return probe.probe_container(
            archive, rows, offset, work, leonida_path, tools, cross_path, dxc_path)

    return external-translator, cross, dxc, rows


@pytest.mark.skipif(not (mesh_gs.DEFAULT_ARCHIVE.is_file() and
                         mesh_gs.DEFAULT_PROGRAMS.is_file()),
                    reason="shipped archive not present")
def test_stub_pipeline_records_the_logical_addressing_blocker(tmp_path):
    external-translator = _py_stub(tmp_path, "external-translator", STUB_LEONIDA)
    cross = _exe_stub(tmp_path, "spirv-cross", STUB_CROSS_FAIL)
    dxc = _exe_stub(tmp_path, "dxc", STUB_DXC_OK)
    rows = mesh_gs.read_tsv(mesh_gs.DEFAULT_PROGRAMS)
    row = rows[0]
    record = probe.probe_container(mesh_gs.DEFAULT_ARCHIVE, rows,
                                   row["payload_offset"], tmp_path / "work",
                                   external-translator, None, cross, dxc)
    assert record["steps"]["translate"]["ok"] is True
    assert record["spirv_memory_model"] == "PhysicalStorageBuffer64"
    assert record["steps"]["spirv_cross"]["exit"] == 1
    assert "Logical addressing model" in record["reason"]
    assert record["status"] == "fail"


@pytest.mark.skipif(not (mesh_gs.DEFAULT_ARCHIVE.is_file() and
                         mesh_gs.DEFAULT_PROGRAMS.is_file()),
                    reason="shipped archive not present")
def test_stub_pipeline_passes_with_hlsl_and_dxc(tmp_path):
    external-translator = _py_stub(tmp_path, "external-translator", STUB_LEONIDA)
    cross = _exe_stub(tmp_path, "spirv-cross", STUB_CROSS_OK)
    dxc = _exe_stub(tmp_path, "dxc", STUB_DXC_OK)
    rows = mesh_gs.read_tsv(mesh_gs.DEFAULT_PROGRAMS)
    row = rows[0]
    record = probe.probe_container(mesh_gs.DEFAULT_ARCHIVE, rows,
                                   row["payload_offset"], tmp_path / "work",
                                   external-translator, None, cross, dxc)
    assert record["status"] == "pass", record.get("reason")
    assert record["steps"]["hlsl"]["bytes"] > 0
    assert record["steps"]["dxc"]["exit"] == 0


@pytest.mark.skipif(not (mesh_gs.DEFAULT_ARCHIVE.is_file() and
                         mesh_gs.DEFAULT_PROGRAMS.is_file()),
                    reason="shipped archive not present")
def test_missing_translator_is_named(tmp_path):
    rows = mesh_gs.read_tsv(mesh_gs.DEFAULT_PROGRAMS)
    record = probe.probe_container(mesh_gs.DEFAULT_ARCHIVE, rows,
                                   rows[0]["payload_offset"], tmp_path,
                                   None, None, None, None)
    assert record["status"] == "fail"
    assert "external-translator translator not found" in record["reason"]


# --------------------------------------------------------- real toolchain
needs_toolchain = pytest.mark.skipif(
    not (CROSS.is_file() and (TOOLS / "spirv-as.exe").is_file() and
         (probe.external-translator / "tools" / "rdna2spirv.py").is_file()),
    reason="SPIRV-Cross/SPIRV-Tools/external-translator toolchain not built")


@needs_toolchain
@pytest.mark.skipif(not (mesh_gs.DEFAULT_ARCHIVE.is_file() and
                         mesh_gs.DEFAULT_PROGRAMS.is_file()),
                    reason="shipped archive not present")
def test_real_toolchain_translates_and_hits_the_hlsl_blocker(tmp_path):
    rows = mesh_gs.read_tsv(mesh_gs.DEFAULT_PROGRAMS)
    record = probe.probe_container(
        mesh_gs.DEFAULT_ARCHIVE, rows, "0x4668d", tmp_path,
        probe.external-translator / "tools" / "rdna2spirv.py", TOOLS, str(CROSS),
        probe.L.tr.find_dxc(None))
    assert record["steps"]["translate"]["ok"] is True, record
    assert record["steps"]["spirv_val"]["exit"] == 0
    assert record["spirv_mesh_extension"] is True
    assert record["spirv_memory_model"] == "PhysicalStorageBuffer64"
    assert record["steps"]["spirv_cross"]["exit"] == 1
    assert "Only Logical addressing model" in record["reason"]
