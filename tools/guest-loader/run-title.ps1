# run-title.ps1 -- build the runtime (if needed) and launch an Xbox Series
# PE32+ executable on Windows D3D12 via guest-loader + gdkhost_proxy.dll.
#
# Usage:
#   .\tools\guest-loader\run-title.ps1 -Exe "D:\MyPackage\title.exe"
#   .\tools\guest-loader\run-title.ps1 -Exe "D:\MyPackage\title.exe" -PackageRoot "D:\MyPackage"
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Exe,
    [string]$PackageRoot = '',
    [string]$DxilCache = '',
    [string]$Monitor = '',
    [switch]$DebugLayer
)

$ErrorActionPreference = 'Stop'
$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
    throw "Executable not found: $Exe"
}
if (-not $PackageRoot) {
    $PackageRoot = Split-Path -Parent $Exe
}

Push-Location $scriptDir
try {
    $loaderExe = Join-Path $scriptDir 'build\guest-loader.exe'
    $proxyDll  = Join-Path $scriptDir 'build\gdkhost_proxy.dll'
    if (-not (Test-Path $loaderExe) -or -not (Test-Path $proxyDll)) {
        & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $scriptDir 'build.ps1') -NoFixtures
        if ($LASTEXITCODE -ne 0) { throw "Build failed ($LASTEXITCODE)" }
    }

    $stamp = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $outRel = "build\run-$stamp"
    $outAbs = Join-Path $scriptDir $outRel
    $driveD = Join-Path $outAbs 'drive_d'
    $driveT = Join-Path $outAbs 'drive_t'
    $frames = Join-Path $outAbs 'frames'
    New-Item -ItemType Directory -Force -Path $driveD, $driveT, $frames | Out-Null

    $env:GL_ALLOW_PACKAGE_TREE = '1'
    $env:DEVICEX_AUTOLOAD_HOST = '1'
    $env:DEVICEX_PROBE = '1'
    $env:DEVICEX_CPU_UPLOAD = '1'
    $env:DEVICEX_TILED_TEXTURES = '1'
    $env:DEVICEX_DESC_SHADOW = '1'
    $env:DEVICEX_DXGI_FACADE = '1'
    $env:DEVICEX_SAFE_FEATURES = '0'
    $env:DEVICEX_LOGICAL_HLSL = '1'
    $env:DEVICEX_LOGICAL_DRAW_SNAPSHOTS = '1'
    $env:DEVICEX_LOGICAL_POOL_MB = '256'
    $env:DEVICEX_LOGICAL_RECTLIST = '1'
    $env:DEVICEX_LOGICAL_OFFSCREEN_READBACK = '0'
    $env:DEVICEX_DIAG_FALLBACK = '1'
    $env:DEVICEX_SKIP_DIAG_DRAW = '1'
    $env:DEVICEX_PRESENTX_NO_RECEIPTS = '1'
    $env:DEVICEX_PRESENTX_READBACK = '0'
    $env:DEVICEX_WARP_LIGHT_COMPUTE = '1'
    $env:DEVICEX_BATCH_SUBMIT = '1'
    $env:DEVICEX_TRACE_LIST_STATE = '0'
    $env:DEVICEX_FRAMETIME_DUMP = '1'
    $env:GDKHOST_D3D12_DEBUG = if ($DebugLayer) { '1' } else { '0' }
    $env:DEVICEX_PRESENTX_FRAME_DIR = $frames
    if ($DxilCache) { $env:DEVICEX_DXIL_CACHE_MMAP = $DxilCache }
    if ($Monitor)   { $env:DEVICEX_PRESENTX_MONITOR = $Monitor }

    $stdoutPath = Join-Path $outAbs 'stdout.txt'
    $tracePath  = Join-Path $outAbs 'trace.jsonl'
    & $loaderExe run $Exe `
        --out $outAbs `
        --map-drive "G=$PackageRoot" `
        --map-drive "D=$driveD" `
        --map-drive "T=$driveT" `
        --content-root $PackageRoot `
        --trace $tracePath *> $stdoutPath
    Write-Host "exit=$LASTEXITCODE out=$outRel"
    Write-Host "frametimes: $frames\frametimes.csv"
} finally {
    Pop-Location
}
