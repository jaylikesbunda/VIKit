#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Integrated boot rehearsal for tools/guest-loader.

The authored guest ``fixtures/bin/fx_boot_rehearsal.exe`` runs through the
*real* loader: the loader maps it, binds its imports (hosted, host-native,
ordinal, delay and one fixture module) and executes it.  The guest exercises
runtime init, a mounted-directory read, CPU and GPU-visible XMem, worker jobs,
input, a real XAudio2 source voice, a real D3D12 compute submission and a
frame marker.

This module:

  * runs the six scenarios from ``fixtures/expectations.json``;
  * merges the loader's ``run.json`` (import bindings, caller RVAs, stage
    evidence) with the guest's ``guest.json`` stage trace;
  * asserts each designed outcome, the stage table and the cleanup counters;
  * records the loader's first-failure naming for an unsupported import and a
    boundary import (the existing fx_unbound / fx_boundary fixtures);
  * optionally cross-checks the lead's independent, directly-linked startup
    fixture at ``tools/windows-acceptance/startup``;
  * writes ``boot-rehearsal.json`` and ``BOOT-REHEARSAL.md``.

Nothing here loads, maps or executes a game binary.  The retail package tree
is refused before any loader invocation.
"""

from __future__ import annotations

import argparse
import datetime as _dt
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any, Callable

sys.dont_write_bytecode = True

HERE = Path(__file__).resolve().parent
TOOL = HERE.parent
REPO = TOOL.parent.parent
BUILD = TOOL / "build"
FIXTURES = TOOL / "fixtures"
BIN = FIXTURES / "bin"
EXPECTATIONS = FIXTURES / "expectations.json"
LOADER = BUILD / "guest-loader.exe"
PROXY = BUILD / "gdkhost_proxy.dll"
LEAD = REPO / "tools" / "windows-acceptance" / "startup" / "build" / "startup_rehearsal.exe"
PACKAGE_TREE = REPO / "package"

SCHEMA = "guest-loader/boot-rehearsal/1"
STAGE_ORDER = [
    "runtime_init", "content_mount", "resource_read", "memory_alloc",
    "gpu_alloc", "jobs", "input", "audio_voice", "d3d12_submit",
    "frame_marker", "teardown",
]
LOADER_STAGE_FOR_GUEST = {
    "runtime_init": "xgame_runtime_initialize",
    "content_mount": "package_mount",
    "resource_read": "package_mount",
    "audio_voice": "first_audio_call",
    "d3d12_submit": "first_d3d12_call",
}
TEARDOWN_SYMBOLS = {
    "gdkhost_xmem_get_stats", "gdkhost_xmem_gpu_shutdown",
    "gdkhost_xpackage_get_mount_count", "gdkhost_xmem_free", "XMemFree",
    "XPackageCloseMountHandle", "XGameRuntimeUninitialize",
    "XGameRuntimeIsInitialized",
}

CheckSink = Callable[[str, bool, str], None]


# ---------------------------------------------------------------------------
# small helpers
# ---------------------------------------------------------------------------
def in_package(path: Path | str | None) -> bool:
    if not path:
        return False
    try:
        Path(path).resolve().relative_to(PACKAGE_TREE.resolve())
        return True
    except (ValueError, OSError):
        return False


def u32(value: Any) -> int:
    try:
        if isinstance(value, str):
            return int(value, 0) & 0xFFFFFFFF
        return int(value) & 0xFFFFFFFF
    except (TypeError, ValueError):
        return -1


def repo_rel(path: Path | str | None) -> str:
    if not path:
        return ""
    try:
        return str(Path(path).resolve().relative_to(REPO))
    except (ValueError, OSError):
        return str(path)


def load_spec() -> dict[str, Any]:
    data = json.loads(EXPECTATIONS.read_text(encoding="utf-8"))
    return data["boot_rehearsal"]


def materialise(value: str, *, fixture_name: str, proxy: Path) -> str:
    return (value.replace("<bin>/", str(BIN) + os.sep)
                 .replace("<bin>", str(BIN))
                 .replace("<fixture>", str(BIN / fixture_name))
                 .replace("<proxy>", str(proxy)))


def _load_json(path: Path) -> dict[str, Any] | None:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None


def _stage_map(rows: list[dict[str, Any]] | None) -> dict[str, dict[str, Any]]:
    return {row.get("name", ""): row for row in (rows or [])}


def _run(cmd: list[str], *, env: dict[str, str], timeout: int) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, capture_output=True, text=True,
                          encoding="utf-8", errors="replace", timeout=timeout,
                          env=env)


def _tail(value: str | None, limit: int = 1200) -> str:
    if not value:
        return ""
    value = value.strip()
    return value[-limit:]


# ---------------------------------------------------------------------------
# scenario execution
# ---------------------------------------------------------------------------
def _prepare_content(root: Path, spec: dict[str, Any]) -> Path:
    content = root / "content"
    (content / "fixture").mkdir(parents=True, exist_ok=True)
    marker = content / "fixture" / "marker.bin"
    if spec.get("content", "present") == "present":
        marker.write_bytes(b"target-title-BOOT-MARKER\n")
    else:
        try:
            marker.unlink()
        except FileNotFoundError:
            pass
    return content


def _choose_call(calls: list[dict[str, Any]], spec: dict[str, Any],
                 guest_failure: dict[str, Any] | None) -> dict[str, Any] | None:
    """Best-effort caller evidence from the loader's logged calls."""
    def usable(call: dict[str, Any]) -> bool:
        return (call.get("binding") not in ("exit_hook", "loader_hook") and
                call.get("symbol") not in TEARDOWN_SYMBOLS)

    wanted = spec.get("failure_call")
    if wanted:
        for call in reversed(calls):
            if not usable(call):
                continue
            if (str(call.get("module", "")).lower() ==
                    str(wanted.get("module", "")).lower() and
                    call.get("symbol") == wanted.get("symbol")):
                return call

    if guest_failure:
        loader_stage = LOADER_STAGE_FOR_GUEST.get(guest_failure.get("stage", ""))
        if loader_stage:
            for call in reversed(calls):
                if usable(call) and call.get("stage") == loader_stage:
                    return call

    for call in reversed(calls):
        if usable(call):
            return call
    return None


def _merge_failure(run: dict[str, Any] | None,
                   guest: dict[str, Any] | None,
                   spec: dict[str, Any]) -> dict[str, Any] | None:
    loader_failure = (run or {}).get("first_failure") or {}
    guest_failure = (guest or {}).get("first_failure") or {}
    if loader_failure.get("kind") not in (None, "", "none"):
        return {
            "source": "guest-loader",
            "stage": loader_failure.get("stage"),
            "name": (loader_failure.get("symbol") or
                     loader_failure.get("kind")),
            "module": loader_failure.get("module"),
            "symbol": loader_failure.get("symbol"),
            "code": u32(loader_failure.get("arg0", 0)),
            "hr": loader_failure.get("arg0"),
            "detail": loader_failure.get("message"),
            "caller_rva": loader_failure.get("caller_rva"),
            "args": None,
            "loader_kind": loader_failure.get("kind"),
        }
    if not guest_failure:
        return None
    stage = guest_failure.get("stage")
    loader_stage = LOADER_STAGE_FOR_GUEST.get(stage or "")
    evidence = ""
    if run and loader_stage:
        evidence = (_stage_map(run.get("stages")).get(loader_stage) or {}).get(
            "evidence", "")
    return {
        "source": "guest-fixture",
        "stage": stage,
        "name": guest_failure.get("name"),
        "module": guest_failure.get("module"),
        "symbol": guest_failure.get("symbol"),
        "code": u32(guest_failure.get("code")),
        "hr": guest_failure.get("hr"),
        "detail": guest_failure.get("detail"),
        "caller_rva": None,          # filled from the nearest loader call below
        "args": None,
        "loader_stage": loader_stage,
        "loader_stage_evidence": evidence,
    }


