# texture-boot — pre-tiled Xbox texture boot path

Read-only tooling for the case the other tracks do not cover: the texture bytes
are already in an **Xbox (AMD GFX10 / RDNA2) swizzled surface** because the
title created the resource with an Xbox `Layout` or placed it at a console VA
(`CreatePlacedResourceX`, device slot 44).  The PC copy cannot upload those
bytes as they are; it has to un-swizzle them first and it has to know the exact
byte footprint of the console surface so that a wrong guess fails loudly
instead of producing a sheared image.

This folder is the boot-time half of that path:

| module | role |
|---|---|
| `boot.py` | `plan()` (sizing + mode resolution + footprint gate), `detile()` (payload → PC upload buffer + tight mips), `verify()`/`coverage()` (the exact-footprint proof), `texture_computer()` (the `XGCreateTextureComputer`-style helper), `plan_from_devicex_record()` (the devicex-proxy bridge) |
| `cli.py` | `layouts`, `plan`, `detile`, `verify`, `bench`, `record` |
| `tests/test_boot.py` | 46 tests: synthetic tiles for every supported format/mode, the addressing cross-check against `tools/detile`, every refusal, and two read-only shipped samples |
| `native/` | the same GFX10 model in C++ (`texboot_native.{h,cpp}` + the generated `texboot_native_patterns.h`) for an in-process caller such as devicex-proxy; `tests/test_native.py` (4 tests) requires its tiled bytes to equal `gfx10.py` element for element |

The addressing itself is **not** re-derived here.  It is `tools/detile/gfx10.py`
(the existing clean-room port of AMD AddrLib's GFX10 rules, MIT — see
[`NOTICE.md`](NOTICE.md)), and the tests assert that this path's element
addressing agrees with `gfx10.Surface.decode_mip` element for element.

## What "exact footprint validation" means here

Four independent gates, all of which have to pass before a byte is written:

1. **total size** — the stored byte count must equal
   `slice_size * array_size` from the model, exactly (`payload_short` /
   `payload_slack` otherwise; `--allow-slack` accepts a larger placed
   allocation and reports the difference).
2. **bounds** — every element of every (slice, level) must map inside the
   payload (`subresource_bounds`).
3. **no aliasing** — no two elements may share a byte (`subresource_bounds`).
4. **tile coverage** — each level's elements must reach exactly
   `ceil(w / tile_w) * ceil(h / tile_h)` distinct tiles, which is what catches
   a wrong pitch (`footprint_mismatch`).

`coverage()` reports the numbers behind those gates: element count, covered
bytes, in-tile padding, collisions, the largest offset and the first offending
(subresource).  Padding is legitimate and *not* an error: a level whose
width/height is not a multiple of the tile is stored at the tile-aligned pitch,
and the whole mip-tail tile is allocated even when the small levels only fill
part of it.

## Supported

| item | support |
|---|---|
| swizzle modes | `SW_4K_S`, `SW_4K_D`, `SW_64K_S`, `SW_64K_D` (the four modes `tools/detile` models) |
| mip tail | AddrLib thin-tail placement, including the shared tail tile |
| array slices | contiguous slices, `array_size` 1..256 |
| dimension | 2-D, single-sample (`TEXTURE2D`) |
| formats | every entry in `tools/detile/formats.py` (BC1/2/3/4/5/6H/7, R8, A8, RG8, R16, R16F, RGBA8, BGRA8, RGBA16, RGBA16F, R32F, RGBA32F) — sizing and detiling are format-agnostic, the format only fixes the element size and block shape |
| PC output | one contiguous upload buffer, 256-byte row pitch, 512-byte subresource placement (`D3D12_PLACED_SUBRESOURCE_FOOTPRINT`-shaped), plus tight row-major mips and a DDS for single-slice textures |
| pixel decode | **not here** — `tools/detile` owns BC decoding (`decode_linear`); a BC2 texture can be detiled but not decoded (same refusal as detile) |
| BCPack payloads | **not here and not anywhere yet** — `tools/bcpack` has verified the container/coder layers but no lane model produces BC blocks (`extract/bcpack-2026-11-22/REPORT.md`). A BCPack record stays opaque; detile already refuses it as `bcpack_opaque` |

## Refusals (named, with the missing field)

Every refusal is a `boot.Refused` with `reason`, `detail` and `missing`.
`python tools/texture-boot/cli.py layouts` prints this table from the code.

