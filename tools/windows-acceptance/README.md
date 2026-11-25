# windows-acceptance

Combined acceptance runner for the Windows translation layer, plus an
independent **startup rehearsal fixture**.

The runner does not replace the component suites. It runs the suites that are
present, asserts their machine-readable results against the workstream
contracts, and writes one transcript and one dependency report:

```
extract/windows-acceptance-<UTC>/
  REPORT.md          # human summary + four handoff questions
  summary.json       # machine record (tracks, scenarios, unsupported deps)
  unsupported.json   # every open/substituted/EXE-only dependency
  logs/              # component commands, stdout/stderr
  startup/<scenario>/summary.json + trace.jsonl
```

## Quick start

```powershell
cd .
python tools\windows-acceptance\run.py                 # fast artifact scan + startup
python tools\windows-acceptance\run.py --full          # + component suites
python tools\windows-acceptance\run.py --full --strict # pending track = failure
```

Exit codes: `0` all executed tracks pass, `1` a track failed (or a pending track
under `--strict`), `2` usage/setup error. Missing workstream artifacts are
`pending`, not `fail`, until `--strict` is requested.

## Startup rehearsal fixture

`startup/startup_rehearsal.cpp` is an **authored guest**, not game code. It
links the read-only `tools/gdk-host` source layer and documented Windows
APIs, and exercises the same host interfaces the arrival workflow needs:

| stage | what is exercised |
|---|---|
| `runtime_init` | `XGameRuntimeInitialize`, synthetic title id, content root |
| `content_mount` | directory `XPackageMount` / `GetMountPath` |
| `resource_read` | a real read from the mounted directory |
| `memory_alloc` | 1 MiB CPU XMem at 64 KiB alignment + `XMemVirtualQuery` |
| `gpu_alloc` | GPU-visible XMem, registry resolve, flush |
| `jobs` | eight authored worker threads |
| `input` | authored key events delivered in order |
| `audio_voice` | real XAudio2 engine, mastering voice, PCM16 source voice, `OnBufferEnd` |
| `d3d12_submit` | D3D12 compute dispatch on the XMem resources, fence, readback vs an independent CPU check |
| `frame_marker` | one or more frame markers |
| `teardown` | voices, GPU, allocations, mount and runtime released; counters zero |

Every run writes `trace.jsonl` (one JSON object per stage event) and
`summary.json` (stages, furthest stage, first failure with stage/name/code,
checks, frame marker). The first failing stage is never inferred.

### Scenarios

| scenario | expected first failure | proves |
|---|---|---|
| `good` | none; reaches `frame_marker` | the known-good hardware path and a D3D12 frame |
| `good-warp` | none; reaches `frame_marker` | the same path on the software adapter |
| `missing-content` | `resource_read` | mount succeeds but the resource is named as missing |
| `no-device` | `gpu_alloc` (`NO_GPU_DEVICE`) | device unavailability is a named resource failure |
| `fail-after-gpu` | `d3d12_submit` (injected) | cleanup after a failure frees every allocation |
| `no-audio` | `audio_voice` | an unavailable audio engine is named, not silently skipped |

All five also assert the teardown counters. A scenario exits `0` only when it
behaves as designed, so a control is not mistaken for a crash.

```powershell
powershell -File tools\windows-acceptance\startup\build.ps1
tools\windows-acceptance\startup\build\startup_rehearsal.exe `
  --scenario good --out out\good --frames 2 --verbose
tools\windows-acceptance\startup\build\startup_rehearsal.exe `
  --scenario fail-after-gpu --out out\cleanup --warp --verbose
```

`--warp` runs the D3D12 path on the software adapter. `--unmute` makes the
source voice audible (the default mutes the mastering voice but still consumes
the buffer). The fixture never opens the game package.

## Track adapters

| track | evidence consumed |
|---|---|
| `startup` | this fixture, all six scenarios (hardware + WARP) |
| `boot` | `tools/guest-loader/tools/boot_rehearsal.py` + `boot-rehearsal.json` |
| `shaders` | `extract/shader-translate/census.json` + `results.json`; optional `run_test.ps1` |
| `textures` | `texture-run.json`, `bcpack-run.json`, detile + bcpack unit tests |
| `materials` | `material-run.json`, `dxr-run.json`, `tile-rays.json` and their runners |
| `scene` | `tools/scene-harness` runner + `extract/scene-*/scene-run.json` |
| `guest` | `tools/guest-loader/tests/selftest.py` |

The scene adapter requires a rendered frame, at least two boundary transitions,
played audio frames, zero live resources after teardown, a written screenshot
and a clean independent `verify.json`. The material adapter requires two
materially different cases, deterministic readback, a matching CPU oracle, all
three controls, a multi-mesh TLAS with 100% CPU-ray agreement, and a real-tile
ray trace with a clean teardown. The texture adapter requires a clean held-out
cohort and all refusal controls; BCPack must either be byte-exact with an
independent reference or explicitly blocked and quarantined. The shader adapter
fails if the proven count drops below the documented baseline, if any recorded
check fails, or if the SDWA/inline-0xf8 refusal returns.

## Runtime phases

- [Content lookup](content-lookup/README.md) exercises synthetic controls and
  bounded reads against a user-provided package.
- [Presentation](presentation/README.md) runs an authored D3D12 guest with DXGI
  presentation and a negative control.
- [Asset draw](asset-draw/README.md) connects the lookup receipt to a terrain
  material preview and exercises the additional prop and skin-family meshes.
- [Streaming and audio](streaming-audio/README.md) verifies local bank/stream
  provenance and observes audio progress across derived terrain cell changes.

Place local receipts at `content-lookup.json`,
`presentation/presentation.json`, `asset-draw/summary.json`, and
`streaming-audio/summary.json` under your local baseline directory. Validate
the receipts and generate the status shown by `vice scan`:

```powershell
$baseline = "extract\runtime-baseline"
python tools\windows-acceptance\runtime.py $baseline --out "$baseline\acceptance.json"
```

Use `--runtime-baseline <directory>` with the combined runner to include
the same checks in the legacy acceptance report. `XBOX_PACKAGE` and
`GTA6_EXTRACT` select the local inputs for that report.

## Safety

* The game package is read-only and is never opened by the startup fixture.
* No package DLL/EXE is loaded or executed.
* No network access, no uploads, no authentication or licensing code.
* All builds and outputs stay under `tools/` and `extract/`.
