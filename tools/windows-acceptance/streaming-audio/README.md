# Streaming and audio acceptance witness

This component repeats the authored `scene-harness` headless run and verifies
its four local PCM files against fresh decodes from the user's own audio
archive. It uses the `content-lookup` adapter to validate the bank header.
The scene manifest and decoded geometry, texture and PCM files remain local.

```powershell
cmake -S tools\scene-harness -B tools\scene-harness\build -G "Visual Studio 17 2022" -A x64
cmake --build tools\scene-harness\build --config Release
# Build tools/audio-voice using its README; a local voiceprobe.exe is required.
python tools\windows-acceptance\streaming-audio\run.py `
  --package <your-package> --extract <your-extract> `
  --manifest <local-scene>\manifest.json --out <new-empty-local-directory>
python -m unittest discover -s tools\windows-acceptance\streaming-audio -p "test_*.py"
```

`--scene-exe`, `--voiceprobe` and `--shaders` override build paths; `--warp`
selects WARP. The harness needs Windows, D3D12, XAudio2, a generated scene and
its local assets. It does not execute retail code or write into the package.
The output directory must be empty and separate from the package and scene.
A fresh source-only checkout cannot run package mode until the user generates
or supplies the scene, PCM, manifest and the two locally built executables.
The current scene generation has a separate legacy vertex-decoder dependency;
reproducing the supplied district is not asserted by this wrapper.

`summary.json` is local evidence and can contain game-derived hashes, offsets,
paths and selection data. It must not be published. Each zone's stream number,
PCM digest, format and frame count are recorded only after a fresh read-only
decode of the manifest's bank/stream hashes identically to the scene PCM and
manifest hash. Output PCM is temporary and deleted. Each of two or more runs
requires the same-process harness to submit XAudio2 PCM while loading and
unloading decoded terrain chunks, report changes in the authored 256 m cells,
and show a single voice's sample count increasing across a cell transition.
It also checks advancing D3D12 submitted and completed fence values and zero
project-owned live terrain chunks, buffers and bytes after unload. Per-frame
GPU times and elapsed wall time are reported; project counters are not global
process or adapter VRAM. D3D debug validation is only meaningful when enabled
by the underlying harness; this runner does not claim a debug-layer run.
`mesh_timing` records cumulative wall time and bytes for local predecoded SCH1
mesh file reads before the frame loop, plus cumulative read-and-validate time.
It separately records CPU wall time in chunk upload calls during the frame
loop, excluding repeated teardown cycles. These are not package decode times,
per-transition disk reads, or GPU-only upload times; filesystem caching can
strongly affect the results.

The camera-quadrant audio events, cell grid, LODs, materials and some collision
are authored or derived, not recovered engine behavior. The harness queues one
complete PCM buffer per zone, destroys it at a zone switch, and polls its
queue periodically. `unexpected_empty_polls_total` counts polls where the
queue is empty before the end callback has been observed. The observation can
race a callback; it is not continuous monitoring, proof of an audible underrun,
or a zero-underrun guarantee. The final voice's end callback and empty queue
are separately reported. Per-voice counters reset on each open; prior voice
samples and callbacks are reported separately. Audio allocator/lifetime counts
are not instrumented. No claim is made about native engine streaming, shipped
event bindings, the whole game, or production frame pacing.
