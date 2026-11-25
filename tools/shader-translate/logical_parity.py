#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""logical_parity.py -- run strict-proven shipped compute programs through the
strict translator and through external-translator `--logical-hlsl` + the Space 0..7 binder,
and compare the GPU outputs.

For each program (default: five buffer-writing strict-v1 proofs):

  1. strict side: `d3d12_run.exe out.cso <uav reg> <uav space> 1 1 1 1 1
     strict.bin --proof translation.json --bufuav <reg> <space>` on the RTX
     3060, then compare to the recorded CPU reference `expected.bin`.
  2. logical side: translate the shipped code span (the local `code.bin`, not
     the game archive) with the same chain `leonida_hlsl.py prepopulate` uses
     (`rdna2spirv.py --logical-hlsl` -> spirv-val -> spirv-cross --hlsl
     --shader-model 66 -> dxcompiler.dll), then run the DXIL through the real
     binder (`build/d3d12_logical.exe`, linked against
     tools/devicex-proxy/src/devicex_logical.cpp) with the destination page
     seeded by the same `i+1` pattern the strict runner uses.
  3. compare the logical destination page with the strict GPU output, dword for
     dword, and report parity.

It also runs five one-draw GPU micro-tests of the HLSL constructs the logical
path relies on (SNORM and BC5 sampling, flat interpolation, DST_SEL channel
selection, SampleCmpLevelZero) against CPU references, through
`build/d3d12_microtest.exe` (built on demand):

    snorm_rgba8, bc5_unorm, flat_interp, dst_sel_permute, sample_cmp_lz

Nothing here reads or writes the game archive: the shipped code span is the
`code.bin` the strict census already extracted under
`extract/shader-translate/<program>/`.

Usage:
    python tools/shader-translate/logical_parity.py [--out DIR] [--warp]