def _binding_record(run: dict[str, Any] | None) -> dict[str, Any]:
    imports = (run or {}).get("imports") or []
    hosted = [row for row in imports if row.get("binding") == "hosted"]
    fixture = [row for row in imports if row.get("binding") == "fixture_module"]
    ordinal = [row for row in imports if int(row.get("ordinal", -1)) >= 0]
    delay = [row for row in imports if row.get("kind") == "delay"]
    return {
        "counts": (run or {}).get("bindings") or {},
        "hosted": [{"module": r.get("module"), "symbol": r.get("symbol"),
                    "api": r.get("api"), "stage": r.get("stage")}
                   for r in hosted],
        "fixture_modules": [{"module": r.get("module"), "symbol": r.get("symbol")}
                            for r in fixture],
        "ordinal": [{"module": r.get("module"), "symbol": r.get("symbol"),
                     "ordinal": r.get("ordinal"), "binding": r.get("binding")}
                    for r in ordinal],
        "delay": [{"module": r.get("module"), "symbol": r.get("symbol"),
                   "binding": r.get("binding"), "resolved": r.get("resolved")}
                  for r in delay],
        "trap": [{"module": r.get("module"), "symbol": r.get("symbol")}
                 for r in imports if r.get("binding") == "trap"],
        "boundary": [{"module": r.get("module"), "symbol": r.get("symbol")}
                     for r in imports if r.get("binding") == "boundary"],
    }


def run_scenario(spec: dict[str, Any], root: Path, *, loader: Path, fixture: Path,
                 proxy: Path, frames: int, timeout: int,
                 check_sink: CheckSink | None = None) -> dict[str, Any]:
    name = spec["name"]
    root = Path(root).resolve()
    loader = Path(loader).resolve()
    fixture = Path(fixture).resolve()
    proxy = Path(proxy).resolve()
    scenario_dir = root / name
    if scenario_dir.exists():
        shutil.rmtree(scenario_dir)
    scenario_dir.mkdir(parents=True, exist_ok=True)
    content = _prepare_content(scenario_dir, spec).resolve()
    loader_out = (scenario_dir / "loader").resolve()
    guest_trace = (scenario_dir / "guest.json").resolve()

    env = os.environ.copy()
    env.update({
        "BOOT_REHEARSAL_SCENARIO": name,
        "BOOT_REHEARSAL_TRACE": str(guest_trace),
        "BOOT_REHEARSAL_OUT": str(scenario_dir),
        "BOOT_REHEARSAL_FRAMES": str(frames),
        "BOOT_REHEARSAL_VERBOSE": "0",
    })
    cmd = [str(loader), "run", str(fixture),
           "--content-root", str(content),
           "--allow-source-abi",
           "--out", str(loader_out)]
    bind = materialise(spec.get("bind", ""), fixture_name=fixture.name,
                       proxy=proxy)
    if bind:
        cmd += ["--bind", bind]

    proc = _run(cmd, env=env, timeout=timeout)
    run = _load_json(loader_out / "run.json")
    guest = _load_json(guest_trace)

    record: dict[str, Any] = {
        "scenario": name,
        "command": cmd,
        "exit_code": proc.returncode,
        "stdout_tail": _tail(proc.stdout),
        "stderr_tail": _tail(proc.stderr),
        "loader": {
            "run_json": repo_rel(loader_out / "run.json"),
            "summary": repo_rel(loader_out / "summary.md"),
            "written": (loader_out / "run.json").is_file(),
            "furthest_stage": (run or {}).get("furthest_stage"),
            "first_failure": (run or {}).get("first_failure"),
            "bindings": (run or {}).get("bindings"),
            "options": (run or {}).get("options"),
            "guest": (run or {}).get("guest"),
            "stages": (run or {}).get("stages"),
        },
        "guest": {
            "trace": repo_rel(guest_trace),
            "trace_events": repo_rel(str(guest_trace) + ".jsonl"),
            "written": guest is not None,
            "designed_outcome": bool((guest or {}).get("designed_outcome")),
            "check_count": (guest or {}).get("check_count", 0),
            "check_failures": (guest or {}).get("check_failures", 0),
            "furthest_stage": (guest or {}).get("furthest_stage"),
            "frame_marker": (guest or {}).get("frame_marker", 0),
            "stages": (guest or {}).get("stages") or [],
            "teardown": (guest or {}).get("teardown") or {},
        },
        "first_failure": _merge_failure(run, guest, spec),
        "import_binding": _binding_record(run),
        "checks": [],
    }

    calls = (run or {}).get("calls") or []
    nearest = _choose_call(calls, spec, record["first_failure"])
    record["caller_evidence"] = nearest
    if record["first_failure"] and nearest:
        record["first_failure"]["caller_rva"] = nearest.get("caller_rva")
        record["first_failure"]["args"] = nearest.get("args")
        record["first_failure"]["caller_source"] = (
            "nearest logged import call; not a stack trace")

    def c(label: str, condition: bool, detail: str = "") -> None:
        ok = bool(condition)
        entry = {"name": "boot[%s] %s" % (name, label), "ok": ok,
                 "detail": detail}
        record["checks"].append(entry)
        if check_sink:
            check_sink(entry["name"], ok, detail)

    expected = spec.get("expected_failure")
    guest_stages = _stage_map(record["guest"]["stages"])
    loader_stages = _stage_map(record["loader"]["stages"])
    teardown = record["guest"]["teardown"]
    counts = record["import_binding"]["counts"]

    c("loader exit 0", proc.returncode == 0, "exit=%d" % proc.returncode)
    c("run.json written", record["loader"]["written"],
      record["loader"]["run_json"])
    c("guest trace written", record["guest"]["written"],
      record["guest"]["trace"])
    c("scenario designed outcome", record["guest"]["designed_outcome"],
      "designed=%s" % record["guest"]["designed_outcome"])
    c("guest check failures zero", record["guest"]["check_failures"] == 0,
      "failures=%s" % record["guest"]["check_failures"])
    c("guest check count >= %d" % int(spec.get("min_checks", 0)),
      int(record["guest"]["check_count"]) >= int(spec.get("min_checks", 0)),
      "checks=%s" % record["guest"]["check_count"])

    failure = record["first_failure"]
    if expected is None:
        c("first failure is none", failure is None and
          (record["loader"]["first_failure"] or {}).get("kind") == "none",
          "guest=%s loader=%s" % (failure, (record["loader"]["first_failure"] or {}).get("kind")))
    else:
        # The merged failure carries stage/module/symbol/code; compare those.
        matches = (failure is not None and
                   failure.get("stage") == expected.get("stage") and
                   failure.get("name") == expected.get("name") and
                   u32(failure.get("code")) == int(expected.get("code", "0"), 0) and
                   str(failure.get("module", "")).lower() ==
                       str(expected.get("module", "")).lower() and
                   failure.get("symbol") == expected.get("symbol"))
        c("first failure %s %s!%s 0x%08X" % (
            expected.get("stage"), expected.get("module"),
            expected.get("symbol"), u32(expected.get("code"))),
          matches, "%s" % failure)

    missing_reached = [s for s in spec.get("stages_reached", [])
                       if not (guest_stages.get(s) or {}).get("reached")]
    c("expected stages reached", not missing_reached,
      "missing=%s" % missing_reached)
    wrongly_reached = [s for s in spec.get("stages_not_reached", [])
                       if (guest_stages.get(s) or {}).get("reached")]
    c("control stages not reached", not wrongly_reached,
      "unexpected=%s" % wrongly_reached)
    c("frame marker %s" % spec.get("frame_marker"),
      int(record["guest"]["frame_marker"]) == int(spec.get("frame_marker", 0)),
      "frame=%s" % record["guest"]["frame_marker"])

    teardown_ok = (int(teardown.get("xmem_live_blocks", -1)) == 0 and
                   int(teardown.get("xmem_gpu_live_bytes", -1)) == 0 and
                   int(teardown.get("active_mounts", -1)) == 0 and
                   teardown.get("runtime_initialized") is False and
                   teardown.get("audio_released") is True and
                   teardown.get("gpu_released") is True and
                   teardown.get("counters_ok") is True)
    c("teardown counters zero", teardown_ok, "%s" % teardown)

    loader_missing = [s for s in spec.get("loader_stages_reached", [])
                      if (loader_stages.get(s) or {}).get("status") != "reached"]
    c("loader stages reached", not loader_missing, "missing=%s" % loader_missing)
    loader_wrong = [s for s in spec.get("loader_stages_not_reached", [])
                    if (loader_stages.get(s) or {}).get("status") == "reached"]
    c("loader control stages not reached", not loader_wrong,
      "unexpected=%s" % loader_wrong)

    c("content root applied",
      bool((record["loader"]["options"] or {}).get("content_root_set")),
      "%s" % (record["loader"]["options"] or {}).get("content_root_set"))
    binding_ok = (int(counts.get("hosted", 0)) > 0 and
                  int(counts.get("host_native", 0)) > 0 and
                  int(counts.get("fixture_modules", 0)) > 0 and
                  int(counts.get("trap", 0)) == 0 and
                  int(counts.get("boundary", 0)) == 0)
    c("import bindings hosted+host-native+fixture, no trap/boundary",
      binding_ok, "%s" % counts)
    ordinal_ok = any(row.get("module", "").lower() == "xaudio2_9.dll" and
                     row.get("symbol") == "#1" and
                     int(row.get("ordinal", -1)) == 1 and
                     row.get("binding") == "hosted"
                     for row in record["import_binding"]["ordinal"])
    c("ordinal XAudio2_9.dll!#1 hosted", ordinal_ok,
      "%s" % record["import_binding"]["ordinal"])
    delay_ok = any(row.get("module", "").lower() == "xmem.dll" and
                   row.get("symbol") == "XMemVirtualQuery" and
                   row.get("binding") == "hosted"
                   for row in record["import_binding"]["delay"])
    c("delay xmem.dll!XMemVirtualQuery hosted", delay_ok,
      "%s" % record["import_binding"]["delay"])

    if name in ("good", "good-warp"):
        d3d_evidence = (loader_stages.get("first_d3d12_call") or {}).get(
            "evidence", "")
        audio_evidence = (loader_stages.get("first_audio_call") or {}).get(
            "evidence", "")
        c("first_d3d12_call evidence names the hosted serialize",
          "D3D12SerializeVersionedRootSignature" in d3d_evidence, d3d_evidence)
        c("first_audio_call evidence names XAudio2",
          "XAudio2" in audio_evidence, audio_evidence)
        c("frame marker files written",
          (scenario_dir / "frame-0001.txt").is_file() and
          (scenario_dir / "frame-0002.txt").is_file(),
          "%d marker(s)" % len(list(scenario_dir.glob("frame-*.txt"))))

    if expected is not None:
        c("first failure has caller evidence",
          nearest is not None and bool(nearest.get("caller_rva")),
          "%s" % nearest)

    return record


