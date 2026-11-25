# All-stage permissive (UNVERIFIED) breadth

`permissive_stages.py` is a **new, separate tier** from the strict translator
and from the compute-only `permissive-v1` stub. It consumes the decoded shader
containers and emits a compilable, clearly labelled permissive HLSL module for
every stage: **VS, PS, CS, GS and MS**.

It is not a translation, not a DXIL semantic proof, not a GPU-output
comparison, and not a PSO admission. `strict_admissions` is **zero** by
construction. No external-translator/GPL code, generated data, prose or tables were used or
copied; the only inputs are this repository's own decoder, container parser,
signature parser and the archive named on the command line.

## Commands

```powershell
# Full measured run (15,110 unique code spans, all five stages)
python tools\shader-translate\permissive_stages.py `
  --archive ".\package\shaders.rpf" `
  --programs ".\extract\shader-xdat\programs.tsv" `
  --out-dir ".\extract\shader-translate\permissive-stages-run" `
  --jobs 8

# Bounded smoke run (fresh local output)
python tools\shader-translate\permissive_stages.py `
  --archive ... --programs ... --out-dir <fresh-local> `
  --limit 8 --skeleton-limit 2 --dxc-limit 2

# Tests (synthetic fixtures; no archive needed)
python -m pytest tools\shader-translate\test_permissive_stages.py -q
```

`--jobs` parallelises DXC validations. `--no-validate` records the structural
check only. `--no-emit` measures without writing artifact directories.
`--dxc-limit` bounds DXC compiles per stage (0 = every unique module text).

## Two admission classes, never mixed

| class | rule | what the module contains |
| --- | --- | --- |
| `decoded` | the native instruction stream decodes end-to-end with `rdna2.decode` | stage signatures from ISG1/OSG1/PSV0, a labelled stub body, and the decoded instruction listing as audit comments |
| `container-only` | the container and its signatures parse, but the native stream does **not** decode | the same stage signatures, the exact decoder refusal, explicit missing-metadata comments, and **no** instruction listing |

A container that does not parse at all is refused: no artifact is written.
`container-only` is never counted as `decoded` and is never a translation. The
existing compute permissive tier's "must fully decode" rule is unchanged; this
module reports its own `container-only` class separately.

## Stage facts and conservative attributes

Only container-proven facts become HLSL:

* **VS / PS / GS** input and output parameters come from ISG1 / OSG1. System
  values use their real `SV_*` spelling (`SV_Position`, `SV_VertexID`,
  `SV_Target0`, `SV_Depth`, ...). A user semantic is named from the exact
  32-bit semantic hash the container stores plus its semantic index; the actual
  semantic name string is not in the container and is not guessed.
* **CS** `[numthreads(x, y, z)]` comes from PSV0.
* **GS** input topology, output topology, `maxvertexcount`, stream-out
  declaration and rasterized stream are **not** in the container. The skeleton
  uses `point` / `[maxvertexcount(1)]` / `PointStream` and marks all of them
  `CONSERVATIVE ATTRIBUTE ... UNVERIFIED`.
* **MS** `numthreads`, output topology, max vertex/primitive counts,
  amplification payload and `DispatchMesh` launch shape are **not** in the
  container. The skeleton uses `[numthreads(1, 1, 1)]` /
  `[outputtopology("point")]` / `SetMeshOutputCounts(1, 0)` and marks them
  UNVERIFIED.

A stage system value that HLSL rejects for that stage/direction (for example
`SV_VertexID` in a pixel input) is demoted to a user semantic with a
`SIGNATURE NOTE`; a pixel output cannot use user semantics, so such an element
becomes an `SV_TargetN` with a note. This keeps the stub compilable without
silently claiming the original semantic.

Every module also carries explicit `// MISSING METADATA:` lines for the facts
that are absent by construction (root signature, wave size, draw/launch state,
topology, stream-out, amplification payload).

## Measured run (this archive, 2026-11-23)

Archive: `package/shaders.rpf`
Program table: `extract/shader-xdat/programs.tsv`
DXC: `C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\dxc.exe`

| stage | native | unique | parsed | decoded | permissive decoded (dxc) | container-only spans | signature groups (dxc) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| vertex (`vs_6_6`) | 2,431 | 1,219 | 1,219 | 635 | **635** (635) | 584 | 161 (161) |
| pixel (`ps_6_6`) | 12,101 | 6,572 | 6,572 | 105 | **105** (105) | 6,467 | 1,724 (1,724) |
| compute (`cs_6_6`) | 2,689 | 2,559 | 2,559 | 541 | **541** (541) | 2,018 | 35 (35) |
| geometry (`gs_6_6`) | 195 | 4 | 4 | 0 | **0** (0) | 4 | 2 (2) |
| mesh (`ms_6_6`) | 9,282 | 4,756 | 4,756 | 0 | **0** (0) | 4,756 | 741 (741) |
| **total** | **26,698** | **15,110** | **15,110** | **1,281** | **1,281** (1,281) | **13,829** | **2,663** (2,663) |

All 15,110 containers parsed; there were **0** container errors, **0**
structural failures and **0** DXC failures. Every decoded permissive module
(1,281) and every container-only representative skeleton (2,663, covering
13,829 unique code spans) compiled with DXC at its stage profile.

