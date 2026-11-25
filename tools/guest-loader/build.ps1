# build.ps1 -- build the guest-loader, the gdk-host proxy DLL and the fixtures.
#
#   .\build.ps1                 # everything
#   .\build.ps1 -Clean          # remove build\ first
#   .\build.ps1 -NoFixtures     # loader + proxy only
#
# Requires gcc/g++/ar/dlltool (MinGW-W64 UCRT tested) and python.
# Nothing from the retail package tree is read, linked or executed.

[CmdletBinding()]
param(
    [switch]$Clean,
    [switch]$NoFixtures,
    [switch]$UseBundledTables
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$repo = Split-Path -Parent (Split-Path -Parent $root)
$src = Join-Path $root 'src'
$build = Join-Path $root 'build'
$gdkhost = Join-Path $repo 'tools\gdk-host'
$gdkInc = Join-Path $gdkhost 'include'
$gdkSrc = Join-Path $gdkhost 'src'
# tools/devicex-proxy is compiled unmodified into the proxy (gdk-host
# src/devicex_bridge.c) for the D3D12XboxCreateDevice stand-in.  The bridge is
# a C TU, but the proxy it pulls in also needs the devicex C++ translation
# units (descriptor heaps, CPU-upload shadows, DXGI facade, texture boot) and
# the native GFX10 detile model they dispatch to.
$devicexSrc = Join-Path $repo 'tools\devicex-proxy\src'
$devicexInc = Join-Path $repo 'tools\devicex-proxy\include'
$texbootNative = Join-Path $repo 'tools\texture-boot\native'
# tools/runtime-trace is the crash-safe JSONL writer behind `--trace`.  The
# loader owns the trace (it runs first and creates the file); the proxy links
# its own copy and appends proxy events to the same path.  Both builds define
# the HAVE macro so the integration is compiled in, not dead code.
$runtimeTrace = Join-Path $repo 'tools\runtime-trace'
$runtimeTraceInc = Join-Path $runtimeTrace 'include'
$runtimeTraceSrc = Join-Path $runtimeTrace 'src\runtime_trace.c'
if (-not (Test-Path -LiteralPath $runtimeTraceSrc -PathType Leaf)) {
    throw "runtime-trace source missing at $runtimeTraceSrc (needed for --trace)"
}

if ($Clean -and (Test-Path $build)) { Remove-Item -Recurse -Force $build }
New-Item -ItemType Directory -Force -Path $build | Out-Null

foreach ($tool in @('gcc', 'g++', 'ar', 'python')) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        throw "$tool not found on PATH"
    }
}
$gcc = (Get-Command gcc).Source
$gpp = (Get-Command g++).Source
$python = (Get-Command python).Source

Write-Host "guest-loader build"
Write-Host "  compiler: $gcc"
Write-Host "  output  : $build"
Write-Host ('-' * 72)

# ---------------------------------------------------------------------------
# 1. regenerate the compiled binding tables
# ---------------------------------------------------------------------------
if ($UseBundledTables) {
    if (-not (Test-Path -LiteralPath (Join-Path $src 'bind_tables.h') -PathType Leaf)) {
        throw 'Bundled src\bind_tables.h not found'
    }
    Write-Host 'using bundled src\bind_tables.h'
} else {
    # The gdk-abi map is generated from a local package and is not part of the
    # public tree.  Without it gen_tables.py cannot run, so fall back to the
    # committed header instead of failing the whole build.
    $abiMap = Join-Path $repo 'tools\gdk-abi\maps\gdk-abi.json'
    if (-not (Test-Path -LiteralPath $abiMap -PathType Leaf)) {
        if (-not (Test-Path -LiteralPath (Join-Path $src 'bind_tables.h') -PathType Leaf)) {
            throw 'gdk-abi map missing and no bundled src\bind_tables.h'
        }
        Write-Host 'gdk-abi map absent; using bundled src\bind_tables.h'
    } else {
        Write-Host 'generating src\bind_tables.h'
        & $python (Join-Path $root 'tools\gen_tables.py')
        if ($LASTEXITCODE -ne 0) { throw 'gen_tables.py failed' }
    }
}

