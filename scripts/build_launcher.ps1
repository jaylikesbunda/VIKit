param(
    [string]$Dxc = $env:VIKIT_DXC,
    [string]$D3d12Core = $env:VIKIT_D3D12_CORE,
    [string]$Sdl3 = $env:VIKIT_SDL3,
    [string]$Larp = ""
)

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $Larp) { $Larp = Join-Path $root "larp-core\target\release\larp.exe" }
if (-not $Dxc) { throw "set VIKIT_DXC or pass -Dxc (pinned dxc.exe)" }
if (-not $D3d12Core) { throw "set VIKIT_D3D12_CORE or pass -D3d12Core (Agility 1.621.0 x64 D3D12Core.dll)" }
if (-not $Sdl3) { throw "set VIKIT_SDL3 or pass -Sdl3 (SDL 3.4.22 x64 SDL3.dll)" }
if (-not (Test-Path $Larp)) { throw "larp.exe not found: $Larp (cargo build -p larp --release --locked)" }

$packSource = Join-Path $root "packs\b99f876b74d4a77f"
$packOut = Join-Path $root "launcher\src-tauri\target\title-pack"
python -I (Join-Path $root "scripts\build_title_pack.py") $packSource $packOut --dxc $Dxc --require-count 86 --require-6-10-count 6
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$env:VIKIT_EMBED_LARP = (Resolve-Path $Larp).Path
$env:VIKIT_EMBED_D3D12_CORE = (Resolve-Path $D3d12Core).Path
$env:VIKIT_EMBED_SDL3 = (Resolve-Path $Sdl3).Path
$env:VIKIT_EMBED_TITLE_PACK = $packOut
$env:VIKIT_EMBED_NOTICES = $root
Push-Location (Join-Path $root "launcher")
try {
    npm run tauri -- build
} finally {
    Pop-Location
}
