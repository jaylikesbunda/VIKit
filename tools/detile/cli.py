"""Command line front-end for the GFX10 de-tiler.

Subcommands
-----------
census   write the header/mode/byte-class census and ranked pairs
decode   decode one texture (or one mip) to PNG and DDS
verify   no-reference metrics over a stratified sample
control  wrong-swizzle, wrong-pitch and unsupported-mode controls

All reading goes through ``tools/ttpf`` (the same RDS5/ETPF parser that
``ttpf package`` uses).  Nothing writes to the package.
"""
from __future__ import annotations

import argparse
import collections
import csv
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ttpf"))

import numpy as np  # noqa: E402

from formats import FORMATS, DECODABLE, build_dds, decode_linear, \
    descriptor_dxgi, format_for_dxgi  # noqa: E402
from gfx10 import PitchMismatch, Unsupported, surface  # noqa: E402
import texture as tx  # noqa: E402


def _classify(path: str) -> dict:
    out = {}
    if not path or not os.path.exists(path):
        return out
    with open(path, encoding="utf-8") as f:
        for row in csv.DictReader(f, delimiter="\t"):
            out[row["key"]] = row
    return out


def _key(shard: str, ordinal: int) -> str:
    return f"{shard}#{ordinal}"


def decode_texture(package: str, shard: str, ordinal: int, classify: dict,
                   fmt: str | None = None, mode: str | None = None,
                   level: int = 0, slice_index: int = 0, row: dict | None = None,
                   allow_partial: bool = False):
    census_row = row
    c = classify.get(_key(shard, ordinal), {})
    if allow_partial:
        import sparse
        from ttpftool.core import TTPF
        if census_row is not None and census_row.get("first_entry"):
            path = os.path.join(package, shard.replace("/", os.sep))
            with TTPF(path) as table:
                plan = sparse.plan_from_row(table, census_row, c, format=fmt,
                                            mode=mode)
                return _decode_sparse(plan, table, c, level, slice_index)
        with sparse.open_texture(package, shard, ordinal, c) as (table, plan):
            return _decode_sparse(plan, table, c, level, slice_index)

    if row is not None and row.get("first_entry"):
        info = tx.texture_from_entries(
            package, shard, int(row["first_entry"]), int(row["end_entry"]),
            int(row["width"]), int(row["height"]),
            [row.get("desc0", ""), row.get("desc1", ""),
             row.get("desc2", ""), row.get("desc3", "")])
    else:
        info = tx.texture_by_ordinal(package, shard, ordinal)
    row = classify.get(_key(shard, ordinal), {})
    desc1 = int(info["words"][1], 16)
    code, desc_fmt, fmt_obj = tx.format_from_descriptor(info)
    # The descriptor is authoritative.  An explicit --format still wins for
    # controls, but the default path never guesses from block statistics.
    fmt = fmt or desc_fmt
    if fmt in ("BC1?", "BC4?"):
        fmt = "BC1" if float(row.get("bc1_c0_gt_c1") or 0.5) >= 0.5 else "BC4"
    if not fmt:
        raise Unsupported(f"descriptor DXGI code {code} ({desc1:#010x}) is not understood")
    if fmt not in DECODABLE:
        raise Unsupported(f"descriptor DXGI code {code} -> {fmt}; codec is not verified")
    mode = mode or tx.mode_from_descriptor(desc1)
    mips = int(float(row.get("mips") or row.get("layout_mips")
                     or tx.max_mips(info["width"], info["height"])))
    slices = int(float(row.get("slices") or 1))
    f = FORMATS[fmt]
    s = surface(info["width"], info["height"], f.block_width, f.block_height,
                f.bytes_per_block, mode, mips, slices)
    data = tx.payload(info)
    if s.size > len(data):
        raise Unsupported(f"surface needs {s.size} bytes, payload has {len(data)}")
    lin = s.decode_mip(data, level, slice_index)
    mip = s.mips[level]
    width = mip.width * f.block_width
    height = mip.height * f.block_height
    rgba = decode_linear(f, lin, width, height)
    return {"info": info, "surface": s, "rgba": rgba, "linear": lin,
            "format": fmt, "mode": mode, "mips": mips, "slices": slices,
            "level": level, "width": width, "height": height,
            "dxgi": code, "desc1": desc1, "sparse": False}


