"""UI/boot combination coverage lock for the texture-boot path.

The UI shards ``data/ttdb/ui/ttdb_ui.ttpf`` and ``data/ttdb/ui/platform.ttpf``
were censused in ``extract/texture-2026-11-22/census.tsv``.  Every shipped UI
texture is one of the 83 ``(mode, DXGI, width, height, mips, slices)``
combinations in :data:`UI_COMBOS`; ``span`` is the stored byte count.  This test
locks three things for the boot path:

* the Python model sizes every combination exactly (``surface_size == span``)
  and its coverage gate passes;
* each distinct ``(mode, DXGI, mips)`` triple detiles byte-for-byte;
* the native GFX10 model that ``tools/devicex-proxy/src/devicex_texboot.cpp``
  dispatches to (``tb_mode_from_layout`` / ``tb_format_from_dxgi`` /
  ``tb_tiled_size`` / ``tb_detile``) covers every combination, including the
  array/cube slice counts the UI data does not exercise.

The table is derived (read-only) from the census.  Regenerate it from
``extract/texture-boot-ui-final/ui-combos.tsv`` if the census changes.
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import unittest

_HERE = os.path.dirname(os.path.abspath(__file__))
_TOOLS = os.path.dirname(os.path.dirname(_HERE))
sys.path.insert(0, os.path.dirname(_HERE))
sys.path.insert(0, os.path.join(_TOOLS, "detile"))
sys.path.insert(0, os.path.join(_TOOLS, "ttpf"))

import boot  # noqa: E402
from formats import format_for_dxgi  # noqa: E402

NATIVE = os.path.join(os.path.dirname(_HERE), "native")
PROBE = os.path.join(_HERE, "ui_coverage.cpp")

# (mode, DXGI code, width, height, mips, slices, stored span bytes)
UI_COMBOS = [
    ('SW_4K_S', 65, 16, 64, 7, 1, 4096),
    ('SW_4K_S', 65, 64, 64, 1, 1, 4096),
    ('SW_4K_S', 65, 128, 128, 1, 1, 16384),
    ('SW_4K_S', 65, 256, 128, 1, 1, 32768),
    ('SW_4K_S', 65, 256, 256, 2, 1, 81920),
    ('SW_4K_S', 65, 1024, 64, 1, 1, 65536),
    ('SW_4K_S', 71, 4, 4, 3, 1, 4096),
    ('SW_4K_S', 71, 16, 16, 5, 1, 4096),
    ('SW_4K_S', 71, 64, 64, 7, 1, 4096),
    ('SW_4K_S', 71, 128, 128, 1, 1, 8192),
    ('SW_4K_S', 71, 256, 256, 1, 1, 32768),
    ('SW_4K_S', 71, 256, 256, 2, 1, 40960),
    ('SW_4K_S', 71, 256, 512, 1, 1, 65536),
    ('SW_4K_S', 71, 512, 256, 1, 1, 65536),
    ('SW_4K_S', 71, 1024, 4, 1, 1, 32768),
    ('SW_4K_S', 77, 4, 4, 3, 1, 4096),
    ('SW_4K_S', 77, 16, 16, 5, 1, 4096),
    ('SW_4K_S', 77, 32, 32, 6, 1, 4096),
    ('SW_4K_S', 77, 64, 32, 1, 1, 4096),
    ('SW_4K_S', 77, 64, 64, 1, 1, 4096),
    ('SW_4K_S', 77, 64, 256, 1, 1, 16384),
    ('SW_4K_S', 77, 128, 32, 1, 1, 8192),
    ('SW_4K_S', 77, 128, 64, 1, 1, 8192),
    ('SW_4K_S', 77, 128, 128, 1, 1, 16384),
    ('SW_4K_S', 77, 128, 256, 1, 1, 32768),
    ('SW_4K_S', 77, 256, 32, 1, 1, 16384),
    ('SW_4K_S', 77, 256, 128, 1, 1, 32768),
    ('SW_4K_S', 77, 256, 256, 1, 1, 65536),
    ('SW_4K_S', 77, 512, 4, 1, 1, 32768),
    ('SW_4K_S', 77, 512, 8, 1, 1, 32768),
    ('SW_4K_S', 77, 512, 64, 1, 1, 32768),
    ('SW_4K_S', 77, 512, 128, 1, 1, 65536),
    ('SW_4K_S', 77, 1024, 64, 1, 1, 65536),
    ('SW_4K_S', 80, 4, 4, 3, 1, 4096),
    ('SW_4K_S', 80, 256, 256, 2, 1, 40960),
    ('SW_4K_S', 98, 8, 128, 1, 1, 8192),
    ('SW_4K_S', 98, 16, 16, 5, 1, 4096),
    ('SW_4K_S', 98, 32, 32, 6, 1, 4096),
    ('SW_4K_S', 98, 64, 64, 1, 1, 4096),
    ('SW_4K_S', 98, 128, 32, 1, 1, 8192),
    ('SW_4K_S', 98, 128, 64, 1, 1, 8192),
    ('SW_4K_S', 98, 128, 128, 1, 1, 16384),
    ('SW_4K_S', 98, 128, 256, 1, 1, 32768),
    ('SW_4K_S', 98, 256, 64, 1, 1, 16384),
    ('SW_4K_S', 98, 256, 128, 1, 1, 32768),
    ('SW_4K_S', 98, 256, 256, 1, 1, 65536),
    ('SW_4K_S', 98, 256, 256, 2, 1, 81920),
    ('SW_4K_S', 98, 512, 32, 1, 1, 32768),
    ('SW_4K_S', 98, 512, 64, 1, 1, 32768),
    ('SW_4K_S', 98, 512, 128, 1, 1, 65536),
    ('SW_4K_S', 98, 1024, 8, 1, 1, 65536),
    ('SW_4K_S', 98, 1024, 64, 1, 1, 65536),
    ('SW_4K_S', 99, 256, 256, 2, 1, 81920),
    ('SW_64K_D', 65, 256, 1024, 1, 1, 262144),
    ('SW_64K_D', 65, 512, 1024, 1, 1, 524288),
    ('SW_64K_D', 71, 512, 512, 1, 1, 131072),
    ('SW_64K_D', 71, 512, 1024, 1, 1, 262144),
    ('SW_64K_D', 71, 1024, 512, 1, 1, 262144),
    ('SW_64K_D', 71, 1024, 1024, 1, 1, 524288),
    ('SW_64K_D', 71, 1024, 2048, 1, 1, 1048576),
    ('SW_64K_D', 71, 2048, 1024, 1, 1, 1048576),
    ('SW_64K_D', 77, 256, 512, 1, 1, 131072),
    ('SW_64K_D', 77, 512, 256, 1, 1, 131072),
    ('SW_64K_D', 77, 512, 512, 1, 1, 262144),
    ('SW_64K_D', 77, 512, 1024, 1, 1, 524288),
    ('SW_64K_D', 77, 1024, 128, 1, 1, 262144),
    ('SW_64K_D', 77, 1024, 512, 1, 1, 524288),
    ('SW_64K_D', 77, 1024, 1024, 1, 1, 1048576),
    ('SW_64K_D', 77, 2048, 256, 1, 1, 524288),
    ('SW_64K_D', 77, 2048, 1024, 1, 1, 2097152),
    ('SW_64K_D', 98, 256, 512, 1, 1, 131072),
    ('SW_64K_D', 98, 512, 256, 1, 1, 131072),
    ('SW_64K_D', 98, 512, 512, 1, 1, 262144),
    ('SW_64K_D', 98, 512, 1024, 1, 1, 524288),
    ('SW_64K_D', 98, 1024, 128, 1, 1, 262144),
    ('SW_64K_D', 98, 1024, 256, 1, 1, 262144),
    ('SW_64K_D', 98, 1024, 512, 1, 1, 524288),
    ('SW_64K_D', 98, 1024, 1024, 1, 1, 1048576),
    ('SW_64K_D', 98, 1024, 2048, 1, 1, 2097152),
    ('SW_64K_D', 98, 2048, 64, 1, 1, 524288),
    ('SW_64K_D', 98, 2048, 512, 1, 1, 1048576),
    ('SW_64K_D', 98, 2048, 1024, 1, 1, 2097152),
    ('SW_64K_D', 98, 2048, 2048, 1, 1, 4194304),
]


def _distinct_triples():
    """One representative (smallest area) shape per (mode, dxgi, mips, slices)."""
    best = {}
    for mode, dxgi, w, h, mips, slices, span in UI_COMBOS:
        key = (mode, dxgi, mips, slices)
        if key not in best or w * h < best[key][0] * best[key][1]:
            best[key] = (w, h, span)
    return best


class TestUIBootCombinations(unittest.TestCase):
    """Every shipped UI texture's (mode, format, mip, slice) is modelled."""

    def test_combination_table_is_complete(self):
        self.assertEqual(len(UI_COMBOS), 83)
        self.assertEqual(sum(1 for c in UI_COMBOS if c[5] == 1), 83,
                         "the UI shards have no array/cube slices")

    def test_every_combination_is_sized_exactly(self):
        for mode, dxgi, w, h, mips, slices, span in UI_COMBOS:
            with self.subTest(mode=mode, dxgi=dxgi, size=(w, h), mips=mips):
                bp = boot.plan(None, w, h, mips=mips, array_size=slices,
                               mode=mode, dxgi=dxgi, payload_size=span)
                self.assertEqual(bp.surface_size, span)
                self.assertEqual(bp.mode, mode)
                self.assertEqual(bp.mips, mips)
                self.assertEqual(bp.array_size, slices)
                report = boot.coverage(bp, span)
                self.assertTrue(report["ok"], report)
                self.assertEqual(report["collisions"], 0)

    def test_every_mode_format_mip_triple_detiles(self):
        for (mode, dxgi, mips, slices), (w, h, span) in sorted(_distinct_triples().items()):
            with self.subTest(mode=mode, dxgi=dxgi, mips=mips):
                bp = boot.plan(None, w, h, mips=mips, array_size=slices,
                               mode=mode, dxgi=dxgi, payload_size=span)
                payload, tight = boot.synthetic_payload(bp)
                self.assertEqual(len(payload), span)
                result = boot.detile(bp, payload)
                self.assertTrue(result.report["ok"], result.report)
                for key, data in tight.items():
                    self.assertEqual(result.tight[key], data)

    def test_formats_are_all_classified(self):
        for dxgi in sorted({c[1] for c in UI_COMBOS}):
            with self.subTest(dxgi=dxgi):
                self.assertIsNotNone(format_for_dxgi(dxgi))