| reason | when | `missing` |
|---|---|---|
| `layout_unknown` | `D3D12_TEXTURE_LAYOUT_UNKNOWN` (0) and no swizzle mode and no byte count | the stored swizzle mode |
| `layout_row_major` | layout 1 on a texture (ROW_MAJOR is a buffer layout on PC) | — |
| `layout_reserved` | layout 2/3, or a code outside 0..3 / 0x100..0x1FF | — |
| `layout_mode_conflict` | Xbox layout code whose index has no locally verifiable mode (see below) | **`AddrSwizzleMode` index base** — `addrtypes.h` is not in this tree and `SPEC.md` §4.2 disagrees with the public enum for indices 5/13/20/21/24-27 |
| `layout_mode_disagreement` | the caller's mode and the layout table disagree in the STRICT tier | the authoritative swizzle mode |
| `mode_not_implemented` | `SW_256B_*`, `_R`, `_T`, `VAR`, `_X` | an addressing model for that mode |
| `format_unknown` | DXGI code not in `formats.py` | a DXGI → format entry |
| `footprint_mismatch` | no modelled mode has this exact byte count, or a level's tile coverage is wrong | the correct swizzle mode / pitch |
| `footprint_ambiguous` | two modelled modes share this byte count | the stored swizzle mode (restrict `modes=`) |
| `payload_short` / `payload_slack` | stored size ≠ modelled size | the correct mode / mip count / array size |
| `subresource_bounds` | an element maps outside the payload or two elements collide | — |
| `dds_array_unsupported` | DDS requested for an array texture | a DX10 array DDS writer |
| `xgc_missing_swizzle_mode` | a devicex record lacks a required field | the field name |
| `xgc_missing_xor_config` | an XOR (`_X`) tiled layout was requested | **the console pipe/bank XOR configuration** (SPEC.md §4.2: "values unknown here") |
| `xgc_missing_dimension_model` | volume / MSAA / 1-D request | a 3-D or MSAA surface model |
| `xgc_missing_desc_ext_0x34` | `D3D12_RESOURCE_DESC +0x34` ≠ 0 and no caller-supplied mode | **the meaning of desc +0x34** (SPEC.md §4.1: "meaning unknown") |
| `xgc_missing_placed_alignment` | reserved for the console allocator's placement alignment | that alignment |

### The layout-code question, stated plainly

`Layout = 0x100 | AddrSwizzleMode index` is MULTI-TB in
`extract/vice-parity/d3d12x-cleanroom/SPEC.md` §4.2, sourced from XCL/TUX/OMK/ARC
rather than a header, and **there is no `addrtypes.h` in this tree**.  SPEC's own
table then disagrees with the public enum ordering: it puts `SW_4KB_S` at index
5 where the public `AddrSwizzleMode` order has `SW_4KB_D`, and 13/20/21/24-27
disagree the same way.  So this tool splits the table:

* **STRICT** (`--tier strict`, default) accepts only the rows two independent
  readings corroborate: `0x101` = `SW_256B_S` (index 1 both ways — not modelled,
  so it ends in `mode_not_implemented`) and `0x108` = `SW_64K_D` (index 8; SPEC
  says "Z" for the depth mode, AddrLib says `_D`).
* **PROBE** (`--tier probe`) uses the whole table and records that it did.
* A caller that supplies the mode (or whose byte count pins the tile class) never
  needs the table.  When the caller's mode and a table row disagree, PROBE adds
  `the stored N bytes refute that (...)` to `evidence` whenever the two modes
  have different footprints — that is the only *measurement* available for the
  mapping, and it is why the footprint gate is worth carrying.

The FSR4 shape from SPEC.md §4.1/§4.2 (`1920x1080` RGBA8, `Layout 0x101`,
`desc+0x34 = 3`) therefore answers:

```text
mode_not_implemented: SW_256B_S ... [missing: an addressing model for SW_256B_S]
```

and with a caller-supplied mode, the exact footprint confirms it:

```text
ok, mode SW_4K_S, surface 8355840 bytes (1920x1088x4), upload 8294400 bytes,
evidence "caller-supplied swizzle mode; PROBE layout 0x101 says SW_256B_S
(overridden by the caller); the exact footprint does not separate SW_4K_S, SW_4K_D"
```

Note the honesty of the last clause: for texel-aligned shapes **all four**
modelled modes have the same footprint, so the byte count cannot corroborate
the `_S`/`_D` choice or the 4 KiB/64 KiB choice.  The plan says so in
`uninterpreted["modes_sharing_footprint"]`, and it says the same thing about the
mip count (`uninterpreted["mip_counts_sharing_footprint"]`: the mip tail makes
2..10 mips share one size), which is why `MipLevels` must come from the
descriptor.

## Native model (devicex-proxy integration)

