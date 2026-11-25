# build.ps1 -- build gdk-host, hosttest, the C++ header check, and the
# synthetic PEs used to exercise the gdk-abi checker overlay.
#
# Usage:
#   .\build.ps1                 # host backends enabled (default)
#   .\build.ps1 -NoHostBackends # hermetic: no d3d12/XAudio2 module load
#   .\build.ps1 -GdkNames       # also build unmangled XMemAlloc/... names
#   .\build.ps1 -Clean
#
# Requires gcc/g++ (MinGW-W64 UCRT tested) and dlltool.  No game binary is
# read, linked against or executed; the synthetic PEs import names only.

[CmdletBinding()]
param(
    [switch]$NoHostBackends,
    [switch]$GdkNames,
    [switch]$NoGpu,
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

$gcc = Get-Command gcc -ErrorAction SilentlyContinue
$gxx = Get-Command g++ -ErrorAction SilentlyContinue
$ar = Get-Command ar -ErrorAction SilentlyContinue
$dlltool = Get-Command dlltool -ErrorAction SilentlyContinue
if (-not $gcc) { throw 'gcc not found; install MinGW-W64 (UCRT) or use MSVC manually' }
if (-not $ar) { throw 'ar not found (MinGW binutils)' }

$backend = if ($NoHostBackends) { '0' } else { '1' }
$defs = @('-DGDKHOST_ENABLE_HOST_BACKENDS=' + $backend)
# devicex-proxy's logical-HLSL binder is compiled in unmodified (see
# src/devicex_bridge.c); the proxy source references its fields under this
# macro.  gdk-host does not provide the binder: src/devicex_logical_stub.c
# supplies its three entry points with a fail-closed E_NOTIMPL implementation,
# so the proxy refuses a logical PSO instead of guessing one.
$defs += @('-DDEVICEX_HAVE_LOGICAL=1')
$warn = @('-std=c11', '-Wall', '-Wextra', '-Werror', '-O2', '-I', $inc) + $defs
# devicex-proxy source is compiled unmodified into gdk-host (src/devicex_bridge.c).
$devicexInc = Join-Path (Split-Path -Parent $root) 'devicex-proxy\include'
$warn += @('-I', $devicexInc)

Write-Host "compiler: $($gcc.Source)"
Write-Host "host backends: $backend"

$sources = Get-ChildItem (Join-Path $src '*.c') |
    Where-Object { $_.Name -ne 'gdk_names.c' -or $GdkNames } |
    ForEach-Object { $_.FullName }
if (-not $sources) { throw "no sources in $src" }

$objs = @()
foreach ($f in $sources) {
    $o = Join-Path $build ((Split-Path -Leaf $f) + '.o')
    # devicex_bridge.c compiles tools/devicex-proxy unmodified.  That tree is
    # outside this repository's ownership, so a warning in it is not promoted
    # to an error here; gdk-host's own sources still use -Werror.
    $fileWarn = $warn
    if ((Split-Path -Leaf $f) -eq 'devicex_bridge.c') {
        $fileWarn += '-Wno-error=incompatible-pointer-types'
    }
    & $gcc @fileWarn -c $f -o $o
    if ($LASTEXITCODE -ne 0) { throw "gcc failed on $f" }
    $objs += $o
}

# ---------------------------------------------------------------------------
# devicex-proxy C++ modules.  tools/devicex-proxy/src/devicex_proxy.c now
# calls devicex_xdesc_*, devicex_cpuup_*, devicex_dxgi_* and devicex_texboot_*,
# which live in the sibling C++ translation units (plus the native texture-boot
# model).  gdk-host compiles those sources unmodified, exactly as
# tools/devicex-proxy/build.ps1 does, and never edits them.
# ---------------------------------------------------------------------------
$proxyRoot = Join-Path (Split-Path -Parent $root) 'devicex-proxy'
$texbootNative = Join-Path (Split-Path -Parent $root) 'texture-boot\native'
$proxyModules = @()
if (Test-Path (Join-Path $proxyRoot 'src\devicex_xdesc.cpp')) {
    if (-not $gxx) { throw 'g++ not found; the devicex-proxy C++ modules need a C++ compiler' }
    $moduleOut = Join-Path $build 'devicex'
    New-Item -ItemType Directory -Force -Path $moduleOut | Out-Null
    $moduleSources = @(
        (Join-Path $proxyRoot 'src\devicex_xdesc.cpp'),
        (Join-Path $proxyRoot 'src\devicex_cpuup.cpp'),
        (Join-Path $proxyRoot 'src\devicex_dxgi.cpp'),
        (Join-Path $proxyRoot 'src\devicex_texboot.cpp'),
        (Join-Path $proxyRoot 'src\devicex_logical.cpp')
    )
    $nativeModel = Join-Path $texbootNative 'texboot_native.cpp'
    if (Test-Path $nativeModel) { $moduleSources += $nativeModel }
    else { Write-Warning "texture-boot native model missing at $nativeModel" }
    foreach ($f in $moduleSources) {
        $o = Join-Path $moduleOut ((Split-Path -Leaf $f) + '.o')
        & $gxx '-std=c++17' '-Wall' '-Wextra' '-O2' `
            '-I' $devicexInc '-I' $texbootNative -c $f -o $o
        if ($LASTEXITCODE -ne 0) { throw "g++ failed on $f" }
        $proxyModules += $o
    }
    Write-Host "devicex-proxy modules: $($proxyModules.Count)"
}

$lib = Join-Path $build 'libgdkhost.a'
if (Test-Path $lib) { Remove-Item -Force $lib }
& $ar rcs $lib @objs @proxyModules
if ($LASTEXITCODE -ne 0) { throw 'ar failed' }
Write-Host "built: $lib"

# Link line shared by every test: the proxy modules pull in D3D12/DXGI and the
# C++ runtime.  Harmless when the modules are absent.
$testLibs = @('-lstdc++', '-ld3d12', '-ldxgi', '-lole32', '-lmincore')

$hosttest = Join-Path $build 'hosttest.exe'
& $gcc @warn (Join-Path $tests 'hosttest.c') $lib @testLibs -o $hosttest
if ($LASTEXITCODE -ne 0) { throw 'hosttest link failed' }
Write-Host "built: $hosttest"

$xgameruntimeTest = Join-Path $build 'xgameruntime_test.exe'
& $gcc @warn (Join-Path $tests 'xgameruntime_test.c') $lib @testLibs -o $xgameruntimeTest
if ($LASTEXITCODE -ne 0) { throw 'xgameruntime_test link failed' }
Write-Host "built: $xgameruntimeTest"

# Clean-room DStorage factory (XCRDAPI.dll!DStorageGetFactory).
$dstorageTest = Join-Path $build 'dstorage_test.exe'
& $gcc @warn (Join-Path $tests 'dstorage_test.c') $lib @testLibs -o $dstorageTest
if ($LASTEXITCODE -ne 0) { throw 'dstorage_test link failed' }
Write-Host "built: $dstorageTest"

# GPU destinations: registered host resources, staging upload,
# CopyBufferRegion/CopyTextureRegion and the detile-service seam.
$dstorageGpuTest = Join-Path $build 'dstorage_gpu_test.exe'
& $gcc @warn (Join-Path $tests 'dstorage_gpu_test.c') $lib @testLibs -o $dstorageGpuTest
if ($LASTEXITCODE -ne 0) { throw 'dstorage_gpu_test link failed' }
Write-Host "built: $dstorageGpuTest"

# BCPack verified layers + the constant-lane rANS coder, checked against
# tools/bcpack through tests\bcpack_fixture.h (regenerate with
# python tools\bcpack\make_gdkhost_fixture.py).
$bcpackTest = Join-Path $build 'bcpack_decode_test.exe'
& $gcc @warn '-I' (Join-Path $root 'src') `
    (Join-Path $tests 'bcpack_decode_test.c') $lib @testLibs -o $bcpackTest
if ($LASTEXITCODE -ne 0) { throw 'bcpack_decode_test link failed' }
Write-Host "built: $bcpackTest"

# Topology/affinity, QPC/RDTSC, XInput/GameInput and the offline policy.
$platformTest = Join-Path $build 'platform_test.exe'
& $gcc @warn (Join-Path $tests 'platform_test.c') $lib @testLibs -o $platformTest
if ($LASTEXITCODE -ne 0) { throw 'platform_test link failed' }
Write-Host "built: $platformTest"

# Synthetic console-format source voice (XMA2/ADPCM decoder seam).
$audioVoiceTest = Join-Path $build 'audio_voice_test.exe'
& $gcc @warn (Join-Path $tests 'audio_voice_test.c') $lib @testLibs -o $audioVoiceTest
if ($LASTEXITCODE -ne 0) { throw 'audio_voice_test link failed' }
Write-Host "built: $audioVoiceTest"

# XTaskQueue / XAsync / XThread + runtime provider (QueryApiImpl path).
# The libHttpClient oracle differential is tests\xtaskqueue_diff.py.
$xtaskqueueTest = Join-Path $build 'xtaskqueue_test.exe'
& $gcc @warn (Join-Path $tests 'xtaskqueue_test.c') $lib @testLibs -o $xtaskqueueTest
if ($LASTEXITCODE -ne 0) { throw 'xtaskqueue_test link failed' }
Write-Host "built: $xtaskqueueTest"

# Xbox-only import stand-ins (d3d12_xs / xmem physical pages / XAudio2
# ordinals / APU heap / refusals).  GPU checks skip when no device exists.
$standinsTest = Join-Path $build 'xbox_standins_test.exe'
& $gcc @warn (Join-Path $tests 'xbox_standins_test.c') $lib @testLibs -o $standinsTest
if ($LASTEXITCODE -ne 0) { throw 'xbox_standins_test link failed' }
Write-Host "built: $standinsTest"

# Second-wave surfaces: the working-set write bound, the audited unrecovered
# entry points, the GPU staging amplification + dirty-page flush, the six
# XPersistentLocalStorage functions, the Anaconda Advanced title profile, live
# input and the combase RoActivation detour.
$extrasTest = Join-Path $build 'gdkhost_extras_test.exe'
& $gcc @warn (Join-Path $tests 'gdkhost_extras_test.c') $lib @testLibs -o $extrasTest
if ($LASTEXITCODE -ne 0) { throw 'gdkhost_extras_test link failed' }
Write-Host "built: $extrasTest"

if ($gxx) {
    $cpp = Join-Path $build 'cpp_consumer.exe'
    & $gxx '-std=c++17' '-Wall' '-Wextra' '-Werror' '-O2' '-I' $inc @defs `
        (Join-Path $tests 'cpp_consumer.cpp') $lib @testLibs -o $cpp
    if ($LASTEXITCODE -ne 0) { throw 'C++ consumer build failed' }
    Write-Host "built: $cpp"

    # -----------------------------------------------------------------
    # GPU-backed XMem round-trip test.  The shader is compiled with dxc;
    # the test itself links System32 d3d12.dll/dxgi.dll.
    # -----------------------------------------------------------------
    if (-not $NoGpu) {
        $dxcPath = $null
        $dxc = Get-Command dxc.exe -ErrorAction SilentlyContinue
        if ($dxc) {
            $dxcPath = $dxc.Source
        } else {
            $sdk = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin' `
                -Directory -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -match '^10\.' } |
                Sort-Object Name -Descending | Select-Object -First 1
            if ($sdk) {
                $cand = Join-Path $sdk.FullName 'x64\dxc.exe'
                if (Test-Path $cand) { $dxcPath = $cand }
            }
        }
        if (-not $dxcPath) {
            Write-Warning 'dxc.exe not found; skipping the GPU round-trip test'
        } else {
            $cso = Join-Path $build 'xmem_gpu_test.cso'
            & $dxcPath '-T' 'cs_6_0' '-E' 'CSMain' '-O2' `
                '-Fo' $cso (Join-Path $tests 'xmem_gpu_test.hlsl')
            if ($LASTEXITCODE -ne 0) { throw 'shader compilation failed' }
            Write-Host "built: $cso"

            $gputest = Join-Path $build 'xmem_gpu_test.exe'
            & $gxx '-std=c++17' '-Wall' '-Wextra' '-Werror' '-O2' '-I' $inc @defs `
                (Join-Path $tests 'xmem_gpu_test.cpp') $lib @testLibs `
                -o $gputest
            if ($LASTEXITCODE -ne 0) { throw 'GPU test build failed' }
            Write-Host "built: $gputest"
        }
    }
}

# ---------------------------------------------------------------------------
# synthetic PEs for the checker overlay.  These are name-only import tables;
# no game data and no package binary is involved.
# ---------------------------------------------------------------------------
if (-not $dlltool) {
    Write-Warning 'dlltool not found; skipping synthetic checker fixtures'
    return
}

$defsDir = Join-Path $build 'defs'
New-Item -ItemType Directory -Force -Path $defsDir | Out-Null

function New-ImportLib($name, $library, $exports) {
    $def = Join-Path $defsDir ($name + '.def')
    $lines = @("LIBRARY $library", 'EXPORTS') + $exports
    Set-Content -Path $def -Value $lines -Encoding ASCII
    $libPath = Join-Path $build ('lib' + $name + '.a')
    & $dlltool -d $def -l $libPath
    if ($LASTEXITCODE -ne 0) { throw "dlltool failed for $library" }
    return $libPath
}

$null = New-ImportLib 'xmem_host' 'xmem.dll' @(
    'XMemAlloc', 'XMemFree', 'XMemVirtualQuery', 'XMemGetWorkingSetStatistics')
$null = New-ImportLib 'd3d12_xs_host' 'd3d12_xs.dll' @(
    'D3D12SerializeVersionedRootSignature',
    'D3D12CreateRootSignatureDeserializer')
$null = New-ImportLib 'xaudio2_9_host' 'XAudio2_9.dll' @(
    'XAudio2Create @1 NONAME')
$null = New-ImportLib 'xcrdapi_host' 'XCRDAPI.dll' @(
    'DStorageGetFactory')
$null = New-ImportLib 'xgameruntime_host' 'XGameRuntime.dll' @(
    'XUserAddAsync')
$null = New-ImportLib 'xgameruntime_plumbing_host' 'XGameRuntime.dll' @(
    'XGameRuntimeInitialize',
    'XGameRuntimeUninitialize',
    'XGameRuntimeIsInitialized',
    'XGameGetXboxTitleId',
    'XSystemGetAnalyticsInfo',
    'XSystemGetDeviceType',
    'XPackageMount',
    'XPackageGetMountPath',
    'XPackageGetMountPathSize',
    'XPackageCloseMountHandle',
    'XPackageGetUserLocale',
    'XPackageEnumerateFeatures',
    'XPackageFindChunkAvailability')

$synthHosted = Join-Path $build 'synthetic_hosted.dll'
& $gcc '-shared' '-nostdlib' '-Wl,--entry,synthetic_entry' '-O2' '-I' $inc `
    (Join-Path $tests 'synthetic_hosted.c') `
    '-L' $build '-lxmem_host' '-ld3d12_xs_host' '-lxaudio2_9_host' `
    '-lxcrdapi_host' `
    '-o' $synthHosted
if ($LASTEXITCODE -ne 0) { throw 'synthetic_hosted.dll link failed' }
Write-Host "built: $synthHosted"

$synthXgr = Join-Path $build 'synthetic_xgameruntime.dll'
& $gcc '-shared' '-nostdlib' '-Wl,--entry,synthetic_entry' '-O2' '-I' $inc `
    (Join-Path $tests 'synthetic_xgameruntime.c') `
    '-L' $build '-lxgameruntime_plumbing_host' `
    '-o' $synthXgr
if ($LASTEXITCODE -ne 0) { throw 'synthetic_xgameruntime.dll link failed' }
Write-Host "built: $synthXgr"

$synthBoundary = Join-Path $build 'synthetic_boundary.dll'
& $gcc '-shared' '-nostdlib' '-Wl,--entry,synthetic_entry' '-O2' '-I' $inc `
    (Join-Path $tests 'synthetic_boundary.c') `
    '-L' $build '-lxgameruntime_host' '-o' $synthBoundary
if ($LASTEXITCODE -ne 0) { throw 'synthetic_boundary.dll link failed' }
Write-Host "built: $synthBoundary"
