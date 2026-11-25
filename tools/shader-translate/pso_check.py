#!/usr/bin/env python3
"""Driver-only PSO preflight for locally strict translated compute shaders.

For each promoted shader directory (out.hlsl + translation.json +
resources.json) this verifies the strict gate, compiles the HLSL with dxc,
and asks the D3D12 runner to create the root signature and compute pipeline
state only (--pso-only: no resources, no dispatch, no output).  A pass means
the driver accepted the pipeline on the selected adapter; it is not a shader
coverage or execution claim.
With --cache-roundtrip, the same process must also create a second PSO on
the same adapter using the first PSO's cached blob.
With --cache-cross-process, one child writes the blob and another must
create the same authored PSO from it on the same adapter and boot.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
TRANSLATE = HERE / "translate.py"
ROLES = ("uav", "srv", "cbv", "sampler")
WAVE = re.compile(r"(?m)^\[WaveSize\(32\)\]$")
ADAPTER = re.compile(r"(?m)^adapter: (.*)$")
ADAPTER_KEY = re.compile(r"(?m)^adapter-key: (.*)$")
PSO_CACHE = re.compile(r"(?m)^PSO CACHE OK bytes=([1-9][0-9]*)$")
PSO_CACHE_STEP = re.compile(r"(?m)^PSO CACHE (.*)$")
MAX_CACHE_BYTES = 16 * 1024 * 1024
CROSS_PROCESS_SCOPE = ("same boot, adapter and authored PSO; two child processes; "
                       "neither persistence across driver upgrades nor speedup tested")


def run_logged(argv, log):
    proc = subprocess.run([str(a) for a in argv], cwd=ROOT, capture_output=True,
                          text=True, encoding="utf-8", errors="replace", timeout=120)
    log.write_text(proc.stdout + proc.stderr, encoding="utf-8")
    return proc


def load_bindings(path):
    rows = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(rows, list):
        raise ValueError("resources.json is not a list")
    slots = {}
    for row in rows:
        if not isinstance(row, dict):
            raise ValueError("invalid binding row")
        role = row.get("role")
        if role not in ROLES:
            raise ValueError(f"unsupported binding role {role!r}")
        if role in slots:
            raise ValueError(f"duplicate binding role {role}")
        if row.get("synthetic") is not False:
            raise ValueError(f"synthetic binding refused for role {role}")
        for key in ("reg", "space"):
            value = row.get(key)
            if type(value) is not int or value < 0 or value > 0x7FFFFFFF:
                raise ValueError(f"binding {role} has invalid {key} {value!r}")
        slots[role] = {"role": role, "reg": row["reg"], "space": row["space"]}
    if "uav" not in slots:
        raise ValueError("resources.json has no UAV binding")
    return slots


def warp_variant(hlsl_path, out_hlsl):
    lines = hlsl_path.read_text(encoding="utf-8").splitlines(keepends=True)
    kept = [line for line in lines if line.strip() != "[WaveSize(32)]"]
    if len(kept) == len(lines):
        raise ValueError("warp variant requested but no [WaveSize(32)] line")
    out_hlsl.write_text("".join(kept), encoding="utf-8")
    return out_hlsl


def driver_gate(proc, poison):
    match = ADAPTER.search(proc.stdout)
    adapter = match.group(1).strip() if match else ""
    ok = (proc.returncode == 0 and adapter and not poison.exists()
          and "PSO OK (no dispatch)" in proc.stdout.splitlines())
    return adapter, bool(ok)


def logged_adapter_key(proc):
    keys = ADAPTER_KEY.findall(proc.stdout)
    if len(keys) == 1 and re.fullmatch(r"[0-9a-f]{8}:[0-9a-f]{8}", keys[0]):
        return keys[0]
    return None


def check_cross_process(argv, case_dir, poison, record):
    cache = record["cache_cross_process"]
    blob = case_dir / "pipeline.cache"
    write_log = case_dir / "cache-write.log"
    read_log = case_dir / "cache-read.log"
    # Preserve the exact common argv for reproduction; only cache flags differ.
    base = tuple(str(arg) for arg in argv)
    (case_dir / "driver-argv.json").write_text(json.dumps(base, indent=2) + "\n",
                                              encoding="utf-8")
    writer = run_logged((*base, "--pso-cache-write", blob), write_log)
    adapter, ok = driver_gate(writer, poison)
    if adapter:
        record["adapter"] = adapter
    if not ok:
        return False, f"cache write driver gate failed (exit {writer.returncode})"
    key = logged_adapter_key(writer)
    if key is None:
        return False, "cache write missing a unique valid adapter key"

    with blob.open("rb") as file:
        data = file.read(MAX_CACHE_BYTES + 1)
    size = len(data)
    if not 0 < size <= MAX_CACHE_BYTES:
        return False, "cache file is empty or exceeds 16 MiB"
    if PSO_CACHE_STEP.findall(writer.stdout) != [f"WRITE bytes={size}"]:
        return False, "cache write byte marker does not match file"
    cache.update(bytes=size, sha256=hashlib.sha256(data).hexdigest(), adapter_key=key)

    reader = run_logged((*base, "--pso-cache-read", blob, "--pso-cache-adapter", key),
                        read_log)
    read_adapter, ok = driver_gate(reader, poison)
    if not ok:
        return False, f"cache read driver gate failed (exit {reader.returncode})"
    if read_adapter != adapter or logged_adapter_key(reader) != key:
        return False, "cache read adapter name or key differs from writer"
    if PSO_CACHE_STEP.findall(reader.stdout) != [f"READ bytes={size}"] or blob.stat().st_size != size:
        return False, "cache read byte marker does not match file"
    if not write_log.is_file() or not read_log.is_file():
        return False, "missing cache write or read log"
    return True, "cache write and read exit 0"


def case_record(shader_dir, ordinal, cache_cross_process):
    record = {"ordinal": ordinal, "input": str(shader_dir), "status": "fail",
              "stages": {}, "dispatched": False}
    if cache_cross_process:
        record["cache_cross_process"] = {
            "result": "fail", "bytes": None, "sha256": None, "adapter_key": None,
            "scope": CROSS_PROCESS_SCOPE,
        }
    return record


def check_case(runner, dxc, shader_dir, ordinal, case_dir, warp,
               cache_roundtrip=False, cache_cross_process=False):
    record = case_record(shader_dir, ordinal, cache_cross_process)
    stages = record["stages"]
    hlsl_path = shader_dir / "out.hlsl"
    proof_path = shader_dir / "translation.json"
    resources_path = shader_dir / "resources.json"
    for required in (hlsl_path, proof_path, resources_path):
        if not required.is_file():
            stages["input"] = {"result": "fail", "detail": f"missing {required.name}"}
            return record
    try:
        hlsl = hlsl_path.read_text(encoding="utf-8")
        proof = json.loads(proof_path.read_text(encoding="utf-8"))
        if not isinstance(proof, dict):
            raise ValueError("expected proof object")
        record["program"] = proof.get("program")
        record["payload_offset"] = proof.get("payload_offset")
    except (OSError, ValueError) as exc:
        stages["strict"] = {"result": "fail", "detail": f"input unreadable: {exc}"}
        return record
    wave = WAVE.search(hlsl) is not None
    try:
        slots = load_bindings(resources_path)
    except (OSError, ValueError) as exc:
        stages["resources"] = {"result": "fail", "detail": str(exc)}
        return record
    record["bindings"] = slots

    proc = run_logged([sys.executable, TRANSLATE, "verify", shader_dir],
                      case_dir / "strict.log")
    if proc.returncode != 0:
        stages["strict"] = {"result": "fail", "detail": proc.stdout.strip().splitlines()[-1] if proc.stdout.strip() else f"exit {proc.returncode}"}
        return record
    stages["strict"] = {"result": "pass", "detail": proc.stdout.strip().splitlines()[-1]}

    if wave:
        if warp:
            variant_hlsl = case_dir / "out-warp.hlsl"
            warp_variant(hlsl_path, variant_hlsl)
            compile_hlsl, profile, variant = variant_hlsl, "cs_6_0", "warp_compatibility_variant"
            cso = case_dir / "out-warp.cso"
        else:
            compile_hlsl, profile, variant = hlsl_path, "cs_6_6", None
            cso = case_dir / "out.cso"
    else:
        compile_hlsl, profile, variant = hlsl_path, "cs_6_0", None
        cso = case_dir / "out.cso"
    record["target"] = variant or profile
    record["dxc_profile"] = profile
    if variant:
        record["variant"] = variant
    proc = run_logged([dxc, "-nologo", "-T", profile, "-E", "main",
                       "-Fo", cso, compile_hlsl], case_dir / "dxc.log")
    if proc.returncode != 0 or not cso.is_file():
        stages["dxc"] = {"result": "noncompiled", "detail": f"exit {proc.returncode}"}
        return record
    stages["dxc"] = {"result": "pass", "detail": profile}

    uav = slots["uav"]
    argv = [runner, cso, uav["reg"], uav["space"], "1", "1", "1", "1", "1",
            case_dir / "must-not-exist.bin", "--proof", proof_path, "--pso-only"]
    for role in ("srv", "cbv"):
        if role in slots:
            argv += ["--" + role, slots[role]["reg"], slots[role]["space"]]
    if "sampler" in slots:
        smp = slots["sampler"]
        argv += ["--sampler", smp["reg"], smp["space"], "0", "0", "0", "0"]
    if warp:
        argv.append("--warp")
    poison = case_dir / "must-not-exist.bin"
    if cache_cross_process:
        try:
            ok, detail = check_cross_process(argv, case_dir, poison, record)
        except (OSError, subprocess.SubprocessError) as exc:
            ok, detail = False, str(exc)
        record["cache_cross_process"]["result"] = "pass" if ok else "fail"
    else:
        if cache_roundtrip:
            argv.append("--pso-cache-roundtrip")
        proc = run_logged(argv, case_dir / "driver.log")
        adapter, ok = driver_gate(proc, poison)
        if adapter:
            record["adapter"] = adapter
        if cache_roundtrip:
            matches = PSO_CACHE.findall(proc.stdout)
            ok = ok and len(matches) == 1
            record["cache_roundtrip"] = {
                "result": "pass" if ok else "fail",
                "bytes": int(matches[0]) if len(matches) == 1 else None,
                "scope": "same adapter, same process",
            }
        detail = f"exit {proc.returncode}"
    stages["driver"] = {"result": "pass" if ok else "fail", "detail": detail}
    if ok:
        record["pipeline"] = {"result": "pass", "dispatched": False}
        record["status"] = "pass"
    return record


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runner", required=True, type=Path)
    parser.add_argument("--dxc", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--warp", action="store_true")
    cache = parser.add_mutually_exclusive_group()
    cache.add_argument("--cache-roundtrip", action="store_true",
                       help="require same-process cached compute PSO creation on the selected adapter")
    cache.add_argument("--cache-cross-process", action="store_true",
                       help="require a second process to create the PSO from the first process's blob")
    parser.add_argument("shaders", nargs="+", type=Path)
    args = parser.parse_args()
    runner, dxc, out = args.runner.resolve(), args.dxc.resolve(), args.out.resolve()
    for label, path in (("--runner", runner), ("--dxc", dxc)):
        if not path.is_file():
            parser.error(f"{label} does not exist: {path}")
    if out.exists() and (not out.is_dir() or any(out.iterdir())):
        parser.error(f"--out must be new or an empty directory: {out}")
    out.mkdir(parents=True, exist_ok=True)

    cases = []
    for ordinal, shader_dir in enumerate(args.shaders):
        shader_dir = shader_dir.resolve()
        case_dir = out / str(ordinal)
        case_dir.mkdir(parents=True, exist_ok=True)
        try:
            record = check_case(runner, dxc, shader_dir, ordinal, case_dir, args.warp,
                                cache_roundtrip=args.cache_roundtrip,
                                cache_cross_process=args.cache_cross_process)
        except (OSError, subprocess.SubprocessError) as exc:
            record = case_record(shader_dir, ordinal, args.cache_cross_process)
            record["stages"]["runner"] = {"result": "fail", "detail": str(exc)}
        cases.append(record)
        print(f"case {ordinal}: {record['status']} ({shader_dir})")

    failed = sum(1 for case in cases if case["status"] != "pass")
    summary = {"schema": "vice.compute-pso-preflight/1",
               "status": "pass" if failed == 0 else "fail",
               "warp": bool(args.warp), "runner": str(runner), "dxc": str(dxc),
               "cache_roundtrip_requested": args.cache_roundtrip,
               "cache_cross_process_requested": args.cache_cross_process,
               "cases": cases, "failed": failed}
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n",
                                    encoding="utf-8")
    print(out / "summary.json")
    return 0 if failed == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
