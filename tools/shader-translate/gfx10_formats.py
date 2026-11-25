"""GFX10 resource format facts and element (en/de)coding.

The format numbers are AMD GFX10 unified resource format codes as published in
Mesa's ``src/amd/registers/gfx10-rsrc.json`` (MIT).  This module is an
independent implementation of the *facts* (code -> component layout and numeric
class); no generated table or JSON from any GPL source is copied.

The GFX10 numbering groups formats by component layout, then by numeric class:
``UNORM, SNORM, USCALED, SSCALED, UINT, SINT, FLOAT``.  A 32-bit-per-component
layout only has the integer/float classes, which is why the 32_32 group starts
at ``32_UINT``.
"""
from __future__ import annotations

import struct

# numeric class names, in GFX10 enum order
CLASSES = ("UNORM", "SNORM", "USCALED", "SSCALED", "UINT", "SINT", "FLOAT")

# layout -> (first code, classes present, component widths)
LAYOUTS = {
    "8": (1, CLASSES[:6], (8,)),
    "16": (7, CLASSES[:7], (16,)),
    "8_8": (14, CLASSES[:6], (8, 8)),
    "32": (20, ("UINT", "SINT", "FLOAT"), (32,)),
    "16_16": (23, CLASSES[:7], (16, 16)),
    "10_11_11": (30, CLASSES[:7], (10, 11, 11)),
    "11_11_10": (37, CLASSES[:7], (11, 11, 10)),
    "10_10_10_2": (44, CLASSES[:6], (10, 10, 10, 2)),
    "2_10_10_10": (50, CLASSES[:6], (2, 10, 10, 10)),
    "8_8_8_8": (56, CLASSES[:6], (8, 8, 8, 8)),
    "32_32": (62, ("UINT", "SINT", "FLOAT"), (32, 32)),
    "16_16_16_16": (65, CLASSES[:7], (16, 16, 16, 16)),
    "32_32_32": (72, ("UINT", "SINT", "FLOAT"), (32, 32, 32)),
    "32_32_32_32": (75, ("UINT", "SINT", "FLOAT"), (32, 32, 32, 32)),
}

# A few non-array formats that appear in shipped descriptors.  Numbers and
# semantics are the same public enum (Mesa MIT).
EXTRA = {
    128: ("8_SRGB", "SRGB", (8,)),
    129: ("8_8_SRGB", "SRGB", (8, 8)),
    130: ("8_8_8_8_SRGB", "SRGB", (8, 8, 8, 8)),
    131: ("6E4_FLOAT", "FLOAT", (6 + 4,)),
    132: ("5_9_9_9_FLOAT", "FLOAT", (5, 9, 9, 9)),
    133: ("5_6_5_UNORM", "UNORM", (5, 6, 5)),
    134: ("1_5_5_5_UNORM", "UNORM", (1, 5, 5, 5)),
    135: ("5_5_5_1_UNORM", "UNORM", (5, 5, 5, 1)),
    136: ("4_4_4_4_UNORM", "UNORM", (4, 4, 4, 4)),
    137: ("4_4_UNORM", "UNORM", (4, 4)),
    138: ("1_UNORM", "UNORM", (1,)),
    139: ("1_REVERSED_UNORM", "UNORM", (1,)),
    140: ("32_FLOAT_CLAMP", "FLOAT", (32,)),
    141: ("8_24_UNORM", "UNORM", (8, 24)),
    142: ("8_24_UINT", "UINT", (8, 24)),
    143: ("24_8_UNORM", "UNORM", (24, 8)),
    144: ("24_8_UINT", "UINT", (24, 8)),
    145: ("X24_8_32_UINT", "UINT", (32, 32)),
    146: ("X24_8_32_FLOAT", "FLOAT", (32, 32)),
    147: ("GB_GR_UNORM", "UNORM", (8, 8, 8, 8)),
    148: ("GB_GR_SNORM", "SNORM", (8, 8, 8, 8)),
    149: ("GB_GR_UINT", "UINT", (8, 8, 8, 8)),
    150: ("GB_GR_SRGB", "SRGB", (8, 8, 8, 8)),
    151: ("BG_RG_UNORM", "UNORM", (8, 8, 8, 8)),
    152: ("BG_RG_SNORM", "SNORM", (8, 8, 8, 8)),
    153: ("BG_RG_UINT", "UINT", (8, 8, 8, 8)),
    154: ("BG_RG_SRGB", "SRGB", (8, 8, 8, 8)),
}

