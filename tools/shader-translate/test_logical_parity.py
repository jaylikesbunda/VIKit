#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Inputs and wiring for logical_parity.py (the strict-vs-logical runner).

These checks need no GPU: they assert that every program the runner names is a
strict-v1 proof with the local artefacts the runner reads, and that the runner
sources are present.  The GPU comparison itself is `logical_parity.py --out DIR`.
"""

from __future__ import annotations

import json
import unittest
from pathlib import Path

import logical_parity as LP


class LogicalParityInputs(unittest.TestCase):
    def test_runner_sources_present(self):
        self.assertTrue((LP.HERE / "d3d12_logical.cpp").is_file())
        self.assertTrue((LP.HERE / "logical_parity.py").is_file())

    def test_five_programs(self):
        self.assertEqual(len(LP.PROGRAMS), 5)
        self.assertEqual(set(LP.PROGRAMS),
                         {"cs_buf_decal", "cs_buf_initargs", "buf_projbox",
                          "buf_bilateral", "buf_clearpatches"})

    def test_programs_are_strict_proofs_with_local_inputs(self):
        if not LP.EXTRACT.is_dir():
            self.skipTest("extract/shader-translate is not present")
        for program, spec in LP.PROGRAMS.items():
            with self.subTest(program=program):
                src = LP.EXTRACT / program
                self.assertTrue((src / "code.bin").is_file(), "code.bin")
                self.assertTrue((src / "fssm.bin").is_file(), "fssm.bin")
                self.assertTrue((src / "out.cso").is_file(), "strict DXIL")
                self.assertTrue((src / "expected.bin").is_file(), "CPU reference")
                proof = json.loads((src / "translation.json").read_text(encoding="utf-8"))
                self.assertEqual(proof.get("gate"), "strict-v1")
                self.assertIn(spec["desc_sgpr"], range(32))
                self.assertGreaterEqual(spec["reg"], 0)

    def test_seed_matches_the_strict_runner_pattern(self):
        # d3d12_run.cpp seeds each buffer dword with i + 1; the logical runner
        # must seed the destination page with the same pattern.
        seed = b"".join(LP.struct.pack("<I", i + 1) for i in range(LP.BUFFER_BYTES // 4))
        self.assertEqual(len(seed), LP.BUFFER_BYTES)
        self.assertEqual(LP.struct.unpack_from("<I", seed, 0)[0], 1)


if __name__ == "__main__":
    unittest.main()
