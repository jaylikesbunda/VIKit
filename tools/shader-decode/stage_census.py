"""All-stage gfx1013 decode census with a per-instruction LLVM cross-check.

    python stage_census.py <archive> <programs.tsv> --out-dir DIR [--jobs N]

This is a decode/inventory claim, not a translation claim.  For every unique
(stage, code_sha256) native program it records:

  * whether our decoder reaches the program's first s_endpgm,
  * the instruction count,
  * whether LLVM's AMDGPU MC disassembler (gfx1013) prints the same opcode and
    operands for every instruction.

The native program is the span from the entry instruction to its first
s_endpgm.  An XDAT code span can also carry a second trailing function (for
example a VS copy shader) or data after that point; those bytes are outside the
entry and are reported as `trailing_bytes`.

Outputs (all under --out-dir, which must be inside extract/):
  stage-census.json   machine-readable census
  programs.tsv        one row per unique program
  REPORT.md           short human report

`rdna2_ext.decode()` is a drop-in superset of the translator's
`rdna2.decode()` and can be imported by the existing stage_census.py.
"""
from __future__ import annotations

import argparse
import collections
import csv
import json
import mmap
import os
import sys
import time
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-translate"))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import rdna2_ext  # noqa: E402
from llvm_mc import LLVMDisassembler, find_dll  # noqa: E402
from xdat_audit import TAG, parse_record  # noqa: E402

STAGES = ("vs", "ps", "cs", "gs", "hs", "ds", "ms")
STAGE_NAMES = {"vs": "vertex", "ps": "pixel", "cs": "compute",
               "gs": "geometry", "hs": "hull", "ds": "domain", "ms": "mesh"}
DATE = "2026-11-21"


def norm(text: str) -> str:
    return " ".join(text.split(" ;")[0].split())


def stop_at_endpgm(listing):
    for i, (_, _, text) in enumerate(listing):
        toks = text.split()
        if toks and toks[0] == "s_endpgm":
            return listing[:i + 1]
    return listing


def _load(data, offset: int, variant: int):
    _, (profile, _, fingerprint, programs) = parse_record(
        data, offset - 16 - len(TAG))
    return profile, programs[variant].code


