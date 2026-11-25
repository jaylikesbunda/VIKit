"""Tests for the pre-tiled Xbox texture boot path.

Run from ``.``::

    python -m unittest discover -s tools/texture-boot/tests -v

Synthetic cases build a tiled payload with the model's own inverse
(``Surface.encode_mip``) and require the detile to reproduce the gradient byte
for byte.  The real sample reads one shipped texture read-only through
``tools/detile`` and is skipped when the package is absent.
"""
from __future__ import annotations

import os
import sys
import unittest

import numpy as np

_HERE = os.path.dirname(os.path.abspath(__file__))
_TOOLS = os.path.dirname(os.path.dirname(_HERE))
sys.path.insert(0, os.path.dirname(_HERE))
sys.path.insert(0, os.path.join(_TOOLS, "detile"))
sys.path.insert(0, os.path.join(_TOOLS, "ttpf"))

import boot  # noqa: E402
from boot import Refused  # noqa: E402
from formats import FORMATS  # noqa: E402
from gfx10 import predicted_size, surface  # noqa: E402

PACKAGE = os.environ.get("XBOX_PACKAGE", r".\package")
REAL_GRAPHICS = "data/ttdb/graphics/ttdb_graphics.ttpf"


def package_available() -> bool:
    return os.path.isdir(os.path.join(PACKAGE, "data", "ttdb"))


