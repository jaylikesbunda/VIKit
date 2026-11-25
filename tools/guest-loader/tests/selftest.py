#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""End-to-end acceptance for guest-loader.

Builds (when needed) the loader, the gdk-host proxy and the fixtures, runs the
real guest-loader.exe on every self-compiled fixture, parses run.json and
asserts the expected stage, failure and image facts.

    python tools/guest-loader/tests/selftest.py
    python tools/guest-loader/tests/selftest.py --rebuild
    python tools/guest-loader/tests/selftest.py --verbose

Exit 0 on success, 1 on any mismatch.  The retail package tree is never opened:
the guard check points at a path inside it and expects a refusal.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

sys.dont_write_bytecode = True

HERE = Path(__file__).resolve().parent
TOOL = HERE.parent
REPO = TOOL.parent.parent
BUILD = TOOL / "build"
LOADER = BUILD / "guest-loader.exe"
FIXTURES = TOOL / "fixtures"
BIN = FIXTURES / "bin"
EXPECTATIONS = FIXTURES / "expectations.json"
OUT = HERE / "_selftest_out"
DRIVES = OUT / "drives"
BUILD_SCRIPT = TOOL / "build.ps1"
LEAD = REPO / "tools" / "windows-acceptance" / "startup" / "build" / "startup_rehearsal.exe"

sys.path.insert(0, str(TOOL / "tools"))
import boot_rehearsal  # noqa: E402

# The loader's guard lower-cases the path and compares it with the package
# component, so the test spells the component in lower case too.  That keeps the
# check meaningful after a public export scrubs the package directory name.
PACKAGE_TREE = str(REPO / "package")
GUARD_TARGET = PACKAGE_TREE + "\\title.exe"

CHECKS: list[dict[str, Any]] = []


def check(name: str, condition: Any, detail: str = "") -> None:
    ok = bool(condition)
    CHECKS.append({"name": name, "ok": ok, "detail": detail})
    print("  [%s] %s%s" % ("ok" if ok else "FAIL", name,
                           (" - " + detail) if detail else ""))


def run(cmd: list[str], *, timeout: int = 120) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, capture_output=True, text=True,
                          encoding="utf-8", errors="replace", timeout=timeout)


def _needs_build() -> bool:
    """Rebuild when any loader/proxy/fixture input is newer than an output.

    The proxy is compiled from tools/gdk-host; a stale proxy DLL can otherwise
    mask a host fix (or reproduce an old bug) even though the loader is current.
    """
    outputs = [
        LOADER,
        BUILD / "gdkhost_proxy.dll",
        BUILD / "gl_tlscarrier1.dll",
        BIN / "fx_tls_reloc.exe",
        BIN / "fx_boot_rehearsal.exe",
        BIN / "boot_transform_blob.h",
        BIN / "fx_abi_gate.exe",
        BIN / "fx_premenu_imports.exe",
        BIN / "fx_module_addr.exe",
        BIN / "fx_drive_map.exe",
        BIN / "fx_companion.exe",
        BIN / "fx_guestlib.dll",
        BIN / "fx_guestlib2.dll",
        BIN / "fx_badlib.dll",
        BIN / "fx_stub_pool.exe",
        BIN / "fx_stubpool.dll",
    ]
    if any(not path.is_file() for path in outputs):
        return True
    inputs: list[Path] = []
    inputs += [p for p in (TOOL / "src").glob("*") if p.is_file()]
    inputs += [p for p in (FIXTURES / "src").glob("*") if p.is_file()]
    inputs += [p for p in (FIXTURES / "defs").glob("*") if p.is_file()]
    inputs += [FIXTURES / "build_fixtures.ps1", FIXTURES / "expectations.json",
               BUILD_SCRIPT, TOOL / "tools" / "gen_tables.py"]
    gdk = TOOL.parent / "gdk-host"
    inputs += [p for p in (gdk / "src").glob("*.c") if p.is_file()]
    inputs += [p for p in (gdk / "include" / "gdkhost").glob("*.h") if p.is_file()]
    inputs += [p for p in (gdk / "maps").glob("*.json") if p.is_file()]
    # The proxy now also compiles the devicex C++ TUs and the native
    # texture-boot model, so those are proxy inputs too.
    devicex = TOOL.parent / "devicex-proxy"
    inputs += [p for p in (devicex / "src").glob("*.cpp") if p.is_file()]
    inputs += [p for p in (devicex / "include" / "devicex").glob("*.h") if p.is_file()]
    texboot = TOOL.parent / "texture-boot" / "native"
    inputs += [p for p in texboot.glob("*.cpp") if p.is_file()]
    inputs += [p for p in texboot.glob("*.h") if p.is_file()]
    if not inputs:
        return False
    newest = max(path.stat().st_mtime for path in inputs)
    oldest = min(path.stat().st_mtime for path in outputs)
    return newest > oldest


def ensure_built(rebuild: bool) -> None:
    if rebuild or _needs_build():
        print("building loader, proxy and fixtures")
        proc = run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
                    "-File", str(BUILD_SCRIPT)], timeout=900)
        if proc.returncode != 0:
            raise SystemExit("build failed:\n%s\n%s" % (proc.stdout, proc.stderr))


def load_expectations() -> list[dict[str, Any]]:
    with EXPECTATIONS.open("r", encoding="utf-8") as fh:
        return json.load(fh)["fixtures"]


