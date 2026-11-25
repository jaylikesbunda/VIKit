#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""ABI audit for tools/gdk-host/maps/hosted.json.

The guest-loader's ABI gate binds a hosted entry into a guest IAT only when
the entry is proven exact (`abi: "exact"`).  Every `abi: "source"` entry is
either:

  * REFUSED  -- the loader binds a documented-HRESULT refusal stub, so the ABI
                is irrelevant and the call cannot corrupt the guest; or
  * HOSTED   -- the loader binds an `abi_refused` stub that stops the run.

This checker reports the counts and lists every remaining source ABI, then
asserts that:

  1. every entry this change promoted is `abi: "exact"`;
  2. the set of remaining source entries is exactly the audited set (so a
     future edit cannot silently un-promote or re-classify one);
  3. the generated src/bind_tables.h is not stale.

Reads only maps/hosted.json and (optionally) the generated header, so it runs
where the non-public gdk-abi map is absent.

    python tools/guest-loader/tests/abi_audit.py
    python tools/guest-loader/tests/abi_audit.py --quiet

Exit 0 when the audit holds, 1 otherwise.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.dont_write_bytecode = True

HERE = Path(__file__).resolve().parent
TOOL = HERE.parent
REPO = TOOL.parent.parent
HOSTED = REPO / "tools" / "gdk-host" / "maps" / "hosted.json"
BIND_TABLES = TOOL / "src" / "bind_tables.h"

# Entries this change proved exact and promoted to `abi: "exact"`.
PROMOTED = {
    ("xmem.dll", "XMemAlloc"),
    ("xmem.dll", "XMemFree"),
    ("xmem.dll", "XMemAllocDefault"),
    ("xmem.dll", "XMemFreeDefault"),
    ("xmem.dll", "XMemVirtualAlloc"),
    ("xmem.dll", "XMemAllocatePhysicalPages"),
    ("xmem.dll", "XMemFreePhysicalPages"),
    ("xmem.dll", "XMemMapPhysicalPages"),
    ("xmem.dll", "XMemMapPhysicalPagesScatter"),
    ("XGameRuntime.dll", "XGameRuntimeInitialize"),
    ("XGameRuntime.dll", "XGameRuntimeUninitialize"),
    ("XGameRuntime.dll", "XGameRuntimeIsInitialized"),
    ("XGameRuntime.dll", "XGameGetXboxTitleId"),
    ("XGameRuntime.dll", "XPackageMount"),
    ("XCRDAPI.dll", "DStorageGetFactory"),
    ("AcpHal.dll", "AcpHalCreate"),
    ("AcpHal.dll", "AcpHalAllocateShapeContexts"),
    ("AcpHal.dll", "AcpHalReleaseShapeContexts"),
    ("dxcompiler_xs.dll", "DxcCreateInstance"),
    ("d3d12_xs.dll", "D3D12GetDebugInterface"),
    # 2026-11-23 RAGE-on-Scarlett pass 2: exact Xbox/GDK ABIs.
    ("d3d12_xs.dll", "D3D12XboxCreateDevice"),
    ("d3d12_xs.dll", "D3D12XboxSetProcessDebugFlags"),
    ("XGameRuntime.dll", "XSystemGetAnalyticsInfo"),
    ("XGameRuntime.dll", "XGameEventWrite"),
    ("AcpHal.dll", "ApuCreateHeap"),
    ("AcpHal.dll", "ApuAlloc"),
    ("AcpHal.dll", "ApuFree"),
    ("AcpHal.dll", "ApuMapApuAddress"),
    ("AcpHal.dll", "ApuMapVirtualAddress"),
    # 2026-11-23: console entry now writes exactly the 0x80-byte prefix into a
    # local scratch and copies only what the guest buffer holds (fixes a 0xC0
    # stack overrun); BOOL(DWORD, PXMEM_WORKING_SET_STATISTICS) is public and
    # the struct is passed by pointer, so the call ABI is fixed.
    ("xmem.dll", "XMemGetWorkingSetStatistics"),
    # 2026-11-24 pass 5: XMemVirtualQuery was promoted too (0x40-byte write
    # bound, struct by pointer), and ApuHeapGetState is now HOSTED with its
    # exact public ABI -- HRESULT(ApuHeapState*, UINT32 flags) over a
    # caller-owned 0x14-byte buffer (five UINT32).
    ("xmem.dll", "XMemVirtualQuery"),
    ("AcpHal.dll", "ApuHeapGetState"),
    # 2026-11-24 pass 6 (pre-menu imports): the xapu decoder family is a real
    # host queue (observed packed blocks), GameInput.dll!#1 is a verified
    # ordinal resolver, and XNetworking is an instant local offline answer.
    ("xapu.dll", "XApuConnect"),
    ("xapu.dll", "XApuDisconnect"),
    ("xapu.dll", "XApuEnqueueCommand"),
    ("xapu.dll", "XApuDequeueResult"),
    ("xapu.dll", "XApuGetResultCount"),
    ("xapu.dll", "XApuGetUtilization"),
    ("GameInput.dll", "#1"),
    ("XGameRuntime.dll", "XNetworkingGetConnectivityHint"),
    ("XGameRuntime.dll", "XNetworkingRegisterConnectivityHintChanged"),
    ("XGameRuntime.dll", "XNetworkingUnregisterConnectivityHintChanged"),
}

