#!/usr/bin/env python3
"""Authored first-frame startup slice: pack mount -> VPM asset -> Present.

Builds one startup guest (VICE_AUTHORED_STARTUP), writes a deterministic
authored boot.pack per scenario, and runs each through the healthy
guest-loader with a per-scenario content root.  Local fixture evidence only;
not a title startup claim.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys

from run import LOADER, compile_guest

SCHEMA = "vice.authored-startup-frame/1"
PREFIX = b"vice-authored-pack/1\nui/first-frame\n"
PAYLOAD = (struct.pack("<4sIII", b"VPM1", 3, 2, 2)
           + struct.pack("<15f", -.8, -.7, .5, 0, 1,
                         0, .8, .5, .5, 0,
                         .8, -.7, .5, 1, 1)
           + bytes((255, 30, 10, 255, 0, 255, 31, 255,
                    0, 32, 255, 255, 250, 200, 96, 255)))
BOOT_PACK = PREFIX + PAYLOAD
EXPECTED_MILESTONES = ["runtime_init", "content_mount", "resource_resolve",
                       "resource_read", "device", "pso", "swapchain",
                       "upload", "first_present", "teardown"]
HOSTED_ORDER = ["XGameRuntimeInitialize", "XPackageMount",
                "XPackageGetMountPath", "XPackageUnmount"]
PRESENT_CONTROLS = ["VICE_PRESENT_RECEIPT", "VICE_PRESENT_ASSET",
                    "VICE_PRESENT_WARP", "VICE_PRESENT_BAD_BUFFER"]
STARTUP_CONTROLS = ["VICE_STARTUP_BAD_IMPORT", "VICE_STARTUP_BAD_PSO"]
SCENARIOS = ["hardware", "warp", "bad-import", "missing-read", "bad-pso"]
STAGE_NAMES = ("mapped", "relocated", "tls", "crt_start")


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def as_object(value) -> dict:
    return value if isinstance(value, dict) else {}


def load_json(path: Path):
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return value if isinstance(value, dict) else None


def hosted_symbols(report: dict) -> list:
    wanted = set(HOSTED_ORDER)
    return [c.get("symbol", "") for c in report.get("calls", [])
            if c.get("binding") == "hosted"
            and str(c.get("module", "")).lower() == "xgameruntime.dll"
            and c.get("symbol") in wanted]


def run_scenario(name: str, guest: Path, out: Path) -> dict:
    sdir = out / name
    cdir = sdir / "content"
    cdir.mkdir(parents=True, exist_ok=True)
    receipt = sdir / "guest.json"
    if name != "missing-read":
        (cdir / "boot.pack").write_bytes(BOOT_PACK)

    env = os.environ.copy()
    for key in PRESENT_CONTROLS + STARTUP_CONTROLS:
        env.pop(key, None)
    env["VICE_PRESENT_RECEIPT"] = str(receipt)
    if name == "warp":
        env["VICE_PRESENT_WARP"] = "1"
    elif name == "bad-import":
        env["VICE_STARTUP_BAD_IMPORT"] = "1"
    elif name == "bad-pso":
        env["VICE_STARTUP_BAD_PSO"] = "1"

    result = subprocess.run([str(LOADER), "run", str(guest), "--out", str(sdir),
                             "--content-root", str(cdir)],
                            env=env, text=True, encoding="utf-8",
                            errors="replace", capture_output=True, timeout=120)
    (sdir / "loader.log").write_text(result.stdout + result.stderr,
                                   encoding="utf-8")
    report = load_json(sdir / "run.json")
    guest_receipt = load_json(receipt) if receipt.is_file() else None
    return {"name": name, "loader_rc": result.returncode, "report": report,
            "guest": guest_receipt, "receipt_exists": receipt.is_file()}


def check(name: str, ok: bool, detail: str, checks: list) -> bool:
    checks.append({"check": name, "pass": bool(ok), "detail": detail})
    return bool(ok)


def gate_ok(rec: dict) -> tuple:
    checks = []
    name, rc = rec["name"], rec["loader_rc"]
    report_got = as_object(rec["report"])
    guest_got = as_object(rec["guest"])
    ff = as_object(report_got.get("first_failure"))
    gf = as_object(guest_got.get("first_failure"))
    calls = report_got.get("calls", [])
    if not isinstance(calls, list):
        calls = []
    tls = as_object(report_got.get("tls"))
    guest_info = as_object(report_got.get("guest"))
    pipeline = as_object(guest_got.get("first_frame_pipeline"))
    resource = as_object(guest_got.get("resource"))
    milestones = guest_got.get("milestones", [])
    if not isinstance(milestones, list):
        milestones = []

    if name in ("hardware", "warp"):
        check("loader_rc0", rc == 0, f"rc={rc}", checks)
        check("loader_first_failure_none", ff.get("kind") == "none",
              f"kind={ff.get('kind')}", checks)
        check("guest_returned", guest_info.get("returned") is True,
              f"returned={guest_info.get('returned')}", checks)
        check("guest_exit0", guest_info.get("exit_code") == 0,
              f"exit_code={guest_info.get('exit_code')}", checks)
        check("tls_callbacks", (tls.get("callbacks_run") or 0) > 0,
              f"callbacks_run={tls.get('callbacks_run')}", checks)
        observed = hosted_symbols(report_got)
        check("hosted_order", observed == HOSTED_ORDER,
              f"observed={observed}", checks)
        check("guest_schema", guest_got.get("schema") == "vikit/presentation/1",
              f"schema={guest_got.get('schema')}", checks)
        check("guest_first_failure_null", guest_got.get("first_failure") is None,
              f"first_failure={guest_got.get('first_failure')}", checks)
        check("milestones", milestones == EXPECTED_MILESTONES,
              f"milestones={milestones}", checks)
        check("frames_4", guest_got.get("frames_presented") == 4,
              f"frames={guest_got.get('frames_presented')}", checks)
        check("software_flag", guest_got.get("software_adapter") is (name == "warp"),
              f"software_adapter={guest_got.get('software_adapter')}", checks)
        check("drawn_pixels", (guest_got.get("drawn_pixels") or 0) > 0,
              f"drawn_pixels={guest_got.get('drawn_pixels')}", checks)
        check("readback_hash", bool(guest_got.get("readback_hash"))
              and guest_got.get("readback_hash") != "0" * 16,
              f"readback_hash={guest_got.get('readback_hash')}", checks)
        check("teardown_clean", guest_got.get("teardown_clean") is True,
              f"teardown_clean={guest_got.get('teardown_clean')}", checks)
        mounts = sum(1 for c in calls if c.get("symbol") == "XPackageMount")
        check("resource_extent",
              mounts == 1 and resource.get("alias") == "ui/first-frame"
              and resource.get("archive") == "boot.pack"
              and resource.get("offset") == len(PREFIX)
              and resource.get("payload_bytes") == len(PAYLOAD),
              f"mounts={mounts} alias={resource.get('alias')} archive={resource.get('archive')} "
              f"offset={resource.get('offset')} payload={resource.get('payload_bytes')}", checks)
        srv = as_object(pipeline.get("asset_srv"))
        check("srv_t0_pso", srv.get("register") == 0 and pipeline.get("pso_created") is True,
              f"srv={srv.get('register')} pso_created={pipeline.get('pso_created')}", checks)
    elif name == "bad-import":
        check("loader_rc11", rc == 11, f"rc={rc}", checks)
        check("unbound_import", ff.get("kind") == "unbound_import",
              f"kind={ff.get('kind')}", checks)
        check("module_symbol",
              ff.get("module") == "mystery_vendor_runtime.dll"
              and ff.get("symbol") == "MysteryInitialize",
              f"module={ff.get('module')} symbol={ff.get('symbol')}", checks)
        check("caller_rva", ff.get("caller_rva") not in (None, "0x0"),
              f"caller_rva={ff.get('caller_rva')}", checks)
        check("no_receipt", not rec["receipt_exists"], "guest.json absent", checks)
        check("no_mount_call", "XPackageMount" not in [c.get("symbol") for c in calls],
              "XPackageMount not observed", checks)
    elif name == "missing-read":
        check("loader_rc0", rc == 0, f"rc={rc}", checks)
        check("loader_first_failure_none", ff.get("kind") == "none",
              f"kind={ff.get('kind')}", checks)
        check("guest_returned_code1", guest_info.get("returned") is True
              and guest_info.get("exit_code") == 1,
              f"returned={guest_info.get('returned')} exit={guest_info.get('exit_code')}", checks)
        check("guest_stage_resource_read", gf.get("stage") == "resource_read",
              f"stage={gf.get('stage')}", checks)
        check("milestones_mount_teardown",
              milestones == ["runtime_init", "content_mount", "teardown"],
              f"milestones={milestones}", checks)
        check("zero_frames_no_pso",
              guest_got.get("frames_presented") == 0
              and pipeline.get("pso_attempted") is False,
              f"frames={guest_got.get('frames_presented')} pso_attempted={pipeline.get('pso_attempted')}", checks)
    elif name == "bad-pso":
        check("loader_rc0", rc == 0, f"rc={rc}", checks)
        check("loader_first_failure_none", ff.get("kind") == "none",
              f"kind={ff.get('kind')}", checks)
        check("guest_returned_code1", guest_info.get("returned") is True
              and guest_info.get("exit_code") == 1,
              f"returned={guest_info.get('returned')} exit={guest_info.get('exit_code')}", checks)
        check("guest_stage_pso", gf.get("stage") == "pso",
              f"stage={gf.get('stage')}", checks)
        check("pso_operation", gf.get("operation") == "CreateGraphicsPipelineState",
              f"operation={gf.get('operation')}", checks)
        try:
            hr_value = int(str(gf.get("hresult", "0x0")), 16)
        except ValueError:
            hr_value = -1
        check("pso_hresult_highbit", 0x80000000 <= hr_value <= 0xFFFFFFFF,
              f"hresult={gf.get('hresult')}", checks)
        check("milestones_device_teardown",
              milestones == ["runtime_init", "content_mount", "resource_resolve",
                             "resource_read", "device", "teardown"],
              f"milestones={milestones}", checks)
        check("attempted_not_created",
              pipeline.get("pso_attempted") is True and pipeline.get("pso_created") is False,
              f"attempted={pipeline.get('pso_attempted')} created={pipeline.get('pso_created')}", checks)
        check("srv_t1", as_object(pipeline.get("asset_srv")).get("register") == 1,
              f"srv={as_object(pipeline.get('asset_srv')).get('register')}", checks)
        check("zero_frames_no_upload",
              guest_got.get("frames_presented") == 0
              and guest_got.get("asset_upload_completed") is False
              and "upload" not in milestones,
              f"frames={guest_got.get('frames_presented')} "
              f"upload_completed={guest_got.get('asset_upload_completed')}", checks)
    else:
        checks.append({"check": "unknown_scenario", "pass": False, "detail": name})
    return all(c["pass"] for c in checks), checks


def observed_failure(report_got: dict, guest_got: dict):
    ff = as_object(report_got.get("first_failure"))
    if ff and ff.get("kind") not in (None, "none"):
        return {"source": "loader", **ff}
    gf = as_object(guest_got.get("first_failure"))
    if gf:
        return {"source": "guest", **gf}
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    out = args.out.resolve()
    if out.exists() and (not out.is_dir() or any(out.iterdir())):
        parser.error(f"--out must be new or an empty directory: {out}")
    if not LOADER.is_file():
        parser.error("guest-loader.exe not found; build tools/guest-loader "
                     "first (see tools/guest-loader/README.md)")
    out.mkdir(parents=True, exist_ok=True)

    build = out / "build"
    guest = compile_guest(build, startup=True)

    summary = {"schema": SCHEMA, "status": "fail",
               "scope": "authored fixture; not title startup",
               "scenarios": {}}
    all_pass = True
    for name in SCENARIOS:
        try:
            rec = run_scenario(name, guest, out)
        except (OSError, subprocess.SubprocessError) as exc:
            rec = {"name": name, "loader_rc": None, "report": None,
                   "guest": None, "receipt_exists": False, "error": str(exc)}
        passed, checks = gate_ok(rec)
        all_pass = all_pass and passed
        report_got = as_object(rec["report"])
        guest_got = as_object(rec["guest"])
        trace = [s.get("name") for s in report_got.get("stages", [])
                 if isinstance(s, dict) and s.get("status") == "reached"
                 and s.get("name") in STAGE_NAMES]
        guest_milestones = guest_got.get("milestones", [])
        if isinstance(guest_milestones, list):
            trace += guest_milestones
        summary["scenarios"][name] = {
            "pass": passed, "loader_rc": rec["loader_rc"], "checks": checks,
            "first_failure": as_object(report_got.get("first_failure")),
            "guest_first_failure": as_object(guest_got.get("first_failure")),
            "guest_exit_code": as_object(report_got.get("guest")).get("exit_code"),
            "trace": trace,
            "observed_first_failure": observed_failure(report_got, guest_got)}
        if "error" in rec:
            summary["scenarios"][name]["error"] = rec["error"]
        print(f"{name}: {'pass' if passed else 'FAIL'}")
        for c in checks:
            if not c["pass"]:
                print(f"  FAIL {c['check']}: {c['detail']}")

    pack = out / "hardware" / "content" / "boot.pack"
    summary["boot_pack_sha256"] = sha256(pack) if pack.is_file() else None
    summary["shaders"] = {}
    for name in ("asset_vs.cso", "asset_ps.cso"):
        shader = build / name
        if shader.is_file():
            summary["shaders"][name] = sha256(shader)
    summary["status"] = "pass" if all_pass else "fail"
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n",
                                    encoding="utf-8")
    print(out / "summary.json")
    return 0 if all_pass else 1


if __name__ == "__main__":
    raise SystemExit(main())