class TestElementOffsets(unittest.TestCase):
    """The boot path's addressing must be the detile track's addressing."""

    def test_matches_decode_mip(self):
        for mode in boot.SUPPORTED_MODES:
            for name in ("BC1", "BC7", "RGBA8", "A8"):
                fmt = FORMATS[name]
                width = height = 256
                mips = 9
                surf = surface(width, height, fmt.block_width, fmt.block_height,
                               fmt.bytes_per_block, mode, mips)
                bp = boot.plan(None, width, height, mips=mips, mode=mode,
                               format_name=name)
                payload, tight = boot.synthetic_payload(bp)
                for level in range(mips):
                    mip = surf.mips[level]
                    y, x = np.indices((mip.height, mip.width))
                    offs = boot._element_offsets(bp, level, 0)
                    for (yy, xx) in ((0, 0), (mip.height - 1, mip.width - 1),
                                     (mip.height // 2, mip.width // 3)):
                        self.assertEqual(int(offs[yy, xx]),
                                         surf.coord_to_offset(mip, int(xx), int(yy)),
                                         f"{mode} {name} L{level} ({xx},{yy})")
                    gathered = surf.decode_mip(payload, level, 0)
                    self.assertEqual(gathered, tight[(0, level)],
                                     f"{mode} {name} L{level}")


class TestRoundTrip(unittest.TestCase):
    """Tiled payload -> linear -> (model) -> same payload."""

    def _check(self, name, width, height, mode, mips=None, array_size=1):
        fmt = FORMATS[name]
        bp = boot.plan(None, width, height, mips=mips, array_size=array_size,
                       mode=mode, format_name=name)
        payload, tight = boot.synthetic_payload(bp)
        self.assertEqual(len(payload), bp.surface_size)
        result = boot.detile(bp, payload)
        for (slice_index, level), data in tight.items():
            self.assertEqual(result.tight[(slice_index, level)], data,
                             f"{name} {mode} L{level} S{slice_index}")
        self.assertTrue(result.report["ok"], result.report)
        return bp, payload, result

    def test_4k_bc7_full_chain(self):
        self._check("BC7", 512, 512, "SW_4K_S")

    def test_4k_bc1_mip_tail(self):
        self._check("BC1", 256, 256, "SW_4K_S")

    def test_64k_bc5_arrays(self):
        self._check("BC5", 256, 256, "SW_64K_D", array_size=4)

    def test_64k_rgba8_single_mip(self):
        self._check("RGBA8", 512, 512, "SW_64K_D", mips=1)

    def test_non_multiple_of_tile(self):
        # 100x60 RGBA8 is not a multiple of any tile: the surface carries
        # in-tile padding, which must be reported, not refused.
        bp, _, result = self._check("RGBA8", 100, 60, "SW_4K_S")
        self.assertGreater(result.report["padding_bytes"], 0)
        self.assertEqual(result.report["collisions"], 0)

    def test_every_format_sizes_and_detiles(self):
        for name in sorted(FORMATS):
            with self.subTest(format=name):
                self._check(name, 128, 128, "SW_4K_S", mips=3)


class TestUploadFootprint(unittest.TestCase):
    """The PC-side placement is D3D12 shaped."""

    def test_row_pitch_and_placement_alignment(self):
        bp = boot.plan(None, 100, 60, mode="SW_4K_S", format_name="RGBA8")
        payload, _ = boot.synthetic_payload(bp)
        result = boot.detile(bp, payload)
        self.assertEqual(len(result.upload), bp.upload_size)
        self.assertEqual(bp.upload_size % boot.UPLOAD_PLACEMENT_ALIGN, 0)
        for sr in bp.subresources:
            self.assertEqual(sr.upload_row_pitch % boot.UPLOAD_ROW_ALIGN, 0)
            self.assertEqual(sr.upload_offset % boot.UPLOAD_PLACEMENT_ALIGN, 0)
            self.assertGreaterEqual(sr.upload_row_pitch, sr.row_bytes)
            self.assertEqual(sr.linear_size, sr.row_bytes * sr.rows)

    def test_upload_rows_match_tight_rows(self):
        bp = boot.plan(None, 96, 96, mode="SW_64K_D", format_name="BC3", mips=2)
        payload, _ = boot.synthetic_payload(bp)
        result = boot.detile(bp, payload)
        arr = np.frombuffer(result.upload, dtype=np.uint8)
        for sr in bp.subresources:
            tight = np.frombuffer(result.tight[(sr.slice, sr.level)], dtype=np.uint8)
            tight = tight.reshape(sr.rows, sr.row_bytes)
            placed = arr[sr.upload_offset:sr.upload_offset
                         + sr.upload_row_pitch * sr.rows]
            placed = placed.reshape(sr.rows, sr.upload_row_pitch)
            self.assertTrue(np.array_equal(placed[:, :sr.row_bytes], tight))
            # The padding columns of the row must stay zero.
            self.assertEqual(int(placed[:, sr.row_bytes:].sum()), 0)

    def test_placed_footprint_shape(self):
        computer = boot.texture_computer(None, 512, 512, mips=10,
                                         format_name="BC7", mode="SW_4K_S")
        placed = computer.placed_footprint(0, 0)
        self.assertEqual(placed["Footprint"]["RowPitch"] % 256, 0)
        self.assertEqual(placed["Footprint"]["Width"], 128)   # 512/4 blocks
        self.assertEqual(placed["Footprint"]["Height"], 128)
        self.assertEqual(placed["Offset"], 0)


class TestFootprintValidation(unittest.TestCase):
    """A wrong mode or a wrong byte count must be refused, not sheared."""

    def test_short_payload_refused(self):
        bp = boot.plan(None, 512, 512, mode="SW_4K_S", format_name="BC7")
        payload, _ = boot.synthetic_payload(bp)
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, mode="SW_4K_S", format_name="BC7",
                      payload_size=len(payload) - 4096)
        self.assertEqual(ctx.exception.reason, "payload_short")
        with self.assertRaises(Refused):
            boot.detile(bp, payload[:-4096])

    def test_wrong_mode_has_a_different_footprint(self):
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, mode="SW_64K_D", format_name="BC7",
                      payload_size=predicted_size(512, 512, 4, 4, 16, "SW_4K_S", 10))
        self.assertEqual(ctx.exception.reason, "payload_short")

    def test_slack_accepted_only_when_asked(self):
        size = predicted_size(256, 256, 4, 4, 8, "SW_4K_S", 9)
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 256, 256, mode="SW_4K_S", format_name="BC1",
                      payload_size=size + 65536)
        self.assertEqual(ctx.exception.reason, "payload_slack")
        bp = boot.plan(None, 256, 256, mode="SW_4K_S", format_name="BC1",
                       payload_size=size + 65536, exact=False)
        self.assertEqual(bp.slack, 65536)

    def test_infer_mode_from_exact_footprint(self):
        # The footprint narrows the tile class but not the _S/_D pattern, so
        # the resolver refuses and names the modes that share the size.
        size = predicted_size(512, 512, 4, 4, 16, "SW_64K_D", 10)
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, format_name="BC7", payload_size=size)
        self.assertEqual(ctx.exception.reason, "footprint_ambiguous")
        self.assertIn("SW_64K_D", ctx.exception.detail)
        self.assertEqual(boot.infer_mode(size, FORMATS["BC7"], 512, 512, 10,
                                         modes=("SW_64K_D",)), "SW_64K_D")

    def test_plan_records_when_the_footprint_is_blind(self):
        bp = boot.plan(None, 512, 512, mips=10, format_name="BC7",
                       mode="SW_64K_D")
        self.assertIn("modes_sharing_footprint", bp.uninterpreted)
        self.assertIn("SW_64K_S", bp.uninterpreted["modes_sharing_footprint"])
        self.assertIn("does not separate", bp.evidence)

    def test_infer_mode_refuses_an_impossible_size(self):
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, format_name="BC7", payload_size=12345)
        self.assertEqual(ctx.exception.reason, "footprint_mismatch")
        self.assertIn("SW_4K_S=", ctx.exception.detail)

    def test_footprint_separates_the_tile_class(self):
        # 25x15 BC7 blocks: the 4 KiB tile pads to 32x16, the 64 KiB tile to
        # 64x64, so the byte count rules 64 KiB out.
        size = predicted_size(100, 60, 4, 4, 16, "SW_4K_S", 1)
        self.assertNotEqual(size, predicted_size(100, 60, 4, 4, 16, "SW_64K_D", 1))
        bp = boot.plan(None, 100, 60, mips=1, format_name="BC7",
                       payload_size=size, mode="SW_4K_S")
        sharing = bp.uninterpreted.get("modes_sharing_footprint", [])
        self.assertIn("SW_4K_D", sharing)      # same tile size, same footprint
        self.assertNotIn("SW_64K_S", sharing)  # ruled out by the byte count
        self.assertNotIn("SW_64K_D", sharing)

    def test_infer_mode_needs_the_pattern(self):
        size = predicted_size(512, 512, 4, 4, 16, "SW_4K_S", 1)
        with self.assertRaises(Refused) as ctx:
            boot.infer_mode(size, FORMATS["BC7"], 512, 512, 1)
        self.assertEqual(ctx.exception.reason, "footprint_ambiguous")
        self.assertEqual(boot.infer_mode(size, FORMATS["BC7"], 512, 512, 1,
                                         modes=("SW_4K_S",)), "SW_4K_S")

    def test_mip_count_is_not_pinned_by_the_footprint(self):
        # 256x256 BC5 SW_64K_D: every count from 2 to 10 has the same size.
        bp = boot.plan(None, 256, 256, mips=9, format_name="BC5",
                       mode="SW_64K_D")
        self.assertIn("mip_counts_sharing_footprint", bp.uninterpreted)
        self.assertIn(9, bp.uninterpreted["mip_counts_sharing_footprint"])
        self.assertIn(2, bp.uninterpreted["mip_counts_sharing_footprint"])

    def test_coverage_reports_padding_and_no_collisions(self):
        bp = boot.plan(None, 100, 60, mips=1, mode="SW_4K_S",
                       format_name="RGBA8")
        payload, _ = boot.synthetic_payload(bp)
        report = boot.verify(bp, payload)
        self.assertTrue(report["ok"])
        self.assertEqual(report["collisions"], 0)
        self.assertEqual(report["covered_bytes"] + report["padding_bytes"],
                         report["payload_size"])
        self.assertEqual(report["elements"], 100 * 60)


