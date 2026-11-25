import struct

import pytest

from lower_xbox_dxil import desktop_root, lower_ir


MEDIAN = (
    'target triple = "dxil-ms-xb2"\n'
    "  %7 = call float @xbox.Med3_F32(i32 10, float %a, float %b, float %c)\n"
    "declare float @xbox.Med3_F32(i32, float, float, float) #0\n"
)


def test_median_lowering_preserves_ssa_and_signed_opcode_shape():
    ir = lower_ir(MEDIAN)
    assert "@xbox." not in ir
    assert 'target triple = "dxil-ms-dx"' in ir
    assert ir.count("call float @dx.op.binary.f32(") == 4
    assert "%7 = call float @dx.op.binary.f32(i32 35" in ir
    assert ir.count("declare float @dx.op.binary.f32(") == 1


@pytest.mark.parametrize("extra, reason", [
    ("declare i32 @xbox.ReadLane.i32(i32, i32, i32)", "unhandled intrinsics"),
    ("declare i32 @dx.op.waveGetLaneIndex(i32)", "wave-dependent"),
])
def test_lowering_refuses_unknown_and_wave_dependent_ir(extra, reason):
    with pytest.raises(ValueError, match=reason):
        lower_ir(MEDIAN + extra)


def test_root_normalization_only_clears_known_console_bits():
    root = struct.pack("<6I", 2, 1, 24, 0, 24, 0x03000001) + b"payload"
    normalized = desktop_root(root)
    assert normalized[:20] == root[:20]
    assert normalized[24:] == root[24:]
    assert struct.unpack_from("<I", normalized, 20)[0] == 1
