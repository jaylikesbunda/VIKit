# detile — GFX10 (RDNA2) TTDB texture de-tiler

Read-only converter for the tiled texture payloads in target title's Xbox TTDB
shards (`data/ttdb/**/*.ttpf`).  It models the GFX10 standard-swizzle modes
from AMD's MIT-licensed AddrLib (`gfx10SwizzlePattern.h`, `gfx10addrlib.cpp`)
and turns a stored surface into row-major mip levels suitable for PNG/DDS or a
D3D12 upload.

Nothing here writes to `package`; all record and page
access goes through [`tools/ttpf`](../ttpf/README.md), the same parser behind
`ttpf package --record`.

## Supported

| item | support |
|---|---|
| swizzle modes | `SW_4K_S`, `SW_64K_D` (shipped), `SW_4K_D`, `SW_64K_S` (controls) |
| mip tail | AddrLib thin-tail placement (`GetMipTailDim`, `GetMaxNumMipsInTail`) |
| slices | contiguous array slices; cube/volume semantics not interpreted |
| codecs | BC1, BC3, BC4, BC5, BC7 (**verified** decode path) |
| descriptor formats | all observed DXGI codes are classified, but only the BC codecs above are decoded |

(*) BC4/BC5 are decoded with NumPy; BC1/BC3 use a vectorised NumPy decoder.

`SW_256_S`, `_S3`, `_T`, `_X`, `_Z`, `_R` and `VAR` modes are **refused** with
`Unsupported`.  The 4 KiB `_D` table is carried because it is public AddrLib
data; the shipped 4 KiB pages use `_S`.  The shipped 64 KiB pages use
`SW_64K_D` (see REPORT.md and `extract/community-sync-2026-11-21/tilemode-ab*.json`);
`SW_64K_S` is kept only as the negative control.

## Independently readable levels (sparse surfaces)

A texture can mix storage codecs per record: the base level (last in AddrLib
surface order) may be a BCPack page while some small levels are zlib pages, or
the reverse.  The old reader joined every record and refused such a texture.
`sparse.py` places each record at its **exact decoded offset** from the RDS5
logical index (`logical(i+1) - logical(i)`), which is defined for BCPack
records too, and then decodes any (slice, level) whose whole AddrLib range lies
inside zlib records that inflate to their declared size.

```text
readable_kind = full   all levels readable (the old `ok` path)
              = base   base level readable; some lower levels may be BCPack
              = lower  base level BCPack; only lower levels are readable
              = none   every level overlaps an opaque page
              = ""     codec/layout not verified by this track
```

`classify_all.py` writes `readable_kind`, `readable_pairs`,
`readable_total_pairs`, `readable_levels` and `readable_base_slices`.
`status` is unchanged.  Every read is bounds-checked against the record's
logical decoded size and the surface size; a truncated record, a size
overclaim, a gap or an opaque page raises `sparse.Refused`.  A zlib tag is only
a hint (some `weapons*` pages are BCPack under a zlib tag) and is verified
before use.

`cli.py texture-run` runs the held-out validation, controls and dependency
decode and writes the machine-readable run record; `cli.py deps` is the stable
entry point for a scene/material dependency manifest; `cli.py decode
--allow-partial` decodes one proven level of a mixed texture (the default still
refuses).  See `extract/texture-2026-11-22/REPORT.md`.

```powershell
python tools/detile/cli.py texture-run --package $pkg `
  --census <out>/census.tsv --classify <out>/raw/classify.tsv `
  --outdir <out> --output <out>/texture-run.json `
  --deps .\extract\material-readiness\food-wrapper.json

python tools/detile/cli.py deps --package $pkg `
  --deps .\extract\material-readiness\food-wrapper.json `
  --classify <out>/raw/classify.tsv --outdir <out>/dependencies `
  --output <out>/dependencies.json
```

### Material-case pages

`cli.py material-deps` turns the two material-pipeline cases into per-slot
albedo/bump pages.  It replays the stored material graph to recover every
declared slot, checks the TTDB descriptor words against the material evidence,
decodes every independently readable level, writes PNG/block `.bin`/DDS, and
records the exact reason for an unavailable slot (`bcpack_opaque`,
`no_descriptor`, `unresolved_layout`).  It also writes `scene-deps.json` in the
shape `cli.py deps` accepts.  See
`extract/texture-2026-11-22/MATERIAL-DEPS.md`.