class TestLayoutResolution(unittest.TestCase):
    """Layout codes: what is locally provable and what is not."""

    def test_unknown_layout_refused(self):
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, format_name="BC7",
                      layout=boot.D3D12_TEXTURE_LAYOUT_UNKNOWN)
        self.assertEqual(ctx.exception.reason, "layout_unknown")
        self.assertIn("swizzle mode", ctx.exception.missing)

    def test_row_major_refused_for_a_texture(self):
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, format_name="BC7", layout=1)
        self.assertEqual(ctx.exception.reason, "layout_row_major")

    def test_xbox_layout_refused_in_strict_and_named_in_the_refusal(self):
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, format_name="BC7", layout=0x105)
        self.assertEqual(ctx.exception.reason, "layout_mode_conflict")
        self.assertIn("AddrSwizzleMode", ctx.exception.missing)

    def test_xbox_layout_resolves_in_probe(self):
        bp = boot.plan(None, 512, 512, format_name="BC7", layout=0x105,
                       tier="probe")
        self.assertEqual(bp.mode, "SW_4K_S")
        self.assertIn("0x105", bp.evidence)

    def test_corroborated_layout_resolves_in_strict(self):
        # 0x108 = index 8: SPEC calls the depth mode "Z", AddrLib calls it _D.
        bp = boot.plan(None, 512, 512, format_name="BC7", layout=0x108)
        self.assertEqual(bp.mode, "SW_64K_D")
        self.assertIn("0x108", bp.evidence)

    def test_corroborated_layout_without_a_model_refused(self):
        # 0x101 = SW_256B_S both ways, which this model does not implement.
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, format_name="BC7", layout=0x101)
        self.assertEqual(ctx.exception.reason, "mode_not_implemented")

    def test_probe_mode_without_a_model_refused(self):
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, format_name="BC7", layout=0x101,
                      tier="probe")
        self.assertEqual(ctx.exception.reason, "mode_not_implemented")

    def test_caller_mode_beats_the_probe_table(self):
        bp = boot.plan(None, 512, 512, format_name="BC7", layout=0x105,
                       mode="SW_64K_D", tier="probe")
        self.assertEqual(bp.mode, "SW_64K_D")
        self.assertIn("overridden", bp.evidence)

    def test_footprint_refutes_the_table_entry(self):
        # 100x60 BC7: 4 KiB pads to 32x16 blocks, 64 KiB to 64x64, so the
        # caller's mode and the byte count together refute the table row.
        size = predicted_size(100, 60, 4, 4, 16, "SW_4K_S", 1)
        bp = boot.plan(None, 100, 60, mips=1, format_name="BC7", layout=0x108,
                       mode="SW_4K_S", tier="probe", payload_size=size)
        self.assertEqual(bp.mode, "SW_4K_S")
        self.assertIn("refute", bp.evidence)

    def test_strict_refuses_a_mode_that_disagrees_with_the_table(self):
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, format_name="BC7", layout=0x105,
                      mode="SW_64K_D")
        self.assertEqual(ctx.exception.reason, "layout_mode_disagreement")

    def test_unimplemented_mode_refused(self):
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, format_name="BC7", mode="SW_256B_S")
        self.assertEqual(ctx.exception.reason, "mode_not_implemented")

    def test_unknown_dxgi_refused(self):
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, 512, 512, dxgi=7)
        self.assertEqual(ctx.exception.reason, "format_unknown")


