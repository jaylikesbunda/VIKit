"""Unit tests for the material dependency manifest helpers (no package reads)."""
from __future__ import annotations

import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import material_deps as md  # noqa: E402


class MaterialDepsTests(unittest.TestCase):
    def test_slot_notes_parse_the_declared_missing_text(self):
        meta = {"case": {"missing": [
            "slot 1 (specular) resolves to BCPack-class opaque pages",
            "slot 3 has no TTDB descriptor match",
        ]}}
        notes = md._slot_notes(meta)
        self.assertIn(1, notes)
        self.assertIn(3, notes)
        self.assertIn("BCPack", notes[1])

    def test_role_prefers_the_case_plan(self):
        meta = {"case": {"albedo": {"slot": 0}, "bump": {"slot": 2}}}
        self.assertEqual(md._role_for(0, [], meta), "albedo")
        self.assertEqual(md._role_for(2, ["speculartex"], meta), "bump")
        self.assertEqual(md._role_for(1, ["speculartex"], meta), "specular")
        self.assertEqual(md._role_for(9, [], meta), "slot9")

    def test_role_falls_back_to_parameter_names(self):
        self.assertEqual(md._role_for(0, ["diffusetex"], {}), "albedo")
        self.assertEqual(md._role_for(1, ["bumptex"], {}), "bump")

    def test_reason_for_unresolved_and_opaque(self):
        code, text = md._reason_for_status("unresolved_layout", "", "note")
        self.assertEqual(code, "unresolved_layout")
        self.assertIn("not verified", text)
        code, text = md._reason_for_status("opaque", "none", "note")
        self.assertEqual(code, "bcpack_opaque")
        self.assertIn("BCPack", text)
        code, _ = md._reason_for_status("ok", "full", "")
        self.assertEqual(code, "")

    def test_contiguous_prefix(self):
        self.assertTrue(md.is_contiguous_prefix([0, 1, 2]))
        self.assertFalse(md.is_contiguous_prefix([1, 2]))
        self.assertFalse(md.is_contiguous_prefix([]))


if __name__ == "__main__":
    unittest.main()