"""

from __future__ import annotations

import argparse
import json
import os
import struct
import subprocess
import sys
import types
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
EXTRACT = ROOT / "extract" / "shader-translate"

# program -> (descriptor SGPR, UAV register, UAV space, thread group)
PROGRAMS = {
    "cs_buf_decal":      {"desc_sgpr": 4, "reg": 24, "space": 1, "tg": [1, 1, 1]},
    "cs_buf_initargs":   {"desc_sgpr": 4, "reg": 8,  "space": 1, "tg": [1, 1, 1]},
    "buf_projbox":       {"desc_sgpr": 4, "reg": 34, "space": 1, "tg": [1, 1, 1]},
    "buf_bilateral":     {"desc_sgpr": 5, "reg": 47, "space": 1, "tg": [1, 1, 1]},
    "buf_clearpatches":  {"desc_sgpr": 4, "reg": 17, "space": 1, "tg": [1, 1, 1]},
}
BUFFER_BYTES = 0x1000
DEST_VA = 0x50000000
DESC_VA = 0x40000000


def sha256(data: bytes) -> str:
    import hashlib
    return hashlib.sha256(data).hexdigest()


def build_tools(work: Path):
    sys.path.insert(0, str(HERE))
    import leonida_hlsl as L
    args = types.SimpleNamespace(dxcompiler=None, dxc_timeout=120.0, dxc_inline_limit=262144,
                                 dxc_opt="O1", dxc_large_hlsl=1000000, spirv_tools=None,
                                 spirv_cross=None, skip_spirv_val=False)
    tools = L.build_tools(args, work / "dxc-scratch")
    return L, tools


def translate_logical(L, tools, program: str, work: Path):
    """Translate the local shipped code span to a logical DXIL container."""
    import spirv_probe
    src = EXTRACT / program
    # external-translator infers the stage from the listing's name prefix.
    name = "cs_" + program
    root = work / name
    (root / "s").mkdir(parents=True, exist_ok=True)
    (root / "fssm").mkdir(parents=True, exist_ok=True)
    cso = root / f"{name}.cso"
    record = {"program": program, "name": name, "steps": {}}
    if cso.is_file():
        record["steps"]["reused"] = True
    else:
        code = (src / "code.bin").read_bytes()
        lines, count = spirv_probe.disassembly_lines(code, name)
        record["code_bytes"] = len(code)
        record["instructions"] = count
        (root / "s" / f"{name}.s").write_text("\n".join(lines) + "\n", encoding="utf-8")
        (root / "fssm" / f"{name}.fssm").write_bytes((src / "fssm.bin").read_bytes())
        out = root / "spv"
        out.mkdir(exist_ok=True)
        env = dict(os.environ)
        if tools["spirv_tools"]:
            env["PATH"] = str(tools["spirv_tools"]) + os.pathsep + env.get("PATH", "")
        tr = L.leonida_translate(root / "s", out, env, logical=True)
        record["steps"]["translate"] = {"exit": tr["exit"], "first_line": tr["first_line"]}
        spv = out / f"{name}.spv"
        if not spv.is_file():
            record["reason"] = "translator refused: " + tr["first_line"]
            return record
        text = (out / f"{name}.spvasm").read_text(encoding="utf-8", errors="replace")
        record["va_table"] = "%va_map" in text and "%va_heap" in text
        record["memory_model"] = text.split("OpMemoryModel")[1].split()[0] if "OpMemoryModel" in text else None
        val = L.run([tools["spirv_val"], "--target-env", "vulkan1.2", str(spv)])
        record["steps"]["spirv_val"] = val["exit"]
        cross = L.run([tools["spirv_cross"], str(spv), "--hlsl", "--shader-model", "66"])
        record["steps"]["spirv_cross"] = {"exit": cross["exit"], "first_line": cross["first_line"]}
        if cross["exit"] != 0:
            record["reason"] = "spirv-cross: " + cross["first_line"]
            return record
        hlsl = cross["stdout"]
        (root / f"{name}.hlsl").write_text(hlsl, encoding="utf-8")
        entry = L.hlsl_entry(hlsl)
        ok, dxil, errors, compiled, helpers = L.compile_hlsl(tools, hlsl, "cs_6_6", entry)
        record["steps"]["dxc"] = {"ok": ok, "entry": entry}
        if not ok:
            record["reason"] = "dxc: " + L.first_error(errors)
            return record
        cso.write_bytes(dxil)
        validation = L.pso_cache.validate_dxil(dxil, expect_profile="cs_6_6")
        record["dxil_valid"] = validation["valid"]
        record["dxil_bytes"] = len(dxil)
        record["hlsl_bytes"] = len(hlsl)
        record["dxil_sha256"] = sha256(dxil)
        if not validation["valid"]:
            record["reason"] = "DXIL container: " + validation["errors"][0]["detail"]
            return record
    record["dxil"] = str(cso)
    record["status"] = "translated"
    return record


def run_strict(program: str, spec: dict, out_path: Path) -> dict:
    runner = HERE / "build" / "d3d12_run.exe"
    src = EXTRACT / program
    proof = src / "translation.json"
    cso = src / "out.cso"
    record = {"ok": False}
    if not runner.is_file():
        record["detail"] = f"missing {runner}"
        return record
    argv = [str(runner), str(cso), str(spec["reg"]), str(spec["space"]), "1", "1", "1", "1", "1",
            str(out_path), "--proof", str(proof), "--bufuav", str(spec["reg"]), str(spec["space"])]
    proc = subprocess.run(argv, capture_output=True, text=True, encoding="utf-8", errors="replace")
    record["exit"] = proc.returncode
    record["detail"] = (proc.stdout or proc.stderr or "").strip().splitlines()[-1:] or [""]
    record["ok"] = proc.returncode == 0 and out_path.is_file()
    return record


def run_logical(program: str, spec: dict, dxil: Path, seed: Path, out_path: Path, warp: bool) -> dict:
    runner = HERE / "build" / "d3d12_logical.exe"
    record = {"ok": False}
    if not runner.is_file():
        record["detail"] = f"missing {runner}"
        return record
    argv = [str(runner), "--dxil", str(dxil), "--heap-out", str(out_path), "--seed", str(seed),
            "--groups", "1", "--desc-sgpr", str(spec["desc_sgpr"]),
            "--desc-va", hex(DESC_VA), "--dest-va", hex(DEST_VA)]
    if warp:
        argv.append("--warp")
    proc = subprocess.run(argv, capture_output=True, text=True, encoding="utf-8", errors="replace")
    record["exit"] = proc.returncode
    record["detail"] = (proc.stdout or proc.stderr or "").strip().splitlines()[-1:] or [""]
    record["ok"] = proc.returncode == 0 and out_path.is_file()
    return record


def dest_page(heap: bytes) -> bytes:
    base = 1 << 20  # page slot 1 = destination (desc published first)
    return heap[base * 4: base * 4 + BUFFER_BYTES]


# ---------------------------------------------------------------------------
# GPU micro-tests for the HLSL constructs the logical path relies on:
# SNORM sampling, BC5 sampling, flat interpolation, DST_SEL channel selection
# and SampleCmpLevelZero.  Each case draws one fullscreen triangle into a 1x1
# RGBA32F target and compares the four readback floats with a CPU reference,
# byte for byte.

MICRO_VS = """
struct O { float4 pos : SV_Position; float4 color : TEXCOORD0; };
O main(float2 p : POSITION, float4 c : TEXCOORD0)
{
    O o;
    o.pos = float4(p, 0, 1);
    o.color = c;
    return o;
}
"""

MICRO_PS_SAMPLE = """
Texture2D<float4> tex : register(t0, space0);
SamplerState smp : register(s0, space0);
float4 main(float4 pos : SV_Position) : SV_Target
{
    return tex.Sample(smp, float2(0.5, 0.5));
}
"""

MICRO_PS_FLAT = """
struct I { float4 pos : SV_Position; nointerpolation float4 color : TEXCOORD0; };
float4 main(I i) : SV_Target
{
    return i.color;
}
"""

MICRO_PS_DST_SEL = """
struct I { float4 pos : SV_Position; nointerpolation float4 color : TEXCOORD0; };
float4 main(I i) : SV_Target
{
    /* DST_SEL w/z/y/x: a channel permutation, not a blend. */
    return float4(i.color.w, i.color.z, i.color.y, i.color.x);
}
"""

MICRO_PS_COMPARE = """
Texture2D<float> shadow : register(t0, space0);
SamplerComparisonState smp : register(s0, space0);
float4 main(float4 pos : SV_Position) : SV_Target
{
    float v = shadow.SampleCmpLevelZero(smp, float2(0.5, 0.5), 0.5);
    return float4(v, v, v, v);
}
"""

DXGI_R8G8B8A8_SNORM = 31
DXGI_BC5_UNORM = 83
DXGI_R32_FLOAT = 41

MICRO_CASES = [
    {
        "name": "snorm_rgba8",
        "ps": MICRO_PS_SAMPLE,
        "texture": (DXGI_R8G8B8A8_SNORM, 1, 1, bytes([0x7F, 0x81, 0x00, 0x80])),
        # D3D SNORM normalises by 127 and clamps: 127 -> 1, -127/-128 -> -1, 0 -> 0.
        "expect": (1.0, -1.0, 0.0, -1.0),
    },
    {
        "name": "bc5_unorm",
        "ps": MICRO_PS_SAMPLE,
        # One 4x4 block: red endpoints 0/0 + zero indices -> 0;
        # green endpoints 255/255 + zero indices -> 1.
        "texture": (DXGI_BC5_UNORM, 4, 4,
                    bytes([0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0])),
        "expect": (0.0, 1.0, 0.0, 1.0),
    },
    {
        "name": "flat_interp",
        "ps": MICRO_PS_FLAT,
        "expect": (0.25, 0.5, 0.75, 1.0),      # provoking (first) vertex colour
    },
    {
        "name": "dst_sel_permute",
        "ps": MICRO_PS_DST_SEL,
        "expect": (1.0, 0.75, 0.5, 0.25),
    },
    {
        "name": "sample_cmp_lz",
        "ps": MICRO_PS_COMPARE,
        "texture": (DXGI_R32_FLOAT, 1, 1, struct.pack("<f", 0.75)),
        # LESS_EQUAL compares (reference, texel): 0.5 <= 0.75 -> 1.0.
        "expect": (1.0, 1.0, 1.0, 1.0),
    },
]


def ensure_micro_runner() -> Path:
    exe = HERE / "build" / "d3d12_microtest.exe"
    src = HERE / "d3d12_microtest.cpp"
    if exe.is_file() and exe.stat().st_mtime >= src.stat().st_mtime:
        return exe
    proc = subprocess.run(["g++", "-O2", "-std=c++17", "-Wall", "-Wextra", "-o", str(exe),
                           str(src), "-ld3d12", "-ldxgi", "-lole32"],
                          capture_output=True, text=True)
    if proc.returncode != 0:
        raise RuntimeError("d3d12_microtest build failed:\n" + (proc.stderr or proc.stdout))
    return exe


def run_micro(L, tools, out: Path, warp: bool) -> list:
    exe = ensure_micro_runner()
    work = out / "micro"
    work.mkdir(parents=True, exist_ok=True)
    ok, vs_dxil, errors, _, _ = L.compile_hlsl(tools, MICRO_VS, "vs_6_6", "main")
    if not ok:
        raise RuntimeError("micro VS dxc: " + L.first_error(errors))
    vs_path = work / "micro.vs.dxil"
    vs_path.write_bytes(vs_dxil)
    rows = []
    for case in MICRO_CASES:
        entry = {"case": case["name"]}
        ok, dxil, errors, _, _ = L.compile_hlsl(tools, case["ps"], "ps_6_6", "main")
        if not ok:
            entry["reason"] = "dxc: " + L.first_error(errors)
            entry["equal"] = False
            rows.append(entry)
            continue
        ps_path = work / f"{case['name']}.ps.dxil"
        ps_path.write_bytes(dxil)
        argv = [str(exe), "--vs", str(vs_path), "--ps", str(ps_path),
                "--out", str(work / f"{case['name']}.bin")]
        if "texture" in case:
            fmt, w, h, data = case["texture"]
            tex_path = work / f"{case['name']}.tex"
            tex_path.write_bytes(data)
            argv += ["--texture", str(fmt), str(w), str(h), str(tex_path)]
        if case["name"] == "sample_cmp_lz":
            argv.append("--compare")
        if warp:
            argv.append("--warp")
        proc = subprocess.run(argv, capture_output=True, text=True, encoding="utf-8",
                              errors="replace")
        entry["exit"] = proc.returncode
        actual_path = work / f"{case['name']}.bin"
        expected = struct.pack("<4f", *case["expect"])
        if proc.returncode != 0 or not actual_path.is_file():
            entry["reason"] = (proc.stdout or proc.stderr or "").strip().splitlines()[-1:]
            entry["equal"] = False
        else:
            actual = actual_path.read_bytes()
            entry["expected"] = list(case["expect"])
            entry["actual"] = list(struct.unpack("<4f", actual[:16])) if len(actual) >= 16 else []
            differing = sum(1 for a, b in zip(actual[:16], expected) if a != b)
            entry["equal"] = differing == 0 and len(actual) >= 16
            entry["differing_bytes"] = differing
        rows.append(entry)
    return rows



def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=Path, default=EXTRACT / "_logical_parity")
    parser.add_argument("--warp", action="store_true", help="run the logical side on WARP too")
    parser.add_argument("--programs", nargs="*", default=list(PROGRAMS))
    parser.add_argument("--no-micro", action="store_true",
                        help="skip the GPU format/flat/compare micro-tests")
    args = parser.parse_args(argv)
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)

    seed = out / "seed.bin"
    if not seed.is_file():
        seed.write_bytes(b"".join(struct.pack("<I", i + 1) for i in range(BUFFER_BYTES // 4)))

    L, tools = build_tools(out)
    report = {"schema": "shader-translate/logical-parity/1", "programs": [], "warp": args.warp}
    rows = []
    for program in args.programs:
        spec = PROGRAMS[program]
        entry = {"program": program, "spec": spec}
        entry["logical"] = translate_logical(L, tools, program, out)
        strict_bin = out / f"{program}.strict.bin"
        entry["strict_run"] = run_strict(program, spec, strict_bin)
        expected = EXTRACT / program / "expected.bin"
        if strict_bin.is_file() and expected.is_file():
            entry["strict_vs_reference"] = strict_bin.read_bytes() == expected.read_bytes()
        logical_ok = entry["logical"].get("dxil") is not None
        if logical_ok:
            heap = out / f"{program}.heap.bin"
            entry["logical_run"] = run_logical(program, spec, Path(entry["logical"]["dxil"]), seed,
                                               heap, args.warp)
            if heap.is_file() and strict_bin.is_file():
                page = dest_page(heap.read_bytes())
                strict = strict_bin.read_bytes()[:BUFFER_BYTES]
                differing = sum(1 for a, b in zip(page, strict) if a != b)
                entry["parity"] = {
                    "bytes": len(strict),
                    "differing_bytes": differing,
                    "equal": differing == 0,
                }
                entry["logical_first8"] = list(struct.unpack_from("<8I", page, 0))
                entry["strict_first8"] = list(struct.unpack_from("<8I", strict, 0))
        report["programs"].append(entry)
        rows.append(entry)

    (out / "logical-parity.json").write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")

    print(f"{'program':22} {'logical DXIL':13} {'strict==ref':11} {'logical run':11} {'parity':8} first dwords (strict | logical)")
    for e in rows:
        lg = e["logical"]
        dxil = "valid" if lg.get("dxil_valid") else ("reused" if lg.get("dxil") else "refused")
        st = "yes" if e.get("strict_vs_reference") else "no"
        lr = "ok" if (e.get("logical_run") or {}).get("ok") else "fail"
        p = e.get("parity") or {}
        par = ("equal" if p.get("equal") else f"{p.get('differing_bytes')}B") if p else "-"
        s8 = e.get("strict_first8")
        l8 = e.get("logical_first8")
        tail = ""
        if s8 and l8:
            tail = f"{s8[:4]} | {l8[:4]}"
        print(f"{e['program']:22} {dxil:13} {st:11} {lr:11} {par:8} {tail}")
    equal = sum(1 for e in rows if (e.get("parity") or {}).get("equal"))
    print(f"\nparity: {equal}/{len(rows)} programs byte-identical")

    micro_equal = 0
    if not args.no_micro:
        micro = run_micro(L, tools, out, args.warp)
        report["micro"] = micro
        (out / "logical-parity.json").write_text(json.dumps(report, indent=1) + "\n",
                                                 encoding="utf-8")
        print(f"\n{'micro case':20} {'result':8} actual")
        for e in micro:
            if e.get("equal"):
                micro_equal += 1
            print(f"{e['case']:20} {'equal' if e.get('equal') else 'DIFF':8} {e.get('actual', e.get('reason'))}")
        print(f"micro: {micro_equal}/{len(micro)} GPU cases byte-identical")
    print(f"-> {out / 'logical-parity.json'}")
    return 0 if (equal == len(rows) and micro_equal == (0 if args.no_micro else len(MICRO_CASES))) else 1


if __name__ == "__main__":
    raise SystemExit(main())
