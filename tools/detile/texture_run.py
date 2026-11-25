"""Plain-texture coverage run: held-out validation, controls and dependencies.

This is the reproducible driver behind ``extract/texture-<date>/texture-run.json``
and the ``cli.py texture-run`` / ``cli.py deps`` entry points.

What it measures
----------------
* The census recount: every texture in the shared TTDB census is placed in one
  of ``full`` / ``base`` / ``lower`` / ``none`` independently-readable classes
  (see :mod:`sparse`).
* A **held-out** decode pass on shards that did not state any rule, with exact
  gates (surface size, per-record inflated length, range coverage, tile
  gather length and a scatter/gather round trip).
* Controls: a wrong tile-size layout must fail the size gate; a truncated
  record must be refused; the sparse reader must return byte-identical bytes to
  the pre-existing whole-chain reader on ``ok`` textures.
* A documented material dependency set (drawable -> material -> TTDB
  descriptor, from stored PSV0/material evidence) decoded through the same path.

No BCPack candidate output is read or produced here.
"""
from __future__ import annotations

import collections
import csv
import datetime
import hashlib
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ttpf"))

import numpy as np  # noqa: E402

import sparse  # noqa: E402
import texture as tx  # noqa: E402
from formats import FORMATS, build_dds, decode_linear  # noqa: E402
from gfx10 import Unsupported, surface  # noqa: E402

DEFAULT_CALIBRATION = ("data/ttdb/maps/ttdb_maps_0_7.ttpf",)


def _iso_now() -> str:
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 22), b""):
            h.update(chunk)
    return h.hexdigest()


def load_tsv(path: str) -> list[dict]:
    with open(path, encoding="utf-8") as f:
        return list(csv.DictReader(f, delimiter="\t"))


def index_by_key(rows: list[dict]) -> dict:
    return {r["key"]: r for r in rows}


def _row_key(row: dict) -> str:
    return f"{row['shard']}#{row['ordinal']}"


def known(row: dict) -> bool:
    return row.get("readable_kind") in ("full", "base", "lower")


# ---------------------------------------------------------------------------
# dependency manifests
# ---------------------------------------------------------------------------
def load_dependencies(path: str) -> list[dict]:
    """Read a drawable/material -> TTDB descriptor manifest.

    Supported inputs:

    * the material-readiness JSON (``slots[].matches[]`` with ``shard`` and
      ``descriptor_index``), which is joined from stored PSV0/material words;
    * a JSON list of ``{"shard", "ordinal"}`` objects;
    * a TSV with at least ``shard`` and ``ordinal`` columns.
    """
    if path.lower().endswith((".tsv", ".txt")):
        out = []
        for row in load_tsv(path):
            out.append({
                "label": row.get("label") or f"{row['shard']}#{row['ordinal']}",
                "shard": row["shard"], "ordinal": int(row["ordinal"]),
                "evidence": row.get("evidence", ""),
            })
        return out
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    out = []
    if isinstance(data, dict) and "slots" in data:
        model = data.get("model_name") or data.get("model_hash") or "model"
        effect = data.get("effect", "")
        for slot in data["slots"]:
            for match in slot.get("matches", []):
                out.append({
                    "label": f"{model}:slot{slot['slot']}",
                    "shard": match["shard"],
                    "ordinal": int(match["descriptor_index"]),
                    "width": match.get("width"),
                    "height": match.get("height"),
                    "words": match.get("descriptor_words"),
                    "evidence": {
                        "source": data.get("source"),
                        "model_name": model,
                        "material_offset": data.get("material_offset"),
                        "effect": effect,
                        "reference": slot.get("reference"),
                        "node": slot.get("node"),
                        "keys": slot.get("keys"),
                        "join": "material slot -> TTDB descriptor word pair",
                    },
                })
        return out
    if isinstance(data, list):
        for item in data:
            out.append({
                "label": item.get("label") or f"{item['shard']}#{item['ordinal']}",
                "shard": item["shard"], "ordinal": int(item["ordinal"]),
                "evidence": item.get("evidence", ""),
            })
        return out
    raise ValueError(f"{path}: unrecognised dependency manifest")


