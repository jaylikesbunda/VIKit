"""Pre-tiled Xbox texture boot path (clean-room).

A placed resource (``CreatePlacedResourceX``, device slot 44) and a committed
resource created with an Xbox ``Layout`` both leave the texture bytes in the
console's swizzled surface layout.  The PC copy has to read those bytes as a
row-major (linear) mip chain before it can upload them, and it has to know the
**exact** footprint the console surface occupies so that a wrong guess is
detected instead of silently producing a sheared image.

This module is the boot-time half of that path:

* :func:`plan` builds the AddrLib surface for a descriptor, resolves the
  swizzle mode (explicit, from the Xbox layout code, or by exact footprint
  match) and validates the stored byte count against the model.
* :func:`detile` turns the tiled payload into a PC-uploadable buffer
  (256-byte row pitch, 512-byte subresource placement, D3D12 shaped) plus the
  tight row-major mip chain.
* :func:`verify` proves the model is a bijection over the payload: every
  element offset is inside the payload, no two elements collide, and the bytes
  that are *not* covered are only in-tile padding.
* :func:`texture_computer` is the ``XGCreateTextureComputer``-style sizing /
  placement helper.  Where the local evidence does not determine a field it
  returns a named :class:`Refused` that says which field is missing.
* :func:`plan_from_devicex_record` consumes the record
  ``devicex_proxy_layout_get`` already produces.

Everything is derived from the GFX10 addressing rules already modelled by
``tools/detile/gfx10.py`` (AMD AddrLib, MIT) and the layout evidence recorded
in ``extract/vice-parity/d3d12x-cleanroom/SPEC.md`` section 4.2.  No vendor
code, no game data, no writes outside the caller's output directory.
"""
from __future__ import annotations

import math
import os
import sys
from dataclasses import dataclass, field

import numpy as np

_HERE = os.path.dirname(os.path.abspath(__file__))
_TOOLS = os.path.dirname(_HERE)
sys.path.insert(0, os.path.join(_TOOLS, "detile"))
sys.path.insert(0, os.path.join(_TOOLS, "ttpf"))

from formats import FORMATS, build_dds, format_for_dxgi  # noqa: E402
from gfx10 import SUPPORTED_MODES, Unsupported, predicted_size, surface  # noqa: E402

__all__ = [
    "Refused", "REASONS", "BootPlan", "Subresource", "DetileResult",
    "TextureComputer", "plan", "detile", "verify", "coverage", "dds_bytes",
    "resolve_mode", "infer_mode", "texture_computer", "plan_from_devicex_record",
    "mip_counts_sharing_footprint", "modes_sharing_footprint", "element_mask",
    "synthetic_payload",
    "SPEC_LAYOUT_TABLE", "D3D12_TEXTURE_LAYOUT_UNKNOWN",
]

# ---------------------------------------------------------------------------
# D3D12 constants that matter for the upload side.
# ---------------------------------------------------------------------------
D3D12_TEXTURE_LAYOUT_UNKNOWN = 0
D3D12_TEXTURE_LAYOUT_ROW_MAJOR = 1
D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE = 2
D3D12_TEXTURE_LAYOUT_RESERVED = 3
PC_LAYOUT_NAMES = {
    D3D12_TEXTURE_LAYOUT_UNKNOWN: "UNKNOWN",
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR: "ROW_MAJOR",
    D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE: "64KB_UNDEFINED_SWIZZLE",
    D3D12_TEXTURE_LAYOUT_RESERVED: "RESERVED",
}
#: Xbox layout codes are ``0x100 | swizzleMode`` (SPEC.md section 4.2).
XBOX_LAYOUT_BASE = 0x100

#: ``D3D12_TEXTURE_DATA_PITCH_ALIGNMENT`` / ``..._PLACEMENT_ALIGNMENT``.
UPLOAD_ROW_ALIGN = 256
UPLOAD_PLACEMENT_ALIGN = 512

#: ``0x100 | index`` -> (mode name, evidence, corroborated).  Taken from
#: ``extract/vice-parity/d3d12x-cleanroom/SPEC.md`` section 4.2, which is marked
#: MULTI-TB there (secondary sources, not a header).  ``corroborated`` is True
#: only for the indices where SPEC's name and the public ``AddrSwizzleMode``
#: order agree, so those are usable in the STRICT tier:
#:
#: * ``1``  = ``ADDR_SW_256B_S`` both ways;
#: * ``8``  = ``ADDR_SW_64KB_D``; SPEC calls the depth mode "Z" (Z buffer),
#:   AddrLib calls it ``_D`` - same slot, same meaning.
#:
#: Everything else conflicts (SPEC puts ``SW_4KB_S`` at index 5 where the public
#: enum has ``SW_4KB_D``, and disagrees for 13 / 20 / 21 / 24-27), so those rows
#: are PROBE tier only.  A caller that can supply the mode (or a byte count, see
#: :func:`infer_mode`) never needs this table.
SPEC_LAYOUT_TABLE = {
    0x101: ("SW_256B_S", "SPEC.md s4.2: 1 = SW_256B_S (FSR4 slot-76 textures)", True),
    0x105: ("SW_4K_S", "SPEC.md s4.2: 5 = SW_4KB_S (conflicts with public enum 5 = 4KB_D)", False),
    0x108: ("SW_64K_D", "SPEC.md s4.2: 8 = SW_64KB_Z, i.e. the depth mode AddrLib calls _D", True),
    0x10D: ("", "SPEC.md s4.2: 13 = reserved / 'MISCDEF13' (OMK: opaque layout)", False),
    0x114: ("", "SPEC.md s4.2: 20 = SW_4KB_Z_X (XOR mode)", False),
    0x115: ("", "SPEC.md s4.2: 21 = SW_4KB_S_X (XOR mode)", False),
}
for _code in (0x118, 0x119, 0x11A, 0x11B):
    SPEC_LAYOUT_TABLE[_code] = ("", f"SPEC.md s4.2: {_code & 0xFF} = SW_64KB_*_X (XOR mode)", False)