`devicex-proxy` is a C/C++ in-process D3D12 proxy, so it cannot call the Python
modules at runtime.  `native/texboot_native.cpp` is a small, dependency-free
port of the same AddrLib subset; `native/texboot_native_patterns.h` is generated
from `tools/detile/gfx10_patterns.json` by `native/gen_patterns.py`, so the
in-tile equations are the public table rather than a re-derivation.

```c
tb_mode mode;
tb_format format;
tb_mode_from_layout(0x105, &mode);          /* "SW_4KB_S", supported */
tb_format_from_dxgi(DXGI_FORMAT_BC7_UNORM, &format);
uint64_t tiled = tb_tiled_size(1024, 1024, 11, 1, &mode, &format);
tb_detile(1024, 1024, 11, 1, &mode, &format, console_bytes, tiled,
          upload_subs, sub_count, linear, linear_size, why, sizeof why);
```

The C model supports the same four 4 KB/64 KB modes (`SW_4K_S`, `SW_4K_D`,
`SW_64K_S`, `SW_64K_D`) with the thin mip tail and contiguous array slices, plus
the 256 B standard/display modes (`SW_256_S`, `SW_256_D`) for **single-mip**
2-D surfaces (the FSR4 shape; AddrLib's 256 B mip tail is not modelled).
`0x103`, `0x104`, `0x107`, `0x10B`, `0x10D` and the XOR rows are named and
refused with the missing model; `tb_mode_from_layout` never guesses.

```powershell
# C-only smoke test
powershell -NoProfile -ExecutionPolicy Bypass -File tools\texture-boot\native\build.ps1
# the cross-check against the Python oracle (part of the suite below)
python -m unittest tools.texture-boot.tests.test_native -v
```

## Commands

From `.`:

```powershell
# tests (50: 46 boot + 4 native cross-checks)
python -m unittest discover -s tools/texture-boot/tests -v

# the layout / mode / refusal table
python tools/texture-boot/cli.py layouts

# sizing and placement, no payload needed
python tools/texture-boot/cli.py plan --format BC7 --width 1024 --height 1024 `
  --mips 11 --mode SW_64K_D --json extract/texture-boot-2026-11-23/plan-bc7.json

# detile one shipped texture (read-only) to an upload buffer + mips + DDS
$census = "extract\texture-2026-11-22\census.tsv"
python tools/texture-boot/cli.py detile --shard data/ttdb/graphics/ttdb_graphics.ttpf `
  --ordinal 300 --census $census --dds --outdir extract/texture-boot-2026-11-23/sample300

# a raw payload file instead of a package texture
python tools/texture-boot/cli.py detile --payload raw\surface.bin --format BC7 `
  --width 1024 --height 1024 --mips 11 --mode SW_64K_D --outdir out

# exact-footprint / coverage check only
python tools/texture-boot/cli.py verify --shard data/ttdb/interiors/ttdb_interiors_0_3.ttpf `
  --ordinal 43 --census $census

# plan straight from a devicex-proxy layout record
python tools/texture-boot/cli.py record `
  --record extract/texture-boot-2026-11-23/devicex-record-example.json `
  --payload-size 8355840 --mode SW_4K_S --tier probe

# CPU throughput (the GPU-path decision input)
python tools/texture-boot/cli.py bench --format BC7 --width 1024 --height 1024 `
  --mips 11 --mode SW_64K_D --repeat 3
```

`--mode` is the swizzle mode; `--layout` is the Xbox/PC `Layout` code; `--tier`
picks STRICT or PROBE.  `--mips` defaults to the full chain, so a shipped
texture needs either `--mips` or `--census` (the census supplies
`layout_mips`/`slices`).  `--array-size` defaults to 1 unless the byte count is
an exact multiple of the modelled slice.

Outputs are written only under `--outdir`: `<stem>.upload.bin` (PC upload
buffer), `<stem>.L<level>.S<slice>.linear.bin` (tight rows),
`<stem>.dds` (single-slice only), `<stem>.boot.json` (plan + coverage).

## Library

```python
import boot

bp = boot.plan(None, 1024, 1024, mips=11, format_name="BC7",
               mode="SW_64K_D", payload_size=len(payload))   # exact gate
result = boot.detile(bp, payload)          # verify + gather
result.upload                              # PC upload buffer
result.tight[(0, 0)]                       # mip 0 of slice 0, tight rows
bp.subresource(0).upload_row_pitch         # 256-aligned
boot.dds_bytes(bp, result)                 # DDS for one slice

# sizing / placement without a payload
computer = boot.texture_computer(None, 512, 512, mips=10, format_name="BC7",
                                 mode="SW_4K_S")
computer.footprint()                       # surface/upload/tile sizes
computer.placed_footprint(0, 0)            # D3D12_PLACED_SUBRESOURCE_FOOTPRINT
computer.element_offset(x, y, level, slice)
```

## Integration API for devicex-proxy

`devicex-proxy` already records the descriptor for every Xbox layout it sees
(`devicex_layout_record`, `devicex_proxy_layout_get`) and refuses to guess the
CPU-visible layout:

```c
uint32_t xbox_layout;   /* 0x101, ... */
uint32_t pc_layout;     /* D3D12_TEXTURE_LAYOUT used on PC (0 = UNKNOWN) */
uint32_t dimension, format;
uint64_t width;         /* height, depth_or_array_size, mip_levels */
uint32_t ext_0x34;      /* Xbox-only desc word */
```

That record is exactly the input of `plan_from_devicex_record()`.  Two ways to
use it, neither of which needs a link-time dependency:

1. **CLI bridge (no code change in the proxy).** Dump the record to JSON and
   call `cli.py record --record rec.json --payload-size <allocation size>`.
   The command prints the plan or a named refusal, so the proxy (or its test
   harness) can decide what to do with the resource.
2. **Python API.** `boot.plan_from_devicex_record(record_dict, payload_size)`
   returns a `BootPlan`; `boot.detile(plan, payload)` returns the upload
   buffer.

Field mapping and what the boot path does with it:

| record field | use |
|---|---|
| `xbox_layout` | STRICT: `0x101`/`0x108` resolve, the rest refuse with `layout_mode_conflict`; PROBE: whole table. `0` (UNKNOWN) falls through to the footprint resolver |
| `format` (DXGI) | `format_for_dxgi()` in `tools/detile/formats.py`; unknown codes refuse |
| `width`, `height` | surface dimensions (texels) |
| `mip_levels` | **required** — the footprint cannot pin it (mip tail) |
| `depth_or_array_size` | slice count |
| `ext_0x34` | recorded as `uninterpreted["desc_ext_0x34"]`; if non-zero *and* no caller-supplied mode, the plan refuses with `xgc_missing_desc_ext_0x34` |
| `dimension` | `texture_computer()` refuses anything but `TEXTURE2D` (3) |
| `pc_layout` | not used: the PC side is always a linear/BC upload |
| allocation size (not in the record) | pass as `payload_size` — this is the strongest gate available |

Recommended proxy-side flow: keep creating the PC resource with `Layout =
UNKNOWN` (that is what the proxy does today), keep the Xbox bytes in the upload
path, and call this tool with the record + the Xbox allocation size.  A
`layout_mode_conflict` / `mode_not_implemented` refusal means the texture cannot
be shown yet — the same outcome as today, but now with the field that is
missing.

## GPU-compute detile: not added, and why

The CPU path is ~14 MiB/s for a 1.4 MiB BC7 1024² chain and ~3.3 MiB/s for a
21 MiB RGBA8 2048² chain (`cli.py bench`, RTX 3060 host, `numpy` 2.4.6,
Python 3.12) — dominated by the coverage mask, not the gather.  A compute-shader
detile would be ~100× faster, but it cannot be tested in this track:

* no `dxc` on `PATH` (the GDK copy is only wired up inside
  `tools/devicex-proxy/build.ps1`, which is out of scope here);
* no D3D12 binding for Python (`d3d12`/`moderngl`/`pycuda`/`cupy` absent);
* `torch` is present but CPU-only (`torch.cuda.is_available() == False`), so a
  "GPU" detile here would be a CPU kernel with extra steps.

The rule for this track was "add it only if it can be tested", so the CPU path
stands alone.  If a GPU path is added later, the acceptance test already exists:
it must produce byte-identical output to `boot.detile()` on the synthetic tiles
of `tests/test_boot.py` plus the two shipped samples, for every supported
format and mode.

## Evidence boundary

* Addressing: `tools/detile/gfx10.py` (AMD AddrLib GFX10 rules, MIT; the
  patterns in `gfx10_patterns.json` are generated from `gfx10SwizzlePattern.h`).
* Layout codes: `extract/vice-parity/d3d12x-cleanroom/SPEC.md` §4.1–4.2
  (MULTI-TB, secondary sources) — used at the tier the evidence supports.
* Storage mode of a shipped texture: the ETPF descriptor word 1 (see
  `tools/detile/README.md`), which is what `cli.py detile` uses when no
  `--mode` is given.
* Mip counts for the shipped samples: `extract/texture-2026-11-22/census.tsv`
  (`layout_mips`, `slices`), because the footprint cannot pin them.

Nothing here writes to `package`; package reads go through
`tools/detile`, which goes through `tools/ttpf`.
