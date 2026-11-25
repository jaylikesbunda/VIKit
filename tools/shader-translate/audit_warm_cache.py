"""Report archive coverage and unresolved errors from ordered warm-up logs."""

import argparse
import csv
import json
import re
from collections import Counter
from pathlib import Path

import mesh_gs
import pso_cache


def reason(record):
    for attempt in reversed(record["attempts"]):
        if not attempt.get("ok") and attempt["tier"] != "tier3_shader_xlate":
            return attempt["detail"]
    return "no recorded reason"


def read_logs(paths):
    latest = {}
    progress = {}
    for path in paths:
        counts = Counter()
        with path.open(encoding="utf-8") as f:
            for line in f:
                if not line.endswith("\n"):
                    continue  # A live writer may not have completed the last record.
                record = json.loads(line)
                latest[record["code_sha256"]] = record
                counts[record["tier"]] += 1
        progress[str(path)] = dict(counts)
    return latest, progress


def audit(programs, cache, logs):
    spans = {}
    with programs.open(encoding="utf-8", newline="") as f:
        for row in csv.DictReader(f, delimiter="\t"):
            spans.setdefault(row["code_sha256"], row["profile"])
    # A worker writes its blob and metadata before appending a success record.
    latest, progress = read_logs(logs)
    loose = list(cache.glob("*.dxil"))
    admitted = set()
    for path in loose:
        try:
            meta = pso_cache.unpack_meta(path.with_suffix(".meta").read_bytes())
            if (meta.get("validated") and not meta.get("shape_stub")
                    and meta["code_sha256"] == path.stem
                    and meta["dxil_bytes"] == path.stat().st_size
                    and meta["profile"] == spans.get(path.stem)):
                admitted.add(path.stem)
        except OSError:
            continue
    stage = {}
    exact = Counter()
    grouped = Counter()
    for sha, profile in spans.items():
        counts = stage.setdefault(profile.split("_")[0], Counter())
        counts["total"] += 1
        if sha in admitted:
            counts["cached"] += 1
        elif sha not in latest:
            counts["unlogged_missing"] += 1
        elif latest[sha]["tier"] != "miss":
            counts["recorded_success_missing"] += 1
        else:
            counts["logged_failure"] += 1
            detail = reason(latest[sha])
            exact[detail] += 1
            group = re.sub(r"\bhlsl\.hlsl:\d+:\d+: ", "", detail)
            group = re.sub(r"on a \d+-byte module", "on a large module", group)
            grouped[group] += 1
    return {"loose_dxil": len(loose), "corpus_spans": len(spans),
            "coverage": dict(sorted(stage.items())), "log_totals": progress,
            "remaining_failures": grouped.most_common(),
            "remaining_failures_exact": exact.most_common()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--programs", type=Path, default=mesh_gs.DEFAULT_PROGRAMS)
    parser.add_argument("--cache", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("logs", type=Path, nargs="+",
                        help="records.jsonl paths, newest retry log last")
    args = parser.parse_args()
    result = audit(args.programs, args.cache, args.logs)
    args.out.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({k: v for k, v in result.items() if k != "remaining_failures_exact"},
                     indent=2))


if __name__ == "__main__":
    main()
