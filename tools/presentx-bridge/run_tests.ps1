[CmdletBinding()]
param(
    [ValidateSet('mingw','msvc')][string]$Compiler = 'mingw',
    [ValidateSet('all','hw','warp')][string]$Adapter = 'all',
    [ValidateRange(120,10000)][int]$Frames = 150,
    [string]$Out,
    [switch]$HeadlessOnly,
    [switch]$GpuValidation,
    [switch]$Demo
)
$ErrorActionPreference = 'Stop'
if (-not $Out) { $Out = Join-Path $PSScriptRoot '..\..\extract\vice-parity\presentx-bridge' }
$bin = Join-Path $PSScriptRoot "build\$Compiler"
if (-not (Test-Path "$bin\pxb_tests.exe")) { throw 'Build first with build.ps1.' }
$Out = (New-Item -ItemType Directory -Force $Out).FullName
$tag = $Compiler
if ($HeadlessOnly) { $tag += '-headless' }
if ($GpuValidation) { $tag += '-gbv' }
if ($Adapter -ne 'all') { $tag += "-$Adapter" }
$opts = @('--adapter',$Adapter,'--out',$Out,'--tag',$tag,'--frames',"$Frames")
if ($HeadlessOnly) { $opts += '--no-window' }
if ($GpuValidation) { $opts += '--gbv' }
& "$bin\pxb_tests.exe" @opts | Tee-Object -FilePath "$Out\console-$tag.txt"
if ($LASTEXITCODE) { exit $LASTEXITCODE }
if ($Demo) {
    & "$bin\pxb_demo.exe" 2 "$Out\authored-demo-window-$Compiler.png" |
        Tee-Object -FilePath "$Out\demo-$Compiler.txt"
    exit $LASTEXITCODE
}