# Entries that stay `abi: "source"` because their ABI is host-defined or
# guessed (not proven binary-exact).  HOSTED ones are what the gate stops at
# call time; REFUSED ones are safe (documented-HRESULT stub).
#
# After pass 5 no real entry is HOSTED/source: the three that were
# (XMemTransferMemory, XErrorReport, XPackageUnmount) are REFUSED.  The one
# remaining HOSTED/source record is the synthetic ABI-gate control, which the
# guest-loader fixtures import on purpose so the gate still has something to
# refuse.  No observed PE names it, so it can never be bound into a retail IAT.
REMAINING_SOURCE_HOSTED = {
    ("gdk-selftest.dll", "AbiGateProbe"),         # synthetic gate control, not an import
}

REMAINING_SOURCE_REFUSED = {
    # 2026-11-24 pass 5: these three were HOSTED/source and are now REFUSED,
    # because no exact public signature exists and a no-argument E_NOTIMPL stub
    # is safe for any arity.  The host diagnostics stay exported.
    ("xmem.dll", "XMemTransferMemory"),
    ("XGameRuntime.dll", "XErrorReport"),
    ("XGameRuntime.dll", "XPackageUnmount"),
    # 2026-11-23: the XGameEvent*/XGameTelemetry* wildcards are now REFUSED. The
    # old guessed (const char*, const char*) binding dereferenced argument
    # registers and faults when the first argument is not a string; a
    # no-argument E_NOTIMPL stub touches no register. Only XGameEventWrite has a
    # public signature and it keeps its own exact entry.
    ("XGameRuntime.dll", "XGameEvent*"),
    ("XGameRuntime.dll", "XGameTelemetry*"),
    ("xg_xs.dll", "XGCreateTextureComputer"),
    ("GameChat2.dll", "ChatManagerAddLocalUser"),
    ("GameChat2.dll", "ChatManagerAddRemoteUser"),
    ("GameChat2.dll", "ChatManagerCleanup"),
    ("GameChat2.dll", "ChatManagerFinishProcessingDataFrames"),
    ("GameChat2.dll", "ChatManagerGetChatUsers"),
    ("GameChat2.dll", "ChatManagerInitialize"),
    ("GameChat2.dll", "ChatManagerProcessIncomingPacket"),
    ("GameChat2.dll", "ChatManagerRemoveUser"),
    ("GameChat2.dll", "ChatManagerSetAudioEncodingBitrate"),
    ("GameChat2.dll", "ChatManagerStartProcessingDataFrames"),
    ("GameChat2.dll", "ChatUserGetIsLocal"),
    ("GameChat2.dll", "ChatUserGetRemoteUserMuted"),
    ("GameChat2.dll", "ChatUserSetMicrophoneMuted"),
    ("GameChat2.dll", "ChatUserSetRemoteUserMuted"),
}


