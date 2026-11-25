"""Raster gate: driver-valid graphics PSO + draw + readback for admitted pairs.

This is a *driver* gate, not a textured frame.  It re-runs the raster
admission census over every single-pair `ps+vs` group in
`graphics-pipelines.tsv`, then for each admitted pair records, per device:

  * PSO creation (CreateGraphicsPipelineState returned S_OK),
  * draw + readback (the render target was copied back after the draw),
  * the CPU reference image and its coverage count,
  * GPU vs reference byte equality,
  * how many readback texels differ from the clear colour (a coverage proxy
    that works even when the PS colour happens to equal the clear colour).

Admitted pairs are split by what their position export can do:

  * *covering*: the shipped VS exports pos0 with four components and the three
    drawn vertices rasterise a non-empty triangle.  The gate requires
    `coverage > 0`, `gpu_texels_differing_from_clear == coverage`, and byte
    equality with the CPU reference on every device.
  * *degenerate*: the shipped VS exports `pos0 = (0,0,0,0)` (a clear-style
    dummy), so coverage is zero and the readback is the clear colour.  The
    gate asserts exactly that; these are not counted as covering evidence.

Vertex input ABI: the preloaded VGPRs a VS reads are fed from the container's
ISG1 input signature (SV_VertexID / SV_InstanceID / vertex attributes).  A VS
that reads a preloaded VGPR the signature does not describe is refused by the
census, because its position export would depend on undefined registers.  The
gate passes the resolved ABI to the runner (`--no-input` / `--input-layout`).

Plus a positive control (the proven `VS_Clear`/`PS_Clear` pair, drawn with the
labelled *synthetic* POSITION binding, 4096/4096 covered texels) and negative
controls:

  N1 a truncated PS container must fail PSO creation,
  N2 a placeholder proof must be refused before any device work,
  N3 a mutated PS on the positive control must diverge from the native oracle,
  N4 a mutated PS on a zero-coverage group must leave the readback clear,
  N5 two degenerate groups with different PS programs must stay identical,
  N6 a covering group whose VS loses SV_VertexID must lose all coverage on the
     GPU while the reference keeps it (the coverage is the ABI, not luck).

Honesty limits, recorded in the receipt and enforced here:
  * Driver-valid PSO/draw/readback only; not a textured frame.
  * An XDAT fingerprint group is shipped pairing evidence, not title material
    linkage and not a pipeline cache hit.
  * The reference fill rule is the raster.py pixel-centre rule, not RDNA2's
    edge rule.
  * The modelled PS reads only its CBV, so shading is uniform: coverage is
    exercised by the texel count, not by a per-pixel colour.
  * The synthetic POSITION binding used by the positive control is not the
    shader's declared input signature; it is labelled as such.

Usage:
  python raster_gate.py --out <dir> [--archive shaders.rpf] [--build]
                        [--exe build/d3d12_raster.exe] [--dxc <dxc.exe>]
                        [--width 64] [--height 64] [--color ff0000ff]
                        [--devices rtx,warp]
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import struct
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]

DEFAULT_DXC = Path(r"C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\dxc.exe")
DEFAULT_POSITIVE = ("0x1b2392", "0x5176e02")   # shipped VS_Clear / PS_Clear

# Exit codes d3d12_raster.cpp uses, so a failure can be attributed.
EXIT_PSO = 12
EXIT_RESOURCE = 13
EXIT_PROOF = 14


def sha256_file(p: Path) -> str:
    h = hashlib.sha256()
    with p.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _raster_modules():
    sys.path.insert(0, str(HERE))
    sys.path.insert(0, str(HERE.parent / "shader-audit"))
    import raster
    import rdna2
    import translate as tr
    return raster, rdna2, tr


class Gate:
    def __init__(self, a):
        self.a = a
        self.out = Path(a.out)
        self.out.mkdir(parents=True, exist_ok=True)
        self.steps = []

    # -- process helpers ---------------------------------------------------
    def run(self, name: str, cmd, log_dir: Path, expect=None):
        log_dir.mkdir(parents=True, exist_ok=True)
        log = log_dir / (name.replace(" ", "_") + ".log")
        t0 = time.time()
        p = subprocess.run([str(c) for c in cmd], capture_output=True, text=True)
        text = (p.stdout or "") + (p.stderr or "")
        log.write_text(" ".join(str(c) for c in cmd) + "\n\n" + text, encoding="utf-8")
        rec = {"step": name, "cmd": [str(c) for c in cmd], "exit": p.returncode,
               "log": str(log), "seconds": round(time.time() - t0, 2),
               "ok": (p.returncode == expect) if expect is not None else p.returncode == 0}
        self.steps.append(rec)
        return rec, text

    def must(self, name, cmd, log_dir, expect=0):
        rec, text = self.run(name, cmd, log_dir, expect)
        if not rec["ok"]:
            tail = "\n".join(text.strip().splitlines()[-6:])
            raise SystemExit(f"gate: {name} failed (exit {rec['exit']}, want {expect})\n{tail}")
        return rec, text

    # -- stages ------------------------------------------------------------
    def build_pair(self, gdir: Path, vs_off: str, ps_off: str, abi=None):
        py = [sys.executable, "-B", str(HERE / "raster.py")]
        self.must("extract", py + ["extract", self.a.archive, vs_off, ps_off, str(gdir)], gdir)
        tr_cmd = py + ["translate", str(gdir)]
        if abi:
            tr_cmd += ["--abi", abi]
        self.must("translate", tr_cmd, gdir)
        self.must("verify", py + ["verify", str(gdir)], gdir)
        self.must("dxc-vs", [self.a.dxc, "-nologo", "-T", "vs_6_0", "-E", "main",
                             "-Fo", str(gdir / "vs.cso"), str(gdir / "vs.hlsl")], gdir)
        self.must("dxc-ps", [self.a.dxc, "-nologo", "-T", "ps_6_0", "-E", "main",
                             "-Fo", str(gdir / "ps.cso"), str(gdir / "ps.hlsl")], gdir)

    def reference(self, gdir: Path, out_name: str, color: str, cbv_color=None):
        py = [sys.executable, "-B", str(HERE / "raster.py"), "reference", str(gdir),
              "--width", str(self.a.width), "--height", str(self.a.height),
              "--color", color, "--out", str(gdir / out_name),
              "--receipt", str(gdir / (out_name + ".json"))]
        if cbv_color:
            py += ["--cbv-color", cbv_color]
        self.must("reference " + out_name, py, gdir)
        return json.loads((gdir / (out_name + ".json")).read_text(encoding="utf-8"))

    @staticmethod
    def input_args(gdir: Path):
        """The runner flags that reproduce the VS's declared input ABI."""
        p = gdir / "vs-abi.json"
        if not p.is_file():
            return [], None
        abi = json.loads(p.read_text(encoding="utf-8"))
        if abi.get("draw") in ("vertexid", "none"):
            return ["--no-input"], abi
        if abi.get("draw") == "layout":
            spec = ";".join(f"{el['semantic']}{el['index']}:{el['format']}:{el['offset']}"
                            for el in abi["input_layout"])
            return ["--input-layout", spec], abi
        return [], abi

    def draw(self, gdir: Path, out_name: str, color: str, cbv_color=None,
             device="rtx", ps_cso=None, vs_cso=None, cbv=None, vs_cbv=None,
             input_args=None):
        cmd = [self.a.exe, str(vs_cso or gdir / "vs.cso"), str(ps_cso or gdir / "ps.cso"),
               str(self.a.width), str(self.a.height), str(gdir / out_name),
               "--vs-proof", str(gdir / "vs-translation.json"),
               "--ps-proof", str(gdir / "ps-translation.json"),
               "--color", color]
        if cbv_color:
            cmd += ["--cbv-color", cbv_color]
        if cbv:
            cmd += ["--cbv", str(cbv[0]), str(cbv[1])]
        if vs_cbv:
            cmd += ["--vs-cbv", str(vs_cbv[0]), str(vs_cbv[1])]
        if input_args is None:
            input_args, _ = self.input_args(gdir)
        cmd += list(input_args)
        if device == "warp":
            cmd.append("--warp")
        rec, text = self.run(f"draw {out_name} {device}", cmd, gdir)
        adapter = ""
        for line in text.splitlines():
            if line.startswith("adapter: "):
                adapter = line[len("adapter: "):]
        return rec, adapter

    # -- comparisons -------------------------------------------------------
    @staticmethod
    def compare(ref: Path, gpu: Path, clear_bits):
        a = ref.read_bytes()
        b = gpu.read_bytes()
        n = min(len(a), len(b)) // 16
        diff_ref = 0
        diff_clear = 0
        for i in range(n):
            ra = struct.unpack_from("<4I", a, 16 * i)
            rb = struct.unpack_from("<4I", b, 16 * i)
            if ra != rb:
                diff_ref += 1
            if rb != tuple(clear_bits):
                diff_clear += 1
        return {"equal": a == b and len(a) == len(b),
                "texels": n,
                "texels_differing_from_reference": diff_ref,
                "gpu_texels_differing_from_clear": diff_clear,
                "reference_sha256": hashlib.sha256(a).hexdigest(),
                "gpu_sha256": hashlib.sha256(b).hexdigest()}