# ---------------------------------------------------------------------------
# exact decode helpers
# ---------------------------------------------------------------------------
def _safe_name(text: str) -> str:
    return re.sub(r"[^A-Za-z0-9_.-]+", "_", text)[:120].strip("_")


def roundtrip_gate(plan, table, linear: bytes, level: int, slice_index: int) -> dict:
    """Scatter the gathered level back with AddrLib and compare the bytes.

    The comparison is against the exact record bytes that were read, so this
    proves the gather/scatter pair is the inverse of itself over the covered
    range.  It is a placement self-consistency gate, not a content reference.
    """
    mip = plan.surface.mips[level]
    expected = mip.width * mip.height * plan.surface.bpe
    if len(linear) != expected:
        return {"ok": False, "reason": f"linear {len(linear)} != {expected}"}
    scatter = plan.surface.encode_mip(linear, level, slice_index)
    lo, hi = plan.level_bounds(level, slice_index)
    sl_start = plan.surface.slice_size * slice_index
    covered = plan.read_range(table, lo, hi)
    got = scatter[lo - sl_start:hi - sl_start]
    return {"ok": got == covered,
            "reason": "" if got == covered else "scatter differs from stored bytes"}


def decode_texture_sparse(package: str, row: dict, c: dict, outdir: str | None = None,
                          *, label: str | None = None, write_dds: bool = True,
                          prefer_level: int | None = None) -> dict:
    """Decode the largest independently readable level of one texture.

    Returns a machine-readable per-texture record.  ``status`` is
    ``verified`` only when every gate passes.
    """
    from ttpftool.core import TTPF

    key = _row_key(row)
    rec = {
        "key": key, "shard": row["shard"], "ordinal": int(row["ordinal"]),
        "width": int(row["width"]), "height": int(row["height"]),
        "format": c.get("codec") or "", "mode": c.get("mode") or "",
        "mips": int(float(c.get("mips") or row.get("layout_mips") or 0)),
        "slices": int(float(c.get("slices") or row.get("slices") or 1)),
        "status": "refused", "reason": "", "label": label or key,
    }
    path = os.path.join(package, row["shard"].replace("/", os.sep))
    try:
        with TTPF(path) as table:
            plan = sparse.plan_from_row(table, row, c, format=c.get("codec"),
                                        mode=c.get("mode"),
                                        mips=rec["mips"] or None,
                                        slices=rec["slices"])
            rec.update({
                "decoded_surface_bytes": plan.total_size,
                "records": len(plan.segments),
                "record_codecs": dict(collections.Counter(s.codec for s in plan.segments)),
            })
            summary = plan.summary(table, verify=True)
            rec.update({
                "readable_kind": summary["kind"],
                "readable_pairs": summary["readable_pairs"],
                "readable_total_pairs": summary["total_pairs"],
                "readable_levels": summary["levels"],
                "readable_base_slices": summary["base_slices"],
            })
            if summary["kind"] == "none":
                rec["reason"] = "no level lies entirely inside plain (zlib) records"
                return rec
            # Pick the requested / largest readable level, then the first slice.
            if prefer_level is not None:
                level = prefer_level
                if level not in summary["levels"]:
                    rec["reason"] = f"requested level {level} is not readable"
                    return rec
            else:
                level = 0 if summary["base_slices"] else max(summary["levels"])
            slice_index = next(sl for sl, lv in summary["per_slice"].items()
                               if level in lv)
            rec["level"] = level
            rec["slice"] = slice_index
            mip = plan.surface.mips[level]
            fmt = FORMATS[plan.format]
            rec["level_width"] = mip.width * fmt.block_width
            rec["level_height"] = mip.height * fmt.block_height

            lo, hi = plan.level_bounds(level, slice_index)
            cov = plan.coverage(lo, hi)
            rec["coverage"] = cov
            linear = sparse.gather_level(plan, table, level, slice_index)
            rt = roundtrip_gate(plan, table, linear, level, slice_index)
            rec["roundtrip"] = rt
            if not rt["ok"]:
                rec["reason"] = rt["reason"]
                return rec
            rgba = decode_linear(fmt, linear, rec["level_width"], rec["level_height"])
            rec["linear_sha256"] = hashlib.sha256(linear).hexdigest()
            rec["rgba_sha256"] = hashlib.sha256(rgba.tobytes()).hexdigest()
            rec["boundary_mae"] = round(tx.boundary_mae(rgba, 4), 4) \
                if min(rgba.shape[:2]) >= 8 else ""
            rec["mean_luma"] = round(float(np.asarray(rgba[..., :3], dtype=np.float64).mean()), 3)
            rec["status"] = "verified"

            if outdir:
                os.makedirs(outdir, exist_ok=True)
                stem = _safe_name(f"{label or key}_{plan.format}_{plan.mode}_L{level}_S{slice_index}")
                from PIL import Image
                png = os.path.join(outdir, stem + ".png")
                Image.fromarray(rgba).save(png)
                rec["png"] = png
                if write_dds and 0 in summary["per_slice"].get(slice_index, []):
                    # A DDS chain must start at level 0; emit the contiguous prefix.
                    available = summary["per_slice"][slice_index]
                    levels = []
                    for lv in range(len(plan.surface.mips)):
                        if lv not in available:
                            break
                        levels.append(lv)
                    mips = [sparse.gather_level(plan, table, lv, slice_index)
                            for lv in levels]
                    # DDS is a 32-bit uncompressed or BCn container here; an
                    # A8 texture is exported as PNG only (its 1-byte texels do
                    # not fit that header).
                    dds = (build_dds(FORMATS[plan.format], plan.width, plan.height, mips)
                           if FORMATS[plan.format].bytes_per_block != 1 else None)
                    if dds is not None:
                        dds_path = os.path.join(outdir, stem + ".dds")
                        with open(dds_path, "wb") as f:
                            f.write(dds)
                        rec["dds"] = dds_path
                        rec["dds_levels"] = levels
    except (sparse.Refused, Unsupported, ValueError, OSError, KeyError) as exc:
        rec["status"] = "refused"
        rec["reason"] = f"{type(exc).__name__}: {exc}"[:300]
        rec.pop("png", None)
        rec.pop("dds", None)
    return rec


