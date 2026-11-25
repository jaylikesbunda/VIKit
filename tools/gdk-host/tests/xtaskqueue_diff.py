#!/usr/bin/env python3
"""xtaskqueue_diff.py -- build and run the XTaskQueue/XAsync differential.

  python -B tests/xtaskqueue_diff.py [--runs N] [--mutations] [--out DIR]

1. builds the gdk-host side of tests/xtaskqueue_scenarios.cpp (all src/*.c
   except gdk_names.c, with GDKHOST_XTQ_NAMES=1)
2. builds the oracle side against the test-only libHttpClient Source/Task
   objects in extract/vice-parity/runtime-thunks/oracle/build (skipped,
   exit 0, when that checkout is absent -- the oracle is never vendored)
3. runs both N times and compares with xtaskqueue_compare.py, using
   xtaskqueue_explained.json for documented disagreements
4. --mutations: builds GDKHOST_XTQ_MUTATION=1..3 variants and requires the
   comparator to flag each of them
5. builds and runs the ABI layout check against the oracle's public headers

Outputs (receipts) go to --out (default
extract/vice-parity/runtime-thunks/diff).  No package binary is involved.
"""
import argparse
import glob
import json
import os
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)                                  # tools/gdk-host
REPO = os.path.dirname(os.path.dirname(ROOT))
RT = os.path.join(REPO, "extract", "vice-parity", "runtime-thunks")
ORACLE_BUILD = os.path.join(RT, "oracle", "build")
LH = os.path.join(RT, "oracle", "libHttpClient")


def run(cmd, **kw):
    r = subprocess.run(cmd, capture_output=True, text=True, **kw)
    if r.returncode != 0:
        sys.stdout.write(r.stdout + r.stderr)
        raise SystemExit("command failed: %s" % " ".join(cmd[:3]))
    return r


def build_devicex_modules(objdir):
    """Compile the devicex-proxy C++ modules that devicex_bridge.c calls.

    tests/build.ps1 compiles these unmodified into gdk-host; the differential
    must link the same objects or devicex_bridge.c's references are undefined.
    """
    proxy_root = os.path.join(os.path.dirname(ROOT), "devicex-proxy")
    texboot_native = os.path.join(os.path.dirname(ROOT), "texture-boot", "native")
    sources = [
        os.path.join(proxy_root, "src", "devicex_xdesc.cpp"),
        os.path.join(proxy_root, "src", "devicex_cpuup.cpp"),
        os.path.join(proxy_root, "src", "devicex_dxgi.cpp"),
        os.path.join(proxy_root, "src", "devicex_texboot.cpp"),
        os.path.join(proxy_root, "src", "devicex_logical.cpp"),
    ]
    native_model = os.path.join(texboot_native, "texboot_native.cpp")
    if os.path.isfile(native_model):
        sources.append(native_model)
    objs = []
    for src in sources:
        if not os.path.isfile(src):
            raise SystemExit("missing devicex module: %s" % src)
        obj = os.path.join(objdir, os.path.basename(src) + ".o")
        run(["g++", "-std=c++17", "-Wall", "-Wextra", "-O2",
             "-I", os.path.join(os.path.dirname(ROOT), "devicex-proxy", "include"),
             "-I", texboot_native, "-c", src, "-o", obj])
        objs.append(obj)
    return objs


def build_gdkhost(out_dir, exe, mutation=0):
    objdir = os.path.join(out_dir, "obj_m%d" % mutation)
    os.makedirs(objdir, exist_ok=True)
    objs = []
    # src/devicex_bridge.c compiles tools/devicex-proxy unmodified, so the
    # differential must use the same include path as tests/build.ps1.
    devicex_inc = os.path.join(os.path.dirname(ROOT), "devicex-proxy", "include")
    for src in sorted(glob.glob(os.path.join(ROOT, "src", "*.c"))):
        if os.path.basename(src) == "gdk_names.c":
            continue
        obj = os.path.join(objdir, os.path.basename(src) + ".o")
        run(["gcc", "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror",
             "-Wno-error=incompatible-pointer-types",
             "-I", os.path.join(ROOT, "include"), "-I", devicex_inc,
             # Keep the differential's devicex_proxy.c translation unit identical
             # to tests/build.ps1: the proxy's wrap struct carries the logical
             # fields under this macro, and src/devicex_logical_stub.c supplies
             # the fail-closed entry points.
             "-DDEVICEX_HAVE_LOGICAL=1",
             "-DGDKHOST_XTQ_NAMES=1",
             "-DGDKHOST_XTQ_MUTATION=%d" % mutation, "-c", src, "-o", obj])
        objs.append(obj)
    objs += build_devicex_modules(objdir)
    run(["g++", "-std=c++17", "-O1", "-Wall", "-DSC_GDKHOST", "-I", os.path.join(ROOT, "include"),
         os.path.join(HERE, "xtaskqueue_scenarios.cpp")] + objs +
        ["-ld3d12", "-ldxgi", "-lole32", "-lmincore", "-o", exe])
    return objs