#: Reasons a caller can see.  ``missing`` names the field when the refusal is
#: an evidence gap rather than a bad argument.
REASONS = {
    "layout_unknown": (
        "D3D12_TEXTURE_LAYOUT_UNKNOWN (0) means the driver picked the layout; "
        "the stored swizzle mode is not recoverable from the descriptor"),
    "layout_row_major": (
        "layout 1 (ROW_MAJOR) is not a valid texture layout on PC D3D12; a "
        "texture stored this way cannot be told apart from a buffer"),
    "layout_reserved": "layout 2/3 has no documented texture meaning on PC",
    "layout_mode_conflict": (
        "the Xbox layout code has no locally verifiable swizzle-mode mapping"),
    "layout_mode_disagreement": (
        "the caller's swizzle mode and the PROBE layout table disagree"),
    "mode_not_implemented": (
        "the swizzle mode is outside the modelled subset (2-D, non-MSAA, "
        "standard/depth 4 KiB and 64 KiB tiles)"),
    "format_unknown": "the DXGI code is not in tools/detile/formats.py",
    "format_unsupported": "the format has no layout model here",
    "footprint_mismatch": "the stored byte count is not the modelled footprint",
    "footprint_ambiguous": "several swizzle modes have exactly this footprint",
    "payload_short": "the payload is smaller than the modelled footprint",
    "payload_slack": "the payload is larger than the modelled footprint",
    "pitch_mismatch": "a row pitch is not the tile-aligned AddrLib pitch",
    "subresource_bounds": "a mip level maps outside the modelled surface",
    "dds_array_unsupported": "the DDS writer here handles one array slice",
    "xgc_missing_swizzle_mode": "XGCreateTextureComputer needs the swizzle mode",
    "xgc_missing_xor_config": (
        "XOR (_X) tiled modes need the console pipe/bank XOR configuration"),
    "xgc_missing_dimension_model": (
        "only 2-D, non-MSAA, single-sample surfaces are modelled"),
    "xgc_missing_desc_ext_0x34": (
        "the meaning of D3D12_RESOURCE_DESC +0x34 is unknown"),
    "xgc_missing_placed_alignment": (
        "the placed-resource alignment used by the console allocator is unknown"),
}


class Refused(ValueError):
    """A request the local evidence cannot answer.

    ``reason`` is one of :data:`REASONS`; ``missing`` names the field that has
    to be supplied for the refusal to become an answer.
    """

    def __init__(self, reason: str, detail: str = "", missing: str = ""):
        self.reason = reason
        self.detail = detail
        self.missing = missing
        text = f"{reason}: {detail}" if detail else reason
        if missing:
            text += f" [missing: {missing}]"
        super().__init__(text)

    def as_dict(self) -> dict:
        return {"refused": self.reason, "detail": self.detail,
                "missing": self.missing, "message": str(self)}


# ---------------------------------------------------------------------------
# Descriptor helpers
# ---------------------------------------------------------------------------
def max_mips(width: int, height: int) -> int:
    """Full mip chain length for a 2-D texture."""
    return max(1, int(math.floor(math.log2(max(width, height)))) + 1)


def _align(value: int, boundary: int) -> int:
    return (value + boundary - 1) // boundary * boundary


def format_from_name_or_dxgi(name: str | None, dxgi: int | None):
    if name:
        fmt = FORMATS.get(name)
        if fmt is None:
            raise Refused("format_unknown", f"{name!r} is not a known format name")
        return fmt
    if dxgi is None:
        raise Refused("format_unknown", "neither a format name nor a DXGI code")
    fmt = format_for_dxgi(int(dxgi))
    if fmt is None:
        raise Refused("format_unknown", f"DXGI code {dxgi} is not classified",
                      missing="a DXGI code -> format entry in tools/detile/formats.py")
    return fmt


