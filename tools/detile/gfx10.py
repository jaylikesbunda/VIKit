"""GFX10 (RDNA2) tiled-surface addressing, from AMD AddrLib's public

The model here is a Python port of the addressing rules in
``gfx10addrlib.cpp`` (MIT, GPUOpen / Mesa):

* ``GetMipTailDim``: thin surfaces halve the tile width (``out.w >>= 1``).
* ``GetMaxNumMipsInTail``: ``1 + (1 << (log2Block - 9))`` for <= 4 KiB.
* ``ComputeSurfaceInfoMacroTiled``: mip offsets, mip tail block placement.
* ``HwlComputeSurfaceAddrFromCoordTiled``: tile-index plus in-tile equation.

Only 2-D, non-MSAA standard swizzle is implemented.  Array slices are
contiguous copies of the same mip chain; cube/volume semantics are not
interpreted.  Unsupported requests raise ``Unsupported``.
"""
from __future__ import annotations

import json
import os
from dataclasses import dataclass, field

import numpy as np

MODES = ("SW_256_S", "SW_4K_S", "SW_64K_S", "SW_4K_D", "SW_64K_D")
TILE_BYTES = {"SW_256_S": 1 << 8, "SW_4K_S": 1 << 12, "SW_64K_S": 1 << 16,
              "SW_4K_D": 1 << 12, "SW_64K_D": 1 << 16}
# Modes implemented by this module.  The 256 B modes use micro-tiling and are
# refused; the 4 KiB depth mode is not used by the shipped TTDB tables but is
# implemented because the AddrLib table is public and cheap to carry.
SUPPORTED_MODES = ("SW_4K_S", "SW_64K_S", "SW_4K_D", "SW_64K_D")
# AddrLib Gfx10Lib::Block256_2d, indexed by elemLog2 (1,2,4,8,16 bpe).
BLOCK256_2D = [(16, 16), (16, 8), (8, 8), (8, 4), (4, 4)]
# AddrLib Gfx10Lib::Block4K_2d / Block64K_2d.  _D uses the same dimensions.
BLOCK_2D = {
    "SW_4K_S": [(64, 64), (64, 32), (32, 32), (32, 16), (16, 16)],
    "SW_64K_S": [(256, 256), (256, 128), (128, 128), (128, 64), (64, 64)],
    "SW_4K_D": [(64, 64), (64, 32), (32, 32), (32, 16), (16, 16)],
    "SW_64K_D": [(256, 256), (256, 128), (128, 128), (128, 64), (64, 64)],
}


class Unsupported(ValueError):
    """The requested surface shape/mode is outside the supported subset."""


class PitchMismatch(ValueError):
    """A caller-supplied pitch is not tile-aligned or too small for the mip."""


def _load_patterns() -> dict:
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "gfx10_patterns.json")
    with open(path, encoding="utf-8") as f:
        return json.load(f)


_PATTERNS = _load_patterns()


def _term(term: str) -> tuple[tuple[str, int], ...]:
    return tuple((part[0].lower(), int(part[1:])) for part in term.split("^"))


def _shift_ceil(value: int, shift: int) -> int:
    return (value + (1 << shift) - 1) >> shift


def _align(value: int, boundary: int) -> int:
    return (value + boundary - 1) // boundary * boundary


def _local_index(equation, x, y):
    """Vectorised in-tile element index for an equation table."""
    local = np.zeros_like(x)
    for bit, terms in enumerate(equation):
        v = np.zeros_like(x)
        for channel, index in terms:
            v ^= ((x if channel == "x" else y) >> int(index)) & 1
        local |= v.astype(local.dtype) << bit
    return local


def tile_geometry(mode: str, bpe: int) -> tuple[int, int, list[tuple[tuple[str, int], ...]]]:
    """Return (tile_width_elements, tile_height_elements, equation).

    ``equation`` has one entry per address bit inside the tile; each entry is a
    tuple of XOR terms ``(channel, index)`` where channel is ``x`` or ``y``.
    """
    if mode not in MODES:
        raise Unsupported(f"unsupported swizzle mode {mode!r}")
    if mode not in SUPPORTED_MODES:
        raise Unsupported(f"swizzle mode {mode!r} is not implemented")
    if bpe not in (1, 2, 4, 8, 16):
        raise Unsupported(f"unsupported bytes-per-element {bpe}")
    data = _PATTERNS["modes"][mode][str(bpe)]
    return (data["tile_width"], data["tile_height"],
            [_term(t) for t in data["bits"]])


def max_mips_in_tail(tile_log2: int) -> int:
    return (1 + (1 << (tile_log2 - 9))) if tile_log2 <= 11 else (tile_log2 - 4)


@dataclass
class MipInfo:
    level: int
    width: int          # in elements
    height: int         # in elements
    pitch: int          # elements (aligned)
    in_tail: bool
    offset: int         # byte offset of this level's tile block within a slice
    size: int           # bytes used by this level
    tail_x: int = 0     # element coordinates inside the tail tile
    tail_y: int = 0