def oracle_present():
    return all(os.path.isfile(os.path.join(ORACLE_BUILD, n + ".o"))
               for n in ("TaskQueue", "AsyncLib", "ThreadPool_win32", "WaitTimer_win32")) and \
        os.path.isdir(os.path.join(LH, "Include"))


def oracle_flags():
    return ["-I", os.path.join(ORACLE_BUILD, "shim"), "-I", os.path.join(LH, "Include"),
            "-I", os.path.join(LH, "Source", "Common")]


def build_oracle(exe):
    objs = [os.path.join(ORACLE_BUILD, n + ".o")
            for n in ("TaskQueue", "AsyncLib", "ThreadPool_win32", "WaitTimer_win32")]
    run(["g++", "-std=c++17", "-O1", "-Wall", "-DSC_ORACLE"] + oracle_flags() +
        [os.path.join(HERE, "xtaskqueue_scenarios.cpp")] + objs + ["-lole32", "-o", exe])


def run_trace(exe, out_txt):
    r = subprocess.run([exe], capture_output=True, text=True, timeout=300)
    with open(out_txt, "w", encoding="utf-8", newline="\n") as fh:
        fh.write(r.stdout)
    if r.returncode != 0:
        raise SystemExit("%s exited %d" % (exe, r.returncode))


def compare(oracle_txt, cand_txt, json_out, expect_diff=False):
    cmd = [sys.executable, "-B", os.path.join(HERE, "xtaskqueue_compare.py"), oracle_txt, cand_txt,
           "--explained", os.path.join(HERE, "xtaskqueue_explained.json"), "--json", json_out]
    if expect_diff:
        cmd.append("--expect-diff")
    r = subprocess.run(cmd, capture_output=True, text=True)
    with open(json_out.replace(".json", ".txt"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write(r.stdout)
    tail = [l for l in r.stdout.splitlines() if l.startswith(("scenarios=", "mutation control"))]
    return r.returncode, tail


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--runs", type=int, default=2)
    ap.add_argument("--mutations", action="store_true")
    ap.add_argument("--out", default=os.path.join(RT, "diff"))
    a = ap.parse_args(argv)
    os.makedirs(a.out, exist_ok=True)
    if not oracle_present():
        print("SKIP: oracle objects not found under %s" % ORACLE_BUILD)
        return 0
    summary = {"runs": [], "mutations": [], "layout": None}
    gexe = os.path.join(a.out, "scenarios_gdkhost.exe")
    oexe = os.path.join(a.out, "scenarios_oracle.exe")
    build_gdkhost(a.out, gexe)
    build_oracle(oexe)
    failures = 0
    for i in range(a.runs):
        ot = os.path.join(a.out, "oracle_run%d.txt" % i)
        gt = os.path.join(a.out, "gdkhost_run%d.txt" % i)
        run_trace(oexe, ot)
        run_trace(gexe, gt)
        code, tail = compare(ot, gt, os.path.join(a.out, "compare_run%d.json" % i))
        print("run %d: %s %s" % (i, "PASS" if code == 0 else "FAIL", " ".join(tail)))
        summary["runs"].append({"run": i, "pass": code == 0, "summary": tail})
        failures += code != 0
    if a.mutations:
        for m in (1, 2, 3):
            mexe = os.path.join(a.out, "scenarios_mut%d.exe" % m)
            build_gdkhost(a.out, mexe, m)
            mt = os.path.join(a.out, "gdkhost_mut%d.txt" % m)
            run_trace(mexe, mt)
            code, tail = compare(os.path.join(a.out, "oracle_run0.txt"), mt,
                                 os.path.join(a.out, "compare_mut%d.json" % m), expect_diff=True)
            print("mutation %d: %s %s" % (m, "CAUGHT" if code == 0 else "MISSED", " ".join(tail)))
            summary["mutations"].append({"mutation": m, "caught": code == 0, "summary": tail})
            failures += code != 0
    lexe = os.path.join(a.out, "layout_check.exe")
    run(["g++", "-std=c++17", "-O1", "-Wall"] + oracle_flags() +
        ["-I", os.path.join(ROOT, "include"), os.path.join(HERE, "xtaskqueue_layout_check.cpp"), "-o", lexe])
    lr = run([lexe])
    print(lr.stdout.strip())
    summary["layout"] = lr.stdout.strip().splitlines()
    with open(os.path.join(a.out, "summary.json"), "w", encoding="utf-8") as fh:
        json.dump(summary, fh, indent=1)
    print("RESULT: %s" % ("all differential checks passed" if failures == 0 else "%d failure(s)" % failures))
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
