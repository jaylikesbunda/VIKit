"""Inventory byte-identical DXBC captures once across live dump directories."""

import hashlib
from pathlib import Path


def default_dirs(root):
    loader = root / "tools" / "guest-loader"
    return [loader / "devicex-dumps", *sorted((loader / "build").glob("cycle-*/psox"))]


def discover(directories, explicit=()):
    seen = set()
    paths = list(explicit)
    for directory in directories:
        paths.extend(sorted(p for p in directory.rglob("*") if p.is_file()))
    strict = set(explicit)
    for path in paths:
        try:
            with path.open("rb") as f:
                if f.read(4) != b"DXBC":
                    if path in strict:
                        raise ValueError(f"{path}: not a DXBC container")
                    continue
                raw = b"DXBC" + f.read()
        except OSError as exc:
            if path in strict:
                raise
            print(f"skipping unreadable dump {path}: {exc}", flush=True)
            continue
        digest = hashlib.sha256(raw).digest()
        if digest not in seen:
            seen.add(digest)
            yield path, raw
