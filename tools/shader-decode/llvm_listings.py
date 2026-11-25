"""Run llvm-mc (WSL, LLVM 17, --triple=amdgcn --mcpu=gfx1013) over the corpus.

    python llvm_listings.py <outdir> [--distro efbison] [--shards N]

Writes ``<outdir>/llvm-listings.jsonl``: one record per unique program with the
LLVM instruction text in order.  The dump is produced by the real ``llvm-mc``
binary, not by a re-implementation.
"""
from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
LLVM_MC = "/usr/lib/llvm17/bin/llvm-mc"

DUMP_SH = """#!/bin/sh
# Disassemble every *.bin program in $1 with LLVM 17 (llvm-mc, gfx1013).
# Emits @@<sha> then one line per instruction.
cd "$1" || exit 1
while IFS= read -r f; do
  printf '@@%s\\n' "${f%.bin}"
  od -An -v -tx1 "$f" \\
    | sed 's/ \\([0-9a-f][0-9a-f]\\)/ 0x\\1/g' \\
    | /usr/lib/llvm17/bin/llvm-mc --disassemble --triple=amdgcn --mcpu=gfx1013 2>/dev/null \\
    | sed -e '1{/^[[:space:]]*\\.text[[:space:]]*$/d;}' -e '/^[[:space:]]*$/d'
done < "$2"
"""


def wsl(distro: str, script: str) -> str:
    return subprocess.run(["wsl", "-d", distro, "-e", "sh", "-c", script],
                          capture_output=True, text=True).stdout


def wsl_path(p: Path) -> str:
    s = Path(p).resolve().as_posix()
    if len(s) > 2 and s[1] == ":":
        s = "/mnt/" + s[0].lower() + s[2:]
    return s


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("outdir")
    ap.add_argument("--distro", default="efbison")
    ap.add_argument("--shards", type=int, default=8)
    ap.add_argument("--keep", action="store_true")
    a = ap.parse_args()
    outdir = Path(a.outdir)
    corpus = outdir / "corpus"
    (outdir / "llvm_dump.sh").write_bytes(DUMP_SH.replace("\r\n", "\n").encode())
    sha_list = sorted(p.stem for p in corpus.glob("*.bin"))
    if not sha_list:
        raise SystemExit("no corpus binaries; run corpus.py first")
    shard_dir = outdir / "llvm-shards"
    shard_dir.mkdir(exist_ok=True)
    per = (len(sha_list) + a.shards - 1) // a.shards
    procs = []
    for s in range(a.shards):
        chunk = sha_list[s * per:(s + 1) * per]
        if not chunk:
            continue
        lst = shard_dir / f"list-{s}.txt"
        lst.write_bytes(("\n".join(f"{x}.bin" for x in chunk) + "\n").encode())
        out = shard_dir / f"out-{s}.txt"
        script = (f"sh '{wsl_path(outdir)}/llvm_dump.sh' "
                  f"'{wsl_path(corpus)}' "
                  f"'{wsl_path(lst)}' > '{wsl_path(out)}'")
        procs.append((s, subprocess.Popen(["wsl", "-d", a.distro, "-e", "sh", "-c", script])))
    for s, p in procs:
        rc = p.wait()
        print(f"  shard {s}: rc={rc}", file=sys.stderr)
    merged = outdir / "llvm-listings.jsonl"
    n = 0
    bad = []
    with merged.open("w", encoding="utf-8", newline="\n") as f:
        for s, _ in procs:
            cur = None
            lines = []
            for line in (shard_dir / f"out-{s}.txt").open(encoding="utf-8", errors="replace", newline=""):
                line = line.rstrip("\n")
                if line.startswith("@@"):
                    if cur:
                        f.write(json.dumps({"sha": cur, "listing": lines}) + "\n")
                        n += 1
                    cur = line[2:].strip()
                    lines = []
                else:
                    t = line.strip()
                    if t:
                        lines.append(t)
            if cur:
                f.write(json.dumps({"sha": cur, "listing": lines}) + "\n")
                n += 1
    print(f"{n} listings -> {merged}")
    if n != len(sha_list):
        print(f"WARNING: {len(sha_list)} corpus files, {n} listings", file=sys.stderr)


if __name__ == "__main__":
    main()
