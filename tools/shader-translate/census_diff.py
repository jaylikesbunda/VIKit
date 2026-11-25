"""Pure delta reporting for two blocker-census documents.

This module deliberately imports nothing from the decoder or translator so it
can be used by ``tier_summary.py`` (a reporting-only tool) and by the tests
without pulling in ``rdna2``/``translate``.

A census document is the JSON written by ``blocker_census.py``: it has a
``records`` list where every record carries ``sha256``, ``admission``,
``permissive`` and ``blockers``.  ``compare_docs`` compares a baseline against
a current document, restricting the baseline to the programs the current run
actually looked at.  That makes a filtered/targeted census comparable to a
full baseline without pretending the untouched programs disappeared.
"""
from __future__ import annotations

from collections import Counter

TIER_ORDER = ("strict", "experimental", "permissive", "none")
TIER_RANK = {"missing": -1, "none": 0, "permissive": 1, "experimental": 2, "strict": 3}


def tier_of(record):
    """Admission tier of one census record, matching ``record_gate``."""
    admission = record.get("admission")
    if admission == "strict":
        return "strict"
    if admission == "experimental-trig":
        return "experimental"
    if record.get("permissive"):
        return "permissive"
    return "none"


def blocker_counts(record):
    """Per-key instruction/use counts for one record (key -> count)."""
    counts = {}
    for key, entry in (record.get("blockers") or {}).items():
        value = entry.get("count", 1) if isinstance(entry, dict) else 1
        try:
            counts[key] = int(value or 0)
        except (TypeError, ValueError):
            counts[key] = 1
    return counts


def primary_blocker(record):
    """The representative blocker for a record: most uses, then lexical.

    Records without blockers fall back to their admission tier so the
    transition table still shows an admitted program moving out of a gate.
    """
    counts = blocker_counts(record)
    if counts:
        return sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))[0][0]
    return tier_of(record)


def record_key(record):
    """Stable identity for matching baseline and current records."""
    sha = record.get("sha256")
    if sha:
        return sha
    return f"{record.get('offset')}:{record.get('name')}"


def index_records(doc):
    return {record_key(rec): rec for rec in (doc.get("records") or [])}


def tier_counts(doc):
    """Tier counts for a document, from records when present."""
    records = doc.get("records") or []
    if not records:
        return {
            "programs": int(doc.get("programs", 0) or 0),
            "strict": int(doc.get("strict_admissions", 0) or 0),
            "experimental": int(doc.get("experimental_admissions", 0) or 0),
            "permissive": int(doc.get("permissive_admissions", 0) or 0),
            "permissive_total": int(doc.get("permissive_total_decodable", 0) or 0),
            "validated": int(doc.get("permissive_validated", 0) or 0),
            "validation_failed": int(doc.get("permissive_validation_failed", 0) or 0),
            "incomplete": int(doc.get("analysis_incomplete", 0) or 0),
        }
    permissive_records = [r for r in records if tier_of(r) == "permissive"]
    return {
        "programs": len(records),
        "strict": sum(tier_of(r) == "strict" for r in records),
        "experimental": sum(tier_of(r) == "experimental" for r in records),
        "permissive": len(permissive_records),
        "permissive_total": sum(bool(r.get("permissive")) for r in records),
        "validated": sum(bool((r.get("permissive_validation") or {}).get("validated"))
                         for r in permissive_records),
        "validation_failed": sum(
            bool(r.get("permissive_validation"))
            and not r["permissive_validation"].get("validated")
            for r in permissive_records),
        "incomplete": sum(bool(r.get("incomplete_reasons")) for r in records),
    }


def _delta(old, new):
    return {"baseline": old, "current": new, "delta": new - old}