# ---------------------------------------------------------------------------
# census aggregation
# ---------------------------------------------------------------------------
def aggregate(census: list[dict], classify: list[dict]) -> dict:
    cls = index_by_key(classify)
    status = collections.Counter()
    kinds = collections.Counter()
    class_by_status = collections.Counter()
    before = collections.Counter()
    after = collections.Counter()
    by_layout = collections.Counter()
    by_format = collections.Counter()
    readable_by_layout = collections.Counter()
    bases = collections.Counter()
    reasons = collections.Counter()
    for row in census:
        c = cls.get(_row_key(row))
        if not c:
            continue
        st = c.get("status", "")
        status[st] += 1
        kind = c.get("readable_kind", "")
        kinds[kind] += 1
        class_by_status[(st, kind)] += 1
        layout = f"{c.get('codec','?')}/{c.get('mode','?')}"
        by_layout[layout] += 1
        if kind in ("full", "base", "lower"):
            by_format[c.get("codec", "")] += 1
        if st == "ok":
            before["full_chain"] += 1
            before["base_mip"] += 1
            before["any_level"] += 1
        if kind == "full":
            after["full_chain"] += 1
            after["base_mip"] += 1
            after["any_level"] += 1
            readable_by_layout[layout] += 1
            bases["full"] += 1
        elif kind == "base":
            after["base_mip"] += 1
            after["any_level"] += 1
            readable_by_layout[layout] += 1
            bases["base"] += 1
        elif kind == "lower":
            after["any_level"] += 1
            readable_by_layout[layout] += 1
            bases["lower"] += 1
        elif kind in ("none", "refused"):
            reasons[st + "/" + kind] += 1
        else:
            reasons[st or "unknown"] += 1
    n = sum(status.values())
    return {
        "rows": n,
        "by_status": dict(status.most_common()),
        "by_readable_kind": dict(kinds.most_common()),
        "by_status_readable_kind": {f"{k[0]}/{k[1]}": v
                                    for k, v in class_by_status.most_common()},
        "before": {k: before[k] for k in ("full_chain", "base_mip", "any_level")},
        "after": {k: after[k] for k in ("full_chain", "base_mip", "any_level")},
        "readable_fraction": round(after["any_level"] / n, 6) if n else 0.0,
        "full_chain_fraction": round(after["full_chain"] / n, 6) if n else 0.0,
        "by_layout_codec": [{"layout": k, "textures": v}
                            for k, v in by_layout.most_common()],
        "readable_by_layout_codec": [{"layout": k, "textures": v}
                                     for k, v in readable_by_layout.most_common()],
        "readable_classes": dict(bases.most_common()),
        "by_format": dict(by_format.most_common()),
        "refused_reasons": dict(reasons.most_common(40)),
    }


