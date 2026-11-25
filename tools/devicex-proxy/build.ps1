# Build and run the devicex-proxy acceptance tests on RTX 3060 and WARP.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\build.ps1
#
# Optional:
#   -SkipDXIL        reuse tests\shaders\compute_dxil.h
#   -WithInventory   also regenerate the static inventory and ACCC analysis
#   -ProxyOnly       incremental inner loop: compile only the proxy's own
#                    translation units into out\proxyonly\*.o, skipping the
#                    DXIL regeneration, the test executable and both runs.
#                    Up-to-date objects are skipped by timestamp, and the
#                    elapsed time is checked against a 3 s budget.
#
# The script only builds self-authored sources, compiles a self-authored HLSL
# compute shader with dxc.exe, and runs the local test executable.  It does not
# load, map or execute any package DLL.

[CmdletBinding()]
param(
    [switch]$SkipDXIL,
    [switch]$WithInventory,
    [switch]$WithPresentX,
    [switch]$NoDebugLayer,
    [switch]$ProxyOnly,
    [string]$InventoryOut,
    # A real `--logical-hlsl` translated DXIL container to embed for the
    # end-to-end witness.  Defaults to the local generated cache entry below;
    # when neither exists the witness check reports "skipped" instead of failing.
    [string]$LogicalDxil
)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$out = Join-Path $root 'out'
New-Item -ItemType Directory -Force -Path $out | Out-Null

function Find-Executable([string[]]$names, [string[]]$fallbacks) {
    foreach ($name in $names) {
        $cmd = Get-Command $name -ErrorAction SilentlyContinue
        if ($cmd) { return $cmd.Source }
    }
    foreach ($path in $fallbacks) {
        if (Test-Path $path) { return $path }
    }
    return $null
}

$gpp = Find-Executable @('g++.exe') @(
    '<home>\AppData\Local\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.UCRT_Microsoft.Winget.Source_8wekyb3d8bbwe\mingw64\bin\g++.exe'
)
if (-not $gpp) { throw 'g++.exe not found (install MinGW-W64 UCRT or add it to PATH)' }
$gcc = Find-Executable @('gcc.exe') @(
    (Join-Path (Split-Path -Parent $gpp) 'gcc.exe')
)

$dxc = Find-Executable @('dxc.exe') @(
    'C:\Program Files (x86)\Windows Kits\10\Bin\10.0.26100.0\x64\dxc.exe'
)
$python = Find-Executable @('python.exe') @()

