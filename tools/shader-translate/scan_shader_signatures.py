"""Count DXBC/DXIL/XDAT signatures in package binaries (read-only, chunked).

    python scan_shader_signatures.py <package-dir> [suffixes...]

Default suffixes: .dll .exe .xvd (add .rpf explicitly if wanted; the big
archives are streamed, not loaded into memory).
"""
import sys
from pathlib import Path

root = Path(sys.argv[1])
args = sys.argv[2:]
files = [Path(a) for a in args if Path(a).is_file()]
suffixes = tuple(a for a in args if not Path(a).is_file()) or (".dll", ".exe", ".xvd")
CHUNK = 32 << 20
candidates = files or sorted(p for p in root.rglob("*")
                             if p.is_file() and p.suffix.lower() in suffixes)
for p in candidates:
    counts = {b"DXBC": 0, b"DXIL": 0, b"XDAT": 0}
    tail = b""
    size = 0
    with p.open("rb") as f:
        while True:
            chunk = f.read(CHUNK)
            if not chunk:
                break
            size += len(chunk)
            window = tail + chunk
            for sig in counts:
                counts[sig] += window.count(sig)
            tail = window[-8:]
    if any(counts.values()):
        print(f"{p.relative_to(root)!s:55s} size={size:>12d} "
              f"DXBC={counts[b'DXBC']:>7d} DXIL={counts[b'DXIL']:>7d} XDAT={counts[b'XDAT']:>7d}")