# ---------------------------------------------------------------------------
# held-out selection and validation
# ---------------------------------------------------------------------------
def select_heldout(census: list[dict], classify: list[dict], *,
                   calibration: tuple[str, ...] = DEFAULT_CALIBRATION,
                   per_stratum: int = 4, max_rows: int = 320) -> list[dict]:
    """Deterministic held-out sample stratified by status/kind/format/mode.

    Rows from the calibration shards are excluded from the held-out set.
    Selection uses a stable hash of the key, not file order.
    """
    cls = index_by_key(classify)
    strata = collections.defaultdict(list)
    for row in census:
        if row["shard"] in calibration:
            continue
        c = cls.get(_row_key(row))
        if not c or not known(c):
            continue
        stratum = (c.get("status"), c.get("readable_kind"), c.get("codec"),
                   c.get("mode"))
        strata[stratum].append(row)
    picked = []
    for stratum in sorted(strata):
        members = sorted(strata[stratum],
                         key=lambda r: hashlib.sha256(_row_key(r).encode()).hexdigest())
        picked.extend(members[:per_stratum])
    if len(picked) > max_rows:
        step = len(picked) / max_rows
        picked = [picked[int(i * step)] for i in range(max_rows)]
    return picked


def validate_heldout(package: str, rows: list[dict], classify: list[dict],
                     outdir: str, *, images: int = 24) -> dict:
    cls = index_by_key(classify)
    os.makedirs(outdir, exist_ok=True)
    results = []
    shown = 0
    for row in rows:
        c = cls.get(_row_key(row))
        rec = decode_texture_sparse(package, row, c, outdir if shown < images else None)
        if rec["status"] == "verified":
            shown += 1
        results.append(rec)
    by = collections.Counter((r["status"], r.get("readable_kind", "")) for r in results)
    by_layout = collections.Counter((r.get("format", ""), r.get("mode", ""),
                                     r["status"]) for r in results)
    failures = [r for r in results if r["status"] != "verified"]
    return {
        "sampled": len(results),
        "passed": len(results) - len(failures),
        "failed": len(failures),
        "by_status_kind": {f"{k[0]}/{k[1]}": v for k, v in by.most_common()},
        "by_layout_codec_status": [
            {"format": k[0], "mode": k[1], "status": k[2], "textures": v}
            for k, v in by_layout.most_common()],
        "failures": failures[:40],
        "results": results,
    }


def regression_check(package: str, census: list[dict], classify: list[dict],
                     *, samples: int = 12,
                     anchor_path: str | None = None) -> dict:
    """Sparse reader vs the pre-existing whole-chain reader on ``ok`` rows."""
    cls = index_by_key(classify)
    rows = [r for r in census
            if cls.get(_row_key(r), {}).get("status") == "ok"]
    rows = sorted(rows, key=lambda r: hashlib.sha256(_row_key(r).encode()).hexdigest())
    rows = rows[:samples]
    checked = []
    for row in rows:
        c = cls[_row_key(row)]
        info = tx.texture_from_entries(
            package, row["shard"], int(row["first_entry"]), int(row["end_entry"]),
            int(row["width"]), int(row["height"]),
            [row.get("desc0", ""), row.get("desc1", ""),
             row.get("desc2", ""), row.get("desc3", "")])
        data = tx.payload(info)
        fmt = FORMATS[c["codec"]]
        s = surface(int(row["width"]), int(row["height"]), fmt.block_width,
                    fmt.block_height, fmt.bytes_per_block, c["mode"],
                    int(c["mips"]), int(c["slices"]))
        old = s.decode_mip(data, 0, 0)
        from ttpftool.core import TTPF
        path = os.path.join(package, row["shard"].replace("/", os.sep))
        with TTPF(path) as table:
            plan = sparse.plan_from_row(table, row, c)
            new = sparse.gather_level(plan, table, 0, 0)
        checked.append({"key": _row_key(row),
                        "equal": old == new,
                        "sha256": hashlib.sha256(new).hexdigest()})
    anchor = (anchor_check(package, census, classify, anchor_path)
              if anchor_path else None)
    return {
        "samples": len(checked),
        "equal": sum(1 for c in checked if c["equal"]),
        "all_equal": all(c["equal"] for c in checked) and (
            anchor is None or anchor.get("equal", False)),
        "anchor": anchor,
        "rows": checked,
    }