def compare_docs(baseline, current):
    """Compare two census documents on the programs ``current`` covers.

    The baseline is restricted to the current program set (by ``sha256``), so
    a targeted run reports real deltas instead of counting every untouched
    program as a regression.  ``baseline_outside_current`` records how many
    baseline programs were excluded for that reason.
    """
    base = index_records(baseline)
    cur = index_records(current)
    keys = list(cur)
    outside = [k for k in base if k not in cur]

    tiers = {name: {"baseline": 0, "current": 0, "delta": 0} for name in TIER_ORDER}
    tiers["missing"] = {"baseline": 0, "current": 0, "delta": 0}
    old_totals = Counter()
    new_totals = Counter()
    transitions = Counter()
    primary_transitions = Counter()
    moved = []
    improved = regressed = 0
    base_blockers, cur_blockers = Counter(), Counter()

    for key in keys:
        old_rec, new_rec = base.get(key), cur[key]
        old_tier = tier_of(old_rec) if old_rec else "missing"
        new_tier = tier_of(new_rec)
        tiers[old_tier]["baseline"] += 1
        tiers[new_tier]["current"] += 1
        old_primary = primary_blocker(old_rec) if old_rec else "missing"
        new_primary = primary_blocker(new_rec)
        if old_rec and old_primary != new_primary:
            primary_transitions[f"{old_primary} -> {new_primary}"] += 1
        if old_tier != new_tier:
            transitions[f"{old_tier} -> {new_tier}"] += 1
            if TIER_RANK[new_tier] > TIER_RANK[old_tier]:
                improved += 1
            else:
                regressed += 1
            moved.append({
                "sha256": key,
                "name": new_rec.get("name") or (old_rec or {}).get("name"),
                "offset": new_rec.get("offset") or (old_rec or {}).get("offset"),
                "baseline_tier": old_tier,
                "current_tier": new_tier,
                "baseline_primary": old_primary,
                "current_primary": new_primary,
            })
        if old_rec:
            old_totals["incomplete"] += bool(old_rec.get("incomplete_reasons"))
            old_totals["permissive_total"] += bool(old_rec.get("permissive"))
        new_totals["incomplete"] += bool(new_rec.get("incomplete_reasons"))
        new_totals["permissive_total"] += bool(new_rec.get("permissive"))
        for blocker in blocker_counts(old_rec or {}):
            base_blockers[blocker] += 1
        for blocker in blocker_counts(new_rec):
            cur_blockers[blocker] += 1

    for name in TIER_ORDER + ("missing",):
        tiers[name]["delta"] = tiers[name]["current"] - tiers[name]["baseline"]

    all_blockers = sorted(set(base_blockers) | set(cur_blockers))
    blocker_changes = {
        key: _delta(base_blockers.get(key, 0), cur_blockers.get(key, 0))
        for key in all_blockers
        if base_blockers.get(key, 0) != cur_blockers.get(key, 0)
    }

    return {
        "compared_programs": len(keys),
        "baseline_records": len(base),
        "current_records": len(cur),
        "baseline_outside_current": len(outside),
        "totals": {"baseline": tier_counts(baseline), "current": tier_counts(current)},
        "tiers": tiers,
        "incomplete": _delta(old_totals["incomplete"], new_totals["incomplete"]),
        "permissive_total": _delta(old_totals["permissive_total"],
                                   new_totals["permissive_total"]),
        "improved": improved,
        "regressed": regressed,
        "tier_transitions": dict(transitions.most_common()),
        "programs_moved": moved,
        "blocker_program_counts": {
            "resolved": sorted(set(base_blockers) - set(cur_blockers)),
            "introduced": sorted(set(cur_blockers) - set(base_blockers)),
            "changed": blocker_changes,
        },
        "blocker_transitions": dict(primary_transitions.most_common()),
    }


def _tier_line(tiers):
    parts = []
    for name in TIER_ORDER:
        entry = tiers[name]
        parts.append(f"{name} {entry['baseline']} -> {entry['current']} "
                     f"({entry['delta']:+d})")
    return " | ".join(parts)


def format_compare(report, *, baseline_path="baseline", current_path="current",
                   top=12):
    """Compact printable lines for a ``compare_docs`` result."""
    lines = [
        f"baseline: {baseline_path}",
        f"current:  {current_path}",
        f"compared {report['compared_programs']} programs "
        f"(baseline outside selection: {report['baseline_outside_current']})",
        "tiers: " + _tier_line(report["tiers"]),
        f"incomplete: {report['incomplete']['baseline']} -> "
        f"{report['incomplete']['current']} ({report['incomplete']['delta']:+d}); "
        f"permissive decodable: {report['permissive_total']['baseline']} -> "
        f"{report['permissive_total']['current']} "
        f"({report['permissive_total']['delta']:+d})",
        f"programs moved: {report['improved']} improved, "
        f"{report['regressed']} regressed",
    ]
    for transition, count in list(report["tier_transitions"].items())[:top]:
        lines.append(f"  {transition}: {count}")
    changed = report["blocker_program_counts"]["changed"]
    if changed:
        ranked = sorted(changed.items(), key=lambda kv: (-abs(kv[1]["delta"]), kv[0]))
        lines.append("blocker program counts moved:")
        for key, entry in ranked[:top]:
            lines.append(f"  {key}: {entry['baseline']} -> {entry['current']} "
                         f"({entry['delta']:+d})")
        if len(ranked) > top:
            lines.append(f"  ... {len(ranked) - top} more in the JSON report")
    resolved = report["blocker_program_counts"]["resolved"]
    introduced = report["blocker_program_counts"]["introduced"]
    if resolved:
        lines.append(f"resolved blockers ({len(resolved)}): " + "; ".join(resolved[:top]))
    if introduced:
        lines.append(f"introduced blockers ({len(introduced)}): "
                     + "; ".join(introduced[:top]))
    for transition, count in list(report["blocker_transitions"].items())[:top]:
        lines.append(f"  primary {transition}: {count}")
    return lines