class TestTextureComputer(unittest.TestCase):
    """The XGCreateTextureComputer-style helper and its named refusals."""

    def test_sizing_matches_the_model(self):
        computer = boot.texture_computer(None, 256, 256, mips=9, array_size=3,
                                         format_name="BC5", mode="SW_64K_D")
        fp = computer.footprint()
        self.assertEqual(fp["slice_size"], computer.plan.surface.slice_size)
        self.assertEqual(fp["surface_size"],
                         predicted_size(256, 256, 4, 4, 16, "SW_64K_D", 9, 3))
        self.assertEqual(fp["tile"], [64, 64])

    def test_element_offset_and_pitch(self):
        computer = boot.texture_computer(None, 512, 512, mips=10,
                                         format_name="BC7", mode="SW_4K_S")
        surf = computer.plan.surface
        self.assertEqual(computer.element_offset(0, 0, 0, 0),
                         surf.coord_to_offset(surf.mips[0], 0, 0, 0))
        self.assertEqual(computer.pitch(0), surf.required_pitch(0))

    def test_volume_refused_with_the_missing_field(self):
        with self.assertRaises(Refused) as ctx:
            boot.texture_computer(None, 64, 64, format_name="BC7",
                                  mode="SW_4K_S", dimension=4)
        self.assertEqual(ctx.exception.reason, "xgc_missing_dimension_model")
        self.assertIn("3-D", ctx.exception.missing)

    def test_msaa_refused(self):
        with self.assertRaises(Refused) as ctx:
            boot.texture_computer(None, 64, 64, format_name="BC7",
                                  mode="SW_4K_S", sample_count=4)
        self.assertEqual(ctx.exception.reason, "xgc_missing_dimension_model")
        self.assertIn("MSAA", ctx.exception.missing)

    def test_xor_layout_refused_with_the_missing_field(self):
        with self.assertRaises(Refused) as ctx:
            boot.texture_computer(None, 64, 64, format_name="BC7", layout=0x118)
        self.assertEqual(ctx.exception.reason, "xgc_missing_xor_config")
        self.assertIn("XOR", ctx.exception.missing)

    def test_ext_0x34_without_a_mode_refused(self):
        # The FSR4 shape: layout 0x101, desc+0x34 = 3, no swizzle mode from
        # anywhere.  Here the layout resolves (PROBE) but the extension word
        # is still uninterpreted, so the refusal names it.
        with self.assertRaises(Refused) as ctx:
            boot.texture_computer(None, 1920, 1080, format_name="RGBA8",
                                  layout=0x105, ext_0x34=3, tier="probe")
        self.assertEqual(ctx.exception.reason, "xgc_missing_desc_ext_0x34")
        self.assertIn("+0x34", ctx.exception.missing)

    def test_ext_0x34_recorded_when_the_mode_is_known(self):
        computer = boot.texture_computer(None, 1920, 1080, format_name="RGBA8",
                                         mode="SW_4K_S", ext_0x34=3)
        self.assertEqual(computer.plan.uninterpreted["desc_ext_0x34"], 3)