def anchor_check(package: str, census: list[dict], classify: list[dict],
                 anchor_path: str) -> dict:
    """Compare a fresh decode of the wrapper diffuse against a stored PNG.

    The stored PNG was produced by the previous descriptor pass in a separate
    run, so an equal pixel array is an independent regression anchor for the
    4 KiB BC7 path.
    """
    from PIL import Image
    from ttpftool.core import TTPF

    cls = index_by_key(classify)
    key = "data/ttdb/vfx/ttdb_vfx.ttpf#835"
    row = next((r for r in census if _row_key(r) == key), None)
    if row is None or not os.path.exists(anchor_path):
        return {"path": anchor_path, "available": False, "equal": False}
    c = cls[key]
    path = os.path.join(package, row["shard"].replace("/", os.sep))
    with TTPF(path) as table:
        plan = sparse.plan_from_row(table, row, c)
        linear = sparse.gather_level(plan, table, 0, 0)
        fmt = FORMATS[plan.format]
        mip = plan.surface.mips[0]
        rgba = decode_linear(fmt, linear, mip.width * fmt.block_width,
                             mip.height * fmt.block_height)
    old = np.asarray(Image.open(anchor_path).convert("RGBA"))
    equal = old.shape == rgba.shape and bool(np.array_equal(old, rgba))
    return {
        "path": anchor_path,
        "available": True,
        "equal": equal,
        "sha256": hashlib.sha256(rgba.tobytes()).hexdigest(),
        "anchor_shape": list(old.shape),
        "decoded_shape": list(rgba.shape),
    }


# ---------------------------------------------------------------------------
# controls
# ---------------------------------------------------------------------------
class _TruncatedTable:
    """Read-only table wrapper that shortens one record's stored bytes."""

    def __init__(self, table, entry: int, cut: int):
        self._table = table
        self._entry = entry
        self._cut = cut

    def read_at(self, offset: int, length: int) -> bytes:
        raw = self._table.read_at(offset, length)
        return raw[:-self._cut] if len(raw) > self._cut else b""

    def __getattr__(self, name):
        return getattr(self._table, name)


