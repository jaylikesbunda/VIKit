# NGG / Wave64 backend evaluation (license gate + measured chain)

Two candidate backends were evaluated for translating the shipped RDNA2 NGG
(`ms_6_6`) programs.  The rule is the repository rule: **only a backend whose
license is compatible with this GPL-3.0 repository may be used, with full
attribution**, and a fact is not a licence to copy code.

| backend | licence (verified) | compatible with GPL-3.0 | used |
| --- | --- | --- | --- |
| `ItsNotRexed/external-translator` | GPL-3.0-or-later | **yes** | yes, as a separate process |
| `ivall/xcl` | GPL-2.0-only | **no** | **no code used** |

## external-translator

* Vendored clone: `third_party/external-translator-gpl/`, commit
  `56f023a10a726da20702d4e121656ceda2391d93` (unmodified shallow clone).
* `LICENSE` is the GPL-3.0 text; `README.md` line 137 states
  "GPLv3 (or any later version)".  The `or later` grant is a repository
  statement, not inferred from the licence appendix.
* Its `tools/rdna2spirv.py` is an RDNA2 (gfx10) -> SPIR-V translator with a
  **mesh stage**: `s_sendmsg(MSG_GS_ALLOC_REQ)` becomes the mesh counts and
  `exp prim`/`pos`/`param` become `PrimitiveTriangleIndicesEXT` / `Position` /
  per-param outputs, with `SPV_EXT_mesh_shader`.
* Usage here is a separate process (`python tools/rdna2spirv.py <dir> --out
  <dir>`); nothing from it is linked into this tool.  Any adapted code would
  have to stay GPL-3.0 with the original notice.

## xcl

* `LICENSE` is the **GPL-2.0** text (`Version 2, June 1991`), reported as
  GPL-2.0-only by the project's own metadata.
* GPL-2.0-only cannot be combined into a GPL-3.0-or-later work.  external-translator's own
  `docs/related_projects.md` states exactly this rule for GPLv2-only code.
* Consequence: the "direct RDNA2 -> HLSL -> DXIL if xcl is compatible" branch
  is **not available**.  No xcl source, table or generated file is used.

## Measured chain (3 real `ms_6_6` containers)

`spirv_probe.py` disassembles the shipped code with LLVM gfx1013, writes the
listing in the layout external-translator expects (`<root>/s/ms_<sha8>.s` plus the
`<root>/ms_<sha8>.dxbc` container for its PSV0 read), runs the translator,
`spirv-val`, `spirv-cross --hlsl --shader-model 65` and `dxc`.

| container | code sha256 | insts | SPIR-V | spirv-val | memory model | HLSL | DXIL |
| --- | --- | ---: | --- | --- | --- | --- | --- |
| `MSNC_VS_Cable_268cf7a5` (0x38798) | `233d4f23…` | 511 | yes, 151,496 B | pass | `PhysicalStorageBuffer64` | **no** | no |
| `MSNC_VS_Cable_LocalShadow_bfd6df04` (0x4668d) | `03fbb83c…` | 274 | yes, 75,020 B | pass | `PhysicalStorageBuffer64` | **no** | no |
| `MSNC_VS_Cable_Cascade_869aac04` (0x43a6c) | `8b1181e6…` | 325 | yes, 98,516 B | pass | `PhysicalStorageBuffer64` | **no** | no |

Totals: **3/3 translated to SPIR-V, 3/3 pass `spirv-val`, 0/3 HLSL, 0/3 DXIL.**

### Exact blocker

SPIRV-Cross's HLSL backend refuses the addressing model the RDNA2 translator
must emit:

```
SPIRV-Cross threw an exception: Only Logical addressing model can be used with HLSL.
```

The module declares `OpCapability PhysicalStorageBufferAddresses`,
`OpExtension "SPV_KHR_physical_storage_buffer"` and
`OpMemoryModel PhysicalStorageBuffer64 GLSL450` (RDNA2 buffer descriptors are
physical addresses).  HLSL has no physical-pointer model, so this is a
fundamental mismatch, not a shader-model flag: `--shader-model 60` and `65`
both fail identically, while `--reflect` succeeds (the SPIR-V itself is
well-formed).  There is no compatible direct RDNA2 -> HLSL backend (xcl is
GPL-2.0-only), so this chain cannot be completed here.

The native NGG shape fallback (`ngg_ms.py`, `NGG-MS.md`) covers the mesh PSO
path instead, and `mesh_pso_check.py` proves a real D3D12 mesh PSO from a
translated `ms_6_6` + `ps_6_6` pair.

## Reproduce

```powershell
# one-time local toolchain (not vendored in the repository)
git clone --depth 1 https://github.com/KhronosGroup/SPIRV-Cross.git  src-cross
git clone --depth 1 https://github.com/KhronosGroup/SPIRV-Tools.git  src-tools
git clone --depth 1 https://github.com/KhronosGroup/SPIRV-Headers.git src-headers
cmake -S src-cross -B build-cross -DCMAKE_BUILD_TYPE=Release -G "MinGW Makefiles"
cmake --build build-cross -j 8
cmake -S src-tools -B build-tools -DCMAKE_BUILD_TYPE=Release `
  -DSPIRV-Headers_SOURCE_DIR=<abs>/src-headers -DSPIRV_SKIP_TESTS=ON `
  -G "MinGW Makefiles"
cmake --build build-tools --target spirv-as spirv-val spirv-dis -j 8

python tools\shader-translate\spirv_probe.py `
  --spirv-cross <abs>\build-cross\spirv-cross.exe `
  --spirv-tools <abs>\build-tools\tools `
  --out <new-local-dir>
python tools\shader-translate\spirv_probe.py --licenses
python -m pytest tools\shader-translate\test_spirv_probe.py -q
```

`spirv_probe.py --licenses` prints the verified licence table (local LICENSE
detection plus the compatibility verdict) and is what
`test_spirv_probe.py` asserts.

## Not claimed

* external-translator is not a drop-in HLSL backend for this corpus; only its SPIR-V output
  was exercised.
* The SPIR-V modules were validated, not executed, and not compared with the
  native program's output.
* No xcl code, data or generated file is present.
* The licence table records what the local LICENSE texts say plus the
  repository statements; it is not legal advice.