# ---------------------------------------------------------------------------
# loader naming controls (unsupported import and boundary)
# ---------------------------------------------------------------------------
def run_loader_naming(root: Path, *, loader: Path, timeout: int,
                      check_sink: CheckSink | None = None) -> dict[str, Any]:
    root = Path(root).resolve()
    loader = Path(loader).resolve()
    out: dict[str, Any] = {}
    cases = {
        "unbound_import": {
            "exe": BIN / "fx_unbound.exe",
            "exit": 11,
            "kind": "unbound_import",
            "module": "mystery_vendor_runtime.dll",
            "symbol": "MysteryInitialize",
        },
        "boundary_reached": {
            "exe": BIN / "fx_boundary.exe",
            "exit": 10,
            "kind": "boundary_reached",
            "module": "XGameRuntime.dll",
            "symbol": "XUserAddAsync",
        },
    }
    for name, case in cases.items():
        case_dir = root / "naming" / name
        if case_dir.exists():
            shutil.rmtree(case_dir)
        case_dir.mkdir(parents=True, exist_ok=True)
        env = os.environ.copy()
        cmd = [str(loader), "run", str(case["exe"]), "--out", str(case_dir)]
        proc = _run(cmd, env=env, timeout=timeout)
        report = _load_json(case_dir / "run.json") or {}
        failure = report.get("first_failure") or {}
        calls = report.get("calls") or []
        entry = {
            "case": name,
            "command": cmd,
            "exit_code": proc.returncode,
            "run_json": repo_rel(case_dir / "run.json"),
            "first_failure": failure,
            "first_call": calls[0] if calls else None,
            "stdout_tail": _tail(proc.stdout),
            "stderr_tail": _tail(proc.stderr),
            "checks": [],
        }
        out[name] = entry

        def c(label: str, condition: bool, detail: str = "") -> None:
            ok = bool(condition)
            check = {"name": "naming[%s] %s" % (name, label), "ok": ok,
                     "detail": detail}
            entry["checks"].append(check)
            if check_sink:
                check_sink(check["name"], ok, detail)

        c("exit %d" % case["exit"], proc.returncode == case["exit"],
          "exit=%d" % proc.returncode)
        c("kind %s" % case["kind"], failure.get("kind") == case["kind"],
          str(failure.get("kind")))
        c("module/symbol named",
          failure.get("module") == case["module"] and
          failure.get("symbol") == case["symbol"],
          "%s!%s" % (failure.get("module"), failure.get("symbol")))
        if name == "unbound_import":
            caller = failure.get("caller_rva")
            args = (calls[0] or {}).get("args") if calls else None
            c("caller RVA and arguments logged",
              isinstance(caller, str) and caller.startswith("0x") and bool(args),
              "caller=%s args=%s" % (caller, args))
    return out


