"""Material-case texture dependency manifest for the verified plain-texture path.

Inputs are the read-only material-pipeline record
(``extract/material-pipeline/material-run.json`` and each case's
``*.metadata.json``) plus the stored material graph
(``extract/asset-dependencies/dependencies.tsv``).  The stored graph is what
recovers *every* declared slot; the material-run JSON only persists the albedo
and bump slots it previewed.

For every slot this module:

* resolves the stored TTDB descriptor (shard + ordinal) and checks its identity
  against the descriptor words in the material evidence;
* builds the ``sparse`` level plan and decodes every independently readable
  (slice, level);
* writes PNG, a raw row-major block ``.bin`` and a DDS mip chain (when level 0
  is readable) under ``<outdir>/<case>/<slot>/``;
* records the exact reason a slot is unavailable: ``bcpack_opaque``,
  ``no_descriptor``, ``unresolved_layout``, ``ambiguous`` or
  ``descriptor_mismatch``;
* runs independent re-reads, round trips, a descriptor-identity check, the
  material-run page-hash cross-check, and negative controls (wrong descriptor
  word, wrong descriptor index, wrong layout).

Nothing here decodes BCPack.  A slot whose base level is BCPack is marked
unavailable; a slot with only lower levels readable is marked ``lower_only``
and is never usable as a diffuse or bump base.
"""
from __future__ import annotations

import csv
import hashlib
import json
import os
import re
import sys
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(
    os.path.abspath(__file__))), "ttpf"))

import numpy as np  # noqa: E402

import sparse  # noqa: E402
import texture as tx  # noqa: E402
import texture_run as tr  # noqa: E402
from formats import FORMATS, build_dds, decode_linear  # noqa: E402
from gfx10 import Unsupported, surface  # noqa: E402

DEFAULT_MATERIAL_RUN = r".\extract\material-pipeline\material-run.json"
DEFAULT_DEPS_TSV = r".\extract\asset-dependencies\dependencies.tsv"

SLOT_RE = re.compile(r"^slot\s+(\d+)", re.IGNORECASE)


def _key(shard: str, ordinal: int) -> str:
    return f"{shard}#{ordinal}"


def _load_tsv(path: str) -> list[dict]:
    with open(path, encoding="utf-8") as f:
        return list(csv.DictReader(f, delimiter="\t"))


def _metadata_path(material_run: str, case: str) -> str:
    return os.path.join(os.path.dirname(os.path.abspath(material_run)), case,
                        f"{case}.metadata.json")


def _load_case_metadata(material_run: str, case: str) -> dict:
    path = _metadata_path(material_run, case)
    if not os.path.exists(path):
        return {}
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def _slot_notes(meta: dict) -> dict:
    """Map slot number -> the stored 'missing' note for that slot."""
    out = {}
    for text in (meta.get("case", {}) or {}).get("missing", []) or []:
        match = SLOT_RE.match(text)
        if match:
            out[int(match.group(1))] = text
    return out


def _role_for(slot: int, params: list, meta: dict) -> str:
    cfg = (meta.get("case", {}) or {})
    if (cfg.get("albedo") or {}).get("slot") == slot:
        return "albedo"
    if (cfg.get("bump") or {}).get("slot") == slot:
        return "bump"
    names = " ".join(params or []).lower()
    if "diffuse" in names or "albedo" in names:
        return "albedo"
    if "bump" in names or "normal" in names:
        return "bump"
    if "specular" in names:
        return "specular"
    return f"slot{slot}"


def _register_for(slot: int, persisted: dict, meta: dict) -> str:
    if persisted.get("register"):
        return persisted["register"]
    cfg = (meta.get("case", {}) or {})
    for role in ("albedo", "bump"):
        if (cfg.get(role) or {}).get("slot") == slot:
            item = cfg.get(role)
            prefix = "t"
            return f"{prefix}{item.get('reg')} space={item.get('space')}"
    return ""


def _transport_for(slot: int, persisted: dict, meta: dict) -> str:
    if persisted.get("transport"):
        return persisted["transport"]
    cfg = (meta.get("case", {}) or {})
    for role in ("albedo", "bump"):
        item = cfg.get(role)
        if item and item.get("slot") == slot:
            return item.get("transport", "")
    return ""


