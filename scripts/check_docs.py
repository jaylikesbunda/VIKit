#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Check local links and image sources in the public README/docs."""
from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGETS = [ROOT / "README.md"] + sorted((ROOT / "docs").glob("*.md"))
LINK = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
IMG = re.compile(r'src="([^"]+)"')
SKIP = ("http://", "https://", "mailto:", "#", "data:")


def check(path: Path) -> list[str]:
    text = path.read_text(encoding="utf-8", errors="replace")
    problems = []
    for ref in LINK.findall(text) + IMG.findall(text):
        ref = ref.strip().split("#", 1)[0]
        if not ref or ref.startswith(SKIP):
            continue
        target = (path.parent / ref).resolve()
        if not target.exists():
            problems.append("%s -> %s" % (path.relative_to(ROOT), ref))
    return problems


def main() -> int:
    problems = []
    for path in TARGETS:
        if path.is_file():
            problems += check(path)
    print("checked %d document(s)" % len(TARGETS))
    for p in problems:
        print("MISSING", p)
    if problems:
        return 1
    print("OK: local links resolve")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