@dataclass
class Surface:
    width: int
    height: int
    block_width: int
    block_height: int
    bpe: int
    mode: str
    num_mips: int
    num_slices: int
    first_tail: int
    slice_size: int
    size: int
    tile_width: int
    tile_height: int
    equation: list = field(repr=False)
    mips: list[MipInfo] = field(default_factory=list)
    tiles_per_row_delta: int = 0

    @property
    def tile_bytes(self) -> int:
        return self.tile_width * self.tile_height * self.bpe

    def coord_to_offset(self, mip: MipInfo, x: int, y: int, slice_index: int = 0) -> int:
        """Byte offset of element (x, y) in ``mip``."""
        if not (0 <= x < mip.width and 0 <= y < mip.height):
            raise IndexError((x, y, mip.level))
        if not (0 <= slice_index < self.num_slices):
            raise IndexError(slice_index)
        if mip.in_tail:
            tx, ty = x + mip.tail_x, y + mip.tail_y
            local = 0
            for bit, terms in enumerate(self.equation):
                v = 0
                for channel, index in terms:
                    v ^= ((tx if channel == "x" else ty) >> index) & 1
                local |= v << bit
            # Thin tail: the whole tail level lives in the single tile at 0.
            return self.slice_size * slice_index + local * self.bpe
        tile_x = x // self.tile_width
        tile_y = y // self.tile_height
        tiles_per_row = mip.pitch // self.tile_width + self.tiles_per_row_delta
        tile_index = tile_y * tiles_per_row + tile_x
        lx = x % self.tile_width
        ly = y % self.tile_height
        local = 0
        for bit, terms in enumerate(self.equation):
            v = 0
            for channel, index in terms:
                v ^= ((lx if channel == "x" else ly) >> index) & 1
            local |= v << bit
        return (self.slice_size * slice_index + mip.offset
                + tile_index * self.tile_bytes + local * self.bpe)

    def offset_to_coord(self, mip: MipInfo, offset: int, slice_index: int = 0):
        """Inverse of :meth:`coord_to_offset` (linear scan; used by tests)."""
        start = self.slice_size * slice_index
        for y in range(mip.height):
            for x in range(mip.width):
                if self.coord_to_offset(mip, x, y, slice_index) == offset:
                    return x, y
        raise KeyError(offset)

    def decode_mip(self, data: bytes, level: int, slice_index: int = 0, *, origin: int = 0) -> bytes:
        """Gather one mip from bytes starting at the given offset in the surface."""
        mip = self.mips[level]
        if not (0 <= slice_index < self.num_slices):
            raise IndexError(slice_index)
        arr = np.frombuffer(data, dtype=np.uint8)
        y, x = np.indices((mip.height, mip.width))
        if mip.in_tail:
            local = _local_index(self.equation, x + mip.tail_x, y + mip.tail_y)
            offsets = self.slice_size * slice_index + local * self.bpe
        else:
            local = _local_index(self.equation, x % self.tile_width,
                                 y % self.tile_height)
            tiles_per_row = (mip.pitch // self.tile_width
                             + self.tiles_per_row_delta)
            tile_index = ((y // self.tile_height) * tiles_per_row
                          + x // self.tile_width)
            offsets = (self.slice_size * slice_index + mip.offset
                       + tile_index * self.tile_bytes + local * self.bpe)
        offsets -= origin
        if offsets.size and (int(offsets.min()) < 0 or int(offsets.max()) + self.bpe > len(arr)):
            raise Unsupported("mip extends past the supplied payload")
        index = offsets[..., None] + np.arange(self.bpe, dtype=offsets.dtype)
        return arr[index].tobytes()

    def encode_mip(self, linear: bytes, level: int, slice_index: int = 0) -> bytes:
        """Inverse of :meth:`decode_mip`; returns a full slice-sized buffer."""
        mip = self.mips[level]
        expected = mip.width * mip.height * self.bpe
        if len(linear) != expected:
            raise ValueError(f"expected {expected} bytes, got {len(linear)}")
        out = bytearray(self.slice_size)
        for y in range(mip.height):
            for x in range(mip.width):
                off = self.coord_to_offset(mip, x, y, slice_index) - self.slice_size * slice_index
                dst = (y * mip.width + x) * self.bpe
                out[off:off + self.bpe] = linear[dst:dst + self.bpe]
        return bytes(out)

    def required_pitch(self, level: int = 0) -> int:
        """Tile-aligned pitch of a non-tail mip, in elements."""
        mip = self.mips[level]
        return _align(mip.width, self.tile_width)

    def validate_pitch(self, pitch_elements: int, level: int = 0) -> None:
        """Reject a pitch that is not the AddrLib-aligned pitch of this mip."""
        mip = self.mips[level]
        if mip.in_tail:
            raise PitchMismatch("mip is inside the mip tail; it has no pitch")
        need = self.required_pitch(level)
        if pitch_elements % self.tile_width:
            raise PitchMismatch(
                f"pitch {pitch_elements} is not a multiple of tile width {self.tile_width}")
        if pitch_elements != need:
            raise PitchMismatch(
                f"pitch {pitch_elements} differs from the AddrLib-aligned pitch {need}")


def surface(width: int, height: int, block_width: int, block_height: int,
            bpe: int, mode: str, num_mips: int = 1, num_slices: int = 1,
            tiles_per_row_delta: int = 0) -> Surface:
    """Build the AddrLib-style layout for a thin 2-D surface.

    ``width``/``height`` are in texels; ``block_width``/``block_height`` are the
    format's compression-block size in texels (1x1 for uncompressed formats).
    """
    if width <= 0 or height <= 0 or num_mips <= 0 or num_slices <= 0:
        raise Unsupported("non-positive surface dimensions")
    if mode not in MODES:
        raise Unsupported(f"unsupported swizzle mode {mode!r}")
    if mode not in SUPPORTED_MODES:
        raise Unsupported(f"swizzle mode {mode!r} is not implemented")
    if bpe not in (1, 2, 4, 8, 16):
        raise Unsupported(f"unsupported bytes-per-element {bpe}")
    elem_log2 = {1: 0, 2: 1, 4: 2, 8: 3, 16: 4}[bpe]
    tile_w, tile_h = BLOCK_2D[mode][elem_log2]
    tile_log2 = 12 if mode.startswith("SW_4K") else 16
    elem_w = _shift_ceil(width, 2) if block_width == 4 else width
    elem_h = _shift_ceil(height, 2) if block_height == 4 else height
    if mode == "SW_256_S" and tile_log2 <= 8:
        raise Unsupported("mip-tail addressing is not defined for 256 B tiles")
    max_tail = max_mips_in_tail(tile_log2)
    tail_w, tail_h = tile_w // 2, tile_h

    first_tail = num_mips
    mips: list[MipInfo] = []
    for i in range(num_mips):
        mw = max(1, _shift_ceil(elem_w, i))
        mh = max(1, _shift_ceil(elem_h, i))
        if mw <= tail_w and mh <= tail_h and (num_mips - i) <= max_tail:
            first_tail = i
            break

    # Non-tail levels, allocated backwards from the tail block as AddrLib does.
    blocks: list[MipInfo | None] = [None] * num_mips
    offset = TILE_BYTES[mode] if first_tail != num_mips else 0
    for i in range(first_tail - 1, -1, -1):
        mw = max(1, _shift_ceil(elem_w, i))
        mh = max(1, _shift_ceil(elem_h, i))
        pitch = _align(mw, tile_w)
        height = _align(mh, tile_h)
        size = pitch * height * bpe
        blocks[i] = MipInfo(i, mw, mh, pitch, False, offset, size)
        offset += size
    slice_size = offset

    # Tail levels share the single tile block at offset 0.
    tail_pitch, tail_height = tail_w, tail_h
    for j, i in enumerate(range(first_tail, num_mips)):
        m = max_tail - 1 - j
        mip_offset = (16 << m) if m > 6 else (m << 8)
        mx = (((mip_offset >> 9) & 1) | ((mip_offset >> 10) & 2)
              | ((mip_offset >> 11) & 4) | ((mip_offset >> 12) & 8)
              | ((mip_offset >> 13) & 16) | ((mip_offset >> 14) & 32))
        my = (((mip_offset >> 8) & 1) | ((mip_offset >> 9) & 2)
              | ((mip_offset >> 10) & 4) | ((mip_offset >> 11) & 8)
              | ((mip_offset >> 12) & 16) | ((mip_offset >> 13) & 32))
        if tile_log2 & 1:
            mx, my = my, mx
            if elem_log2 & 1:
                my = (my << 1) | (mx & 1)
                mx >>= 1
        cx = mx * BLOCK256_2D[elem_log2][0]
        cy = my * BLOCK256_2D[elem_log2][1]
        mw = max(1, _shift_ceil(elem_w, i))
        mh = max(1, _shift_ceil(elem_h, i))
        blocks[i] = MipInfo(i, mw, mh, tail_pitch, True, 0,
                            max(1, mw * mh * bpe), cx, cy)
        tail_pitch = max(tail_pitch >> 1, BLOCK256_2D[elem_log2][0])
        tail_height = max(tail_height >> 1, BLOCK256_2D[elem_log2][1])

    if num_slices > 1:
        pass  # slices are contiguous copies of the same mip chain
    tw, th, eq = tile_geometry(mode, bpe)
    return Surface(width, height, block_width, block_height, bpe, mode,
                   num_mips, num_slices, first_tail, slice_size,
                   slice_size * num_slices,
                   tile_w, tile_h, eq, blocks, tiles_per_row_delta)


def predicted_size(width: int, height: int, block_width: int, block_height: int,
                    bpe: int, mode: str, num_mips: int, num_slices: int = 1) -> int:
    """Surface size in bytes, without building per-element tables."""
    if mode == "SW_256_S":
        raise Unsupported("256 B tiles use micro-tiled addressing")
    if num_slices < 1:
        raise Unsupported("non-positive slice count")
    s = surface(width, height, block_width, block_height, bpe, mode, num_mips)
    return s.slice_size * num_slices
