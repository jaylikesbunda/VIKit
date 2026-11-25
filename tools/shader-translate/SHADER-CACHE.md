# Persistent hot-swappable SHA-256 DXIL cache

`pso_cache.py` (Python tool) and `shader_cache.c` / `shader_cache.h` (standalone
C loader) implement a cache directory that a runtime such as `pso-xlate` or
`devicex-proxy` can consume **without rebuilding C code**.  Adding, replacing
or deleting one file is picked up live by `sc_cache_refresh()`.

```
<cache>/<code_sha256>.dxil   DXIL container (DXBC with a DXIL part)
<cache>/<code_sha256>.meta   96-byte binary sidecar "SHDXC01\0"
<cache>/index.json           audit manifest, never read at runtime
```

`<code_sha256>` is the SHA-256 of the **native RDNA2 code span** - the key
`translate.py` and `mesh_gs_lower.py` already write in `code.bin` /
`translation.json`.  The `.meta` sidecar carries the FNV-1a 64 hash and MD5 of
the shipped DXBC container, so a host that only has the container (for example
`devicex-proxy`, whose `devicex_dxil_cache_entry` is keyed by
`devicex_shader_hash`) can map a captured container to the replacement blob by
data alone:

```c
sc_cache cache;
sc_cache_open(&cache, "shader-cache", SC_FLAG_CHECK_CHECKSUM);
const sc_entry* e = sc_cache_lookup_container(&cache, blob, blob_size);
if (e) /* e->data, e->size are the validated DXIL container */;
sc_cache_refresh(&cache);      /* live add/replace/remove, no rebuild */
```

`sc_cache_fill_devicex()` fills an array whose element layout is exactly
`devicex_dxil_cache_entry` (`uint64 hash; const void* replacement; size_t
replacement_size; const char* label; uint32 flags; uint32 reserved`), so the
host can call `devicex_proxy_set_dxil_cache(proxy, rows, n)` with the result.

### `--logical-hlsl` entries are marked

`leonida_hlsl.py --logical-hlsl` output declares a specific descriptor ABI (the
space-7 `%va_map` / `%va_heap` / `%user_data` / `%desc_map` tables plus one
unbounded image/sampler array per space), so a PSO built from it needs a
different root signature than the guest's.  `pso_cache.write_entry(...,
logical_hlsl=True)` sets bit `0x8` (`META_FLAG_LOGICAL_HLSL` /
`SC_META_FLAG_LOGICAL_HLSL`) and `leonida_hlsl.py prepopulate` sets it for every
Tier 2 entry.  `sc_cache_fill_devicex()` surfaces it as
`SC_DEVICEX_FLAG_LOGICAL_HLSL` in `sc_devicex_entry.flags` (the same bit as
`DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL`), and `unpack_meta` / `scan_cache` /
`write_manifest` report it as `logical_hlsl`.

The bit is append-only: an older reader ignores it, the `.meta` layout is still
exactly 96 bytes, and an unflagged entry keeps the strict behaviour.

### NGG shape stubs are opt-in

`ngg_ms.py`'s native NGG fallback emits modules stamped `NGG_SHAPE_V1` with
`gate=ngg-shape-v1` and `semantic_equivalence: false`.  That is a **shape/PSO
stub**, not a semantic translation of the shipped arithmetic.  When
`pso_cache.py build` sees that marker in `translation.json` / `out.hlsl` (or is
given `--shape-stub`), the `.meta` flags word gets bit `0x4`
(`META_FLAG_SHAPE_STUB` / `SC_META_FLAG_SHAPE_STUB`).

A runtime only substitutes such an entry when it opted in:
`sc_cache_open(..., SC_FLAG_ALLOW_SHAPE_STUB)` (or `pso_cache.py report
--allow-shape-stub`).  Otherwise `sc_cache_fill_devicex()` skips it and
`sc_cache_skipped_shape_stubs()` reports how many were skipped, so a host can
never silently run a shape stub.

## Commands

```powershell
# build from a translated shader directory (code.bin + out.cso/out.hlsl)
python tools\shader-translate\pso_cache.py build --cache <dir> `
  --shader-dir <translated-dir> [--replace] [--shape-stub]

# build from an explicit cso + native code span (and the shipped container)
python tools\shader-translate\pso_cache.py build --cache <dir> `
  --cso out.cso --code code.bin --profile ms_6_6 [--container shipped.dxbc]