def replay_material_slots(package: str, deps_tsv: str, material: str):
    """Recover every declared slot with the public TTFP material resolver."""
    try:
        from replay_material import material_slots, resolve
    except Exception as exc:  # pragma: no cover - environment guard
        return None, None, f"resolver_import_failed: {exc}"
    if not os.path.exists(deps_tsv):
        return None, None, f"dependencies_tsv_missing: {deps_tsv}"
    try:
        slots, effects = material_slots(Path(deps_tsv), material)
        results, audit = resolve(Path(package), slots)
        return results, (effects, audit), None
    except Exception as exc:
        return None, None, f"resolver_failed: {exc}"


def descriptor_at(package: str, shard: str, ordinal: int) -> dict | None:
    """Read one ETPF descriptor from the shard (public parser, read-only)."""
    from ttpftool.core import TTPF
    from ttpftool.logical import LogicalIndex
    from ttpftool.texture_index import iter_textures

    path = os.path.join(package, shard.replace("/", os.sep))
    with TTPF(path) as table:
        logical = LogicalIndex(table)
        for tex in iter_textures(table, logical):
            if tex.ordinal != ordinal:
                continue
            return {
                "shard": shard, "ordinal": ordinal,
                "words": [f"0x{w:08x}" for w in tex.words],
                "width": tex.width, "height": tex.height,
                "first_entry": tex.first_entry, "end_entry": tex.end_entry,
                "descriptor_offset": tex.descriptor_offset,
            }
    return None


def verify_descriptor(package: str, match: dict) -> dict:
    """Compare the stored descriptor words with the material evidence."""
    shard = match["shard"]
    ordinal = int(match["descriptor_index"])
    expected = [w.lower() for w in match.get("descriptor_words", [])]
    found = descriptor_at(package, shard, ordinal)
    if found is None:
        return {"ok": False, "reason": "descriptor_not_found",
                "shard": shard, "ordinal": ordinal}
    if [w.lower() for w in found["words"]] != expected:
        return {"ok": False, "reason": "descriptor_mismatch",
                "expected": expected, "found": found["words"]}
    return {"ok": True, "reason": "", "descriptor": found}


def _reason_for_status(status: str, readable_kind: str, note: str) -> tuple[str, str]:
    if status == "unresolved_layout":
        return ("unresolved_layout",
                "descriptor element layout is not verified in the plain path"
                + (f"; stored note: {note}" if note else ""))
    if status == "unsupported_codec":
        return ("unsupported_codec",
                "descriptor codec has no verified decoder in the plain path"
                + (f"; stored note: {note}" if note else ""))
    if status == "unconfirmed_layout":
        return ("unconfirmed_layout",
                "descriptor layout nibble is not confirmed"
                + (f"; stored note: {note}" if note else ""))
    if status == "no_layout":
        return ("no_layout", "no AddrLib surface fits the declared span")
    if readable_kind in ("none", ""):
        return ("bcpack_opaque",
                "every level overlaps a BCPack page; BCPack is not decoded"
                + (f"; stored note: {note}" if note else ""))
    return ("", "")


def is_contiguous_prefix(levels: list[int]) -> bool:
    return bool(levels) and levels == list(range(len(levels)))