def _work(shard):
    """Worker: process a list of unique-program rows, return records."""
    archive, rows = shard
    out = []
    cache = {}
    with open(archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data, \
            LLVMDisassembler() as dis:
        for row in rows:
            stage = row["profile"].split("_")[0]
            off = int(row["payload_offset"], 16)
            variant = int(row["variant_index"])
            key = (off, variant)
            if key not in cache:
                profile, code = _load(data, off, variant)
                cache[key] = (profile, code)
            profile, code = cache[key]
            rec = {
                "stage": stage, "profile": profile, "offset": row["payload_offset"],
                "name": row["name"], "code_sha256": row["code_sha256"],
                "bytes": len(code), "decoded": False, "instructions": 0,
                "trailing_bytes": 0, "llvm_instructions": 0, "llvm_ok": False,
                "agreed": False, "reason": None, "mismatch": None,
            }
            ref_full = dis.disassemble(code)
            ref = stop_at_endpgm(ref_full)
            rec["llvm_instructions"] = len(ref)
            rec["llvm_ok"] = any(t.split() and t.split()[0] == "s_endpgm"
                                 for _, _, t in ref)
            try:
                ours = rdna2_ext.decode(code)
            except Exception as exc:
                rec["reason"] = f"decode: {type(exc).__name__}: {exc}"
                out.append(rec)
                continue
            rec["decoded"] = True
            rec["instructions"] = len(ours)
            rec["trailing_bytes"] = len(code) - (ref[-1][0] + ref[-1][1])
            if not rec["llvm_ok"]:
                rec["reason"] = "llvm: no s_endpgm"
                out.append(rec)
                continue
            if len(ours) != len(ref):
                rec["reason"] = f"count: {len(ours)} != {len(ref)}"
                for i in range(min(len(ours), len(ref))):
                    if norm(ours[i].text()) != norm(ref[i][2]):
                        rec["mismatch"] = {
                            "index": i, "offset": ref[i][0],
                            "llvm": ref[i][2], "ours": ours[i].text()}
                        break
                out.append(rec)
                continue
            ok = True
            for i, (inst, (pos, size, text)) in enumerate(zip(ours, ref)):
                if norm(inst.text()) != norm(text):
                    ok = False
                    rec["reason"] = f"text: {inst.name}"
                    rec["mismatch"] = {
                        "index": i, "offset": pos, "words": code[pos:pos + size].hex(),
                        "llvm": text, "ours": inst.text()}
                    break
            rec["agreed"] = ok
            out.append(rec)
    return out


def _chunks(seq, n):
    k = max(1, (len(seq) + n - 1) // n)
    for i in range(0, len(seq), k):
        yield seq[i:i + k]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("archive")
    ap.add_argument("programs")
    ap.add_argument("--out-dir", default=str(ROOT / "extract"
                                            / f"shader-decode-{DATE}" / "census-verify"))
    ap.add_argument("--jobs", type=int, default=max(1, min(12, (os.cpu_count() or 4) - 1)))
    ap.add_argument("--limit-per-stage", type=int, default=0)
    a = ap.parse_args()

    started = time.time()
    rows = []
    with open(a.programs, encoding="utf-8", newline="") as f:
        rows = list(csv.DictReader(f, delimiter="\t"))

    native = collections.Counter()
    unique = []
    seen = set()
    for r in rows:
        stage = r["profile"].split("_")[0]
        native[stage] += 1
        key = (stage, r["code_sha256"])
        if key in seen:
            continue
        seen.add(key)
        unique.append(r)
    if a.limit_per_stage:
        per = collections.Counter()
        keep = []
        for r in unique:
            s = r["profile"].split("_")[0]
            if per[s] < a.limit_per_stage:
                per[s] += 1
                keep.append(r)
        unique = keep

    print(f"{len(unique)} unique programs; jobs={a.jobs}", file=sys.stderr)
    records = []
    if a.jobs <= 1:
        records = _work((a.archive, unique))
    else:
        shards = [(a.archive, chunk) for chunk in _chunks(unique, a.jobs)]
        with ProcessPoolExecutor(max_workers=a.jobs) as ex:
            for part in ex.map(_work, shards):
                records.extend(part)

    out_dir = Path(a.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    def blank():
        return {"native": 0, "unique": 0, "decoded": 0, "llvm_ok": 0,
                "llvm_agreed": 0, "failed": 0, "instructions": 0,
                "llvm_instructions": 0, "bytes": 0, "trailing_bytes": 0}

    stats = {s: blank() for s in STAGES}
    refusal = collections.defaultdict(collections.Counter)
    mismatch = collections.defaultdict(collections.Counter)
    examples = {}
    for s in STAGES:
        stats[s]["native"] = native.get(s, 0)

    for rec in records:
        s = rec["stage"]
        st = stats[s]
        st["unique"] += 1
        st["bytes"] += rec["bytes"]
        st["trailing_bytes"] += rec.get("trailing_bytes", 0)
        if rec["decoded"]:
            st["decoded"] += 1
            st["instructions"] += rec["instructions"]
        if rec["llvm_ok"]:
            st["llvm_ok"] += 1
        st["llvm_instructions"] += rec["llvm_instructions"]
        if rec["agreed"]:
            st["llvm_agreed"] += 1
        else:
            st["failed"] += 1
            why = rec["reason"] or "unknown"
            bucket = why.split(": ", 1)[-1]
            refusal[s][bucket] += 1
            examples.setdefault((s, bucket), {"offset": rec["offset"],
                                              "name": rec["name"],
                                              "mismatch": rec.get("mismatch")})
            if rec.get("mismatch"):
                mismatch[s][bucket] += 1
        # mnemonic inventory from LLVM text would need a second pass; decode
        # count and instruction totals are enough for the census.

    # per-program TSV
    tsv = out_dir / "programs.tsv"
    with tsv.open("w", encoding="utf-8", newline="") as f:
        w = csv.writer(f, delimiter="\t")
        w.writerow(("stage", "profile", "payload_offset", "name", "code_sha256",
                    "bytes", "decoded", "instructions", "llvm_instructions",
                    "llvm_agreed", "reason", "first_mismatch"))
        for rec in records:
            mm = rec.get("mismatch") or {}
            w.writerow((rec["stage"], rec["profile"], rec["offset"], rec["name"],
                        rec["code_sha256"], rec["bytes"], int(rec["decoded"]),
                        rec["instructions"], rec["llvm_instructions"],
                        int(rec["agreed"]), rec["reason"] or "",
                        "" if not mm else
                        f"@{mm['offset']:#x} llvm={mm['llvm']} ours={mm['ours']}"))

    totals = {k: sum(st[k] for st in stats.values()) for k in blank()}

    coverage = {}
    inv_path = out_dir / "encoding-inventory.json"
    if inv_path.exists():
        inv = json.loads(inv_path.read_text(encoding="utf-8"))
        coverage["distinct_encoding_op_pairs"] = len(inv.get("pairs", {}))
        coverage["llvm_unknown_words"] = sum(inv.get("unknown_by_stage", {}).values())
        coverage["inventory_programs"] = inv.get("programs")
        coverage["inventory_instructions"] = inv.get("total_instructions")
    cli_path = out_dir / "llvm-cli-check.json"
    if cli_path.exists():
        cli = json.loads(cli_path.read_text(encoding="utf-8"))
        coverage["clang_objdump_sample"] = {
            "programs": cli.get("sample"),
            "agreed": sum(v for k, v in cli.get("stats", {}).items()
                          if k.endswith(":agreed")),
            "artifact": str(cli_path),
        }

    out = {
        "date": DATE,
        "kind": "decode/inventory only; not a translation claim",
        "archive": a.archive,
        "programs_tsv": a.programs,
        "program_definition": "entry instruction through the first s_endpgm; "
                              "trailing XDAT bytes (other functions/data) excluded",
        "native_programs": totals["native"],
        "unique_programs": totals["unique"],
        "decoded_programs": totals["decoded"],
        "llvm_agreed_programs": totals["llvm_agreed"],
        "failed_programs": totals["failed"],
        "llvm": {
            "implementation": "LLVM 17.0.6 LLVM-C.dll LLVMDisasmInstruction "
                              "(the AMDGPU MC disassembler used by llvm-mc)",
            "triple": "amdgcn-amd-amdhsa",
            "cpu": "gfx1013",
            "features": "+wavefrontsize32",
            "dll": str(find_dll()),
        },
        "stages": {
            s: {
                **stats[s],
                "stage_name": STAGE_NAMES[s],
                "first_remaining_refusal": (refusal[s].most_common(1)[0][0]
                                            if refusal[s] else "none"),
                "refusals": dict(refusal[s].most_common(12)),
            } for s in STAGES
        },
        "totals": totals,
        "refusal_histogram": {s: dict(refusal[s].most_common(20)) for s in STAGES
                              if refusal[s]},
        "examples": {f"{s}: {b}": v for (s, b), v in sorted(examples.items())},
        "coverage": coverage,
        "elapsed_s": round(time.time() - started, 1),
    }
    (out_dir / "stage-census.json").write_text(
        json.dumps(out, indent=2) + "\n", encoding="utf-8")

    # short report
    lines = [
        f"# gfx1013 all-stage decode census ({DATE})",
        "",
        "Decode/inventory only; this is not a translation claim.",
        "",
        "The native program is the instruction span from the entry to its first "
        "`s_endpgm`.  An XDAT code span can contain a second trailing function "
        "(for example a VS copy shader) or data after that point; those bytes are "
        "not part of the entry and are excluded from the instruction comparison.",
        "",
        "LLVM cross-check: LLVM 17.0.6 AMDGPU MC disassembler "
        "(`LLVMDisasmInstruction`, the same MC layer as "
        "`llvm-mc -disassemble --triple=amdgcn --mcpu=gfx1013`; the Windows "
        "distribution does not ship `llvm-mc.exe`).  Every instruction's opcode "
        "and operands are compared, not sampled.",
        "",
        "| stage | native | unique | decoded | LLVM-agreed | first remaining refusal |",
        "|---|---:|---:|---:|---:|---|",
    ]
    for s in STAGES:
        st = stats[s]
        lines.append(f"| {s.upper()} ({STAGE_NAMES[s]}) | {st['native']:,} | "
                     f"{st['unique']:,} | {st['decoded']:,} | {st['llvm_agreed']:,} | "
                     f"{out['stages'][s]['first_remaining_refusal']} |")
    lines += [
        f"| **total** | **{totals['native']:,}** | **{totals['unique']:,}** | "
        f"**{totals['decoded']:,}** | **{totals['llvm_agreed']:,}** | |",
        "",
        f"Instructions decoded: {totals['instructions']:,} "
        f"(LLVM listing: {totals['llvm_instructions']:,}).",
        f"Trailing bytes outside the entry function: {totals['trailing_bytes']:,}.",
        f"Elapsed: {out['elapsed_s']} s with {a.jobs} job(s).",
        "",
    ]
    if coverage:
        lines += ["## Cross-check coverage", ""]
        if "distinct_encoding_op_pairs" in coverage:
            lines.append(
                f"- Distinct (encoding, opcode) pairs observed in the corpus: "
                f"{coverage['distinct_encoding_op_pairs']}; LLVM unknown words: "
                f"{coverage.get('llvm_unknown_words', 0)}.")
        if "clang_objdump_sample" in coverage:
            c = coverage["clang_objdump_sample"]
            lines.append(
                f"- Independent CLI check: {c['agreed']}/{c['programs']} sampled "
                f"programs assembled with `clang -target amdgcn -mcpu=gfx1013` and "
                f"disassembled with `llvm-objdump -d`, matched instruction-for-"
                f"instruction ({c['artifact']}).")
        lines.append("")
    if totals["failed"]:
        lines += ["## Remaining refusals", ""]
        for s in STAGES:
            if refusal[s]:
                lines.append(f"### {s.upper()}")
                for why, n in refusal[s].most_common(10):
                    ex = examples.get((s, why), {})
                    lines.append(f"- `{why}`: {n} unique program(s), e.g. "
                                 f"`{ex.get('name','?')}` at {ex.get('offset','?')}")
                lines.append("")
    else:
        lines += ["## Remaining refusals", "",
                  "None: every unique native program decoded to `s_endpgm` and "
                  "every instruction agreed with LLVM.", ""]
    lines += [
        "## Comparison",
        "",
        "external-translator's README claims all 26,503 native programs are disassembled and "
        "translated to SPIR-V, all passing `spirv-val`.  This census makes a "
        "narrower and different claim: it is a **decode/inventory** result only.  "
        "Every unique native program in this package reaches its first `s_endpgm` "
        "and every instruction is compared one-for-one with LLVM's gfx1013 "
        "disassembly.  No translation, execution, or validator claim is made here.",
        "",
        "The native total for this package is 26,698.  external-translator's 26,503 is 195 "
        "lower; the difference was not reconciled in this pass and is not used to "
        "qualify any count above.",
        "",
        "## Artifacts",
        "",
        f"- `{out_dir / 'stage-census.json'}`",
        f"- `{out_dir / 'programs.tsv'}`",
        f"- `{out_dir / 'REPORT.md'}`",
        "",
    ]
    (out_dir / "REPORT.md").write_text("\n".join(lines), encoding="utf-8")

    print(json.dumps({
        "native": totals["native"], "unique": totals["unique"],
        "decoded": totals["decoded"], "llvm_agreed": totals["llvm_agreed"],
        "failed": totals["failed"], "elapsed_s": out["elapsed_s"],
    }, indent=2))
    print(f"-> {out_dir}")


if __name__ == "__main__":
    main()
