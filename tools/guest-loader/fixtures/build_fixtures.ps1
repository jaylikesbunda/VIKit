# build_fixtures.ps1 -- compile every guest-loader fixture ourselves.
#
# Fixtures are ordinary MinGW PE32+ images that import the console module
# names the loader rebinds.  No fixture contains game code and none of them are
# taken from the retail package tree.
#
#   .\build_fixtures.ps1
#   .\build_fixtures.ps1 -Clean

[CmdletBinding()]
param([switch]$Clean)

$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$src = Join-Path $here 'src'
$defs = Join-Path $here 'defs'
$bin = Join-Path $here 'bin'

if ($Clean -and (Test-Path $bin)) { Remove-Item -Recurse -Force $bin }
New-Item -ItemType Directory -Force -Path $bin | Out-Null

$gcc = (Get-Command gcc).Source
$gxx = (Get-Command g++).Source
$dlltool = (Get-Command dlltool).Source

function New-ImportLib([string]$def, [string]$lib) {
    & $dlltool '-d' (Join-Path $defs $def) '-l' (Join-Path $bin $lib)
    if ($LASTEXITCODE -ne 0) { throw "dlltool failed: $def" }
}

New-ImportLib 'xmem.def' 'libxmem.a'

& $dlltool '-d' (Join-Path $defs 'xmem_delay.def') '-y' (Join-Path $bin 'libxmem_delay.a')
if ($LASTEXITCODE -ne 0) { throw 'delay import library failed' }

New-ImportLib 'xaudio2.def' 'libxaudio2.a'
New-ImportLib 'd3d12_xs.def' 'libd3d12_xs.a'
New-ImportLib 'd3d12_min.def' 'libd3d12_min.a'
New-ImportLib 'xgameruntime.def' 'libxgameruntime.a'
New-ImportLib 'xgameruntime_boundary.def' 'libxgameruntime_boundary.a'
New-ImportLib 'mystery.def' 'libmystery.a'
New-ImportLib 'fx_forwarder_import.def' 'libfx_forwarder.a'
New-ImportLib 'd3d12_xs_data.def' 'libd3d12_xs_data.a'
New-ImportLib 'fx_guestlib.def' 'libfx_guestlib.a'
New-ImportLib 'fx_guestlib2.def' 'libfx_guestlib2.a'
New-ImportLib 'fx_badlib.def' 'libfx_badlib.a'

# Synthetic ABI-gate control module.  gdk-selftest.dll is not a console module
# and no observed PE imports it: maps/hosted.json carries AbiGateProbe with
# abi="source" so the loader's ABI gate still has something to refuse now that
# every real entry is abi="exact" or a REFUSED stub.
New-ImportLib 'gdk_selftest.def' 'libgdk_selftest.a'

# Pre-menu import classes: host-native Windows modules (Media Foundation and
# the audio-state-monitor factory), the GameInput ordinal, the xapu decoder
# family and the GameChat2 fail-fast boundary.
New-ImportLib 'mfplat.def' 'libmfplat.a'
New-ImportLib 'mfreadwrite.def' 'libmfreadwrite.a'
New-ImportLib 'mediacontrol.def' 'libmediacontrol.a'
New-ImportLib 'gameinput_ordinal.def' 'libgameinput_ordinal.a'
New-ImportLib 'xapu.def' 'libxapu.a'
New-ImportLib 'gamechat2.def' 'libgamechat2.a'

# The boot rehearsal imports the host-defined GPU registry / counters through
# an authored module name.  At run time the loader binds it with
#   --bind boothost.dll=<tools\guest-loader\build\gdkhost_proxy.dll>
# so the calls still cross an import binding and are logged with caller RVAs.
New-ImportLib 'boothost.def' 'libboothost.a'

$hostInc = Join-Path (Split-Path -Parent (Split-Path -Parent $here)) 'gdk-host\include'
$cflags = @('-O1', '-static', '-Wall', '-Wextra', '-Wno-unused-parameter',
            '-I', $hostInc, '-I', $bin, '-L', $bin)

