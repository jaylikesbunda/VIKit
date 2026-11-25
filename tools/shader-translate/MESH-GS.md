# Mesh / geometry stage-parity foundation

`mesh_gs.py` measures the shipped `ms_6_6` (mesh) and `gs_6_6` (geometry)
containers and emits `extract/shader-translate/mesh-gs-report.json` (schema
`vice.mesh-gs-stage-parity/1`) plus a human summary (`mesh-gs-report.md`).
The report keeps five **separate** gates; a pass in one never upgrades another.

This is a decode/inventory and admission report. It is **not** a translation,
DXIL validation, GPU-output comparison or PSO claim.

## Commands

```powershell
# Measured from the archive (LLVM gfx1013 disassembly for decode/wave64 evidence)
python tools\shader-translate\mesh_gs.py `
  --archive .\package\shaders.rpf `
  --out extract\shader-translate\mesh-gs-report.json `
  --emit-skeletons extract\shader-translate\mesh-gs-skeletons

# Artifacts only (stage-census.json + shader-decode stage-census.json)
python tools\shader-translate\mesh_gs.py --out <new-local-report.json>

# Tests (synthetic fixtures; no archive needed)
python tools\shader-translate\test_mesh_gs.py
```

Without `--archive`, wave64 markers are reported as unmeasured and
`stage_metadata` is `partial`; the tool never guesses them from a stage name.

## Inventory (measured)

| | geometry (`gs_6_6`) | mesh (`ms_6_6`) |
| --- | ---: | ---: |
| native programs | 195 | 9,282 |
| unique code spans | 4 | 4,756 |
| containers parsed | 195 | 9,282 |
| program kind | `xdat_nobc` | `xdat_nobc` |
| DXBC parts | SFI0, ISG1, OSG1, PSV0, HASH, DXIL, PRIV | same |
| PSV0 stride / rows | 24 / 2 per container | 24 / 5–17 per container |
| ISG1 elements | 385 (1–2 per program) | **0** (no input assembler) |
| OSG1 elements | 970 (4–5 per program) | 74,393 (1–17 per program) |
| OSG1 streams | all `0` | all `0` |
| SV_Position present | 195 / 195 | 9,282 / 9,282 |
| code bytes | 812–860 | 832–45,216 |
| FSSM bytes | 4,147–4,367 | 3,062–54,328 |
| XDAT descriptors | 3 | 3 |
| XDAT fingerprints | 195 | 3,975 |
| LLVM-decoded unique spans | 4 | 4,756 |
| native instructions | 566 | 6,091,068 (8,998 trailing) |
| wave64-marked unique | 4 | 4,756 |
| thread group | none (graphics PSV0) | none (graphics PSV0) |

Wave64 markers (measured from the native code, split by evidence strength):

- geometry: exec-qualified `s_bfm_b64` 4 programs; unconditional
  `v_mbcnt_hi_u32_b32` 4.
- mesh: unconditional `v_mbcnt_hi_u32_b32` 4,756 (every program);
  exec-qualified `s_mov_b64` 98,714 occurrences, `s_and_b64` 18,420,
  `s_xor_b64` 2,117. vcc-qualified 64-bit ops (`s_and_b64` 18,248,
  `s_or_b64` 6,977, `s_and_saveexec_b64` 2,109, `s_xor_b64` 1,064) are reported
  separately because `vcc` also exists in wave32.

No `[WaveSize]` attribute is carried: the container has no DXIL bitcode
(`xdat_nobc`), so the declared wave size is not established.

Payload / span structure: every row is an XDAT wrapper around one XBCH zlib
stream (3 descriptors: fingerprint + program + final record), and the native
code span runs from the first instruction to the first `s_endpgm`. Trailing
bytes (a second function or data) are excluded from the entry span and counted
separately (8,998 instructions across the mesh set; 0 for geometry).

First translator-decoder refusal per stage (the subset decoder used by
`translate.py`):

- geometry: `SOP2 op 0x25` (all 4 unique; LLVM prints `s_bfm_b64 exec, s0, 0`).
- mesh: `VOP1 op 0x35` 3,171; `SOPP op 0x10` 493; `VOP3 op 0x364` 292;
  `SOP1 op 0x1d` 234; `VOP1 op 0x36` 178; `VOP3P op 0x21` 144; `MIMG op 0x27`
  96; and a long tail. Every unique mesh program is refused.

## The five gates

| gate | geometry | mesh | meaning |
| --- | --- | --- | --- |
| `container_decode` | pass | pass | XDAT wrapper, XBCH span, FSSM header/code region and DXBC part table parse for every native program; independent LLVM decode agrees on every unique entry span |
| `stage_metadata` | pass | pass | PSV0 binding table, ISG1/OSG1 elements/streams, payload/span structure decode, and wave64 markers are measured |
| `translator_admission` | refused | refused | `translate.py` is compute-only and its decoder refuses the first unmodelled opcode; strict admission is false (0 programs) |
| `module_validation` | blocked | blocked | no admitted translation, so there is no HLSL module for `translate.py verify` (`strict-v1`) to accept |
| `pso_path` | blocked | blocked | a D3D12 PSO cannot be described from the container facts alone |

`pass` means the measured evidence covers every native program. `partial`
means some evidence is missing (for example wave64 markers in artifacts-only
mode). `refused`/`blocked` are not failures of the container; they are the
honest state of the next gate.

## Skeleton policy

`--emit-skeletons` writes a labelled `#error` file only when the container and
metadata gates pass **and** the program's native code is decoded by a measured
decoder. The file:

- starts with `// MESH STAGE SKELETON - NOT A TRANSLATION` or
  `// GEOMETRY STAGE SKELETON - NOT A TRANSLATION`,
- records every gate result and the per-program translator refusal,
- lists the shipped instructions as comments for audit only,
- ends with `#error ... this file is not a translation and cannot run`.

It deliberately contains **no** `[numthreads]`, `[outputtopology]`,
`[maxvertexcount]`, `[WaveSize]` or `void main`, because none of those facts are
in the container. A skeleton can therefore never compile into a shader or be
mistaken for a translation.

Measured run: 4 geometry + 8 mesh skeletons (bounded by `--skeleton-limit`,
default 8 per stage); 0 refusals because every sampled program passed the
container/metadata gates and decoded.

## Exact next blockers

### Real mesh PSO (`ms_6_6`)

1. **Amplification / payload shape.** No amplification-stage container exists
   (no `as_*` profile; DXIL stage 14 is absent) and no payload signature part is
   present. A D3D12 mesh PSO needs an optional amplification module and a
   declared payload size; neither is established.
2. **No IA.** ISG1 has 0 elements for all 4,756 unique mesh programs. A mesh PSO
   uses no input layout, but the `DispatchMesh` launch shape and the
   `numthreads` attribute are not in the `xdat_nobc` container.
3. **Output topology.** OSG1 carries the output signature elements, but not the
   `outputtopology` (triangle/line/point), the max vertex/primitive counts, or
   the per-primitive vertex count. These are DXIL metadata and are absent by
   construction.
4. **RDNA2 lowering.** All 4,756 unique programs contain exactly one
   `s_sendmsg sendmsg(MSG_GS_ALLOC_REQ)`, then `exp prim`/`exp pos0`/
   `exp param0..17`, then `s_endpgm`. This is the RDNA2 NGG path, not the
   RDNA3-style mesh export (`s_sendmsg MSG_MESH`); HLSL mesh semantics for this
   lowering are unproven.
5. **Wave size.** Wave64 markers are measured, but no declared wave size is
   carried.
6. **Root signature.** PSV0 has 24-byte bindings and decodes (types 1–6, kinds
   1–14), but the mesh root-signature/descriptor-table ABI is unresolved; no
   shipped root-signature record is present.