# ---- the real --logical-hlsl translated shader (end-to-end witness) --------
# A local generated artifact: tools/shader-translate/leonida_hlsl.py wrote it
# into the DXIL cache.  It is never part of this tree; the witness check is
# reported as "skipped" when it is absent.
$logicalHeader = Join-Path $root 'tests\shaders\logical_translated_dxil.h'
if (-not $LogicalDxil) {
    $candidate = Join-Path (Split-Path -Parent (Split-Path -Parent $root)) `
        'extract\shader-translate\dxil-cache\0cebd800f4fdaf6ca7307905eb4340a507242992657086ad4fcef6946fe8d391.dxil'
    if (Test-Path $candidate) { $LogicalDxil = $candidate }
}
if ($LogicalDxil -and (Test-Path $LogicalDxil) -and $python) {
    & $python (Join-Path $root 'tests\embed_dxil.py') $LogicalDxil $logicalHeader kLogicalTranslatedDxil
    if ($LASTEXITCODE -ne 0) { throw "embed_dxil.py (logical translated) failed with exit $LASTEXITCODE" }
    Write-Host "  logical: $LogicalDxil"
} else {
    if (-not $python) { throw 'python.exe not found; needed to embed the DXIL containers' }
    & $python (Join-Path $root 'tests\embed_dxil_empty.py') $logicalHeader kLogicalTranslatedDxil
    if ($LASTEXITCODE -ne 0) { throw "embed_dxil_empty.py failed with exit $LASTEXITCODE" }
    Write-Host '  logical: no translated DXIL found; the end-to-end witness will be skipped'
}

# ---------------------------------------------------------------------------
# -ProxyOnly: the incremental inner loop.
#
# Compiles the proxy's own translation units (the same list the acceptance
# binary uses) into out\proxyonly\*.o and nothing else: no dxc/DXIL
# regeneration, no test executable, no RTX/WARP runs.  An object is skipped
# when it is newer than its source and every header it could include, so a
# no-op invocation is a few milliseconds and a one-file edit is one compile.
# The 3 s budget is checked so the loop stays interactive.
# ---------------------------------------------------------------------------
if ($ProxyOnly) {
    $texbootNativeDir = Join-Path (Split-Path -Parent $root) 'texture-boot\native'
    $shaderCacheDir = Join-Path (Split-Path -Parent $root) 'shader-translate'
    $runtimeTraceDir = Join-Path (Split-Path -Parent $root) 'runtime-trace'
    $units = @(
        @{ src = (Join-Path $root 'src\devicex_proxy.c');   cxx = $false },
        @{ src = (Join-Path $root 'src\devicex_xdesc.cpp'); cxx = $true },
        @{ src = (Join-Path $root 'src\devicex_cpuup.cpp'); cxx = $true },
        @{ src = (Join-Path $root 'src\devicex_dxgi.cpp');  cxx = $true },
        @{ src = (Join-Path $root 'src\devicex_texboot.cpp'); cxx = $true },
        @{ src = (Join-Path $root 'src\devicex_logical.cpp'); cxx = $true },
        @{ src = (Join-Path $texbootNativeDir 'texboot_native.cpp'); cxx = $true },
        @{ src = (Join-Path $shaderCacheDir 'shader_cache.c'); cxx = $false },
        @{ src = (Join-Path $runtimeTraceDir 'src\runtime_trace.c'); cxx = $false }
    )
    # One pass over every header, with the .NET file APIs: PowerShell's
    # Get-ChildItem/Get-Item per object costs more than the compile itself and
    # would blow the 3 s budget on its own.
    $newestHeader = [datetime]::MinValue
    foreach ($dir in @((Join-Path $root 'include'), $texbootNativeDir, $shaderCacheDir,
                       (Join-Path $runtimeTraceDir 'include'))) {
        if (-not (Test-Path $dir)) { continue }
        foreach ($file in [IO.Directory]::GetFiles($dir, '*.*', [IO.SearchOption]::AllDirectories)) {
            $ext = [IO.Path]::GetExtension($file)
            if ($ext -ne '.h' -and $ext -ne '.hpp') { continue }
            $stamp = [IO.File]::GetLastWriteTimeUtc($file)
            if ($stamp -gt $newestHeader) { $newestHeader = $stamp }
        }
    }
    $poDir = Join-Path $out 'proxyonly'
    New-Item -ItemType Directory -Force -Path $poDir | Out-Null
    # -O0 for the inner loop: devicex_proxy.c is ~8k lines and takes 4.5 s at
    # -O2 and 2.9 s at -O1, which breaks the 3 s incremental budget.  The
    # acceptance build below is still -O2 and remains the warning gate (some
    # diagnostics, e.g. -Wmaybe-uninitialized, need optimisation); this loop is
    # a fast compile check, not the shipped object.
    $commonDefs = @('-Wall', '-Wextra', '-O0',
                    '-DDEVICEX_HAVE_SHADER_CACHE=1',
                    '-DDEVICEX_HAVE_RUNTIME_TRACE=1',
                    '-DDEVICEX_HAVE_LOGICAL=1',
                    '-I', (Join-Path $root 'include'),
                    '-I', (Join-Path $root 'tests'),
                    '-I', $texbootNativeDir,
                    '-I', $shaderCacheDir,
                    '-I', (Join-Path $runtimeTraceDir 'include'))
    Write-Host 'devicex-proxy build (-ProxyOnly, incremental)'
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $compiled = 0
    $skipped = 0
    foreach ($unit in $units) {
        if (-not (Test-Path $unit.src)) { throw "missing source: $($unit.src)" }
        $obj = Join-Path $poDir (([IO.Path]::GetFileNameWithoutExtension($unit.src)) + '.o')
        if (Test-Path $obj) {
            $objStamp = [IO.File]::GetLastWriteTimeUtc($obj)
            $srcStamp = [IO.File]::GetLastWriteTimeUtc($unit.src)
            if ($objStamp -ge $srcStamp -and $objStamp -ge $newestHeader) {
                $skipped++
                continue
            }
        }
        $compiler = if ($unit.cxx) { $gpp } else { $gcc }
        $std = if ($unit.cxx) { '-std=c++17' } else { '-std=c11' }
        & $compiler $std @commonDefs '-c' $unit.src '-o' $obj
        if ($LASTEXITCODE -ne 0) { throw "compile failed: $($unit.src)" }
        $compiled++
    }
    $watch.Stop()
    $seconds = [Math]::Round($watch.Elapsed.TotalSeconds, 3)
    Write-Host ("  units: {0} compiled, {1} up to date; {2} s" -f $compiled, $skipped, $seconds)
    # The budget is an *incremental* budget: a cold build compiles every unit
    # (seconds each) and is reported, not failed.  A no-op or one-file rebuild
    # must stay interactive.
    if ($compiled -le 1 -and $seconds -ge 3.0) {
        Write-Warning ("-ProxyOnly took {0} s for {1} unit(s), over the 3 s incremental budget" -f $seconds, $compiled)
        exit 2
    }
    Write-Host 'devicex-proxy: ProxyOnly PASS'
    exit 0
}

Write-Host 'devicex-proxy build'
Write-Host "  g++    : $gpp"
Write-Host "  dxc    : $dxc"
Write-Host "  python : $python"
Write-Host "  out    : $out"

if (-not $SkipDXIL) {
    if (-not $dxc) { throw 'dxc.exe not found; install the Windows SDK or pass -SkipDXIL' }
    if (-not $python) { throw 'python.exe not found; needed to embed the DXIL container' }
    $hlsl = Join-Path $root 'tests\shaders\compute.hlsl'
    $dxil = Join-Path $root 'tests\shaders\compute.dxil'
    $header = Join-Path $root 'tests\shaders\compute_dxil.h'
    & $dxc -T cs_6_0 -E main -Fo $dxil $hlsl
    if ($LASTEXITCODE -ne 0) { throw "dxc failed with exit $LASTEXITCODE" }
    & $python (Join-Path $root 'tests\embed_dxil.py') $dxil $header
    if ($LASTEXITCODE -ne 0) { throw "embed_dxil.py failed with exit $LASTEXITCODE" }
    # The diagnostic fallback shader is compiled into the library (it must be
    # available without a tests/ include path).
    $diagHlsl = Join-Path $root 'tests\shaders\diag.hlsl'
    $diagDxil = Join-Path $root 'tests\shaders\diag.dxil'
    $diagHeader = Join-Path $root 'include\devicex\devicex_diag_dxil.h'
    & $dxc -T cs_6_0 -E main -Fo $diagDxil $diagHlsl
    if ($LASTEXITCODE -ne 0) { throw "dxc (diag) failed with exit $LASTEXITCODE" }
    & $python (Join-Path $root 'tests\embed_dxil.py') $diagDxil $diagHeader kDiagFallbackDxil
    if ($LASTEXITCODE -ne 0) { throw "embed_dxil.py (diag) failed with exit $LASTEXITCODE" }
    Remove-Item -Force $diagDxil -ErrorAction SilentlyContinue
    # The --logical-hlsl ABI probe: it declares the space-7 %va_map / %va_heap /
    # %user_data / %desc_map ABI plus the unbounded space-0 image/sampler arrays,
    # so the binder can be checked value for value.
    $probeHlsl = Join-Path $root 'tests\shaders\logical_probe.hlsl'
    $probeDxil = Join-Path $root 'tests\shaders\logical_probe.dxil'
    $probeHeader = Join-Path $root 'tests\shaders\logical_probe_dxil.h'
    & $dxc -T cs_6_0 -E main -Fo $probeDxil $probeHlsl
    if ($LASTEXITCODE -ne 0) { throw "dxc (logical probe) failed with exit $LASTEXITCODE" }
    & $python (Join-Path $root 'tests\embed_dxil.py') $probeDxil $probeHeader kLogicalProbeDxil
    if ($LASTEXITCODE -ne 0) { throw "embed_dxil.py (logical probe) failed with exit $LASTEXITCODE" }
    Remove-Item -Force $probeDxil -ErrorAction SilentlyContinue
    # The real ms_6_6 + ps_6_6 pair the pipeline-state stream checks build a
    # stream from.  They declare %images t0 space0, %samplers s1 space0 and
    # %va_heap u10 space7, so the PSO only creates against a covering root
    # signature (the guest's, or the binder's unified signature).
    $streamMsHlsl = Join-Path $root 'tests\shaders\stream_ms.hlsl'
    $streamMsDxil = Join-Path $root 'tests\shaders\stream_ms.dxil'
    $streamMsHeader = Join-Path $root 'tests\shaders\stream_ms_dxil.h'
    & $dxc -T ms_6_6 -E main -Fo $streamMsDxil $streamMsHlsl
    if ($LASTEXITCODE -ne 0) { throw "dxc (stream ms) failed with exit $LASTEXITCODE" }
    & $python (Join-Path $root 'tests\embed_dxil.py') $streamMsDxil $streamMsHeader kStreamMsDxil
    if ($LASTEXITCODE -ne 0) { throw "embed_dxil.py (stream ms) failed with exit $LASTEXITCODE" }
    Remove-Item -Force $streamMsDxil -ErrorAction SilentlyContinue
    $streamPsHlsl = Join-Path $root 'tests\shaders\stream_ps.hlsl'
    $streamPsDxil = Join-Path $root 'tests\shaders\stream_ps.dxil'
    $streamPsHeader = Join-Path $root 'tests\shaders\stream_ps_dxil.h'
    & $dxc -T ps_6_6 -E main -Fo $streamPsDxil $streamPsHlsl
    if ($LASTEXITCODE -ne 0) { throw "dxc (stream ps) failed with exit $LASTEXITCODE" }
    & $python (Join-Path $root 'tests\embed_dxil.py') $streamPsDxil $streamPsHeader kStreamPsDxil
    if ($LASTEXITCODE -ne 0) { throw "embed_dxil.py (stream ps) failed with exit $LASTEXITCODE" }
    Remove-Item -Force $streamPsDxil -ErrorAction SilentlyContinue
}

$exe = Join-Path $out 'test_devicex_proxy.exe'
$texbootNative = Join-Path (Split-Path -Parent $root) 'texture-boot\native'
if (-not (Test-Path (Join-Path $texbootNative 'texboot_native.cpp'))) {
    throw "the native texture-boot model is missing at $texbootNative"
}
# Persistent hot-swappable shader cache (tools/shader-translate/shader_cache.c).
# It is a standalone C loader; compiling it here is what lets the proxy consume
# <sha256>.dxil + <sha256>.meta without a rebuild.
$shaderCache = Join-Path (Split-Path -Parent $root) 'shader-translate'
if (-not (Test-Path (Join-Path $shaderCache 'shader_cache.c'))) {
    throw "the shader cache loader is missing at $shaderCache"
}
# Crash-safe JSONL trace (tools/runtime-trace).  This is what makes
# `--trace <path>` / RUNTIME_TRACE_PATH produce trace.jsonl.  runtime_trace.c
# is C11 (`_Thread_local`), so it is compiled with gcc and linked as an object
# into the g++ acceptance binary instead of being compiled as C++.
$runtimeTrace = Join-Path (Split-Path -Parent $root) 'runtime-trace'
$runtimeTraceSrc = Join-Path $runtimeTrace 'src\runtime_trace.c'
$runtimeTraceInc = Join-Path $runtimeTrace 'include'
if (-not (Test-Path $runtimeTraceSrc)) {
    throw "runtime-trace is missing at $runtimeTraceSrc"
}
$runtimeTraceObj = Join-Path $out 'runtime_trace.o'
& $gcc '-std=c11' '-O2' '-Wall' '-Wextra' '-I' $runtimeTraceInc '-c' $runtimeTraceSrc '-o' $runtimeTraceObj
if ($LASTEXITCODE -ne 0) { throw 'runtime_trace.c compile failed' }
$sources = @(
    (Join-Path $root 'tests\test_devicex_proxy.cpp'),
    (Join-Path $root 'src\devicex_proxy.c'),
    (Join-Path $root 'src\devicex_xdesc.cpp'),
    (Join-Path $root 'src\devicex_cpuup.cpp'),
    (Join-Path $root 'src\devicex_dxgi.cpp'),
    (Join-Path $root 'src\devicex_texboot.cpp'),
    (Join-Path $root 'src\devicex_logical.cpp'),
    (Join-Path $texbootNative 'texboot_native.cpp'),
    (Join-Path $shaderCache 'shader_cache.c'),
    $runtimeTraceObj
)
$extraLibs = @()
if ($WithPresentX) {
    # Opt-in: link the real presentx-bridge (built by tools\presentx-bridge) so
    # one PresentX path runs end to end against the actual bridge.
    $pxbLib = Join-Path (Split-Path -Parent $root) 'presentx-bridge\build\mingw\libpresentx_bridge.a'
    if (-not (Test-Path $pxbLib)) {
        throw "-WithPresentX needs $pxbLib (build tools\presentx-bridge first)"
    }
    $sources += $pxbLib
    $extraLibs = @('-ldwmapi', '-lgdi32', '-luser32')
    $pxbInclude = Join-Path (Split-Path -Parent $root) 'presentx-bridge\include'
    if (-not (Test-Path $pxbInclude)) { throw "-WithPresentX needs $pxbInclude" }
}
# The D3D12 debug layer needs the OS "Graphics Tools" optional feature
# (System32\d3d12SDKLayers.dll).  When present the tests require it to be
# active; otherwise they record debug_layer_active=false.  -NoDebugLayer keeps
# the layer off, for hosts where the OS layer faults during device teardown.
$debugLayer = (-not $NoDebugLayer) -and
    (Test-Path (Join-Path $env:WINDIR 'System32\d3d12SDKLayers.dll'))
$compile = @(
    '-std=c++17', '-Wall', '-Wextra', '-O2',
    '-DDEVICEX_HAVE_SHADER_CACHE=1',
    '-DDEVICEX_HAVE_RUNTIME_TRACE=1',
    '-DDEVICEX_HAVE_LOGICAL=1',
    '-I', (Join-Path $root 'include'),
    '-I', (Join-Path $root 'tests'),
    '-I', $texbootNative,
    '-I', $shaderCache,
    '-I', $runtimeTraceInc
) + $sources + @('-ld3d12', '-ldxgi', '-lole32', '-lmincore') + $extraLibs +
    # The acceptance binary holds several full D3D12 descriptor records per
    # frame; give it a 8 MiB stack so the checks never run close to the limit.
    @('-Wl,--stack,8388608', '-o', $exe)
if ($WithPresentX) {
    $compile = @('-DDEVICEX_TEST_PRESENTX_REAL=1', '-I', $pxbInclude) + $compile
}
& $gpp @compile
if ($LASTEXITCODE -ne 0) { throw "compile failed with exit $LASTEXITCODE" }

function Run-Test([string]$backend, [string]$json, [string]$log) {
    Write-Host "`n[$backend] all checks"
    $extra = @()
    if ($debugLayer) { $extra = @('--require-debug-layer') }
    if ($NoDebugLayer) { $extra += '--no-debug-layer' }
    # The proxy writes D3D12 debug-layer messages to stderr (e.g. the
    # intentional RemoveDevice check).  PowerShell 5.1 turns native stderr on a
    # piped command into a terminating error under ErrorActionPreference=Stop,
    # which kills the process mid-run; the exit code below is the real gate.
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $exe --$backend --all @extra --json $json 2>&1 | Tee-Object -FilePath $log
    } finally {
        $ErrorActionPreference = $prev
    }
    $code = $LASTEXITCODE
    if ($code -ne 0) { throw "$backend acceptance failed with exit $code" }
    return $code
}

