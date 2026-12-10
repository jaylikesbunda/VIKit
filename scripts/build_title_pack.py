#!/usr/bin/env python3
"""Compile a source Title Pack's HLSL into a runtime pack with dxc.

The source tree contains only human-readable GPL-3.0-or-later HLSL, sidecars
and JSON metadata. The output tree is disposable build state and contains the
compiled `.dxil` files that are never committed.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

TARGETS = {
    "compute": "cs_6_6",
    "pixel": "ps_6_6",
    "vertex": "vs_6_6",
    "geometry": "gs_6_6",
    "mesh": "ms_6_6",
}

READS_CORNERS = "CommittedTriangleObjectPositions"
AT_6_10 = "6_10"


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def copy_metadata(src: Path, out: Path) -> None:
    for name in ("profile.json", "shader-rules.json", "pack.json",
                 "drawn-pipelines.txt", "early-pipelines.txt"):
        path = src / name
        if path.is_file():
            shutil.copy2(path, out / name)
    recipes = src / "pipeline-recipes"
    if not recipes.is_dir():
        raise SystemExit(f"missing pipeline-recipes/ in {src}")
    shutil.copytree(recipes, out / "pipeline-recipes")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("source", type=Path)
    ap.add_argument("output", type=Path)
    ap.add_argument("--dxc", type=Path, required=True)
    ap.add_argument("--require-count", type=int, default=0)
    ap.add_argument("--require-6-10-count", type=int, default=0)
    args = ap.parse_args()

    src = args.source.resolve()
    out = args.output.resolve()
    if not (src / "pack.json").is_file():
        raise SystemExit(f"{src} is not a source Title Pack (pack.json missing)")
    if not args.dxc.is_file():
        raise SystemExit(f"dxc not found: {args.dxc}")
    if out == src or src in out.parents:
        raise SystemExit("refusing to write compiled output inside the source pack")

    if out.exists():
        shutil.rmtree(out)
    (out / "shader-replace").mkdir(parents=True)
    copy_metadata(src, out)

    shaders = sorted((src / "shader-src").glob("*.hlsl"))
    failed: list[tuple[str, str]] = []
    compiled = 0
    compiled_6_10 = 0
    for shader in shaders:
        parts = shader.name.split(".")
        if len(parts) < 3 or parts[-2] not in TARGETS:
            failed.append((shader.name, "cannot infer shader stage from file name"))
            continue
        stage = parts[-2]
        target = TARGETS[stage]
        dest = out / "shader-replace" / f"{shader.name[:-5]}.dxil"
        cmd = [
            str(args.dxc),
            "-nologo",
            "-T", target,
            "-E", "main",
            "-HV", "2021",
            "-O3",
            "-Qstrip_reflect",
            "-I", str(src / "shader-src"),
            "-Fo", str(dest),
            str(shader),
        ]
        result = subprocess.run(cmd, capture_output=True, text=True)
        if result.returncode != 0:
            failed.append((shader.name, (result.stderr or result.stdout)[-2000:]))
        else:
            compiled += 1
        text = shader.read_text(encoding="utf-8", errors="replace")
        if READS_CORNERS in text:
            out_6_10 = out / "shader-replace" / AT_6_10
            out_6_10.mkdir(parents=True, exist_ok=True)
            dest_6_10 = out_6_10 / f"{shader.name[:-5]}.dxil"
            target_6_10 = target.replace("_6_6", "_6_10")
            cmd_6_10 = [
                str(args.dxc),
                "-nologo",
                "-T", target_6_10,
                "-E", "main",
                "-HV", "2021",
                "-O3",
                "-Qstrip_reflect",
                "-I", str(src / "shader-src"),
                "-Fo", str(dest_6_10),
                str(shader),
            ]
            result_6_10 = subprocess.run(cmd_6_10, capture_output=True, text=True)
            if result_6_10.returncode != 0:
                failed.append(
                    (
                        f"{AT_6_10}/{shader.name}",
                        (result_6_10.stderr or result_6_10.stdout)[-2000:],
                    )
                )
            else:
                compiled_6_10 += 1

    for sidecar in sorted((src / "shader-src").glob("*.*")):
        if sidecar.suffix.lower() in (".views", ".interface"):
            shutil.copy2(sidecar, out / "shader-replace" / sidecar.name)

    if failed:
        for name, error in failed:
            print(f"FAIL {name}\n{error}", file=sys.stderr)
        return 1
    if args.require_count and compiled != args.require_count:
        raise SystemExit(f"compiled {compiled} shaders, expected {args.require_count}")
    if args.require_6_10_count and compiled_6_10 != args.require_6_10_count:
        raise SystemExit(
            f"compiled {compiled_6_10} SM 6.10 shaders, expected {args.require_6_10_count}"
        )
    if compiled == 0:
        raise SystemExit("no shaders compiled")

    manifest = {
        "pack_version": json.loads((src / "pack.json").read_text(encoding="utf-8")).get("pack_version", "0.1.0"),
        "compiled_shaders": compiled,
        "compiled_6_10_shaders": compiled_6_10,
        "dxc_sha256": sha256(args.dxc),
        "files": [
            {"path": str(path.relative_to(out)).replace(os.sep, "/"), "sha256": sha256(path)}
            for path in sorted(out.rglob("*")) if path.is_file()
        ],
    }
    (out / "build-manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
    )
    print(f"compiled {compiled} shader(s) (+{compiled_6_10} SM 6.10) into {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