def prepare_drives() -> None:
    """Directories for the --map-drive fixture (G/T/S/D)."""
    layout = {
        "g": ("fixture",),
        "t": (),
        "s": (),
        "d": (),
    }
    for letter, subdirs in layout.items():
        root = DRIVES / letter
        root.mkdir(parents=True, exist_ok=True)
        for sub in subdirs:
            (root / sub).mkdir(parents=True, exist_ok=True)
    (DRIVES / "g" / "fixture" / "marker.bin").write_text("g", encoding="utf-8")
    (DRIVES / "s" / "save.dat").write_text("s", encoding="utf-8")
    (DRIVES / "d" / "data.bin").write_text("d", encoding="utf-8")


def materialise_args(record: dict[str, Any], content_root: Path) -> list[str]:
    out = []
    for arg in record.get("args", []):
        arg = arg.replace("<bin>/", str(BIN) + "\\")
        arg = arg.replace("<bin>", str(BIN)).replace("<content>", str(content_root))
        for letter in ("g", "t", "s", "d"):
            arg = arg.replace("<drive_%s>" % letter, str(DRIVES / letter))
        out.append(arg)
    return out


def run_fixture(record: dict[str, Any], content_root: Path) -> tuple[dict[str, Any], int]:
    name = record["name"]
    out_dir = OUT / name.replace(".", "_")
    if out_dir.exists():
        shutil.rmtree(out_dir)
    cmd = [str(LOADER), "run", str(BIN / name)] + materialise_args(record, content_root)
    cmd += ["--out", str(out_dir)]
    proc = run(cmd, timeout=120)
    path = out_dir / "run.json"
    if not path.is_file():
        raise AssertionError(
            "no run.json for %s (exit %d)\nstdout:\n%s\nstderr:\n%s"
            % (name, proc.returncode, proc.stdout, proc.stderr))
    with path.open("r", encoding="utf-8") as fh:
        return json.load(fh), proc.returncode


def import_by(report: dict[str, Any], module: str, symbol: str) -> dict[str, Any] | None:
    for row in report.get("imports", []):
        if row.get("module", "").lower() == module.lower() and row.get("symbol") == symbol:
            return row
    return None


def keys_imported(report: dict[str, Any]) -> set[str]:
    return {"%s!%s" % (row.get("module"), row.get("symbol"))
            for row in report.get("imports", [])}


def stage_status(report: dict[str, Any]) -> dict[str, str]:
    return {row["name"]: row["status"] for row in report.get("stages", [])}


def stage_evidence(report: dict[str, Any]) -> dict[str, str]:
    return {row["name"]: row.get("evidence", "") for row in report.get("stages", [])}


def first_failure(report: dict[str, Any]) -> dict[str, Any]:
    return report.get("first_failure") or {}


def exception_codes(report: dict[str, Any]) -> set[str]:
    return {row.get("code", "").upper() for row in report.get("exceptions", [])}