def controls(package: str, census: list[dict], classify: list[dict]) -> dict:
    """Fail-closed controls for the size, coverage and truncation gates."""
    cls = index_by_key(classify)
    from ttpftool.core import TTPF

    size_refusals = []
    skipped_same_size = 0
    # A wrong tile size (4 KiB vs 64 KiB) must not fit the surface size.  Rows
    # whose two modes happen to have the same AddrLib size are not
    # discriminating and are counted separately rather than claimed.
    for want_mode, wrong_mode in (("SW_4K_S", "SW_64K_D"),
                                  ("SW_64K_D", "SW_4K_S")):
        taken = 0
        for row in census:
            if taken >= 6:
                break
            c = cls.get(_row_key(row))
            if not c or c.get("readable_kind") not in ("full", "base", "lower"):
                continue
            if c.get("mode") != want_mode:
                continue
            fmt = FORMATS.get(c.get("codec"))
            if fmt is None:
                continue
            try:
                wrong = surface(int(row["width"]), int(row["height"]),
                                fmt.block_width, fmt.block_height,
                                fmt.bytes_per_block, wrong_mode,
                                int(c["mips"]), int(c["slices"]))
            except Unsupported:
                size_refusals.append({"mode": wrong_mode, "refused": True,
                                      "reason": "surface refused"})
                taken += 1
                continue
            if wrong.size == int(row["span"]):
                skipped_same_size += 1
                continue
            try:
                sparse.check_surface_size(fmt, int(row["width"]), int(row["height"]),
                                          wrong_mode, int(c["mips"]),
                                          int(c["slices"]), int(row["span"]))
                refused = False
            except sparse.Refused:
                refused = True
            size_refusals.append({
                "key": _row_key(row), "declared_mode": want_mode,
                "wrong_mode": wrong_mode,
                "declared_span": int(row["span"]),
                "wrong_surface": wrong.size,
                "refused": refused,
            })
            taken += 1
    # Wrong mip count / slice count: the same size gate must refuse.
    layout_refusals = []
    skipped_layout_same_size = 0
    for label, d_mips, d_slices in (("wrong_mips", -1, 0),
                                    ("wrong_slices", 0, 1)):
        taken = 0
        for row in census:
            if taken >= 4:
                break
            c = cls.get(_row_key(row))
            if not c or c.get("readable_kind") not in ("full", "base", "lower"):
                continue
            fmt = FORMATS.get(c.get("codec"))
            if fmt is None:
                continue
            mips = int(c["mips"]) + d_mips
            slices = int(c["slices"]) + d_slices
            if mips < 1:
                continue
            try:
                alt = surface(int(row["width"]), int(row["height"]),
                              fmt.block_width, fmt.block_height,
                              fmt.bytes_per_block, c["mode"], mips, slices)
            except Unsupported:
                continue
            # Compare against the true declared span so a coincidental equal
            # size is reported instead of claimed as a refusal.
            if alt.size == int(row["span"]):
                skipped_layout_same_size += 1
                continue
            try:
                sparse.check_surface_size(fmt, int(row["width"]),
                                          int(row["height"]), c["mode"],
                                          mips, slices, int(row["span"]))
                refused = False
            except sparse.Refused:
                refused = True
            layout_refusals.append({
                "key": _row_key(row), "control": label,
                "declared_mips": int(c["mips"]), "declared_slices": int(c["slices"]),
                "tested_mips": mips, "tested_slices": slices,
                "declared_span": int(row["span"]), "tested_surface": alt.size,
                "refused": refused,
            })
            taken += 1

    # Truncated record: physically shorten the first record a level needs.
    truncation = []
    for row in census:
        c = cls.get(_row_key(row))
        if not c or c.get("readable_kind") not in ("full", "base"):
            continue
        path = os.path.join(package, row["shard"].replace("/", os.sep))
        with TTPF(path) as table:
            try:
                plan = sparse.plan_from_row(table, row, c)
            except (sparse.Refused, Unsupported, ValueError):
                continue
            level = 0
            slice_index = next(sl for sl, lv in
                               plan.readable_levels().items() if level in lv)
            lo, hi = plan.level_bounds(level, slice_index)
            seg = next((s for s in plan.segments
                        if s.codec == "zlib" and s.decoded_end > lo
                        and s.decoded_offset < hi), None)
            if seg is None:
                continue
            for cut in (1, 16):
                try:
                    plan2 = sparse.plan_from_row(table, row, c)
                    sparse.gather_level(plan2, _TruncatedTable(table, seg.entry, cut),
                                        level, slice_index)
                    verdict = {"refused": False}
                except sparse.Refused as exc:
                    verdict = {"refused": True, "reason": exc.reason}
                truncation.append({"key": _row_key(row), "cut_bytes": cut,
                                   **verdict})
            if len(truncation) >= 6:
                break
    # Index overclaim: the same bytes against a declared size one byte larger.
    overclaim = []
    for row in census:
        c = cls.get(_row_key(row))
        if not c or c.get("readable_kind") != "full":
            continue
        path = os.path.join(package, row["shard"].replace("/", os.sep))
        with TTPF(path) as table:
            try:
                plan = sparse.plan_from_row(table, row, c)
            except (sparse.Refused, Unsupported, ValueError):
                continue
            seg = next(s for s in plan.segments if s.codec == "zlib")
            seg.decoded_size += 1
            try:
                plan.read_range(table, seg.decoded_offset,
                                min(seg.decoded_end, plan.total_size))
                overclaim.append({"key": _row_key(row), "refused": False})
            except sparse.Refused as exc:
                overclaim.append({"key": _row_key(row), "refused": True,
                                  "reason": exc.reason})
            if len(overclaim) >= 4:
                break
    return {
        "wrong_tile_size": {"cases": size_refusals,
                            "skipped_same_size": skipped_same_size,
                            "all_refused": bool(size_refusals) and
                            all(x["refused"] for x in size_refusals)},
        "truncated_record": {"cases": truncation,
                             "all_refused": all(x["refused"] for x in truncation)},
        "index_overclaim": {"cases": overclaim,
                            "all_refused": all(x["refused"] for x in overclaim)},
        "wrong_mips_or_slices": {
            "cases": layout_refusals,
            "skipped_same_size": skipped_layout_same_size,
            "all_refused": bool(layout_refusals) and
            all(x["refused"] for x in layout_refusals),
        },
        "note": ("SW_4K vs SW_64K changes the AddrLib surface size, so the size "
                 "gate refuses it.  SW_64K_S vs SW_64K_D have the same size; that "
                 "choice rests on the descriptor nibble and the existing content "
                 "A/B controls, not on a size gate."),
    }


