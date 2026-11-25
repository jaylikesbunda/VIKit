# shader-translate

Differential test bed for translating shipped RDNA2/gfx1013 (wave32) shader
code to HLSL/DXIL on Windows:

- `rdna2.py`: subset decoder, per-lane interpreter, wave32 interpreter
  (`WaveInterpreter`: EXEC/VCC, predicated writes, ballot semantics).  Fourth
  pass adds SDWA (VOP1/VOP2/VOPC sub-dword addressing), inline constant 248,
  VOP3P `v_fma_mix_f32`, the VOPC i16/u16 compare set and scalar bit ops; the
  fifth adds 2D `image_sample_l`/`image_sample_lz` plus the S# decode and the
  point/bilinear CPU sampling oracle; the sixth adds `ds_swizzle_b32`
  (BITMASK_PERM/SWAP/REVERSE/BROADCAST/QUAD_PERM), MTBUF typed buffers
  (GFX10 unified format at instruction bits [25:19]), `image_gather4_lz`
  (four fetches at mip 0 with declared edge clamp), a16 packed coordinates,
  d16 packing, and uint/sint/float image views.  The seventh pass adds the
  largest pixel-shader decoder families: `VINTRP` (OP 0..2, ATTR[15:10] /
  CHAN[9:8] / VSRC[7:0]), the VOP3 16-bit interpolators
  `v_interp_p1ll_f16`/`v_interp_p1lv_f16`/`v_interp_p2_f16` (the src0 field is
  ATTR/CHAN/HIGH, not a register), `v_mac_f32_e64`, `v_bcnt_u32_b32`,
  `v_cvt_f32_i32_e64`, `v_exp_f32_e64`, `v_trunc_f32_e64`, the VOP3
  `v_cmp_n{ge,gt,le,lt}_f32_e64` / `v_cmpx_{le,gt,ge}_f32_e64` forms,
  `v_fma_mixlo_f16`/`v_fma_mixhi_f16`, `v_cvt_pk_u8_f32`, `v_pack_b32_f16`,
  and the scalar `s_bcnt1_i32_b64`/`s_ff1_i32_b64`/`s_bitset{0,1}_b32`/
  `s_andn2_wrexec_b64`/`s_bfm_b64`.  Each is either executed and lowered
  exactly or refused by name (see `test_ps_decoders.py`).
- `translate.py`: extract (read-only), translate (straight-line and wave
  basic-block paths), reference, compare, sweep and mutate.  Emits
  `_sdwa_merge` and sub-dword source expressions for SDWA, EXEC-guards
  MUBUF/DS accesses, refuses dword buffer offsets whose 4-byte alignment
  cannot be proven (`align_facts`), maps the shipped S# to a PSV0 sampler
  binding and emits `SampleLevel` with `asfloat` coordinates, matches
  multi-resource descriptors to PSV0 by role/class only when the matching is
  unique, and carries the gather edge-clamp approximation label in the HLSL.
- `run_test.ps1`: 46 shipped compute programs (27 original + 8 SDWA-pass +
  6 sampler/wrap-pass proofs + 5 breadth proofs) plus the C1–C17 controls,
  the VS+PS raster pair, the `raster_gate.py` driver gate and the synthetic
  feature controls, writing
  `extract\shader-translate\results.json` and `run.log`. It verifies the
  strict gate before every `dxc` call.
- `stage_census.py`: all-stage decode/inventory (`stage-census.json`): native
  program counts, first decoder refusal per stage, PSV0/ISG1/OSG1 metadata,
  thread groups and wave64 markers.  Inventory only; not a translation claim.
- `gfx10_formats.py`: independent GFX10 format facts (Mesa MIT enum) and
  element decode/encode used by MTBUF and typed images.
- `ds_swizzle_selftest.py`, `mtbuf_selftest.py`, `image_selftest.py`,
  `image_d16_selftest.py`: synthetic unit controls (explicitly not shipped
  programs).
- `sdwa_selftest.py`: synthetic SDWA unit control (selects, sext, dst merge,
  f16 placement); explicitly not a shipped program and never counted as one.
- `crosscheck_llvm.py`: compares decoder text with LLVM 17 (the first-pass
  sample, falling back to the full gfx1013 corpus).
- `corpus_llvm.py`: builds `cs-corpus-gfx1013.jsonl` (`--cpu`).
- `coverage.py`: reachable-mnemonic coverage and the cost curve.
- `batch_translate.py`: full translator census over all shipped compute
  programs. Reports strict (real HLSL) separately from placeholder
  (`LENIENT UNVERIFIED`) skeletons; the latter are not translations.