function Build-Exe([string]$name, [string]$compiler, [string[]]$sources,
                   [string[]]$libs) {
    $out = Join-Path $bin $name
    & $compiler $cflags $sources '-o' $out $libs
    if ($LASTEXITCODE -ne 0) { throw "fixture build failed: $name" }
    Write-Host "built: $out"
}

Build-Exe 'fx_tls_reloc.exe' $gcc @((Join-Path $src 'fx_tls_reloc.c')) @('-lxmem')
Build-Exe 'fx_ordinal_delay.exe' $gcc @((Join-Path $src 'fx_ordinal_delay.c')) `
    @('-lxmem_delay', '-lxaudio2', '-lxmem')
Build-Exe 'fx_hosted_chain.exe' $gcc @((Join-Path $src 'fx_hosted_chain.c')) `
    @('-lxgameruntime', '-lxmem', '-ld3d12_xs', '-lxaudio2')
Build-Exe 'fx_boundary.exe' $gcc @((Join-Path $src 'fx_boundary.c')) `
    @('-lxgameruntime_boundary')
Build-Exe 'fx_unbound.exe' $gcc @((Join-Path $src 'fx_unbound.c')) @('-lmystery')
Build-Exe 'fx_unhandled.exe' $gcc @((Join-Path $src 'fx_unhandled.c')) @('-lxmem')
Build-Exe 'fx_forward.exe' $gcc @((Join-Path $src 'fx_forward.c')) `
    @('-lfx_forwarder', '-lxmem')
# Loader hooks (xgameruntime provider, refused console modules, DATA import)
# and --deny-network.
Build-Exe 'fx_loader_hooks.exe' $gcc @((Join-Path $src 'fx_loader_hooks.c')) `
    @('-ld3d12_xs_data')
Build-Exe 'fx_deny_network.exe' $gcc @((Join-Path $src 'fx_deny_network.c')) `
    @('-lws2_32')

# ABI gate, address->module identity and drive-letter remapping.
Build-Exe 'fx_abi_gate.exe' $gcc @((Join-Path $src 'fx_abi_gate.c')) `
    @('-lgdk_selftest')
Build-Exe 'fx_premenu_imports.exe' $gcc @((Join-Path $src 'fx_premenu_imports.c')) `
    @('-lmfplat', '-lmfreadwrite', '-lmediacontrol', '-lgameinput_ordinal',
      '-lxapu', '-lgamechat2')
Build-Exe 'fx_module_addr.exe' $gcc @((Join-Path $src 'fx_module_addr.c')) `
    @('-lxmem', '-lntdll')
Build-Exe 'fx_drive_map.exe' $gcc @((Join-Path $src 'fx_drive_map.c')) @()
Build-Exe 'fx_badcomp.exe' $gcc @((Join-Path $src 'fx_badcomp.c')) @('-lfx_badlib')

# ---------------------------------------------------------------------------
# Companion DLLs: mapped by the loader from the executable directory.
#   fx_guestlib2.dll  second level (TLS + DllMain + one export)
#   fx_guestlib.dll   first level; imports fx_guestlib2 and xmem
# ---------------------------------------------------------------------------
$guest2Dll = Join-Path $bin 'fx_guestlib2.dll'
& $gcc '-shared' '-O1' '-static' '-static-libgcc' (Join-Path $src 'fx_guestlib2.c') `
    (Join-Path $defs 'fx_guestlib2.def') '-o' $guest2Dll
if ($LASTEXITCODE -ne 0) { throw 'fixture build failed: fx_guestlib2.dll' }
Write-Host "built: $guest2Dll"

$guestDll = Join-Path $bin 'fx_guestlib.dll'
& $gcc '-shared' '-O1' '-static' '-static-libgcc' '-L' $bin `
    (Join-Path $src 'fx_guestlib.c') (Join-Path $defs 'fx_guestlib.def') `
    '-lfx_guestlib2' '-lxmem' '-lntdll' '-o' $guestDll
if ($LASTEXITCODE -ne 0) { throw 'fixture build failed: fx_guestlib.dll' }
Write-Host "built: $guestDll"

