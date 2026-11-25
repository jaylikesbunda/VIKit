[CmdletBinding()]
param(
    [ValidateSet('mingw','msvc')][string]$Compiler = 'mingw',
    [string]$Out,
    [string]$Tag
)
$ErrorActionPreference = 'Stop'
if (-not $Out) { $Out = Join-Path $PSScriptRoot 'build\out' }
if (-not $Tag) { $Tag = $Compiler }
$bin = Join-Path $PSScriptRoot "build\$Compiler"
if (-not (Test-Path "$bin\rt_tests.exe")) { throw 'Build first with build.ps1.' }
$Out = (New-Item -ItemType Directory -Force $Out).FullName
& "$bin\rt_tests.exe" --out $Out --tag $Tag | Tee-Object -FilePath "$Out\console-$Tag.txt"
exit $LASTEXITCODE
