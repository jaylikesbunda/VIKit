# Build and run the native tools/texture-boot model self-test.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\build.ps1
#
# The Python cross-check (tests/test_native.py) builds the same executable and
# compares its tiled bytes with tools/detile/gfx10.py, which is the addressing
# oracle.  This script is the C-only smoke test.

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$gpp = (Get-Command g++.exe -ErrorAction SilentlyContinue)
if (-not $gpp) {
    $fallback = '<home>\AppData\Local\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.UCRT_Microsoft.Winget.Source_8wekyb3d8bbwe\mingw64\bin\g++.exe'
    if (Test-Path $fallback) { $gpp = Get-Item $fallback } else { throw 'g++.exe not found' }
}
$exe = Join-Path $root 'test_native.exe'
& $gpp.Source -std=c++17 -Wall -Wextra -O2 -o $exe `
    (Join-Path $root 'test_native.cpp') (Join-Path $root 'texboot_native.cpp')
if ($LASTEXITCODE -ne 0) { throw "compile failed with exit $LASTEXITCODE" }
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("texboot-native-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
& $exe $tmp
$code = $LASTEXITCODE
Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
if ($code -ne 0) { throw "native self-test failed with exit $code" }
Write-Host 'texture-boot native model: PASS'
