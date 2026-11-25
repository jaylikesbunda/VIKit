"""Lift a single-program Xbox XDAT/XBCH dump to Logical-HLSL DXIL."""

import argparse
import json
import os
import zlib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import leonida_hlsl as h
from live_shader_dumps import default_dirs, discover


def native_program(raw):
    profile, _, _, programs = h.tr.xa.parse_container(raw)
    if len(programs) != 1 or profile not in ("vs_6_6", "ps_6_6", "cs_6_6", "ms_6_6"):
        raise ValueError("expected one native vs, ps, cs, or ms 6.6 program")
    return profile, programs[0]


def translate(raw, work, profile, program):
    start = program.xbch_offset + h.tr.xa.XBCH_HEADER.size
    fssm = zlib.decompress(raw[start:start + program.compressed_bytes])
    sha = h.sha256(program.code)
    name = profile + "_" + sha[:16]
    prepared = h.prepare_shader_source(profile, program.code, fssm, raw, work, name)
    root = prepared["root"]
    tools = h.build_tools(argparse.Namespace(dxc_opt="O0", jobs=1))
    if not tools["dxc"]:
        raise RuntimeError(tools["dxc_error"] or "dxcompiler.dll not found")
    if not tools["spirv_cross"]:
        raise RuntimeError("spirv-cross not found")
    env = dict(os.environ)
    if tools["spirv_tools"]:
        env["PATH"] = str(tools["spirv_tools"]) + os.pathsep + env.get("PATH", "")
    spv_dir = root / "spv"
    spv_dir.mkdir(exist_ok=True)
    result = h.leonida_translate(root / "s", spv_dir, env)
    spv = spv_dir / f"{name}.spv"
    if result["exit"] or not spv.is_file():
        raise RuntimeError(f"external-translator: {result['first_line']}")
    result = h.run([tools["spirv_cross"], str(spv), "--hlsl", "--shader-model", "66"])
    if result["exit"]:
        raise RuntimeError(f"SPIRV-Cross: {result['first_line']}")
    source = result["stdout"]
    ok, dxil, errors, compiled, _ = h.compile_hlsl(tools, source, profile, h.hlsl_entry(source))
    (root / "translated.hlsl").write_text(compiled, encoding="utf-8")
    if not ok:
        raise RuntimeError(f"DXC: {h.first_error(errors)}")
    return sha, profile, raw, dxil


def translate_one(item, work, cache):
    path, raw, profile, program = item
    sha = h.sha256(program.code)
    prior = h.pso_cache.load_entry(cache / (sha + ".dxil"))
    if prior["status"] == "hit" and prior["profile"] == profile:
        return {"path": str(path), "profile": profile, "sha": sha, "status": "cached"}
    try:
        _, _, _, dxil = translate(raw, work, profile, program)
        result = h.pso_cache.write_entry(cache, sha, dxil, profile, container=raw,
                                         replace=False, logical_hlsl=True)
        if not result["written"]:
            raise RuntimeError(result["reason"])
        return {"path": str(path), "profile": profile, "sha": sha,
                "status": "translated", "bytes": len(dxil)}
    except (OSError, ValueError, RuntimeError, IndexError) as exc:
        return {"path": str(path), "profile": profile, "sha": sha,
                "status": "failed", "reason": str(exc)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--cache", type=Path, required=True,
                        help="output DXIL directory; use a staging directory before admission")
    parser.add_argument("--dump-dir", type=Path, action="append",
                        help="scan a directory recursively (repeatable)")
    parser.add_argument("--jobs", type=int, default=1)
    parser.add_argument("--report", type=Path)
    parser.add_argument("dump", type=Path, nargs="*")
    args = parser.parse_args()
    directories = args.dump_dir or ([] if args.dump else default_dirs(h.ROOT))
    records, pending, seen = [], [], set()
    for path, raw in discover(directories, args.dump):
        try:
            profile, program = native_program(raw)
        except ValueError as exc:
            status = "not-shader" if str(exc) == "container lacks DXIL part" else "unsupported"
            records.append({"path": str(path), "status": status, "reason": str(exc)})
            continue
        identity = (profile, h.sha256(program.code))
        if identity in seen:
            records.append({"path": str(path), "status": "alias", "sha": identity[1]})
            continue
        seen.add(identity)
        pending.append((path, raw, profile, program))

    def run(item):
        return translate_one(item, args.work, args.cache)

    with ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
        for record in pool.map(run, pending):
            records.append(record)
            print(json.dumps(record), flush=True)
    counts = {status: sum(r["status"] == status for r in records)
              for status in sorted({r["status"] for r in records})}
    if args.report:
        args.report.write_text(json.dumps({"counts": counts, "records": records}, indent=2),
                               encoding="utf-8")
    print(json.dumps(counts), flush=True)
    return int(any(counts.get(s, 0) for s in ("failed", "unsupported")) or not records)


if __name__ == "__main__":
    raise SystemExit(main())