def _decode_sparse(plan, table, c: dict, level: int, slice_index: int):
    """Decode one independently readable level through the sparse plan."""
    import sparse
    summary = plan.summary(table, verify=True)
    if not summary["levels"]:
        raise Unsupported("no level of this texture lies entirely in plain records")
    if level not in summary["levels"]:
        raise Unsupported(f"level {level} is not independently readable "
                          f"(readable levels: {summary['levels']})")
    if slice_index not in summary["per_slice"] or level not in summary["per_slice"][slice_index]:
        slice_index = next(sl for sl, lv in summary["per_slice"].items()
                           if level in lv)
    lin = sparse.gather_level(plan, table, level, slice_index)
    fmt = FORMATS[plan.format]
    mip = plan.surface.mips[level]
    width = mip.width * fmt.block_width
    height = mip.height * fmt.block_height
    rgba = decode_linear(fmt, lin, width, height)
    # Contiguous plain prefix for a DDS (a DDS chain must start at level 0).
    available = summary["per_slice"][slice_index]
    dds_levels = []
    for lv in range(len(plan.surface.mips)):
        if lv not in available:
            break
        dds_levels.append(lv)
    mips_bytes = [sparse.gather_level(plan, table, lv, slice_index)
                  for lv in dds_levels]
    return {"info": {"shard": plan.shard, "width": plan.width,
                     "height": plan.height},
            "surface": plan.surface, "rgba": rgba, "linear": lin,
            "format": plan.format, "mode": plan.mode, "mips": plan.mips,
            "slices": plan.slices, "level": level, "slice": slice_index,
            "width": width, "height": height,
            "dxgi": FORMATS[plan.format].dxgi,
            "desc1": int(c.get("desc1", "0"), 16) if c.get("desc1") else 0,
            "sparse": True, "readable_kind": summary["kind"],
            "readable_levels": summary["levels"],
            "dds_levels": dds_levels, "mips_bytes": mips_bytes}


def _mode_from_descriptor(info: dict) -> str:
    return tx.mode_from_descriptor(int(info["words"][1], 16))


def cmd_decode(a) -> int:
    classify = _classify(a.classify)
    out = decode_texture(a.package, a.shard, a.ordinal, classify,
                         fmt=a.format, mode=a.mode, level=a.mip,
                         slice_index=a.slice, allow_partial=a.allow_partial)
    os.makedirs(os.path.dirname(os.path.abspath(a.output)), exist_ok=True)
    from PIL import Image
    Image.fromarray(out["rgba"]).save(a.output)
    if a.dds:
        if out.get("sparse"):
            mips = out["mips_bytes"]
            if not mips:
                raise Unsupported("no contiguous plain level prefix for a DDS")
        else:
            mips = [out["surface"].decode_mip(tx.payload(out["info"]), i, a.slice)
                    for i in range(len(out["surface"].mips))]
        dds = build_dds(FORMATS[out["format"]], out["info"]["width"],
                        out["info"]["height"], mips)
        with open(a.dds, "wb") as f:
            f.write(dds)
    record = {k: v for k, v in out.items()
              if k not in ("info", "surface", "rgba", "linear", "mips_bytes")}
    record["shard"] = a.shard
    record["ordinal"] = a.ordinal
    print(json.dumps(record, indent=2))
    return 0


