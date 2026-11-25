# Native NGG fallback: the canonical mesh shape, a real mesh PSO

`ngg_ms.py` lowers the part of a shipped RDNA2 NGG (`ms_6_6`) program that the
container and the instruction stream **prove**, and refuses the rest by name.
`mesh_gs_lower.py --ngg-fallback` emits the module; `mesh_pso_check.py` proves
a real D3D12 mesh PSO from a translated `ms_6_6` + `ps_6_6` pair.

This is a **shape** lowering, not a semantic translation of the native
arithmetic.  Every module carries `NGG_SHAPE_V1`, `gate=ngg-shape-v1` and
`semantic_equivalence=false`.

## The canonical shape (measured on all 4,756 unique programs)

Every unique `ms_6_6` program ends with the same tail:

```asm
s_lshl_b32 sP, sP, 12          ; primitive count << 12
s_or_b32   sC, sP, sV          ; m0 = (prims << 12) | verts
s_mov_b32  m0, sC
s_sendmsg  sendmsg(MSG_GS_ALLOC_REQ)
exp pos0   ...                 ; per-lane vertex position (or a null export)
exp paramN ...                 ; per-lane vertex attributes, param slot N
exp prim   vW                  ; per-lane primitive word, 10-bit indices
s_endpgm
```

| fact | measured |
| --- | ---: |
| unique `ms_6_6` programs | 4,756 |
| canonical `m0 = (prims << 12) \| verts` decoded | **4,756 / 4,756** |
| exactly one non-marker `exp prim` word | **4,756 / 4,756** |
| enabled `exp pos0` (SV_Position) present | **4,756 / 4,756** |
| `exp prim` word constant-foldable | 0 / 4,756 |

The null-position export (`exp pos0 off, off, off, off done`) and the
`0x80000000` NGG "no primitive" marker are recognised and dropped, not
mistaken for real data.

## What the fallback emits

* `SetMeshOutputCounts(verts, prims)` from the decoded m0 composition.  The two
  counts are **runtime metadata** (`vertex_count` / `primitive_count` in the
  declaration record, next to `numthreads`, `output_topology`, `max_vertices`
  and `max_primitives`), because the native values are loaded from a draw-args
  buffer (`s_buffer_load_dwordx2` -> `s26`/`s8`) that the translator does not
  lower.  The call is unconditional so it dominates every output store (DXIL
  validation requires that; a `lane == 0` guard is rejected with
  `Non-Dominating SetMeshOutputCounts call`).
* `out indices uint3[]` from the decoded `exp prim` word: 10-bit fields at bits
  0..9 / 10..19 / 20..29 (`uint2` / `uint1` for line / point topology).
* `out vertices` from `exp pos0` and `exp paramN`.  The mapping is the
  **order of first appearance of the non-position OSG1 registers**: the k-th
  distinct register is `param k`.  That is what both measured shapes require -
  position-first (`SV_Position` reg 0, `TEXCOORD0` reg 1 -> `param0`) and
  position-last (9 `TEXCOORD` regs 0..7, `SV_Position` reg 8 -> `param0..7`,
  with `TEXCOORD1` mask 0x3 and `TEXCOORD5` mask 0xC sharing register 1 and
  taking components 0..1 / 2..3 of `param1`).
* a **2x32 Wave64-on-32 emulation prelude**: the D3D12 group is 64 threads
  (one NGG wave) split into two 32-lane halves.  `ngg_ballot64()` builds a real
  64-bit lane mask from two groupshared 32-bit ballots (`InterlockedOr`), the
  exported components are staged through `groupshared uint
  g_ngg_stage[64][4*elements]` with a `GroupMemoryBarrierWithGroupSync()`
  between the halves, and the lane id is the wave64 lane (`ngg_mbcnt`, i.e.
  `v_mbcnt_lo + v_mbcnt_hi`).  No wave intrinsic is used, so a wave32 target is
  correct.
* constant-folded export values where the linear instruction stream proves
  them (`s_mov`/`s_lshl`/`s_or`/`s_bfe`/`v_mov`/`v_bfrev`/`v_and`/`v_or3`/...),
  and `0` with an `UNRESOLVED` comment otherwise.  The fold snapshots the VGPR
  file at each `exp`, so a register reused later (measured: `v22` is
  `0x80000000` at `exp prim`, then overwritten by `v_bfe_u32`) keeps its export
  value.

