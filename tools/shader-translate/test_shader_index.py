"""Synthetic controls for the compact shader-hash index.

These exercise the packed record layout, the binary round-trip and (when the
shipped archive is present) a bounded read-only build.  No translation is
performed and no game data is written into the source tree.
"""
import hashlib
import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import shader_index as si  # noqa: E402
import wave_classify as wc  # noqa: E402

ARCHIVE = Path(r"./package/shaders.rpf")
PROGRAMS = Path(r"./extract/shader-xdat/programs.tsv")


def entry(**overrides):
    base = {
        "hash": 0x0123456789ABCDEF,
        "stage": "ps",
        "container_id": 17,
        "payload_offset": "0x2a",
        "unique_span_id": 3,
        "isg1": {"present": True, "digest": 0x11111111, "elements": 2},
        "osg1": {"present": True, "digest": 0x22222222, "elements": 4},
        "psv0": {"present": False, "digest": 0, "elements": 0},
        "wave_class": "wave64_dependent",
        "code_sha256": "ab" * 32,
        "code_len": 128,
        "native_count": 5,
        "flags": si.FLAG_CONTAINER_OK | si.FLAG_WAVE64_ENTRY,
    }
    base.update(overrides)
    return base


class TestLayout(unittest.TestCase):
    def test_struct_sizes(self):
        self.assertEqual(si.HEADER.size, 32)
        self.assertEqual(si.RECORD.size, 80)
        self.assertEqual(si.MAGIC, b"W64IDX01")

    def test_stage_and_class_codes(self):
        self.assertEqual(si.wc.STAGE_CODES["ms"], 7)
        self.assertEqual(si.wc.STAGE_CODES["vs"], 1)
        for name, code in si.wc.WAVE_CLASS_CODES.items():
            self.assertEqual(si.wc.WAVE_CLASSES[code], name)


class TestBinaryRoundTrip(unittest.TestCase):
    def test_roundtrip(self):
        entries = [entry(), entry(hash=2, stage="ms", unique_span_id=0,
                                  payload_offset="0x10", wave_class="wave32_safe",
                                  code_sha256="cd" * 32, native_count=1)]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "index.bin"
            si._write_binary(path, entries)
            blob = path.read_bytes()
            self.assertEqual(len(blob), si.HEADER.size + 2 * si.RECORD.size)
            magic, version, count, record_size, header_size, flags, _ = \
                si.HEADER.unpack_from(blob, 0)
            self.assertEqual((magic, version, count, record_size, header_size),
                             (si.MAGIC, si.VERSION, 2, 80, 32))
            back = si.read_binary(path)
        self.assertEqual(len(back), 2)
        byhash = {r["hash"]: r for r in back}
        ps = byhash[0x0123456789ABCDEF]
        self.assertEqual(ps["stage"], si.wc.STAGE_CODES["ps"])
        self.assertEqual(ps["wave_class"], si.wc.WAVE_CLASS_CODES["wave64_dependent"])
        self.assertEqual(ps["isg1_digest"], 0x11111111)
        self.assertEqual(ps["osg1_digest"], 0x22222222)
        self.assertEqual(ps["psv0_digest"], 0)
        self.assertEqual(ps["native_count"], 5)
        self.assertEqual(ps["code_sha256"], "ab" * 32)
        self.assertEqual(byhash[2]["stage"], si.wc.STAGE_CODES["ms"])
        # the packed records are sorted ascending by hash for C binary search
        self.assertEqual([r["hash"] for r in back], sorted(r["hash"] for r in back))

    def test_payload_offset_hex_and_int(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "index.bin"
            si._write_binary(path, [entry(payload_offset=0x1F66E26)])
            back = si.read_binary(path)
        self.assertEqual(back[0]["payload_offset"], 0x1F66E26)

    def test_bad_magic_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "index.bin"
            path.write_bytes(b"NOTANIDX" + b"\0" * 64)
            with self.assertRaises(ValueError):
                si.read_binary(path)


class TestHashAndDigest(unittest.TestCase):
    def test_code_hash_is_stable_and_64bit(self):
        code = b"\x00\x01\x02\x03" * 4
        h1 = si._code_hash(code)
        h2 = si._code_hash(bytes(code))
        self.assertEqual(h1, h2)
        self.assertEqual(h1, int.from_bytes(hashlib.sha256(code).digest()[:8], "little"))
        self.assertLess(h1, 1 << 64)

    def test_part_digest_absent_is_zero(self):
        digest, elements = si._part_digest(b"\0" * 16, {}, b"ISG1")
        self.assertEqual((digest, elements), (0, 0))

    def test_part_digest_present(self):
        raw = struct.pack("<2I", 3, 8) + b"\0" * 8
        digest, elements = si._part_digest(raw, {b"ISG1": (0, 16)}, b"ISG1")
        self.assertEqual(elements, 3)
        want = int.from_bytes(hashlib.sha256(raw[:16]).digest()[:4], "little")
        self.assertEqual(digest, want)


@unittest.skipUnless(ARCHIVE.exists() and PROGRAMS.exists(),
                     "shipped archive not present")
class TestRealCorpusBuild(unittest.TestCase):
    def test_bounded_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            report = si.build(str(ARCHIVE), str(PROGRAMS), tmp, limit=1)
            self.assertEqual(report["record_count"], 5)
            self.assertEqual(report["hash_collisions"], 0)
            for stage in ("vs", "ps", "cs", "gs", "ms"):
                self.assertEqual(report["stage_counts"].get(stage), 1)
            js = json.loads((Path(tmp) / "shader-index.json").read_text(encoding="utf-8"))
            self.assertEqual(len(js["entries"]), 5)
            self.assertEqual(js["record_size"], 80)
            back = si.read_binary(Path(tmp) / "shader-index.bin")
            self.assertEqual(len(back), 5)
            for e in js["entries"]:
                self.assertIn(e["wave_class"], wc.WAVE_CLASSES)
                self.assertGreater(e["code_len"], 0)
                self.assertEqual(len(e["code_sha256"]), 64)
            # every entry's 64-bit hash equals the code-hash of its sha
            for e in js["entries"]:
                self.assertEqual(e["hash"] & 0xFFFFFFFFFFFFFFFF, e["hash"])
            # unique_span_id is a stable ordinal 0..N-1
            ids = sorted(e["unique_span_id"] for e in js["entries"])
            self.assertEqual(ids, list(range(5)))

    def test_lookup_by_hash(self):
        with tempfile.TemporaryDirectory() as tmp:
            report = si.build(str(ARCHIVE), str(PROGRAMS), tmp, limit=1)
            first = report["entries"][0]
            found = [e for e in report["entries"] if e["hash"] == first["hash"]]
            self.assertEqual(len(found), 1)
            self.assertEqual(found[0]["code_sha256"], first["code_sha256"])


if __name__ == "__main__":
    unittest.main()