def cmd_census(a) -> int:
    rows = list(csv.DictReader(open(a.census, encoding="utf-8"), delimiter="\t"))
    classify = _classify(a.classify)
    out = []
    for row in rows:
        key = _key(row["shard"], int(row["ordinal"]))
        c = classify.get(key, {})
        desc1 = int(row["desc1"], 16)
        dxgi = descriptor_dxgi(desc1)
        fmt = format_for_dxgi(dxgi)
        out.append({
            "shard": row["shard"], "ordinal": row["ordinal"],
            "key0": row["key0"], "key1": row["key1"],
            "width": row["width"], "height": row["height"], "span": row["span"],
            "records": row["nrec"], "mode": c.get("mode") or
            tx.mode_from_descriptor(desc1),
            "byte_class": c.get("bpe") or (fmt.bytes_per_block if fmt else ""),
            "format": c.get("codec") or (fmt.name if fmt else ""),
            "codec_confidence": c.get("codec_confidence", ""),
            "layout_mips": c.get("mips", ""), "slices": c.get("slices", ""),
            "status": c.get("status", "unclassified"),
            "readable_kind": c.get("readable_kind", ""),
            "readable_pairs": c.get("readable_pairs", ""),
            "readable_total_pairs": c.get("readable_total_pairs", ""),
            "readable_levels": c.get("readable_levels", ""),
            "readable_base_slices": c.get("readable_base_slices", ""),
            "first_entry": row.get("first_entry", ""),
            "end_entry": row.get("end_entry", ""),
            "desc0": row["desc0"], "desc1": row["desc1"],
            "desc2": row["desc2"], "desc3": row["desc3"],
        })
    with open(a.output, "w", encoding="utf-8", newline="") as f:
        cols = ["shard", "ordinal", "key0", "key1", "width", "height", "span",
                "records", "mode", "byte_class", "format", "codec_confidence",
                "layout_mips", "slices", "status", "readable_kind",
                "readable_pairs", "readable_total_pairs", "readable_levels",
                "readable_base_slices", "first_entry", "end_entry",
                "desc0", "desc1", "desc2", "desc3"]
        w = csv.DictWriter(f, fieldnames=cols, delimiter="\t")
        w.writeheader()
        w.writerows(out)
    # ranked (format, mode) pairs over decoded (in-scope) textures
    pairs = collections.Counter((r["format"] or "?", r["mode"]) for r in out
                                if r["status"] == "ok")
    total = sum(pairs.values())
    with open(a.pairs, "w", encoding="utf-8", newline="") as f:
        w = csv.writer(f, delimiter="\t")
        w.writerow(["rank", "format", "mode", "count", "share", "cumulative"])
        cum = 0
        for i, ((fmt, mode), count) in enumerate(pairs.most_common(), 1):
            cum += count
            w.writerow([i, fmt, mode, count, f"{count / total:.6f}",
                        f"{cum / total:.6f}"])
    counts = collections.Counter(r["status"] for r in out)
    in_scope = len(out) - counts.get("opaque", 0)
    kinds = collections.Counter(r["readable_kind"] for r in out)
    readable = sum(v for k, v in kinds.items() if k in ("full", "base", "lower"))
    summary = {
        "textures": len(out),
        "by_status": dict(counts),
        "by_readable_kind": dict(kinds.most_common()),
        "independently_readable": readable,
        "readable_base_mip": kinds.get("full", 0) + kinds.get("base", 0),
        "readable_full_chain": kinds.get("full", 0),
        "readable_fraction": round(readable / max(1, len(out)), 6),
        "in_scope_excluding_alternate_codec": in_scope,
        "decoded": counts.get("ok", 0),
        "coverage_of_in_scope": round(counts.get("ok", 0) / max(1, in_scope), 6),
        "coverage_of_all": round(counts.get("ok", 0) / max(1, len(out)), 6),
        "by_format": dict(collections.Counter(r["format"] for r in out
                                             if r["status"] == "ok").most_common()),
        "by_mode": dict(collections.Counter(r["mode"] for r in out
                                            if r["status"] == "ok").most_common()),
        "readable_by_layout_codec": [
            {"format": f, "mode": m, "textures": n}
            for (f, m), n in collections.Counter(
                (r["format"], r["mode"]) for r in out
                if r["readable_kind"] in ("full", "base", "lower")).most_common()],
        "by_confidence": dict(collections.Counter(r["codec_confidence"] for r in out
                                                  if r["status"] == "ok").most_common()),
        "by_byte_class_mode": {f"{k[0]}/{k[1]}": v for k, v in collections.Counter(
            (r["byte_class"], r["mode"]) for r in out
            if r["status"] == "ok").most_common()},
        "pairs": [{"format": f, "mode": m, "count": n}
                  for (f, m), n in pairs.most_common(30)],
    }
    if a.summary:
        with open(a.summary, "w", encoding="utf-8") as f:
            json.dump(summary, f, indent=2)
    print(json.dumps(summary, indent=2))
    return 0