7. **Pairing.** 3,975 XDAT fingerprints contain the mesh stage: 3,471 also
   contain a pixel shader, 38 also contain a vertex shader, 504 are mesh-only,
   and 0 contain an amplification shader.

### Real geometry PSO (`gs_6_6`)

1. **Stream-out.** All 4 unique programs use `s_sendmsg MSG_GS GS_OP_EMIT`
   (12 total), `GS_OP_CUT` (4) and `MSG_GS_DONE` (4), and contain **no** `exp`.
   They are stream-output geometry programs. A D3D12 GS PSO needs a
   stream-output declaration (`SODecl`), the rasterized-stream choice and the
   emitted signature; none are in the container.
2. **Output topology.** No `outputtopology` or `maxvertexcount` is carried; the
   single `GS_OP_CUT` per program is not proof of the declared topology.
3. **Input topology.** ISG1 declares the input elements but not the input
   primitive topology (point/line/triangle/adjacency).
4. **No rasterized exports.** No `exp pos`/`param` appears in any geometry
   program, so the rasterized GS path is not exercised by shipped evidence.
5. **Pairing.** Every geometry fingerprint also contains a vertex and a pixel
   shader (195/195), so the shipped pipeline is VS+GS+PS; the VS-output to
   GS-input shape is not validated.
6. **Lowering.** `GS_OP_EMIT/CUT/DONE` are hardware `sendmsg` primitives; no
   HLSL stream-output lowering is implemented.

## Update: native NGG shape fallback and a real mesh PSO

The blockers above describe the container-only state.  The native fallback now
lowers the *shape* of the canonical NGG tail and proves a real D3D12 mesh PSO:

- `ngg_ms.py` decodes `m0 = (prims << 12) | verts` (4,756/4,756 unique mesh
  programs), the single non-marker `exp prim` word (4,756/4,756) and the
  `exp pos0`/`paramN` exports, and emits `SetMeshOutputCounts` + `out indices`
  + `out vertices` with a 2x32 groupshared Wave64-on-32 emulation.  Runtime
  PSO metadata supplies `numthreads`, topology, max counts and the per-dispatch
  vertex/primitive counts.
- `mesh_gs_lower.py --ngg-fallback` measures 1,682/4,756 shape-lowered and
  DXC-validated modules; 3,074 stay refused by exact name (16-bit output
  elements; OSG1 export-register assignment not established).
- `mesh_pso_check.py` creates a real mesh PSO from a shape-lowered `ms_6_6`
  and the strict `PS_Clear` `ps_6_6` on the RTX 3060 and WARP with zero Debug
  Layer errors, plus three failing negative controls.
- The arithmetic payload is **not** translated; the modules carry
  `NGG_SHAPE_V1` / `semantic_equivalence=false`.  Details and exact counts are
  in `NGG-MS.md`.

## Files

- `tools/shader-translate/mesh_gs.py` — inventory, five gates, blockers,
  labelled-skeleton/refusal path, CLI.
- `tools/shader-translate/test_mesh_gs.py` — 23 synthetic controls (stage
  selection, wave64 metadata, signature streams, missing payload, unsupported
  mesh opcode, gate separation, skeleton labelling, blockers, artifact mode).
- `extract/shader-translate/mesh-gs-report.json` — machine-readable report.
- `extract/shader-translate/mesh-gs-report.md` — generated summary.
- `extract/shader-translate/mesh-gs-skeletons/` — 12 labelled `#error`
  skeletons (local output).

## Not claimed

- No mesh or geometry program is translated.
- No DXIL module is produced or validated.
- No GPU output is compared.
- No PSO is created or cached.
- The skeleton files are labelled `#error` placeholders, not shaders.
- The counts describe this archive (`package/shaders.rpf`)
  and this toolchain (LLVM 17 gfx1013 disassembler).
