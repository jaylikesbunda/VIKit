#!/usr/bin/env python3
"""End-to-end mesh PSO proof: translated ms_6_6 + ps_6_6 -> real D3D12 PSO.

Chain
-----
1. read one shipped ``ms_6_6`` container from the archive (default
   ``MSNC_VS_Cable_LocalShadow_bfd6df04_Wrapped`` at 0x4668d, whose OSG1 is
   exactly ``SV_Position`` + ``TEXCOORD0``);
2. lower it with ``mesh_gs_lower --ngg-fallback`` (gate ``ngg-shape-v1``:
   counts from runtime metadata, indices from ``exp prim``, vertices from
   ``exp pos0``/``paramN``, 2x32 groupshared Wave64 emulation);
3. compile the module with ``dxc -T ms_6_5``;
4. take the strict ``ps_6_6`` translation of the shipped ``PS_Clear``
   (``raster.py`` strict-v1 output), verify its ``code_sha256`` against the
   archive, and compile it with ``dxc -T ps_6_0``;
5. create a real D3D12 mesh PSO on the RTX 3060 and WARP with the Debug Layer
   active, optionally dispatch one ``DispatchMesh(1,1,1)``;
6. run negative controls (truncated MS, PS input signature mismatch, non-mesh
   MS profile) and require each to fail.

A pass is a PSO/driver acceptance of a shape-lowered mesh module, not a
semantic translation of the native arithmetic and not a draw/readback.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import mmap
import shutil
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import mesh_gs  # noqa: E402
import mesh_gs_lower as L  # noqa: E402
import ngg_ms  # noqa: E402

SCHEMA = "vice.mesh-pso-proof/1"
DEFAULT_MS_OFFSET = "0x4668d"          # MSNC_VS_Cable_LocalShadow_bfd6df04
DEFAULT_PS_OFFSET = "0x5176e02"        # PS_Clear_6e5520d1
DEFAULT_PS_DIR = ROOT / "extract" / "shader-translate" / "raster-gate" / "positive"
DEFAULT_OUT = ROOT / "extract" / "shader-translate" / "mesh-pso-proof"


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def find_row(rows, offset):
    for row in rows:
        if row["payload_offset"].lower() == offset.lower():
            return row
    return None


def run(argv, log_path: Path | None = None):
    proc = subprocess.run([str(a) for a in argv], capture_output=True, text=True,
                          encoding="utf-8", errors="replace", timeout=180)
    if log_path:
        log_path.write_text(" ".join(str(a) for a in argv) + "\n\n" +
                            (proc.stdout or "") + (proc.stderr or ""),
                            encoding="utf-8")
    return proc


def compile_hlsl(dxc, source: Path, profile: str, cso: Path, log: Path):
    proc = run([dxc, "-nologo", "-T", profile, "-E", "main", "-Fo", cso, source], log)
    return {"ok": proc.returncode == 0 and cso.is_file(),
            "exit": proc.returncode, "profile": profile,
            "cso": str(cso), "bytes": cso.stat().st_size if cso.is_file() else 0,
            "sha256": sha256(cso.read_bytes()) if cso.is_file() else None,
            "log": str(log),
            "detail": (proc.stdout + proc.stderr).strip().splitlines()[-1]
            if (proc.stdout + proc.stderr).strip() else ""}


def runner_call(runner, ms_cso, ps_cso, out_json, log, extra=()):
    argv = [runner, ms_cso, ps_cso, "--cbv", "21", "1",
            "--json", out_json, *extra]
    proc = run(argv, log)
    record = {"exit": proc.returncode, "log": str(log), "json": str(out_json),
              "stdout": proc.stdout.strip().splitlines()}
    if Path(out_json).is_file():
        record["result"] = json.loads(Path(out_json).read_text(encoding="utf-8"))
    return record


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--archive", type=Path, default=mesh_gs.DEFAULT_ARCHIVE)
    parser.add_argument("--programs", type=Path, default=mesh_gs.DEFAULT_PROGRAMS)
    parser.add_argument("--ms-offset", default=DEFAULT_MS_OFFSET)
    parser.add_argument("--ps-offset", default=DEFAULT_PS_OFFSET)
    parser.add_argument("--ps-dir", type=Path, default=DEFAULT_PS_DIR)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--runner", type=Path, default=HERE / "build" / "d3d12_mesh.exe")
    parser.add_argument("--dxc", default=None)
    parser.add_argument("--build", action="store_true",
                        help="compile d3d12_mesh.cpp with g++ into build/")
    parser.add_argument("--no-warp", action="store_true")
    parser.add_argument("--no-dispatch", action="store_true")
    parser.add_argument("--skip-negative", action="store_true")
    args = parser.parse_args(argv)

    out = args.out.resolve()
    if out.exists() and any(out.iterdir()):
        parser.error(f"--out must be new or empty: {out}")
    out.mkdir(parents=True, exist_ok=True)
    dxc = args.dxc or L.tr.find_dxc(None)
    if not dxc:
        parser.error("dxc.exe not found (pass --dxc)")

    runner = args.runner.resolve()
    build = None
    if args.build:
        exe = HERE / "build" / "d3d12_mesh.exe"
        exe.parent.mkdir(parents=True, exist_ok=True)
        proc = run(["g++", "-std=c++17", "-O2", "-o", exe,
                    HERE / "d3d12_mesh.cpp", "-ld3d12", "-ldxgi", "-lole32", "-luuid"],
                   out / "build.log")
        build = {"ok": proc.returncode == 0, "exit": proc.returncode,
                 "exe": str(exe), "sha256": sha256(exe.read_bytes()) if exe.is_file() else None}
        runner = exe
    if not runner.is_file():
        parser.error(f"--runner does not exist: {runner}")

    rows = mesh_gs.read_tsv(args.programs)
    ms_row = find_row(rows, args.ms_offset)
    ps_row = find_row(rows, args.ps_offset)
    if ms_row is None or ps_row is None:
        parser.error("the ms/ps payload offsets are not in programs.tsv")

    # ---- 1/2. shipped MS -> shape-lowered HLSL ---------------------------
    with args.archive.open("rb") as file, mmap.mmap(file.fileno(), 0,
                                                    access=mmap.ACCESS_READ) as data:
        facts = L.probe_container(data, ms_row)
        ps_facts = L.probe_container(data, ps_row)
    decoded = L.decode_code(facts["code"])
    evidence = L.ms_evidence(facts, decoded)
    declaration = {
        "numthreads": [64, 1, 1], "output_topology": "triangle",
        "max_vertices": 64, "max_primitives": 64,
        "vertex_count": 64, "primitive_count": 64,
    }
    lowering = L.lower_mesh(evidence, declaration, None, dxc, ngg_fallback=True)
    record = {
        "schema": SCHEMA,
        "generated_utc": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "archive": str(args.archive),
        "dxc": str(dxc),
        "runner": str(runner),
        "build": build,
        "mesh_stage": {
            "payload_offset": ms_row["payload_offset"],
            "name": facts["name"],
            "code_sha256": facts["code_sha256"],
            "code_bytes": facts["code_bytes"],
            "instructions": decoded["count"],
            "osg1": [{"semantic": item.get("semantic"),
                      "semantic_index": item["semantic_index"],
                      "mask": item["mask"], "register": item["register"]}
                     for item in facts["osg1"]["items"]],
            "declaration": declaration,
            "lowering_status": lowering["status"],
            "gate": lowering.get("gate"),
            "semantic_equivalence": lowering.get("semantic_equivalence"),
            "shape": (lowering.get("shape_lowering") or {}).get("summary"),
            "payload_components": (lowering.get("shape_lowering") or {}).get(
                "payload_components"),
            "payload_resolved": (lowering.get("shape_lowering") or {}).get(
                "payload_resolved"),
            "refusals": lowering.get("refusals"),
        },
        "pixel_stage": {
            "payload_offset": ps_row["payload_offset"],
            "name": ps_facts["name"],
            "code_sha256": ps_facts["code_sha256"],
        },
    }
    if lowering["status"] != "shape":
        record["result"] = "fail"
        record["detail"] = "the MS shape lowering refused"
        (out / "mesh-pso-proof.json").write_text(json.dumps(record, indent=1) + "\n",
                                                encoding="utf-8")
        print(json.dumps(record["detail"], indent=1))
        return 1

    ms_source = out / "mesh-ms.hlsl"
    ms_source.write_text(lowering["hlsl"], encoding="utf-8")
    record["mesh_stage"]["hlsl"] = str(ms_source)
    record["mesh_stage"]["hlsl_sha256"] = sha256(lowering["hlsl"].encode())
    ms_compile = compile_hlsl(dxc, ms_source, "ms_6_5", out / "mesh-ms.cso",
                              out / "dxc-ms.log")
    record["mesh_stage"]["compile"] = ms_compile
    if not ms_compile["ok"]:
        record["result"] = "fail"
        record["detail"] = f"MS dxc: {ms_compile['detail']}"
        (out / "mesh-pso-proof.json").write_text(json.dumps(record, indent=1) + "\n",
                                                encoding="utf-8")
        print(record["detail"])
        return 1

    # ---- 3. strict PS translation, provenance checked --------------------
    ps_hlsl = args.ps_dir / "ps.hlsl"
    ps_proof = args.ps_dir / "ps-translation.json"
    if not ps_hlsl.is_file() or not ps_proof.is_file():
        parser.error(f"missing the strict PS translation in {args.ps_dir}")
    ps_meta = json.loads(ps_proof.read_text(encoding="utf-8"))
    provenance_ok = (ps_meta.get("code_sha256") == ps_facts["code_sha256"]
                     and ps_meta.get("payload_offset", "").lower()
                     == ps_row["payload_offset"].lower()
                     and ps_meta.get("gate") == "strict-v1")
    record["pixel_stage"].update({
        "translation": str(ps_proof),
        "translation_gate": ps_meta.get("gate"),
        "translation_code_sha256": ps_meta.get("code_sha256"),
        "provenance_ok": provenance_ok,
        "hlsl": str(ps_hlsl),
        "hlsl_sha256": sha256(ps_hlsl.read_bytes()),
    })
    if not provenance_ok:
        record["result"] = "fail"
        record["detail"] = ("the PS translation is not a strict-v1 translation of "
                            "the shipped PS at that offset")
        (out / "mesh-pso-proof.json").write_text(json.dumps(record, indent=1) + "\n",
                                                encoding="utf-8")
        print(record["detail"])
        return 1
    ps_compile = compile_hlsl(dxc, ps_hlsl, "ps_6_0", out / "mesh-ps.cso",
                              out / "dxc-ps.log")
    record["pixel_stage"]["compile"] = ps_compile
    if not ps_compile["ok"]:
        record["result"] = "fail"
        record["detail"] = f"PS dxc: {ps_compile['detail']}"
        (out / "mesh-pso-proof.json").write_text(json.dumps(record, indent=1) + "\n",
                                                encoding="utf-8")
        print(record["detail"])
        return 1

    # ---- 4. real mesh PSO on RTX and WARP -------------------------------
    devices = ["rtx"] if args.no_warp else ["rtx", "warp"]
    dispatch_flag = ["--no-dispatch"] if args.no_dispatch else []
    record["devices"] = {}
    failures = []
    for device in devices:
        extra = ["--warp"] if device == "warp" else []
        result = runner_call(runner, out / "mesh-ms.cso", out / "mesh-ps.cso",
                             out / f"mesh-pso-{device}.json",
                             out / f"driver-{device}.log",
                             [*extra, *dispatch_flag])
        record["devices"][device] = result
        payload = result.get("result") or {}
        if result["exit"] != 0 or not payload.get("pso_created") or \
                payload.get("debug_errors"):
            failures.append(device)

    # ---- 5. negative controls -------------------------------------------
    controls = {}
    if not args.skip_negative:
        truncated = out / "mesh-ms-truncated.cso"
        data = (out / "mesh-ms.cso").read_bytes()
        truncated.write_bytes(data[:max(64, len(data) - 96)])
        controls["truncated_ms"] = {"run": runner_call(
            runner, truncated, out / "mesh-ps.cso", out / "neg-truncated.json",
            out / "neg-truncated.log", ["--no-dispatch"])}

        mismatch_hlsl = out / "ps-signature-mismatch.hlsl"
        mismatch_hlsl.write_text(
            "struct PSIn { float4 pos : SV_Position; float4 uv : TEXCOORD0; "
            "float4 extra : TEXCOORD1; };\n"
            "float4 main(PSIn inp) : SV_Target { return inp.uv + inp.extra; }\n",
            encoding="utf-8")
        mismatch = compile_hlsl(dxc, mismatch_hlsl, "ps_6_0",
                                out / "ps-signature-mismatch.cso",
                                out / "dxc-ps-mismatch.log")
        controls["ps_signature_mismatch"] = {
            "compile": mismatch,
            "run": runner_call(runner, out / "mesh-ms.cso",
                               out / "ps-signature-mismatch.cso",
                               out / "neg-signature.json",
                               out / "neg-signature.log", ["--no-dispatch"]),
        }

        not_mesh = out / "not-mesh.cso"
        not_mesh_hlsl = out / "not-mesh.hlsl"
        not_mesh_hlsl.write_text(
            "[numthreads(1,1,1)] void main(uint3 t : SV_DispatchThreadID) { }\n",
            encoding="utf-8")
        compiled = compile_hlsl(dxc, not_mesh_hlsl, "cs_6_0", not_mesh,
                                out / "dxc-not-mesh.log")
        controls["non_mesh_ms"] = {
            "compile": compiled,
            "run": runner_call(runner, not_mesh, out / "mesh-ps.cso",
                               out / "neg-not-mesh.json", out / "neg-not-mesh.log",
                               ["--no-dispatch"]),
        }
    record["negative_controls"] = controls

    # ---- 6. verdict ------------------------------------------------------
    negative_ok = True
    for name, control in controls.items():
        run_record = control["run"]
        payload = run_record.get("result") or {}
        created = payload.get("pso_created")
        if created:
            negative_ok = False
            control["unexpected"] = "the negative control created a PSO"
        else:
            control["expected_failure"] = True
    record["verdict"] = {
        "pso_created_on": [device for device in devices
                           if (record["devices"][device].get("result") or {}).get(
                               "pso_created")],
        "debug_layer_errors": {device: (record["devices"][device].get("result") or {}).get(
            "debug_errors") for device in devices},
        "dispatched": {device: (record["devices"][device].get("result") or {}).get(
            "dispatched") for device in devices},
        "negative_controls_ok": negative_ok,
    }
    passed = (not failures) and negative_ok
    record["result"] = "pass" if passed else "fail"
    (out / "mesh-pso-proof.json").write_text(json.dumps(record, indent=1) + "\n",
                                            encoding="utf-8")
    print(json.dumps({
        "result": record["result"],
        "mesh": f"{facts['name']} {facts['code_sha256'][:16]}",
        "ps": f"{ps_facts['name']} {ps_facts['code_sha256'][:16]}",
        "gate": record["mesh_stage"]["gate"],
        "pso_created_on": record["verdict"]["pso_created_on"],
        "debug_layer_errors": record["verdict"]["debug_layer_errors"],
        "negative_controls_ok": negative_ok,
        "report": str(out / "mesh-pso-proof.json"),
    }, indent=1))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