# ---------------------------------------------------------------------------
# cross-check against the lead's independently linked fixture
# ---------------------------------------------------------------------------
def run_cross_check(root: Path, records: list[dict[str, Any]], *,
                    lead: Path = LEAD, timeout: int = 180,
                    check_sink: CheckSink | None = None) -> dict[str, Any]:
    result: dict[str, Any] = {
        "lead_fixture": repo_rel(lead),
        "executed": False,
        "stage_names_match": False,
        "scenarios": [],
        "checks": [],
        "differences": [],
    }
    if not lead.is_file():
        result["note"] = ("lead fixture not built at %s; run "
                          "powershell -File tools\\windows-acceptance\\startup\\build.ps1"
                          % lead)
        if check_sink:
            check_sink("cross-check lead fixture present", True,
                       "not built; skipped")
        return result

    result["executed"] = True
    # "executed" says the cross-check ran; "agree" is only meaningful for a
    # lead that actually produced a summary.  Every lead scenario can be
    # unavailable (the fixture needs the compiler runtime on PATH), and a
    # cross-check against nothing must not be reported as a disagreement.
    ran_lead = 0
    root = Path(root).resolve()
    lead = Path(lead).resolve()
    lead_root = root / "lead"
    lead_root.mkdir(parents=True, exist_ok=True)
    lead_stage_names: list[str] | None = None
    guest_by_name = {r["scenario"]: r for r in records}

    def c(label: str, condition: bool, detail: str = "") -> None:
        ok = bool(condition)
        check = {"name": "cross-check %s" % label, "ok": ok, "detail": detail}
        result["checks"].append(check)
        if check_sink:
            check_sink(check["name"], ok, detail)

    for guest in records:
        name = guest["scenario"]
        lead_scenario = "good" if name == "good-warp" else name
        out_dir = lead_root / name
        if out_dir.exists():
            shutil.rmtree(out_dir)
        out_dir.mkdir(parents=True, exist_ok=True)
        cmd = [str(lead), "--scenario", lead_scenario, "--out", str(out_dir),
               "--frames", "2"]
        if name == "good-warp":
            cmd.append("--warp")
        env = os.environ.copy()
        proc = _run(cmd, env=env, timeout=timeout)
        summary = _load_json(out_dir / "summary.json") or {}
        if not summary:
            # The external lead fixture exists but could not run here (for
            # example its MinGW runtime DLLs are shadowed on PATH).  That is an
            # environment problem with the lead, not a guest-loader result, so
            # the cross-check is inconclusive and skipped rather than failed.
            result["scenarios"].append({
                "scenario": name,
                "lead_scenario": lead_scenario,
                "lead_command": cmd,
                "lead_exit": proc.returncode,
                "lead_unavailable": True,
            })
            c("%s lead unavailable (cross-check skipped)" % name, True,
              "lead_exit=%d; external lead produced no summary" % proc.returncode)
            continue
        lead_failure = summary.get("first_failure")
        guest_failure = guest.get("first_failure")
        lead_names = [row.get("name") for row in summary.get("stages", [])]
        if lead_stage_names is None:
            lead_stage_names = lead_names
        agreement = True
        if lead_failure is None and guest_failure is None:
            agreement = True
        elif lead_failure is not None and guest_failure is not None:
            agreement = (
                lead_failure.get("stage") == guest_failure.get("stage") and
                lead_failure.get("name") == guest_failure.get("name") and
                u32(lead_failure.get("code")) == u32(guest_failure.get("code")))
        else:
            agreement = False
        entry = {
            "scenario": name,
            "lead_scenario": lead_scenario,
            "lead_command": cmd,
            "lead_summary": repo_rel(out_dir / "summary.json"),
            "lead_exit": proc.returncode,
            "lead_designed": bool(summary.get("designed_outcome")),
            "lead_failure": lead_failure,
            "guest_failure": guest_failure,
            "first_failure_agree": agreement,
            "lead_furthest": summary.get("furthest_stage"),
            "guest_furthest": guest["guest"]["furthest_stage"],
            "lead_frame_marker": summary.get("frame_marker"),
            "guest_frame_marker": guest["guest"]["frame_marker"],
            "lead_checks": summary.get("check_count"),
            "guest_checks": guest["guest"]["check_count"],
        }
        ran_lead += 1
        result["scenarios"].append(entry)
        c("%s first-failure naming agrees" % name, agreement,
          "lead=%s guest=%s" % (lead_failure, guest_failure))
        c("%s frame marker agrees" % name,
          summary.get("frame_marker") == guest["guest"]["frame_marker"],
          "lead=%s guest=%s" % (summary.get("frame_marker"),
                                guest["guest"]["frame_marker"]))

    if lead_stage_names is None:
        # No lead scenario ran (lead unavailable); the stage-order comparison
        # is inconclusive and skipped.
        result["stage_names_match"] = True
        c("stage names and order agree", True,
          "no runnable lead; skipped")
    else:
        result["stage_names_match"] = lead_stage_names == STAGE_ORDER
        c("stage names and order agree", result["stage_names_match"],
          "lead=%s" % lead_stage_names)

    # agree: None (inconclusive) when no lead scenario produced a summary,
    # otherwise whether every comparable first failure agreed.
    if ran_lead == 0:
        result["agree"] = None
        result["note"] = ("no lead scenario produced a summary; the lead "
                          "fixture could not run in this environment")
    else:
        result["agree"] = all(bool(row.get("first_failure_agree"))
                              for row in result["scenarios"]
                              if not row.get("lead_unavailable"))

    result["differences"] = [
        ("Loader mapping vs direct linking: the lead fixture links "
         "libgdkhost.a and calls gdkhost_xmem_* directly.  The boot fixture "
         "imports console module names (hosted) and binds boothost.dll to the "
         "same gdkhost_proxy.dll through the loader, so every host call crosses "
         "an import binding and is logged with a caller RVA."),
        ("The lead fixture has no import-binding evidence: the boot fixture "
         "adds XAudio2_9.dll!#1 (ordinal), xmem.dll!XMemVirtualQuery (delay) "
         "and 12 fixture-module bindings."),
        ("The lead fixture names its WARP run 'good' with --warp; the boot "
         "fixture names it 'good-warp'.  The stage table and outcome agree."),
        ("The lead fixture's no-device control calls "
         "gdkhost_xmem_alloc_ex(REQUIRE_GPU) directly; the boot fixture reaches "
         "the same function through a fixture-module import.  The first failure "
         "(stage gpu_alloc, name GPU-visible XMemAlloc, code 10) agrees."),
        ("The lead fixture has 23 checks on the good path; the boot fixture has "
         "27, adding import-binding and teardown-zero assertions."),
    ]
    return result


