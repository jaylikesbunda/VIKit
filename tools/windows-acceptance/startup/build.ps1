# build.ps1 -- build the independent startup rehearsal fixture.
#
# It links the read-only gdk-host source layer (libgdkhost.a) and documented
# Windows modules (d3d12, dxgi, xaudio2_9, ole32).  No game binary is read,
# linked against or executed.
[CmdletBinding()]
param([switch]$Clean)

$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $here))
$build = Join-Path $here 'build'
$hostRoot = Join-Path $root 'tools\gdk-host'
$hostLib = Join-Path $hostRoot 'build\libgdkhost.a'

if ($Clean -and (Test-Path $build)) { Remove-Item -Recurse -Force $build }
New-Item -ItemType Directory -Force -Path $build | Out-Null

if (-not (Test-Path $hostLib)) {
    throw "libgdkhost.a not found at $hostLib; build tools\gdk-host first (tests\build.ps1)"
}

$gxx = Get-Command g++.exe -ErrorAction SilentlyContinue
if (-not $gxx) { throw 'g++ not found (MinGW-W64 UCRT)' }

$dxc = Get-Command dxc.exe -ErrorAction SilentlyContinue
if ($dxc) {
    $dxcPath = $dxc.Source
} else {
    $sdk = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin' -Directory |
        Where-Object { $_.Name -match '^10\.' } | Sort-Object Name -Descending |
        Select-Object -First 1
    if (-not $sdk) { throw 'dxc.exe not found and no Windows SDK bin directory' }
    $dxcPath = Join-Path $sdk.FullName 'x64\dxc.exe'
    if (-not (Test-Path $dxcPath)) { throw "dxc.exe not found at $dxcPath" }
}

$cso = Join-Path $build 'startup_transform.cso'
& $dxcPath -T cs_6_0 -E CSMain -O2 -Fo $cso (Join-Path $here 'startup_transform.hlsl')
if ($LASTEXITCODE -ne 0) { throw 'dxc failed on startup_transform.hlsl' }
Write-Host "built: $cso"

$exe = Join-Path $build 'startup_rehearsal.exe'
& $gxx '-std=c++17' '-Wall' '-Wextra' '-Werror' '-O2' '-D_CRT_SECURE_NO_WARNINGS' `
    '-I' (Join-Path $hostRoot 'include') `
    (Join-Path $here 'startup_rehearsal.cpp') $hostLib `
    '-ld3d12' '-ldxgi' '-lxaudio2_9' '-lole32' '-luuid' '-o' $exe
if ($LASTEXITCODE -ne 0) { throw 'startup_rehearsal link failed' }
Write-Host "built: $exe"
