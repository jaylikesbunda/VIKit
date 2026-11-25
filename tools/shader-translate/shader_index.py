"""Compact shader-hash index for the shipped gfx1013 containers.

    python shader_index.py build --archive <shaders.rpf> --programs <programs.tsv> \
        --out-dir <dir> [--limit N] [--stages vs,ps,...]
    python shader_index.py stats --index <dir>/shader-index.json
    python shader_index.py lookup --index <dir>/shader-index.json --hash <hex>
    python shader_index.py layout

The index is one record per **unique code span** (deduplicated by
``(stage, code_sha256)``), keyed by a 64-bit hash of the native code.  It is
written twice:

* ``shader-index.json`` -- human/audit form, one object per entry;
* ``shader-index.bin``  -- fixed-size packed records for a C consumer.

The binary is little-endian and has no pointers, no padding surprises and no
endian-dependent bitfields, so a C reader only needs the struct below.  The
JSON and the binary carry the same records in the same order.

## Binary layout

Header (32 bytes)::

    offset size field
    0      8    magic        "W64IDX01"
    8      4    version      1
    12     4    record_count
    16     4    record_size   80
    20     4    header_size   32
    24     4    flags         bit0 = records sorted by hash
    28     4    reserved      0

Record (80 bytes, repeated ``record_count`` times)::

    offset size field
    0      8    hash            u64  first 8 bytes of sha256(code), little-endian
    8      4    payload_offset  u32  archive byte offset of the representative container
    12     4    container_id    u32  0-based row index in programs.tsv (the container)
    16     4    unique_span_id  u32  stable ordinal over spans sorted by (stage, sha256)
    20     4    code_len        u32  native code bytes
    24     4    isg1_digest     u32  first 4 bytes of sha256(ISG1 part), 0 if absent
    28     4    osg1_digest     u32  first 4 bytes of sha256(OSG1 part), 0 if absent
    32     4    psv0_digest     u32  first 4 bytes of sha256(PSV0 part), 0 if absent
    36     4    native_count    u32  containers that share this span
    40     1    stage           u8   1=vs 2=ps 3=cs 4=gs 5=hs 6=ds 7=ms
    41     1    wave_class      u8   0=undetermined 1=wave32_safe 2=wave64_dependent 3=not_wave64
    42     1    flags           u8   bit0 ISG1, bit1 OSG1, bit2 PSV0, bit3 container_ok,
                                     bit4 walked to s_endpgm, bit5 64-bit mask use,
                                     bit6 wave64 entry
    43     1    reserved        0
    44     4    reserved2       0
    48     32   code_sha256     full sha256 of the native code

A C reader::

    #include <stdint.h>
    #pragma pack(push, 1)
    typedef struct {
        uint64_t hash;
        uint32_t payload_offset, container_id, unique_span_id, code_len;
        uint32_t isg1_digest, osg1_digest, psv0_digest, native_count;
        uint8_t  stage, wave_class, flags, reserved;
        uint32_t reserved2;
        uint8_t  code_sha256[32];
    } w64_index_record;             /* 80 bytes */
    typedef struct {
        char     magic[8];          /* "W64IDX01" */
        uint32_t version, record_count, record_size, header_size, flags, reserved;
    } w64_index_header;             /* 32 bytes */
    #pragma pack(pop)

This is a static index.  It records classification evidence; it is not a
translation, a DXIL module, a PSO or a Wave64 execution claim.
"""
from __future__ import annotations

import argparse
import csv
import hashlib
import json
import mmap
import struct
import sys
import time
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import wave_classify as wc  # noqa: E402

SCHEMA = "vice.shader-index/1"
MAGIC = b"W64IDX01"
VERSION = 1

HEADER = struct.Struct("<8sIIIIII")     # 32 bytes
RECORD = struct.Struct("<QIIIIIIIIIBBBB32s")   # 80 bytes