class TestDevicexRecord(unittest.TestCase):
    """The proxy's layout record is enough to build a plan."""

    def test_plan_from_record(self):
        size = predicted_size(1920, 1080, 1, 1, 4, "SW_4K_S", 1)
        record = {"slot_offset": 0x160, "resource": None, "xbox_layout": 0x105,
                  "pc_layout": 0, "dimension": 3, "format": 28,
                  "width": 1920, "height": 1080, "depth_or_array_size": 1,
                  "mip_levels": 1, "heap_type": 1, "ext_0x34": 0,
                  "ext_0x38": 0, "tier": 0, "hr": 0}
        bp = boot.plan_from_devicex_record(record, payload_size=size,
                                           mode="SW_4K_S", tier="probe")
        self.assertEqual(bp.format, "RGBA8")
        self.assertEqual(bp.surface_size, size)
        self.assertEqual(bp.mode, "SW_4K_S")

    def test_layout_and_mode_that_disagree_are_refused(self):
        # 0x101 is SW_256B_S in the PROBE table; a caller claiming SW_4K_S for
        # it is contradicting the record, so the plan refuses.
        record = {"xbox_layout": 0x101, "format": 28, "width": 1920,
                  "height": 1080, "mip_levels": 1, "depth_or_array_size": 1}
        with self.assertRaises(Refused) as ctx:
            boot.plan_from_devicex_record(record, mode="SW_4K_S")
        self.assertEqual(ctx.exception.reason, "layout_mode_disagreement")

    def test_unknown_layout_needs_the_mode(self):
        # layout UNKNOWN + a byte count is not enough on an aligned shape: all
        # four modelled modes have the same footprint, so the refusal says so.
        size = predicted_size(1920, 1080, 1, 1, 4, "SW_4K_S", 1)
        record = {"xbox_layout": 0, "format": 28, "width": 1920, "height": 1080,
                  "mip_levels": 1, "depth_or_array_size": 1}
        with self.assertRaises(Refused) as ctx:
            boot.plan_from_devicex_record(record, payload_size=size)
        self.assertEqual(ctx.exception.reason, "footprint_ambiguous")
        self.assertIn("swizzle mode", ctx.exception.missing)

    def test_missing_field_named(self):
        with self.assertRaises(Refused) as ctx:
            boot.plan_from_devicex_record({"width": 64}, payload_size=4096)
        self.assertIn("mip_levels", ctx.exception.missing)