# ---------------------------------------------------------------------------
# dependencies
# ---------------------------------------------------------------------------
def decode_dependencies(package: str, deps_path: str, census: list[dict] | None,
                        classify: list[dict], outdir: str) -> dict:
    cls = index_by_key(classify)
    rows = {_row_key(r): r for r in (census or [])}
    entries = load_dependencies(deps_path)
    os.makedirs(outdir, exist_ok=True)
    results = []
    for item in entries:
        key = f"{item['shard']}#{item['ordinal']}"
        # A dependency file names a descriptor ordinal; the census and classify
        # keys use the same ordinal, so both joins are exact.
        c = cls.get(key)
        row = rows.get(key)
        if row is None and c is not None:
            row = census_row_for_ordinal(package, item["shard"],
                                         int(item["ordinal"]))
        if c is None or row is None:
            results.append({"label": item["label"], "key": key,
                            "status": "refused",
                            "reason": "descriptor ordinal is not in the census"})
            continue
        rec = decode_texture_sparse(package, row, c, outdir, label=item["label"])
        rec["evidence"] = item.get("evidence", "")
        rec["requested"] = item
        results.append(rec)
    return {
        "manifest": deps_path,
        "entries": len(results),
        "verified": sum(1 for r in results if r["status"] == "verified"),
        "refused": sum(1 for r in results if r["status"] != "verified"),
        "results": results,
    }


def census_row_for_ordinal(package: str, shard: str, ordinal: int) -> dict | None:
    """Reconstruct the census fields for one descriptor without the census file.

    Uses only the public RDS5/ETPF reader.  Kept as a fallback for dependency
    manifests so the scene harness does not have to pass a 58 MB census.
    """
    from ttpftool.core import TTPF
    from ttpftool.logical import LogicalIndex, logical_offset
    from ttpftool.texture_index import iter_textures

    path = os.path.join(package, shard.replace("/", os.sep))
    with TTPF(path) as table:
        logical = LogicalIndex(table)
        for tex in iter_textures(table, logical):
            if tex.ordinal != ordinal:
                continue
            span = (logical_offset(table.entries[tex.end_entry - 1])
                    - logical_offset(table.entries[tex.first_entry - 1]))
            words = [f"0x{w:08x}" for w in tex.words]
            return {
                "shard": shard, "ordinal": str(ordinal),
                "width": str(tex.width), "height": str(tex.height),
                "span": str(span), "first_entry": str(tex.first_entry),
                "end_entry": str(tex.end_entry),
                "desc0": words[0], "desc1": words[1],
                "desc2": words[2], "desc3": words[3],
                "layout_mips": "", "slices": "",
            }
    return None