- `tier_summary.py`: reads one or more `census-*.json` documents and reports
  strict, experimental, permissive and permissive-validated admissions as
  separate counts.
- `blocker_census.py`: whole-program blocker census; `census-strict.json` and
  `census-experimental.json` now also carry per-record `gate`/`permissive`
  markers and top-level `permissive_admissions`,
  `permissive_total_decodable`, `permissive_validated`,
  `permissive_validation_failed` and `gate_counts`. `--validate-permissive`
  emits and validates each permissive-only stub. `--compare-baseline` fails
  if strict admissions decrease against a previous census.
- `target_rank.py`: ranks the next translation targets by first refusal and
  instruction count, with FP-mode/rcp/LDS/MUBUF flags.
- `census.py`: writes `extract/shader-translate/census.json` and
  `census-after.json` (before/after counts, the per-program SDWA unlock table,
  blocker counts, raster pair).
- `fp_selftest.py`: synthetic FP-mode (FTZ/preserve) unit control; explicitly
  not a shipped program.
- `strict_check` is `translate.py verify`; `d3d12_run` refuses shaders without
  a `strict-v1` proof (exit 14).
- `raster.py`: minimal shipped VS+PS translator (`VS_Clear`/`PS_Clear`),
  including a coverage-aware CPU raster reference.  The `reference` command
  runs the shipped VS per vertex, derives pixel coverage from the exported
  clip positions, runs the shipped PS once per covered texel (the modelled PS
  reads only its CBV, so shading is uniform), fills uncovered texels with
  `--color`, and reports `coverage N/M` plus an optional `--receipt`.  A
  degenerate export such as `pos0 = (0,0,0,0)` covers zero texels.  `--cbv-color`
  seeds the PS constant buffer separately from the clear colour, so a covered
  texel and a cleared texel are distinguishable in the readback.  The VS path
  now accepts `s_load_dwordx4` (a V# descriptor fetch, elided) followed by
  `s_buffer_load_dwordx4` (the actual CBV read), the same two-step shape the
  shipped PS uses; a CBV load with no PSV0 CBV binding, an unaligned offset,
  or a load wider than one `uint4` is a named refusal.
- `d3d12_raster.cpp`: headless D3D12 graphics runner for the raster pair.
  Clears the target to `--color` before the draw, seeds the CBV from
  `--cbv-color` (default `--color`), and accepts `--cbv R S` (pixel visibility)
  and `--vs-cbv R S` (vertex visibility) descriptor tables.  Exit codes:
  12 PSO creation, 13 resource/command/readback, 14 proof refusal.
- `raster_gate.py`: driver gate for the admitted XDAT VS/PS pairs.  Per device
  it records PSO creation, draw + readback, the reference coverage count, GPU
  vs reference byte equality, and readback texels differing from the clear
  colour.  It also runs a positive control (the proven pair, 4096/4096 covered
  texels) and negative controls (truncated CSO -> PSO failure, placeholder
  proof -> refusal before device work, mutated PS, group-3 vs group-0).  This
  is a PSO/draw/readback gate, not a textured frame, and the four admitted
  pairs cover zero texels.
- `test_raster_vs_smem.py`: authored RDNA2 controls for the VS `s_load_dwordx4`
  / `s_buffer_load_dwordx4` rules and for the reference fill rule.  Synthetic
  bytes, never counted as a shipped program.
- `graphics_pipelines.py`: XDAT-fingerprint VS+PS pipeline table.
- `d3d12_run.cpp`: headless D3D12 compute runner (RTX or `--warp`), now with
  `--proof`, `--bufuav`, `--bufsrv`, `--cbv-float`, `--cbv-file` and
  `--sampler REG SPACE FILTER MINLOD MAXLOD BIAS` (real sampler heap/root table).
- `d3d12_logical.cpp`: headless runner for a `--logical-hlsl` compute module
  through the real Space 0..7 binder (`tools/devicex-proxy/src/devicex_logical.cpp`).
  Publishes the descriptor and destination guest VA pages into `%va_map`, writes
  the V# at the descriptor page, seeds the destination page, sets `%user_data`,
  creates the PSO with the binder's unified root signature, dispatches and dumps
  `%va_heap`.
- `logical_parity.py`: differential runner — the strict translation and the
  external-translator `--logical-hlsl` + binder translation of the same shipped compute
  program are both executed on the RTX 3060 (and WARP) and their destination
  buffers compared byte for byte (5/5 strict-v1 buffer proofs identical; see
  `external-translator-HLSL.md`).
- `rdna2.py`: also FP mode (`s_setreg`/MODE), `v_rcp/v_rsq/v_sqrt`, MUBUF,
  LDS, `s_wqm`, and EXP; multi-wave LDS is refused by the reference.

Results and the exact commands are in
`.\extract\shader-translate\REPORT.md`; current state and next steps are
in `extract\shader-translate\HANDOFF.md`.

## Raster driver gate

```powershell
python tools\shader-translate\raster_gate.py --out <new-local-output> --build
```

`--build` compiles `d3d12_raster.cpp` with `g++ -O2 -std=c++17 ... -ld3d12 -ldxgi
-static`; `--exe` points at an existing binary instead. The gate re-extracts,
re-translates and re-verifies every admitted pair in
`extract\vice-parity\shader-breadth\raster-candidates.json`, compiles both
stages with `dxc`, renders the CPU reference, then creates a graphics PSO,
draws and reads the target back on the RTX 3060 and WARP (`--devices`). It
writes `raster-gate.json` with the per-device PSO/draw/readback result,
coverage count, GPU-vs-reference equality, the clear-colour coverage proxy, a
positive control (the proven `VS_Clear`/`PS_Clear` pair at 4096/4096 texels),
negative controls (truncated CSO -> PSO failure 12, placeholder proof ->
refusal 14, mutated PS, group-3 vs group-0), an authored vertex-visibility CBV
control, and a VS-only admission re-scan.

The gate is a driver gate: PSO creation, draw and readback. The four admitted
pairs share one VS that exports `pos0 = (0,0,0,0)`, so their coverage is zero
and the readback is the clear colour. It is not a textured frame and does not
establish title material linkage. `d3d12_raster.cpp` also builds with MSVC
2022 `cl /O2 /EHsc /std:c++17 ... d3d12.lib dxgi.lib`.

## Driver-only compute preflight

```powershell
python tools\shader-translate\pso_check.py --runner <d3d12_run.exe> --dxc <dxc.exe> --out <new-local-output> <strict-shader-directories>
```

The preflight keeps strict verification, DXC compilation and driver compute
PSO creation separate. It stops before allocating shader resources or
dispatching. Inputs are existing `code.bin`, `out.hlsl`, `translation.json`
and `resources.json`; the runner accepts at most one binding per role. `--warp`
uses a separately compiled compatibility variant where explicit wave32
is requested. Keep compiled bytecode and receipts local. A PSO pass is not
a shader output proof or a pipeline cache hit.

Add `--cache-roundtrip` to require a second compute PSO created with the first
PSO's cached blob on the same device in the same process. This is not a cache
hit, a timing measurement, or a persistent cache.

Use `--cache-cross-process` instead to write a local cache blob in one
process and require successful PSO creation from it in a second. The preflight
uses the same shader and root settings in both launches, records the adapter
key and blob digest, and refuses a missing blob or adapter mismatch without
falling back to uncached creation. This test covers one boot on one adapter;
it does not establish cache portability, driver-upgrade compatibility, or
any speedup. Keep the blobs with local receipts, not in the repository.

`translate.py verify` now also requires `code.bin` next to `out.hlsl` and
`translation.json`: its SHA-256 must match the proof's `code_sha256`, and the
native instructions are re-checked for unverified shared-memory semantics.
Programs using paired LDS ops (`ds_read2*`/`ds_write2*`) or shared-memory
atomics/RMW ops (`ds_add_u32`, `ds_*_rtn_*`, and peers) are refused explicitly
rather than translated with unproven lowering. The unproven `cs_lds_buckets`
case is now refused before compilation. Previously supported single LDS
accesses and `ds_swizzle_b32` are unchanged.

### Experimental sine and cosine

`translate.py translate <shader-dir> --allow-approx-trig` enables the VOP1
`v_sin_f32_e32` and `v_cos_f32_e32` lowering for compute. The lowering takes
turns, reduces to within one eighth of a turn and evaluates a polynomial.
Inputs outside +/-256 turns, infinities, and NaNs produce a quiet NaN as an
explicit host policy, not a claim about console behavior. The e64 and SDWA
forms remain outside this lowering.

If the shader actually uses this lowering, the output is marked
`experimental-trig-v1`. Both `translate.py verify` and `d3d12_run`
require the explicit `--allow-approx-trig` flag to accept that proof.
The strict interpreter, `pso_check.py`, and PSO cache modes do not accept
it. Applying the flag to a shader that does not use the lowering does not
change its strict proof.

On an authored fixture, all 580 RTX 3060 and 84 WARP-compatibility
outputs passed the double-precision oracle or their expected special-value
check. The largest measured absolute error was below `7.2e-8`; this is
not a bound against Xbox hardware or an end-to-end shipped shader proof.
`target_rank.py --allow-approx-trig` keeps experimental HLSL admissions
separate from strict counts. Pass `--out` with a fresh local path for
each comparison run.

## Permissive (UNVERIFIED) tier

`translate.py translate <shader-dir> --permissive` emits a labelled,
structurally valid HLSL module for a program whose native code decodes
end-to-end but whose semantic gate is unproven. It is a separate tier from the
strict translation and from the `LENIENT UNVERIFIED` placeholder:

- the module carries `// VICE_PERMISSIVE_UNVERIFIED_V1`, a
  `PERMISSIVE UNVERIFIED` reason line, a valid `[numthreads(x, y, z)]`, a
  `void main(...)` entry point and a labelled `STUB BODY`. It contains **no
  `#error`**, so `dxc` can parse and validate it as a syntax/ABI shape check;
- resource declarations appear **only where descriptor provenance was
  proven** by `map_resources`; the stub body deliberately does not use them.
  When mapping was not proven the module declares no binding;
- `translation.json` carries `gate: permissive-v1`, `mode: permissive`, the
  refusal reason and `semantic_equivalence: false`; `permissive.json` repeats
  the marker and lists any declared resources;
- no `binding.txt` or `resources.json` is written, so the PSO preflight and
  the runner cannot consume the artifact.

`translate.py validate <shader-dir>` runs `dxc` (explicit `--dxc`, `$DXC`,
`PATH`, then the Windows SDK layout) on a permissive module and writes a
separate `permissive-validation.json` with `validated`, `tool` (`dxc` or
`structural`), `profile` and the exact pass/fail detail. When `dxc` is absent
a lightweight structural validator records its exact reason instead. A
validation pass is **not** a strict admission and does **not** claim semantic
equivalence.

`translate.py verify` refuses the gate/mode/marker, `d3d12_run` refuses any
proof that is not `strict-v1` (and also rejects `PERMISSIVE`), and
`pso_check.py` stops at its strict stage or at the missing resource file.
`blocker_census.py --validate-permissive` emits and validates each
permissive-only stub and reports `permissive_validated` /
`permissive_validation_failed` separately from `strict_admissions`; the exact
`out.hlsl`, `translation.json` and `permissive-validation.json` paths are in
`permissive_validated_files`. `blocker_census.py` counts these programs in
`permissive_admissions` / `permissive_total_decodable`, never in
`strict_admissions`. A program that does not fully decode is not permissively
admitted either.

### All-stage permissive breadth

`permissive_stages.py` is a separate all-stage tier for VS, PS, CS, GS and MS.
It consumes the decoded containers and emits compilable, labelled modules with
stage-appropriate signatures from ISG1/OSG1/PSV0. It reports `decoded` modules
(the native stream decodes end-to-end, instruction listing included) separately
from `container-only` skeletons (the container/signatures parse but the native
stream does not decode; exact refusal and explicit missing-metadata comments).
For GS and MS the container carries no topology, `maxvertexcount`, `numthreads`,
stream-out declaration or amplification payload, so the skeleton uses
conservative `point` / `[maxvertexcount(1)]` / `[numthreads(1, 1, 1)]` /
`[outputtopology("point")]` attributes and marks them UNVERIFIED. Every module
carries `gate: permissive-stage-v1`, `mode: permissive-stage`, the legacy
permissive marker and `strict_admission: false`; `translate.py verify`,
`d3d12_run`, `pso_check.py` and every strict census refuse it, and no
`resources.json`/`binding.txt` is written. Measured on the shipped archive:
26,698 native programs / 15,110 unique code spans, 1,281 decoded permissive
modules and 2,663 container-only representative skeletons (covering 13,829
unique spans), all DXC-validated, `strict_admissions: 0`. Details and exact blockers
are in `PERMISSIVE-STAGES.md` and `permissive-stages-run/PERMISSIVE-STAGES.md`.

## Scalar descriptor provenance

`translate.py` and `blocker_census.py` share one exact 32-bit scalar folder
(`fold_scalar_const`) for SOP1/SOP2/SOPK. It only folds when every source is a
known constant and the result is unambiguous; `s_addc`/`s_subb`/`s_cselect`,
64-bit pair forms and unmodelled forms stay unfurled. This recovers a
descriptor `soffset` that was computed from constants, while a genuinely
dynamic `soffset` is still refused. `s_mov_b32` now also propagates a constant
source and a copied `bufdesc` (V#) provenance in both tiers. Ambiguous
role/class assignment and dynamic descriptor-table offsets remain refusals.

### VOP3 float modifiers

The float VOP3 forms `v_sub_f32_e64`, `v_subrev_f32_e64`,
`v_min_f32_e64`, `v_max_f32_e64`, `v_fmac_f32_e64`, `v_mul_f32_e64`,
`v_mul_legacy_f32_e64`, `v_mad_f32`, `v_mad_legacy_f32` and
`v_cndmask_b32_e64` now apply source `abs`/`neg` and output
`clamp`/`omod` through the same `_fexpr`/`_fout` path as the already
supported forms. `v_cndmask` refuses `opsel`; it is not silently ignored.
The interpreter uses the same modifier rules. This is a shared lowering
change, not a per-program allowance.

### VOP3 scalar and vector forms

The wave32 path accepts `v_log_f32_e64` with source-0 abs/neg,
unmodified `v_cmp_gt_i32_e64` with a single SGPR or `vcc_lo` destination,
and unmodified `v_subrev_nc_u32_e64`. The e64 log uses a mantissa-reduced
polynomial instead of the backend log intrinsic. Authored cases on RTX
3060 and a WARP compatibility build matched the log oracle within one
ULP and the integer operations exactly. This measures host behavior on
the fixture, not RDNA2 hardware accuracy or complete translation of a
shipped shader using the new forms.

## Persistent DXIL cache, NGG fallback, mesh PSO and backend evaluation

Four additions sit on top of the GS/MS inventory:

- `pso_cache.py` and `shader_cache.c`/`shader_cache.h`: a persistent,
  **hot-swappable** SHA-256 DXIL cache (`<sha256>.dxil` + a 96-byte `.meta`
  sidecar keyed by the native code span).  The standalone C loader scans the
  directory, validates every container with the same strict rules (DXBC part
  table, DXIL program header, LLVM bitcode magic, blocking `xbox.*` /
  stage-gated `dx.op.*` opcodes via a real LLVM bitstream walk) and re-reads
  files whose mtime/size changed on `sc_refresh()` - no C rebuild.  A host can
  map a captured container to the replacement through the sidecar's FNV-1a 64
  hash, which is exactly `devicex-proxy`'s `devicex_dxil_cache_entry` key.
  Measured: the DXBC offset-4 field is not `MD5(container with 4..20 zeroed)`
  on any of the four containers checked, so it is reported, never gated.  See
  `SHADER-CACHE.md`; 23 Python + 31 C controls.
- `ngg_ms.py` and `mesh_gs_lower.py --ngg-fallback`: the native fallback for
  the canonical RDNA2 NGG shape - `m0 = (prims << 12) | verts` ->
  `SetMeshOutputCounts`, `exp prim` -> `out indices`, `exp pos0`/`paramN` ->
  `out vertices`, with a 2x32 groupshared Wave64-on-32 emulation and runtime
  PSO metadata for the counts.  Measured on all 4,756 unique `ms_6_6`
  programs: 4,756 canonical m0, 4,756 one real prim word, 1,682 shape-lowered
  and DXC-validated, 3,074 refused by exact name (`ngg_component_type`,
  `ngg_export_register_unmapped`).  See `NGG-MS.md`; 24 + 5 controls.
- `mesh_pso_check.py` + `d3d12_mesh.cpp`: a real D3D12 mesh PSO from a
  translated `ms_6_6` (shape-lowered) and `ps_6_6` (strict `PS_Clear`).  RTX
  3060 and WARP both create the PSO, run `DispatchMesh(1,1,1)` and report zero
  Debug Layer errors/warnings; three negative controls fail.  See `NGG-MS.md`.
- `spirv_probe.py`: backend evaluation with a verified licence gate.
  `ItsNotRexed/external-translator` is GPL-3.0-or-later and its `tools/rdna2spirv.py`
  translates 3/3 real `ms_6_6` containers to SPIR-V (3/3 pass `spirv-val`);
  `ivall/xcl` is **GPL-2.0-only and therefore incompatible** with this
  GPL-3.0 repository, so no xcl code is used.  SPIRV-Cross's HLSL backend
  refuses the translator's `PhysicalStorageBuffer64` memory model
  (`Only Logical addressing model can be used with HLSL`), so the
  SPIR-V -> HLSL -> DXIL chain stops there.  See `BACKENDS.md`; 9 controls.