FLAG_ISG1 = 1 << 0
FLAG_OSG1 = 1 << 1
FLAG_PSV0 = 1 << 2
FLAG_CONTAINER_OK = 1 << 3
FLAG_WALKED = 1 << 4          # the walker reached s_endpgm (not a strict decode)
FLAG_HAS_64BIT = 1 << 5
FLAG_WAVE64_ENTRY = 1 << 6


def _part_digest(raw, parts, tag):
    """First 4 bytes of sha256(part bytes) as a u32, plus the element count."""
    span = parts.get(tag)
    if not span:
        return 0, 0
    start, length = span
    data = raw[start:start + length]
    digest = int.from_bytes(hashlib.sha256(data).digest()[:4], "little")
    elements = struct.unpack_from("<I", raw, start)[0] if length >= 4 else 0
    return digest, elements


def _code_hash(code):
    """64-bit lookup key: first 8 bytes of sha256(code), little-endian."""
    return int.from_bytes(hashlib.sha256(code).digest()[:8], "little")


def build(archive, programs, out_dir, *, stages=None, limit=0):
    """Build the index.  Returns the report dict (also written to disk)."""
    from translate import load_program
    from shader_audit import dxil_parts

    # Deduplicate spans, keep the first container row, count containers.
    unique = {}
    native_count = Counter()
    container_rows = {}
    with Path(programs).open(encoding="utf-8", newline="") as f:
        for index, row in enumerate(csv.DictReader(f, delimiter="\t")):
            stage = wc.stage_of(row.get("profile"))
            if stages and stage not in stages:
                continue
            native_count[(stage, row["code_sha256"])] += 1
            key = (stage, row["code_sha256"])
            if key not in unique:
                unique[key] = row
                container_rows[key] = index

    # Stable unique_span_id: ordinal over (stage, sha256).
    keys = sorted(unique)
    if limit:
        kept = []
        per_stage = Counter()
        for key in keys:
            if per_stage[key[0]] < limit:
                kept.append(key)
                per_stage[key[0]] += 1
        keys = kept
    span_id = {key: i for i, key in enumerate(keys)}

    started = time.time()
    t_load = 0.0
    t_class = 0.0
    entries = []
    errors = Counter()
    stage_counts = Counter()
    class_counts = Counter()

    with open(archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for key in keys:
            stage, sha = key
            row = unique[key]
            entry = {
                "hash": None, "stage": stage,
                "container_id": container_rows[key],
                "payload_offset": row["payload_offset"],
                "unique_span_id": span_id[key],
                "isg1": {"present": False, "digest": 0, "elements": 0},
                "osg1": {"present": False, "digest": 0, "elements": 0},
                "psv0": {"present": False, "digest": 0, "elements": 0},
                "wave_class": "undetermined",
                "code_sha256": sha,
                "code_len": 0,
                "native_count": native_count[key],
                "flags": 0,
            }
            t0 = time.perf_counter()
            try:
                profile, _fp, progs, raw = load_program(data, int(row["payload_offset"], 0), True)
                prog, _fssm = progs[int(row.get("variant_index") or 0)]
            except Exception as exc:
                errors[f"{stage}: {type(exc).__name__}"] += 1
                entries.append(entry)
                stage_counts[stage] += 1
                class_counts["undetermined"] += 1
                continue
            t_load += time.perf_counter() - t0
            code = prog.code
            entry["hash"] = _code_hash(code)
            entry["code_len"] = len(code)
            entry["flags"] |= FLAG_CONTAINER_OK
            try:
                _p, _kind, _xdat, parts = dxil_parts(raw)
                for tag, field, flag in ((b"ISG1", "isg1", FLAG_ISG1),
                                         (b"OSG1", "osg1", FLAG_OSG1),
                                         (b"PSV0", "psv0", FLAG_PSV0)):
                    digest, elements = _part_digest(raw, parts, tag)
                    if tag in parts:
                        entry[field] = {"present": True, "digest": digest,
                                        "elements": elements}
                        entry["flags"] |= flag
            except Exception as exc:
                errors[f"{stage}: parts {type(exc).__name__}"] += 1
            t0 = time.perf_counter()
            res = wc.classify_code(code, stage=stage, crosscheck=False)
            t_class += time.perf_counter() - t0
            entry["wave_class"] = res["wave_class"]
            entry["strong_rules"] = res["strong_rules"]
            entry["weak_rules"] = res["weak_rules"]
            entry["safe_rules"] = res["safe_rules"]
            entry["refusal_reasons"] = res["refusal_reasons"]
            entry["has_64bit_mask_use"] = res["has_64bit_mask_use"]
            entry["is_wave64_entry"] = res["is_wave64_entry"]
            entry["walked_instructions"] = res["walked_instructions"]
            entry["instruction_count"] = res["instruction_count"]
            if res["walk_stop"] is None:
                entry["flags"] |= FLAG_WALKED
            if res["has_64bit_mask_use"]:
                entry["flags"] |= FLAG_HAS_64BIT
            if res["is_wave64_entry"]:
                entry["flags"] |= FLAG_WAVE64_ENTRY
            entries.append(entry)
            stage_counts[stage] += 1
            class_counts[res["wave_class"]] += 1

    elapsed = time.time() - started
    # Collision check on the 64-bit key.
    hashes = Counter(e["hash"] for e in entries if e["hash"] is not None)
    collisions = sum(1 for h, n in hashes.items() if n > 1)

    out = Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    report = {
        "schema": SCHEMA,
        "kind": "static shader-hash index; not a translation or Wave64 execution claim",
        "archive": str(archive),
        "programs_tsv": str(programs),
        "stages": sorted({e["stage"] for e in entries}),
        "record_count": len(entries),
        "record_size": RECORD.size,
        "header_size": HEADER.size,
        "magic": MAGIC.decode("ascii"),
        "version": VERSION,
        "binary": str(out / "shader-index.bin"),
        "elapsed_seconds": round(elapsed, 2),
        "load_seconds": round(t_load, 2),
        "classify_seconds": round(t_class, 2),
        "spans_per_second": round(len(entries) / elapsed, 1) if elapsed else None,
        "stage_counts": dict(stage_counts),
        "class_counts": dict(class_counts),
        "hash_collisions": collisions,
        "container_errors": dict(errors),
        "stage_names": wc.STAGES,
        "wave_class_names": list(wc.WAVE_CLASSES),
        "entries": entries,
    }
    _write_binary(out / "shader-index.bin", entries)
    (out / "shader-index.json").write_text(json.dumps(report, indent=2) + "\n",
                                           encoding="utf-8")
    return report


def _write_binary(path, entries):
    # Sort by the 64-bit hash so a C loader can binary-search without a table.
    ordered = sorted(entries, key=lambda e: (e["hash"] or 0))
    records = bytearray()
    for e in ordered:
        sha = bytes.fromhex(e["code_sha256"])
        records += RECORD.pack(
            e["hash"] or 0,
            int(str(e["payload_offset"]), 0) & 0xFFFFFFFF,
            e["container_id"] & 0xFFFFFFFF,
            e["unique_span_id"] & 0xFFFFFFFF,
            e["code_len"] & 0xFFFFFFFF,
            e["isg1"]["digest"] & 0xFFFFFFFF,
            e["osg1"]["digest"] & 0xFFFFFFFF,
            e["psv0"]["digest"] & 0xFFFFFFFF,
            e["native_count"] & 0xFFFFFFFF,
            wc.STAGE_CODES.get(e["stage"], 0),
            wc.WAVE_CLASS_CODES.get(e["wave_class"], 0),
            e["flags"] & 0xFF,
            0,
            0,
            sha[:32].ljust(32, b"\0"),
        )
    header = HEADER.pack(MAGIC, VERSION, len(entries), RECORD.size,
                         HEADER.size, 1, 0)   # flags bit0: sorted by hash
    Path(path).write_bytes(header + bytes(records))


def read_binary(path):
    """Read the packed index back into dicts (used by tests and the CLI)."""
    blob = Path(path).read_bytes()
    magic, version, count, record_size, header_size, flags, reserved = \
        HEADER.unpack_from(blob, 0)
    if magic != MAGIC or version != VERSION or record_size != RECORD.size:
        raise ValueError("not a W64IDX01 index")
    out = []
    for i in range(count):
        (h, payload_offset, container_id, unique_span_id, code_len,
         isg1, osg1, psv0, native_count, stage, wave_class, rflags, _r,
         _r2, sha) = RECORD.unpack_from(blob, header_size + i * record_size)
        out.append({
            "hash": h, "stage": stage, "container_id": container_id,
            "payload_offset": payload_offset, "unique_span_id": unique_span_id,
            "code_len": code_len, "isg1_digest": isg1, "osg1_digest": osg1,
            "psv0_digest": psv0, "native_count": native_count,
            "wave_class": wave_class, "flags": rflags,
            "code_sha256": sha.hex(),
        })
    return out


def load_index(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


# ---------------------------------------------------------------- CLI
def cmd_build(a):
    report = build(a.archive, a.programs, a.out_dir,
                   stages=tuple(a.stages.split(",")) if a.stages else None,
                   limit=a.limit)
    print(json.dumps({
        "record_count": report["record_count"],
        "stage_counts": report["stage_counts"],
        "class_counts": report["class_counts"],
        "hash_collisions": report["hash_collisions"],
        "elapsed_seconds": report["elapsed_seconds"],
        "load_seconds": report["load_seconds"],
        "classify_seconds": report["classify_seconds"],
        "spans_per_second": report["spans_per_second"],
    }, indent=2))
    print(f"-> {Path(a.out_dir) / 'shader-index.json'}")
    print(f"-> {Path(a.out_dir) / 'shader-index.bin'}")


def cmd_stats(a):
    report = load_index(a.index)
    print(json.dumps({
        "record_count": report["record_count"],
        "stage_counts": report["stage_counts"],
        "class_counts": report["class_counts"],
        "hash_collisions": report["hash_collisions"],
        "elapsed_seconds": report["elapsed_seconds"],
        "spans_per_second": report["spans_per_second"],
    }, indent=2))


def cmd_lookup(a):
    report = load_index(a.index)
    want_hash = int(a.hash, 16) if a.hash else None
    want_sha = a.sha256.lower() if a.sha256 else None
    hits = [e for e in report["entries"]
            if (want_hash is not None and e["hash"] == want_hash)
            or (want_sha is not None and e["code_sha256"] == want_sha)]
    if not hits:
        raise SystemExit("no matching entry")
    for e in hits:
        print(json.dumps(e, indent=2))


def cmd_layout(_a):
    print(json.dumps({
        "magic": MAGIC.decode("ascii"), "version": VERSION,
        "header_size": HEADER.size, "record_size": RECORD.size,
        "header_format": HEADER.format, "record_format": RECORD.format,
    }, indent=2))


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    b = sub.add_parser("build")
    b.add_argument("--archive", required=True)
    b.add_argument("--programs", required=True)
    b.add_argument("--out-dir", required=True)
    b.add_argument("--stages", default=None)
    b.add_argument("--limit", type=int, default=0)
    b.set_defaults(func=cmd_build)
    s = sub.add_parser("stats")
    s.add_argument("--index", required=True)
    s.set_defaults(func=cmd_stats)
    lk = sub.add_parser("lookup")
    lk.add_argument("--index", required=True)
    lk.add_argument("--hash", default=None)
    lk.add_argument("--sha256", default=None)
    lk.set_defaults(func=cmd_lookup)
    ly = sub.add_parser("layout")
    ly.set_defaults(func=cmd_layout)
    a = ap.parse_args()
    a.func(a)


if __name__ == "__main__":
    main()