def check_fixture(record: dict[str, Any], report: dict[str, Any], exit_code: int) -> None:
    name = record["name"]
    print("\n[%s]" % name)
    check("%s: exit %d" % (name, record["exit"]), exit_code == record["exit"],
          "exit=%d" % exit_code)
    check("%s: furthest stage %s" % (name, record["furthest"]),
          report.get("furthest_stage") == record["furthest"],
          str(report.get("furthest_stage")))
    failure = first_failure(report)
    check("%s: first failure %s" % (name, record["failure"]),
          failure.get("kind") == record["failure"], str(failure.get("kind")))
    if "failure_module" in record:
        check("%s: failing module %s" % (name, record["failure_module"]),
              failure.get("module") == record["failure_module"],
              str(failure.get("module")))
    if "failure_symbol" in record:
        check("%s: failing symbol %s" % (name, record["failure_symbol"]),
              failure.get("symbol") == record["failure_symbol"],
              str(failure.get("symbol")))

    statuses = stage_status(report)
    for stage in record.get("stages_reached", []):
        check("%s: stage %s reached" % (name, stage),
              statuses.get(stage) == "reached", statuses.get(stage, "missing"))
    if record["failure"] == "boundary_reached":
        check("%s: no stage after main" % name,
              statuses.get("xgame_runtime_initialize") == "not_reached")

    assertions = record.get("assert") or {}
    bindings = report.get("bindings") or {}
    if "rebased" in assertions:
        check("%s: rebased" % name, report["target"]["rebased"] == assertions["rebased"])
    if "relocations_min" in assertions:
        check("%s: relocations applied" % name,
              report["relocations"]["applied"] >= assertions["relocations_min"],
              str(report["relocations"]))
    if "tls_present" in assertions:
        check("%s: TLS directory" % name,
              report["tls"]["present"] == assertions["tls_present"])
    if "tls_callbacks_min" in assertions:
        check("%s: TLS callbacks ran" % name,
              report["tls"]["callbacks_run"] >= assertions["tls_callbacks_min"],
              str(report["tls"]))
    if "pdata_registered" in assertions:
        check("%s: .pdata registered" % name,
              report["pdata"]["registered"] == assertions["pdata_registered"],
              str(report["pdata"]))
    if "pdata_min" in assertions:
        check("%s: .pdata entries" % name,
              report["pdata"]["count"] >= assertions["pdata_min"],
              str(report["pdata"]))
    if "text_protection" in assertions or "data_protection" in assertions:
        protections = {s["name"]: s["protection"] for s in report["sections"]}
        if "text_protection" in assertions:
            check("%s: .text protection" % name,
                  protections.get(".text") == assertions["text_protection"],
                  protections.get(".text", "missing"))
        if "data_protection" in assertions:
            check("%s: .data protection" % name,
                  protections.get(".data") == assertions["data_protection"],
                  protections.get(".data", "missing"))
    if "delay_imports_min" in assertions:
        check("%s: delay imports" % name,
              report["delay"]["imports"] >= assertions["delay_imports_min"],
              str(report["delay"]))
    if "ordinal_imports" in assertions:
        for key in assertions["ordinal_imports"]:
            module, symbol = key.split("!", 1)
            row = import_by(report, module, symbol)
            check("%s: ordinal %s" % (name, key),
                  row is not None and row.get("ordinal") is not None,
                  str(row))
    if "delay_symbols" in assertions:
        for key in assertions["delay_symbols"]:
            module, symbol = key.split("!", 1)
            row = import_by(report, module, symbol)
            check("%s: delay %s" % (name, key),
                  row is not None and row.get("kind") == "delay", str(row))
    if "hosted_symbols" in assertions:
        for key in assertions["hosted_symbols"]:
            module, symbol = key.split("!", 1)
            row = import_by(report, module, symbol)
            check("%s: %s hosted" % (name, key),
                  row is not None and row.get("binding") == "hosted"
                  and row.get("resolved") is True, str(row))
    if "exception_codes" in assertions:
        codes = exception_codes(report)
        for code in assertions["exception_codes"]:
            check("%s: exception %s recorded" % (name, code),
                  code.upper() in codes, ", ".join(sorted(codes)))
    if "unhandled_chance" in assertions:
        chances = {row.get("chance") for row in report.get("exceptions", [])}
        check("%s: unhandled chance %d" % (name, assertions["unhandled_chance"]),
              assertions["unhandled_chance"] in chances, str(chances))
    if "content_root_set" in assertions:
        check("%s: content root applied" % name,
              report["options"]["content_root_set"] == assertions["content_root_set"],
              str(report["options"]))
    if "boundary_min" in assertions:
        check("%s: boundary binding" % name,
              bindings.get("boundary", 0) >= assertions["boundary_min"], str(bindings))
    if "trap_min" in assertions:
        check("%s: trap binding" % name,
              bindings.get("trap", 0) >= assertions["trap_min"], str(bindings))
    if "fixture_min" in assertions:
        check("%s: fixture module binding" % name,
              bindings.get("fixture_modules", 0) >= assertions["fixture_min"],
              str(bindings))
    if assertions.get("caller_rva_present"):
        check("%s: caller RVA present" % name,
              isinstance(failure.get("caller_rva"), str)
              and failure["caller_rva"].startswith("0x"), str(failure.get("caller_rva")))
    if assertions.get("failure_arg_logged"):
        args = (report.get("calls") or [{}])[0].get("args")
        check("%s: call arguments logged" % name, bool(args), str(args))
    if "forwarded_symbols" in assertions:
        for key in assertions["forwarded_symbols"]:
            module, symbol = key.split("!", 1)
            row = import_by(report, module, symbol)
            check("%s: %s forwarded" % (name, key),
                  row is not None and row.get("forwarded") is True, str(row))
    if "forward_chain_contains" in assertions:
        chains = " ".join(row.get("forward_chain", "") for row in report.get("imports", []))
        check("%s: forward chain names %s" % (name, assertions["forward_chain_contains"]),
              assertions["forward_chain_contains"] in chains, chains)
    if "guest_exit_code" in assertions:
        check("%s: guest exit code %d" % (name, assertions["guest_exit_code"]),
              (report.get("guest") or {}).get("exit_code") == assertions["guest_exit_code"],
              str(report.get("guest")))
    if "data_symbols" in assertions:
        for key in assertions["data_symbols"]:
            module, symbol = key.split("!", 1)
            row = import_by(report, module, symbol)
            check("%s: %s bound as data" % (name, key),
                  row is not None and row.get("binding") == "data" and row.get("resolved") is True,
                  str(row))
    if "loader_hook_symbols" in assertions:
        for key in assertions["loader_hook_symbols"]:
            module, symbol = key.split("!", 1)
            row = import_by(report, module, symbol)
            check("%s: %s is a loader hook" % (name, key),
                  row is not None and row.get("binding") == "loader_hook", str(row))
    if "host_native_symbols" in assertions:
        for key in assertions["host_native_symbols"]:
            module, symbol = key.split("!", 1)
            row = import_by(report, module, symbol)
            check("%s: %s is host-native" % (name, key),
                  row is not None and row.get("binding") == "host_native"
                  and row.get("resolved") is True, str(row))
    if "boundary_symbols" in assertions:
        for key in assertions["boundary_symbols"]:
            module, symbol = key.split("!", 1)
            row = import_by(report, module, symbol)
            check("%s: %s is a policy boundary" % (name, key),
                  row is not None and row.get("binding") == "boundary", str(row))
    if "refusal_symbols" in assertions:
        for key in assertions["refusal_symbols"]:
            module, symbol = key.split("!", 1)
            row = import_by(report, module, symbol)
            check("%s: %s is a safe refusal" % (name, key),
                  row is not None and row.get("binding") == "refusal"
                  and row.get("resolved") is True, str(row))
    if "trap_max" in assertions:
        check("%s: trap bindings <= %d" % (name, assertions["trap_max"]),
              bindings.get("trap", 0) <= assertions["trap_max"], str(bindings))
    if "dynamic_decisions" in assertions:
        rows = report.get("dynamic_loads") or []
        for module, decision in assertions["dynamic_decisions"].items():
            hit = [r for r in rows if r.get("module", "").lower() == module.lower()
                   and r.get("api", "").startswith("LoadLibrary")]
            check("%s: dynamic load %s -> %s" % (name, module, decision),
                  any(r.get("decision") == decision for r in hit),
                  str([(r.get("api"), r.get("decision")) for r in hit]))
    if "dynamic_symbol_decisions" in assertions:
        rows = report.get("dynamic_loads") or []
        for key, decision in assertions["dynamic_symbol_decisions"].items():
            module, symbol = key.split("!", 1)
            hit = [r for r in rows if r.get("module", "").lower() == module.lower()
                   and r.get("symbol") == symbol and r.get("api") == "GetProcAddress"]
            check("%s: GetProcAddress %s -> %s" % (name, key, decision),
                  any(r.get("decision") == decision for r in hit),
                  str([r.get("decision") for r in hit]))
    if "called_symbols" in assertions:
        called = {"%s!%s" % (c.get("module"), c.get("symbol")) for c in report.get("calls", [])}
        for key in assertions["called_symbols"]:
            check("%s: %s called through an observation stub" % (name, key),
                  key in called, ", ".join(sorted(called))[:300])
    if "failure_message_contains" in assertions:
        check("%s: failure message names %s" % (name, assertions["failure_message_contains"]),
              assertions["failure_message_contains"] in (failure.get("message") or ""),
              str(failure.get("message")))
    if "options_deny_network" in assertions:
        check("%s: deny_network recorded" % name,
              (report.get("options") or {}).get("deny_network") == assertions["options_deny_network"],
              str(report.get("options")))
    if "stage_evidence_contains" in assertions:
        evidence = stage_evidence(report)
        for stage, needle in assertions["stage_evidence_contains"].items():
            check("%s: %s evidence names %s" % (name, stage, needle),
                  needle in evidence.get(stage, ""), evidence.get(stage, ""))
    if "tls_host_reserve_min" in assertions:
        check("%s: TLS host reserve >= %d" % (name, assertions["tls_host_reserve_min"]),
              (report.get("tls") or {}).get("host_reserve", 0) >=
              assertions["tls_host_reserve_min"], str(report.get("tls")))
    if "tls_host_alignment" in assertions:
        check("%s: TLS host alignment %d" % (name, assertions["tls_host_alignment"]),
              (report.get("tls") or {}).get("host_alignment") ==
              assertions["tls_host_alignment"], str(report.get("tls")))
    if "abi_refused_min" in assertions:
        check("%s: ABI gate refusals" % name,
              (report.get("abi_gate") or {}).get("refused", 0) >=
              assertions["abi_refused_min"], str(report.get("abi_gate")))
    if "abi_refused_max" in assertions:
        check("%s: ABI gate refusals <= %d" % (name, assertions["abi_refused_max"]),
              (report.get("abi_gate") or {}).get("refused", 0) <=
              assertions["abi_refused_max"], str(report.get("abi_gate")))
    if "abi_refused_symbols" in assertions:
        for key in assertions["abi_refused_symbols"]:
            module, symbol = key.split("!", 1)
            row = import_by(report, module, symbol)
            check("%s: %s abi_refused" % (name, key),
                  row is not None and row.get("binding") == "abi_refused"
                  and row.get("abi") not in (None, "", "exact"), str(row))
    if "companions_min" in assertions:
        check("%s: companion DLLs mapped" % name,
              len(report.get("companions") or []) >= assertions["companions_min"],
              str([(c.get("name"), c.get("mapped")) for c in report.get("companions") or []]))
    if "companion_names" in assertions:
        names = {c.get("name", "").lower() for c in report.get("companions") or []}
        for want in assertions["companion_names"]:
            check("%s: companion %s" % (name, want), want.lower() in names,
                  ", ".join(sorted(names)))
    if "companion_binding_min" in assertions:
        check("%s: companion import bindings" % name,
              bindings.get("companion", 0) >= assertions["companion_binding_min"],
              str(bindings))
    if "companion_imports_min" in assertions:
        counts = [c.get("imports", 0) for c in report.get("companions") or []]
        check("%s: companion imports bound" % name,
              bool(counts) and min(counts) >= assertions["companion_imports_min"],
              str(counts))
    if assertions.get("companion_pdata_registered_all"):
        rows = report.get("companions") or []
        check("%s: companion .pdata registered" % name,
              bool(rows) and all((c.get("pdata") or {}).get("registered")
                                 for c in rows),
              str([c.get("pdata") for c in rows]))
    if "companion_tls_slots_min" in assertions:
        slots = [c.get("tls", {}).get("slot", -1) for c in report.get("companions") or []
                 if c.get("tls", {}).get("present")]
        check("%s: companion TLS slots" % name,
              len(set(slots)) >= assertions["companion_tls_slots_min"],
              str(slots))
    if assertions.get("companion_dllmain_all"):
        rows = report.get("companions") or []
        check("%s: companion DllMain ran" % name,
              bool(rows) and all((c.get("dllmain") or {}).get("called") and
                                 (c.get("dllmain") or {}).get("ok") for c in rows),
              str([c.get("dllmain") for c in rows]))
    if "companions_refused_min" in assertions:
        check("%s: companion refusals" % name,
              report.get("companions_refused", 0) >= assertions["companions_refused_min"],
              str(report.get("companions_refused")))
    if "companions_refused" in assertions:
        check("%s: companion refusals == %d" % (name, assertions["companions_refused"]),
              report.get("companions_refused", 0) == assertions["companions_refused"],
              str(report.get("companions_refused")))
    if "drive_map_active" in assertions:
        check("%s: drive map active" % name,
              (report.get("options") or {}).get("drive_map_active") ==
              assertions["drive_map_active"], str(report.get("options")))
    if "drive_map_letters" in assertions:
        letters = [row.get("letter") for row in
                   (report.get("options") or {}).get("drive_map", [])]
        check("%s: drive map letters %s" % (name, ",".join(assertions["drive_map_letters"])),
              letters == assertions["drive_map_letters"], str(letters))
    if "note_contains" in assertions:
        notes = " ".join(report.get("notes") or [])
        check("%s: notes name %s" % (name, assertions["note_contains"]),
              assertions["note_contains"] in notes, notes[:300])


