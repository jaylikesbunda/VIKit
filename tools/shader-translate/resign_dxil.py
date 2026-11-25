"""Re-sign cached DXIL containers that were written with dxil.dll validation off.

Bulk warm-ups passed ``--skip-spirv-val``, which also made ``HlslCompiler`` add
``-Vd``.  ``-Vd`` skips dxil.dll, so the container keeps a **zero DXBC checksum**
and carries no validation signature.  Desktop D3D12 refuses such a blob at
``CreateComputeShader``/``CreateShader`` with

    Compute Shader is unsigned or a preview shader and experimental shader
    models are not enabled, or shader is otherwise corrupt

Measured on this cache: 3,736 of 7,984 ``.dxil`` files had the zero checksum,
i.e. the majority of bulk-translated coverage was not admissible at PSO
creation even though it parsed and validated structurally.

``IDxcValidator::Validate`` (dxil.dll, the same pass DXC runs without ``-Vd``)
returns a signed container with a correct checksum.  This tool rewrites the
cache entry in place through ``pso_cache.write_entry`` so the ``.meta`` sidecar
keeps its hashes and the ``logical_hlsl`` flag.

    python resign_dxil.py --cache <dir> [--jobs N] [--limit N] [--dry-run]

It never recompiles: the DXIL bitcode is unchanged, only the container's
checksum and signature are produced.  A container the validator refuses is
reported and left alone.
"""

import argparse
import ctypes as C
import json
import os
import sys
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path

import leonida_hlsl as h
import pso_cache

VALIDATOR_CLSID = "{8CA3E215-F728-4CF3-8CDD-88AF917587A1}"
VALIDATOR_IID = "{A6E82BD2-1FD7-4826-9811-2857E797F49A}"
UTILS_CLSID = "{6245D6AF-66E0-48FD-80B4-4D271796748C}"
UTILS_IID = "{4605C4CB-2019-492A-ADA4-65F20BB7D67F}"

CHECKSUM_OFFSET = 4
CHECKSUM_BYTES = 16


def needs_signing(data):
    """1 when the container's DXBC checksum field is all zero (unsigned)."""
    return len(data) >= CHECKSUM_OFFSET + CHECKSUM_BYTES and \
        data[:4] == b"DXBC" and \
        data[CHECKSUM_OFFSET:CHECKSUM_OFFSET + CHECKSUM_BYTES] == bytes(CHECKSUM_BYTES)


class Validator:
    """IDxcValidator over dxcompiler.dll, reusing the helpers in leonida_hlsl."""

    def __init__(self, dxc):
        self.dxc = dxc

    def sign(self, container):
        ptr = C.c_void_p
        out = C.POINTER(ptr)
        hr = C.c_long
        u32 = C.c_uint
        with ExitStack() as release:
            def keep(p):
                if p:
                    release.callback(h._vcall(p, 2, C.c_ulong), p)
                return p

            def create(clsid, iid):
                p = ptr()
                status = self.dxc.create(C.byref(h.GUID.of(clsid)), C.byref(h.GUID.of(iid)),
                                         C.byref(p))
                if status != 0 or not p:
                    raise ValueError(f"DXC object creation failed: {iid} "
                                     f"0x{status & 0xffffffff:08x}")
                return keep(p)

            utils = create(UTILS_CLSID, UTILS_IID)
            validator = create(VALIDATOR_CLSID, VALIDATOR_IID)
            blob = ptr()
            code = h._vcall(utils, 4, hr, ptr, u32, u32, out)(
                utils, C.cast(container, ptr), len(container), 0, C.byref(blob))
            if code != 0 or not blob:
                raise ValueError(f"CreateBlobFromPinned failed: 0x{code & 0xffffffff:08x}")
            keep(blob)
            signed = ptr()
            code = h._vcall(validator, 3, hr, ptr, u32, out)(
                validator, blob, 0, C.byref(signed))
            keep(signed)
            if code != 0 or not signed:
                raise ValueError(f"Validate failed: 0x{code & 0xffffffff:08x}")
            status = hr()
            h._vcall(signed, 3, hr, C.POINTER(hr))(signed, C.byref(status))
            if status.value:
                text = (h.Dxc._blob(signed, 5) or b"").decode("utf-8", "replace").strip()
                raise ValueError(text or f"validator status 0x{status.value & 0xffffffff:08x}")
            result = h.Dxc._blob(signed, 4)
            if not result:
                raise ValueError("validator returned no blob")
            return result


