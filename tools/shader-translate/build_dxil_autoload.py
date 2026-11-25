#!/usr/bin/env python3
"""Build a local, mmap-ready snapshot for dxil_cache_autoload.h."""

import argparse
import hashlib
import json
import mmap
import os
import struct
import zlib
import tempfile
import time
from collections import defaultdict
from pathlib import Path

import mesh_gs
import pso_cache
import translate
from live_shader_dumps import default_dirs, discover

MAGIC = b"DXXPACK1"
HEADER = struct.Struct("<8sIIQ")
ROW = struct.Struct("<QQII")  # proxy hash, DXIL file offset, DXIL size, proxy flags
PACK_NAME = "devicex-cache.pack"


def proxy_hash(data):
    # This is the basis used by devicex_shader_hash(), not the standard FNV
    # basis in pso_cache.py's on-disk container metadata.
    h = 1469598103934665603
    for b in data:
        h = ((h ^ b) * 1099511628211) & 0xFFFFFFFFFFFFFFFF
    return h


def build(cache, archive, programs, manifest=None, dumps=(), dump_dirs=()):
    started = time.perf_counter()
    snapshot = sorted(cache.glob("*.dxil"))
    available = {p.stem for p in snapshot}
    by_offset = defaultdict(set)
    for row in mesh_gs.read_tsv(programs):
        by_offset[int(row["payload_offset"], 16)].add((row["code_sha256"], row["profile"]))
    keys = {}
    source_errors = 0

    def record(key, identity):
        if key in keys and keys[key] != identity:
            keys[key] = None  # Never guess on a collision.
        else:
            keys[key] = identity

    with archive.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for offset, expected in sorted(by_offset.items()):
            if not any(sha in available for sha, _ in expected):
                continue
            try:
                profile, _, variants, raw = translate.load_program(data, offset, True)
                actual = {(hashlib.sha256(program.code).hexdigest(), profile): program.code
                          for program, _ in variants}
            except (ValueError, OSError, IndexError, struct.error) as exc:
                source_errors += 1
                if source_errors <= 5:
                    print(f"skipping source at {offset:#x}: {exc}", flush=True)
                continue
            if set(actual) != expected:
                source_errors += 1
                continue
            for identity, code in actual.items():
                if identity[0] in available:
                    record(proxy_hash(code), identity)
            # A complete container with multiple *different* native programs
            # cannot be mapped to one replacement without variant selection.
            if len(actual) == 1:
                record(proxy_hash(raw), next(iter(actual)))

    dump_keys = {}
    dump_skipped = defaultdict(int)
    strict = set(dumps)
    for path, raw in discover(dump_dirs, dumps):
        try:
            container_sha = hashlib.sha256(raw).hexdigest()
            if container_sha in available:
                parsed = pso_cache.parse_container(raw)
                meta = pso_cache.unpack_meta((cache / (container_sha + ".meta")).read_bytes())
                if (parsed["errors"] or parsed["program_kind"] != "llvm_bitcode"
                        or meta.get("container_md5") != pso_cache.md5_bytes(raw).hex()
                        or meta.get("container_size") != len(raw)
                        or meta.get("container_fnv1a64") != pso_cache.fnv1a64(raw)):
                    raise ValueError("invalid whole-container replacement metadata")
                identity = (container_sha, parsed["profile"])
            else:
                profile, _, _, variants = translate.xa.parse_container(raw)
                if len(variants) != 1:
                    raise ValueError("ambiguous native program")
                code = variants[0].code
                identity = (hashlib.sha256(code).hexdigest(), profile)
                if identity[0] not in available:
                    raise ValueError("no matching cached DXIL")
                record(proxy_hash(code), identity)
        except (ValueError, struct.error, OSError, zlib.error) as exc:
            # A dump written while the title was dying can be truncated, so the
            # scan must not stop on it: an explicitly named --dump is strict,
            # a directory scan records the reason and moves on.
            if path in strict:
                raise ValueError(f"{path}: {exc}") from exc
            dump_skipped[str(exc)] += 1
            continue
        key = proxy_hash(raw)
        record(key, identity)
        dump_keys[key] = path in strict or dump_keys.get(key, False)

    requested = {key for key in keys.values() if key is not None}
    blobs = {}
    manifest_rows = []
    with tempfile.NamedTemporaryFile(mode="w+b", dir=cache, prefix=PACK_NAME + ".",
                                     suffix=".tmp", delete=False) as f:
        tmp = Path(f.name)
        try:
            f.write(HEADER.pack(MAGIC, 1, 0, 0))
            for path in snapshot:
                try:
                    meta = pso_cache.unpack_meta(path.with_suffix(".meta").read_bytes())
                    if not meta:
                        continue
                    identity = (path.stem, meta.get("profile"))
                    if (identity not in requested or not meta.get("validated")
                            or meta.get("shape_stub") or meta.get("code_sha256") != path.stem):
                        continue
                    dxil = path.read_bytes()
                except OSError:
                    continue  # A live writer may not have finished the pair yet.
                parsed = pso_cache.parse_container(dxil)
                if (len(dxil) != meta["dxil_bytes"] or parsed["errors"]
                        or parsed["profile"] != identity[1]):
                    continue
                blobs[identity] = (f.tell(), len(dxil), int(meta["logical_hlsl"]))
                f.write(dxil)
            index_offset = f.tell()
            count = logical = copy_bytes = 0
            for key, identity in sorted(keys.items()):
                if identity not in blobs:
                    continue
                at, size, flags = blobs[identity]
                f.write(ROW.pack(key, at, size, flags))
                if manifest is not None:
                    manifest_rows.append(f"{key:016x}\t{identity[0]}\t{size}\t{flags}\n")
                count += 1
                logical += flags
                copy_bytes += size
            if not count:
                raise ValueError("no verified shader keys; existing pack not replaced")
            dump_indexed = 0
            for key, required in dump_keys.items():
                if keys.get(key) not in blobs:
                    if required:
                        raise ValueError(f"{key:016x}: cache entry failed validation or key collided")
                    dump_skipped["cache entry failed validation or key collided"] += 1
                else:
                    dump_indexed += 1
            f.seek(0)
            f.write(HEADER.pack(MAGIC, 1, count, index_offset))
            f.close()
            os.replace(tmp, cache / PACK_NAME)
        finally:
            f.close()
            tmp.unlink(missing_ok=True)
    if manifest is not None:
        manifest.write_text("".join(manifest_rows), encoding="ascii")
    return {
        "file": str(cache / PACK_NAME), "dxil_files_seen": len(snapshot),
        "dxil_blobs_packed": len(blobs), "rows": count, "logical_rows": logical,
        "source_errors": source_errors, "hash_collisions": sum(v is None for v in keys.values()),
        "dump_container_keys": dump_indexed, "dump_skipped": dict(dump_skipped),
        "proxy_copy_bytes": copy_bytes, "build_seconds": round(time.perf_counter() - started, 2),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path, required=True)
    parser.add_argument("--archive", type=Path, default=mesh_gs.DEFAULT_ARCHIVE)
    parser.add_argument("--programs", type=Path, default=mesh_gs.DEFAULT_PROGRAMS)
    parser.add_argument("--manifest", type=Path,
                        help="optional benchmark manifest: hash64, source SHA-256, byte size, flags")
    parser.add_argument("--dump", action="append", type=Path, default=[],
                        help="also index an explicit single-program Xbox XDAT dump (repeatable)")
    parser.add_argument("--dump-dir", type=Path, action="append",
                        help="scan recursively (default: devicex-dumps and cycle-*/psox)")
    args = parser.parse_args()
    directories = args.dump_dir if args.dump_dir is not None else default_dirs(mesh_gs.ROOT)
    print(json.dumps(build(args.cache, args.archive, args.programs, args.manifest,
                           args.dump, directories), indent=2))


if __name__ == "__main__":
    main()