def check_stub_pool() -> None:
    """Regression: an issued stub must survive growth of the stub pool.

    fx_stub_pool.exe imports 700 symbols from fx_stubpool.dll, so binding
    allocates >624 observation stubs and the pool grows past its first commit
    window.  Its entry point calls every import and then calls the first import
    again: an early stub issued before the pool grew, invoked after it grew.
    A pool that relocated (or VirtualFree'd) issued stubs would fault on that
    early call; the run must instead reach the guest entry and return 0.
    """
    print("\n[stub pool growth]")
    exe = BIN / "fx_stub_pool.exe"
    dll = BIN / "fx_stubpool.dll"
    out_dir = OUT / "stub_pool"
    if out_dir.exists():
        shutil.rmtree(out_dir)
    cmd = [str(LOADER), "run", str(exe),
           "--bind", "fx_stubpool.dll=" + str(dll),
           "--verbose", "--out", str(out_dir)]
    proc = run(cmd, timeout=120)
    path = out_dir / "run.json"
    check("stub-pool: loader exit 0 (no fault after pool growth)",
          proc.returncode == 0, "exit=%d" % proc.returncode)
    check("stub-pool: report written", path.is_file())
    if not path.is_file():
        return
    with path.open("r", encoding="utf-8") as fh:
        report = json.load(fh)
    bindings = report.get("bindings") or {}
    check("stub-pool: >624 stubs issued for the fixture module",
          bindings.get("fixture_modules", 0) > 624, str(bindings))
    check("stub-pool: guest reached entry and returned 0",
          (report.get("guest") or {}).get("exit_code") == 0,
          str(report.get("guest")))
    symbols = [c.get("symbol") for c in report.get("calls", [])
               if (c.get("module") or "").lower() == "fx_stubpool.dll"]
    check("stub-pool: every import called through its stub",
          len(symbols) == 701, "%d calls" % len(symbols))
    check("stub-pool: early stub sp_fn0001 callable after the pool grew",
          symbols.count("sp_fn0001") >= 1, ", ".join(symbols[:4]))
    check("stub-pool: early stub sp_fn0001 called again last",
          bool(symbols) and symbols[-1] == "sp_fn0001",
          str(symbols[-1]) if symbols else "none")
    # --verbose must log the early call by name (gl_dbg writes to stderr).
    verbose_out = (proc.stdout or "") + (proc.stderr or "")
    check("stub-pool: --verbose logs the early stub call",
          "call: fx_stubpool.dll!sp_fn0001" in verbose_out,
          "no verbose call line")