# ---------------------------------------------------------------------------
# 2. gdk-host proxy DLL (our own source, never the package's modules)
# ---------------------------------------------------------------------------
$proxy = Join-Path $build 'gdkhost_proxy.dll'
$proxyDefs = @('-DGDKHOST_ENABLE_HOST_BACKENDS=1', '-DGDKHOST_BUILD_DLL',
               # devicex-proxy's logical-HLSL binder is referenced under this
               # macro; the loader does not provide it, so gdk-host's
               # src/devicex_logical_stub.c supplies a fail-closed E_NOTIMPL
               # implementation (the proxy then refuses a logical PSO).
               '-DDEVICEX_HAVE_LOGICAL=1',
               # devicex-proxy links tools/runtime-trace so `--trace` produces
               # trace.jsonl (RUNTIME_TRACE_PATH) instead of being a hint.
               '-DDEVICEX_HAVE_RUNTIME_TRACE=1',
               # GCC 14+ promotes these to errors by default; the proxy sources
               # are outside guest-loader and are compiled unmodified.
               '-Wno-error=incompatible-pointer-types',
               '-Wno-error=int-conversion')
$proxySources = Get-ChildItem (Join-Path $gdkSrc '*.c') |
    Where-Object { $_.Name -ne 'gdk_names.c' -and $_.Name -ne 'selftest.c' } |
    ForEach-Object { $_.FullName }
