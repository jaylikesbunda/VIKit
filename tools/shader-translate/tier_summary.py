"""Summarise strict / experimental / permissive admission tiers.

    python tier_summary.py <census.json> [...] [--out summary.json]
    python tier_summary.py <census.json> --compare-baseline <baseline.json>
                           [--compare-report diff.json]

Reads one or more ``census-*.json`` documents written by
``blocker_census.py`` and reports each tier separately.  The permissive tier
is a labelled UNVERIFIED skeleton tier: it is never a strict admission and is
counted independently here.  No shader is executed or compiled.

``--compare-baseline`` adds the same strict/permissive delta and blocker
movement report that ``blocker_census.py --compare-baseline`` writes, without
re-running the census.
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import census_diff  # noqa: E402


def summarise(doc):
    records = doc.get("records") or []
    strict = sum(r.get("admission") == "strict" for r in records)
    experimental = sum(r.get("admission") == "experimental-trig" for r in records)
    permissive = sum(bool(r.get("permissive")) for r in records)
    permissive_only = sum(bool(r.get("permissive"))
                          and r.get("admission") not in ("strict", "experimental-trig")
                          for r in records)
    gates = {}
    for r in records:
        gate = r.get("gate") or ("strict" if r.get("admission") == "strict"
                                 else ("experimental-trig" if r.get("admission") == "experimental-trig"
                                       else ("permissive" if r.get("permissive") else "none")))
        gates[gate] = gates.get(gate, 0) + 1
    permissive_records = [r for r in records if r.get("permissive")
                          and r.get("admission") not in ("strict", "experimental-trig")]
    validated = sum(bool((r.get("permissive_validation") or {}).get("validated"))
                    for r in permissive_records)
    validation_failed = sum(
        bool(r.get("permissive_validation"))
        and not r["permissive_validation"].get("validated")
        for r in permissive_records)
    return {
        "mode": doc.get("mode"),
        "programs": len(records) if records else doc.get("programs"),
        "strict_admissions": strict if records else doc.get("strict_admissions", 0),
        "experimental_admissions": (experimental if records
                                    else doc.get("experimental_admissions", 0)),
        "permissive_admissions": (permissive_only if records
                                  else doc.get("permissive_admissions", 0)),
        "permissive_total_decodable": (permissive if records
                                       else doc.get("permissive_total_decodable", 0)),
        "permissive_validated": (validated if records
                                 else doc.get("permissive_validated", 0)),
        "permissive_validation_failed": (validation_failed if records
                                         else doc.get("permissive_validation_failed", 0)),
        "permissive_not_validated": (permissive_only - validated - validation_failed
                                     if records
                                     else doc.get("permissive_not_validated", 0)),
        "gate_counts": gates or doc.get("gate_counts", {}),
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("census", type=Path, nargs="+")
    p.add_argument("--out", type=Path)
    p.add_argument("--compare-baseline", type=Path,
                   help="baseline census document; report tier deltas and blocker "
                        "movement for the single census given")
    p.add_argument("--compare-report", type=Path,
                   help="where to write the delta report (default: stdout only)")
    a = p.parse_args()
    rows = []
    for path in a.census:
        doc = json.loads(path.read_text(encoding="utf-8"))
        row = {"file": str(path), **summarise(doc)}
        rows.append(row)
        print(f"{path}: mode={row['mode']} programs={row['programs']} "
              f"strict={row['strict_admissions']} "
              f"experimental={row['experimental_admissions']} "
              f"permissive-only={row['permissive_admissions']} "
              f"(decodable={row['permissive_total_decodable']}, "
              f"validated={row['permissive_validated']}, "
              f"validation-failed={row['permissive_validation_failed']}) "
              f"gates={row['gate_counts']}")
    if a.out:
        a.out.write_text(json.dumps(rows, indent=1) + "\n", encoding="utf-8")
        print(f"wrote {a.out}")
    if a.compare_baseline:
        if len(a.census) != 1:
            p.error("--compare-baseline needs exactly one census document")
        baseline = json.loads(a.compare_baseline.read_text(encoding="utf-8"))
        current = json.loads(a.census[0].read_text(encoding="utf-8"))
        cmp = census_diff.compare_docs(baseline, current)
        for line in census_diff.format_compare(
                cmp, baseline_path=str(a.compare_baseline),
                current_path=str(a.census[0])):
            print(line)
        if a.compare_report:
            a.compare_report.write_text(json.dumps(cmp, indent=1) + "\n",
                                        encoding="utf-8")
            print(f"wrote {a.compare_report}")
        if cmp["tiers"]["strict"]["delta"] < 0:
            raise SystemExit(2)


if __name__ == "__main__":
    main()