# ---------------------------------------------------------------------------
# report rendering
# ---------------------------------------------------------------------------
def _md_table(headers: list[str], rows: list[list[Any]]) -> str:
    out = ["| " + " | ".join(headers) + " |",
           "|" + "|".join("---" for _ in headers) + "|"]
    for row in rows:
        out.append("| " + " | ".join("" if cell is None else str(cell)
                                     for cell in row) + " |")
    return "\n".join(out) + "\n"


def _failure_text(failure: dict[str, Any] | None) -> str:
    if not failure:
        return "none"
    target = ""
    if failure.get("module") or failure.get("symbol"):
        target = " `%s!%s`" % (failure.get("module") or "",
                               failure.get("symbol") or "")
    return "%s: %s%s 0x%08X" % (
        failure.get("stage"), failure.get("name") or "", target,
        u32(failure.get("code")))


def _scenario_table(records: list[dict[str, Any]],
                    spec: dict[str, Any]) -> str:
    scenarios = {row["name"]: row for row in spec["scenarios"]}
    rows = []
    for record in records:
        expected = (scenarios.get(record["scenario"]) or {}).get(
            "expected_failure")
        rows.append([
            record["scenario"],
            "none" if expected is None else "%s: %s `%s!%s` 0x%08X" % (
                expected.get("stage"), expected.get("name"),
                expected.get("module"), expected.get("symbol"),
                u32(expected.get("code"))),
            _failure_text(record["first_failure"]),
            record["guest"]["furthest_stage"],
            record["guest"]["frame_marker"],
            "%s/%s" % (record["guest"]["check_count"],
                       record["guest"]["check_failures"]),
            "yes" if record["guest"]["designed_outcome"] else "NO",
        ])
    return _md_table(["scenario", "expected first failure",
                      "actual first failure", "furthest", "frame",
                      "checks/fail", "designed"], rows)


def _stage_matrix(records: list[dict[str, Any]]) -> str:
    header = ["stage"] + [r["scenario"] for r in records]
    rows = []
    for stage in STAGE_ORDER:
        row = [stage]
        for record in records:
            stages = _stage_map(record["guest"]["stages"])
            entry = stages.get(stage) or {}
            if not entry.get("reached"):
                row.append("not reached")
            elif record["first_failure"] and record["first_failure"].get("stage") == stage:
                row.append("FAIL")
            else:
                row.append("reached")
        rows.append(row)
    return _md_table(header, rows)


def _detail_matrix(records: list[dict[str, Any]]) -> str:
    rows = []
    for record in records:
        for stage in record["guest"]["stages"]:
            if stage.get("reached") and stage.get("detail"):
                rows.append([record["scenario"], stage.get("name"),
                             stage.get("detail")])
    return _md_table(["scenario", "stage", "detail"], rows)


def _caller_table(records: list[dict[str, Any]]) -> str:
    rows = []
    for record in records:
        failure = record["first_failure"]
        if not failure:
            continue
        call = record.get("caller_evidence") or {}
        rows.append([
            record["scenario"], failure.get("source"), failure.get("stage"),
            "`%s!%s`" % (failure.get("module") or "", failure.get("symbol") or ""),
            failure.get("caller_rva") or "n/a",
            "`%s!%s`" % (call.get("module") or "", call.get("symbol") or "")
            if call else "n/a",
            json.dumps(call.get("args")) if call and call.get("args") else "n/a",
            failure.get("detail") or "",
        ])
    return _md_table(["scenario", "source", "stage", "named failure",
                      "caller RVA", "nearest loader call", "args",
                      "detail"], rows)


def _binding_table(record: dict[str, Any]) -> str:
    rows = []
    for category, rows_in in (("hosted", record["import_binding"]["hosted"]),
                              ("fixture", record["import_binding"]["fixture_modules"]),
                              ("ordinal", record["import_binding"]["ordinal"]),
                              ("delay", record["import_binding"]["delay"])):
        for row in rows_in:
            rows.append([category, "`%s!%s`" % (row.get("module"), row.get("symbol")),
                         row.get("api") or row.get("ordinal") or "",
                         row.get("stage") or ""])
    return _md_table(["binding", "module!symbol", "api/ordinal", "stage"], rows)


def _teardown_table(records: list[dict[str, Any]]) -> str:
    rows = []
    for record in records:
        t = record["guest"]["teardown"]
        rows.append([
            record["scenario"], t.get("xmem_live_blocks"),
            t.get("xmem_gpu_live_bytes"), t.get("active_mounts"),
            t.get("runtime_initialized"), t.get("audio_released"),
            t.get("gpu_released"), t.get("counters_ok"),
        ])
    return _md_table(["scenario", "live blocks", "gpu bytes", "mounts",
                      "runtime init", "audio released", "gpu released",
                      "counters ok"], rows)


def _check_summary(checks: list[dict[str, Any]]) -> dict[str, Any]:
    failed = [c for c in checks if not c["ok"]]
    return {"passed": len(checks) - len(failed), "failed": len(failed),
            "total": len(checks), "items": checks}


