# Package-to-present asset witness

This runner connects a passing package-backed [lookup witness](../content-lookup/README.md)
to the [presentation guest](../presentation/README.md). It rereads and gates the
selected model dictionary and checks the existing terrain preview mesh and texture
against their local receipts. The terrain indices also match the archived LOD0
exactly, and positions agree within the float32 and placement rounding tolerance.
It needs NumPy, Pillow, the authored guest loader,
and the user's local package and extracted preview.

```powershell
python tools\windows-acceptance\asset-draw\run.py `
  --package <your-package> --lookup <content-lookup.json> `
  --preview <local-textured-preview> --candidates <asset-candidates.json> `
  --out <local-output>
```

Generate the candidate descriptor from the local direct join, map corpus and
model inventory. See `candidates.py --help` for the required inputs. Supplying
`--candidates` exercises the rotated prop and skin-family geometry as well as
the terrain case. Use `--adapter warp` for the WARP path.

The terrain draw binds one material-linked decoded diffuse texture in an authored
D3D12 pipeline. A white texture control uses the same mesh and pipeline and must
change the GPU readback. The prop applies the stored quaternion with an explicit
inverse-rotation preview convention. The skin-family case draws the gated
geometry in its source pose. The prop and skin-family cases use flat-color
substitutes. Each receipt records the model and LOD, vertex inputs, material or
substitution, shader and PSO identifiers, and presentation/readback outcome.
The shipped raster variant, the title's transform convention, and the skeleton
and blend binding remain open.

VPM1 buffers and reports contain local package-derived data. Keep them outside
the public tree.