# code -> (name, kind, widths, total_bits)
FORMATS = {}
for _layout, (_base, _classes, _widths) in LAYOUTS.items():
    for _i, _cls in enumerate(_classes):
        _name = f"{_layout}_{_cls}"
        FORMATS[_base + _i] = (_name, _cls, _widths, sum(_widths))
for _code, (_name, _cls, _widths) in EXTRA.items():
    FORMATS[_code] = (_name, _cls, _widths, sum(_widths))


def info(code: int):
    """(name, kind, widths, total_bits); unknown codes are INVALID."""
    return FORMATS.get(code, ("INVALID", "INVALID", (), 0))


def llvm_name(code: int) -> str:
    """The AMDGPU disassembler's symbolic buffer-format name."""
    return "BUF_FMT_" + info(code)[0]


def view_class(code: int) -> str:
    """HLSL/DXGI view class: float, uint or sint.

    Normalised/scaled formats are sampled through a float view by the hardware;
    the shader sees converted floats.  SRGB needs a conversion the model does
    not implement and is reported as 'srgb' so callers can refuse it.
    """
    kind = info(code)[1]
    if kind == "UINT":
        return "uint"
    if kind == "SINT":
        return "sint"
    if kind == "SRGB":
        return "srgb"
    if kind in ("UNORM", "SNORM", "USCALED", "SSCALED", "FLOAT"):
        return "float"
    return "invalid"