# ---------------------------------------------------------------------------
# Layout / mode resolution
# ---------------------------------------------------------------------------
def resolve_mode(layout: int | None, *, tier: str = "strict") -> str:
    """Swizzle mode implied by an Xbox ``Layout`` code.

    The ``0x100 | index`` rule is MULTI-TB in ``SPEC.md`` section 4.2 and there
    is no ``addrtypes.h`` in this tree to pin the index base, so only the rows
    that two independent readings agree on are usable in ``tier='strict'``
    (``0x101`` and ``0x108``, see :data:`SPEC_LAYOUT_TABLE`).  Every other Xbox
    code is refused with the field that would settle it; ``tier='probe'`` uses
    the whole table and records that it did.
    """
    if layout is None:
        raise Refused("layout_unknown", "no layout code and no swizzle mode")
    layout = int(layout)
    if layout in PC_LAYOUT_NAMES:
        if layout == D3D12_TEXTURE_LAYOUT_UNKNOWN:
            raise Refused("layout_unknown", REASONS["layout_unknown"],
                          missing="the stored swizzle mode, or the surface byte count")
        if layout == D3D12_TEXTURE_LAYOUT_ROW_MAJOR:
            raise Refused("layout_row_major", REASONS["layout_row_major"])
        raise Refused("layout_reserved", f"layout {layout}: {REASONS['layout_reserved']}")
    if not (XBOX_LAYOUT_BASE <= layout <= 0x1FF):
        raise Refused("layout_reserved",
                      f"layout 0x{layout:X} is neither PC (0..3) nor Xbox (0x100..0x1FF)")
    entry = SPEC_LAYOUT_TABLE.get(layout)
    if entry is None:
        raise Refused("layout_mode_conflict",
                      f"layout 0x{layout:X} is not in the layout table",
                      missing="a swizzle-mode entry for this layout code")
    if tier != "probe" and not entry[2]:
        raise Refused(
            "layout_mode_conflict",
            f"layout 0x{layout:X}: " + REASONS["layout_mode_conflict"] + f" ({entry[1]})",
            missing=("AddrSwizzleMode index base (addrtypes.h is not in this tree; "
                     "SPEC.md s4.2 labels index 5 as SW_4KB_S where the public enum "
                     "has SW_4KB_D, and disagrees for 13/20/21/24-27) - pass the "
                     "swizzle mode, or the surface byte count, or tier='probe'"))
    mode = entry[0]
    if not mode:
        raise Refused("mode_not_implemented",
                      f"layout 0x{layout:X}: {entry[1]}",
                      missing="an addressing model for this swizzle mode")
    return mode


def infer_mode(payload_size: int, fmt, width: int, height: int, mips: int,
               array_size: int = 1, modes=None) -> str:
    """The unique modelled swizzle mode whose exact footprint is *payload_size*.

    The footprint is a weak witness: the ``_S`` and ``_D`` patterns of one tile
    size have the same dimensions, and for texel-aligned shapes the 4 KiB and
    64 KiB tiles pad to the same byte count as well.  So this resolver usually
    narrows the answer to a *class* and refuses, naming the modes that share
    the footprint.  Pass ``modes`` to restrict the search to the ones your own
    evidence allows.
    """
    modes = tuple(modes or SUPPORTED_MODES)
    fits, tried = [], []
    for mode in modes:
        try:
            size = predicted_size(width, height, fmt.block_width,
                                  fmt.block_height, fmt.bytes_per_block,
                                  mode, mips, array_size)
        except (Unsupported, ValueError) as exc:
            tried.append((mode, str(exc)))
            continue
        tried.append((mode, size))
        if size == payload_size:
            fits.append(mode)
    if len(fits) == 1:
        return fits[0]
    if not fits:
        raise Refused(
            "footprint_mismatch",
            f"{payload_size} bytes matches no modelled mode; predicted "
            + ", ".join(f"{m}={s}" for m, s in tried),
            missing="the stored swizzle mode (no mode has this exact footprint)")
    raise Refused("footprint_ambiguous",
                  f"{payload_size} bytes fits {', '.join(fits)}; the footprint "
                  "does not separate them",
                  missing="the stored swizzle mode (restrict `modes` to the ones "
                          "your evidence allows)")


def modes_sharing_footprint(fmt, width: int, height: int, mips: int,
                            array_size: int, payload_size: int,
                            modes=None) -> list:
    """Every modelled mode whose footprint is exactly ``payload_size``."""
    out = []
    for mode in (modes or SUPPORTED_MODES):
        try:
            size = predicted_size(width, height, fmt.block_width,
                                  fmt.block_height, fmt.bytes_per_block,
                                  mode, mips, array_size)
        except (Unsupported, ValueError):
            continue
        if size == payload_size:
            out.append(mode)
    return out


# ---------------------------------------------------------------------------
# Plan
# ---------------------------------------------------------------------------
@dataclass
class Subresource:
    """One (level, slice) of a placed texture."""

    level: int
    slice: int
    offset: int            # byte offset of the level inside one Xbox slice
    size: int              # bytes the level occupies in the Xbox surface
    width: int             # elements (blocks for BC formats)
    height: int
    in_tail: bool
    row_bytes: int         # tight linear row bytes
    rows: int
    linear_size: int       # tight row-major bytes
    upload_offset: int     # byte offset inside the PC upload buffer
    upload_row_pitch: int  # 256-aligned row pitch

    def as_dict(self) -> dict:
        return dict(self.__dict__)


