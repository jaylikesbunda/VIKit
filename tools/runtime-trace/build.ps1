[CmdletBinding()]
param(
    [ValidateSet('mingw','msvc')][string]$Compiler = 'mingw'
)
$ErrorActionPreference = 'Stop'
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
New-Item -ItemType Directory -Force $out | Out-Null
Push-Location $PSScriptRoot
try {
    if ($Compiler -eq 'mingw') {
        $argsC = @('-std=c11','-O2','-Wall','-Wextra','-Iinclude')
        & gcc.exe ($argsC + @('-c','src\runtime_trace.c','-o',"$out\runtime_trace.o"))
        if ($LASTEXITCODE) { throw 'gcc compile failed' }
        & ar.exe @('rcs',"$out\libruntime_trace.a","$out\runtime_trace.o")
        if ($LASTEXITCODE) { throw 'ar failed' }
        & gcc.exe ($argsC + @('tests\rt_tests.c',"$out\libruntime_trace.a",'-o',"$out\rt_tests.exe"))
        if ($LASTEXITCODE) { throw 'gcc link failed' }
    } else {
        $argsC = @('/nologo','/std:c11','/O2','/W3','/D_CRT_SECURE_NO_WARNINGS','/Iinclude')
        & cl.exe ($argsC + @('/c','src\runtime_trace.c',"/Fo$out\runtime_trace.obj"))
        if ($LASTEXITCODE) { throw 'cl compile failed' }
        & lib.exe @('/nologo',"/OUT:$out\runtime_trace.lib","$out\runtime_trace.obj")
        if ($LASTEXITCODE) { throw 'lib failed' }
        & cl.exe ($argsC + @('tests\rt_tests.c',"$out\runtime_trace.lib","/Fo$out\rt_tests.obj","/Fe$out\rt_tests.exe"))
        if ($LASTEXITCODE) { throw 'cl link failed' }
    }
    Write-Host "Built runtime-trace ($Compiler) in $out"
} finally { Pop-Location }