$proxySources += $runtimeTraceSrc
$proxyObjs = @()
foreach ($file in $proxySources) {
    $obj = Join-Path $build ('proxy_' + [IO.Path]::GetFileNameWithoutExtension($file) + '.o')
    & $gcc '-std=c11' '-O2' '-I' $gdkInc '-I' $devicexInc '-I' $runtimeTraceInc @proxyDefs '-c' $file '-o' $obj
    if ($LASTEXITCODE -ne 0) { throw "proxy compile failed: $file" }
    $proxyObjs += $obj
}
# devicex C++ translation units pulled in by devicex_bridge.c.  These are
# compiled unmodified from tools/devicex-proxy (and the native GFX10 detile
# model from tools/texture-boot/native that devicex_texboot.cpp dispatches to).
if (-not (Test-Path (Join-Path $devicexSrc 'devicex_texboot.cpp'))) {
    throw "devicex C++ sources missing at $devicexSrc"
}
if (-not (Test-Path (Join-Path $texbootNative 'texboot_native.cpp'))) {
    throw "native texture-boot model missing at $texbootNative"
}
$devicexCxx = @(
    (Join-Path $devicexSrc 'devicex_xdesc.cpp'),
    (Join-Path $devicexSrc 'devicex_cpuup.cpp'),
    (Join-Path $devicexSrc 'devicex_dxgi.cpp'),
    (Join-Path $devicexSrc 'devicex_texboot.cpp'),
    (Join-Path $devicexSrc 'devicex_logical.cpp'),
    (Join-Path $texbootNative 'texboot_native.cpp')
)
$devicexObjs = @()
foreach ($file in $devicexCxx) {
    $obj = Join-Path $build ('proxy_' + [IO.Path]::GetFileNameWithoutExtension($file) + '.o')
    & $gpp '-std=c++17' '-O2' '-I' $devicexInc '-I' $texbootNative '-c' $file '-o' $obj
    if ($LASTEXITCODE -ne 0) { throw "devicex compile failed: $file" }
    $devicexObjs += $obj
}
# g++ drives the final link so libstdc++ is resolved; the devicex TUs use
# std::mutex/vector and the Windows COM/CPU-upload helpers need ole32/mincore.
# -static links the MinGW runtime (libgcc/libstdc++/libwinpthread) into the
# DLL so the loader can load the proxy without a compiler runtime on PATH.
& $gpp '-shared' '-static' '-o' $proxy @proxyObjs @devicexObjs '-Wl,--export-all-symbols' `
    '-ld3d12' '-ldxgi' '-lole32' '-lmincore' '-static-libgcc' '-static-libstdc++'
if ($LASTEXITCODE -ne 0) { throw 'proxy link failed' }
Write-Host "built: $proxy"

# ---------------------------------------------------------------------------
# 2b. shader_xlate.dll staged beside the proxy
#
#     Built from the authorized GPL-3.0 source staged under
#     tools\shader-xlate (see tools\shader-xlate\NOTICE.md and LICENSE).  The
#     proxy discovers it beside gdkhost_proxy.dll.  Absent staging folder is a
#     warning, not a failure: the proxy then reports shader translation as
#     unavailable rather than silently mis-translating.
# ---------------------------------------------------------------------------
$shaderXlate = Join-Path $repo 'tools\shader-xlate\build.ps1'
if (Test-Path -LiteralPath $shaderXlate -PathType Leaf) {
    & powershell -NoProfile -ExecutionPolicy Bypass -File $shaderXlate
    if ($LASTEXITCODE -ne 0) { throw 'shader_xlate.dll build failed' }
} else {
    Write-Warning "tools\shader-xlate\build.ps1 not found; skipping shader_xlate.dll"
}

# ---------------------------------------------------------------------------
# 3. the loader
# ---------------------------------------------------------------------------
$loader = Join-Path $build 'guest-loader.exe'
$loaderSources = @(
    (Join-Path $src 'main.c'),
    (Join-Path $src 'pe.c'),
    (Join-Path $src 'bind.c'),
    (Join-Path $src 'run.c'),
    (Join-Path $src 'report.c'),
    (Join-Path $src 'sha256.c'),
    (Join-Path $src 'hooks.c'),
    (Join-Path $src 'tlshost.c'),
    (Join-Path $src 'gltrace.c'),
    (Join-Path $src 'stub.S'),
    $runtimeTraceSrc
)
$flags = @('-std=c11', '-O2', '-Wall', '-Wextra', '-Wno-unused-parameter',
           '-DGL_HAVE_RUNTIME_TRACE=1',
           '-I', $src, '-I', $runtimeTraceInc)
& $gcc @flags @loaderSources '-o' $loader '-Wl,--dynamicbase'
if ($LASTEXITCODE -ne 0) { throw 'guest-loader link failed' }
Write-Host "built: $loader"

# ---------------------------------------------------------------------------
# 4. static-TLS slot carriers for companion DLLs
#
#    A PE has one implicit TLS slot.  Each carrier copy is a distinct module
#    and gets its own ntdll-owned slot, which is lent to one companion DLL.
#    The loader loads them on demand; a guest with no TLS companions never
#    touches them.
# ---------------------------------------------------------------------------
$carrier = Join-Path $build 'gl_tlscarrier.dll'
& $gcc '-std=c11' '-O2' '-shared' (Join-Path $src 'tlscarrier.c') `
    '-o' $carrier '-static-libgcc'
if ($LASTEXITCODE -ne 0) { throw 'TLS carrier build failed' }
for ($i = 1; $i -le 4; $i++) {
    Copy-Item -LiteralPath $carrier -Destination (Join-Path $build ("gl_tlscarrier{0}.dll" -f $i)) -Force
}
Write-Host "built: $carrier (+4 slot copies)"

if (-not $NoFixtures) {
    $fixtures = Join-Path $root 'fixtures\build_fixtures.ps1'
    if (Test-Path $fixtures) {
        & powershell -NoProfile -ExecutionPolicy Bypass -File $fixtures
        if ($LASTEXITCODE -ne 0) { throw 'fixture build failed' }
    }
}

Write-Host ('-' * 72)
Write-Host "guest-loader build: ok"
