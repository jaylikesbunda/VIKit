# Contributing

Contributions to the loader, GDK host layer, D3D12.X proxy, RDNA2 shader
translation, and GFX10 texture detiling are welcome.

## High-Value Areas

- D3D12.X proxy accuracy, resource-state tracking, and performance profiling
- RDNA2 (`gfx1013`) shader decoding and HLSL/DXIL lowering
- GFX10 texture detiling and BCPack decompression
- Clean-room GDK host API coverage (`XMem`, `DirectStorage`, `GameInput`, `XAudio2`)
- Synthetic test fixtures and regression tests (`tools/windows-acceptance`)

## Never Submit

- Third-party executables, game files, copyrighted assets, audio, video, or textures
- Keys, decrypted packages, licenses, or authentication tokens
- Microsoft GDK binaries, headers, or proprietary shader blobs
- Code copied from projects with incompatible licenses
- Online identity, Store, save-sync, entitlement, or DRM bypass implementations

## Local Verification

```powershell
powershell -ExecutionPolicy Bypass -File tools\guest-loader\build.ps1 -NoFixtures
python scripts\check_public_tree.py
python scripts\check_scrub.py
python scripts\check_docs.py
```

## Licensing

By contributing, you agree that your contributions are licensed under the
repository's **GPL-3.0** license (`LICENSE`). Any third-party reference or
compatible code must be declared in `NOTICE` and
[`LICENSES/PROVENANCE.md`](LICENSES/PROVENANCE.md).