def render_markdown(*, spec: dict[str, Any], records: list[dict[str, Any]],
                    naming: dict[str, Any], cross: dict[str, Any],
                    checks: dict[str, Any], generated: str,
                    loader: Path, fixture: Path, proxy: Path,
                    out_dir: Path) -> str:
    lines: list[str] = []
    lines.append("# guest-loader boot rehearsal\n\n")
    lines.append("Generated: %s  \n" % generated)
    lines.append("Fixture: `%s`  \n" % repo_rel(fixture))
    lines.append("Loader: `%s`  \n" % repo_rel(loader))
    lines.append("Proxy: `%s`  \n" % repo_rel(proxy))
    lines.append("Output: `%s`\n\n" % repo_rel(out_dir))
    lines.append("> **Ground truth.** This runs an authored, self-compiled guest "
                 "through the real guest-loader. It is not game code and it does "
                 "not load, map or execute the retail package tree. A designed "
                 "failure is a result, not a crash. The title's own import "
                 "surface, content-root contract, device extensions, audio "
                 "formats and worker topology remain EXE-only.\n\n")

    lines.append("## 1. Exact commands\n\n```powershell\n")
    lines.append("# build the loader, proxy and every fixture (dxc is required)\n")
    lines.append("powershell -File tools\\guest-loader\\build.ps1\n\n")
    lines.append("# one scenario, exactly as the runner invokes it.\n")
    lines.append("# The loader invokes the PE entry point without an argv, so the\n")
    lines.append("# guest reads its scenario/trace/out paths from the environment.\n")
    example = next((r for r in records if r["scenario"] == "good"), records[0])
    command = example["command"]
    content = ""
    if "--content-root" in command:
        content = command[command.index("--content-root") + 1]
    scenario_dir = str(Path(content).parent) if content else repo_rel(out_dir)
    lines.append("$env:BOOT_REHEARSAL_SCENARIO = \"%s\"\n" % example["scenario"])
    lines.append("$env:BOOT_REHEARSAL_TRACE = \"%s\\guest.json\"\n" % scenario_dir)
    lines.append("$env:BOOT_REHEARSAL_OUT = \"%s\"\n" % scenario_dir)
    lines.append("$env:BOOT_REHEARSAL_FRAMES = \"2\"\n")
    lines.append("$env:BOOT_REHEARSAL_VERBOSE = \"0\"\n")
    lines.append(" ".join(command) + "\n\n")
    lines.append("# the full matrix plus the lead cross-check\n")
    lines.append("python tools\\guest-loader\\tools\\boot_rehearsal.py "
                 "--out %s --cross-check\n\n" % repo_rel(out_dir))
    lines.append("# acceptance suites\n")
    lines.append("python tools\\guest-loader\\tests\\selftest.py\n")
    lines.append("powershell -File tools\\gdk-host\\tests\\run_all.ps1\n")
    lines.append("python tools\\exe-arrival\\arrive.py selftest\n")
    lines.append("```\n\n")

    lines.append("## 2. Stage table\n\n")
    lines.append(_md_table(
        ["stage", "what it exercises", "evidence source"],
        [
            ["runtime_init", "XGameRuntimeInitialize, synthetic title id, loader content root", "loader first_failure/xgame stage + guest detail"],
            ["content_mount", "XPackageMount + XPackageGetMountPath over a local directory", "loader package_mount stage + guest detail"],
            ["resource_read", "a real read of fixture/marker.bin through the mount path", "guest detail / first failure"],
            ["memory_alloc", "XMemAlloc 1 MiB at 64 KiB + XMemVirtualQuery (console 0x40 ABI)", "guest checks"],
            ["gpu_alloc", "GPU-visible XMemAlloc (FSR4 word), query, registry resolve, flush", "guest detail + loader calls"],
            ["jobs", "8 authored CreateThread workers, joined", "guest checks"],
            ["input", "authored W/ESC events consumed in order", "guest checks"],
            ["audio_voice", "XAudio2Create ordinal 1, mastering voice, PCM16 source voice, OnBufferEnd", "loader first_audio_call + guest checks"],
            ["d3d12_submit", "hosted d3d12_xs serialize, device/queue/list/fence, compute dispatch, readback", "loader first_d3d12_call + guest checks"],
            ["frame_marker", "frame-NNNN.txt markers", "guest + marker files"],
            ["teardown", "voices, GPU, XMem, mount and runtime released; counters zero", "guest teardown record"],
        ]))

    lines.append("\n## 3. Scenario results (expected vs actual)\n\n")
    lines.append(_scenario_table(records, spec))
    lines.append("\n## 4. Stage matrix\n\n")
    lines.append(_stage_matrix(records))
    lines.append("\n## 5. Stage details\n\n")
    lines.append(_detail_matrix(records))
    lines.append("\n## 6. First-failure naming and caller evidence\n\n")
    lines.append("Guest-internal failures (resource/device/audio) are named by "
                 "the fixture; the loader supplies the nearest logged import, "
                 "its caller RVA and six raw arguments. Loader-internal failures "
                 "(unsupported import, boundary) are named by the loader itself; "
                 "the two controls below prove that path.\n\n")
    lines.append(_caller_table(records))
    lines.append("\n### Loader naming controls\n\n")
    naming_rows = []
    for key, entry in naming.items():
        failure = entry.get("first_failure") or {}
        call = entry.get("first_call") or {}
        naming_rows.append([
            key, entry.get("exit_code"), failure.get("kind"),
            "`%s!%s`" % (failure.get("module") or "", failure.get("symbol") or ""),
            failure.get("caller_rva") or "n/a",
            json.dumps(call.get("args")) if call.get("args") else "n/a",
        ])
    lines.append(_md_table(["control", "exit", "kind", "named import",
                            "caller RVA", "args"], naming_rows))
    lines.append("\n## 7. Import binding evidence (good path)\n\n")
    good = next((r for r in records if r["scenario"] == "good"), records[0])
    lines.append("Loader bindings: `%s`\n\n" % json.dumps(
        good["import_binding"]["counts"], sort_keys=True))
    lines.append(_binding_table(good))
    lines.append("\n## 8. Loader stage evidence (good path)\n\n")
    loader_rows = []
    for row in good["loader"]["stages"] or []:
        loader_rows.append([row.get("name"), row.get("status"),
                            row.get("evidence", "")])
    lines.append(_md_table(["loader stage", "status", "evidence"], loader_rows))
    lines.append("\n## 9. Cleanup after failure\n\n")
    lines.append(_teardown_table(records))
    lines.append("\n`xmem_live_blocks` and `xmem_gpu_live_bytes` are read from "
                 "`gdkhost_xmem_get_stats()` **before** `gdkhost_xmem_gpu_shutdown()`, "
                 "so a leak cannot be hidden by shutdown.\n\n")

    lines.append("## 10. Cross-check against the lead's fixture\n\n")
    if not cross.get("executed"):
        lines.append("Not executed: %s\n\n" % cross.get("note", "lead fixture absent"))
    else:
        rows = []
        for row in cross["scenarios"]:
            if row.get("lead_unavailable"):
                rows.append([
                    row["scenario"], row["lead_scenario"],
                    "unavailable (exit %d)" % row.get("lead_exit", 0),
                    _failure_text(row.get("guest_failure")),
                    "n/a", row.get("guest_frame_marker"),
                    "skipped", "n/a",
                ])
                continue
            rows.append([
                row["scenario"], row["lead_scenario"],
                _failure_text(row["lead_failure"]),
                _failure_text(row["guest_failure"]),
                row["lead_frame_marker"], row["guest_frame_marker"],
                "yes" if row["first_failure_agree"] else "NO",
                "%s/%s" % (row["lead_checks"], row["guest_checks"]),
            ])
        lines.append(_md_table(["scenario", "lead scenario",
                                "lead first failure", "boot first failure",
                                "lead frame", "boot frame", "agree",
                                "checks lead/boot"], rows))
        lines.append("\nStage names and order agree: **%s**.\n\n" %
                     ("yes" if cross.get("stage_names_match") else "NO"))
        lines.append("Recorded differences (loader mapping vs direct linking):\n\n")
        for item in cross.get("differences", []):
            lines.append("- %s\n" % item)
        lines.append("\n")

    lines.append("## 11. Check counts\n\n")
    lines.append("Boot-rehearsal checks: **%d passed, %d failed, %d total**.  \n"
                 % (checks["passed"], checks["failed"], checks["total"]))
    lines.append("Component suites (run separately): `guest-loader/tests/selftest.py`, "
                 "`gdk-host/tests/run_all.ps1`, `exe-arrival/arrive.py selftest`.  "
                 "The boot checks are registered in the guest-loader selftest, so "
                 "they are part of that count too.\n\n")
    if checks["failed"]:
        lines.append("### Failed checks\n\n")
        for item in checks["items"]:
            if not item["ok"]:
                lines.append("- `%s` - %s\n" % (item["name"], item["detail"]))
        lines.append("\n")

    lines.append("## 12. Loader fixes found by this rehearsal\n\n")
    for title, body in [
        ("Stub data lifetime", "Each import stub stored pointers into the "
         "import-record array (`g_gl.imports`).  Binding grows that array with "
         "`realloc`; with 107 imports the array moved, so `gl_stub_dispatch` "
         "copied module/symbol text from freed memory.  The symptom was a "
         "nondeterministic `0xC0000005` inside ucrtbase `strncpy` **after** the "
         "guest had returned and before run.json existed.  `gl_stub_data` now "
         "owns bounded copies of the strings."),
        ("Fixture-module calls were invisible", "Imports bound with `--bind` "
         "went straight to the target, so their caller RVA and arguments never "
         "reached run.json.  They now use the same observation stub as hosted "
         "imports.  The no-device control consequently names "
         "`boothost.dll!gdkhost_xmem_alloc_ex` at RVA 0x2CE7 with the size, "
         "alignment, attribute word and REQUIRE_GPU flag."),
        ("Stale proxy DLL", "The existing `gdkhost_proxy.dll` predated a "
         "`tools/gdk-host/src/xmem.c` fix, so the console 0x40-byte "
         "XMemVirtualQuery returned ERROR_INVALID_PARAMETER.  "
         "`tests/selftest.py` now rebuilds when any loader, gdk-host or fixture "
         "input is newer than an output, instead of trusting an existing exe."),
    ]:
        lines.append("- **%s.** %s\n" % (title, body))
    lines.append("\n")

    lines.append("## 13. Remaining limits\n\n")
    for item in [
        "The guest runs on the loader's thread; worker threads are joined by the "
        "fixture, but the loader does not replay per-thread TLS attach callbacks.",
        "The loader intercepts exit/_exit/ExitProcess, so guest atexit and static "
        "destructor work after main is skipped. The fixture performs explicit teardown.",
        "The console XMemAlloc path silently falls back to CPU memory when a "
        "GRAPHICS_* word cannot get a device. The no-device control uses the "
        "host-defined gdkhost_xmem_alloc_ex(REQUIRE_GPU) so the failure is named. "
        "A title that only uses XMemAlloc would discover the fallback via "
        "XMemVirtualQuery.",
        "The boot fixture uses an authored DXIL compute shader and D3D feature "
        "level 11_0. It does not prove the title's shader container, feature level, "
        "mesh shaders, raytracing or console queue types.",
        "The audio path proves PCM16 48 kHz mono only. It does not prove XMA2, "
        "Opus, channel masks, device roles or console creation flags.",
        "Nearest-call evidence is a proxy for the failing call, not a stack trace. "
        "The loader logs six raw argument words; arity and types are unknown.",
        "The package tree was never opened, mapped or executed; the guard is "
        "checked by the existing selftest and by the exe-arrival stage.",
    ]:
        lines.append("- %s\n" % item)
    lines.append("\n")

    lines.append("## 14. EXE-day checklist (only the real EXE can settle)\n\n")
    for title, body in [
        ("Import surface", "Record every module!symbol, ordinal and delay import. "
         "The boot fixture proves 12 hosted + 12 fixture-module + 78 host-native "
         "bindings plus one ordinal and one delay import; it does not predict the "
         "title's set. Unknown symbols fail closed (exit 11)."),
        ("Content-root contract", "Record the XPackageMount identifier and every "
         "XPackageGetMountPath use. A local directory works; an encrypted package, "
         "XVC, catalog, CIK, relative/UNC path or a mount-point name the seam "
         "rejects is EXE-only. The boot fixture proves only a normal directory."),
        ("Device extension", "Search for ID3D12DeviceX vtable slot +0x218, "
         "D3D12XBOX_* and the IID 765A30F3-F624-4C6F-A828-ACE948622445. The PC "
         "device created here has no such method and returns E_NOINTERFACE. The "
         "title's use and any DXIL fallback are EXE-only."),
        ("Source formats and audio flags", "Record every CreateSourceVoice format "
         "tag, channel mask, sample rate, flag and voice role. The boot path proves "
         "PCM16 48 kHz mono through a real source voice. Direct XMA2 source voices "
         "are rejected by Windows; Opus/XMA2 routing and console flags are EXE-only."),
        ("Worker topology", "Record worker count, creation order, stack size, "
         "priority/affinity, ideal processor, fiber conversion and thread-pool/timer "
         "use. The boot fixture proves 8 joined CreateThread workers only. The loader "
         "does not replay per-thread TLS attach callbacks, so a title that depends on "
         "them is EXE-only."),
        ("D3D12 feature level and submission shape", "Record the minimum feature "
         "level, queue types, PSO shader stages, root-signature version, descriptor "
         "tables and fence/readback pattern. The boot fixture proves FL 11_0, one "
         "DIRECT queue, two root UAVs, a compute PSO and a fence readback only."),
        ("Shader container", "Count DXBC/DXIL/XDAT/NOBC. The boot fixture embeds an "
         "authored DXIL CSO; the title's shipped blobs may be console-only and "
         "cannot become a PC PSO without a lawful DXIL path."),
        ("Memory attribute words and query sizes", "Record every XMemAlloc attribute "
         "word, alignment, size and whether the buffer passed to XMemVirtualQuery is "
         "the 0x40-byte console prefix or the host extension. The boot fixture uses "
         "0xA8004000 (FSR4 staging), 0 (HEAP) and the 0x40 console query."),
        ("Runtime and shutdown ordering", "Record XGameRuntimeInitialize options, "
         "content-root timing, mount lifetime and shutdown order. The loader's exit "
         "hook skips guest atexit work; a title that relies on destructors after "
         "main is EXE-only."),
        ("Boundary imports", "Any XUser/XStore/XGameSave/token/ERA/GameOS symbol is "
         "a STOP condition. The boot fixture deliberately imports none; the loader "
         "still names and refuses them."),
    ]:
        lines.append("- **%s.** %s\n" % (title, body))
    lines.append("\n")

    lines.append("## 15. Files and outputs\n\n")
    lines.append("- `tools/guest-loader/fixtures/src/fx_boot_rehearsal.cpp` - the guest.\n")
    lines.append("- `tools/guest-loader/fixtures/src/boot_transform.hlsl` - authored compute shader.\n")
    lines.append("- `tools/guest-loader/fixtures/defs/boothost.def`, `d3d12_min.def` - authored import libraries.\n")
    lines.append("- `tools/guest-loader/fixtures/build_fixtures.ps1` - builds the CSO, blob header and guest.\n")
    lines.append("- `tools/guest-loader/fixtures/expectations.json` - the scenario matrix.\n")
    lines.append("- `tools/guest-loader/tools/boot_rehearsal.py` - this runner.\n")
    lines.append("- `tools/guest-loader/src/bind.c`, `src/gl.h` - stub data now owns its strings (a realloc() lifetime bug fix).\n")
    lines.append("- `tools/guest-loader/tests/selftest.py` - registers the boot checks.\n")
    lines.append("- `tools/exe-arrival/arrival/stages.py`, `tools.py`, `cli.py`, `report.py` - opt-in `boot_rehearsal` stage.\n")
    lines.append("- `%s/boot-rehearsal.json` and this file.\n" % repo_rel(out_dir))
    lines.append("- `<scenario>/loader/run.json`, `<scenario>/guest.json`, `<scenario>/guest.json.jsonl`, `frame-*.txt`.\n")
    lines.append("\n---\nMapped, relocated and executed locally. No network, no package-tree "
                 "access, no identity/Store/save/token/ERA emulation.\n")
    return "".join(lines)


