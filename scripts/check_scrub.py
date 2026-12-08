#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Verify the public repository contains no local paths, game data, binaries,
AI handoff notes, or title/publisher-specific references.

Usage:
    python scripts/check_scrub.py [--root <dir>]
"""
from __future__ import annotations

import argparse
import os
import re
from pathlib import Path

SELF = Path(__file__).name
SKIP_NAMES = {SELF, "check_public_tree.py", "Thumbs.db", ".DS_Store"}
FORBIDDEN_DIRS = {
    "extract", "incoming", "third_party", "wiki", "readback", "video", "audio",
    "release", "runs", "build", "out", "target", "node_modules", "__pycache__",
    ".venv", "_selftest_out", "_triage_out", "_det", "explore", "evidence",
    "testbed", "testbeds", "ghidra_projects", "downloads", "devicex-dumps",
}
FORBIDDEN_FILES = {
    "HANDOFF-PUBLIC-REPO.md", "PUBLIC-REVIEW.md", "PUBLIC-MANIFEST.md",
    "OVERNIGHT-FIXES.md",
}
BINARY_SUFFIXES = {
    ".exe", ".dll", ".lib", ".a", ".o", ".obj", ".pdb", ".cso", ".ilk",
    ".exp", ".bin", ".dat", ".rpf", ".ttpf", ".awc", ".bk2", ".mp4", ".wav",
    ".ogg", ".mp3", ".flac", ".opus", ".png", ".jpg", ".jpeg", ".gif",
    ".webp", ".bmp", ".dds", ".tga", ".exr", ".tif", ".tiff", ".hdr", ".ktx",
    ".ktx2", ".glb", ".gltf", ".fbx", ".blend", ".psd", ".pdf", ".pack",
    ".idx", ".sqlite", ".db", ".xvd", ".msixvc", ".pak", ".dxil", ".dxbc",
    ".pyc", ".pyo", ".zip", ".7z", ".rar",
}
TEXT_SUFFIXES = {
    ".rs", ".lock", ".py", ".md", ".txt", ".cmd", ".bat", ".ps1", ".sh", ".json", ".toml",
    ".yml", ".yaml", ".cfg", ".ini", ".c", ".cc", ".cpp", ".h", ".hpp",
    ".hlsl", ".js", ".html", ".css", ".svg", ".cff", ".csv", "", ".gitignore",
}
ALLOWED_BINARIES = {
    "core/crates/victory-formats/src/bcpack-tables.bin",
    "crates/larp-formats/src/bcpack-tables.bin",
    "larp-core/crates/larp-formats/src/bcpack-tables.bin",
}
ALLOWED_DIR_PREFIXES = (
    "core/crates/victory-hle/src/modules/audio",
    "crates/larp-hle/src/modules/audio",
    "larp-core/crates/larp-hle/src/modules/audio",
)
ALLOWED_MEDIA_PREFIXES = (
    "launcher/public/",
    "launcher/src-tauri/icons/",
)
FORBIDDEN_PATTERNS = [
    (re.compile(r"(?i)(?<![A-Za-z0-9])I:[\\/]"), "absolute workspace path"),
    (re.compile(r"(?i)(?<![A-Za-z0-9])[A-Za-z]:[\\/]+Users[\\/]"), "absolute user-profile path"),
    (re.compile(r"/home/[A-Za-z0-9._-]+/"), "absolute home path"),
    (re.compile(r"\bdeki\b"), "local user name"),
    (re.compile(r"\b[A-Za-z0-9]+\.Xbox\.v\d+(?:\.\d+)+-[A-Z0-9]{3,}\b"), "release package directory"),
    (re.compile(r"(?i)\b(?:GTA\s*VI|GTA\s*V|GTA6|Grand Theft Auto|Rockstar\s*Games|Take-Two|CYBERLEEK|game_scarlett_master|Leonida)\b"),
     "title- or publisher-specific reference"),
    (re.compile(r"(?i)Co-authored-by:.*(?:Claude|Gemini|Antigravity|Devin|OpenAI|Anthropic)"),
     "AI co-author trailer"),
]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=".")
    args = ap.parse_args()
    root = Path(args.root).resolve()
    bad: list[tuple[str, str]] = []
    checked = 0
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = [d for d in dirnames if d != ".git"]
        rel_dir = Path(dirpath).relative_to(root)
        for d in list(dirnames):
            rel_sub = (rel_dir / d).as_posix()
            if d in FORBIDDEN_DIRS and not rel_sub.startswith(ALLOWED_DIR_PREFIXES):
                bad.append((rel_sub, "forbidden directory"))
                dirnames.remove(d)
        for fn in filenames:
            p = Path(dirpath) / fn
            rel = p.relative_to(root).as_posix()
            checked += 1
            if fn in FORBIDDEN_FILES or fn.lower().startswith("handoff-"):
                bad.append((rel, "internal handoff/review doc"))
                continue
            if p.suffix.lower() in BINARY_SUFFIXES and rel not in ALLOWED_BINARIES and not rel.startswith(ALLOWED_MEDIA_PREFIXES):
                bad.append((rel, "binary/media/dump file"))
                continue
            if fn in SKIP_NAMES or p.suffix.lower() not in TEXT_SUFFIXES:
                continue
            text = p.read_text(encoding="utf-8", errors="replace")
            for pat, why in FORBIDDEN_PATTERNS:
                if pat.search(text):
                    bad.append((rel, why))
                    break
    print(f"checked {checked} file(s)")
    for rel, why in bad[:80]:
        print(f"REFUSE {rel:<64s} {why}")
    if bad:
        print(f"{len(bad)} refused item(s)")
        return 1
    print("OK: tree is clean")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