def check_instrumentation() -> None:
    """--dred / --trace / --pso-dump-dir must reach the proxy environment and
    be reported in run.json before the proxy is loaded."""
    print("\n[instrumentation forwarding]")
    out_dir = OUT / "instrumentation"
    if out_dir.exists():
        shutil.rmtree(out_dir)
    trace = OUT / "trace.log"
    dump = OUT / "pso_dump"
    cmd = [str(LOADER), "run", str(BIN / "fx_drive_map.exe"),
           "--dred", "--trace", str(trace), "--pso-dump-dir", str(dump),
           "--out", str(out_dir)]
    proc = run(cmd, timeout=60)
    path = out_dir / "run.json"
    check("instrumentation: loader exit 0", proc.returncode == 0,
          "exit=%d" % proc.returncode)
    check("instrumentation: report written", path.is_file())
    if not path.is_file():
        return
    with path.open("r", encoding="utf-8") as fh:
        report = json.load(fh)
    inst = report.get("instrumentation") or {}
    dred = inst.get("dred") or {}
    trace_inst = inst.get("trace") or {}
    pso = inst.get("pso_dump") or {}
    check("instrumentation: --dred forwarded via PXB_ENABLE_DRED",
          dred.get("requested") is True and dred.get("forwarded") is True
          and dred.get("env") == "PXB_ENABLE_DRED", str(dred))
    check("instrumentation: --trace forwarded via RUNTIME_TRACE_PATH",
          trace_inst.get("requested") is True
          and trace_inst.get("forwarded") is True
          and trace_inst.get("env") == "RUNTIME_TRACE_PATH"
          and trace_inst.get("path", "").endswith("trace.log"), str(trace_inst))
    check("instrumentation: --pso-dump-dir forwarded via DEVICEX/PSOX",
          pso.get("requested") is True and pso.get("forwarded") is True
          and pso.get("env") == ["DEVICEX_DUMP_DIR", "PSOX_DUMP_DIR"]
          and pso.get("dir", "").endswith("pso_dump"), str(pso))
    check("instrumentation: pso dump directory created", dump.is_dir(),
          str(dump))
    # --trace is no longer a hint: the loader opens the trace itself.
    lines = 0
    if trace.is_file():
        lines = len([line for line in
                     trace.read_text(encoding="utf-8", errors="replace").splitlines()
                     if line.strip()])
    check("instrumentation: --trace produced a non-empty trace file",
          trace.is_file() and lines > 0, "%d line(s) in %s" % (lines, trace))
    options = report.get("options") or {}
    check("instrumentation: options record the knobs",
          options.get("dred") is True
          and options.get("trace_path", "").endswith("trace.log")
          and options.get("pso_dump_dir", "").endswith("pso_dump"),
          str({k: options.get(k) for k in ("dred", "trace_path", "pso_dump_dir")}))