## Measured coverage

```powershell
python tools\shader-translate\mesh_gs_lower.py --ngg-fallback `
  --declarations extract\shader-translate\ngg-run\declarations.json `
  --dxc <dxc.exe> `
  --out extract\shader-translate\ngg-run\mesh-gs-lowering-ngg.json
```

| | unique `ms_6_6` |
| --- | ---: |
| decoded | 4,756 |
| canonical m0 | 4,756 |
| **shape-lowered** | **1,682** (35.4 %) |
| **DXC-validated (`ms_6_5`)** | **1,682** |
| refused, by name | 3,074 |
| export payload components | 38,630 |
| constant-folded components | 2,596 (6.7 %) |

Refusals (a program can carry several; counted per program):

| code | programs | exact reason |
| --- | ---: | --- |
| `ms.ngg_component_type` | 3,074 | an OSG1 element is 16-bit (`component_type 6`, 15,800 elements); the shape body would have to reinterpret each 32-bit export register as packed halves |
| `ms.ngg_export_register_unmapped` | 3,002 | the OSG1 declares more non-position registers than the program exports (`exp param0..N`), so the `paramN -> element` assignment is not established by the container |

Those two are the remaining blockers for the other 3,074 programs.  They are
not container decode failures: the m0 shape, the prim word and the position
export are present in every program.

## Real mesh PSO proof

```powershell
python tools\shader-translate\mesh_pso_check.py --build --out <new-local-dir>
```

| item | value |
| --- | --- |
| mesh stage | `MSNC_VS_Cable_LocalShadow_bfd6df04_Wrapped` @ `0x4668d`, code sha `03fbb83c…`, 274 insts, OSG1 `SV_Position` + `TEXCOORD0` |
| mesh lowering | `ngg-shape-v1`, 4/8 payload components constant-folded, `ms_6_5` DXC exit 0 |
| pixel stage | `PS_Clear_6e5520d1_Wrapped` @ `0x5176e02`, code sha `be97449f…`, strict-v1 translation (provenance re-checked against the archive), `ps_6_0` DXC exit 0 |
| root signature | one root CBV `b21 space1` (the PS reads it) **plus** the logical-HLSL descriptor tables (SRV/UAV/CBV for spaces 0..18, sampler space 0) that `d3d12_mesh.exe` adds by default; `--no-logical-tables` restores the CBV-only signature |
| mesh output signature | taken from the MS container's OSG1 part (96 bytes); D3D12 has no `MESH_OUTPUT_SIGNATURE` PSO subobject |
| RTX 3060 | PSO created, `DispatchMesh(1,1,1)` executed, Debug Layer active, **0 errors / 0 warnings** |
| WARP | PSO created, `DispatchMesh(1,1,1)` executed, Debug Layer active, **0 errors / 0 warnings** |

Negative controls (each must fail, and does, with `E_INVALIDARG`):

| control | result |
| --- | --- |
| MS container truncated by 96 bytes | PSO failed |
| PS input declares `TEXCOORD1` that the MS does not export | PSO failed |
| `cs_6_0` bytecode in the MS slot | PSO failed |

## Tests

`test_ngg_ms.py` - 24 controls (plus 5 driver controls in
`test_mesh_pso_check.py`, which replace the runner with a stub): m0 composition (canonical, wrong shift,
immediate, missing alloc), the constant folder (scalar/vector, `s_bfe`,
invalidation, export snapshot), the register-order mapping (position-first,
position-last, shared register masks), the null prim marker, every refusal
code, the labelled module body, and a bounded archive check that the first
unique shipped program lowers and DXC-validates.

## Not claimed

* The module is a **shape** lowering: the per-lane arithmetic payload is not
  translated and 93.3 % of the measured export components are written as 0.
* The counts are runtime metadata, not decoded from the native draw-args read.
* `[numthreads(64,1,1)]` is the 2x32 emulation's own shape; the original
  thread-group shape is not carried by the container.
* The PSO proof is PSO creation plus one dispatch, not a draw, a readback or a
  rendered image, and not a claim about the shipped pipeline's output.
* The PS used in the proof is the strict `PS_Clear` translation; its HLSL input
  struct declares `TEXCOORD0` (the raster pair's VS output) while the shipped
  PS ISG1 carries only `SV_Position`.  The DXIL input signature is what the PSO
  matched.