Permissive artifacts written: **3,944** (1,281 decoded modules + 2,663
container-only representative skeletons). Unique code spans covered: **15,110
of 15,110**. These are artifact/coverage counts, **not** translation counts.
The 26,698 native program instances are not "translated" by this table, and the
2,663 container-only skeletons are not 2,663 translations.

The compute `decoded` count (541) matches the existing whole-corpus
`blocker_census.py` "permissive total decodable" count of 541 for the strict
census. This is a cross-check, not a second claim. That 541 is the decodable
set (56 strict admissions + 485 permissive-only in the existing strict census);
this module emits a permissive artifact for **every** decoded program, so the
decoded permissive set is a superset of the strict admissions for CS. The
permissive artifact never replaces, upgrades or counts as the strict
translation.

### Exact per-stage blockers

Decoder first refusals (unique code spans) and the missing metadata that forces
a conservative skeleton are in the generated
`permissive-stages-run/PERMISSIVE-STAGES.md` and the `per_stage` records of
`permissive-stages.json`. Headline blockers:

* **VS** (584 undecoded): `VOP1 op 0x35` 322, `VOP3P op 0x21` 82,
  `MIMG op 0x27` 41, `VOP3 op 0x364` 39, then a long tail. Draw topology,
  vertex/index counts, root signature and wave size are absent.
* **PS** (6,467 undecoded): `VINTRP op 0x0` 3,748, `VOP3 op 0x342` 1,767,
  `VINTRP op 0x2` 344. 205 programs have no OSG1 output signature and use the
  labelled `SV_Target0` fallback; 5 have no ISG1 input signature.
* **CS** (2,018 undecoded): `VOP1 op 0x36` 664, `VOP1 op 0x35` 351,
  `MIMG op 0x0` 123, then a long tail. Root signature and wave size absent.
* **GS** (4/4 undecoded): every unique program refuses at `SOP2 op 0x25`
  (`s_bfm_b64` in the LLVM listing). No input topology, output topology,
  `maxvertexcount` or `SODecl` is carried. All 4 are stream-out geometry
  programs with no `exp`.
* **MS** (4,756/4,756 undecoded): `VOP1 op 0x35` 3,171, `SOPP op 0x10` 493,
  `VOP3 op 0x364` 292, `SOP1 op 0x1d` 234, then a long tail. No `numthreads`,
  output topology, max counts, amplification payload or `DispatchMesh` shape is
  carried. The 4,756 unique programs reduce to 741 distinct output-signature
  shapes.

No amplification (`as_*`) container exists in this corpus, and no `hs_*` or
`ds_*` program exists. Those stages are therefore absent, not measured.

## Validation semantics

`validate_module` runs a stage-aware structural check first (both permissive
markers, stage entry-point shape, valid `[numthreads]`, no `#error`, no
`LENIENT`, no resource binding, balanced braces). If DXC is available it then
compiles the module at `vs_6_6` / `ps_6_6` / `cs_6_6` / `gs_6_6` / `ms_6_6`;
otherwise it records `tool: structural` and the exact reason. A pass is
**syntax/ABI shape only**. It is never a semantic-equivalence claim and never a
strict admission.

Each artifact directory contains `out.hlsl`, `translation.json`,
`permissive.json` and, when validated, `permissive-validation.json`. The proof
records `gate: permissive-stage-v1`, `mode: permissive-stage`,
`semantic_equivalence: false`, `strict_admission: false`, `unverified: true`.

## Strict refusal evidence

* `translate.py verify <artifact>` → exit 3: "translation.json/out.hlsl is a
  permissive UNVERIFIED artifact, not a strict translation" (the legacy
  `// VICE_PERMISSIVE_UNVERIFIED_V1` marker and the "PERMISSIVE UNVERIFIED"
  text are present in every module).
* `translate.py validate <artifact>` → exit 3: not a `permissive-v1` compute
  artifact.
* `d3d12_run` refuses the proof: `gate` is not `strict-v1`, and
  `strictProof == trigProof` (both false) exits 14.
* `pso_check.py` stops at the strict stage or at the missing `resources.json`.
* No `resources.json` or `binding.txt` is ever written, so no artifact is
  runnable and no PSO can be described from it.
* `blocker_census.py` / `tier_summary.py` do not read this tier; its report has
  its own `strict_admissions: 0`.

## Tests

`test_permissive_stages.py` (34 synthetic controls) covers stage selection,
missing-metadata reporting, the conservative GS/MS attributes, valid module
syntax for all five stages, DXC/structural validation and fallback, admission
class separation, duplicate-semantic handling, undecodable-container refusal,
strict `verify`/runner/PSO refusal, and a read-only five-container real-archive
smoke test.

## Not claimed

* No permissive module is a translation or semantically equivalent.
* No DXIL semantics, GPU output, draw, readback or PSO admission is proven.
* Container-only skeletons are labelled stubs with conservative fallback
  topology/launch attributes; they do not reproduce the shipped program.
* The counts describe this archive and this decoder; they are not a claim about
  any other tool's counts.