class TestUINativeCoverage(unittest.TestCase):
    """devicex_texboot.cpp's native model covers the same combinations."""

    @classmethod
    def setUpClass(cls):
        gpp = shutil.which("g++")
        if not gpp:
            raise unittest.SkipTest("g++ not available")
        cls.tmp = tempfile.mkdtemp(prefix="texboot-ui-")
        cls.exe = os.path.join(cls.tmp, "ui_coverage.exe")
        build = subprocess.run(
            [gpp, "-std=c++17", "-O2", "-I", NATIVE, "-o", cls.exe,
             PROBE, os.path.join(NATIVE, "texboot_native.cpp")],
            capture_output=True, text=True)
        if build.returncode != 0:
            raise AssertionError("ui_coverage build failed:\n" + build.stderr)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(getattr(cls, "tmp", ""), ignore_errors=True)

    def _run(self, rows):
        path = os.path.join(self.tmp, "combos.tsv")
        with open(path, "w", encoding="utf-8") as f:
            f.write("mode\tdxgi\twidth\theight\tmips\tslices\tspan\tcount\n")
            for r in rows:
                f.write("\t".join(str(v) for v in r) + "\n")
        return subprocess.run([self.exe, path], capture_output=True, text=True)

    def test_native_covers_every_ui_combination(self):
        rows = [(m, d, w, h, mi, s, sp, 1) for (m, d, w, h, mi, s, sp) in UI_COMBOS]
        result = self._run(rows)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("gaps: mode=0 format=0 size=0 roundtrip=0", result.stdout)
        self.assertIn("combos=83 textures=83", result.stdout)

    def test_native_covers_array_and_cube_slices(self):
        # The UI data is all single-slice; a cube/array texture is the same
        # 2-D model with slices 6.  Cross-check the native size against the
        # Python model and require a byte-exact round trip.
        rows = []
        for (mode, dxgi, mips, slices), (w, h, _span) in sorted(_distinct_triples().items()):
            for extra in (2, 6):
                bp = boot.plan(None, w, h, mips=mips, array_size=extra,
                               mode=mode, dxgi=dxgi)
                rows.append((mode, dxgi, w, h, mips, extra, bp.surface_size, 1))
        result = self._run(rows)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("gaps: mode=0 format=0 size=0 roundtrip=0", result.stdout)
        self.assertIn("textures=%d" % len(rows), result.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
