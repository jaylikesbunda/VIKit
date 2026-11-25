"""Texture formats used by the target title Xbox TTDB corpus.

The ETPF descriptor carries a DXGI format code in word 1 (`desc1`) bits 3-9,
with bit 10 a separate flag.  That field is the authority for the codec and
therefore for the block width: it resolves the BC1/BC4 and BC3/BC5/BC7
ambiguities, and it is what the census now uses.  The code below is the single
mapping from that field to a layout.

Decoding uses the MIT ``texture2ddecoder`` extension for the BC family and
plain NumPy for uncompressed layouts.  Nothing here reads the game package.
"""
from __future__ import annotations

from dataclasses import dataclass

import numpy as np

from gfx10 import Unsupported


@dataclass(frozen=True)
class Format:
    name: str
    block_width: int          # texels
    block_height: int         # texels
    bytes_per_block: int      # bytes per compression block, or per texel
    compressed: bool
    dxgi: int | None = None

    @property
    def bytes_per_texel(self) -> float:
        return self.bytes_per_block / (self.block_width * self.block_height)


# DXGI values are informational (DDS / D3D12 upload).
DXGI_R8_UNORM = 61
DXGI_RG8_UNORM = 49
DXGI_R16_UNORM = 56
DXGI_RGBA8_UNORM = 28
DXGI_BC1_UNORM = 71
DXGI_BC3_UNORM = 77
DXGI_BC4_UNORM = 80
DXGI_BC5_UNORM = 83
DXGI_BC6H_UF16 = 95
DXGI_BC7_UNORM = 98

FORMATS = {
    "BC1": Format("BC1", 4, 4, 8, True, DXGI_BC1_UNORM),
    "BC2": Format("BC2", 4, 4, 16, True, 74),
    "BC3": Format("BC3", 4, 4, 16, True, DXGI_BC3_UNORM),
    "BC4": Format("BC4", 4, 4, 8, True, DXGI_BC4_UNORM),
    "BC5": Format("BC5", 4, 4, 16, True, DXGI_BC5_UNORM),
    "BC6H": Format("BC6H", 4, 4, 16, True, DXGI_BC6H_UF16),
    "BC7": Format("BC7", 4, 4, 16, True, DXGI_BC7_UNORM),
    "R8": Format("R8", 1, 1, 1, False, DXGI_R8_UNORM),
    "A8": Format("A8", 1, 1, 1, False, 65),
    "RG8": Format("RG8", 1, 1, 2, False, DXGI_RG8_UNORM),
    "R16": Format("R16", 1, 1, 2, False, DXGI_R16_UNORM),
    "R16F": Format("R16F", 1, 1, 2, False, 54),
    "RGBA8": Format("RGBA8", 1, 1, 4, False, DXGI_RGBA8_UNORM),
    "BGRA8": Format("BGRA8", 1, 1, 4, False, 87),
    "RGBA16": Format("RGBA16", 1, 1, 8, False, 10),
    "RGBA16F": Format("RGBA16F", 1, 1, 8, False, None),
    "R32F": Format("R32F", 1, 1, 4, False, None),
    "RGBA32F": Format("RGBA32F", 1, 1, 16, False, None),
}

BC_FORMATS = ("BC1", "BC2", "BC3", "BC4", "BC5", "BC6H", "BC7")
BY_BPE = {1: ("R8", "A8"), 2: ("RG8", "R16", "R16F"),
          4: ("RGBA8", "BGRA8", "R32F"),
          8: ("BC1", "BC4", "RGBA16", "RGBA16F"),
          16: ("BC2", "BC3", "BC5", "BC6H", "BC7", "RGBA32F")}