Run-Test 'hardware' (Join-Path $out 'results-rtx.json') (Join-Path $out 'test-rtx.txt') | Out-Null
Run-Test 'warp' (Join-Path $out 'results-warp.json') (Join-Path $out 'test-warp.txt') | Out-Null

function Run-Control([string]$backend, [string]$log) {
    Write-Host "`n[$backend] raw PC slot +0x218 control"
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $exe --$backend --control-raw-slot218 *> $log
    } finally {
        $ErrorActionPreference = $prev
    }
    $code = $LASTEXITCODE
    $text = Get-Content $log -Raw
    Write-Host $text.Trim()
    if ($code -eq 0) {
        $match = [regex]::Match($text, 'RAW_SLOT218_HRESULT=0x([0-9A-Fa-f]+)')
        if ($match.Success) {
            $hr = [Convert]::ToUInt32($match.Groups[1].Value, 16)
            if ($hr -eq 0x80004001) {
                throw "$backend control returned E_NOTIMPL; the control is vacuous"
            }
        }
    } elseif ($code -ne -1073741819 -and $code -ne 3221225477) {
        # A crash is an acceptable control too; report the exit code.
        Write-Host "  control exit code $code (crash or non-zero result)"
    }
}

Run-Control 'hardware' (Join-Path $out 'control-rtx.txt')
Run-Control 'warp' (Join-Path $out 'control-warp.txt')

