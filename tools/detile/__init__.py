"""target title Xbox (RDNA2/gfx10) TTDB texture de-tiler.

Public entry points live in :mod:`gfx10` (surface model), :mod:`formats`
(codecs and metrics), :mod:`texture` (TTDB record access) and :mod:`cli`.
"""
from .gfx10 import (MipInfo, PitchMismatch, Surface, Unsupported,  # noqa: F401
                    predicted_size, surface, tile_geometry)
from .formats import FORMATS, Format, build_dds, decode_linear  # noqa: F401