def meta_of(meta_path):
    """The .meta sidecar as a dict, or {} when it does not parse."""
    try:
        meta = pso_cache.unpack_meta(meta_path.read_bytes())
    except (OSError, ValueError, AttributeError):
        return {}
    return meta if isinstance(meta, dict) and "error" not in meta else {}


def sign_one(entry, cache, validator, dry_run):
    sha, path = entry
    try:
        data = path.read_bytes()
    except OSError as exc:
        return {"sha": sha, "status": "unreadable", "reason": str(exc)}
    if not needs_signing(data):
        return {"sha": sha, "status": "already-signed"}
    try:
        signed = validator.sign(data)
    except (OSError, ValueError) as exc:
        return {"sha": sha, "status": "refused", "reason": str(exc)}
    if not signed or needs_signing(signed):
        return {"sha": sha, "status": "refused", "reason": "validator left the checksum zero"}
    if len(signed) != len(data):
        return {"sha": sha, "status": "size-changed",
                "reason": f"{len(data)} -> {len(signed)} bytes"}
    if dry_run:
        return {"sha": sha, "status": "would-sign"}
    meta = meta_of(path.with_suffix(pso_cache.META_SUFFIX))
    profile = meta.get("profile")
    logical = bool(meta.get("logical_hlsl"))
    result = pso_cache.write_entry(cache, sha, signed, profile, replace=True,
                                   logical_hlsl=logical)
    if not result["written"]:
        return {"sha": sha, "status": "refused", "reason": result["reason"]}
    return {"sha": sha, "status": "signed", "bytes": len(signed), "profile": profile}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--cache", type=Path, required=True)
    parser.add_argument("--jobs", type=int, default=1)
    parser.add_argument("--limit", type=int, default=0, help="stop after N unsigned files")
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args(argv)

    files = sorted(args.cache.glob("*" + pso_cache.CACHE_SUFFIX))
    unsigned = []
    for path in files:
        try:
            with open(path, "rb") as f:
                head = f.read(CHECKSUM_OFFSET + CHECKSUM_BYTES)
        except OSError:
            continue
        if needs_signing(head):
            unsigned.append((path.stem, path))
    if args.limit:
        unsigned = unsigned[:args.limit]
    print(f"cache: {len(files)} container(s), {len(unsigned)} unsigned", flush=True)

    dxc = h.Dxc(os.environ.get("DXCOMPILER"))
    validator = Validator(dxc)

    counts = {}
    results = []
    if args.jobs > 1:
        with ThreadPoolExecutor(max_workers=args.jobs) as pool:
            futures = [pool.submit(sign_one, e, args.cache, validator, args.dry_run)
                       for e in unsigned]
            for future in futures:
                row = future.result()
                counts[row["status"]] = counts.get(row["status"], 0) + 1
                results.append(row)
    else:
        for index, entry in enumerate(unsigned):
            row = sign_one(entry, args.cache, validator, args.dry_run)
            counts[row["status"]] = counts.get(row["status"], 0) + 1
            results.append(row)
            if (index + 1) % 200 == 0:
                print(f"  {index + 1}/{len(unsigned)} {counts}", flush=True)

    print(json.dumps(counts, sort_keys=True))
    if args.report:
        args.report.write_text(json.dumps({"counts": counts, "records": results}, indent=1),
                               encoding="utf-8")
    refused = [r for r in results if r["status"] not in ("signed", "would-sign",
                                                         "already-signed")]
    for row in refused[:10]:
        print(f"  {row['status']}: {row['sha'][:16]} {row.get('reason', '')}", flush=True)
    return 0 if not refused else 1


if __name__ == "__main__":
    sys.exit(main())