@unittest.skipUnless(package_available(), f"package not present at {PACKAGE}")
class TestRealSample(unittest.TestCase):
    """Shipped textures, read-only, through the boot path.

    ``MipLevels`` comes from ``extract/texture-2026-11-22/census.tsv``
    (``layout_mips`` column): the byte count alone does not pin it, because the
    mip tail makes several counts share one footprint.
    """

    def _texture(self, ordinal):
        import texture as tx
        info = tx.texture_by_ordinal(PACKAGE, REAL_GRAPHICS, ordinal)
        return info, tx.payload(info), tx

    def test_rgba8_single_tile(self):
        info, payload, tx = self._texture(0)
        code, name, _ = tx.format_from_descriptor(info)
        mode = tx.mode_from_descriptor(int(info["words"][1], 16))
        # census row: data/ttdb/graphics/ttdb_graphics.ttpf#0 -> 1 mip, 1 slice
        bp = boot.plan(None, info["width"], info["height"], mips=1,
                       format_name=name, mode=mode, payload_size=len(payload))
        result = boot.detile(bp, payload)
        self.assertTrue(result.report["ok"])
        self.assertEqual(result.report["collisions"], 0)
        self.assertEqual(bp.surface_size, len(payload))
        # 32x32 RGBA8 in SW_4K_S is exactly one 4 KiB tile.
        self.assertEqual(bp.surface_size, bp.tile_bytes)
        # One tile is not linear: the detile must unswizzle it.
        self.assertNotEqual(result.tight[(0, 0)], payload)
        self.assertEqual(result.tight[(0, 0)], bp.surface.decode_mip(payload, 0))

    def test_bc5_64k_chain_with_slices(self):
        info, payload, tx = self._texture(300)
        code, name, _ = tx.format_from_descriptor(info)
        mode = tx.mode_from_descriptor(int(info["words"][1], 16))
        # census row: ...ttpf#300 -> 9 mips, 8 slices
        bp = boot.plan(None, info["width"], info["height"], mips=9,
                       format_name=name, mode=mode, payload_size=len(payload))
        self.assertEqual(bp.mode, "SW_64K_D")
        self.assertEqual(bp.array_size, 8)
        result = boot.detile(bp, payload)
        self.assertTrue(result.report["ok"])
        # The mip tail lives in one full 64 KiB tile block, so most of it is
        # padding: that is the surface, not an error.
        self.assertGreater(result.report["padding_bytes"], 0)
        # Re-encoding the tight levels reproduces the stored surface exactly.
        rebuilt = np.zeros(bp.surface_size, dtype=np.uint8)
        for sr in bp.subresources:
            tiled = bp.surface.encode_mip(result.tight[(sr.slice, sr.level)],
                                          sr.level, 0)
            base = bp.slice_size * sr.slice
            rebuilt[base:base + bp.slice_size] |= np.frombuffer(tiled, dtype=np.uint8)
        mask = boot.element_mask(bp, len(payload))
        diff = rebuilt != np.frombuffer(payload, dtype=np.uint8)
        # Every element byte is reproduced; only in-tile padding differs (the
        # tail tile is allocated whole and the console left it partly dirty).
        self.assertEqual(int(np.count_nonzero(diff & mask)), 0)
        self.assertGreater(int(np.count_nonzero(diff)), 0)

    def test_a_wrong_mode_is_refused_on_a_real_payload(self):
        info, payload, tx = self._texture(300)
        code, name, _ = tx.format_from_descriptor(info)
        with self.assertRaises(Refused) as ctx:
            boot.plan(None, info["width"], info["height"], mips=9,
                      format_name=name, mode="SW_4K_S", payload_size=len(payload))
        self.assertIn(ctx.exception.reason, ("payload_short", "payload_slack"))


if __name__ == "__main__":
    unittest.main()
