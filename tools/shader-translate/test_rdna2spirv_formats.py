"""GFX10 buffer-format coverage in the vendored RDNA2 SPIR-V translator.

The vertex fetch path decodes packed RAGE normals/tangents from the GFX10
unified format code.  These checks pin the SNORM/SINT/USCALED/SSCALED and
10/11-bit packed entries against tools/shader-translate/gfx10_formats.py so a
future table edit cannot silently drop a format the title uses.
"""
import importlib.util
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
external-translator = ROOT / "third_party" / "external-translator-gpl" / "tools" / "rdna2spirv.py"
sys.path.insert(0, str(ROOT / "tools" / "shader-translate"))


def load_leonida():
    spec = importlib.util.spec_from_file_location("leonida_rdna2spirv", external-translator)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@unittest.skipUnless(external-translator.is_file(), "third_party/external-translator-gpl is not present")
class FormatTableTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_leonida()
        cls.formats = cls.mod.Gen.FORMATS

    def test_r8_r16_snorm(self):
        self.assertEqual(self.formats[2], (1, "snorm", (8,)))
        self.assertEqual(self.formats[8], (2, "snorm", (16,)))

    def test_packed_snorm_normal_tangent(self):
        self.assertEqual(self.formats[15], (2, "snorm", (8, 8)))
        self.assertEqual(self.formats[24], (4, "snorm", (16, 16)))
        self.assertEqual(self.formats[45], (4, "snorm", (10, 10, 10, 2)))
        self.assertEqual(self.formats[51], (4, "snorm", (2, 10, 10, 10)))

    def test_packed_10_11_11_and_11_11_10(self):
        self.assertEqual(self.formats[30], (4, "unorm", (10, 11, 11)))
        self.assertEqual(self.formats[31], (4, "snorm", (10, 11, 11)))
        self.assertEqual(self.formats[37], (4, "unorm", (11, 11, 10)))
        self.assertEqual(self.formats[38], (4, "snorm", (11, 11, 10)))
        for code in (30, 31, 32, 33, 34, 35, 37, 38, 39, 40, 41, 42):
            self.assertIn(code, self.formats)

    def test_scaled_and_sint_classes(self):
        self.assertEqual(self.formats[3], (1, "uscaled", (8,)))
        self.assertEqual(self.formats[4], (1, "sscaled", (8,)))
        self.assertEqual(self.formats[6], (1, "sint", (8,)))
        self.assertEqual(self.formats[32], (4, "uscaled", (10, 11, 11)))
        self.assertEqual(self.formats[33], (4, "sscaled", (10, 11, 11)))
        self.assertEqual(self.formats[35], (4, "sint", (10, 11, 11)))

    def test_agrees_with_shader_translate_table(self):
        import gfx10_formats
        for code, (size, kind, widths) in self.formats.items():
            name, gkind, gwidths, bits = gfx10_formats.info(code)
            if gkind == "INVALID":
                continue
            self.assertEqual(widths, gwidths, name)
            self.assertEqual(size * 8, bits, name)


if __name__ == "__main__":
    unittest.main()