```powershell
python tools/detile/cli.py material-deps --package $pkg `
  --material-run .\extract\material-pipeline\material-run.json `
  --census <out>/census.tsv --classify <out>/raw/classify.tsv `
  --outdir <out>/material --output <out>/material-deps.json
```

## Descriptor-driven classification

The ETPF descriptor word 1 carries the DXGI format in **bits 3-9**:

```text
dxgi = (desc1 >> 3) & 0x7F        # bit 10 is a separate flag, not bit 8
layout = (desc1 >> 24) & 0x0F     # 0 = 64 KiB, 1-3 = 4 KiB; bits 28-31 are separate
```

`classify_all.py` reads that field, checks that the stored span fits the
AddrLib surface of the *descriptor's* format, and writes one of
`ok | partial | opaque | no_layout | unresolved_layout | unconfirmed_layout |
unsupported_codec`.  The old block-statistics guess is gone; the per-row
evidence for the mask is `extract/detile-descriptor-2026-11-21/diff/`.


## Requirements

Python 3.12, `numpy`, `Pillow` (PNG/DDS checks).  BC7/BC6H use the
`texture2ddecoder` extension; a copy is vendored by the
`extract/models-2026-11-20/shader-texture` track and is importable in this
environment.  BC1/BC3/BC4/BC5 need no extension.

## Quick start

From `.`:

```powershell
$pkg = ".\package"

# tests (synthetic addrlib encode/decode, controls)
python -m unittest discover -s tools/detile/tests -v

# decode one texture to PNG + DDS (mode/codec from the census)
python tools/detile/cli.py decode --package $pkg `
  --shard data/ttdb/vfx/ttdb_vfx.ttpf --ordinal 835 `
  --classify extract/detile-2026-11-21/raw/classify.tsv `
  --output out/slot0.png --dds out/slot0.dds
```

## Library

```python
from gfx10 import surface
s = surface(512, 512, 4, 4, 16, "SW_4K_S", 10)
linear = s.decode_mip(payload, level=0)   # row-major 16-byte BC7 blocks
rgba = decode_linear(FORMATS["BC7"], linear, 512, 512)
```

`surface()` returns a `Surface` with one `MipInfo` per level (`offset`,
`size`, `in_tail`, tail coordinates), `coord_to_offset()`, `decode_mip()`,
`encode_mip()` (the inverse, used by the tests), `required_pitch()` and
`validate_pitch()`.

## Pre-tiled boot path (placed resources)

[`tools/texture-boot`](../texture-boot/README.md) builds on this module for the
boot-time case: a resource whose bytes are already in the console swizzle
because it was placed at a console VA (`CreatePlacedResourceX`) or created with
an Xbox `Layout`.  It reuses `gfx10.surface()` and `formats.py` unchanged,
resolves the swizzle mode from the layout code / the exact byte count / the
caller, and returns a PC-uploadable buffer (256-byte rows, 512-byte placement)
plus the tight mip chain, with an exact-footprint gate on every level.  A level
stored as BCPack is refused there too (`bcpack_opaque`), for the same reason as
here: no lane model decodes it yet.

## Evidence boundary

The ETPF descriptor carries the DXGI format in word 1 bits 3-9 (bit 10 is a
separate flag).  The census `format`, `byte_class` and decode path now come
from that field; the per-row audit is in
`extract/detile-descriptor-2026-11-21/diff/`.  Uncompressed **A8, RGBA8 and
BGRA8** are verified (2026-11-22): the DXGI code states the element order and
the AddrLib surface size is exact, so those textures decode and pass the
per-level round trip.  R8/RG8/R16/R16F/RGBA16/RGBA16F/R32F/RGBA32F remain
unresolved.  Alternate-codec pages (`tag & 0x04`, BCPack) are refused and
counted, not decoded.

A level whose whole AddrLib range lies inside zlib records is decoded even when
another level of the same texture is BCPack (see above).  That is the only
relaxation: no BCPack byte is interpreted, and a texture whose base level is
BCPack never produces a base image.  The resize/census counts before and after
are in `extract/texture-2026-11-22/texture-run.json`.
