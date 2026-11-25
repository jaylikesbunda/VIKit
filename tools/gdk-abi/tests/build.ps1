# build.ps1 -- compile the stub layer and its benign sample consumer.
#
# Tier 0 (default, hermetic): no GPU/audio device is touched.
#   .\build.ps1
# Tier 1 (opt-in, forwards to d3d12.dll / XAudio2_9.dll):
#   .\build.ps1 -HostBackends
#
# The script uses gcc/g++ when present, otherwise MSVC (cl) via VsDevCmd.
# It never touches the game package.

[CmdletBinding()]
param(
    [switch]$HostBackends,
    [switch]$Unrecovered,
    [switch]$Clean
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$build = Join-Path $root 'build'
$inc = Join-Path $root 'include'
$src = Join-Path $root 'src'
$tests = Join-Path $root 'tests'

if ($Clean -and (Test-Path $build)) { Remove-Item -Recurse -Force $build }
New-Item -ItemType Directory -Force -Path $build | Out-Null

$defs = @('-DGDKABI_ENABLE_HOST_BACKENDS=' + $(if ($HostBackends) { '1' } else { '0' }))
if ($Unrecovered) { $defs += '-DGDKABI_ENABLE_UNRECOVERED=1' }
$defs += '-DGDKABI_ENABLE_DIAGNOSTICS=1'

$cfiles = Get-ChildItem (Join-Path $src '*.c') | ForEach-Object { $_.FullName }
if (-not $cfiles) { throw "no sources in $src" }

$gcc = (Get-Command gcc -ErrorAction SilentlyContinue)
$gxx = (Get-Command g++ -ErrorAction SilentlyContinue)

if ($gcc) {
    $warn = @('-std=c11','-Wall','-Wextra','-Werror','-O2','-I', $inc)
    Write-Host "compiler: $($gcc.Source)"
    $objs = @()
    foreach ($f in $cfiles) {
        $o = Join-Path $build ((Split-Path -Leaf $f) + '.o')
        & $gcc @warn @defs -c $f -o $o
        if ($LASTEXITCODE -ne 0) { throw "gcc failed on $f" }
        $objs += $o
    }

    $exe = Join-Path $build 'stub_selftest.exe'
    & $gcc @warn @defs (Join-Path $tests 'sample_consumer.c') @objs -o $exe
    if ($LASTEXITCODE -ne 0) { throw 'link failed (C sample)' }
    Write-Host "built: $exe"

    $exe2 = Join-Path $build 'stub_selftest_cpp.exe'
    if ($gxx) {
        $cppobj = Join-Path $build 'sample_consumer_cpp.o'
        & $gxx '-std=c++17' '-Wall' '-Wextra' '-Werror' '-O2' '-I' $inc @defs `
            '-c' (Join-Path $tests 'sample_consumer.cpp') -o $cppobj
        if ($LASTEXITCODE -ne 0) { throw 'g++ failed on the C++ sample' }
        & $gxx @defs $cppobj @objs -o $exe2
        if ($LASTEXITCODE -ne 0) { throw 'link failed (C++ sample)' }
        Write-Host "built: $exe2"
    }
    return
}

# ---- MSVC fallback -------------------------------------------------------
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (-not (Test-Path $vswhere)) { throw 'neither gcc nor vswhere found' }
$vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vsPath) { throw 'Visual C++ toolset not installed' }
$devcmd = Join-Path $vsPath 'Common7\Tools\VsDevCmd.bat'

$lines = @(
    "call `"$devcmd`" -arch=x64 -host_arch=x64 >nul",
    "cl /nologo /W4 /WX /O2 /I`"$inc`" $($defs -join ' ') $($cfiles -join ' ') `"$tests\sample_consumer.c`" /Fe:`"$build\stub_selftest.exe`" /Fo:`"$build\\`"",
    "cl /nologo /W4 /WX /O2 /EHsc /I`"$inc`" $($defs -join ' ') $($cfiles -join ' ') `"$tests\sample_consumer.cpp`" /Fe:`"$build\stub_selftest_cpp.exe`" /Fo:`"$build\\`""
)
$bat = Join-Path $build 'build_msvc.bat'
Set-Content -Path $bat -Value $lines -Encoding ASCII
& cmd.exe /c $bat
if ($LASTEXITCODE -ne 0) { throw 'MSVC build failed' }
Write-Host "built: $build\stub_selftest.exe"