# ---------------------------------------------------------------------------
# top-level JSON
# ---------------------------------------------------------------------------
def build_run_json(*, package: str, census_path: str, classify_path: str,
                   census: list[dict], classify: list[dict],
                   heldout: dict, regression: dict, control: dict,
                   dependencies: dict | None, artifacts: dict,
                   commands: list[str]) -> dict:
    agg = aggregate(census, classify)
    failures = heldout["failed"]
    gates_ok = (heldout["passed"] > 0 and failures == 0
                and control["wrong_tile_size"]["all_refused"]
                and control["truncated_record"]["all_refused"]
                and control["index_overclaim"]["all_refused"]
                and control["wrong_mips_or_slices"]["all_refused"]
                and regression["all_equal"])
    supported = [
        {"rule": "full plain chain (all levels in zlib records)",
         "label": "verified", "textures": agg["after"]["full_chain"]},
        {"rule": ("base level lies entirely inside zlib records; lower levels "
                  "may be BCPack"),
         "label": "verified" if failures == 0 else "candidate",
         "textures": agg["readable_classes"].get("base", 0)},
        {"rule": ("lower levels lie entirely inside zlib records; base level "
                  "is BCPack (base cannot be decoded)"),
         "label": "verified" if failures == 0 else "candidate",
         "textures": agg["readable_classes"].get("lower", 0)},
        {"rule": "descriptor DXGI code in bits 3-9, layout nibble 0 -> "
                 "SW_64K_D, 1-3 -> SW_4K_S", "label": "verified",
         "source": "extract/detile-descriptor-2026-11-21"},
        {"rule": ("uncompressed A8 / RGBA8 / BGRA8: the DXGI descriptor states "
                  "the element order and the AddrLib surface size is exact"),
         "label": "verified" if failures == 0 else "candidate",
         "textures": (agg["by_format"].get("A8", 0)
                      + agg["by_format"].get("RGBA8", 0)
                      + agg["by_format"].get("BGRA8", 0))},
    ]
    refused = [
        {"kind": "opaque_base_no_plain_level",
         "textures": agg["by_status_readable_kind"].get("opaque/none", 0),
         "reason": "every level used by the texture overlaps a BCPack page"},
        {"kind": "opaque_partial_plain_but_no_readable_level",
         "textures": agg["by_status_readable_kind"].get("opaque/refused", 0),
         "reason": "the readable-level plan could not be proven"},
        {"kind": "unconfirmed_layout",
         "textures": agg["by_status"].get("unconfirmed_layout", 0),
         "reason": "layout nibble 9-12; the 4 KiB fit is not a confirmed rule"},
        {"kind": "corrupt_or_truncated_plain_record",
         "textures": (agg["by_status_readable_kind"].get("partial/none", 0)
                      + agg["by_status_readable_kind"].get("partial/refused", 0)),
         "reason": "zlib tag but no proven level (page does not inflate to its "
                   "logical size, or the layout is not exact)"},
    ]
    unsupported = [
        {"kind": "unsupported_codec",
         "textures": agg["by_status"].get("unsupported_codec", 0),
         "codecs": "BC2, BC6H"},
        {"kind": "unresolved_layout",
         "textures": agg["by_status"].get("unresolved_layout", 0),
         "codecs": "R8, RG8, R16, R16F, RGBA16, RGBA16F, R32F, RGBA32F "
                   "(A8/RGBA8/BGRA8 are now verified)"},
        {"kind": "no_layout",
         "textures": agg["by_status"].get("no_layout", 0)},
    ]
    return {
        "schema": "target-title.texture.run/1",
        "generated_at_utc": _iso_now(),
        "status": "ok" if gates_ok else "partial",
        "package": package,
        "package_read_only": True,
        "scope": {
            "census": census_path, "census_sha256": sha256_file(census_path),
            "classify": classify_path, "classify_sha256": sha256_file(classify_path),
            "rows": agg["rows"],
        },
        "plain_textures": {
            "total": agg["rows"],
            "before": agg["before"],
            "after": agg["after"],
            "readable_fraction": agg["readable_fraction"],
            "full_chain_fraction": agg["full_chain_fraction"],
            "by_readable_kind": agg["by_readable_kind"],
            "by_status_readable_kind": agg["by_status_readable_kind"],
            "readable_classes": agg["readable_classes"],
            "readable_by_layout_codec": agg["readable_by_layout_codec"],
            "by_layout_codec": agg["by_layout_codec"],
            "heldout": {
                "split": "calibration = maps_0_7; every other shard is held out",
                "sampled": heldout["sampled"],
                "passed": heldout["passed"],
                "failed": heldout["failed"],
                "by_status_kind": heldout["by_status_kind"],
                "by_layout_codec_status": heldout.get("by_layout_codec_status", []),
                "failures": heldout["failures"],
            },
            "regression": regression,
        },
        "supported": supported,
        "refused": refused,
        "unsupported": unsupported,
        "controls": control,
        "dependencies": dependencies,
        "artifacts": artifacts,
        "commands": commands,
    }