# Byte class of each known DXGI code.  The census `byte_class` column is this
# number (bytes per element / per compression block), kept for compatibility.
DXGI_CLASS = {
    10: 8, 11: 8, 28: 4, 29: 4, 49: 2, 54: 2, 56: 2, 61: 1, 65: 1,
    71: 8, 72: 8, 74: 16, 75: 16, 77: 16, 78: 16, 80: 8, 81: 8,
    83: 16, 84: 16, 87: 4, 88: 4, 91: 4, 95: 16, 96: 16, 98: 16, 99: 16,
}
# Names for every DXGI code observed in the shipped descriptors.  sRGB variants
# share the layout of their base format; the name keeps the base codec.
DXGI_NAME = {
    10: "RGBA16", 11: "RGBA16F", 28: "RGBA8", 29: "RGBA8",
    49: "RG8", 54: "R16F", 56: "R16", 61: "R8", 65: "A8",
    71: "BC1", 72: "BC1", 74: "BC2", 75: "BC2",
    77: "BC3", 78: "BC3", 80: "BC4", 81: "BC4",
    83: "BC5", 84: "BC5", 87: "BGRA8", 88: "BGRA8", 91: "BGRA8",
    95: "BC6H", 96: "BC6H", 98: "BC7", 99: "BC7",
}
# Codecs this tool can decode.  The uncompressed A8/RGBA8/BGRA8 layouts were
# added in the 2026-11-22 pass: their AddrLib surface passes the same exact
# size gate and their element order is stated by the descriptor's DXGI code
# (A8=65, RGBA8=28/29, BGRA8=87/88/91), not fitted from content.
DECODABLE = frozenset(("BC1", "BC3", "BC4", "BC5", "BC7",
                       "A8", "RGBA8", "BGRA8"))
# Codecs whose decode path is exercised by the project's verified samples.
VERIFIED = frozenset(("BC1", "BC3", "BC4", "BC5", "BC7",
                      "A8", "RGBA8", "BGRA8"))


def descriptor_dxgi(desc1: int) -> int:
    """DXGI code from ETPF descriptor word 1: bits 3-9 (bit 10 is a flag)."""
    return (desc1 >> 3) & 0x7F


def descriptor_flag(desc1: int) -> int:
    """Bit 10 of descriptor word 1, a separate flag outside the format field."""
    return (desc1 >> 10) & 1


def format_for_dxgi(code: int) -> Format | None:
    """Layout for a DXGI code, or ``None`` when the code is not understood."""
    name = DXGI_NAME.get(code)
    if name is None:
        return None
    return FORMATS.get(name)

_decoders = None


def _bc_decoder(name: str):
    global _decoders
    if _decoders is None:
        import texture2ddecoder
        _decoders = {
            "BC6H": texture2ddecoder.decode_bc6,
            "BC7": texture2ddecoder.decode_bc7,
        }
    return _decoders[name]


def _expand565(value: np.ndarray) -> np.ndarray:
    r = ((value >> 11) & 0x1F).astype(np.uint16)
    g = ((value >> 5) & 0x3F).astype(np.uint16)
    b = (value & 0x1F).astype(np.uint16)
    r = (r * 255 + 15) // 31
    g = (g * 255 + 31) // 63
    b = (b * 255 + 15) // 31
    out = np.empty(value.shape + (4,), dtype=np.uint8)
    out[..., 0] = r
    out[..., 1] = g
    out[..., 2] = b
    out[..., 3] = 255
    return out


