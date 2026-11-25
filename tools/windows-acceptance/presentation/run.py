"""Build an authored D3D12 guest and verify its DXGI Present path."""
from __future__ import annotations

import argparse
from datetime import datetime
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import mkdtemp


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
LOADER = ROOT / "tools" / "guest-loader" / "build" / "guest-loader.exe"
SCENARIOS = ("hardware", "warp", "bad-buffer")


def dxc_path() -> str | None:
    executable = shutil.which("dxc")
    if executable:
        return executable
    kit = Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"))
    candidates = sorted((kit / "Windows Kits" / "10" / "bin").glob("*/x64/dxc.exe"))
    return str(candidates[-1]) if candidates else None


def compile_guest(build: Path, *, startup: bool = False) -> Path:
    compiler = shutil.which("g++")
    dxc = dxc_path()
    if not compiler or not dxc:
        raise RuntimeError("MinGW-w64 g++ and Windows SDK dxc are required")
    build.mkdir(parents=True, exist_ok=True)
    header = build / "present_shaders.h"
    arrays = ["#pragma once"]
    shaders = (("VSMain", "vs_6_0", "present_vs"), ("PSMain", "ps_6_0", "present_ps"),
               ("AssetVS", "vs_6_0", "asset_vs"), ("AssetPS", "ps_6_0", "asset_ps"))
    for entry, target, name in shaders:
        shader = build / (name + ".cso")
        subprocess.run([dxc, "-T", target, "-E", entry, "-O2", "-Fo", str(shader),
                        str(HERE / "present.hlsl")], check=True, timeout=60)
        data = shader.read_bytes()
        rows = [", ".join(f"0x{value:02x}" for value in data[i:i + 16])
                for i in range(0, len(data), 16)]
        arrays.append(f"static const unsigned char {name}[] = {{\n    " + ",\n    ".join(rows) + "\n};")
    header.write_text("\n".join(arrays) + "\n", encoding="ascii")
    guest = build / "fx_present.exe"
    cmd = [compiler, "-std=c++17", "-O2", "-Wall", "-Wextra", "-Werror",
           "-static", "-I", str(build)]
    if startup:
        cmd.append("-DVICE_AUTHORED_STARTUP")
    cmd += [str(HERE / "present.cpp"), "-o", str(guest)]
    if startup:
        dlltool = shutil.which("dlltool")
        if not dlltool:
            raise RuntimeError("MinGW-w64 dlltool is required for the startup build")
        defs = ROOT / "tools" / "guest-loader" / "fixtures" / "defs"
        for name in ("xgameruntime", "mystery"):
            library = build / ("lib" + name + ".a")
            subprocess.run([dlltool, "-d", str(defs / (name + ".def")),
                            "-l", str(library)], check=True, timeout=60)
            cmd.append(str(library))
    cmd += ["-ld3d12", "-ldxgi", "-luser32"]
    subprocess.run(cmd, check=True, timeout=120)
    return guest


def fixture_passed(trace: dict, scenario: str) -> bool:
    if trace.get("schema") != "vikit/presentation/1" or trace.get("teardown_clean") is not True:
        return False
    failure = trace["first_failure"]
    if scenario == "bad-buffer":
        return (isinstance(failure, dict) and failure.get("stage") == "swapchain_buffer"
                and failure.get("operation") == "GetBuffer(out of range)"
                and int(failure["hresult"], 16) >= 0x80000000
                and trace["frames_presented"] == 0)
    return (failure is None and trace["frames_presented"] == 4
            and trace["backbuffer_mask"] == 3 and trace["resize_buffers"] == 1
            and trace["input_messages"] == 1 and trace["resize_events"] >= 2
            and trace["software_adapter"] is (scenario == "warp"))


def run_fixture(guest: Path, scenario: str, out: Path, direct: bool, asset: Path | None = None) -> dict:
    out.mkdir(parents=True, exist_ok=True)
    location = Path(mkdtemp(prefix=scenario + "-", dir=out))
    location.mkdir(parents=True, exist_ok=True)
    trace_path = location / "guest.json"
    env = os.environ.copy()
    env["VICE_PRESENT_RECEIPT"] = str(trace_path)
    env.pop("VICE_PRESENT_ASSET", None)
    if asset is not None:
        env["VICE_PRESENT_ASSET"] = str(asset.resolve())
    for key, desired in (("VICE_PRESENT_WARP", scenario == "warp"),
                         ("VICE_PRESENT_BAD_BUFFER", scenario == "bad-buffer")):
        env.pop(key, None)
        if desired:
            env[key] = "1"
    cmd = [str(guest)] if direct else [str(LOADER), "run", str(guest), "--out", str(location)]
    result = subprocess.run(cmd, env=env, text=True, encoding="utf-8", errors="replace",
                            capture_output=True, timeout=45)
    (location / "run.log").write_text(result.stdout + result.stderr, encoding="utf-8")
    trace = json.loads(trace_path.read_text(encoding="utf-8")) if trace_path.is_file() else {}
    expected_code = int(scenario == "bad-buffer")
    if direct:
        returned = result.returncode == expected_code
    else:
        path = location / "run.json"
        loader = json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {}
        exit_data = loader.get("guest", {})
        returned = (result.returncode == 0 and loader.get("first_failure", {}).get("kind") == "none"
                    and exit_data.get("returned") is True and exit_data.get("exit_code") == expected_code)
    passed = returned and fixture_passed(trace, scenario)
    if asset is not None and scenario != "bad-buffer":
        passed = passed and trace.get("drawn_pixels", 0) > 0 and trace.get("asset_vertices", 0) > 0
    status = "pass" if passed else "fail"
    print(f"  {scenario}: {status} ({trace.get('frames_presented', 0)} presents)")
    return {"scenario": scenario, "status": status, "path": str(trace_path),
            "guest_returned_as_expected": returned, "trace": trace}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--direct", action="store_true", help="run without the guest loader")
    parser.add_argument("--scenario", choices=SCENARIOS, action="append")
    parser.add_argument("--asset", type=Path, help="local VPM1 mesh and texture witness")
    args = parser.parse_args()
    out = (args.out or ROOT / "extract" / ("presentation-" + datetime.now().strftime("%Y%m%dT%H%M%S"))).resolve()
    out.mkdir(parents=True, exist_ok=True)
    records = []
    error = None
    try:
        if not args.direct and not LOADER.is_file():
            raise RuntimeError("build the guest loader with tools/guest-loader/build.ps1 -NoFixtures -UseBundledTables")
        guest = compile_guest(out / "build")
        for scenario in args.scenario or SCENARIOS:
            records.append(run_fixture(guest, scenario, out, args.direct, args.asset))
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as exc:
        error = str(exc)
        print(error, file=sys.stderr)
    passed = error is None and bool(records) and all(row["status"] == "pass" for row in records)
    receipt = {"schema": "vikit/presentation-acceptance/1", "status": "pass" if passed else "fail",
               "mode": "direct" if args.direct else "guest-loader", "scenarios": records, "error": error}
    summary = out / "presentation.json"
    summary.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    print(summary)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