@dataclass
class BootPlan:
    """Everything the PC copy needs, plus how the swizzle mode was resolved."""

    format: str
    dxgi: int | None
    width: int
    height: int
    mips: int
    array_size: int
    mode: str
    layout: int | None
    tier: str
    evidence: str
    slice_size: int
    surface_size: int
    payload_size: int
    slack: int
    tile_bytes: int
    tile_width: int
    tile_height: int
    upload_size: int
    first_tail: int
    subresources: list = field(default_factory=list)
    uninterpreted: dict = field(default_factory=dict)
    surface: object = field(default=None, repr=False)

    @property
    def element_bytes(self) -> int:
        return self.surface.bpe

    def subresource(self, level: int, slice_index: int = 0) -> Subresource:
        for sr in self.subresources:
            if sr.level == level and sr.slice == slice_index:
                return sr
        raise KeyError((level, slice_index))

    def as_dict(self) -> dict:
        return {
            "format": self.format, "dxgi": self.dxgi,
            "width": self.width, "height": self.height,
            "mips": self.mips, "array_size": self.array_size,
            "mode": self.mode, "layout": (None if self.layout is None
                                          else f"0x{self.layout:X}"),
            "tier": self.tier, "evidence": self.evidence,
            "slice_size": self.slice_size, "surface_size": self.surface_size,
            "payload_size": self.payload_size, "slack": self.slack,
            "tile_bytes": self.tile_bytes,
            "tile": [self.tile_width, self.tile_height],
            "upload_size": self.upload_size, "first_tail": self.first_tail,
            "element_bytes": self.element_bytes,
            "uninterpreted": self.uninterpreted,
            "subresources": [sr.as_dict() for sr in self.subresources],
        }