def check_trace_jsonl() -> None:
    """`--trace <path>` must actually produce trace.jsonl (tools/runtime-trace).

    Before the runtime-trace integration the flag only set RUNTIME_TRACE_PATH as
    a hint and no component wrote the file, so triage reported
    `trace-jsonl-absent`.  This runs a real guest and asserts the file exists,
    every line is one complete JSON object, and the loader's stage transitions,
    stop and report events are in it.
    """
    print("\n[trace jsonl]")
    out_dir = OUT / "trace"
    if out_dir.exists():
        shutil.rmtree(out_dir)
    trace = OUT / "trace.jsonl"
    if trace.exists():
        trace.unlink()
    proc = run([str(LOADER), "run", str(BIN / "fx_tls_reloc.exe"),
                "--trace", str(trace), "--out", str(out_dir)], timeout=60)
    check("trace: loader exit 0", proc.returncode == 0, "exit=%d" % proc.returncode)
    check("trace: trace.jsonl written by --trace", trace.is_file(), str(trace))
    if not trace.is_file():
        return
    rows: list[dict[str, Any]] = []
    bad: list[str] = []
    for line in trace.read_text(encoding="utf-8", errors="replace").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            row = json.loads(line)
        except Exception as exc:
            bad.append("%s: %s" % (type(exc).__name__, line[:60]))
            continue
        rows.append(row)
    check("trace: trace.jsonl has non-zero lines", len(rows) > 0, "%d line(s)" % len(rows))
    check("trace: every line is one complete JSON object", not bad,
          bad[0] if bad else "")
    keys = {"ts", "tid", "seq", "layer", "event"}
    check("trace: every line carries ts/tid/seq/layer/event",
          rows and all(keys <= set(row) for row in rows))
    check("trace: seq is monotonic",
          [row["seq"] for row in rows] == sorted(row["seq"] for row in rows))
    events = {"%s/%s" % (row.get("layer"), row.get("event")) for row in rows}
    for want in ("guest-loader/loader.start", "guest-loader/loader.stage",
                 "guest-loader/guest.run", "guest-loader/report.written",
                 "guest-loader/loader.end", "runtime-trace/trace.stop"):
        check("trace: event %s" % want, want in events,
              ", ".join(sorted(events))[:120])
    stages = [row.get("detail") or "" for row in rows
              if row.get("event") == "loader.stage"]
    check("trace: stage transitions recorded",
          any("name=mapped" in text for text in stages) and
          any("name=main_winmain" in text for text in stages),
          "; ".join(stages)[:160])

    # A stop must be traced with the module/symbol/caller RVA triage needs.
    stop_out = OUT / "trace-stop"
    stop_trace = OUT / "trace-stop.jsonl"
    if stop_out.exists():
        shutil.rmtree(stop_out)
    if stop_trace.exists():
        stop_trace.unlink()
    proc = run([str(LOADER), "run", str(BIN / "fx_unbound.exe"),
                "--trace", str(stop_trace), "--out", str(stop_out)], timeout=60)
    check("trace: unbound-import run exits 11", proc.returncode == 11,
          "exit=%d" % proc.returncode)
    stops: list[dict[str, Any]] = []
    if stop_trace.is_file():
        for line in stop_trace.read_text(encoding="utf-8", errors="replace").splitlines():
            try:
                row = json.loads(line)
            except Exception:
                continue
            if row.get("event") == "loader.stop":
                stops.append(row)
    check("trace: refusal recorded as loader.stop", len(stops) == 1,
          str(len(stops)))
    if stops:
        detail = stops[0].get("detail") or ""
        check("trace: stop names the import and the caller RVA",
              "kind=unbound_import" in detail
              and "mystery_vendor_runtime.dll" in detail
              and "caller_rva=0x" in detail, detail[:160])

    # Crash safety: an unhandled exception must be flushed before the process
    # dies (the loader's VEH/UEF call gl_trace_flush()).
    crash_out = OUT / "trace-crash"
    crash_trace = OUT / "trace-crash.jsonl"
    if crash_out.exists():
        shutil.rmtree(crash_out)
    if crash_trace.exists():
        crash_trace.unlink()
    proc = run([str(LOADER), "run", str(BIN / "fx_unhandled.exe"),
                "--trace", str(crash_trace), "--out", str(crash_out)], timeout=60)
    check("trace: unhandled-exception run exits 12", proc.returncode == 12,
          "exit=%d" % proc.returncode)
    crash_events: set[str] = set()
    crash_lines = 0
    if crash_trace.is_file():
        for line in crash_trace.read_text(encoding="utf-8", errors="replace").splitlines():
            line = line.strip()
            if not line:
                continue
            crash_lines += 1
            try:
                crash_events.add(str(json.loads(line).get("event")))
            except Exception:
                pass
    check("trace: crash trace has lines", crash_lines > 0, "%d line(s)" % crash_lines)
    check("trace: crash flushed from the VEH/UEF",
          bool({"crash.veh", "crash.uef"} & crash_events),
          ", ".join(sorted(crash_events))[:120])
    check("trace: crash trace ends with report.written",
          "report.written" in crash_events,
          ", ".join(sorted(crash_events))[:120])