def cmd_verify(a) -> int:
    classify = _classify(a.classify)
    rows = list(csv.DictReader(open(a.census, encoding="utf-8"), delimiter="\t"))
    if a.per_group:
        groups = collections.defaultdict(list)
        for r in rows:
            groups[(r["width"], r["height"], r["span"])].append(r)
        picked = []
        for key in sorted(groups, key=lambda k: -len(groups[k]))[:a.per_group]:
            members = groups[key]
            step = max(1, len(members) // a.samples_per_group)
            picked.extend(members[::step][:a.samples_per_group])
        rows = picked
    elif a.per_codec:
        groups = collections.defaultdict(list)
        for r in rows:
            c = classify.get(_key(r["shard"], int(r["ordinal"])), {})
            if c.get("status") == "ok":
                groups[c.get("codec", "?")].append(r)
        picked = []
        for codec, members in groups.items():
            step = max(1, len(members) // a.per_codec)
            picked.extend(members[::step][:a.per_codec])
        rows = picked
    else:
        step = max(1, len(rows) // a.samples)
        rows = rows[::step][:a.samples]
    os.makedirs(a.outdir, exist_ok=True)
    results = []
    for row in rows:
        key = _key(row["shard"], int(row["ordinal"]))
        c = classify.get(key)
        if not c or c.get("status") != "ok":
            results.append({"key": key, "status": "skipped",
                            "reason": (c or {}).get("status", "unclassified")})
            continue
        try:
            out = decode_texture(a.package, row["shard"], int(row["ordinal"]),
                                 classify, row=row)
        except (Unsupported, PitchMismatch, ValueError, OSError) as exc:
            results.append({"key": key, "status": "skipped", "reason": str(exc)[:120]})
            continue
        img = out["rgba"]
        rec = {"key": key, "status": "ok", "format": out["format"],
               "mode": out["mode"], "mips": out["mips"], "slices": out["slices"],
               "width": out["width"], "height": out["height"],
               "boundary_mae": round(tx.boundary_mae(img, 4), 4)
               if img.shape[0] >= 8 and img.shape[1] >= 8 else "",
               "smoothness": round(tx.smoothness(img), 4)}
        # mip-to-mip downscale similarity, decoded from the same record set
        data = tx.payload(out["info"])
        sims = []
        parent = img
        for level in range(1, min(len(out["surface"].mips), 5)):
            try:
                mip = out["surface"].mips[level]
                f = FORMATS[out["format"]]
                lo = decode_linear(f, out["surface"].decode_mip(data, level),
                                   mip.width * f.block_width,
                                   mip.height * f.block_height)
                sims.append(round(tx.mip_similarity(lo, parent), 4))
                parent = lo
            except Exception:
                break
        rec["mip_similarity"] = sims
        if rec["boundary_mae"] != "" and float(rec["boundary_mae"]) > 15:
            rec["codec_status"] = "unresolved"
        else:
            rec["codec_status"] = "verified"
        # BC block validity
        from formats import block_stats
        rec.update({k: round(v, 4) for k, v in block_stats(out["linear"],
                                                           FORMATS[out["format"]]).items()
                    if isinstance(v, float)})
        if a.images and len(results) < a.images:
            from PIL import Image
            path = os.path.join(a.outdir, f"{out['format']}_{out['mode']}_{key.split('#')[-1]}.png")
            Image.fromarray(img).save(path)
            rec["png"] = os.path.basename(path)
        results.append(rec)
    with open(a.output, "w", encoding="utf-8", newline="") as f:
        cols = ["key", "status", "format", "mode", "mips", "slices", "width",
                "height", "boundary_mae", "smoothness", "mip_similarity",
                "codec_status", "bc7_mode0_fraction", "half_c0_gt_c1", "bc1_c0_gt_c1",
                "png", "reason"]
        w = csv.DictWriter(f, fieldnames=cols, delimiter="\t", extrasaction="ignore")
        w.writeheader()
        w.writerows(results)
    ok = sum(1 for r in results if r["status"] == "ok")
    print(f"{ok}/{len(results)} decoded -> {a.output}")
    return 0


def _read_census(path: str) -> list[dict]:
    if not path or not os.path.exists(path):
        return []
    with open(path, encoding="utf-8") as f:
        return list(csv.DictReader(f, delimiter="\t"))


def _pick_64k(rows: list[dict], bpe: int, minimum: int = 256) -> dict | None:
    """One representative 64 KiB row of the requested byte class.

    Prefer a row with at least two layout levels so the A/B also exercises the
    cross-mip similarity statistic.
    """
    fallback = None
    for row in rows:
        if row.get("mode") != "SW_64K_D" or row.get("status") != "ok":
            continue
        if row.get("byte_class") != str(bpe):
            continue
        if int(row["width"]) < minimum or int(row["height"]) < minimum:
            continue
        if not row.get("first_entry") or not row.get("end_entry"):
            continue
        if int(row.get("layout_mips") or 0) >= 2:
            return row
        fallback = fallback or row
    return fallback


def _ab_64k(a, row: dict, mode: str) -> dict:
    """Decode mip 0/1 of one 64 KiB row under *mode* and return its metrics."""
    from formats import boundary_mae, mip_similarity
    info = tx.texture_from_entries(
        a.package, row["shard"], int(row["first_entry"]), int(row["end_entry"]),
        int(row["width"]), int(row["height"]),
        [row.get("desc0", ""), row.get("desc1", ""),
         row.get("desc2", ""), row.get("desc3", "")])
    fmt_name = row["format"]
    fmt = FORMATS[fmt_name]
    mips = int(row.get("layout_mips") or tx.max_mips(info["width"], info["height"]))
    data = tx.payload(info)
    s = surface(info["width"], info["height"], fmt.block_width, fmt.block_height,
                fmt.bytes_per_block, mode, mips)
    m0 = decode_linear(fmt, s.decode_mip(data, 0),
                       s.mips[0].width * fmt.block_width,
                       s.mips[0].height * fmt.block_height)
    out = {"format": fmt_name, "mips": mips,
           "boundary_mae": round(boundary_mae(m0, 4), 4)}
    if len(s.mips) > 1:
        m1 = decode_linear(fmt, s.decode_mip(data, 1),
                           s.mips[1].width * fmt.block_width,
                           s.mips[1].height * fmt.block_height)
        out["mip_similarity"] = round(mip_similarity(m1, m0), 4)
    return out


def cmd_control(a) -> int:
    classify = _classify(a.classify)
    rows = _read_census(getattr(a, "census", ""))
    os.makedirs(a.outdir, exist_ok=True)
    controls = []
    from formats import boundary_mae, mip_similarity
    shard, ordinal = "data/ttdb/vfx/ttdb_vfx.ttpf", 835
    info = tx.texture_by_ordinal(a.package, shard, ordinal)
    data = tx.payload(info)
    right_s = surface(512, 512, 4, 4, 16, "SW_4K_S", 10)
    right = decode_linear(FORMATS["BC7"], right_s.decode_mip(data, 0), 512, 512)
    right1 = decode_linear(FORMATS["BC7"], right_s.decode_mip(data, 1), 256, 256)
    controls.append({
        "control": "wrong_swizzle_4k",
        "texture": f"{shard}#{ordinal}",
        "right_mode": "SW_4K_S",
        "right_boundary_mae": round(boundary_mae(right, 4), 4),
        "right_mip_similarity": round(mip_similarity(right1, right), 4),
    })
    for wrong_mode in ("SW_64K_S", "SW_64K_D"):
        try:
            wrong_s = surface(512, 512, 4, 4, 16, wrong_mode, 10)
            padded = data.ljust(wrong_s.size, b"\0")
            wrong = decode_linear(FORMATS["BC7"], wrong_s.decode_mip(padded, 0), 512, 512)
            wrong1 = decode_linear(FORMATS["BC7"], wrong_s.decode_mip(padded, 1), 256, 256)
            controls[-1].update({
                f"wrong_{wrong_mode}_boundary_mae": round(boundary_mae(wrong, 4), 4),
                f"wrong_{wrong_mode}_mip_similarity": round(mip_similarity(wrong1, wrong), 4),
            })
        except Exception as exc:
            controls[-1].update({f"wrong_{wrong_mode}_error": str(exc)[:120]})

    # 64 KiB A/B: SW_64K_D (descriptor mode 0, verified) vs the old SW_64K_S.
    for bpe, label in ((8, "8-byte"), (16, "16-byte")):
        row = _pick_64k(rows, bpe)
        if row is None:
            controls.append({"control": "64k_ab", "byte_class": bpe,
                             "status": "no_census_row"})
            continue
        entry = {"control": "64k_ab", "byte_class": label,
                 "texture": f'{row["shard"]}#{row["ordinal"]}',
                 "width": row["width"], "height": row["height"],
                 "format": row["format"]}
        for mode in ("SW_64K_D", "SW_64K_S"):
            try:
                entry[mode] = _ab_64k(a, row, mode)
            except Exception as exc:
                entry[mode] = {"error": str(exc)[:120]}
        controls.append(entry)

    # Descriptor mask: bit 10 is a flag, not part of the DXGI field.  On a
    # real row with bit 10 set, the 0xFF mask yields an impossible code while
    # the 0x7F mask yields the codec the payload confirms.
    for row in rows:
        d1 = int(row["desc1"], 16)
        if (d1 >> 10) & 1:
            controls.append({
                "control": "descriptor_mask",
                "texture": f'{row["shard"]}#{row["ordinal"]}',
                "desc1": row["desc1"],
                "mask_0xff": (d1 >> 3) & 0xFF,
                "mask_0x7f": (d1 >> 3) & 0x7F,
                "bit10_flag": (d1 >> 10) & 1,
                "census_format": row.get("format", ""),
            })
            break

    # 2. wrong pitch: the AddrLib pitch is exact; reject any other tile-aligned pitch
    s = surface(512, 512, 4, 4, 16, "SW_4K_S", 10)
    required = s.required_pitch(0)
    cases = []
    for pitch in (required, required + 16, required + 1):
        try:
            s.validate_pitch(pitch)
            cases.append({"pitch": pitch, "accepted": True})
        except PitchMismatch as exc:
            cases.append({"pitch": pitch, "accepted": False, "reason": str(exc)})
    controls.append({"control": "wrong_pitch", "required_pitch": required,
                     "cases": cases})
    shifted = surface(512, 512, 4, 4, 16, "SW_4K_S", 10, tiles_per_row_delta=1)
    padded = data.ljust(shifted.size * 2, b"\0")
    rb = decode_linear(FORMATS["BC7"], shifted.decode_mip(padded, 0), 512, 512)
    rb1 = decode_linear(FORMATS["BC7"], shifted.decode_mip(padded, 1), 256, 256)
    controls.append({"control": "wrong_pitch_metric",
                     "good_boundary": round(boundary_mae(right, 4), 4),
                     "shifted_boundary": round(boundary_mae(rb, 4), 4),
                     "good_mip_similarity": round(mip_similarity(right1, right), 4),
                     "shifted_mip_similarity": round(mip_similarity(rb1, rb), 4)})

    # 3. unsupported modes are refused
    refused = []
    for mode in ("SW_256_S", "SW_256_D", "SW_VAR", "LINEAR", "SW_64K_S_T",
                 "SW_64K_R_X_1xaa"):
        try:
            surface(128, 128, 4, 4, 8, mode, 4)
        except Unsupported as exc:
            refused.append({"requested": mode, "refused": True, "reason": str(exc)})
        else:
            refused.append({"requested": mode, "refused": False})
    controls.append({"control": "unsupported_mode", "cases": refused})

    # 4. unsupported / unresolved descriptor codecs are classified, never decoded
    codec_cases = []
    for code in (71, 77, 80, 83, 98, 28, 87, 54, 74, 95, 10):
        fmt = format_for_dxgi(code)
        name = fmt.name if fmt is not None else ""
        codec_cases.append({
            "dxgi": code, "format": name,
            "decodable": name in DECODABLE,
            "status": ("ok" if name in DECODABLE else
                       "unsupported_codec" if name in ("BC2", "BC6H") or not name
                       else "unresolved_layout"),
        })
    controls.append({"control": "descriptor_codecs", "cases": codec_cases})

    with open(a.output, "w", encoding="utf-8") as f:
        json.dump(controls, f, indent=2)
    print(json.dumps(controls, indent=2))
    return 0


def cmd_texture_run(a) -> int:
    import texture_run as tr
    census = tr.load_tsv(a.census)
    classify = tr.load_tsv(a.classify)
    os.makedirs(a.outdir, exist_ok=True)
    calibration = tuple(a.calibration) if a.calibration else tr.DEFAULT_CALIBRATION
    anchor_path = a.anchor or ""
    if not anchor_path:
        candidate = os.path.join(
            os.path.dirname(os.path.dirname(os.path.dirname(
                os.path.abspath(__file__)))),
            "extract", "detile-descriptor-2026-11-21", "images",
            "wrapper_835_new.png")
        anchor_path = candidate if os.path.exists(candidate) else ""
    rows = tr.select_heldout(census, classify, calibration=calibration,
                             per_stratum=a.per_stratum, max_rows=a.max_rows)
    held = tr.validate_heldout(a.package, rows, classify,
                              os.path.join(a.outdir, "heldout"),
                              images=a.images)
    regression = tr.regression_check(a.package, census, classify,
                                     samples=a.regression_samples,
                                     anchor_path=anchor_path or None)
    control = tr.controls(a.package, census, classify)
    dependencies = None
    if a.deps:
        dependencies = tr.decode_dependencies(
            a.package, a.deps, census, classify,
            os.path.join(a.outdir, "dependencies"))
        with open(os.path.join(a.outdir, "dependencies.json"), "w",
                  encoding="utf-8") as f:
            json.dump(dependencies, f, indent=2)

    artifacts = {
        "census_tsv": a.census,
        "classify_tsv": a.classify,
        "summary_json": os.path.join(a.outdir, "summary.json"),
        "heldout_jsonl": os.path.join(a.outdir, "heldout.jsonl"),
        "heldout_tsv": os.path.join(a.outdir, "heldout.tsv"),
        "textures_jsonl": os.path.join(a.outdir, "textures.jsonl"),
        "images": os.path.join(a.outdir, "heldout"),
        "report": os.path.join(a.outdir, "REPORT.md"),
    }
    if a.deps:
        artifacts["dependencies_json"] = os.path.join(a.outdir, "dependencies.json")
        artifacts["dependencies_images"] = os.path.join(a.outdir, "dependencies")
    with open(artifacts["heldout_jsonl"], "w", encoding="utf-8") as f:
        for r in held["results"]:
            f.write(json.dumps(r, sort_keys=True) + "\n")
    cols = ["key", "shard", "ordinal", "status", "reason", "format", "mode",
            "level", "slice", "level_width", "level_height", "readable_kind",
            "readable_pairs", "readable_total_pairs", "decoded_surface_bytes",
            "records", "linear_sha256", "rgba_sha256", "boundary_mae",
            "mean_luma", "png", "dds"]
    with open(artifacts["heldout_tsv"], "w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=cols, delimiter="\t",
                           extrasaction="ignore")
        w.writeheader()
        w.writerows(held["results"])
    all_rows = list(held["results"])
    if dependencies:
        all_rows += dependencies["results"]
    with open(artifacts["textures_jsonl"], "w", encoding="utf-8") as f:
        for r in all_rows:
            f.write(json.dumps(r, sort_keys=True) + "\n")

    held_summary = {k: v for k, v in held.items() if k != "results"}
    raw_census = os.path.join(
        os.path.dirname(os.path.dirname(os.path.dirname(
            os.path.abspath(__file__)))),
        "extract", "detile-descriptor-2026-11-21", "raw", "textures.tsv")
    commands = [
        f'python tools/detile/classify_all.py "{a.package}" "{raw_census}" '
        f'"{a.classify}" --workers 8',
        f'python tools/detile/cli.py census --census "{raw_census}" '
        f'--classify "{a.classify}" --output "{a.census}" '
        f'--pairs "{os.path.join(a.outdir, "pairs.tsv")}" '
        f'--summary "{os.path.join(a.outdir, "summary.json")}"',
        f'python tools/detile/cli.py texture-run --package "{a.package}" '
        f'--census "{a.census}" --classify "{a.classify}" '
        f'--outdir "{a.outdir}" --output "{a.output}" '
        f'--per-stratum {a.per_stratum} --max-rows {a.max_rows} '
        f'--images {a.images} --regression-samples {a.regression_samples}'
        + (f' --deps "{a.deps}"' if a.deps else ""),
        "python -m unittest discover -s tools/detile/tests -v",
    ]
    if a.deps:
        commands.insert(3,
                        f'python tools/detile/cli.py deps --package "{a.package}" '
                        f'--deps "{a.deps}" --classify "{a.classify}" '
                        f'--outdir "{os.path.join(a.outdir, "dependencies")}" '
                        f'--output "{os.path.join(a.outdir, "dependencies.json")}"')
    doc = tr.build_run_json(package=a.package, census_path=a.census,
                            classify_path=a.classify, census=census,
                            classify=classify, heldout=held_summary,
                            regression=regression, control=control,
                            dependencies=dependencies, artifacts=artifacts,
                            commands=commands)
    doc["plain_textures"]["heldout"]["by_status_kind"] = \
        held_summary["by_status_kind"]
    with open(a.output, "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=2)
    print(json.dumps({"status": doc["status"],
                      "readable": doc["plain_textures"]["after"],
                      "heldout": doc["plain_textures"]["heldout"],
                      "controls": {
                          "wrong_tile_size": control["wrong_tile_size"]["all_refused"],
                          "wrong_mips_or_slices":
                              control["wrong_mips_or_slices"]["all_refused"],
                          "truncated": control["truncated_record"]["all_refused"],
                          "overclaim": control["index_overclaim"]["all_refused"]},
                      "regression": regression["all_equal"]}, indent=2))
    return 0


def cmd_deps(a) -> int:
    import texture_run as tr
    classify = tr.load_tsv(a.classify)
    census = tr.load_tsv(a.census) if a.census else None
    result = tr.decode_dependencies(a.package, a.deps, census, classify, a.outdir)
    with open(a.output, "w", encoding="utf-8") as f:
        json.dump(result, f, indent=2)
    print(json.dumps({k: v for k, v in result.items() if k != "results"}, indent=2))
    for r in result["results"]:
        print(f"  {r.get('label')}: {r.get('status')} "
              f"{r.get('reason', '')} {r.get('png', '')}")
    return 0


def cmd_material_deps(a) -> int:
    import material_deps as md
    doc = md.build_material_deps(
        a.package, a.material_run, a.census, a.classify, a.outdir,
        deps_tsv=a.deps_tsv, cases=a.case or None,
        resolve_graph=not a.no_resolve)
    os.makedirs(os.path.dirname(os.path.abspath(a.output)), exist_ok=True)
    with open(a.output, "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=2)
    print(json.dumps(doc["summary"], indent=2))
    for case in doc["cases"]:
        print(f"{case['case']}: {case['summary']['verified']}/"
              f"{case['summary']['slots']} verified, "
              f"slot_source={case['slot_source']}")
        for r in case["slots"]:
            status = "available" if r["available"] else "unavailable"
            extra = r.get("reason_code") or ""
            print(f"  slot{r['slot']} {r['slot_name']}: {status} {extra}")
    print(json.dumps(doc["checks"], indent=2))
    return 0


def md_default_run() -> str:
    root = os.path.dirname(os.path.dirname(os.path.dirname(
        os.path.abspath(__file__))))
    return os.path.join(root, "extract", "material-pipeline",
                        "material-run.json")


def md_default_deps() -> str:
    root = os.path.dirname(os.path.dirname(os.path.dirname(
        os.path.abspath(__file__))))
    return os.path.join(root, "extract", "asset-dependencies",
                        "dependencies.tsv")


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="detile", description=__doc__)
    sub = p.add_subparsers(dest="cmd", required=True)

    s = sub.add_parser("census")
    s.add_argument("--census", required=True)
    s.add_argument("--classify", default="")
    s.add_argument("--output", required=True)
    s.add_argument("--pairs", required=True)
    s.add_argument("--summary", default="")
    s.set_defaults(func=cmd_census)

    s = sub.add_parser("decode")
    s.add_argument("--package", required=True)
    s.add_argument("--shard", required=True)
    s.add_argument("--ordinal", type=int, required=True)
    s.add_argument("--classify", default="")
    s.add_argument("--format")
    s.add_argument("--mode")
    s.add_argument("--mip", type=int, default=0)
    s.add_argument("--slice", type=int, default=0)
    s.add_argument("--output", required=True)
    s.add_argument("--dds")
    s.add_argument("--allow-partial", action="store_true",
                   help="decode one independently readable level of a texture "
                        "whose other records are BCPack (default: refuse)")
    s.set_defaults(func=cmd_decode)

    s = sub.add_parser("verify")
    s.add_argument("--package", required=True)
    s.add_argument("--census", required=True)
    s.add_argument("--classify", default="")
    s.add_argument("--outdir", required=True)
    s.add_argument("--output", required=True)
    s.add_argument("--samples", type=int, default=200)
    s.add_argument("--per-group", type=int, default=0)
    s.add_argument("--samples-per-group", type=int, default=4)
    s.add_argument("--per-codec", type=int, default=0)
    s.add_argument("--images", type=int, default=12)
    s.set_defaults(func=cmd_verify)

    s = sub.add_parser("control")
    s.add_argument("--package", required=True)
    s.add_argument("--classify", default="")
    s.add_argument("--census", default="")
    s.add_argument("--outdir", required=True)
    s.add_argument("--output", required=True)
    s.set_defaults(func=cmd_control)

    s = sub.add_parser("texture-run")
    s.add_argument("--package", required=True)
    s.add_argument("--census", required=True)
    s.add_argument("--classify", required=True)
    s.add_argument("--outdir", required=True)
    s.add_argument("--output", required=True)
    s.add_argument("--per-stratum", type=int, default=4)
    s.add_argument("--max-rows", type=int, default=320)
    s.add_argument("--images", type=int, default=24)
    s.add_argument("--regression-samples", type=int, default=12)
    s.add_argument("--deps", default="")
    s.add_argument("--anchor", default="",
                   help="PNG from a previous independent pass to compare "
                        "pixel-for-pixel (default: wrapper_835_new.png if present)")
    s.add_argument("--calibration", nargs="*", default=None)
    s.set_defaults(func=cmd_texture_run)

    s = sub.add_parser("deps")
    s.add_argument("--package", required=True)
    s.add_argument("--deps", required=True,
                   help="material-readiness JSON, JSON list or TSV of "
                        "shard/ordinal texture dependencies")
    s.add_argument("--classify", required=True)
    s.add_argument("--census", default="")
    s.add_argument("--outdir", required=True)
    s.add_argument("--output", required=True)
    s.set_defaults(func=cmd_deps)

    s = sub.add_parser("material-deps")
    s.add_argument("--package", required=True)
    s.add_argument("--material-run", default=md_default_run(),
                   help="material-pipeline material-run.json")
    s.add_argument("--census", required=True)
    s.add_argument("--classify", required=True)
    s.add_argument("--deps-tsv", default=md_default_deps(),
                   help="stored material graph (asset dependencies TSV)")
    s.add_argument("--outdir", required=True)
    s.add_argument("--output", required=True)
    s.add_argument("--case", action="append", default=[])
    s.add_argument("--no-resolve", action="store_true",
                   help="use only the slots persisted in material-run.json")
    s.set_defaults(func=cmd_material_deps)
    return p


def main(argv=None) -> int:
    args = build_parser().parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