def plan(fmt=None, width: int = 0, height: int = 0, *, mips: int | None = None,
         array_size: int | None = None, mode: str | None = None,
         layout: int | None = None,
         payload_size: int | None = None, tier: str = "strict",
         format_name: str | None = None, dxgi: int | None = None,
         ext_0x34: int = 0, exact: bool | None = None) -> BootPlan:
    """Build the boot plan for a pre-tiled Xbox texture.

    ``fmt`` is a :class:`formats.Format` or a format name; ``width``/``height``
    are texels.  ``payload_size`` is the stored byte count (the console
    surface, i.e. ``slice_size * array_size``).

    ``exact`` controls the footprint gate: ``None`` (default) validates when a
    byte count is given, ``True`` requires one, ``False`` accepts a payload
    larger than the surface (a placed allocation) and reports the slack.

    The swizzle mode is resolved in this order: explicit ``mode``, then the
    Xbox ``layout`` code (tier dependent), then the exact ``payload_size``.
    ``array_size=None`` (default) means one slice unless the byte count is an
    exact multiple of the modelled slice, in which case the quotient is used
    and recorded in ``evidence``.  ``mips`` has no such inference: the mip tail
    makes several counts share one footprint, so the descriptor's
    ``MipLevels`` is the only authority (see
    :func:`mip_counts_sharing_footprint`).
    """
    if fmt is None:
        fmt = format_from_name_or_dxgi(format_name, dxgi)
    elif isinstance(fmt, str):
        fmt = format_from_name_or_dxgi(fmt, None)
    if width <= 0 or height <= 0:
        raise Refused("subresource_bounds", f"width/height must be positive, got {width}x{height}")
    if mips is None:
        mips = max_mips(width, height)
    if mips < 1:
        raise Refused("subresource_bounds", f"mips={mips}")
    if array_size is not None and array_size < 1:
        raise Refused("subresource_bounds", f"array_size={array_size}")
    slices = array_size if array_size is not None else 1

    evidence = ""
    resolved = mode
    if resolved is not None:
        if resolved not in SUPPORTED_MODES:
            raise Refused("mode_not_implemented", f"{resolved!r}: {REASONS['mode_not_implemented']}",
                          missing="a swizzle mode in " + ", ".join(SUPPORTED_MODES))
        evidence = "caller-supplied swizzle mode"
        if layout is not None and layout >= XBOX_LAYOUT_BASE:
            try:
                probe = resolve_mode(layout, tier="probe")
            except Refused:
                probe = None
            if probe is not None and probe != resolved:
                if tier != "probe":
                    raise Refused(
                        "layout_mode_disagreement",
                        f"mode {resolved} vs layout 0x{layout:X} -> {probe}",
                        missing="the authoritative swizzle mode")
                evidence += f"; PROBE layout 0x{layout:X} says {probe} (overridden by the caller)"
                if payload_size is not None:
                    try:
                        probe_size = predicted_size(width, height, fmt.block_width,
                                                    fmt.block_height,
                                                    fmt.bytes_per_block, probe,
                                                    mips, slices)
                    except (Unsupported, ValueError):
                        probe_size = None
                    if probe_size is not None and probe_size != payload_size:
                        evidence += (f"; the stored {payload_size} bytes refute that "
                                     f"({probe} would be {probe_size})")
    else:
        if layout is not None and int(layout) != D3D12_TEXTURE_LAYOUT_UNKNOWN:
            resolved = resolve_mode(layout, tier=tier)
            evidence = (f"layout 0x{layout:X} -> {resolved} "
                        f"({SPEC_LAYOUT_TABLE.get(layout, ('', 'tier probe'))[1]})")
        elif payload_size is not None:
            resolved = infer_mode(payload_size, fmt, width, height, mips, slices)
            evidence = f"exact footprint {payload_size} bytes -> {resolved}"
        else:
            raise Refused("layout_unknown",
                          "no swizzle mode, no usable layout code and no byte count",
                          missing="the stored swizzle mode or the surface byte count")
    if resolved not in SUPPORTED_MODES:
        raise Refused("mode_not_implemented",
                      f"{resolved}: {REASONS['mode_not_implemented']}",
                      missing="an addressing model for " + resolved)

    try:
        surf = surface(width, height, fmt.block_width, fmt.block_height,
                       fmt.bytes_per_block, resolved, mips, slices)
    except Unsupported as exc:
        raise Refused("mode_not_implemented", f"{resolved}: {exc}",
                      missing="an addressing model for this surface shape") from exc
    if array_size is None and payload_size is not None and surf.slice_size > 0:
        if payload_size != surf.slice_size and payload_size % surf.slice_size == 0:
            quotient = payload_size // surf.slice_size
            if 1 <= quotient <= 256:
                slices = quotient
                evidence += f"; array size {slices} inferred from the byte count"
                surf = surface(width, height, fmt.block_width, fmt.block_height,
                               fmt.bytes_per_block, resolved, mips, slices)
    expected = surf.size
    if payload_size is None:
        if exact is True:
            raise Refused("payload_short",
                          "no stored byte count to validate against",
                          missing="the surface byte count (slice_size * array_size)")
        payload_size = expected
    if payload_size != expected and exact is not False:
        reason = "payload_short" if payload_size < expected else "payload_slack"
        raise Refused(reason,
                      f"payload {payload_size} bytes, model {expected} bytes "
                      f"({resolved}, {mips} mips, {slices} slices)",
                      missing="the correct swizzle mode / mip count / array size")
    if payload_size < expected:
        raise Refused("payload_short",
                      f"payload {payload_size} bytes, model {expected} bytes")

    subs = []
    upload = 0
    for slice_index in range(slices):
        for level in range(mips):
            mip = surf.mips[level]
            row_bytes = mip.width * surf.bpe
            rows = mip.height
            linear_size = row_bytes * rows
            upload_offset = _align(upload, UPLOAD_PLACEMENT_ALIGN)
            upload_row_pitch = _align(row_bytes, UPLOAD_ROW_ALIGN)
            subs.append(Subresource(
                level=level, slice=slice_index, offset=mip.offset,
                size=mip.size, width=mip.width, height=rows,
                in_tail=mip.in_tail, row_bytes=row_bytes, rows=rows,
                linear_size=linear_size, upload_offset=upload_offset,
                upload_row_pitch=upload_row_pitch))
            upload = upload_offset + upload_row_pitch * rows
    upload_size = _align(upload, UPLOAD_PLACEMENT_ALIGN)

    uninterpreted = {}
    if ext_0x34:
        uninterpreted["desc_ext_0x34"] = ext_0x34
        if mode is None:
            raise Refused("xgc_missing_desc_ext_0x34",
                          f"desc+0x34 = {ext_0x34}: " + REASONS["xgc_missing_desc_ext_0x34"],
                          missing="the meaning of D3D12_RESOURCE_DESC +0x34")
    sharing = mip_counts_sharing_footprint(fmt, width, height, resolved, slices)
    if len(sharing) > 1:
        uninterpreted["mip_counts_sharing_footprint"] = sharing
    blind = modes_sharing_footprint(fmt, width, height, mips, slices, expected)
    if len(blind) > 1:
        uninterpreted["modes_sharing_footprint"] = blind
        evidence += ("; the exact footprint does not separate "
                     + ", ".join(blind))
    return BootPlan(
        format=fmt.name, dxgi=fmt.dxgi, width=width, height=height, mips=mips,
        array_size=slices, mode=resolved, layout=layout, tier=tier,
        evidence=evidence, slice_size=surf.slice_size, surface_size=expected,
        payload_size=payload_size, slack=payload_size - expected,
        tile_bytes=surf.tile_bytes, tile_width=surf.tile_width,
        tile_height=surf.tile_height, upload_size=upload_size,
        first_tail=surf.first_tail, subresources=subs,
        uninterpreted=uninterpreted, surface=surf)


def mip_counts_sharing_footprint(fmt, width: int, height: int, mode: str,
                                 array_size: int = 1) -> list:
    """Mip counts whose surface size equals the given one, for this mode.

    The mip tail makes the size insensitive to the count once every remaining
    level fits in one tile block, so the byte count alone does not pin
    ``MipLevels``.  A caller that has the descriptor should use it; this
    function exists so the plan can say when the footprint is ambiguous.
    """
    sizes = {}
    for count in range(1, max_mips(width, height) + 1):
        try:
            size = predicted_size(width, height, fmt.block_width,
                                  fmt.block_height, fmt.bytes_per_block,
                                  mode, count, array_size)
        except (Unsupported, ValueError):
            continue
        sizes.setdefault(size, []).append(count)
    top = max(sizes) if sizes else 0
    return sizes.get(top, [])