def check_guard() -> None:
    print("\n[guard]")
    out_dir = OUT / "guard"
    if out_dir.exists():
        shutil.rmtree(out_dir)
    proc = run([str(LOADER), "run", GUARD_TARGET, "--out", str(out_dir)], timeout=60)
    check("guard: package tree refused", proc.returncode == 14,
          "exit=%d" % proc.returncode)
    path = out_dir / "run.json"
    check("guard: report written", path.is_file())
    if path.is_file():
        with path.open("r", encoding="utf-8") as fh:
            report = json.load(fh)
        failure = first_failure(report)
        check("guard: refusal named", failure.get("kind") == "refused_by_guard",
              str(failure.get("kind")))
        check("guard: message names the tree",
              "package" in (failure.get("message") or ""),
              failure.get("message", ""))


def check_determinism() -> None:
    print("\n[determinism]")
    record = {"name": "fx_tls_reloc.exe",
              "args": ["--base", "0x7FF400000000", "--allow-source-abi"]}
    first, _ = run_fixture(record, OUT)
    second, _ = run_fixture(record, OUT)

    def stabilise(report: dict[str, Any]) -> dict[str, Any]:
        # The report deliberately records raw call arguments; several are
        # process pointers.  Everything else must be identical.
        report["run"].pop("timestamp_utc", None)
        for call in report.get("calls", []):
            call["args"] = "<volatile>"
        report["first_failure"]["arg0"] = "<volatile>"
        report["tls"]["index"] = "<process>"
        # loader-hook results are process handles/addresses
        if "provider" in report:
            report["provider"]["token"] = "<process>"
        for row in report.get("dynamic_loads", []):
            row["result"] = "<process>"
        return report

    check("determinism: same target/options -> same report (minus volatile fields)",
          stabilise(first) == stabilise(second))


def check_abi_audit() -> None:
    print("\n[abi audit]")
    audit = HERE / "abi_audit.py"
    proc = run([sys.executable, str(audit), "--quiet"], timeout=60)
    check("abi-audit: hosted.json split is the audited one", proc.returncode == 0,
          (proc.stdout or proc.stderr).strip().splitlines()[-1]
          if (proc.stdout or proc.stderr).strip() else "no output")
    # The audit prints the exact/source split; surface it for the operator.
    for line in (proc.stdout or "").splitlines():
        if "abi=" in line or "total symbols" in line:
            print("    " + line.strip())


def check_abi_gate() -> None:
    print("\n[abi gate]")
    record = {"name": "fx_abi_gate.exe", "args": ["--allow-source-abi"]}
    report, exit_code = run_fixture(record, OUT)
    check("abi-gate: fixture opt-in exit 0", exit_code == 0, "exit=%d" % exit_code)
    row = import_by(report, "gdk-selftest.dll", "AbiGateProbe")
    check("abi-gate: fixture opt-in binds hosted",
          row is not None and row.get("binding") == "hosted"
          and row.get("abi") == "source", str(row))
    check("abi-gate: source_abi_allowed recorded",
          (report.get("options") or {}).get("source_abi_allowed") is True,
          str(report.get("options")))

    # The same EXE outside fixtures/bin must stay refused even with the flag.
    outside = OUT / "abi_nonfixture"
    outside.mkdir(parents=True, exist_ok=True)
    shutil.copy2(BIN / "fx_abi_gate.exe", outside / "fx_abi_gate.exe")
    out_dir = OUT / "abi_nonfixture_run"
    if out_dir.exists():
        shutil.rmtree(out_dir)
    proc = run([str(LOADER), "run", str(outside / "fx_abi_gate.exe"),
                "--allow-source-abi", "--out", str(out_dir)], timeout=60)
    path = out_dir / "run.json"
    check("abi-gate: non-fixture still refused", proc.returncode == 11,
          "exit=%d" % proc.returncode)
    if path.is_file():
        with path.open("r", encoding="utf-8") as fh:
            outside_report = json.load(fh)
        failure = first_failure(outside_report)
        check("abi-gate: non-fixture failure is abi_refused",
              failure.get("kind") == "abi_refused", str(failure.get("kind")))
        check("abi-gate: non-fixture source_abi_allowed false",
              (outside_report.get("options") or {}).get("source_abi_allowed") is False,
              str(outside_report.get("options")))
        notes = " ".join(outside_report.get("notes") or [])
        check("abi-gate: flag ignored outside fixtures",
              "--allow-source-abi ignored" in notes, notes[:300])


def check_drive_default_off() -> None:
    print("\n[drive map default off]")
    record = {"name": "fx_drive_map.exe", "args": []}
    report, exit_code = run_fixture(record, OUT)
    check("drive-map: loader exit 0", exit_code == 0, "exit=%d" % exit_code)
    check("drive-map: guest sees no mapped drive",
          (report.get("guest") or {}).get("exit_code") == 1,
          str(report.get("guest")))
    check("drive-map: options record it off",
          (report.get("options") or {}).get("drive_map_active") is False,
          str(report.get("options")))
    decisions = {row.get("decision") for row in report.get("dynamic_loads") or []}
    check("drive-map: no drive_map decisions", "drive_map" not in decisions,
          str(decisions))