def _decode_bc1_np(data: bytes, width: int, height: int, *, force_four_colours: bool = False) -> np.ndarray:
    bw, bh = width // 4, height // 4
    blocks = np.frombuffer(data, dtype="u1").reshape(bh, bw, 8)
    c0 = blocks[..., 0].astype(np.uint16) | (blocks[..., 1].astype(np.uint16) << 8)
    c1 = blocks[..., 2].astype(np.uint16) | (blocks[..., 3].astype(np.uint16) << 8)
    idx = (blocks[..., 4].astype(np.uint32)
           | (blocks[..., 5].astype(np.uint32) << 8)
           | (blocks[..., 6].astype(np.uint32) << 16)
           | (blocks[..., 7].astype(np.uint32) << 24))
    e0 = _expand565(c0).astype(np.int16)
    e1 = _expand565(c1).astype(np.int16)
    four = force_four_colours | (c0 > c1)[..., None]
    p2 = ((2 * e0 + e1) // 3).astype(np.uint8)
    p3 = ((e0 + 2 * e1) // 3).astype(np.uint8)
    pm = ((e0 + e1) // 2).astype(np.uint8)
    zero = np.zeros_like(p2)
    palette = np.stack([e0.astype(np.uint8), e1.astype(np.uint8),
                        np.where(four, p2, pm).astype(np.uint8),
                        np.where(four, p3, zero).astype(np.uint8)], axis=2)
    # palette: (bh, bw, 4 colours, 4 channels)
    pixels = np.empty((bh, bw, 16, 4), dtype=np.uint8)
    for p in range(16):
        index = ((idx >> (2 * p)) & 3).astype(np.int64)
        pixels[..., p, :] = np.take_along_axis(
            palette, index[..., None, None], axis=2)[..., 0, :]
    return pixels.reshape(bh, bw, 4, 4, 4).transpose(0, 2, 1, 3, 4).reshape(height, width, 4)


def _decode_bc4_np(data: bytes, width: int, height: int) -> np.ndarray:
    bw, bh = width // 4, height // 4
    blocks = np.frombuffer(data, dtype="u1").reshape(bh, bw, 8)
    a0 = blocks[..., 0].astype(np.int32)
    a1 = blocks[..., 1].astype(np.int32)
    bits = np.zeros((bh, bw), dtype=np.uint64)
    for i in range(6):
        bits |= blocks[..., 2 + i].astype(np.uint64) << np.uint64(8 * i)
    eight = a0 > a1
    p = np.empty((bh, bw, 8), dtype=np.int32)
    p[..., 0] = a0
    p[..., 1] = a1
    # 8-value mode
    for i in range(1, 7):
        p[..., 1 + i] = ((7 - i) * a0 + i * a1) // 7
    p8 = p.copy()
    # 6-value mode
    p6 = np.empty_like(p)
    p6[..., 0] = a0
    p6[..., 1] = a1
    for i in range(1, 5):
        p6[..., 1 + i] = ((5 - i) * a0 + i * a1) // 5
    p6[..., 6] = 0
    p6[..., 7] = 255
    palette = np.where(eight[..., None], p8, p6).astype(np.uint8)
    pixels = np.empty((bh, bw, 16), dtype=np.uint8)
    for i in range(16):
        index = ((bits >> np.uint64(3 * i)) & np.uint64(7)).astype(np.int64)
        pixels[..., i] = np.take_along_axis(palette, index[..., None], axis=-1)[..., 0]
    out = np.empty((height, width, 4), dtype=np.uint8)
    gray = pixels.reshape(bh, bw, 4, 4).transpose(0, 2, 1, 3).reshape(height, width)
    out[..., 0] = out[..., 1] = out[..., 2] = gray
    out[..., 3] = 255
    return out


def decode_linear(fmt: Format, data: bytes, width: int, height: int) -> np.ndarray:
    """Decode one row-major mip level to an ``(h, w, 4)`` uint8 RGBA array."""
    if fmt.name == "BC1":
        return _decode_bc1_np(data, width, height)
    if fmt.name == "BC4":
        return _decode_bc4_np(data, width, height)
    if fmt.name == "BC3":
        blocks = np.frombuffer(data, dtype="u1").reshape(-1, 16)
        colour = _decode_bc1_np(blocks[:, 8:].tobytes(), width, height, force_four_colours=True)
        alpha = _decode_bc4_np(blocks[:, :8].tobytes(), width, height)[..., 0]
        colour[..., 3] = alpha
        return colour
    if fmt.name == "BC5":
        blocks = np.frombuffer(data, dtype="u1").reshape(-1, 16)
        red = _decode_bc4_np(blocks[:, :8].tobytes(), width, height)[..., 0]
        green = _decode_bc4_np(blocks[:, 8:].tobytes(), width, height)[..., 0]
        out = np.empty((height, width, 4), dtype=np.uint8)
        out[..., 0] = red
        out[..., 1] = green
        out[..., 2] = 0
        out[..., 3] = 255
        return out
    if fmt.name == "BC2":
        # BC2 is BC1 colour plus explicit 4-bit alpha.  No verified sample
        # uses it, so the decoder is deliberately not implemented.
        raise Unsupported("BC2 decode is not implemented")
    if fmt.compressed:
        rgba = np.frombuffer(_bc_decoder(fmt.name)(bytes(data), width, height),
                             dtype="u1")
        rgba = rgba.reshape(height, width, 4)
        # texture2ddecoder returns BGRA.
        return rgba[:, :, [2, 1, 0, 3]].copy()
    bpt = fmt.bytes_per_block
    if bpt == 1:
        raw = np.frombuffer(data, dtype="u1").reshape(height, width)
        out = np.empty((height, width, 4), dtype="u1")
        if fmt.name == "A8":
            out[..., 0] = out[..., 1] = out[..., 2] = 0
            out[..., 3] = raw
            return out
        out[..., 0] = out[..., 1] = out[..., 2] = raw
        out[..., 3] = 255
        return out
    if bpt == 2:
        if fmt.name == "RG8":
            raw = np.frombuffer(data, dtype="u1").reshape(height, width, 2)
            out = np.empty((height, width, 4), dtype="u1")
            out[..., 0] = raw[..., 0]
            out[..., 1] = raw[..., 1]
            out[..., 2] = 0
            out[..., 3] = 255
            return out
        if fmt.name == "R16F":
            raw = np.frombuffer(data, dtype="<f2").reshape(height, width).astype(np.float32)
            out = np.empty((height, width, 4), dtype="u1")
            v = np.clip(raw * 255.0 + 0.5, 0, 255).astype("u1")
            out[..., 0] = out[..., 1] = out[..., 2] = v
            out[..., 3] = 255
            return out
        raw = np.frombuffer(data, dtype="<u2").reshape(height, width).astype(np.float32)
        out = np.empty((height, width, 4), dtype="u1")
        v = np.clip(raw / 65535.0 * 255.0 + 0.5, 0, 255).astype("u1")
        out[..., 0] = out[..., 1] = out[..., 2] = v
        out[..., 3] = 255
        return out
    if bpt == 4:
        if fmt.name == "RGBA8":
            return np.frombuffer(data, dtype="u1").reshape(height, width, 4).copy()
        if fmt.name == "BGRA8":
            rgba = np.frombuffer(data, dtype="u1").reshape(height, width, 4)
            return rgba[:, :, [2, 1, 0, 3]].copy()
        raw = np.frombuffer(data, dtype="<f4").reshape(height, width)
        out = np.empty((height, width, 4), dtype="u1")
        out[..., 0] = out[..., 1] = out[..., 2] = np.clip(raw * 255.0 + 0.5, 0, 255).astype("u1")
        out[..., 3] = 255
        return out
    if bpt == 8:
        if fmt.name == "RGBA16":
            raw = np.frombuffer(data, dtype="<u2").reshape(height, width, 4)
            return (raw.astype(np.uint32) * 255 // 65535).astype("u1")
        raw = np.frombuffer(data, dtype="<f2").reshape(height, width, 4).astype(np.float32)
        return np.clip(raw * 255.0 + 0.5, 0, 255).astype("u1")
    raw = np.frombuffer(data, dtype="<f4").reshape(height, width, 4)
    return np.clip(raw * 255.0 + 0.5, 0, 255).astype("u1")


def luma(rgba: np.ndarray) -> np.ndarray:
    v = rgba.astype(np.float32)
    return v[..., 0] * 0.299 + v[..., 1] * 0.587 + v[..., 2] * 0.114


def block_stats(raw: bytes, fmt: Format) -> dict:
    """Order-independent statistics on the stored block stream."""
    out = {}
    if fmt.name == "BC7":
        b = np.frombuffer(raw, dtype="u1")
        n = len(b) // 16
        if n:
            first = b[:n * 16].reshape(n, 16)[:, 0].astype(np.uint32)
            # mode = ctz(first); report mode 0's fraction and the full histogram.
            mode = np.full(n, 8, dtype=np.uint8)
            for bit in range(7, -1, -1):
                mode = np.where(((first >> np.uint32(bit)) & np.uint32(1)) != 0,
                                np.uint8(bit), mode)
            out["bc7_mode0_fraction"] = float(np.mean((mode == 0) | (mode == 8)))
            out["bc7_mode_hist"] = np.bincount(mode, minlength=9)[:8].tolist()
    if fmt.name in ("BC1", "BC4"):
        n = len(raw) // 8
        if n:
            a = np.frombuffer(raw[:n * 8], dtype="<u2").reshape(n, 4)
            c0, c1 = a[:, 0], a[:, 1]
            out["bc1_c0_gt_c1"] = float(np.mean(c0 > c1))
            out["bc1_c0_eq_c1"] = float(np.mean(c0 == c1))
    if fmt.name in ("BC3", "BC5", "BC6H"):
        # Treat the first 8 bytes of each 16-byte block as a BC1 colour block.
        n = len(raw) // 16
        if n:
            a = np.frombuffer(raw[:n * 16], dtype="<u2").reshape(n, 8)
            c0, c1 = a[:, 0], a[:, 1]
            out["half_c0_gt_c1"] = float(np.mean(c0 > c1))
            out["half_c0_eq_c1"] = float(np.mean(c0 == c1))
    if fmt.name in ("BC4", "BC5"):
        # BC4-style endpoint ordering in each 8-byte half.
        n = len(raw) // 8
        if n:
            a = np.frombuffer(raw[:n * 8], dtype="u1").reshape(n, 8)
            out["bc4_a0_gt_a1"] = float(np.mean(a[:, 0] > a[:, 1]))
    return out


def boundary_mae(image: np.ndarray, block: int) -> float:
    """Mean absolute luma delta across compression-block boundaries."""
    y = luma(image)
    if block < 2 or y.shape[0] <= block or y.shape[1] <= block:
        return float("nan")
    rows = np.arange(block, y.shape[0], block)
    cols = np.arange(block, y.shape[1], block)
    return float((np.abs(y[rows] - y[rows - 1]).mean()
                  + np.abs(y[:, cols] - y[:, cols - 1]).mean()) / 2)


def mip_similarity(small: np.ndarray, large: np.ndarray) -> float:
    """Mean absolute luma difference between a mip and the halved parent."""
    if small.shape[0] * 2 != large.shape[0] or small.shape[1] * 2 != large.shape[1]:
        return float("nan")
    n, m = small.shape[:2]
    down = luma(large).reshape(n, 2, m, 2).mean((1, 3))
    return float(np.abs(down - luma(small)).mean())


def smoothness(image: np.ndarray) -> float:
    y = luma(image).astype(np.float32)
    if y.shape[1] < 2:
        return float("nan")
    return float(np.abs(np.diff(y, axis=1)).mean())


# ---------------------------------------------------------------------------
# DDS output (uncompressed RGBA8 or BCn)
# ---------------------------------------------------------------------------
def build_dds(fmt: Format, width: int, height: int, mips: list[bytes]) -> bytes:
    import struct
    header = bytearray(128)
    struct.pack_into("<4s", header, 0, b"DDS ")
    struct.pack_into("<I", header, 4, 124)             # dwSize
    flags = 0x1 | 0x2 | 0x4 | 0x1000 | (0x20000 if len(mips) > 1 else 0)
    if fmt.compressed:
        flags |= 0x80000
    struct.pack_into("<I", header, 8, flags)
    struct.pack_into("<II", header, 12, height, width)
    pitch = (width * fmt.bytes_per_block // fmt.block_width) if fmt.compressed else width * fmt.bytes_per_block
    if fmt.compressed:
        struct.pack_into("<I", header, 20, max(pitch, 1) * height // fmt.block_height)
    else:
        struct.pack_into("<I", header, 20, pitch)
    struct.pack_into("<I", header, 28, len(mips))
    struct.pack_into("<I", header, 76, 32)             # ddspf.dwSize
    struct.pack_into("<I", header, 80, 0x4)            # DDPF_FOURCC
    if fmt.compressed and fmt.name != "BC6H":
        fourcc = {"BC1": b"DXT1", "BC3": b"DXT5", "BC4": b"ATI1",
                  "BC5": b"ATI2", "BC7": b"DX10"}[fmt.name]
        struct.pack_into("<4s", header, 84, fourcc)
    elif fmt.name == "BC6H":
        struct.pack_into("<4s", header, 84, b"DX10")
    else:
        struct.pack_into("<I", header, 80, 0x41)        # RGB | ALPHAPIXELS
        struct.pack_into("<I", header, 88, 32)
        # The stored byte order is the descriptor's element order: RGBA8 packs
        # bytes R,G,B,A and BGRA8 packs B,G,R,A.  The masks describe the same
        # bytes, so the DDS consumer sees the correct channels.
        if fmt.name == "RGBA8":
            rmask, gmask, bmask = 0x000000FF, 0x0000FF00, 0x00FF0000
        else:
            rmask, gmask, bmask = 0x00FF0000, 0x0000FF00, 0x000000FF
        struct.pack_into("<I", header, 92, rmask)
        struct.pack_into("<I", header, 96, gmask)
        struct.pack_into("<I", header, 100, bmask)
        struct.pack_into("<I", header, 104, 0xFF000000)
    caps = 0x1000
    if len(mips) > 1:
        caps |= 0x8 | 0x400000
    struct.pack_into("<I", header, 108, caps)
    out = [bytes(header)]
    if fmt.compressed and (fmt.name == "BC7" or fmt.name == "BC6H"):
        dx10 = struct.pack("<IIIII", fmt.dxgi, 3,
                           0, 1, 0)
        out.append(dx10)
    out.extend(mips)
    return b"".join(out)
