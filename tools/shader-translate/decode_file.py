"""Decode a code.bin with the self-authored decoder and print the listing.

    python decode_file.py <code.bin>
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rdna2  # noqa: E402

code = Path(sys.argv[1]).read_bytes()
for i in rdna2.decode(code):
    print(f"{i.offset:06x}  {code[i.offset:i.offset + i.size].hex():24}  {i.text()}")