Build-Exe 'fx_companion.exe' $gcc @((Join-Path $src 'fx_companion.c')) `
    @('-lfx_guestlib', '-lfx_guestlib2', '-lxmem')

# Fail-closed control: a file with a DLL name that is not a PE image.
$badDll = Join-Path $bin 'fx_badlib.dll'
[IO.File]::WriteAllText($badDll, "this is not a PE image`r`n",
                        (New-Object System.Text.UTF8Encoding($false)))
Write-Host "wrote: $badDll (deliberately not a PE)"

# C++ + hand-written SEH scope table.  -lntdll provides __C_specific_handler.
$unwind = Join-Path $bin 'fx_unwind.exe'
& $gxx $cflags '-static-libgcc' '-static-libstdc++' `
    (Join-Path $src 'fx_unwind.cpp') (Join-Path $src 'fx_seh.S') `
    '-lxmem' '-lntdll' '-o' $unwind
if ($LASTEXITCODE -ne 0) { throw 'fixture build failed: fx_unwind.exe' }
Write-Host "built: $unwind"

# Forwarded-export pair: fx_forwarder.dll carries only a forwarder.
$targetDll = Join-Path $bin 'fx_forward_target.dll'
& $gcc '-shared' '-O1' (Join-Path $src 'fx_forward_target.c') `
    (Join-Path $defs 'fx_forward_target.def') '-o' $targetDll
if ($LASTEXITCODE -ne 0) { throw 'fixture build failed: fx_forward_target.dll' }
Write-Host "built: $targetDll"

$forwarderDll = Join-Path $bin 'fx_forwarder.dll'
& $gcc '-shared' '-O1' (Join-Path $src 'fx_forwarder_stub.c') `
    (Join-Path $defs 'fx_forwarder_export.def') '-o' $forwarderDll
if ($LASTEXITCODE -ne 0) { throw 'fixture build failed: fx_forwarder.dll' }
Write-Host "built: $forwarderDll"

# ---------------------------------------------------------------------------
# Stub-pool regression fixture: >624 imports from one fixture module.
#
# Every bound import allocates an observation stub, so this EXE forces the
# stub pool to grow past its first commit window during binding.  Its entry
# point then calls the *first* import (an "early" stub issued before the pool
# grew) plus the last one.  If a pool grow ever relocated or freed an issued
# stub, the early call would fault; the selftest runs this with --verbose and
# asserts the early stub is still callable after the pool grows.
#
# The generated sources/def live under fixtures\bin (git-ignored); the EXE
# itself sits in fixtures\bin so gl_target_is_fixture() accepts it.
# ---------------------------------------------------------------------------
$stubCount = 700
$stubDef = Join-Path $bin 'fx_stubpool.def'
$sb = New-Object System.Text.StringBuilder
[void]$sb.AppendLine('LIBRARY fx_stubpool.dll')
[void]$sb.AppendLine('EXPORTS')
for ($i = 1; $i -le $stubCount; $i++) {
    [void]$sb.AppendLine(('  sp_fn{0:D4}' -f $i))
}
[IO.File]::WriteAllText($stubDef, $sb.ToString(),
                        (New-Object System.Text.UTF8Encoding($false)))

$implC = Join-Path $bin '_stubpool_impl.c'
$sb = New-Object System.Text.StringBuilder
[void]$sb.AppendLine('/* GENERATED by build_fixtures.ps1. Do not edit. */')
for ($i = 1; $i -le $stubCount; $i++) {
    [void]$sb.AppendLine(('int sp_fn{0:D4}(void) {{ return {1}; }}' -f $i, 1))
}
[IO.File]::WriteAllText($implC, $sb.ToString(),
                        (New-Object System.Text.UTF8Encoding($false)))

$mainC = Join-Path $bin '_stubpool_main.c'
$sb = New-Object System.Text.StringBuilder
[void]$sb.AppendLine('/* GENERATED by build_fixtures.ps1. Do not edit. */')
for ($i = 1; $i -le $stubCount; $i++) {
    [void]$sb.AppendLine(('extern int sp_fn{0:D4}(void);' -f $i))
}
[void]$sb.AppendLine('int main(void)')
[void]$sb.AppendLine('{')
[void]$sb.AppendLine('    int sum = 0;')
# Reference every import so the linker keeps all of them in the IAT.  The
# pool grows during binding (before main runs), then main calls each stub in
# order and finally calls the very first import again: an early stub issued
# before the pool grew, called after it grew.
for ($i = 1; $i -le $stubCount; $i++) {
    [void]$sb.AppendLine(('    sum += sp_fn{0:D4}();' -f $i))
}
[void]$sb.AppendLine('    sum += sp_fn0001();  /* early stub, after all stubs were issued */')
[void]$sb.AppendLine(('    return sum == {0} ? 0 : 1;' -f ($stubCount + 1)))
[void]$sb.AppendLine('}')
[IO.File]::WriteAllText($mainC, $sb.ToString(),
                        (New-Object System.Text.UTF8Encoding($false)))

$stubLib = Join-Path $bin 'libfx_stubpool.a'
& $dlltool '-d' $stubDef '-l' $stubLib
if ($LASTEXITCODE -ne 0) { throw 'dlltool failed: fx_stubpool.def' }
$stubDll = Join-Path $bin 'fx_stubpool.dll'
& $gcc '-shared' '-O1' '-static' '-static-libgcc' $implC $stubDef '-o' $stubDll
if ($LASTEXITCODE -ne 0) { throw 'fixture build failed: fx_stubpool.dll' }
Write-Host "built: $stubDll ($stubCount exports)"
Build-Exe 'fx_stub_pool.exe' $gcc @($mainC) @('-lfx_stubpool')

# ---------------------------------------------------------------------------
# Boot rehearsal: authored compute shader + a guest that runs through the
# loader's real binding path.  dxc is required for this fixture only.
# ---------------------------------------------------------------------------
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
    throw 'dxc.exe not found (required to build fx_boot_rehearsal.exe)'
}

$bootCso = Join-Path $bin 'boot_transform.cso'
& $dxcPath '-T' 'cs_6_0' '-E' 'CSMain' '-O2' '-Fo' $bootCso `
    (Join-Path $src 'boot_transform.hlsl')
