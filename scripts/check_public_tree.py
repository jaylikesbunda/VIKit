#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Refuse game data, build output, media and local paths in a public tree.

VIKit itself is GPL-3.0, so GPL text is *expected* in the licence files, the
provenance notices and the adapted GPL-3.0-or-later runtime modules listed in
``LICENSES/PROVENANCE.md``.  GPL text anywhere else is still refused, because a
file that quietly imports copyleft code must be declared in that notice first.

Usage:
    python scripts/check_public_tree.py            # walk the working tree
    python scripts/check_public_tree.py --tracked  # git ls-files (CI)
"""
from __future__ import annotations

import argparse
import re
import subprocess
from pathlib import Path

MAX_BYTES = 2 * 1024 * 1024
# The neutral source Title Pack contains large reconstructed HLSL files and
# split JSON recipe shards, each deliberately below this bound. No compiled
# shader or game bytecode is permitted there.
MAX_PACK_BYTES = 4 * 1024 * 1024
FORBIDDEN_DIRS = {
    "extract", "incoming", "third_party", "wiki", "readback", "video",
    "audio", "release", "build", "out", "target", "node_modules",
    "__pycache__", "runs", ".venv", "_selftest_out", "_det",
}
FORBIDDEN_SUFFIXES = {
    ".exe", ".dll", ".lib", ".a", ".o", ".obj", ".pdb", ".cso", ".ilk",
    ".exp", ".bin", ".dat", ".rpf", ".ttpf", ".awc", ".bk2", ".mp4",
    ".wav", ".ogg", ".mp3", ".png", ".jpg", ".jpeg", ".gif", ".pyc",
    ".pyo", ".zip", ".7z", ".dds", ".log", ".jsonl", ".tsv", ".sqlite",
    ".pack", ".idx", ".xvd", ".msixvc",
    # game-dump XML (appx manifest, resource dumps, package metadata)
    ".xml", ".dxil", ".dxbc",
}
# A scene-style release directory name (Title.Platform.v1.2.3-GROUP).
RELEASE = re.compile(r"\b[A-Za-z0-9]+\.Xbox\.v\d+(?:\.\d+)+-[A-Z0-9]{3,}\b")
GPL = re.compile(r"GNU (?:Affero )?General Public License")
# Absolute local machine paths. https:// and http:// are excluded by the
# negative lookbehind on the drive letter.
LOCAL = [
    (re.compile(r"(?i)(?<![A-Za-z0-9])I:[\\/]"), "absolute workspace path"),
    (re.compile(r"(?i)(?<![A-Za-z0-9])[A-Za-z]:[\\/]+Users[\\/]"),
     "absolute user-profile path"),
    (re.compile(r"(?i)(?<![A-Za-z0-9])[A-Za-z]:[\\/]+testbeds"),
     "absolute testbed path"),
    (re.compile(r"/home/[A-Za-z0-9._-]+/"), "absolute home path"),
    (RELEASE, "names a release package directory"),
    (re.compile(r"(?i)\b(?:GTA\s*VI|GTA\s*V|GTA6|Grand Theft Auto|Rockstar\s*Games|Take-Two|CYBERLEEK|game_scarlett_master|Leonida)\b"),
     "title- or publisher-specific reference"),
    (re.compile(r"(?i)Co-authored-by:.*(?:Claude|Gemini|Antigravity|Devin|OpenAI|Anthropic)"),
     "AI co-author trailer"),
]
TEXT = {".rs", ".lock", ".py", ".md", ".txt", ".cmd", ".bat", ".ps1", ".json", ".toml",
        ".yml", ".c", ".cpp", ".h", ".hpp", ".hlsl", ".js", ".html", ".css",
        ".svg", ".gitignore", ""}
ALLOWED_BINARIES = {
    "core/crates/victory-formats/src/bcpack-tables.bin",
    # Same upstream-derived BCPack tables, renamed with the larp runtime.
    "crates/larp-formats/src/bcpack-tables.bin",
    "larp-core/crates/larp-formats/src/bcpack-tables.bin",
}
# Audio module directories are source code, not game audio dumps. The
# launcher's own branding icons are release assets, not game media.
ALLOWED_DIR_PREFIXES = (
    "core/crates/victory-hle/src/modules/audio/",
    "crates/larp-hle/src/modules/audio/",
    "larp-core/crates/larp-hle/src/modules/audio/",
)
ALLOWED_MEDIA_PREFIXES = (
    "launcher/public/",
    "launcher/src-tauri/icons/",
)
SELF = Path(__file__).name
DECODER_LOCAL_TABLES = {"opcodes.py", "opcodes-gfx1013.json"}
# Licence material and GPL notices are allowed to contain GPL text.
LICENSE_DIRS = {"licenses", "licence", "licences"}
LICENSE_NAMES = {"LICENSE", "LICENSE.md", "LICENSE.txt", "COPYING",
                 "COPYING.txt", "GPL-3.0.txt", "NOTICE", "PROVENANCE.md"}
LICENSE_STEMS = ("LICENSE", "COPYING", "NOTICE", "PROVENANCE", "THIRD-PARTY",
                 "THIRD_PARTY")
# Adapted GPL-3.0-or-later runtime modules and GPL drivers. Each one is listed
# in LICENSES/PROVENANCE.md with its upstream origin and §5(a) notice.
GPL_ADAPTED = {
    "tools/gdk-host/src/acphal.c",
    "tools/gdk-host/docs/acphal-provenance.md",
    "tools/devicex-proxy/src/devicex_xdesc.cpp",
    "tools/devicex-proxy/include/devicex/devicex_xdesc.h",
    "tools/devicex-proxy/src/devicex_cpuup.cpp",
    "tools/devicex-proxy/include/devicex/devicex_cpuup.h",
    "tools/shader-translate/leonida_hlsl.py",
}


def gpl_allowed(p: Path) -> bool:
    """True if GPL text in this file is declared and expected."""
    name = p.name.upper()
    if name in LICENSE_NAMES or name.startswith(("LICENSE", "COPYING")):
        return True
    if name.startswith(LICENSE_STEMS):
        return True
    if any(part.lower() in LICENSE_DIRS for part in p.parts[:-1]):
        return True
    if p.parts and p.parts[0] == "core":
        return True
    return p.as_posix() in GPL_ADAPTED



def tracked_files() -> list[Path]:
    try:
        out = subprocess.run(["git", "ls-files", "-z"], capture_output=True,
                             check=True).stdout
        return [Path(p) for p in out.decode("utf-8", "replace").split("\0") if p]
    except Exception:
        return walk_files()


def walk_files() -> list[Path]:
    return [p for p in Path(".").rglob("*")
            if p.is_file() and ".git" not in p.parts]


def problems(p: Path) -> str | None:
    if p.parts[:2] == ("tools", "shader-decode") and p.name in DECODER_LOCAL_TABLES:
        return "game-corpus-derived decoder table"
    if any(part in FORBIDDEN_DIRS for part in p.parts[:-1]) and not p.as_posix().startswith(ALLOWED_DIR_PREFIXES):
        return "forbidden directory"
    if any(part == ".git" or part.startswith(".backup") for part in p.parts[:-1]):
        return "nested repo / backup"
    if p.suffix.lower() in FORBIDDEN_SUFFIXES and p.as_posix() not in ALLOWED_BINARIES and not p.as_posix().startswith(ALLOWED_MEDIA_PREFIXES):
        return "binary, media or dump data"
    limit = MAX_PACK_BYTES if p.parts and p.parts[0] == "packs" else MAX_BYTES
    if p.stat().st_size > limit:
        return "larger than %d KB" % (limit // 1024)
    if p.suffix.lower() in TEXT and p.name not in (SELF, "check_scrub.py"):
        text = p.read_text(encoding="utf-8", errors="replace")
        for pattern, why in LOCAL:
            if pattern.search(text):
                return why
        if GPL.search(text) and not gpl_allowed(p):
            return ("GPL text in an undeclared file (licence, notice or "
                    "LICENSES/PROVENANCE.md entry required)")
    return None


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tracked", action="store_true")
    args = ap.parse_args()
    rows = tracked_files() if args.tracked else walk_files()
    bad = [(p, why) for p in rows if p.exists() for why in [problems(p)] if why]
    size = sum(p.stat().st_size for p in rows if p.exists())
    print("checked %d file(s), %.1f MB" % (len(rows), size / 1e6))
    for p, why in bad[:80]:
        print("REFUSE %-64s %s" % (p.as_posix(), why))
    if bad:
        print("%d refused file(s)" % len(bad))
        return 1
    print("OK: no game data, binaries, media, dump XMLs or local paths; "
          "GPL text only where declared")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