def mutate(hlsl: str, old: str, new: str) -> str:
    if old not in hlsl:
        raise SystemExit(f"mutant anchor not found: {old!r}")
    return hlsl.replace(old, new, 1)


# ---------------------------------------------------------------- the census
def pair_census(archive: str, pipelines_tsv: Path):
    """Admit shipped single-pair VS/PS groups under the current raster rules.

    A pair is admitted when both stages translate *and* the VS's position
    export is valid: target 12 with four components, fed from preloaded VGPRs
    the container's ISG1 signature describes.  Each admitted pair is
    classified by what its reference raster does: covering (non-zero pixel
    coverage) or degenerate (pos0 = 0,0,0,0).
    """
    raster, rdna2, tr = _raster_modules()
    import csv
    import mmap
    from collections import Counter

    rows = list(csv.DictReader(pipelines_tsv.open(encoding="utf-8", newline=""),
                               delimiter="\t"))
    counts = Counter()
    vs_refusals = Counter()
    ps_refusals = Counter()
    vs_blocker_ops = Counter()
    ps_blocker_ops = Counter()
    abi_counts = Counter()
    admitted = []
    with open(archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for row in rows:
            if row["stage_shape"] != "ps+vs":
                counts["extra_stage"] += 1
                continue
            if "," in row["vs_offsets"] or "," in row["ps_offsets"]:
                counts["ambiguous"] += 1
                continue
            counts["attempted"] += 1
            vs_off, ps_off = row["vs_offsets"], row["ps_offsets"]
            try:
                vprof, _vfp, vprogs, vraw = tr.load_program(data, int(vs_off, 16), True)
                if not vprof.startswith("vs_") or len(vprogs) != 1:
                    raise raster.Refused("stage or variant ambiguous")
                vcode = vprogs[0][0].code
                vmeta = raster.program_meta(vraw, vprof, vs_off, vcode, row["vs_name"])
                _vhlsl, _vinsts, vinputs, vexp, vabi = raster.translate_vs(vcode, vmeta)
                # The reference vertex run supplies both the coverage geometry
                # and the constant an interpolated attribute carries, so a pair
                # whose VS cannot run natively is not admitted either.
                vs_exp = raster._run_vs(vcode, list(raster.VERTS), vabi)
                varyings = raster.varying_table(vexp, vs_exp)
            except (raster.Refused, rdna2.Unsupported) as exc:
                key = (f"{exc.enc} 0x{exc.op:x}" if isinstance(exc, rdna2.Unsupported)
                       else str(exc))
                vs_refusals[key] += 1
                for op in raster.blocker_ops(vcode, "vs"):
                    vs_blocker_ops[op] += 1
                counts["vs_refused"] += 1
                continue
            counts["vs_admitted"] += 1
            try:
                pprof, _pfp, pprogs, praw = tr.load_program(data, int(ps_off, 16), True)
                if not pprof.startswith("ps_") or len(pprogs) != 1:
                    raise raster.Refused("stage or variant ambiguous")
                pcode = pprogs[0][0].code
                pmeta = raster.program_meta(praw, pprof, ps_off, pcode, row["ps_name"])
                raster.translate_ps(pcode, pmeta, varyings)
            except (raster.Refused, rdna2.Unsupported) as exc:
                key = (f"{exc.enc} 0x{exc.op:x}" if isinstance(exc, rdna2.Unsupported)
                       else str(exc))
                ps_refusals[key] += 1
                for op in raster.blocker_ops(pcode, "ps"):
                    ps_blocker_ops[op] += 1
                counts["ps_refused"] += 1
                continue
            clip = raster._clip_positions(vs_exp)
            coverage = len(raster._coverage(clip, 64, 64)) if clip else 0
            abi_counts[vabi["mode"]] += 1
            admitted.append({
                "kind": "covering" if coverage > 0 else "degenerate",
                "xdat_fingerprint": row["xdat_fingerprint"],
                "vs_offsets": vs_off, "ps_offsets": ps_off,
                "vs_name": row["vs_name"], "ps_name": row["ps_name"],
                "input_abi": vabi["mode"],
                "vs_export_targets": sorted(vexp),
                "ps_cbv": pmeta.get("cbv"),
                "model_coverage": coverage,
            })

    covering = [g for g in admitted if g["kind"] == "covering"]
    degenerate = [g for g in admitted if g["kind"] == "degenerate"]
    covering.sort(key=lambda g: (int(g["vs_offsets"], 16), int(g["ps_offsets"], 16)))
    degenerate.sort(key=lambda g: (int(g["vs_offsets"], 16), int(g["ps_offsets"], 16)))
    return {
        "method": ("translate_vs + translate_ps over every single-pair ps+vs group in "
                   "graphics-pipelines.tsv, with the ISG1 input ABI required"),
        "counts": dict(counts),
        "pairs_admitted": len(admitted),
        "covering": len(covering),
        "degenerate": len(degenerate),
        "input_abi": dict(abi_counts),
        "covering_pairs": covering,
        "degenerate_pairs": degenerate,
        "vs_first_refusals": [{"reason": r, "count": n}
                              for r, n in vs_refusals.most_common(12)],
        "ps_first_refusals": [{"reason": r, "count": n}
                              for r, n in ps_refusals.most_common(12)],
        # every blocker op, counted once per refused program that contains it,
        # so a rule's yield is not hidden behind another op that comes first
        "vs_blocker_ops": [{"op": r, "programs": n}
                           for r, n in vs_blocker_ops.most_common(24)],
        "ps_blocker_ops": [{"op": r, "programs": n}
                           for r, n in ps_blocker_ops.most_common(24)],
    }


def vs_breadth_scan(archive: str, pipelines_tsv: Path):
    """VS-only admission census: how many single-pair VS programs translate.

    A rule that only advances a first refusal admits no additional complete
    program, so this is counted separately from pair admission.
    """
    raster, rdna2, tr = _raster_modules()
    import csv
    import mmap
    from collections import Counter

    rows = list(csv.DictReader(pipelines_tsv.open(encoding="utf-8", newline=""),
                               delimiter="\t"))
    refused = Counter()
    abi_counts = Counter()
    admitted = []
    with_smem = {"admitted": 0, "refused": 0}
    attempted = 0
    with open(archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for row in rows:
            if row["stage_shape"] != "ps+vs" or "," in row["vs_offsets"]:
                continue
            attempted += 1
            off = row["vs_offsets"]
            has_smem = False
            try:
                profile, _fp, progs, raw = tr.load_program(data, int(off, 16), True)
                if not profile.startswith("vs_") or len(progs) != 1:
                    refused["stage or variant ambiguous"] += 1
                    continue
                code = progs[0][0].code
                try:
                    has_smem = any(i.name == "s_load_dwordx4" for i in rdna2.decode(code))
                except rdna2.Unsupported:
                    # the program does not decode; translate_vs names the opcode
                    has_smem = False
                meta = raster.program_meta(raw, profile, off, code, row["vs_name"])
                _hlsl, _insts, _inputs, _exp, abi = raster.translate_vs(code, meta)
            except (raster.Refused, rdna2.Unsupported) as exc:
                key = (f"{exc.enc} 0x{exc.op:x}" if isinstance(exc, rdna2.Unsupported)
                       else str(exc))
                refused[key] += 1
                if has_smem:
                    with_smem["refused"] += 1
            else:
                admitted.append(off)
                abi_counts[abi["mode"]] += 1
                if has_smem:
                    with_smem["admitted"] += 1
    return {
        "method": "translate_vs over every single-pair ps+vs group in graphics-pipelines.tsv",
        "attempted": attempted,
        "admitted": len(admitted),
        "admitted_offsets_sample": admitted[:8],
        "input_abi": dict(abi_counts),
        "first_refusals": [{"reason": r, "count": n} for r, n in refused.most_common(12)],
        "programs_using_s_load_dwordx4": with_smem,
        "note": ("a rule that only advances a first refusal admits no additional complete "
                 "program; the remaining blockers are listed above"),
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", required=True)
    ap.add_argument("--archive", default=None)
    ap.add_argument("--exe", default=str(HERE / "build" / "d3d12_raster.exe"))
    ap.add_argument("--dxc", default=str(DEFAULT_DXC))
    ap.add_argument("--width", type=int, default=64)
    ap.add_argument("--height", type=int, default=64)
    ap.add_argument("--color", default="ff0000ff",
                    help="clear colour for the admitted groups")
    ap.add_argument("--cbv-color", default="336699ff",
                    help="CBV colour for a group whose PS reads its CBV")
    ap.add_argument("--positive-color", default="000000ff",
                    help="clear colour for the positive control")
    ap.add_argument("--positive", nargs=2, default=list(DEFAULT_POSITIVE),
                    metavar=("VS_OFF", "PS_OFF"))
    ap.add_argument("--cbv", nargs=2, type=int, default=[21, 1],
                    metavar=("REG", "SPACE"),
                    help="PS CBV binding for the positive control")
    ap.add_argument("--vs-cbv", nargs=2, type=int, default=None, metavar=("REG", "SPACE"))
    ap.add_argument("--devices", default="rtx,warp")
    ap.add_argument("--max-covering", type=int, default=8,
                    help="how many covering pairs to gate")
    ap.add_argument("--max-degenerate", type=int, default=4,
                    help="how many degenerate pairs to gate")
    ap.add_argument("--vs-cbv-control", dest="vs_cbv_control", action="store_true",
                    default=True,
                    help="also run the authored VS vertex-visibility CBV control")
    ap.add_argument("--no-vs-cbv-control", dest="vs_cbv_control", action="store_false")
    ap.add_argument("--pipelines", default=str(ROOT / "extract" / "shader-translate"
                                               / "graphics-pipelines.tsv"))
    ap.add_argument("--no-vs-scan", dest="vs_scan", action="store_false", default=True,
                    help="skip the VS-only admission re-scan")
    ap.add_argument("--build", action="store_true",
                    help="rebuild d3d12_raster.exe with g++ before running")
    ap.add_argument("--gxx", default="g++")
    a = ap.parse_args()

    if a.archive is None:
        found = [p / "shaders.rpf" for p in ROOT.iterdir()
                 if p.is_dir() and (p / "shaders.rpf").is_file()]
        if not found:
            raise SystemExit("gate: no <title>/shaders.rpf found; pass --archive")
        a.archive = str(found[0])
    a.archive = str(Path(a.archive))
    a.exe = str(Path(a.exe))
    a.dxc = str(Path(a.dxc))
    if not Path(a.dxc).is_file():
        raise SystemExit(f"gate: dxc not found at {a.dxc}; pass --dxc (Windows SDK required)")
    gate = Gate(a)
    if a.build:
        gate.must("build d3d12_raster", [a.gxx, "-O2", "-std=c++17", "-o", a.exe,
                                         str(HERE / "d3d12_raster.cpp"),
                                         "-ld3d12", "-ldxgi", "-static"], Path(a.out))
    if not Path(a.exe).is_file():
        raise SystemExit(f"gate: {a.exe} missing; pass --build or --exe "
                         "(g++ -O2 -std=c++17 -o build/d3d12_raster.exe "
                         "d3d12_raster.cpp -ld3d12 -ldxgi -static)")
    devices = [d.strip() for d in a.devices.split(",") if d.strip()]

    receipt = {
        "gate": "raster-driver-v2",
        "scope": ("admitted single VS/PS XDAT groups: graphics PSO + draw + readback, "
                  "covering and degenerate split out"),
        "started": time.strftime("%Y-%m-%dT%H:%M:%S"),
        "archive": a.archive,
        "pipelines": a.pipelines,
        "pipelines_sha256": sha256_file(Path(a.pipelines)),
        "python": sys.executable,
        "dxc": a.dxc,
        "exe": a.exe,
        "exe_sha256": sha256_file(Path(a.exe)),
        "exe_mtime": time.strftime("%Y-%m-%dT%H:%M:%S",
                                   time.localtime(os.path.getmtime(a.exe))),
        "width": a.width, "height": a.height,
        "clear_color": a.color,
        "devices": devices,
        "census": {},
        "groups": [],
        "positive_control": {},
        "negative_controls": {},
        "limits": [
            "driver-valid PSO/draw/readback only; not a textured frame",
            "vertex inputs come from the container's ISG1 signature; the synthetic "
            "POSITION binding is used only by the labelled positive control",
            "degenerate pairs export pos0=(0,0,0,0) and are reported separately; they "
            "are not covering evidence",
            "XDAT grouping is shipped pairing evidence, not title material linkage",
            "no pipeline cache hit, no timing, no persistent cache is claimed",
            "reference fill rule is raster.py's pixel-centre rule, not RDNA2's edge rule",
            "the modelled PS reads only its CBV, so shading is uniform: coverage is "
            "exercised by the texel count, not by a per-pixel colour",
        ],
        "ok": False,
    }
    problems = []

    # ---- census ----------------------------------------------------------
    t0 = time.time()
    census = pair_census(a.archive, Path(a.pipelines))
    census["seconds"] = round(time.time() - t0, 1)
    receipt["census"] = census
    groups = census["covering_pairs"][:a.max_covering] + \
        census["degenerate_pairs"][:a.max_degenerate]
    print(f"census: {census['pairs_admitted']}/{census['counts'].get('attempted')} pairs"
          f" admitted ({census['covering']} covering, {census['degenerate']} degenerate);"
          f" gating {len(groups)}")
    if census["covering"] == 0:
        problems.append("census: no covering shipped VS/PS pair was admitted")

    # ---- admitted groups -------------------------------------------------
    for i, g in enumerate(groups):
        gdir = gate.out / f"group-{i}"
        gate.build_pair(gdir, g["vs_offsets"], g["ps_offsets"])
        input_args, abi = gate.input_args(gdir)
        ps_cbv_rec = g.get("ps_cbv")
        ps_cbv = (int(ps_cbv_rec["reg"]), int(ps_cbv_rec["space"])) if ps_cbv_rec else None
        cbv_color = a.cbv_color if ps_cbv else None
        ref = gate.reference(gdir, "expected.bin", a.color, cbv_color)
        rec = {
            "index": i, "kind": g["kind"],
            "xdat_fingerprint": g["xdat_fingerprint"],
            "vs_offsets": g["vs_offsets"], "ps_offsets": g["ps_offsets"],
            "vs_name": g["vs_name"], "ps_name": g["ps_name"],
            "input_abi": g["input_abi"],
            "input_abi_detail": {k: (abi or {}).get(k) for k in
                                 ("mode", "draw", "vertex_id", "instance_id",
                                  "input_layout", "vertex_stride", "preload")},
            "ps_cbv": ps_cbv_rec,
            "vs_export_pos0_bits": (ref["vs_clip_positions"] or [None])[0],
            "reference_coverage": ref["coverage"],
            "reference_texels": ref["texels"],
            "reference_ps_export_mrt0_bits": ref["ps_export_mrt0_bits"],
            "shaded_colour_differs_from_clear":
                list(ref["ps_export_mrt0_bits"]) != list(ref["clear_rgba_bits"]),
            "pso": {"created": False, "exit_by_device": {}, "adapters": {}},
            "devices": {},
        }
        alt = "00ff00ff" if a.color.lower() != "00ff00ff" else "0000ffff"
        alt_ref = gate.reference(gdir, f"expected-{alt}.bin", alt, cbv_color)
        for dev in devices:
            gpu = gdir / f"gpu-{dev}.bin"
            drec, adapter = gate.draw(gdir, gpu.name, a.color, cbv_color=cbv_color,
                                      device=dev, cbv=ps_cbv, input_args=input_args)
            created = drec["exit"] == 0
            rec["pso"]["created"] = rec["pso"]["created"] or created
            rec["pso"]["exit_by_device"][dev] = drec["exit"]
            rec["pso"]["adapters"][dev] = adapter
            cmp = gate.compare(gdir / "expected.bin", gpu, ref["clear_rgba_bits"])
            # second clear colour: the readback must follow it
            arec, _ = gate.draw(gdir, f"gpu-{dev}-{alt}.bin", alt, cbv_color=cbv_color,
                                device=dev, cbv=ps_cbv, input_args=input_args)
            alt_cmp = gate.compare(gdir / f"expected-{alt}.bin",
                                   gdir / f"gpu-{dev}-{alt}.bin", alt_ref["clear_rgba_bits"])
            rec["devices"][dev] = {
                "draw_exit": drec["exit"], "adapter": adapter,
                "readback_bytes": (gdir / gpu.name).stat().st_size if gpu.exists() else 0,
                **cmp,
                "alt_clear": {"color": alt, "draw_exit": arec["exit"], **alt_cmp},
            }
            if not created:
                problems.append(f"group-{i} {dev}: draw exit {drec['exit']}")
            elif not cmp["equal"]:
                problems.append(f"group-{i} {dev}: GPU != reference "
                                f"({cmp['texels_differing_from_reference']} texels)")
            elif not alt_cmp["equal"]:
                problems.append(f"group-{i} {dev}: alt-clear GPU != reference")
            if g["kind"] == "covering":
                if ref["coverage"] <= 0:
                    problems.append(f"group-{i}: covering pair has zero reference coverage")
                elif cmp["gpu_texels_differing_from_clear"] != ref["coverage"]:
                    problems.append(f"group-{i} {dev}: shaded texels "
                                    f"{cmp['gpu_texels_differing_from_clear']} != coverage "
                                    f"{ref['coverage']}")
            else:
                if ref["coverage"] != 0:
                    problems.append(f"group-{i}: degenerate pair has reference coverage "
                                    f"{ref['coverage']} != 0")
                if cmp["gpu_texels_differing_from_clear"] != 0:
                    problems.append(f"group-{i} {dev}: "
                                    f"{cmp['gpu_texels_differing_from_clear']} texels differ "
                                    "from clear (degenerate pair expected clear)")
        if g["kind"] == "covering" and not rec["shaded_colour_differs_from_clear"]:
            problems.append(f"group-{i}: the PS export equals the clear colour, so the "
                            "readback cannot show coverage; pick another --color")
        receipt["groups"].append(rec)

    # ---- positive control: the proven pair, real coverage ----------------
    pdir = gate.out / "positive"
    gate.build_pair(pdir, a.positive[0], a.positive[1], abi="synthetic")
    pref = gate.reference(pdir, "expected.bin", a.positive_color, a.cbv_color)
    pos = {
        "vs_offsets": a.positive[0], "ps_offsets": a.positive[1],
        "input_abi": "synthetic_position",
        "input_abi_note": ("the shipped VS_Clear reads v4..v6, which its ISG1 signature "
                           "does not describe; this control binds a labelled synthetic "
                           "POSITION stream so the PSO/draw/readback path has real coverage"),
        "clear_color": a.positive_color, "cbv_color": a.cbv_color,
        "reference_coverage": pref["coverage"],
        "reference_texels": pref["texels"],
        "pso": {"created": False, "exit_by_device": {}, "adapters": {}}, "devices": {},
    }
    for dev in devices:
        drec, adapter = gate.draw(pdir, f"gpu-{dev}.bin", a.positive_color,
                                  cbv_color=a.cbv_color, device=dev, cbv=a.cbv,
                                  vs_cbv=a.vs_cbv, input_args=[])
        pos["pso"]["created"] = pos["pso"]["created"] or drec["exit"] == 0
        pos["pso"]["exit_by_device"][dev] = drec["exit"]
        pos["pso"]["adapters"][dev] = adapter
        cmp = gate.compare(pdir / "expected.bin", pdir / f"gpu-{dev}.bin",
                           pref["clear_rgba_bits"])
        pos["devices"][dev] = {"draw_exit": drec["exit"], "adapter": adapter, **cmp}
        if drec["exit"] != 0:
            problems.append(f"positive {dev}: draw exit {drec['exit']}")
        elif not cmp["equal"]:
            problems.append(f"positive {dev}: GPU != reference "
                            f"({cmp['texels_differing_from_reference']} texels)")
        if pref["coverage"] != pref["texels"]:
            problems.append(f"positive: coverage {pref['coverage']} != {pref['texels']}")
        if cmp["gpu_texels_differing_from_clear"] != pref["coverage"]:
            problems.append(f"positive {dev}: shaded texels "
                            f"{cmp['gpu_texels_differing_from_clear']} != coverage "
                            f"{pref['coverage']}")
    pos["ok"] = all(not p.startswith("positive") for p in problems)
    receipt["positive_control"] = pos

    # ---- negative controls ----------------------------------------------
    neg = {}
    dev = devices[0]
    # N1: bad PSO (truncated pixel shader container)
    bad = pdir / "ps-bad.cso"
    bad.write_bytes((pdir / "ps.cso").read_bytes()[:64])
    nrec, _ = gate.draw(pdir, "gpu-bad-pso.bin", a.positive_color, cbv_color=a.cbv_color,
                        device=dev, ps_cso=bad, cbv=a.cbv, input_args=[])
    neg["bad_pso"] = {"exit": nrec["exit"], "expected_exit": EXIT_PSO,
                      "refused": nrec["exit"] == EXIT_PSO,
                      "detail": "truncated ps.cso: CreateGraphicsPipelineState must fail"}
    if nrec["exit"] != EXIT_PSO:
        problems.append(f"N1 bad PSO: exit {nrec['exit']} != {EXIT_PSO}")

    # N2: placeholder proof refused before device work
    ph = pdir / "placeholder-proof.json"
    ph.write_text(json.dumps({"gate": "strict-v1", "mode": "strict",
                              "hlsl": "#error LENIENT UNVERIFIED placeholder"}) + "\n",
                  encoding="utf-8")
    cmd = [a.exe, str(pdir / "vs.cso"), str(pdir / "ps.cso"), str(a.width), str(a.height),
           str(pdir / "gpu-placeholder.bin"), "--vs-proof", str(pdir / "vs-translation.json"),
           "--ps-proof", str(ph), "--color", a.positive_color]
    nrec, ntext = gate.run("draw placeholder-proof", cmd, pdir)
    neg["placeholder_proof"] = {"exit": nrec["exit"], "expected_exit": EXIT_PROOF,
                                "refused": nrec["exit"] == EXIT_PROOF,
                                "device_touched": "adapter:" in ntext,
                                "detail": "proof with LENIENT text must be refused (exit 14)"}
    if nrec["exit"] != EXIT_PROOF:
        problems.append(f"N2 placeholder proof: exit {nrec['exit']} != {EXIT_PROOF}")
    if "adapter:" in ntext:
        problems.append("N2 placeholder proof: device work happened before the refusal")

    # N3: mutated PS.  `raster.py reference` runs the native code, so it is the
    # oracle and does not move when the HLSL changes.  On the positive control
    # (real coverage) the GPU image must therefore diverge.
    mpos = pdir / "ps.hlsl"
    orig = mpos.read_text(encoding="utf-8")
    mpos.write_text(mutate(orig, "s0 = C0v[0].x;", "s0 = 0x3f800000u;"), encoding="utf-8")
    gate.must("dxc-ps mutant", [a.dxc, "-nologo", "-T", "ps_6_0", "-E", "main",
                                "-Fo", str(pdir / "ps-mut.cso"), str(mpos)], pdir)
    mrec, _ = gate.draw(pdir, "gpu-mut.bin", a.positive_color, cbv_color=a.cbv_color,
                        device=dev, ps_cso=pdir / "ps-mut.cso", cbv=a.cbv, input_args=[])
    mcmp = gate.compare(pdir / "expected.bin", pdir / "gpu-mut.bin",
                        pref["clear_rgba_bits"])
    mpos.write_text(orig, encoding="utf-8")   # restore
    neg["mutated_ps_positive"] = {
        "mutant": "s0 = C0v[0].x; -> s0 = 0x3f800000u; (PS red channel forced to 1.0)",
        "draw_exit": mrec["exit"],
        "gpu_diverges_from_native_reference": not mcmp["equal"],
        "texels_differing_from_reference": mcmp["texels_differing_from_reference"],
        "gpu_differs_from_unmutated_image":
            mcmp["gpu_sha256"] != sha256_file(pdir / f"gpu-{dev}.bin"),
        "detail": "the reference is the native oracle, so a mutated HLSL must diverge",
    }
    if mrec["exit"] != 0:
        problems.append(f"N3 mutated PS (positive): draw exit {mrec['exit']}")
    if mcmp["equal"]:
        problems.append("N3 mutated PS (positive): GPU still matched the native reference")
    if not neg["mutated_ps_positive"]["gpu_differs_from_unmutated_image"]:
        problems.append("N3 mutated PS (positive): image did not change")

    # N4: mutated PS on a zero-coverage group: the PS never runs, so the
    # readback must stay the clear colour.
    deg_idx = [g["index"] for g in receipt["groups"] if g["kind"] == "degenerate"]
    if deg_idx:
        gi = deg_idx[0]
        gdir = gate.out / f"group-{gi}"
        gps = gdir / "ps.hlsl"
        gorig = gps.read_text(encoding="utf-8")
        gps.write_text(mutate(gorig, "v2 = 0x3f000000u;", "v2 = 0x3e800000u;"),
                       encoding="utf-8")
        gate.must("dxc-ps mutant deg", [a.dxc, "-nologo", "-T", "ps_6_0", "-E", "main",
                                        "-Fo", str(gdir / "ps-mut.cso"), str(gps)], gdir)
        input_args, _ = gate.input_args(gdir)
        gdrec, _ = gate.draw(gdir, "gpu-mut.bin", a.color, device=dev,
                             ps_cso=gdir / "ps-mut.cso", input_args=input_args)
        gdcmp = gate.compare(gdir / "expected.bin", gdir / "gpu-mut.bin",
                             json.loads((gdir / "expected.bin.json").read_text(
                                 encoding="utf-8"))["clear_rgba_bits"])
        gps.write_text(gorig, encoding="utf-8")
        neg["mutated_ps_zero_coverage"] = {
            "group": gi,
            "mutant": "v2 = 0x3f000000u; -> v2 = 0x3e800000u; (PS 0.5 -> 0.25)",
            "draw_exit": gdrec["exit"],
            "gpu_still_equals_native_reference": gdcmp["equal"],
            "gpu_still_equals_clear": gdcmp["gpu_texels_differing_from_clear"] == 0,
            "note": "the PS never runs at zero coverage, so the readback cannot move",
        }
        if not neg["mutated_ps_zero_coverage"]["gpu_still_equals_clear"]:
            problems.append("N4 mutated PS (degenerate): GPU image is not the clear colour")
        if not neg["mutated_ps_zero_coverage"]["gpu_still_equals_native_reference"]:
            problems.append("N4 mutated PS (degenerate): GPU != native reference")
    else:
        neg["mutated_ps_zero_coverage"] = {"skipped": "no degenerate pair was gated"}

    # N5: two degenerate groups with different PS programs stay identical.
    if len(deg_idx) >= 2:
        ga, gb = gate.out / f"group-{deg_idx[0]}", gate.out / f"group-{deg_idx[1]}"
        differing = [(x, y) for x in deg_idx for y in deg_idx
                     if x < y and sha256_file(gate.out / f"group-{x}" / "ps.bin")
                     != sha256_file(gate.out / f"group-{y}" / "ps.bin")]
        if differing:
            x, y = differing[0]
            gx, gy = gate.out / f"group-{x}", gate.out / f"group-{y}"
            ra = (gx / "expected.bin").read_bytes()
            rb = (gy / "expected.bin").read_bytes()
            ga_gpu = (gx / f"gpu-{dev}.bin").read_bytes()
            gb_gpu = (gy / f"gpu-{dev}.bin").read_bytes()
            neg["degenerate_pair_equivalence"] = {
                "groups": [x, y],
                "ps_code_sha256_a": sha256_file(gx / "ps.bin"),
                "ps_code_sha256_b": sha256_file(gy / "ps.bin"),
                "ps_code_differs": True,
                "reference_images_identical": ra == rb,
                "gpu_images_equal": ga_gpu == gb_gpu,
                "note": ("the two groups ship different PS constants; at zero coverage "
                         "the difference exists in the program and reference export but "
                         "cannot appear in the raster"),
            }
            if not ra == rb:
                problems.append("N5 degenerate pairs: reference images differ")
            if ga_gpu != gb_gpu:
                problems.append("N5 degenerate pairs: GPU images differ")
        else:
            neg["degenerate_pair_equivalence"] = {
                "skipped": "the gated degenerate pairs share one PS program"}
    else:
        neg["degenerate_pair_equivalence"] = {"skipped": "fewer than two degenerate pairs"}

    # N6: break the covering pair's SV_VertexID: the GPU must lose all coverage
    # while the native reference keeps it, so the coverage is the ABI.
    cov_idx = [g["index"] for g in receipt["groups"] if g["kind"] == "covering"]
    if cov_idx:
        gi = cov_idx[0]
        gdir = gate.out / f"group-{gi}"
        vhlsl = gdir / "vs.hlsl"
        vorig = vhlsl.read_text(encoding="utf-8")
        anchor = next((ln.strip() for ln in vorig.splitlines()
                       if ln.strip().startswith("v") and "= inp.vid" in ln), None)
        if anchor is None:
            neg["broken_vertex_id"] = {"skipped": "no SV_VertexID assignment in the VS"}
        else:
            reg = anchor.split("=")[0].strip()
            vhlsl.write_text(mutate(vorig, anchor, f"{reg} = 0u;"), encoding="utf-8")
            gate.must("dxc-vs no-vid", [a.dxc, "-nologo", "-T", "vs_6_0", "-E", "main",
                                        "-Fo", str(gdir / "vs-novid.cso"), str(vhlsl)], gdir)
            vhlsl.write_text(vorig, encoding="utf-8")
            input_args, _ = gate.input_args(gdir)
            n6_cbv_rec = receipt["groups"][gi].get("ps_cbv")
            n6_cbv = ((int(n6_cbv_rec["reg"]), int(n6_cbv_rec["space"]))
                      if n6_cbv_rec else None)
            nvrec, _ = gate.draw(gdir, "gpu-novid.bin", a.color, device=dev,
                                 vs_cso=gdir / "vs-novid.cso", input_args=input_args,
                                 cbv=n6_cbv,
                                 cbv_color=(a.cbv_color if n6_cbv else None))
            clear_bits = json.loads((gdir / "expected.bin.json").read_text(
                encoding="utf-8"))["clear_rgba_bits"]
            blob = (gdir / "gpu-novid.bin").read_bytes() if (gdir / "gpu-novid.bin").exists() else b""
            shaded = sum(1 for i in range(len(blob) // 16)
                         if struct.unpack_from("<4I", blob, 16 * i) != tuple(clear_bits))
            neg["broken_vertex_id"] = {
                "group": gi,
                "mutant": f"{anchor} -> {reg} = 0u; (every vertex is the same vertex)",
                "draw_exit": nvrec["exit"],
                "reference_coverage": receipt["groups"][gi]["reference_coverage"],
                "gpu_texels_differing_from_clear": shaded,
                "gpu_lost_all_coverage": shaded == 0,
                "note": ("the reference keeps its coverage because it runs the shipped "
                         "code with the ISG1 preload; the GPU loses it because the HLSL "
                         "no longer reads SV_VertexID"),
            }
            if nvrec["exit"] != 0:
                problems.append(f"N6 broken vertex id: draw exit {nvrec['exit']}")
            if shaded != 0:
                problems.append("N6 broken vertex id: the GPU still covered texels")
            if receipt["groups"][gi]["reference_coverage"] <= 0:
                problems.append("N6 broken vertex id: the reference lost its coverage")
    else:
        neg["broken_vertex_id"] = {"skipped": "no covering pair was gated"}
    receipt["negative_controls"] = neg

    # ---- control: vertex-visibility CBV (the VS s_load_dwordx4 path) ------
    # An authored VS (not a shipped program) reads its position from a CBV that
    # is bound as a root descriptor table with VERTEX visibility.  All three
    # vertices export the same value, so coverage is zero; the point is that
    # the vertex-visible table creates a PSO, draws and reads back.
    if a.vs_cbv_control:
        import test_raster_vs_smem as fixture
        vdir = gate.out / "vs-cbv-control"
        vdir.mkdir(parents=True, exist_ok=True)
        code = fixture.build(with_param=True)
        (vdir / "vs.bin").write_bytes(code)
        (vdir / "vs.json").write_text(json.dumps({
            "payload_offset": "0x0", "name": "synthetic-vs-cbv", "profile": "vs_6_6",
            "code_sha256": hashlib.sha256(code).hexdigest(),
            "psv0_bindings": [], "cbv": {"reg": 3, "space": 1}}) + "\n", encoding="utf-8")
        import shutil as _sh
        src = None
        for g in receipt["groups"]:
            if g["kind"] == "degenerate" and not g["ps_cbv"]:
                src = gate.out / f"group-{g['index']}"
                break
        if src is None and receipt["groups"]:
            src = gate.out / f"group-{receipt['groups'][0]['index']}"
        for name in ("ps.bin", "ps.json"):
            _sh.copyfile(src / name, vdir / name)
        py = [sys.executable, "-B", str(HERE / "raster.py")]
        gate.must("vs-cbv translate", py + ["translate", str(vdir)], vdir)
        gate.must("vs-cbv verify", py + ["verify", str(vdir)], vdir)
        gate.must("vs-cbv dxc", [a.dxc, "-nologo", "-T", "vs_6_0", "-E", "main",
                                 "-Fo", str(vdir / "vs.cso"), str(vdir / "vs.hlsl")], vdir)
        gate.must("vs-cbv dxc ps", [a.dxc, "-nologo", "-T", "ps_6_0", "-E", "main",
                                    "-Fo", str(vdir / "ps.cso"), str(vdir / "ps.hlsl")], vdir)
        vc = {}
        input_args, vabi = gate.input_args(vdir)
        for dev2 in devices:
            vrec, adapter = gate.draw(vdir, f"gpu-{dev2}.bin", a.color, device=dev2,
                                      vs_cbv=[3, 1], input_args=input_args)
            blob = (vdir / f"gpu-{dev2}.bin").read_bytes()
            clear = [int(a.color[i:i + 2], 16) / 255.0 for i in (0, 2, 4, 6)]
            clear_bits = [struct.unpack("<I", struct.pack("<f", c))[0] for c in clear]
            n = len(blob) // 16
            diff = sum(1 for i in range(n)
                       if struct.unpack_from("<4I", blob, 16 * i) != tuple(clear_bits))
            vc[dev2] = {"draw_exit": vrec["exit"], "adapter": adapter,
                        "readback_bytes": len(blob), "texels": n,
                        "texels_differing_from_clear": diff}
            if vrec["exit"] != 0:
                problems.append(f"vs-cbv control {dev2}: draw exit {vrec['exit']}")
            if diff != 0:
                problems.append(f"vs-cbv control {dev2}: {diff} texels differ from clear "
                                "(all vertices export the same position)")
        receipt["vs_cbv_control"] = {
            "note": ("authored VS reads pos0 from a CBV bound with VERTEX visibility; "
                     "the PS is a shipped zero-coverage group's. Not a shipped program, "
                     "zero coverage."),
            "cbv_binding": "b3 space1 (vertex visibility)",
            "input_abi": (vabi or {}).get("mode"),
            "devices": vc,
        }

    # ---- control: the ISG1 vertex-attribute ABI (--input-layout) ----------
    # An authored VS (not a shipped program) reads pos0 from a vertex attribute
    # declared in ISG1 row 0.  The runner builds its input layout from the
    # translated spec and fills the vertex stream with the same words the
    # reference preloads, so the triangle must cover the target.
    if a.vs_cbv_control:
        import test_raster_isg1 as abi_fixture
        adir = gate.out / "attribute-abi-control"
        adir.mkdir(parents=True, exist_ok=True)
        code = abi_fixture.attribute_vs()
        (adir / "vs.bin").write_bytes(code)
        (adir / "vs.json").write_text(json.dumps({
            "payload_offset": "0x0", "name": "synthetic-vs-attribute", "profile": "vs_6_6",
            "code_sha256": hashlib.sha256(code).hexdigest(),
            "psv0_bindings": [], "isg1": abi_fixture.attribute_isg1()}) + "\n",
            encoding="utf-8")
        import shutil as _sh
        src = None
        for g in receipt["groups"]:
            if g["kind"] == "degenerate" and not g["ps_cbv"]:
                src = gate.out / f"group-{g['index']}"
                break
        if src is None and receipt["groups"]:
            src = gate.out / f"group-{receipt['groups'][0]['index']}"
        for name in ("ps.bin", "ps.json"):
            _sh.copyfile(src / name, adir / name)
        py = [sys.executable, "-B", str(HERE / "raster.py")]
        gate.must("attr translate", py + ["translate", str(adir)], adir)
        gate.must("attr verify", py + ["verify", str(adir)], adir)
        gate.must("attr dxc", [a.dxc, "-nologo", "-T", "vs_6_0", "-E", "main",
                               "-Fo", str(adir / "vs.cso"), str(adir / "vs.hlsl")], adir)
        gate.must("attr dxc ps", [a.dxc, "-nologo", "-T", "ps_6_0", "-E", "main",
                                  "-Fo", str(adir / "ps.cso"), str(adir / "ps.hlsl")], adir)
        aref = gate.reference(adir, "expected.bin", a.color)
        ac = {"reference_coverage": aref["coverage"], "reference_texels": aref["texels"],
              "devices": {}}
        input_args, aabi = gate.input_args(adir)
        ac["input_abi"] = (aabi or {}).get("mode")
        ac["input_layout"] = (aabi or {}).get("input_layout")
        for dev2 in devices:
            arrec, adapter = gate.draw(adir, f"gpu-{dev2}.bin", a.color, device=dev2,
                                       input_args=input_args)
            acmp = gate.compare(adir / "expected.bin", adir / f"gpu-{dev2}.bin",
                                aref["clear_rgba_bits"])
            ac["devices"][dev2] = {"draw_exit": arrec["exit"], "adapter": adapter, **acmp}
            if arrec["exit"] != 0:
                problems.append(f"attribute ABI control {dev2}: draw exit {arrec['exit']}")
            elif not acmp["equal"]:
                problems.append(f"attribute ABI control {dev2}: GPU != reference")
            if aref["coverage"] != aref["texels"]:
                problems.append(f"attribute ABI control: coverage {aref['coverage']} != "
                                f"{aref['texels']}")
            if acmp["gpu_texels_differing_from_clear"] != aref["coverage"]:
                problems.append(f"attribute ABI control {dev2}: shaded texels "
                                f"{acmp['gpu_texels_differing_from_clear']} != coverage "
                                f"{aref['coverage']}")
        receipt["attribute_abi_control"] = {
            "note": ("authored VS reads pos0 from a float3 vertex attribute declared in "
                     "ISG1 row 0; the PS is a shipped zero-coverage group's. Not a "
                     "shipped program."),
            "input_layout_spec": ";".join(
                f"{el['semantic']}{el['index']}:{el['format']}:{el['offset']}"
                for el in (aabi or {}).get("input_layout") or []),
            **ac,
        }

    if a.vs_scan and Path(a.pipelines).is_file():
        t0 = time.time()
        receipt["vs_breadth_scan"] = vs_breadth_scan(a.archive, Path(a.pipelines))
        receipt["vs_breadth_scan"]["seconds"] = round(time.time() - t0, 1)

    receipt["steps"] = gate.steps
    receipt["finished"] = time.strftime("%Y-%m-%dT%H:%M:%S")
    receipt["problems"] = problems
    receipt["ok"] = not problems
    rp = gate.out / "raster-gate.json"
    rp.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")

    c = receipt["census"]
    print(f"census: {c['pairs_admitted']} pairs admitted "
          f"({c['covering']} covering, {c['degenerate']} degenerate) of "
          f"{c['counts'].get('attempted')} attempted; "
          f"VS admitted {c['counts'].get('vs_admitted')}")
    for g in receipt["groups"]:
        cov = g["reference_coverage"]
        for d, v in g["devices"].items():
            print(f"  group-{g['index']} {g['kind']:10s} {d:4s} "
                  f"pso={'ok' if v['draw_exit'] == 0 else 'FAIL'}"
                  f" coverage={cov}/{g['reference_texels']}"
                  f" gpu==ref={v['equal']}"
                  f" shaded_texels={v['gpu_texels_differing_from_clear']}")
    p = receipt["positive_control"]
    for d, v in p["devices"].items():
        print(f"  positive {d:4s} coverage={p['reference_coverage']}/{p['reference_texels']}"
              f" gpu==ref={v['equal']} shaded_texels={v['gpu_texels_differing_from_clear']}")
    for k, v in receipt["negative_controls"].items():
        print(f"  control {k}: {json.dumps(v)[:150]}")
    if "vs_cbv_control" in receipt:
        for d, v in receipt["vs_cbv_control"]["devices"].items():
            print(f"  vs-cbv  {d:4s} draw_exit={v['draw_exit']}"
                  f" texels_differing_from_clear={v['texels_differing_from_clear']}")
    if "attribute_abi_control" in receipt:
        ac = receipt["attribute_abi_control"]
        for d, v in ac["devices"].items():
            print(f"  attr-abi {d:4s} pso={'ok' if v['draw_exit'] == 0 else 'FAIL'}"
                  f" coverage={ac['reference_coverage']}/{ac['reference_texels']}"
                  f" gpu==ref={v['equal']}"
                  f" shaded_texels={v['gpu_texels_differing_from_clear']}")
    if "vs_breadth_scan" in receipt:
        s = receipt["vs_breadth_scan"]
        print(f"  vs scan: {s['admitted']}/{s['attempted']} admitted;"
              f" s_load_dwordx4 programs {s['programs_using_s_load_dwordx4']}")
    print(f"receipt: {rp}")
    if problems:
        print("GATE FAILED:")
        for x in problems:
            print("  -", x)
        return 1
    print("GATE OK: driver-valid PSO + draw + readback on " + ",".join(devices))
    return 0


if __name__ == "__main__":
    sys.exit(main())
