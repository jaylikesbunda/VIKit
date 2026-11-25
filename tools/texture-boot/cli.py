"""Command line front-end for the pre-tiled Xbox texture boot path.

Subcommands
-----------
layouts  print the layout / swizzle-mode evidence table and every refusal
plan     sizing and placement for a descriptor (no payload needed)
detile   tiled payload -> PC-uploadable buffer + tight mips + DDS + report
verify   exact-footprint / coverage check of a payload against the model
bench    CPU throughput of the detile path (the GPU-path decision input)

Every command is read-only except for the explicit ``--outdir``.  Package
reads go through ``tools/detile`` (the same RDS5/ETPF parser that
``ttpf package`` uses) and never write into the package.
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import time

_HERE = os.path.dirname(os.path.abspath(__file__))
_TOOLS = os.path.dirname(_HERE)
sys.path.insert(0, _HERE)
sys.path.insert(0, os.path.join(_TOOLS, "detile"))
sys.path.insert(0, os.path.join(_TOOLS, "ttpf"))

import boot  # noqa: E402
from boot import Refused  # noqa: E402
from formats import FORMATS  # noqa: E402

DEFAULT_PACKAGE = r".\package"


def _emit(obj, path: str | None) -> None:
    text = json.dumps(obj, indent=2, sort_keys=False)
    if path:
        os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        with open(path, "w", encoding="utf-8") as f:
            f.write(text + "\n")
    print(text)


def _fail(exc: Refused) -> int:
    print(json.dumps({"ok": False, **exc.as_dict()}, indent=2))
    return 2


# ---------------------------------------------------------------------------
def cmd_layouts(args) -> int:
    out = {
        "pc_layouts": boot.PC_LAYOUT_NAMES,
        "xbox_layout_rule": "Layout = 0x100 | AddrSwizzleMode index "
                            "(extract/vice-parity/d3d12x-cleanroom/SPEC.md s4.2)",
        "implemented_modes": list(boot.SUPPORTED_MODES),
        "layout_table": {f"0x{k:03X}": {"mode": v[0], "evidence": v[1],
                                        "usable_in_strict": v[2]}
                         for k, v in boot.SPEC_LAYOUT_TABLE.items()},
        "upload_alignment": {"row_pitch": boot.UPLOAD_ROW_ALIGN,
                             "placement": boot.UPLOAD_PLACEMENT_ALIGN},
        "refusals": boot.REASONS,
        "formats": {name: {"block": [f.block_width, f.block_height],
                           "bytes_per_block": f.bytes_per_block,
                           "compressed": f.compressed, "dxgi": f.dxgi}
                    for name, f in sorted(FORMATS.items())},
    }
    _emit(out, args.json)
    return 0


def cmd_plan(args) -> int:
    try:
        computer = boot.texture_computer(
            None, args.width, args.height, mips=args.mips,
            array_size=args.array_size, mode=args.mode, layout=args.layout,
            payload_size=args.payload_size, tier=args.tier,
            format_name=args.format, dxgi=args.dxgi, ext_0x34=args.ext_0x34,
            dimension=args.dimension, sample_count=args.sample_count,
            exact=None if not args.allow_slack else False)
    except Refused as exc:
        return _fail(exc)
    out = {"ok": True, "footprint": computer.footprint(),
           "plan": computer.plan.as_dict(),
           "placed_footprints": [
               computer.placed_footprint(sr.level, sr.slice)
               for sr in computer.plan.subresources]}
    _emit(out, args.json)
    return 0


def _payload_from_package(args) -> tuple[bytes, dict]:
    import csv

    import texture as tx

    package = args.package or DEFAULT_PACKAGE
    if args.first_entry is not None:
        info = tx.texture_from_entries(package, args.shard, int(args.first_entry),
                                       int(args.end_entry), args.width, args.height)
    else:
        info = tx.texture_by_ordinal(package, args.shard, args.ordinal)
    data = tx.payload(info)
    meta = {"shard": args.shard,
            "ordinal": info["ordinal"] if info["ordinal"] is not None else args.ordinal,
            "width": info["width"], "height": info["height"],
            "words": info["words"],
            "dxgi": tx.format_from_descriptor(info)[0],
            "format": tx.format_from_descriptor(info)[1],
            "mode_from_descriptor": tx.mode_from_descriptor(int(info["words"][1], 16)),
            "layout_nibble": (int(info["words"][1], 16) >> 24) & 0xF,
            "records": [{"index": r["index"], "tag": r["tag"], "stored": r["stored"],
                         "decoded": r["decoded"]} for r in info["records"]]}
    if args.census and os.path.exists(args.census):
        key = f"{args.shard}#{meta['ordinal']}"
        with open(args.census, encoding="utf-8") as f:
            for row in csv.DictReader(f, delimiter="\t"):
                if f"{row.get('shard')}#{row.get('ordinal')}" != key:
                    continue
                meta["census"] = {k: row[k] for k in
                                  ("mode", "format", "layout_mips", "slices",
                                   "status", "readable_kind") if k in row}
                break
    return data, meta


def _shape(args, meta: dict) -> tuple[int | None, int | None]:
    """Mip count and array size: explicit, else the census row, else infer."""
    mips = args.mips
    array_size = args.array_size
    census = meta.get("census") or {}
    if mips is None and census.get("layout_mips"):
        mips = int(census["layout_mips"])
    if array_size is None and census.get("slices"):
        array_size = int(census["slices"])
    return mips, array_size


def cmd_detile(args) -> int:
    meta = {}
    if args.payload:
        with open(args.payload, "rb") as f:
            payload = f.read()
        stem = os.path.splitext(os.path.basename(args.payload))[0]
    else:
        payload, meta = _payload_from_package(args)
        stem = f"{os.path.basename(args.shard)}_{meta['ordinal']}"
    fmt_name = args.format or meta.get("format") or None
    mode = args.mode
    evidence = ""
    if mode is None and meta.get("mode_from_descriptor"):
        # The ETPF descriptor nibble is the detile track's verified evidence
        # for the storage mode; use it when the caller did not pass one.
        mode = meta["mode_from_descriptor"]
        evidence = "ETPF descriptor word 1 layout nibble (tools/detile)"
    mips, array_size = _shape(args, meta)
    try:
        bp = boot.plan(None, args.width or meta["width"], args.height or meta["height"],
                       mips=mips, array_size=array_size, mode=mode,
                       layout=args.layout, payload_size=len(payload),
                       tier=args.tier, format_name=fmt_name, dxgi=args.dxgi,
                       ext_0x34=args.ext_0x34,
                       exact=False if args.allow_slack else None)
        result = boot.detile(bp, payload)
    except Refused as exc:
        return _fail(exc)
    if evidence:
        bp.evidence = bp.evidence + f"; {evidence}"
    report = {"ok": True, "source": meta or {"payload": args.payload},
              "plan": bp.as_dict(), "coverage": result.report}
    written = []
    if args.outdir:
        os.makedirs(args.outdir, exist_ok=True)
        upload = os.path.join(args.outdir, f"{stem}.upload.bin")
        with open(upload, "wb") as f:
            f.write(result.upload)
        written.append(upload)
        for (slice_index, level), data in sorted(result.tight.items()):
            path = os.path.join(args.outdir, f"{stem}.L{level}.S{slice_index}.linear.bin")
            with open(path, "wb") as f:
                f.write(data)
            written.append(path)
        if args.dds:
            try:
                dds = boot.dds_bytes(bp, result)
            except Refused as exc:
                report["dds_refused"] = exc.as_dict()
            else:
                path = os.path.join(args.outdir, f"{stem}.dds")
                with open(path, "wb") as f:
                    f.write(dds)
                written.append(path)
        report["written"] = written
        report_path = os.path.join(args.outdir, f"{stem}.boot.json")
        with open(report_path, "w", encoding="utf-8") as f:
            json.dump(report, f, indent=2)
        written.append(report_path)
    _emit(report, None if not args.json else args.json)
    return 0


def cmd_verify(args) -> int:
    meta = {}
    if args.payload:
        with open(args.payload, "rb") as f:
            payload = f.read()
    else:
        payload, meta = _payload_from_package(args)
    fmt_name = args.format or meta.get("format") or None
    mode = args.mode or meta.get("mode_from_descriptor")
    mips, array_size = _shape(args, meta)
    try:
        bp = boot.plan(None, args.width or meta["width"], args.height or meta["height"],
                       mips=mips, array_size=array_size, mode=mode,
                       layout=args.layout, payload_size=len(payload),
                       tier=args.tier, format_name=fmt_name, dxgi=args.dxgi,
                       exact=False if args.allow_slack else None)
        report = boot.verify(bp, payload)
    except Refused as exc:
        return _fail(exc)
    _emit({"ok": report["ok"], "source": meta or {"payload": args.payload},
           "plan": bp.as_dict(), "coverage": report}, args.json)
    return 0 if report["ok"] else 1


def cmd_record(args) -> int:
    """Plan from a devicex-proxy ``devicex_layout_record`` (JSON)."""
    with open(args.record, encoding="utf-8") as f:
        record = json.load(f)
    if isinstance(record, list):
        record = record[0] if record else {}
    if "record" in record:            # tolerate {"record": {...}}
        record = record["record"]
    try:
        bp = boot.plan_from_devicex_record(
            record, payload_size=args.payload_size, mode=args.mode,
            tier=args.tier, format_name=args.format,
            exact=False if args.allow_slack else None)
    except Refused as exc:
        return _fail(exc)
    _emit({"ok": True, "record": record, "plan": bp.as_dict()}, args.json)
    return 0


def cmd_sweep(args) -> int:
    """Run the boot path over a detile census (read-only), tally the outcomes."""
    import collections
    import csv

    import texture as tx

    package = args.package or DEFAULT_PACKAGE
    rows = []
    with open(args.census, encoding="utf-8") as f:
        for row in csv.DictReader(f, delimiter="\t"):
            rows.append(row)
    if args.stride and args.stride > 1:
        rows = rows[::args.stride]
    if args.limit:
        rows = rows[:args.limit]
    outcomes = collections.Counter()
    reasons = collections.Counter()
    by_format = collections.Counter()
    by_mode = collections.Counter()
    examples = {}
    detail = []
    for row in rows:
        key = f"{row['shard']}#{row['ordinal']}"
        fmt = args.format or row.get("format") or ""
        mode = args.mode or row.get("mode") or ""
        mips = int(row["layout_mips"]) if row.get("layout_mips") else None
        slices = int(row["slices"]) if row.get("slices") else None
        try:
            info = tx.texture_from_entries(
                package, row["shard"], int(row["first_entry"]),
                int(row["end_entry"]), int(row["width"]), int(row["height"]),
                [row.get("desc0", ""), row.get("desc1", ""),
                 row.get("desc2", ""), row.get("desc3", "")])
            payload = tx.payload(info)
            bp = boot.plan(None, int(row["width"]), int(row["height"]), mips=mips,
                           array_size=slices, mode=mode or None,
                           payload_size=len(payload), format_name=fmt or None,
                           exact=False if args.allow_slack else None)
            report = boot.verify(bp, payload)
        except boot.Refused as exc:
            outcomes["refused"] += 1
            reasons[exc.reason] += 1
            examples.setdefault(exc.reason, {"key": key, "message": str(exc)})
            continue
        except Exception as exc:                     # unreadable record range
            outcomes["unreadable"] += 1
            reasons[f"{type(exc).__name__}"] += 1
            examples.setdefault(type(exc).__name__, {"key": key, "message": str(exc)})
            continue
        outcomes["ok" if report["ok"] else "coverage_failed"] += 1
        by_format[bp.format] += 1
        by_mode[bp.mode] += 1
        if args.list:
            detail.append({"key": key, "format": bp.format, "mode": bp.mode,
                           "surface_size": bp.surface_size,
                           "upload_size": bp.upload_size,
                           "padding_bytes": report["padding_bytes"],
                           "mips": bp.mips, "array_size": bp.array_size})
    out = {"ok": True, "census": args.census, "textures": len(rows),
           "outcomes": dict(outcomes), "refusals": dict(reasons),
           "by_format": dict(sorted(by_format.items())),
           "by_mode": dict(sorted(by_mode.items())),
           "examples": examples}
    if args.list:
        out["detail"] = detail
    _emit(out, args.json)
    return 0 if not reasons else 1


def cmd_bench(args) -> int:
    try:
        bp = boot.plan(None, args.width, args.height, mode=args.mode or "SW_4K_S",
                       format_name=args.format or "BC7", mips=args.mips)
    except Refused as exc:
        return _fail(exc)
    payload, _ = boot.synthetic_payload(bp)
    best = None
    for _ in range(max(1, args.repeat)):
        start = time.perf_counter()
        boot.detile(bp, payload)
        elapsed = time.perf_counter() - start
        best = elapsed if best is None else min(best, elapsed)
    mib = bp.surface_size / (1024 * 1024)
    _emit({"ok": True, "format": bp.format, "mode": bp.mode,
           "size": [bp.width, bp.height], "mips": bp.mips,
           "surface_bytes": bp.surface_size, "upload_bytes": bp.upload_size,
           "seconds": round(best, 6), "MiB_per_s": round(mib / best, 2),
           "elements_per_s": int(bp.surface_size / bp.element_bytes / best)},
          args.json)
    return 0


# ---------------------------------------------------------------------------
def _add_common(p, with_payload: bool) -> None:
    if with_payload:
        p.add_argument("--payload", help="raw pre-tiled payload file")
        p.add_argument("--package", default=DEFAULT_PACKAGE,
                       help="read-only package root (default: %(default)s)")
        p.add_argument("--shard", help="package-relative shard path, e.g. "
                                       "data/ttdb/graphics/ttdb_graphics.ttpf")
        p.add_argument("--ordinal", type=int, help="ETPF texture ordinal")
        p.add_argument("--first-entry", type=int, help="RDS5 record range start")
        p.add_argument("--end-entry", type=int, help="RDS5 record range end")
        p.add_argument("--census", help="tools/detile census TSV; supplies "
                                        "layout_mips/slices when --mips is omitted")
    p.add_argument("--format", help="format name from tools/detile/formats.py")
    p.add_argument("--dxgi", type=int, help="DXGI code instead of --format")
    p.add_argument("--width", type=int, default=0)
    p.add_argument("--height", type=int, default=0)
    p.add_argument("--mips", type=int, help="mip count (default: full chain)")
    p.add_argument("--array-size", type=int, default=None,
                   help="array slice count (default: 1, or inferred from the "
                        "byte count when it is an exact multiple)")
    p.add_argument("--mode", help="swizzle mode: " + ", ".join(boot.SUPPORTED_MODES))
    p.add_argument("--layout", type=lambda s: int(s, 0),
                   help="Xbox Layout code (0x100|index) or PC layout 0..3")
    p.add_argument("--tier", choices=("strict", "probe"), default="strict")
    p.add_argument("--ext-0x34", type=lambda s: int(s, 0), default=0,
                   help="Xbox-only D3D12_RESOURCE_DESC +0x34 word")
    p.add_argument("--allow-slack", action="store_true",
                   help="accept a payload larger than the modelled surface")
    p.add_argument("--json", help="write the JSON result here as well")


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("layouts", help="layout/mode evidence table and refusals")
    p.add_argument("--json")
    p.set_defaults(func=cmd_layouts)

    p = sub.add_parser("plan", help="sizing and placement for a descriptor")
    _add_common(p, with_payload=False)
    p.add_argument("--payload-size", type=int, help="stored byte count")
    p.add_argument("--dimension", type=int, default=3,
                   help="D3D12_RESOURCE_DIMENSION (3 = TEXTURE2D)")
    p.add_argument("--sample-count", type=int, default=1)
    p.set_defaults(func=cmd_plan)

    p = sub.add_parser("detile", help="tiled payload -> PC-uploadable buffer")
    _add_common(p, with_payload=True)
    p.add_argument("--outdir", help="directory for .upload.bin/.linear.bin/.dds/.json")
    p.add_argument("--dds", action="store_true", help="also write a DDS")
    p.set_defaults(func=cmd_detile)

    p = sub.add_parser("verify", help="exact-footprint/coverage check")
    _add_common(p, with_payload=True)
    p.set_defaults(func=cmd_verify)

    p = sub.add_parser("bench", help="CPU throughput of the detile path")
    _add_common(p, with_payload=False)
    p.add_argument("--repeat", type=int, default=3)
    p.set_defaults(func=cmd_bench)

    p = sub.add_parser("sweep", help="run the boot path over a detile census")
    p.add_argument("--census", required=True, help="tools/detile census TSV")
    p.add_argument("--package", default=DEFAULT_PACKAGE)
    p.add_argument("--limit", type=int, help="only the first N census rows")
    p.add_argument("--stride", type=int, help="take every Nth census row")
    p.add_argument("--format", help="override the census format")
    p.add_argument("--mode", help="override the census mode")
    p.add_argument("--allow-slack", action="store_true")
    p.add_argument("--list", action="store_true", help="include per-texture rows")
    p.add_argument("--json")
    p.set_defaults(func=cmd_sweep)

    p = sub.add_parser("record", help="plan from a devicex-proxy layout record (JSON)")
    p.add_argument("--record", required=True,
                   help="JSON of devicex_layout_record fields")
    p.add_argument("--payload-size", type=int,
                   help="allocation size the proxy saw for the resource")
    p.add_argument("--format", help="override the record's DXGI code with a name")
    p.add_argument("--mode", help="swizzle mode from your own evidence")
    p.add_argument("--tier", choices=("strict", "probe"), default="strict")
    p.add_argument("--allow-slack", action="store_true")
    p.add_argument("--json")
    p.set_defaults(func=cmd_record)

    args = parser.parse_args(argv)
    if getattr(args, "mips", None) == 0:
        args.mips = None
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