python tools\shader-translate\pso_cache.py validate --cache <dir> [--strict]
python tools\shader-translate\pso_cache.py lookup   --cache <dir> --sha256 <hex>
python tools\shader-translate\pso_cache.py lookup   --cache <dir> --container shipped.dxbc
python tools\shader-translate\pso_cache.py report   --cache <dir> --requests req.json `
  [--allow-shape-stub]
python tools\shader-translate\pso_cache.py watch    --cache <dir> --seconds 5
python tools\shader-translate\pso_cache.py stats    --cache <dir>
python tools\shader-translate\pso_cache.py layout
```

`report` answers hit / miss / blocking-opcode per request; `watch` prints live
`added` / `changed` / `removed` events (the Python equivalent of the C
refresh path).  A request is a hit only when the file validates **and** carries
no blocking opcode.

## Validation

`validate_dxil()` (and `sc_validate_dxil`) is strict and never guesses:

* `DXBC` magic, version 1.0, declared size == file size, part count 1..64;
* part table bounds, no overlap, no duplicate tag, ASCII tag;
* a `DXIL` part with the 24-byte program header: `DXIL` magic,
  `program_words * 4 == part length`, `bitcode_offset >= 16`,
  `bitcode_size >= 4`, bitcode inside the part;
* bitcode magic `BC\xc0\xde` (LLVM bitcode).  `NOBC` is refused by name
  (`dxil.not_bitcode`): it is a shipped container, not a translated one;
* stage/profile from the DXIL program header: `0 ps, 1 vs, 2 gs, 3 hs, 4 ds,
  5 cs, 13 ms, 14 as` (measured: dxc `ps_6_0` -> `ps`, `cs_6_0` -> `cs`,
  `ms_6_5` -> `ms`);
* blocking opcodes: Xbox-only `xbox.*` intrinsics, and stage-gated
  `dx.op.*` names (`setMeshOutputCounts`/`emitIndices` outside a mesh
  container, `dispatchMesh` outside an amplification container).

DXIL names are **not byte-searchable**: they live in the LLVM module
`VALUE_SYMTAB` (block 14) as bit-packed `VST_ENTRY`/`FNENTRY` records.  Both
implementations therefore carry a minimal LLVM bitstream walker (the same
public format `devicex-proxy` uses for its `xbox.*` scan).  On the real dxc
`ms_6_5` container this finds `dx.op.setMeshOutputCounts`,
`dx.op.emitIndices`, `dx.op.storeVertexOutput.f32` and
`dx.op.threadIdInGroup.i32`; a plain byte scan finds none.

### The offset-4 field is not a verifiable checksum

The DXBC header carries 16 bytes at offset 4 that the format documentation
describes as the container MD5.  **Measured: it is not** `MD5(container with
bytes 4..20 zeroed)` on any of the four containers checked - dxc `ms_6_5`,
`ps_6_0`, `cs_6_0` and the shipped `PS_Clear` container all differ.  The cache
therefore **records** `checksum_ok` but never gates validity on it; gating on
it would reject every real container.  The `--checksum` flag asks for the
comparison to be recorded.

## Hot-swap semantics

* `sc_cache_refresh()` re-lists the directory and compares each file's
  `mtime` (100 ns FILETIME) and size.  Unchanged files keep their loaded
  buffer; changed files are re-read and re-validated; removed files are freed.
* Lookups return `NULL` for a missing file, an invalid container, **or a shape
  stub when `SC_FLAG_ALLOW_SHAPE_STUB` is not set**; the entry stays in the
  audit list with its reason (`sc_entry_status` -> `hit` / `invalid`).
* `sc_cache_fill_devicex()` only returns valid entries that carry a container
  hash.
* Threading: refresh mutates the cache and must not race a lookup; lookups are
  read-only over the most recent refresh.

## Tests

| file | controls | what it proves |
| --- | ---: | --- |
| `test_pso_cache.py` | 25 | container rules (magic/truncate/NOBC/duplicate), checksum report-only, xbox/stage-gated blocking, meta round-trip, build/validate/lookup/report/watch, real dxc ms/ps validation, NGG shape-stub marking + report gate, C-loader agreement |
| `test_shader_cache.cpp` | 41 | C validator (same rules), checksum report-only, blocking scan, hot add/change/remove, container-hash lookup, devicex entry bridge, shape-stub skip/allow (lookup + fill) |

`test_pso_cache.py` compiles `shader_cache.c` with `g++` when available and
runs the C probe against the same cache directory as the Python validator; on a
real dxc `ms_6_5` container both report `stage=13 profile=6.5 blocking=0`.

## Not claimed

* A cache hit is a validated container, not a translation claim and not a PSO.
* `pso_cache.py` creates no PSO and caches no pipeline blob.
* The cache does not establish that the DXIL body is semantically equivalent
  to the shipped program; that is the producing tool's claim.
* The `.meta` container hash identifies the shipped container the entry was
  built for; it is not a signature or an anti-tamper check.
