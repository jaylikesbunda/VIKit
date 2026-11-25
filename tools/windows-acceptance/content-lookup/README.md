# Content lookup witness

`run.py` is a small read-only lookup adapter and acceptance witness. It is not
an implementation of the title's content manager. Its explicit aliases and
binding index are authored, and duplicate IDs fail as ambiguous; no engine
priority or override order is asserted. Encrypted RPF entry names, dynamic
engine namespace resolution, actual engine streaming, UI rendering, and audio
playback are not established by this test.

Run from a fresh source tree (Python 3.9+):

```powershell
python tools\windows-acceptance\content-lookup\run.py synthetic --out <local-output.json>
python -m unittest discover -s tools\windows-acceptance\content-lookup -p "test_*.py"
```

The synthetic mode creates and removes its own temporary file. It exercises
mount, unique resolution, bounded file read, byte validation and unload, plus
missing, duplicate, truncated and unmounted failures. The async control uses
an actual worker thread: it reads a first chunk, waits at a synchronization
gate, receives cancellation and exits without reading the remainder. This
proves cooperative cancellation at that gate, not kernel cancellation of an
in-flight blocking I/O. The tests also check the non-cancelled worker path.

For a local package-backed witness (NumPy and the staged `model-decode` and
`rage-assets` tools are required):

```powershell
python tools\windows-acceptance\content-lookup\run.py package `
  --package <your-package-directory> `
  --placements <local-scene-extract>\placements.tsv `
  --audio-offsets <local-audio-census>\adat-offsets.txt `
  --out <local-output.json>
```

The package and local evidence are inputs, never copied into this directory.
The output may contain package-derived IDs, paths and offsets and must remain
local. Output paths inside the package are refused. The adapter opens package
files read-only, does not scan large archives, and never executes retail code.

It parses the four compressed XML streams in the small `story000_bvh4.rpf`
manifest and checks two change sets against setup group and content references.
The resulting paths are topology evidence; they are not asserted to resolve
through this adapter or establish mount precedence. It then validates:

* `ui/file`: the `platform.ttpf` RDS5 and ETPF headers (not UI content or rendering).
* `terrain/dictionary`: the first local placement's dictionary offset and model
  hash, with all models in that dictionary passed through the promoted model
  structural gates. This checks the placement-to-dictionary identity, not a
  displayed or textured scene.
* `audio/bank`: the first offset in the supplied successful audio census list,
  with an ADAT header check (not a fresh full bank parse or audio playback).

Each case has a mount, resolve, read, validate, unload trace. The local
placement and census are necessary provenance inputs: supplying arbitrary
unverified offsets does not make them verified. Package versions and layouts
may differ, in which case the run fails closed. No game-derived corpus, payload,
or generated package receipt belongs in the public tree.