if ($LASTEXITCODE -ne 0) { throw 'dxc failed on boot_transform.hlsl' }
Write-Host "built: $bootCso"

$blobHeader = Join-Path $bin 'boot_transform_blob.h'
$bytes = [IO.File]::ReadAllBytes($bootCso)
$sb = New-Object System.Text.StringBuilder
[void]$sb.AppendLine('#ifndef BOOT_TRANSFORM_BLOB_H')
[void]$sb.AppendLine('#define BOOT_TRANSFORM_BLOB_H')
[void]$sb.AppendLine('/* GENERATED by build_fixtures.ps1 from boot_transform.hlsl. Do not edit. */')
[void]$sb.AppendLine('static const unsigned char g_boot_transform_cso[] = {')
for ($i = 0; $i -lt $bytes.Length; $i += 12) {
    $end = [Math]::Min($i + 12, $bytes.Length)
    $parts = @()
    for ($j = $i; $j -lt $end; $j++) {
        $parts += ('0x{0:X2}' -f $bytes[$j])
    }
    [void]$sb.AppendLine('    ' + ($parts -join ', ') + ',')
}
[void]$sb.AppendLine('};')
[void]$sb.AppendLine(('static const unsigned int g_boot_transform_cso_size = {0}u;' -f $bytes.Length))
[void]$sb.AppendLine('#endif /* BOOT_TRANSFORM_BLOB_H */')
[IO.File]::WriteAllText($blobHeader, $sb.ToString(), (New-Object System.Text.UTF8Encoding($false)))
Write-Host "built: $blobHeader"

$bootExe = Join-Path $bin 'fx_boot_rehearsal.exe'
& $gxx @cflags '-static-libgcc' '-static-libstdc++' `
    (Join-Path $src 'fx_boot_rehearsal.cpp') `
    '-lboothost' '-lxgameruntime' '-lxmem_delay' '-lxmem' '-lxaudio2' `
    '-ld3d12_xs' '-ld3d12_min' '-ldxgi' '-lole32' '-luuid' '-luser32' '-o' $bootExe
if ($LASTEXITCODE -ne 0) { throw 'fixture build failed: fx_boot_rehearsal.exe' }
Write-Host "built: $bootExe"

Write-Host "fixtures: ok"