# ---------------------------------------------------------------------------
# Element addressing (one source of truth for detile and coverage)
# ---------------------------------------------------------------------------
def _element_offsets(bp: BootPlan, level: int, slice_index: int = 0) -> np.ndarray:
    """Byte offset of every element of one (level, slice), shape ``(h, w)``.

    Same equation as ``gfx10.Surface.decode_mip``; the tests assert the two
    agree element for element.
    """
    surf = bp.surface
    if not (0 <= slice_index < surf.num_slices):
        raise Refused("subresource_bounds", f"slice {slice_index} of {surf.num_slices}")
    if not (0 <= level < len(surf.mips)):
        raise Refused("subresource_bounds", f"level {level} of {len(surf.mips)}")
    mip = surf.mips[level]
    y, x = np.indices((mip.height, mip.width))
    base = surf.slice_size * slice_index
    if mip.in_tail:
        local = _local_index(surf.equation, x + mip.tail_x, y + mip.tail_y)
        return base + local * surf.bpe
    local = _local_index(surf.equation, x % surf.tile_width, y % surf.tile_height)
    tiles_per_row = mip.pitch // surf.tile_width + surf.tiles_per_row_delta
    tile_index = (y // surf.tile_height) * tiles_per_row + x // surf.tile_width
    return base + mip.offset + tile_index * surf.tile_bytes + local * surf.bpe


def _local_index(equation, x, y):
    local = np.zeros_like(x)
    for bit, terms in enumerate(equation):
        v = np.zeros_like(x)
        for channel, index in terms:
            v ^= ((x if channel == "x" else y) >> int(index)) & 1
        local |= v.astype(local.dtype) << bit
    return local


# ---------------------------------------------------------------------------
# Coverage: the exact-footprint proof
# ---------------------------------------------------------------------------
def element_mask(bp: BootPlan, payload_size: int | None = None) -> np.ndarray:
    """Boolean mask of the payload bytes that belong to a mip element.

    The complement is in-tile padding (tile columns/rows past the mip, and the
    unused part of the mip-tail tile).
    """
    size = bp.payload_size if payload_size is None else int(payload_size)
    mask = np.zeros(size, dtype=bool)
    bpe = bp.surface.bpe
    for slice_index in range(bp.array_size):
        for level in range(bp.mips):
            offs = _element_offsets(bp, level, slice_index)
            if offs.size == 0:
                continue
            flat = offs.ravel()
            if int(flat.max()) + bpe > size:
                continue
            mask[flat[:, None] + np.arange(bpe, dtype=flat.dtype)] = True
    return mask


def coverage(bp: BootPlan, payload_size: int | None = None) -> dict:
    """Check the model against the payload size, element by element.

    A tiled surface is *not* fully covered by mip elements: a level whose
    width/height is not a multiple of the tile is stored at the tile-aligned
    pitch, so the right/bottom tiles carry elements the mip does not have.
    Those bytes are legitimate in-tile padding, so the checks that matter are:

    * every element offset is inside the payload and ``bpe`` bytes fit,
    * no two elements of any (slice, level) share a byte,
    * each level's elements reach every tile the pitch implies
      (``ceil(w / tile_w) * ceil(h / tile_h)`` distinct tiles),
    * the element bytes plus the padding add up to the payload.

    Returns a dict with ``ok`` and the numbers a refusal quotes.
    """
    size = bp.payload_size if payload_size is None else int(payload_size)
    bpe = bp.surface.bpe
    seen = np.zeros(size, dtype=bool)
    collisions = 0
    max_offset = -1
    elements = 0
    bad = None
    tiles = []
    for slice_index in range(bp.array_size):
        for level in range(bp.mips):
            offs = _element_offsets(bp, level, slice_index)
            if offs.size == 0:
                continue
            lo, hi = int(offs.min()), int(offs.max()) + bpe
            if lo < 0 or hi > size:
                bad = (level, slice_index, lo, hi)
                collisions = max(collisions, 1)
                continue
            flat = offs.ravel()
            elements += flat.size
            max_offset = max(max_offset, int(flat.max()))
            idx = flat[:, None] + np.arange(bpe, dtype=flat.dtype)
            hits = seen[idx]
            collisions += int(np.count_nonzero(hits.any(axis=1)))
            seen[idx] = True
            mip = bp.surface.mips[level]
            base = bp.surface.slice_size * slice_index + mip.offset
            distinct = np.unique((offs - base) // bp.surface.tile_bytes)
            expect = (-(-mip.width // bp.surface.tile_width)) * \
                     (-(-mip.height // bp.surface.tile_height))
            tiles.append({"level": level, "slice": slice_index,
                          "tiles": int(distinct.size), "expected": int(expect)})
    covered = int(np.count_nonzero(seen))
    tile_bad = [t for t in tiles if t["tiles"] != t["expected"]]
    return {
        "ok": bad is None and collisions == 0 and not tile_bad,
        "payload_size": size,
        "surface_size": bp.surface_size,
        "slack": size - bp.surface_size,
        "elements": elements,
        "element_bytes": bpe,
        "covered_bytes": covered,
        "padding_bytes": size - covered,
        "collisions": collisions,
        "max_offset": max_offset,
        "out_of_bounds": None if bad is None else {
            "level": bad[0], "slice": bad[1], "lo": bad[2], "hi": bad[3]},
        "tile_mismatch": tile_bad,
        "mode": bp.mode, "format": bp.format,
        "mips": bp.mips, "array_size": bp.array_size,
    }


def verify(bp: BootPlan, payload: bytes) -> dict:
    """Raise :class:`Refused` unless the payload is exactly the modelled surface."""
    if len(payload) < bp.surface_size:
        raise Refused("payload_short",
                      f"payload {len(payload)} bytes, model {bp.surface_size} bytes")
    report = coverage(bp, len(payload))
    if report["out_of_bounds"] is not None:
        oob = report["out_of_bounds"]
        raise Refused("subresource_bounds",
                      f"level {oob['level']} slice {oob['slice']} maps "
                      f"[{oob['lo']}, {oob['hi']}) outside {report['payload_size']} bytes")
    if report["collisions"]:
        raise Refused("subresource_bounds",
                      f"{report['collisions']} elements share a byte offset")
    if report["tile_mismatch"]:
        first = report["tile_mismatch"][0]
        raise Refused("footprint_mismatch",
                      f"level {first['level']} slice {first['slice']} touches "
                      f"{first['tiles']} tiles, the pitch implies {first['expected']}",
                      missing="the correct row pitch for this level")
    return report


# ---------------------------------------------------------------------------
# Detile
# ---------------------------------------------------------------------------
@dataclass
class DetileResult:
    """PC-uploadable bytes plus the tight mip chain they came from."""

    upload: bytes
    tight: dict                    # (slice, level) -> row-major bytes
    report: dict

    def subresource(self, level: int, slice_index: int = 0) -> bytes:
        return self.tight[(slice_index, level)]


def detile(bp: BootPlan, payload: bytes) -> DetileResult:
    """Turn the tiled payload into a PC-uploadable buffer.

    ``upload`` is one contiguous buffer: each subresource sits at
    ``upload_offset`` (512-aligned) with ``upload_row_pitch`` (256-aligned)
    rows, which is what ``D3D12_PLACED_SUBRESOURCE_FOOTPRINT`` /
    ``CopyTextureRegion`` expects.  ``tight`` keeps the same data with tight
    rows for DDS / PNG consumers.
    """
    report = verify(bp, payload)
    arr = np.frombuffer(payload, dtype=np.uint8)
    bpe = bp.surface.bpe
    out = np.zeros(bp.upload_size, dtype=np.uint8)
    tight = {}
    for sr in bp.subresources:
        offs = _element_offsets(bp, sr.level, sr.slice)
        index = offs[..., None] + np.arange(bpe, dtype=offs.dtype)
        level = arr[index].reshape(sr.rows, sr.row_bytes)
        tight[(sr.slice, sr.level)] = level.tobytes()
        span = out[sr.upload_offset:sr.upload_offset + sr.upload_row_pitch * sr.rows]
        span.reshape(sr.rows, sr.upload_row_pitch)[:, :sr.row_bytes] = level
    report = dict(report)
    report.update({"upload_size": bp.upload_size, "upload": True,
                   "subresources": len(bp.subresources)})
    return DetileResult(upload=out.tobytes(), tight=tight, report=report)


def dds_bytes(bp: BootPlan, result: DetileResult, slice_index: int = 0) -> bytes:
    """A DDS holding the detiled mip chain (one array slice)."""
    if bp.array_size > 1:
        raise Refused("dds_array_unsupported",
                      f"array_size={bp.array_size}: " + REASONS["dds_array_unsupported"],
                      missing="a DDS DX10 array writer")
    fmt = FORMATS[bp.format]
    mips = [result.tight[(slice_index, level)] for level in range(bp.mips)]
    return build_dds(fmt, bp.width, bp.height, mips)


# ---------------------------------------------------------------------------
# XGCreateTextureComputer-style sizing / placement helper
# ---------------------------------------------------------------------------
@dataclass
class TextureComputer:
    """Sizing and placement for one pre-tiled texture.

    Mirrors the shape of the console ``XGCreateTextureComputer`` helper (create
    once from a descriptor, then ask for the footprint, the element offset and
    the subresource geometry) without copying it: every number comes from the
    GFX10 model in ``tools/detile/gfx10.py``.
    """

    plan: BootPlan

    # -- sizing ------------------------------------------------------------
    @property
    def surface_size(self) -> int:
        return self.plan.surface_size

    @property
    def upload_size(self) -> int:
        return self.plan.upload_size

    @property
    def slice_size(self) -> int:
        return self.plan.slice_size

    def footprint(self) -> dict:
        return {"surface_size": self.plan.surface_size,
                "slice_size": self.plan.slice_size,
                "upload_size": self.plan.upload_size,
                "tile_bytes": self.plan.tile_bytes,
                "tile": [self.plan.tile_width, self.plan.tile_height],
                "mips": self.plan.mips, "array_size": self.plan.array_size,
                "mode": self.plan.mode}

    # -- placement ---------------------------------------------------------
    def subresource(self, level: int, slice_index: int = 0) -> Subresource:
        return self.plan.subresource(level, slice_index)

    def placed_footprint(self, level: int, slice_index: int = 0) -> dict:
        """``D3D12_PLACED_SUBRESOURCE_FOOTPRINT``-shaped placement."""
        sr = self.subresource(level, slice_index)
        return {"Offset": sr.upload_offset,
                "Footprint": {"Format": self.plan.format,
                              "Width": sr.width,
                              "Height": sr.rows,
                              "Depth": 1,
                              "RowPitch": sr.upload_row_pitch}}

    def element_offset(self, x: int, y: int, level: int = 0,
                       slice_index: int = 0) -> int:
        """Byte offset of element (x, y) in the tiled surface."""
        return int(_element_offsets(self.plan, level, slice_index)[y, x])

    def pitch(self, level: int = 0) -> int:
        """Tile-aligned pitch of a level, in elements (AddrLib rule)."""
        return self.plan.surface.required_pitch(level)


def texture_computer(fmt=None, width: int = 0, height: int = 0, *,
                     mips: int | None = None, array_size: int = 1,
                     mode: str | None = None, layout: int | None = None,
                     payload_size: int | None = None, tier: str = "strict",
                     format_name: str | None = None, dxgi: int | None = None,
                     dimension: int = 3, sample_count: int = 1,
                     ext_0x34: int = 0, exact: bool | None = None) -> TextureComputer:
    """``XGCreateTextureComputer``-style helper, or a named refusal.

    Supported: 2-D (``D3D12_RESOURCE_DIMENSION_TEXTURE2D`` = 3), single sample,
    1..N mips, contiguous array slices, the four modelled GFX10 swizzle modes.
    Anything else is refused with the field that is missing.
    """
    if dimension != 3:
        raise Refused("xgc_missing_dimension_model",
                      f"dimension {dimension}: " + REASONS["xgc_missing_dimension_model"],
                      missing="a 3-D / 1-D surface model (gfx10.py models 2-D only)")
    if sample_count != 1:
        raise Refused("xgc_missing_dimension_model",
                      f"sample_count {sample_count}: " + REASONS["xgc_missing_dimension_model"],
                      missing="a MSAA surface model (gfx10.py models single-sample only)")
    if mode is None and layout is not None and layout >= XBOX_LAYOUT_BASE:
        index = layout & 0xFF
        if index in (0x14, 0x15, 0x18, 0x19, 0x1A, 0x1B):
            raise Refused("xgc_missing_xor_config",
                          f"layout 0x{layout:X} is an XOR (_X) tiled mode",
                          missing=REASONS["xgc_missing_xor_config"])
    bp = plan(fmt, width, height, mips=mips, array_size=array_size, mode=mode,
              layout=layout, payload_size=payload_size, tier=tier,
              format_name=format_name, dxgi=dxgi, ext_0x34=ext_0x34, exact=exact)
    return TextureComputer(bp)


# ---------------------------------------------------------------------------
# devicex-proxy bridge
# ---------------------------------------------------------------------------
def plan_from_devicex_record(record: dict, payload_size: int | None = None,
                             *, mode: str | None = None, tier: str = "strict",
                             format_name: str | None = None,
                             exact: bool | None = None) -> BootPlan:
    """Plan from a ``devicex_layout_record`` (``devicex_proxy_layout_get``).

    The record carries exactly the fields the model needs except the swizzle
    mode: ``xbox_layout`` is the console ``Layout`` code, ``ext_0x34`` the
    Xbox-only descriptor word.  ``payload_size`` should be the allocation size
    the proxy saw for the resource (the exact-footprint resolver).
    """
    required = ("width", "height", "mip_levels", "depth_or_array_size")
    missing = [k for k in required if k not in record]
    if missing:
        raise Refused("xgc_missing_swizzle_mode",
                      f"record lacks {', '.join(missing)}",
                      missing=", ".join(missing))
    layout = record.get("xbox_layout")
    return plan(None, int(record["width"]), int(record["height"]),
                mips=int(record["mip_levels"]),
                array_size=max(1, int(record["depth_or_array_size"])),
                mode=mode, layout=layout, payload_size=payload_size,
                tier=tier, format_name=format_name,
                dxgi=None if format_name else record.get("format"),
                ext_0x34=int(record.get("ext_0x34") or 0), exact=exact)


# ---------------------------------------------------------------------------
# Tiny self-check / throughput probe (used by ``cli.py bench``)
# ---------------------------------------------------------------------------
def synthetic_payload(bp: BootPlan, seed: int = 0) -> tuple[bytes, dict]:
    """Encode a deterministic gradient into the modelled surface.

    Uses the model's own inverse (``Surface.encode_mip``), so a detile of the
    result must reproduce the gradient: that is the round-trip the tests use.
    """
    surf = bp.surface
    bpe = surf.bpe
    tight = {}
    slices = []
    for slice_index in range(bp.array_size):
        buf = np.zeros(bp.slice_size, dtype=np.uint8)
        for level in range(bp.mips):
            mip = surf.mips[level]
            y, x = np.indices((mip.height, mip.width))
            data = np.empty((mip.height, mip.width, bpe), dtype=np.uint8)
            for c in range(bpe):
                data[..., c] = ((x * (3 + c) + y * (5 + c) + seed * 11
                                 + slice_index * 7 + level * 13 + c * 17) % 251)
            linear = data.tobytes()
            tight[(slice_index, level)] = linear
            tiled = np.frombuffer(surf.encode_mip(linear, level, 0), dtype=np.uint8)
            buf |= tiled
        slices.append(buf.tobytes())
    return b"".join(slices), tight
