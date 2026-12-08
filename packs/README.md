# Source Title Packs

Each directory is a neutral, versioned source Title Pack:

- `profile.json`, `shader-rules.json` — runtime and translator metadata.
- `drawn-pipelines.txt`, `early-pipelines.txt` — priority title-pipeline keys.
- `pipeline-recipes/` — compact descriptor reconstruction metadata. It contains
  no shader bytecode; `larp prepare` resolves the named shader containers from
  the user's own game dump.
- `shader-src/` — human-readable GPL-3.0-or-later HLSL and `.views` /
  `.interface` sidecars.

Compiled `.dxil` files are **not** committed. The release workflow downloads a
pinned Microsoft DXC release, verifies its SHA-256, compiles every shader, and
passes the disposable output tree to `launcher/src-tauri/build.rs` through
`VIKIT_EMBED_TITLE_PACK`.

Local build:

```powershell
python -I scripts/build_title_pack.py packs/b99f876b74d4a77f launcher/src-tauri/target/title-pack --dxc C:\path\to\dxc.exe
powershell -File scripts/build_launcher.ps1
```

`check_public_tree.py` permits this source tree while still refusing `.dxil`,
`.dxbc`, game dumps, binaries, local paths and title/publisher names.