def check_companion_controls() -> None:
    print("\n[companion controls]")
    record = {"name": "fx_companion.exe",
              "args": ["--allow-source-abi", "--no-companion-dlls"]}
    report, exit_code = run_fixture(record, OUT)
    failure = first_failure(report)
    check("companion: --no-companion-dlls stops at the import", exit_code == 11,
          "exit=%d" % exit_code)
    check("companion: refusal names fx_guestlib.dll",
          failure.get("kind") == "unbound_import" and
          (failure.get("module") or "").lower() == "fx_guestlib.dll",
          str(failure))
    check("companion: nothing mapped", not (report.get("companions") or []),
          str(report.get("companions")))

    # Explicitly allowed search path: the EXE is in a fixtures/bin subdirectory
    # and the DLLs stay in fixtures/bin.
    search_dir = BIN / "_search_only"
    if search_dir.exists():
        shutil.rmtree(search_dir)
    search_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(BIN / "fx_companion.exe", search_dir / "fx_companion.exe")
    out_dir = OUT / "companion_search"
    if out_dir.exists():
        shutil.rmtree(out_dir)
    proc = run([str(LOADER), "run", str(search_dir / "fx_companion.exe"),
                "--allow-source-abi", "--search-path", str(BIN),
                "--out", str(out_dir)], timeout=60)
    path = out_dir / "run.json"
    check("companion: --search-path run returns 0", proc.returncode == 0,
          "exit=%d" % proc.returncode)
    if path.is_file():
        with path.open("r", encoding="utf-8") as fh:
            search_report = json.load(fh)
        names = {c.get("name", "").lower() for c in search_report.get("companions") or []}
        check("companion: search path mapped both DLLs",
              {"fx_guestlib.dll", "fx_guestlib2.dll"} <= names,
              ", ".join(sorted(names)))
    shutil.rmtree(search_dir, ignore_errors=True)

    # A stop before the guest entry frame (here: a companion DllMain calling a
    # denied kernel32 import) must write a report, not longjmp into nothing.
    out_dir = OUT / "companion_preentry"
    if out_dir.exists():
        shutil.rmtree(out_dir)
    proc = run([str(LOADER), "run", str(BIN / "fx_companion.exe"),
                "--allow-source-abi", "--deny-module", "kernel32.dll",
                "--out", str(out_dir)], timeout=60)
    path = out_dir / "run.json"
    check("companion: pre-entry stop exits 10", proc.returncode == 10,
          "exit=%d" % proc.returncode)
    if path.is_file():
        with path.open("r", encoding="utf-8") as fh:
            pre_report = json.load(fh)
        notes = " ".join(pre_report.get("notes") or [])
        check("companion: pre-entry stop wrote a report",
              first_failure(pre_report).get("kind") == "boundary_reached"
              and "before the guest entry frame" in notes,
              str(first_failure(pre_report)) + " " + notes[:200])


def check_boot_rehearsal() -> None:
    print("\n[boot rehearsal]")
    result = boot_rehearsal.run_matrix(
        loader=LOADER,
        proxy=BUILD / "gdkhost_proxy.dll",
        fixture=BIN / "fx_boot_rehearsal.exe",
        root=OUT / "boot",
        timeout=300,
        check_sink=lambda name, ok, detail: check(name, ok, detail),
        run_naming=True,
        run_cross=True,
        lead=LEAD,
    )
    summary = result["checks"]
    check("boot-rehearsal: matrix checks", summary["failed"] == 0,
          "%d passed, %d failed, %d total" % (
              summary["passed"], summary["failed"], summary["total"]))
    # Keep the merged record next to the other selftest artefacts.
    boot_rehearsal.write_outputs(
        result, out_dir=OUT / "boot" / "report",
        loader=LOADER, fixture=BIN / "fx_boot_rehearsal.exe",
        proxy=BUILD / "gdkhost_proxy.dll")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="guest-loader acceptance suite")
    parser.add_argument("--rebuild", action="store_true")
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args(argv)

    print("guest-loader selftest")
    print("loader   : %s" % LOADER)
    print("fixtures : %s" % BIN)
    print("output   : %s" % OUT)
    print("-" * 78)

    ensure_built(args.rebuild)
    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir(parents=True, exist_ok=True)
    content_root = OUT / "content"
    content_root.mkdir(parents=True, exist_ok=True)
    prepare_drives()

    for record in load_expectations():
        report, exit_code = run_fixture(record, content_root)
        check_fixture(record, report, exit_code)

    check_guard()
    check_determinism()
    check_abi_audit()
    check_abi_gate()
    check_drive_default_off()
    check_companion_controls()
    check_stub_pool()
    check_instrumentation()
    check_trace_jsonl()
    check_boot_rehearsal()

    failed = [item for item in CHECKS if not item["ok"]]
    print("\n" + "-" * 78)
    print("checks: %d passed, %d failed, %d total"
          % (len(CHECKS) - len(failed), len(failed), len(CHECKS)))
    if failed:
        print("failures:")
        for item in failed:
            print("  FAIL %s%s" % (item["name"],
                                   (" - " + item["detail"]) if item["detail"] else ""))
        print("selftest: FAIL")
        return 1
    print("selftest: PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