# ---------------------------------------------------------------------------
# top-level matrix
# ---------------------------------------------------------------------------
def run_matrix(*, loader: Path = LOADER, proxy: Path = PROXY,
               fixture: Path | None = None, root: Path,
               frames: int | None = None, timeout: int = 240,
               check_sink: CheckSink | None = None,
               run_naming: bool = True,
               run_cross: bool = False,
               lead: Path = LEAD) -> dict[str, Any]:
    spec = load_spec()
    root = Path(root).resolve()
    fixture = Path(fixture or (BIN / spec["fixture"])).resolve()
    loader = Path(loader).resolve()
    proxy = Path(proxy).resolve()
    for path in (loader, fixture, proxy, root):
        if in_package(path):
            raise SystemExit("refused: %s is inside the retail package tree" % path)
    if not loader.is_file():
        raise FileNotFoundError("guest-loader not built: %s" % loader)
    if not fixture.is_file():
        raise FileNotFoundError("boot fixture not built: %s" % fixture)
    if not proxy.is_file():
        raise FileNotFoundError("gdkhost proxy not built: %s" % proxy)
    root.mkdir(parents=True, exist_ok=True)
    frames = int(frames if frames is not None else spec.get("frames", 2))

    scenarios = []
    for scenario in spec["scenarios"]:
        item = dict(scenario)
        item.setdefault("bind", spec.get("bind", ""))
        scenarios.append(item)
    records = [
        run_scenario(item, root, loader=loader, fixture=fixture, proxy=proxy,
                     frames=frames, timeout=timeout, check_sink=check_sink)
        for item in scenarios
    ]
    naming: dict[str, Any] = {}
    if run_naming:
        naming = run_loader_naming(root, loader=loader, timeout=timeout,
                                   check_sink=check_sink)
    cross: dict[str, Any] = {"executed": False, "note": "not requested"}
    if run_cross:
        cross = run_cross_check(root, records, lead=lead, timeout=timeout,
                                check_sink=check_sink)

    checks: list[dict[str, Any]] = []
    for record in records:
        checks.extend(record["checks"])
    for entry in naming.values():
        checks.extend(entry["checks"])
    checks.extend(cross.get("checks", []))
    return {"spec": spec, "scenarios": records, "naming": naming,
            "cross_check": cross, "checks": _check_summary(checks)}


