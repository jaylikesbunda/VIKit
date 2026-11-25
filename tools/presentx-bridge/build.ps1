[CmdletBinding()]
param(
    [ValidateSet('mingw','msvc')][string]$Compiler = 'mingw',
    [string]$Dxc
)
$ErrorActionPreference = 'Stop'
if (-not $Dxc) {
    $Dxc = (Get-Command dxc.exe -ErrorAction SilentlyContinue).Source
    if (-not $Dxc) {
        $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
        $Dxc = Get-ChildItem "$kits\*\x64\dxc.exe" | Sort-Object { [version]$_.Directory.Parent.Name } -Descending |
            Select-Object -First 1 -ExpandProperty FullName
    }
}
if (-not $Dxc) { throw 'DXC not found. Install the Windows SDK or pass -Dxc.' }
function Invoke-Native($Exe, $Arguments) {
    & $Exe @Arguments
    if ($LASTEXITCODE) { throw "$Exe failed (exit $LASTEXITCODE)" }
}
if ($Compiler -eq 'msvc' -and -not (Get-Command cl.exe -ErrorAction SilentlyContinue)) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path $vswhere)) { throw 'Visual Studio not found. Use an x64 Native Tools shell.' }
    $install = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $install) { throw 'Visual Studio x64 C toolset not found.' }
    $vcvars = Join-Path $install 'VC\Auxiliary\Build\vcvars64.bat'
    $scratch = (New-Item -ItemType Directory -Force (Join-Path $PSScriptRoot 'build')).FullName
    $batch = "vcenv-$PID.cmd"
    Push-Location $scratch
    try {
        @('@echo off',"call `"$vcvars`" >nul",'if errorlevel 1 exit /b 1','set') |
            Set-Content -Encoding Ascii $batch
        $vcenv = & $env:ComSpec /d /c $batch
        if ($LASTEXITCODE) { throw 'vcvars64 failed.' }
    } finally {
        Remove-Item $batch -ErrorAction SilentlyContinue
        Pop-Location
    }
    foreach ($line in $vcenv) {
        if ($line -match '^([^=]+)=(.*)$') { [Environment]::SetEnvironmentVariable($Matches[1], $Matches[2], 'Process') }
    }
}
$out = Join-Path $PSScriptRoot "build\$Compiler"
New-Item -ItemType Directory -Force "$out\gen" | Out-Null
Push-Location $PSScriptRoot
try {
    foreach ($stage in @('vs','ps')) {
        Invoke-Native $Dxc @('-nologo','-HV','2021','-T',"${stage}_6_0",'-E',"$($stage.ToUpper())Main",
            '-Fh',"$out\gen\pxb_blit_$stage.h",'-Vn',"g_pxb_blit_$stage",'shaders\pxb_blit.hlsl')
    }
    if ($Compiler -eq 'mingw') {
        $argsC = @('-std=c11','-O2','-Wall','-Wextra','-Iinclude','-Itests',"-I$out\gen")
        Invoke-Native gcc.exe ($argsC + @('-c','src\presentx_bridge.c','-o',"$out\pxb.o"))
        Invoke-Native ar.exe @('rcs',"$out\libpresentx_bridge.a","$out\pxb.o")
        Invoke-Native gcc.exe @('-shared',"$out\pxb.o",'-Wl,--export-all-symbols','-o',"$out\presentx_bridge.dll",'-ld3d12','-ldxgi','-luser32','-lgdi32','-ldwmapi')
        foreach ($name in @('pxb_tests','pxb_demo')) {
            $srcdir = if ($name -eq 'pxb_tests') {'tests'} else {'demo'}
            Invoke-Native gcc.exe ($argsC + @('-Wno-unused-function',"$srcdir\$name.c","$out\libpresentx_bridge.a",
                '-o',"$out\$name.exe",'-ld3d12','-ldxgi','-luser32','-lgdi32','-ldwmapi'))
        }
    } else {
        $argsC = @('/nologo','/std:c11','/O2','/W3','/D_CRT_SECURE_NO_WARNINGS','/Iinclude','/Itests',"/I$out\gen")
        Invoke-Native cl.exe ($argsC + @('/c','src\presentx_bridge.c',"/Fo$out\pxb.obj"))
        Invoke-Native lib.exe @('/nologo',"/OUT:$out\presentx_bridge.lib","$out\pxb.obj")
        foreach ($name in @('pxb_tests','pxb_demo')) {
            $srcdir = if ($name -eq 'pxb_tests') {'tests'} else {'demo'}
            Invoke-Native cl.exe ($argsC + @("$srcdir\$name.c","$out\presentx_bridge.lib","/Fo$out\$name.obj","/Fe$out\$name.exe",
                'd3d12.lib','dxgi.lib','user32.lib','gdi32.lib','dwmapi.lib'))
        }
    }
    Write-Host "Built $Compiler in $out"
} finally { Pop-Location }