if ($WithInventory) {
    $invDir = Join-Path $root 'inventory'
    if (-not (Test-Path -LiteralPath (Join-Path $invDir 'inventory.py') -PathType Leaf)) {
        Write-Warning 'inventory helpers are not in this tree; skipping -WithInventory'
    } else {
        $invOut = if ($InventoryOut) { $InventoryOut } else { Join-Path $root 'extract\devicex' }
        New-Item -ItemType Directory -Force -Path $invOut | Out-Null
        Write-Host "`n[inventory] 16 shipped DLLs"
        & $python (Join-Path $invDir 'inventory.py') `
            --out $invOut
        if ($LASTEXITCODE -ne 0) { throw "inventory failed with exit $LASTEXITCODE" }
        Write-Host "`n[xbox-surface] D3D12XBOX_* strings and exports"
        & $python (Join-Path $invDir 'xbox_surface.py') `
            --out $invOut
        if ($LASTEXITCODE -ne 0) { throw "xbox-surface failed with exit $LASTEXITCODE" }
        Write-Host "`n[accc] FSR4 ACCC/ACO containers"
        & $python (Join-Path $invDir 'accc.py') `
            --out (Join-Path $invOut 'accc') --extract --decode
        if ($LASTEXITCODE -ne 0) { throw "accc analysis failed with exit $LASTEXITCODE" }
    }
}

Write-Host "`ndevicex-proxy: PASS (RTX + WARP; raw controls non-E_NOTIMPL)"
exit 0
