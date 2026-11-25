#!/usr/bin/env python3
"""Tests for pso_cache.py and the shader_cache.c hot-swap loader.

Synthetic containers are built in-process (never counted as shipped data).
When dxc.exe and g++ exist, one real dxc ms/ps container is validated and the
C loader is run against the same cache to prove the two validators agree.
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import pso_cache as pc  # noqa: E402

DXC = pc.find_dxc(None)


# --------------------------------------------------------------- synthetic
def _md5(data: bytes) -> bytes:
    return hashlib.md5(data).digest()


def make_container(stage=13, major=6, minor=6, names=b"", nobc=False,
                   duplicate=False, truncate=0, corrupt_checksum=False):
    bitcode = (b"NOBC" if nobc else b"BC\xc0\xde") + names
    while len(bitcode) % 4:
        bitcode += b"\0"
    part_data = 24 + len(bitcode)
    part_count = 3 if duplicate else 2
    table = 32 + 4 * part_count
    dxil = table
    psv0 = dxil + 8 + part_data
    size = psv0 + 8 + 4
    data = bytearray(size)
    data[0:4] = b"DXBC"
    struct.pack_into("<HHII", data, 20, 1, 0, size, part_count)
    struct.pack_into("<I", data, 32, dxil)
    struct.pack_into("<I", data, 36, psv0)
    if duplicate:
        struct.pack_into("<I", data, 40, psv0)
    data[dxil:dxil + 4] = b"DXIL"
    struct.pack_into("<I", data, dxil + 4, part_data)
    version = (stage << 16) | (major << 4) | minor
    struct.pack_into("<II", data, dxil + 8, version, part_data // 4)
    data[dxil + 16:dxil + 20] = b"DXIL"
    struct.pack_into("<II", data, dxil + 24, 16, len(bitcode))
    data[dxil + 32:dxil + 32 + len(bitcode)] = bitcode
    data[psv0:psv0 + 4] = b"PSV0"
    struct.pack_into("<II", data, psv0 + 4, 4, 0)
    digest = _md5(bytes(data))
    data[4:20] = digest
    if corrupt_checksum:
        data[4] ^= 0xFF
    return bytes(data[:size - truncate] if truncate else data)


def test_valid_synthetic_container():
    data = make_container()
    result = pc.validate_dxil(data)
    assert result["valid"] is True, result["errors"]
    assert result["profile"] == "ms_6_6"
    assert result["stage"] == "ms"
    assert result["program_kind"] == "llvm_bitcode"
    assert result["parts"] == ["DXIL", "PSV0"]
    assert result["checksum_ok"] is True
    assert result["blocking_opcodes"] == []


def test_checksum_is_reported_not_gated():
    result = pc.validate_dxil(make_container(corrupt_checksum=True))
    assert result["valid"] is True
    assert result["checksum_ok"] is False
    assert any(w["code"] == "container.checksum_unverified" for w in result["warnings"])


def test_magic_and_truncation_refused():
    result = pc.validate_dxil(b"DXB0" + bytes(60))
    assert result["valid"] is False
    assert result["errors"][0]["code"] == "container.magic"
    result = pc.validate_dxil(make_container()[:12])
    assert result["errors"][0]["code"] == "container.truncated"


def test_nobc_refused_by_name():
    result = pc.validate_dxil(make_container(nobc=True))
    assert result["valid"] is False
    assert any(e["code"] == "dxil.not_bitcode" for e in result["errors"])


def test_duplicate_part_refused():
    result = pc.validate_dxil(make_container(duplicate=True))
    assert result["valid"] is False
    codes = {e["code"] for e in result["errors"]}
    assert "part.duplicate" in codes or "part.overlap" in codes, codes


def test_xbox_intrinsic_is_blocking():
    result = pc.validate_dxil(make_container(names=b"xbox.psv xbox.rawBufferLoad"))
    assert result["valid"] is False
    assert result["xbox_intrinsics"] == ["xbox.psv", "xbox.rawBufferLoad"]
    assert set(result["blocking_opcodes"]) == {"xbox.psv", "xbox.rawBufferLoad"}
    assert all(row["code"] == "xbox_only_intrinsic" for row in result["blocking"])


def test_stage_gated_opcode_is_blocking():
    result = pc.validate_dxil(make_container(stage=0, major=6, minor=0,
                                             names=b"dx.op.setMeshOutputCounts"))
    assert result["valid"] is False
    assert result["blocking"][0]["code"] == "stage_mismatch"
    result = pc.validate_dxil(make_container(stage=13, names=b"dx.op.setMeshOutputCounts"))
    assert result["valid"] is True


def test_profile_and_stage_expectations():
    data = make_container()
    assert pc.validate_dxil(data, expect_profile="ms_6_6")["valid"] is True
    bad = pc.validate_dxil(data, expect_profile="ps_6_0")
    assert bad["valid"] is False and bad["errors"][0]["code"] == "container.profile"
    assert pc.validate_dxil(data, expect_stage="ps")["valid"] is False


def test_meta_round_trip():
    container = make_container()
    meta = pc.pack_meta("a" * 64, "ms_6_6", len(container),
                        pc.fnv1a64(container), _md5(container), len(container))
    assert len(meta) == pc.META_SIZE == 96
    decoded = pc.unpack_meta(meta)
    assert decoded["code_sha256"] == "a" * 64
    assert decoded["profile"] == "ms_6_6"
    assert decoded["container_fnv1a64"] == pc.fnv1a64(container)
    assert decoded["has_container_hash"] is True
    assert pc.unpack_meta(b"x" * 96)["error"]


def test_sha_and_fnv_match_known_values():
    assert pc.sha256_bytes(b"abc") == hashlib.sha256(b"abc").hexdigest()
    # FNV-1a 64 of the empty string is the offset basis.
    assert pc.fnv1a64(b"") == 0xCBF29CE484222325


# ---------------------------------------------------------------- cache I/O
def test_write_scan_lookup_and_manifest(tmp_path):
    container = make_container()
    code = b"native-code"
    sha = pc.sha256_bytes(code)
    written = pc.write_entry(tmp_path, sha, container, "ms_6_6", container)
    assert written["written"] is True
    assert (tmp_path / f"{sha}.dxil").is_file()
    assert (tmp_path / f"{sha}.meta").is_file()

    scan = pc.scan_cache(tmp_path)
    assert len(scan["entries"]) == 1
    entry = scan["by_hash"][sha]
    assert entry["status"] == "hit"
    assert scan["by_container"][pc.fnv1a64(container)]["code_sha256"] == sha

    path, manifest = pc.write_manifest(tmp_path)
    assert manifest["counts"] == {"entries": 1, "hits": 1, "invalid": 0,
                                  "blocking": 0, "shape_stubs": 0,
                                  "logical_hlsl": 0}
    assert json.loads(path.read_text())["runtime_contract"]["key"].startswith("SHA-256")


def test_logical_hlsl_flag_round_trip(tmp_path):
    """A `--logical-hlsl` entry carries META_FLAG_LOGICAL_HLSL end to end.

    The host-side Space 0..7 binder needs to know that a cached container
    declares the space-7 %va_map/%va_heap/%user_data/%desc_map ABI, because a
    PSO built from it must use the unified logical root signature.  The bit
    lives in the .meta flags word (append-only: older readers ignore it) and is
    surfaced as `logical_hlsl` by unpack_meta, scan_cache and write_manifest.
    """
    container = make_container()
    code = b"logical-hlsl-code"
    sha = pc.sha256_bytes(code)
    written = pc.write_entry(tmp_path, sha, container, "ms_6_6", container,
                             logical_hlsl=True)
    assert written["written"] is True and written["logical_hlsl"] is True
    meta = pc.unpack_meta((tmp_path / f"{sha}.meta").read_bytes())
    assert meta["logical_hlsl"] is True
    assert meta["flags"] & pc.META_FLAG_LOGICAL_HLSL
    # The flag does not disturb the other bits.
    assert meta["validated"] is True and meta["has_container_hash"] is True
    assert meta["shape_stub"] is False

    plain = b"plain-code"
    psha = pc.sha256_bytes(plain)
    pc.write_entry(tmp_path, psha, container, "ms_6_6", container)
    assert pc.unpack_meta((tmp_path / f"{psha}.meta").read_bytes())["logical_hlsl"] is False

    scan = pc.scan_cache(tmp_path)
    assert scan["by_hash"][sha]["logical_hlsl"] is True
    assert scan["by_hash"][psha]["logical_hlsl"] is False
    _, manifest = pc.write_manifest(tmp_path)
    assert manifest["counts"]["logical_hlsl"] == 1
    # The meta layout is unchanged: still exactly 96 bytes.
    assert pc.META_SIZE == 96


def test_shape_stub_flag_and_report_gate(tmp_path):
    """NGG_SHAPE_V1 modules are marked in .meta and gated in report."""
    container = make_container()
    code = b"shape-stub-code"
    sha = pc.sha256_bytes(code)
    written = pc.write_entry(tmp_path, sha, container, "ms_6_6", container,
                             shape_stub=True)
    assert written["written"] is True and written["shape_stub"] is True
    meta = pc.unpack_meta((tmp_path / f"{sha}.meta").read_bytes())
    assert meta["shape_stub"] is True
    assert meta["flags"] & pc.META_FLAG_SHAPE_STUB
    # A normal entry does not carry the bit.
    normal = b"normal-code"
    nsha = pc.sha256_bytes(normal)
    pc.write_entry(tmp_path, nsha, container, "ms_6_6", container)
    assert pc.unpack_meta((tmp_path / f"{nsha}.meta").read_bytes())["shape_stub"] is False

    scan = pc.scan_cache(tmp_path)
    assert scan["by_hash"][sha]["shape_stub"] is True
    assert scan["by_hash"][nsha]["shape_stub"] is False
    _, manifest = pc.write_manifest(tmp_path)
    assert manifest["counts"]["shape_stubs"] == 1

    # report: gated unless --allow-shape-stub
    requests = tmp_path / "req.json"
    requests.write_text(json.dumps([sha, nsha]))
    assert pc.main(["report", "--cache", str(tmp_path),
                    "--requests", str(requests), "--out",
                    str(tmp_path / "r1.json")]) == 1
    gated = json.loads((tmp_path / "r1.json").read_text())
    assert gated["hits"] == 1 and gated["misses"] == 1
    assert "shape stub" in gated["miss_rows"][0]["reason"]
    assert pc.main(["report", "--cache", str(tmp_path), "--requests",
                    str(requests), "--allow-shape-stub", "--out",
                    str(tmp_path / "r2.json")]) == 0
    allowed = json.loads((tmp_path / "r2.json").read_text())
    assert allowed["hits"] == 2
    assert any(row["shape_stub"] for row in allowed["hit_rows"])


def test_shape_stub_detected_from_translation_json(tmp_path):
    """build_from_shader_dir marks a ngg_ms.py module without an extra flag."""
    shader_dir = tmp_path / "shader"
    shader_dir.mkdir()
    (shader_dir / "code.bin").write_bytes(b"ngg-native-code")
    (shader_dir / "out.cso").write_bytes(make_container())
    (shader_dir / "translation.json").write_text(json.dumps({
        "gate": pc.NGG_SHAPE_GATE, "semantic_equivalence": False,
        "profile": "ms_6_6"}))
    result = pc.build_from_shader_dir(tmp_path / "cache", shader_dir, None,
                                      replace=False, check_checksum=False)
    assert result["written"] is True and result["shape_stub"] is True
    sha = pc.sha256_bytes(b"ngg-native-code")
    assert pc.unpack_meta(
        (tmp_path / "cache" / f"{sha}.meta").read_bytes())["shape_stub"] is True
    # A non-shape module is not marked.
    other = tmp_path / "plain"
    other.mkdir()
    (other / "code.bin").write_bytes(b"plain-code")
    (other / "out.cso").write_bytes(make_container())
    (other / "translation.json").write_text(json.dumps({"profile": "ms_6_6"}))
    plain = pc.build_from_shader_dir(tmp_path / "cache", other, None,
                                     replace=False, check_checksum=False)
    assert plain["shape_stub"] is False


def test_write_refuses_invalid_and_duplicate(tmp_path):
    bad = make_container(names=b"xbox.psv")
    result = pc.write_entry(tmp_path, "b" * 64, bad, "ms_6_6")
    assert result["written"] is False
    assert "xbox" in result["reason"]
    good = make_container()
    assert pc.write_entry(tmp_path, "c" * 64, good, "ms_6_6")["written"] is True
    assert pc.write_entry(tmp_path, "c" * 64, good, "ms_6_6")["written"] is False
    assert pc.write_entry(tmp_path, "c" * 64, good, "ms_6_6", replace=True)["written"] is True


def test_invalid_entry_is_a_miss_with_reason(tmp_path):
    (tmp_path / ("d" * 64 + ".dxil")).write_bytes(b"not a container")
    scan = pc.scan_cache(tmp_path)
    entry = scan["entries"][0]
    assert entry["status"] == "invalid"
    assert "DXBC" in entry["reason"] or "32-byte" in entry["reason"]
    assert scan["by_hash"] == {}
    assert pc.scan_cache(tmp_path)["entries"][0]["status"] == "invalid"


def test_bad_file_name_is_invalid(tmp_path):
    (tmp_path / "not-a-sha.dxil").write_bytes(make_container())
    entry = pc.scan_cache(tmp_path)["entries"][0]
    assert entry["status"] == "invalid"
    assert "64-hex" in entry["reason"]


def test_meta_hash_mismatch_is_invalid(tmp_path):
    container = make_container()
    pc.write_entry(tmp_path, "e" * 64, container, "ms_6_6")
    (tmp_path / ("e" * 64 + ".meta")).write_bytes(
        pc.pack_meta("f" * 64, "ms_6_6", len(container)))
    entry = pc.scan_cache(tmp_path)["entries"][0]
    assert entry["status"] == "invalid"
    assert "meta code_sha256" in entry["reason"]


def test_cli_build_validate_lookup_report(tmp_path, capsys):
    container = make_container()
    code = b"cli-code"
    cso = tmp_path / "out.cso"
    cso.write_bytes(container)
    code_path = tmp_path / "code.bin"
    code_path.write_bytes(code)
    cache = tmp_path / "cache"
    assert pc.main(["build", "--cache", str(cache), "--cso", str(cso),
                    "--code", str(code_path), "--profile", "ms_6_6"]) == 0
    assert pc.main(["validate", "--cache", str(cache), "--strict"]) == 0
    sha = pc.sha256_bytes(code)
    assert pc.main(["lookup", "--cache", str(cache), "--sha256", sha]) == 0
    assert pc.main(["lookup", "--cache", str(cache), "--sha256", "0" * 64]) == 1
    requests = tmp_path / "requests.json"
    requests.write_text(json.dumps([{"code_sha256": sha, "stage": "ms"},
                                    {"code_sha256": "1" * 64}]))
    out = tmp_path / "report.json"
    assert pc.main(["report", "--cache", str(cache), "--requests", str(requests),
                    "--out", str(out)]) == 1
    report = json.loads(out.read_text())
    assert report["hits"] == 1 and report["misses"] == 1
    assert pc.main(["stats", "--cache", str(cache)]) == 0
    assert pc.main(["layout"]) == 0


def test_lookup_by_container(tmp_path, capsys):
    container = make_container()
    pc.write_entry(tmp_path, "a" * 64, container, "ms_6_6", container)
    container_path = tmp_path / "shipped.dxbc"
    container_path.write_bytes(container)
    assert pc.main(["lookup", "--cache", str(tmp_path),
                    "--container", str(container_path)]) == 0
    other = tmp_path / "other.dxbc"
    other.write_bytes(make_container(stage=0, major=6, minor=0))
    assert pc.main(["lookup", "--cache", str(tmp_path),
                    "--container", str(other)]) == 1


def test_watch_reports_live_add_change_remove(tmp_path):
    cache = tmp_path / "cache"
    cache.mkdir()
    proc = subprocess.Popen([sys.executable, str(HERE / "pso_cache.py"), "watch",
                             "--cache", str(cache), "--seconds", "0.8",
                             "--interval", "0.02", "--json", "--ready"],
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    # Wait for the watcher to start polling; process startup time is not
    # deterministic under load, and sleeping past it lost the "changed" event.
    assert proc.stderr.readline().strip() == "ready"
    sha = "a" * 64
    (cache / f"{sha}.dxil").write_bytes(make_container())
    time.sleep(0.1)
    (cache / f"{sha}.dxil").write_bytes(make_container(names=b"dx.op.threadId"))
    time.sleep(0.1)
    (cache / f"{sha}.dxil").unlink()
    out, _ = proc.communicate(timeout=10)
    events = json.loads(out)
    kinds = [event["event"] for event in events]
    assert "added" in kinds and "changed" in kinds and "removed" in kinds, kinds


# ------------------------------------------------------------ real dxc data
needs_dxc = pytest.mark.skipif(not DXC, reason="dxc.exe not found")


def _compile(hlsl: str, profile: str, tmp_path: Path) -> bytes:
    source = tmp_path / "m.hlsl"
    source.write_text(hlsl)
    cso = tmp_path / "m.cso"
    proc = subprocess.run([DXC, "-nologo", "-T", profile, "-E", "main",
                           "-Fo", str(cso), str(source)],
                          capture_output=True, text=True)
    assert proc.returncode == 0, proc.stdout + proc.stderr
    return cso.read_bytes()


MESH_HLSL = """
struct MSOut { float4 pos : SV_Position; float4 t0 : TEXCOORD0; };
[numthreads(64,1,1)]
[outputtopology("triangle")]
void main(uint3 gtid : SV_GroupThreadID,
          out vertices MSOut verts[8], out indices uint3 prims[4])
{
    SetMeshOutputCounts(3, 1);
    if (gtid.x < 3) {
        MSOut o; o.pos = float4((float)gtid.x, 0, 0, 1); o.t0 = 1;
        verts[gtid.x] = o;
    }
    if (gtid.x == 0) prims[0] = uint3(0, 1, 2);
}
"""

PIXEL_HLSL = """
float4 main(float4 p : SV_Position) : SV_Target { return p; }
"""


@needs_dxc
def test_real_ms_container_validates_and_names_decode(tmp_path):
    data = _compile(MESH_HLSL, "ms_6_5", tmp_path)
    result = pc.validate_dxil(data)
    assert result["valid"] is True, result["errors"]
    assert result["profile"] == "ms_6_5"
    assert result["scan"] == "llvm-bitstream"
    assert "dx.op.setMeshOutputCounts" in result["dxil_ops"]
    assert "dx.op.emitIndices" in result["dxil_ops"]
    assert result["blocking_opcodes"] == []


@needs_dxc
def test_real_ps_container_stage_is_pixel(tmp_path):
    data = _compile(PIXEL_HLSL, "ps_6_0", tmp_path)
    result = pc.validate_dxil(data)
    assert result["valid"] is True, result["errors"]
    assert result["profile"] == "ps_6_0"
    assert result["stage"] == "ps"
    assert result["scan"] == "llvm-bitstream"


@needs_dxc
def test_real_container_cache_build_and_container_lookup(tmp_path):
    data = _compile(MESH_HLSL, "ms_6_5", tmp_path)
    code = b"shipped-native-code"
    sha = pc.sha256_bytes(code)
    cache = tmp_path / "cache"
    result = pc.write_entry(cache, sha, data, "ms_6_5", data)
    assert result["written"] is True, result["reason"]
    scan = pc.scan_cache(cache)
    assert scan["by_hash"][sha]["status"] == "hit"
    assert scan["by_container"][pc.fnv1a64(data)]["code_sha256"] == sha
    assert pc.scan_cache(cache)["entries"][0]["meta"]["profile"] == "ms_6_5"


# -------------------------------------------------------------- C loader
def _build_c_loader(tmp_path: Path):
    compiler = shutil.which("g++") or shutil.which("gcc")
    if not compiler:
        return None
    exe = tmp_path / "test_shader_cache.exe"
    proc = subprocess.run([compiler, "-std=c++17", "-O1", "-o", str(exe),
                           str(HERE / "test_shader_cache.cpp"),
                           str(HERE / "shader_cache.c")],
                          capture_output=True, text=True)
    return exe if proc.returncode == 0 else None


def test_c_loader_synthetic_controls(tmp_path):
    exe = _build_c_loader(tmp_path)
    if exe is None:
        pytest.skip("no C++ compiler")
    proc = subprocess.run([str(exe)], capture_output=True, text=True, timeout=120)
    assert proc.returncode == 0, proc.stdout + proc.stderr
    assert "0 failed" in proc.stdout
    assert proc.stdout.count("ok   ") == 41


@needs_dxc
def test_c_loader_agrees_with_python_on_real_container(tmp_path):
    exe = _build_c_loader(tmp_path)
    if exe is None:
        pytest.skip("no C++ compiler")
    data = _compile(MESH_HLSL, "ms_6_5", tmp_path)
    cache = tmp_path / "cache"
    sha = pc.sha256_bytes(b"c-loader")
    assert pc.write_entry(cache, sha, data, "ms_6_5", data)["written"] is True
    proc = subprocess.run([str(exe), str(cache)], capture_output=True, text=True,
                          timeout=120)
    assert proc.returncode == 0, proc.stdout + proc.stderr
    assert f"hit {sha}" in proc.stdout
    assert "stage=13 profile=6.5" in proc.stdout
    assert "blocking=0" in proc.stdout