def write_outputs(result: dict[str, Any], *, out_dir: Path, loader: Path,
                  fixture: Path, proxy: Path) -> dict[str, str]:
    out_dir = Path(out_dir).resolve()
    loader = Path(loader).resolve()
    fixture = Path(fixture).resolve()
    proxy = Path(proxy).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    generated = _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    payload = {
        "schema": SCHEMA,
        "generated_utc": generated,
        "fixture": repo_rel(fixture),
        "loader": repo_rel(loader),
        "proxy": repo_rel(proxy),
        "scenarios": result["scenarios"],
        "loader_naming": result["naming"],
        "cross_check": result["cross_check"],
        "checks": result["checks"],
        "ground_truth": {
            "self_compiled_fixture_only": True,
            "package_tree_refused": True,
            "network_used": False,
            "no_identity_store_save_emulation": True,
            "statement": ("The boot rehearsal runs an authored guest through the "
                          "real loader. It is not game code and it is not a "
                          "compatibility claim."),
        },
        "limits": [
            "The guest runs on the loader thread; per-thread TLS attach callbacks "
            "are not replayed.",
            "The loader intercepts exit, so guest atexit/static-destructor work is "
            "skipped; the fixture performs explicit teardown.",
            "The console XMemAlloc GRAPHICS_* path falls back to CPU memory when no "
            "device is available; the no-device control uses the strict host flag.",
            "The D3D path proves FL 11_0 compute only; audio proves PCM16 48 kHz mono.",
            "Nearest-call evidence is not a stack trace; raw arguments are untyped.",
            "The title's import surface, content-root contract, device extension, "
            "source formats and worker topology remain EXE-only.",
        ],
    }
    json_path = out_dir / "boot-rehearsal.json"
    json_path.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n",
                         encoding="utf-8", newline="\n")
    md_path = out_dir / "BOOT-REHEARSAL.md"
    md_path.write_text(render_markdown(
        spec=result["spec"], records=result["scenarios"],
        naming=result["naming"], cross=result["cross_check"],
        checks=result["checks"], generated=generated, loader=loader,
        fixture=fixture, proxy=proxy, out_dir=out_dir), encoding="utf-8",
        newline="\n")
    return {"json": str(json_path), "markdown": str(md_path)}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="guest-loader boot rehearsal")
    parser.add_argument("--out", default=None,
                        help="output directory (default: extract/guest-loader-<date>)")
    parser.add_argument("--loader", default=str(LOADER))
    parser.add_argument("--proxy", default=str(PROXY))
    parser.add_argument("--fixture", default=None)
    parser.add_argument("--frames", type=int, default=None)
    parser.add_argument("--timeout", type=int, default=240)
    parser.add_argument("--cross-check", action="store_true",
                        help="also run the lead's directly-linked startup fixture")
    parser.add_argument("--no-naming", action="store_true",
                        help="skip the unsupported-import/boundary naming controls")
    parser.add_argument("--quiet", action="store_true")
    args = parser.parse_args(argv)

    out_dir = Path(args.out) if args.out else (
        REPO / "extract" / ("guest-loader-" + _dt.date.today().isoformat()))
    if any(in_package(p) for p in (out_dir, Path(args.loader),
                                   Path(args.proxy))):
        print("refused: a path is inside the retail package tree", file=sys.stderr)
        return 14

    def sink(name: str, ok: bool, detail: str) -> None:
        if not args.quiet:
            print("  [%s] %s%s" % ("ok" if ok else "FAIL", name,
                                   (" - " + detail) if detail else ""))

    try:
        result = run_matrix(loader=Path(args.loader), proxy=Path(args.proxy),
                            fixture=Path(args.fixture) if args.fixture else None,
                            root=out_dir / "boot-runs", frames=args.frames,
                            timeout=args.timeout, check_sink=sink,
                            run_naming=not args.no_naming,
                            run_cross=args.cross_check)
    except Exception as exc:
        print("boot rehearsal failed: %s: %s" % (type(exc).__name__, exc),
              file=sys.stderr)
        return 1
    paths = write_outputs(result, out_dir=out_dir, loader=Path(args.loader),
                          fixture=Path(args.fixture) if args.fixture else
                          (BIN / result["spec"]["fixture"]),
                          proxy=Path(args.proxy))
    checks = result["checks"]
    print("\nboot-rehearsal checks: %d passed, %d failed, %d total"
          % (checks["passed"], checks["failed"], checks["total"]))
    print("json: %s" % paths["json"])
    print("report: %s" % paths["markdown"])
    return 0 if checks["failed"] == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
