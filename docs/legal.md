# Scope and Legal

VIKit is a clean-room Windows x64 compatibility runtime for Xbox Series
(Scarlett) GDK and Direct3D 12.X executables, developed for interoperability
and technical research.

**Included:**
- Clean-room PE32+ loader (`tools/guest-loader`).
- Clean-room host implementations of console APIs (`tools/gdk-host`) and
  Direct3D 12.X-to-PC-D3D12 translation (`tools/devicex-proxy`,
  `tools/presentx-bridge`).
- RDNA2 (`gfx1013`) shader decoding/translation and GFX10 texture detiling
  (`tools/shader-decode`, `tools/shader-translate`, `tools/detile`,
  `tools/texture-boot`).
- Synthetic test fixtures and automated checks (`tools/windows-acceptance`).

**Not included:**
- Any third-party software executables, game files, copyrighted assets, audio,
  video, textures, or screenshots.
- Any decryption, key derivation, DRM circumvention, or entitlement/Store/online
  identity emulation. Offline stand-ins (`XUser`, `XNetworking`) never contact
  network services and grant no entitlements.
- Any Microsoft GDK binaries/headers or AMD proprietary shader compiler blobs.

Automated repository guards (`scripts/check_public_tree.py`,
`scripts/check_scrub.py`, `scripts/check_docs.py`) run in CI to verify that no
binaries, media, extracted data, or local paths enter the tree.

VIKit is licensed under **GPL-3.0**; adapted runtime modules are
**GPL-3.0-or-later**. See [LICENSE](../LICENSE), [NOTICE](../NOTICE), and
[LICENSES/PROVENANCE.md](../LICENSES/PROVENANCE.md).