def load_symbols() -> list[dict]:
    if not HOSTED.is_file():
        raise SystemExit("missing map: %s" % HOSTED)
    with HOSTED.open("r", encoding="utf-8") as fh:
        return [s for s in json.load(fh).get("symbols", [])
                if s.get("module") and s.get("symbol")]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="hosted.json ABI audit")
    parser.add_argument("--quiet", action="store_true",
                        help="print only the summary and any failures")
    args = parser.parse_args(argv)

    syms = load_symbols()
    exact = [s for s in syms if s.get("abi") == "exact"]
    source = [s for s in syms if s.get("abi") != "exact"]
    refused = [s for s in source if s.get("status") == "REFUSED"]
    blocked = [s for s in source if s.get("status") != "REFUSED"]

    print("ABI audit: %s" % HOSTED)
    print("  total symbols : %d" % len(syms))
    print("  abi=exact     : %d" % len(exact))
    print("  abi=source    : %d (%d REFUSED-safe, %d HOSTED gate-blocked)"
          % (len(source), len(refused), len(blocked)))
    print()

    if not args.quiet:
        print("Remaining abi=source entries (%d):" % len(source))
        for s in sorted(source, key=lambda r: (r["module"].lower(),
                                               r["symbol"].lower())):
            status = s.get("status", "HOSTED")
            tag = ("refused stub (safe)" if status == "REFUSED"
                   else "HOSTED -> ABI gate refuses at call")
            print("  %-18s %-42s %-8s %s"
                  % (s["module"], s["symbol"], status, tag))
        print()

    failures: list[str] = []

    by_key = {(s["module"], s["symbol"]): s for s in syms}
    for key in sorted(PROMOTED):
        rec = by_key.get(key)
        if rec is None:
            failures.append("promoted entry missing: %s!%s" % key)
        elif rec.get("abi") != "exact":
            failures.append("promoted entry is not exact: %s!%s (abi=%s)"
                            % (key[0], key[1], rec.get("abi")))
        elif rec.get("status") != "HOSTED":
            failures.append("promoted entry is not HOSTED: %s!%s (status=%s)"
                            % (key[0], key[1], rec.get("status")))

    actual_source = {(s["module"], s["symbol"]) for s in source}
    expected_source = REMAINING_SOURCE_HOSTED | REMAINING_SOURCE_REFUSED
    for key in sorted(actual_source - expected_source):
        failures.append("unexpected source ABI: %s!%s (re-audit and update the "
                        "checker if intended)" % key)
    for key in sorted(expected_source - actual_source):
        failures.append("expected source ABI no longer source: %s!%s"
                        % key)

    for s in source:
        key = (s["module"], s["symbol"])
        want_refused = key in REMAINING_SOURCE_REFUSED
        if want_refused and s.get("status") != "REFUSED":
            failures.append("%s!%s should be REFUSED" % key)
        if key in REMAINING_SOURCE_HOSTED and s.get("status") == "REFUSED":
            failures.append("%s!%s should be HOSTED (gate-blocked)" % key)

    if BIND_TABLES.is_file():
        try:
            sys.path.insert(0, str(TOOL / "tools"))
            import gen_tables  # noqa: E402
            if BIND_TABLES.read_text(encoding="utf-8") != gen_tables.build():
                failures.append("src/bind_tables.h is stale; run "
                                "tools/gen_tables.py")
        except Exception as exc:  # pragma: no cover - diagnostic only
            failures.append("could not verify bind_tables.h: %s" % exc)

    if failures:
        print("ABI audit: FAIL (%d)" % len(failures))
        for item in failures:
            print("  FAIL %s" % item)
        return 1
    print("ABI audit: PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