def element_dwords(code: int) -> int:
    _, _, _, bits = info(code)
    return max(1, (bits + 31) // 32) if bits else 0


def _f32_bits(x: float) -> int:
    return struct.unpack("<I", struct.pack("<f", x))[0]


def _f32(bits: int) -> float:
    return struct.unpack("<f", struct.pack("<I", bits & 0xFFFFFFFF))[0]


def f16_to_f32_bits(h: int) -> int:
    """IEEE half -> single bits (exact, including denormals/inf/nan)."""
    sign = (h & 0x8000) << 16
    exp = (h >> 10) & 0x1F
    frac = h & 0x3FF
    if exp == 0:
        if frac == 0:
            return sign
        # half denormal: value = frac * 2^-24.  Normalise the 10-bit frac.
        k = frac.bit_length() - 1
        exp32 = k + 103          # (k - 24) + 127
        mant = (frac - (1 << k)) << (23 - k)
        return sign | (exp32 << 23) | (mant & 0x7FFFFF)
    if exp == 0x1F:
        return sign | 0x7F800000 | (frac << 13)
    return sign | ((exp - 15 + 127) << 23) | (frac << 13)


def f32_to_f16_bits(bits: int, rne: bool = True) -> int:
    """Single bits -> half bits.  RNE by default (HLSL f32tof16)."""
    x = bits & 0xFFFFFFFF
    sign = (x >> 16) & 0x8000
    exp = (x >> 23) & 0xFF
    frac = x & 0x7FFFFF
    if exp == 0xFF:
        return sign | 0x7C00 | (0x200 if frac else 0) | (frac >> 13)
    e = exp - 127 + 15
    if e >= 0x1F:
        return sign | 0x7C00
    if e <= 0:
        if e < -10:
            return sign
        frac |= 0x800000
        shift = 14 - e
        val = frac >> shift
        rem = frac & ((1 << shift) - 1)
        half = 1 << (shift - 1)
        if rne and (rem > half or (rem == half and (val & 1))):
            val += 1
        return sign | val
    val = (e << 10) | (frac >> 13)
    if rne:
        rem = frac & 0x1FFF
        if rem > 0x1000 or (rem == 0x1000 and (val & 1)):
            val += 1
    return sign | (val & 0xFFFF)


def _extract_field(word: int, bit: int, width: int) -> int:
    return (word >> bit) & ((1 << width) - 1)


def decode_words(code: int, words, d16: bool = False):
    """Decode one element to four host values.

    Returns a list of four uint32 bit patterns: float bits for FLOAT and for
    the normalised/scaled classes (the shader sees floats), raw integer bits
    for UINT/SINT.  Missing components are 0 (the D3D default; omit the alpha
    substitution - typed buffer loads return 0/1 per the format, and the
    callers that need 1.0 use ``default_alpha``).
    """
    name, kind, widths, _ = info(code)
    if kind == "INVALID" or not widths:
        raise ValueError(f"GFX10 format {code} ({name}) has no element layout")
    out = []
    bit = 0
    for w in widths:
        wi = bit // 32
        if wi >= len(words):
            raise ValueError(f"format {name} needs {wi + 1} dwords, got {len(words)}")
        raw = _extract_field(words[wi], bit % 32, w)
        if kind == "UINT":
            v = raw
        elif kind == "SINT":
            v = raw - (1 << w) if raw & (1 << (w - 1)) else raw
        elif kind == "UNORM":
            recip = struct.unpack("<f", struct.pack("<f", 1.0 / ((1 << w) - 1)))[0]
            v = _f32_bits(raw * recip) if (1 << w) > 1 else 0
        elif kind == "SNORM":
            s = raw - (1 << w) if raw & (1 << (w - 1)) else raw
            recip = struct.unpack("<f", struct.pack("<f", 1.0 / ((1 << (w - 1)) - 1)))[0]
            v = _f32_bits(max(-1.0, s * recip))
        elif kind in ("USCALED", "SSCALED"):
            s = raw if kind == "USCALED" else (
                raw - (1 << w) if raw & (1 << (w - 1)) else raw)
            v = _f32_bits(float(s))
        elif kind == "FLOAT":
            if w == 32:
                v = raw
            elif w == 16:
                v = f16_to_f32_bits(raw)
            else:
                raise ValueError(f"float format {name} with {w}-bit components "
                                 "is not modelled")
        else:
            raise ValueError(f"format {name} ({kind}) is not modelled")
        out.append(v & 0xFFFFFFFF)
        bit += w
    # Components the format does not carry read as 0 except alpha (W), which
    # reads as 1, per the D3D typed-buffer rule.
    one = 1 if kind in ("UINT", "SINT") else _f32_bits(1.0)
    while len(out) < 4:
        out.append(0 if len(out) < 3 else one)
    if d16:
        # d16 packs two 16-bit components into one register.  For float and
        # normalised kinds the packed halves are f16; for UINT/SINT they are
        # the low 16 bits of each component.
        packed = []
        for i in range(0, len(widths), 2):
            lo = out[i]
            hi = out[i + 1] if i + 1 < len(widths) else 0
            if kind in ("UINT", "SINT"):
                p = (lo & 0xFFFF) | ((hi & 0xFFFF) << 16)
            else:
                p = (f32_to_f16_bits(lo) & 0xFFFF) | ((f32_to_f16_bits(hi) & 0xFFFF) << 16)
            packed.append(p)
        return packed
    return out


def encode_words(code: int, comps):
    """Encode up to four component values (uint bits or float bits) into dwords."""
    name, kind, widths, _ = info(code)
    if kind == "INVALID" or not widths:
        raise ValueError(f"GFX10 format {code} ({name}) has no element layout")
    words = [0] * element_dwords(code)
    bit = 0
    for i, w in enumerate(widths):
        val = comps[i] if i < len(comps) else 0
        if kind == "UINT":
            field = int(val) & 0xFFFFFFFF
        elif kind == "SINT":
            s = val - (1 << 32) if val & 0x80000000 else val
            field = s & 0xFFFFFFFF
        elif kind == "UNORM":
            f = _f32(val)
            field = int(round(min(max(f, 0.0), 1.0) * ((1 << w) - 1)))
        elif kind == "SNORM":
            f = _f32(val)
            field = int(round(min(max(f, -1.0), 1.0) * ((1 << (w - 1)) - 1)))
        elif kind in ("USCALED", "SSCALED"):
            f = _f32(val)
            field = int(round(f))
        elif kind == "FLOAT":
            if w == 32:
                field = val & 0xFFFFFFFF
            elif w == 16:
                field = f32_to_f16_bits(val)
            else:
                raise ValueError(f"float format {name} with {w}-bit components "
                                 "is not modelled")
        else:
            raise ValueError(f"format {name} ({kind}) is not modelled")
        field &= (1 << w) - 1
        wi = bit // 32
        words[wi] |= field << (bit % 32)
        # A field may straddle a dword boundary (2_10_10_10 with a 2-bit first
        # component does not, but keep this general).
        if bit % 32 + w > 32:
            words[wi + 1] |= field >> (32 - bit % 32)
        bit += w
    return words


def d16_merge(code: int, comps):
    """Pack four component values as image_load d16 does (two per dword)."""
    name, kind, widths, _ = info(code)
    vals = list(comps) + [0] * (4 - len(comps))
    out = []
    for i in range(0, 4, 2):
        lo, hi = vals[i], vals[i + 1]
        if kind in ("UINT", "SINT"):
            out.append((lo & 0xFFFF) | ((hi & 0xFFFF) << 16))
        else:
            out.append((f32_to_f16_bits(lo) & 0xFFFF) |
                       ((f32_to_f16_bits(hi) & 0xFFFF) << 16))
    return out