def decode_slot(package: str, case: str, case_meta: dict, slot: dict,
                census: dict, classify: dict, outdir: str,
                material: str, deps_tsv: str, audit: dict | None) -> dict:
    """Decode one material slot and write its per-slot manifest + files."""
    from ttpftool.core import TTPF

    index = int(slot["slot"])
    params = slot.get("parameters", []) or []
    role = _role_for(index, params, case_meta)
    notes = _slot_notes(case_meta)
    note = notes.get(index, "")
    rec = {
        "schema": "target-title.material.texture-dep/1",
        "case": case,
        "case_kind": (case_meta.get("case", {}) or {}).get("kind", ""),
        "case_material": material,
        "slot": index,
        "slot_name": role,
        "parameters": params,
        "register": _register_for(index, slot, case_meta),
        "transport": _transport_for(index, slot, case_meta),
        "slot_status": slot.get("status", ""),
        "keys": slot.get("keys", []),
        "shard": None,
        "descriptor_index": None,
        "descriptor_offset": None,
        "width": None,
        "height": None,
        "layout": None,
        "codec": None,
        "mips": None,
        "slices": None,
        "readable_kind": "",
        "sha256": None,
        "available": False,
        "verified": False,
        "usable_as_diffuse": False,
        "usable_as_bump": False,
        "usable_as_structured_albedo": False,
        "reason": "",
        "reason_code": "",
        "levels": [],
        "checks": {},
    }
    if slot.get("status") != "matched" or not slot.get("matches"):
        rec["reason_code"] = "no_descriptor" if slot.get("status") == "unresolved" else slot.get("status", "unresolved")
        rec["reason"] = ("no TTDB descriptor match for the stored key pair"
                         + (f"; stored note: {note}" if note else ""))
        return rec
    if len(slot["matches"]) != 1:
        rec["reason_code"] = "ambiguous"
        rec["reason"] = f"{len(slot['matches'])} TTDB descriptor matches"
        return rec

    match = slot["matches"][0]
    key = _key(match["shard"], int(match["descriptor_index"]))
    rec.update({
        "shard": match["shard"],
        "descriptor_index": int(match["descriptor_index"]),
        "descriptor_offset": match.get("descriptor_offset"),
        "descriptor_words": match.get("descriptor_words", []),
        "descriptor_pages": [
            {k: p.get(k) for k in ("index", "file_offset", "stored_bytes",
                                   "logical_offset", "decoded_bytes", "tag",
                                   "codec")}
            for p in match.get("pages", [])],
        "width": int(match.get("width") or 0),
        "height": int(match.get("height") or 0),
    })
    identity = verify_descriptor(package, match)
    rec["checks"]["descriptor_identity"] = identity
    if not identity["ok"]:
        rec["reason_code"] = "descriptor_mismatch"
        rec["reason"] = f"descriptor identity check failed: {identity['reason']}"
        return rec

    row = census.get(key)
    if row is None:
        row = tr.census_row_for_ordinal(package, match["shard"],
                                        int(match["descriptor_index"]))
    if row is None:
        rec["reason_code"] = "not_in_census"
        rec["reason"] = "descriptor is not present in the supplied census"
        return rec
    c = classify.get(key, {})
    status = c.get("status", "")
    readable = c.get("readable_kind", "")
    fmt = c.get("codec") or c.get("format") or row.get("format") or ""
    mode = c.get("mode") or row.get("mode") or ""
    mips = int(float(c.get("mips") or row.get("layout_mips") or 0))
    slices = int(float(c.get("slices") or row.get("slices") or 1))
    rec.update({
        "width": int(row["width"]), "height": int(row["height"]),
        "span": int(row["span"]), "layout": mode, "codec": fmt,
        "mips": mips, "slices": slices,
        "census_status": status,
        "readable_kind": readable,
        "first_entry": int(row["first_entry"]),
        "end_entry": int(row["end_entry"]),
    })
    if status not in ("ok", "partial", "opaque"):
        code, reason = _reason_for_status(status, readable, note)
        rec["reason_code"] = code
        rec["reason"] = reason
        rec["readable_kind"] = readable or status
        # A raw page-hash check is still useful (it is not a texture decode).
        stem = tr._safe_name(f"{case}_slot{index}_{role}")
        rec["raw_pages"] = _raw_page_check(package, row, match, rec,
                                           outdir=outdir, stem=stem)
        return rec

    os.makedirs(outdir, exist_ok=True)
    path = os.path.join(package, row["shard"].replace("/", os.sep))
    try:
        with TTPF(path) as table:
            plan = sparse.plan_texture(
                table, row["shard"], int(row["first_entry"]),
                int(row["end_entry"]), int(row["width"]), int(row["height"]),
                fmt, mode, mips, slices)
            rec.update({
                "decoded_surface_bytes": plan.total_size,
                "records": len(plan.segments),
                "record_codecs": dict(_counter(s.codec for s in plan.segments)),
            })
            rec["checks"]["size_gate"] = {
                "ok": plan.total_size == int(row["span"]),
                "surface_bytes": plan.total_size,
                "declared_span": int(row["span"]),
            }
            summary = plan.summary(table, verify=True)
            rec.update({
                "readable_kind": summary["kind"],
                "readable_pairs": summary["readable_pairs"],
                "readable_total_pairs": summary["total_pairs"],
                "readable_levels": summary["levels"],
                "readable_base_slices": summary["base_slices"],
            })
            if summary["kind"] == "none":
                code, reason = _reason_for_status(status, "none", note)
                rec["reason_code"] = code or "bcpack_opaque"
                rec["reason"] = reason or "no level is fully plain"
                stem = tr._safe_name(f"{case}_slot{index}_{role}")
                rec["raw_pages"] = _raw_page_check(package, row, match, rec,
                                                   outdir=outdir, stem=stem)
                return rec
            levels = []
            level_dir = outdir
            stem = tr._safe_name(f"{case}_slot{index}_{role}")
            pairs = [(sl, lv) for sl in sorted(summary["per_slice"])
                     for lv in summary["per_slice"][sl]]
            for sl, lv in pairs:
                mip = plan.surface.mips[lv]
                width = mip.width * FORMATS[fmt].block_width
                height = mip.height * FORMATS[fmt].block_height
                linear = sparse.gather_level(plan, table, lv, sl)
                rt = tr.roundtrip_gate(plan, table, linear, lv, sl)
                rec["checks"].setdefault("roundtrip", []).append(
                    {"slice": sl, "level": lv, "ok": rt["ok"],
                     "reason": rt["reason"]})
                rgba = decode_linear(FORMATS[fmt], linear, width, height)
                base = f"{stem}_S{sl:02d}_L{lv:02d}_{width}x{height}_{fmt}"
                png = os.path.join(level_dir, base + ".png")
                bin_path = os.path.join(level_dir, base + ".bin")
                from PIL import Image
                Image.fromarray(rgba).save(png)
                with open(bin_path, "wb") as f:
                    f.write(linear)
                levels.append({
                    "slice": sl, "level": lv,
                    "width": width, "height": height,
                    "bytes": len(linear),
                    "sha256": hashlib.sha256(linear).hexdigest(),
                    "rgba_sha256": hashlib.sha256(rgba.tobytes()).hexdigest(),
                    "png": png, "bin": bin_path,
                })
            rec["levels"] = levels
            # Contiguous plain prefix (slice 0 only) -> DDS.
            avail0 = summary["per_slice"].get(0, [])
            if is_contiguous_prefix(avail0) and FORMATS[fmt].bytes_per_block != 1:
                mips_bytes = [sparse.gather_level(plan, table, lv, 0)
                              for lv in avail0]
                dds = build_dds(FORMATS[fmt], plan.width, plan.height, mips_bytes)
                dds_path = os.path.join(level_dir, stem + "_S00_mipchain.dds")
                with open(dds_path, "wb") as f:
                    f.write(dds)
                rec["dds"] = dds_path
                rec["dds_levels"] = avail0
            # Independent re-read: fresh file handle, fresh plan, same bytes.
            with TTPF(path) as table2:
                plan2 = sparse.plan_texture(
                    table2, row["shard"], int(row["first_entry"]),
                    int(row["end_entry"]), int(row["width"]), int(row["height"]),
                    fmt, mode, mips, slices)
                if levels:
                    picked = levels[0]
                    again = sparse.gather_level(plan2, table2, picked["level"],
                                                picked["slice"])
                    same = hashlib.sha256(again).hexdigest() == picked["sha256"]
                    rec["checks"]["independent_reread"] = {
                        "ok": same, "slice": picked["slice"],
                        "level": picked["level"],
                        "sha256": picked["sha256"]}
            base = next((lv for lv in levels if lv["level"] == 0), levels[0])
            rec["sha256"] = base["sha256"]
            rec["sha256_level"] = {"slice": base["slice"], "level": base["level"]}
            rec["base_png"] = base["png"]
            rec["base_bin"] = base["bin"]
            rec["base_rgba_sha256"] = base["rgba_sha256"]
            rec["available"] = True
            rec["verified"] = (rec["checks"].get("size_gate", {}).get("ok", False)
                               and all(x["ok"] for x in rec["checks"].get("roundtrip", []))
                               and rec["checks"].get("independent_reread", {}).get("ok", False)
                               and identity["ok"])
            base_readable = any(lv["level"] == 0 for lv in levels)
            rec["base_readable"] = base_readable
            if rec["readable_kind"] == "lower":
                rec["role_label"] = "lower_only"
            if fmt == "A8" and rec.get("transport") == "structured":
                # The descriptor and the AddrLib size gate prove the A8 surface;
                # the material plan consumes it as a 64x64 structured cell
                # buffer.  Demonstrate the decoded page and a derived 64x64
                # cell-mean view, but do not claim a texel-to-albedo mapping.
                base_level = next((lv for lv in levels if lv["level"] == 0), None)
                if base_level is not None and base_readable:
                    linear = np.frombuffer(
                        open(base_level["bin"], "rb").read(), dtype=np.uint8)
                    w, h = base_level["width"], base_level["height"]
                    arr = linear.reshape(h, w)
                    gray = np.stack([arr, arr, arr], axis=-1)
                    gray_png = os.path.join(
                        level_dir, stem + "_A8_alpha_preview.png")
                    from PIL import Image
                    Image.fromarray(gray).save(gray_png)
                    cell = 64
                    if w % cell == 0 and h % cell == 0:
                        cells = arr.reshape(cell, h // cell, cell, w // cell).mean((1, 3))
                        cell_img = np.clip(cells, 0, 255).astype(np.uint8)
                        cell_img = np.stack([cell_img, cell_img, cell_img], axis=-1)
                        cell_png = os.path.join(
                            level_dir, stem + "_A8_cells64_preview.png")
                        Image.fromarray(cell_img).save(cell_png)
                        rec["structured_albedo"] = {
                            "label": "DERIVED_STRUCTURED_CELL_PREVIEW",
                            "cells": cell,
                            "cell_texels": [w // cell, h // cell],
                            "alpha_preview_png": gray_png,
                            "cells_preview_png": cell_png,
                            "rule": "64x64 cell means of the decoded A8 base level; "
                                    "the structured cell semantics are not decoded",
                        }
                    rec["usable_as_structured_albedo"] = bool(
                        rec["verified"] and base_readable)
                    rec["role_label"] = "structured_albedo_a8"
            if role == "albedo" and not rec.get("role_label") == "structured_albedo_a8":
                rec["usable_as_diffuse"] = rec["verified"] and base_readable
            if role == "bump":
                rec["usable_as_bump"] = rec["verified"] and base_readable
            rec["reason_code"] = "" if rec["verified"] else "check_failed"
            rec["reason"] = "" if rec["verified"] else "one or more decode gates failed"
            rec["raw_pages"] = _raw_page_check(package, row, match, rec)
    except (sparse.Refused, Unsupported, ValueError, OSError, KeyError) as exc:
        rec["available"] = False
        rec["verified"] = False
        rec["reason_code"] = getattr(exc, "reason", "decode_failed")
        rec["reason"] = f"{type(exc).__name__}: {exc}"[:400]
    return rec


def _counter(items):
    out = {}
    for item in items:
        out[item] = out.get(item, 0) + 1
    return out


def _raw_page_check(package: str, row: dict, match: dict, rec: dict,
                    outdir: str | None = None, stem: str = "raw") -> dict:
    """Hash the concatenated plain page bytes and compare with the material run.

    With *outdir* the same bytes are also written as ``<stem>_raw_pages.bin``.
    This is the raw zlib-decoded record concatenation, not a de-tiled texture;
    it is useful for a consumer that owns the element layout.
    """
    expected = match.get("source_sha256") or rec.get("source_sha256")
    try:
        info = tx.texture_from_entries(
            package, row["shard"], int(row["first_entry"]), int(row["end_entry"]),
            int(row["width"]), int(row["height"]),
            [row.get("desc0", ""), row.get("desc1", ""),
             row.get("desc2", ""), row.get("desc3", "")])
        data = tx.payload(info)
    except (Unsupported, ValueError, OSError, KeyError) as exc:
        return {"available": False, "reason": str(exc)[:200]}
    digest = hashlib.sha256(data).hexdigest()
    out = {"available": True, "bytes": len(data), "sha256": digest,
           "material_run_sha256": expected,
           "matches_material_run": (digest == expected) if expected else None}
    if outdir:
        os.makedirs(outdir, exist_ok=True)
        path = os.path.join(outdir, f"{stem}_raw_pages.bin")
        with open(path, "wb") as f:
            f.write(data)
        out["bin"] = path
    return out


def _evidence_sha(case: dict, slot_index: int) -> str | None:
    for slot in case.get("material", {}).get("slots", []):
        if int(slot.get("slot", -1)) == slot_index:
            return slot.get("source_sha256")
    return None


def build_case(package: str, case: dict, material_run: str,
               census: dict, classify: dict, outdir: str,
               deps_tsv: str, resolve_graph: bool) -> dict:
    name = case["name"]
    material = case["material"]["offset"]
    meta = _load_case_metadata(material_run, name)
    notes = _slot_notes(meta)
    persisted = {int(s["slot"]): s for s in case["material"].get("slots", [])}
    declared = int(case["material"].get("declared_slots") or len(persisted))
    source = "material-run"
    audit = None
    if resolve_graph:
        replayed, extra, error = replay_material_slots(package, deps_tsv, material)
        if replayed is not None:
            slots = replayed
            source = "replayed"
            audit = extra[1] if extra else None
        else:
            slots = list(persisted.values())
            source = f"material-run ({error})"
    else:
        slots = list(persisted.values())
    by_index = {int(s["slot"]): s for s in slots}
    for i in range(declared):
        by_index.setdefault(i, {"slot": i, "status": "unresolved",
                                "keys": [], "matches": []})
    for index, slot in by_index.items():
        p = persisted.get(index, {})
        if p:
            # keep the material-run evidence attached for page hashes
            slot.setdefault("evidence_source_sha256", p.get("source_sha256"))
            if not slot.get("matches") and p.get("matches"):
                slot["matches"] = p["matches"]
    results = []
    for index in sorted(by_index):
        slot = by_index[index]
        if slot.get("evidence_source_sha256") and slot.get("matches"):
            for hit in slot["matches"]:
                hit.setdefault("source_sha256", slot["evidence_source_sha256"])
        slot_dir = os.path.join(outdir, name, f"slot{index}")
        rec = decode_slot(package, name, meta, slot, census, classify, slot_dir,
                          material, deps_tsv, audit)
        rec["material"] = material
        rec["declared_slots"] = declared
        rec["evidence_sha256"] = _evidence_sha(case, index)
        if rec.get("available") and rec.get("raw_pages", {}).get("available"):
            rec["checks"]["source_sha256"] = {
                "ok": rec["raw_pages"].get("matches_material_run", True),
                "sha256": rec["raw_pages"]["sha256"],
                "material_run_sha256": rec["raw_pages"].get("material_run_sha256"),
            }
        os.makedirs(slot_dir, exist_ok=True)
        with open(os.path.join(slot_dir, "material-texture-deps.json"), "w",
                  encoding="utf-8") as f:
            json.dump(rec, f, indent=2)
        results.append(rec)
    aggregate = {
        "schema": "target-title.material.texture-deps/1",
        "case": name,
        "kind": case.get("kind", ""),
        "material": material,
        "declared_slots": declared,
        "slot_source": source,
        "slots": results,
        "summary": {
            "slots": len(results),
            "available": sum(1 for r in results if r["available"]),
            "verified": sum(1 for r in results if r["verified"]),
            "usable_as_diffuse": [r["slot"] for r in results
                                  if r.get("usable_as_diffuse")],
            "usable_as_bump": [r["slot"] for r in results
                               if r.get("usable_as_bump")],
            "usable_as_structured_albedo": [
                r["slot"] for r in results
                if r.get("usable_as_structured_albedo")],
            "unavailable": [
                {"slot": r["slot"], "name": r["slot_name"],
                 "reason_code": r.get("reason_code", ""),
                 "reason": r.get("reason", "")}
                for r in results if not r["available"]],
        },
    }
    os.makedirs(os.path.join(outdir, name), exist_ok=True)
    with open(os.path.join(outdir, name, "material-texture-deps.json"), "w",
              encoding="utf-8") as f:
        json.dump(aggregate, f, indent=2)
    return aggregate


def _negative_controls(package: str, cases: list[dict], census: dict) -> list[dict]:
    controls = []
    for case in cases:
        name = case["name"]
        slots = [s for s in case.get("material", {}).get("slots", [])
                 if s.get("status") == "matched" and s.get("matches")]
        if not slots:
            continue
        match = slots[0]["matches"][0]
        tampered = dict(match)
        words = list(tampered.get("descriptor_words", []))
        if words:
            value = int(words[0], 16) ^ 1
            words[0] = f"0x{value:08x}"
        tampered["descriptor_words"] = words
        verdict = verify_descriptor(package, tampered)
        controls.append({"case": name, "slot": slots[0]["slot"],
                         "control": "wrong_descriptor_word",
                         "refused": not verdict["ok"],
                         "reason": verdict.get("reason", "")})
        wrong_index = dict(match)
        wrong_index["descriptor_index"] = int(match["descriptor_index"]) + 1
        verdict = verify_descriptor(package, wrong_index)
        controls.append({"case": name, "slot": slots[0]["slot"],
                         "control": "wrong_descriptor_index",
                         "refused": not verdict["ok"],
                         "reason": verdict.get("reason", "")})
        if len(slots) >= 2 and slots[1].get("matches"):
            other = slots[1]["matches"][0]
            wrong_slot = dict(other)
            # A's expected descriptor words against B's shard/ordinal.
            wrong_slot["descriptor_words"] = match.get("descriptor_words", [])
            verdict = verify_descriptor(package, wrong_slot)
            controls.append({"case": name, "slot": slots[1]["slot"],
                             "control": "wrong_slot",
                             "refused": not verdict["ok"],
                             "reason": verdict.get("reason", "")})
        key = _key(match["shard"], int(match["descriptor_index"]))
        row = census.get(key)
        if row and row.get("format"):
            fmt = FORMATS.get(row["format"])
            mips = int(row.get("layout_mips") or 0)
            slices = int(row.get("slices") or 1)
            wrong = "SW_64K_D" if row.get("mode") == "SW_4K_S" else "SW_4K_S"
            try:
                sparse.check_surface_size(fmt, int(row["width"]),
                                          int(row["height"]), wrong, mips,
                                          slices, int(row["span"]))
                refused = False
            except sparse.Refused:
                refused = True
            controls.append({"case": name, "slot": slots[0]["slot"],
                             "control": "wrong_layout",
                             "refused": refused,
                             "tested_mode": wrong,
                             "declared_mode": row.get("mode")})
    return controls


def build_material_deps(package: str, material_run: str, census_path: str,
                        classify_path: str, outdir: str,
                        deps_tsv: str = DEFAULT_DEPS_TSV,
                        cases: list[str] | None = None,
                        resolve_graph: bool = True) -> dict:
    with open(material_run, encoding="utf-8") as f:
        run = json.load(f)
    selected = [c for c in run["cases"]
                if not cases or c["name"] in cases]
    census_rows = _load_tsv(census_path)
    census = {_key(r["shard"], int(r["ordinal"])): r for r in census_rows}
    classify = {r["key"]: r for r in _load_tsv(classify_path)}
    out = []
    for case in selected:
        out.append(build_case(package, case, material_run, census, classify,
                              outdir, deps_tsv, resolve_graph))
    controls = _negative_controls(package, selected, census)
    scene_deps = []
    for case in out:
        for r in case["slots"]:
            if not r.get("verified"):
                continue
            if not (r.get("usable_as_diffuse") or r.get("usable_as_bump")):
                continue
            scene_deps.append({
                "label": f"{case['case']}:slot{r['slot']}_{r['slot_name']}",
                "shard": r["shard"],
                "ordinal": r["descriptor_index"],
                "role": r["slot_name"],
                "png": r.get("base_png"),
                "dds": r.get("dds"),
                "sha256": r.get("sha256"),
            })
    scene_deps_path = os.path.join(outdir, "scene-deps.json")
    with open(scene_deps_path, "w", encoding="utf-8") as f:
        json.dump(scene_deps, f, indent=2)
    doc = {
        "schema": "target-title.material.texture-deps.run/1",
        "generated_at_utc": None,
        "package": package,
        "package_read_only": True,
        "material_run": os.path.abspath(material_run),
        "census": os.path.abspath(census_path),
        "classify": os.path.abspath(classify_path),
        "dependencies_tsv": os.path.abspath(deps_tsv) if resolve_graph else None,
        "cases": out,
        "summary": {
            "cases": len(out),
            "slots": sum(c["summary"]["slots"] for c in out),
            "available": sum(c["summary"]["available"] for c in out),
            "verified": sum(c["summary"]["verified"] for c in out),
            "usable_as_diffuse": {
                c["case"]: c["summary"]["usable_as_diffuse"] for c in out},
            "usable_as_bump": {
                c["case"]: c["summary"]["usable_as_bump"] for c in out},
        },
        "scene_deps": scene_deps_path,
        "scene_deps_entries": scene_deps,
        "checks": {
            "negative_controls": controls,
            "all_negative_controls_refused": bool(controls) and all(
                c["refused"] for c in controls),
        },
        "note": ("BCPack slots are recorded, never decoded.  A lower-only slot "
                 "is not usable as a diffuse or bump base.  The verified plain-"
                 "texture path is unchanged."),
    }
    import datetime
    doc["generated_at_utc"] = datetime.datetime.now(
        datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    os.makedirs(outdir, exist_ok=True)
    with open(os.path.join(outdir, "material-deps.json"), "w",
              encoding="utf-8") as f:
        json.dump(doc, f, indent=2)
    return doc
