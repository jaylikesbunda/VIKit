#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""GPU micro-tests for the logical-HLSL constructs (see logical_parity.py).

Each case is one D3D12 draw into a 1x1 RGBA32F target compared with a CPU
reference, byte for byte: SNORM and BC5 sampling, flat interpolation, DST_SEL
channel selection, and SampleCmpLevelZero.  The tests skip when the D3D12 or
DXC toolchain is unavailable.
"""
from __future__ import annotations

import os
import sys
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import logical_parity as LP  # noqa: E402


def _d3d12_present() -> bool:
    root = os.environ.get("SystemRoot", r"C:\Windows")
    return os.path.isfile(os.path.join(root, "System32", "d3d12.dll"))


def _dxc_present() -> bool:
    try:
        LP.build_tools(Path(os.environ.get("TEMP", ".")) / "logical-micro-probe")
        return True
    except Exception:
        return False


pytestmark = pytest.mark.skipif(not (_d3d12_present() and _dxc_present()),
                                reason="D3D12/DXC unavailable")


def test_gpu_micro_cases_are_byte_identical(tmp_path):
    L, tools = LP.build_tools(tmp_path)
    rows = LP.run_micro(L, tools, tmp_path, warp=False)
    failed = [r for r in rows if not r.get("equal")]
    assert not failed, failed
    assert len(rows) == 5
