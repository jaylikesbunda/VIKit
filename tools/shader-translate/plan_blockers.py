"""Greedy blocker-bundle planning without treating incomplete analysis as admission."""
import argparse
from collections import Counter
from itertools import combinations, product
import json
from pathlib import Path
import re


def candidate_bundles(keys):
    candidates = {frozenset((k,)) for k in keys}
    scalar = frozenset(("decode SOP1 0x14", "decode SOP1 0x47"))
    if scalar <= keys:
        candidates.add(scalar)
    float_modifiers = frozenset((
        "decode VOP3 0x1a7 (e64 log only supports src0 abs/neg)",
        "lowering modifiers on v_mul_legacy_f32_e64 not modelled",
    ))
    if float_modifiers <= keys:
        candidates.add(float_modifiers)
    groups = []
    for op in ("0xd", "0x81", "0x88"):
        prefix = "decode VOP3 " + op
        groups.append([k for k in keys if k == prefix or k.startswith(prefix + " ")])
    for choice in product(*([None] + group for group in groups)):
        chosen = frozenset(k for k in choice if k)
        if len(chosen) > 1:
            candidates.add(chosen)
    image_forms = {}
    for key in keys:
        if key.startswith("decode MIMG ") and " nsa=" in key:
            family = re.sub(r" nsa=\d+", "", key)
            image_forms.setdefault(family, []).append(key)
    for group in image_forms.values():
        for size in (2, 3):
            candidates.update(frozenset(c) for c in combinations(group, size))
    return candidates


def curve(records, steps=15):
    remaining = []
    for r in records:
        if r["admission"]:
            continue
        keys = frozenset(r["blockers"])
        if keys:
            remaining.append((keys, not r["incomplete_reasons"]))
    selected = set()
    picked = []
    confirmed = optimistic = 0
    for _ in range(steps):
        residual = [(keys - selected, complete) for keys, complete in remaining if keys - selected]
        keys = set().union(*(s for s, _ in residual)) if residual else set()
        candidates = candidate_bundles(keys)
        if not candidates:
            break

        all_counts = Counter(s for s, _ in residual if len(s) <= 3)
        certain_counts = Counter(s for s, complete in residual if complete and len(s) <= 3)
        hits = {k: 0 for k in keys}
        for i, (s, _) in enumerate(residual):
            for key in s:
                hits[key] |= 1 << i

        def score(candidate):
            subsets = [frozenset(s) for size in range(1, len(candidate) + 1)
                       for s in combinations(candidate, size)]
            proven = sum(certain_counts[s] for s in subsets)
            possible = sum(all_counts[s] for s in subsets)
            mask = 0
            for key in candidate:
                mask |= hits[key]
            return proven, possible, mask.bit_count(), -len(candidate)

        best = min(candidates, key=lambda c: tuple(-v for v in score(c)) + (tuple(sorted(c)),))
        proven, possible, hits, _ = score(best)
        selected.update(best)
        confirmed += proven
        optimistic += possible
        picked.append({"keys": sorted(best), "confirmed_increment": proven,
                       "confirmed_cumulative": confirmed,
                       "known_only_increment": possible, "known_only_cumulative": optimistic,
                       "programs_with_any_selected_key": hits})
    return picked


def baseline_check(doc, rank):
    records = doc["records"]
    admitted = {r["offset"]: r["admission"] for r in records if r["admission"]}
    expected = {r["offset"]: r["stage"] for r in rank["records"]
                if r["stage"] in ("strict", "experimental-trig")}
    if admitted != expected:
        missing = sorted(set(expected) - set(admitted))
        extra = sorted(set(admitted) - set(expected))
        mismatched = sorted(k for k in admitted.keys() & expected.keys()
                            if admitted[k] != expected[k])
        raise ValueError(f"admission mismatch: missing={missing}, extra={extra}, modes={mismatched}")
    if any(r["blockers"] or r["incomplete_reasons"] for r in records if r["admission"]):
        raise ValueError("an admitted program did not have a complete empty blocker set")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("out_dir", type=Path)
    p.add_argument("--strict-baseline", type=Path, required=True)
    p.add_argument("--experimental-baseline", type=Path, required=True)
    p.add_argument("--plan-dir", type=Path,
                   help="write plan.md/plan.json here instead of OUT_DIR")
    args = p.parse_args()
    plan_dir = args.plan_dir or args.out_dir
    plan_dir.mkdir(parents=True, exist_ok=True)
    lines = ["# Shader all-blocker census: conservative greedy plan", "",
             "The verified admissions are actual translator results. A `confirmed` completion "
             "has no remaining known blockers and no analysis-incomplete reason; it still "
             "requires implementation and tests. `Known-only` assumes every unanalysed gate "
             "is free and is an optimistic planning signal, **not** an admission prediction.",
             "", "Bundles are bounded to three related keys. Ties prefer the greatest "
             "number of known-only completions, then affected programs. No synthetic "
             "descriptor assignment or unsupported opcode semantics are assumed.", ""]
    machine = {}
    for mode, rank_path in (("strict", args.strict_baseline),
                            ("experimental", args.experimental_baseline)):
        doc = json.loads((args.out_dir / f"census-{mode}.json").read_text(encoding="utf-8"))
        rank = json.loads(rank_path.read_text(encoding="utf-8"))
        baseline_check(doc, rank)
        picks = curve(doc["records"])
        no_keys = sum(not r["admission"] and not r["blockers"] for r in doc["records"])
        machine[mode] = {"actual_strict": doc["strict_admissions"],
                         "actual_experimental": doc["experimental_admissions"],
                         "analysis_incomplete": doc["analysis_incomplete"],
                         "no_known_blocker_but_incomplete": no_keys, "picks": picks}
        lines += [f"## {mode.title()}", "",
                  f"Actual strict admissions: {doc['strict_admissions']}/{doc['programs']}; "
                  f"additional experimental admissions: {doc['experimental_admissions']}/{doc['programs']}.",
                  f"Analysis incomplete: {doc['analysis_incomplete']}/{doc['programs']}; "
                  f"{no_keys} non-admitted programs have no identified blocker and cannot be ranked.",
                  "", "| Pick | Keys | Confirmed + / cumulative | Known-only + / cumulative | Programs touched |",
                  "| ---: | --- | ---: | ---: | ---: |"]
        for n, row in enumerate(picks, 1):
            labels = "<br>".join("`" + k + "`" for k in row["keys"])
            lines.append(f"| {n} | {labels} | {row['confirmed_increment']} / {row['confirmed_cumulative']} "
                         f"| {row['known_only_increment']} / {row['known_only_cumulative']} "
                         f"| {row['programs_with_any_selected_key']} |")
        lines += ["", "Incomplete reasons (programs may have multiple reasons):", ""]
        for reason, count in doc["incomplete_reasons"].items():
            lines.append(f"- {count}: {reason}")
        lines.append("")
    lines += [f"Census source: `{args.out_dir}`.", ""]
    (plan_dir / "plan.json").write_text(json.dumps(machine, indent=2) + "\n", encoding="utf-8")
    (plan_dir / "plan.md").write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"wrote {plan_dir / 'plan.md'}")


if __name__ == "__main__":
    main()
