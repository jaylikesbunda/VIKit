<#
.SYNOPSIS
  Launch an Xbox Series (Scarlett) GDK executable with VIKit.
.EXAMPLE
  .\scripts\play-vikit.ps1 -Exe "D:\Games\MyTitle\title.exe" -AutoProfile
  $env:VIKIT_GAME_EXE = "D:\Games\MyTitle\title.exe"; .\scripts\play-vikit.ps1 -SeriesS
#>
param(
    [string]$Exe = $env:VIKIT_GAME_EXE,
    [ValidateSet('diag', 'release')][string]$Build = 'release',
    [switch]$SeriesS,
    [switch]$AutoProfile,
    [ValidateSet('1440', '1080to1440', '4k')][string]$Res = '1440',
    [ValidateRange(0, 1000)][int]$Fps = 0,
    [switch]$PrepareOnly,
    [switch]$NoPrepare,
    [hashtable]$More = @{}
)
$ErrorActionPreference = 'Stop'
if (-not $Exe -and $env:VICTORY_GAME_DIR) {
    $cand = Get-ChildItem -LiteralPath $env:VICTORY_GAME_DIR -Filter '*.exe' -File -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cand) { $Exe = $cand.FullName }
}
if (-not $Exe -or -not (Test-Path -LiteralPath $Exe)) {
    throw "Specify an Xbox Series executable via -Exe <path>, `$env:VIKIT_GAME_EXE, or `$env:VICTORY_GAME_DIR."
}
$root = Split-Path -Parent $PSScriptRoot
$victory = Join-Path $root "core\target\$Build\victory.exe"
if (-not (Test-Path -LiteralPath $victory)) {
    throw "No $victory found. Build core first: cargo build --manifest-path core\Cargo.toml --release -p victory"
}
if ($AutoProfile -and -not $SeriesS) {
    $ramGb = [math]::Round(((Get-CimInstance Win32_ComputerSystem -ErrorAction SilentlyContinue).TotalPhysicalMemory) / 1GB, 1)
    $vramBytes = (Get-ItemProperty 'HKLM:\SYSTEM\ControlSet001\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0*' -Name 'HardwareInformation.qwMemorySize' -ErrorAction SilentlyContinue |
        Measure-Object -Property 'HardwareInformation.qwMemorySize' -Maximum).Maximum
    $vramGb = if ($vramBytes) { [math]::Round($vramBytes / 1GB, 1) } else { 0 }
    if (($vramGb -gt 0 -and $vramGb -le 12.5) -or ($ramGb -gt 0 -and $ramGb -le 20.5)) {
        $SeriesS = $true
    }
}
$console = if ($SeriesS) { 'series-s' } else { 'series-x' }
$settings = @{
    VICTORY_THIN = '1'; VICTORY_JOIN_PARTS = '8'; VICTORY_RELAY = '2'; VICTORY_RELAY_COPY = '1'; VICTORY_WIDE_BACK = '1'
    VICTORY_CARD_REHASH_RUNS = '1'; VICTORY_JOIN_COPIES = '1'; VICTORY_CARD_STEPS = '2'; VICTORY_CARD_AWAKE = '1'
    VICTORY_CARD_BUFFERS_MIN_KB = '64'; VICTORY_INDIRECT_WINDOW = '1'; VICTORY_INDIRECT_BATCH = '2'
    VICTORY_UPLOAD_AHEAD = '1'; VICTORY_SHOW_AFTER = '1'; VICTORY_MAP_THREADS = '1'
    VICTORY_WC_NO_BACK = '1'; VICTORY_WC_NO_BACK_MIN_KB = '1024'
    VICTORY_SOFT_VIEWS = '1'; VICTORY_TEXTURE_POOL = '1'; VICTORY_RIPE_BLOCKS = '0'
    VICTORY_TEXTURE_NO_WAIT = '1'; VICTORY_TEXTURE_CATCHUP = '0'; VICTORY_TEXTURE_STAGE_MS = '16'
    VICTORY_PRELUDE_UPLOADS = '1'; VICTORY_SHOW_NEW_LATER = '1'; VICTORY_POOL_SMALL = '0'; VICTORY_TABLED_REREAD = '1'
    VICTORY_QUEUE_HOST_TEXTURES = '0'; VICTORY_HEAP_SYNC_FIRST = '1'; VICTORY_SYNC_IN_PLACE = '1'
    VICTORY_SPANS_QUICK = '1'; VICTORY_SYNC_FINE = '1'; VICTORY_HEAP_SYNC_AT_SUBMIT = '1'
    VICTORY_HELPER_PRIORITY = '1'; VICTORY_EARLY_DEPTH = '1'; VICTORY_PIPELINE_BOOK = '1'
    VICTORY_AMBIENT = '0.8'; VICTORY_AMBIENT_AIR = '1.5'; VICTORY_AMBIENT_SPECULAR = '1'
    VICTORY_PIPELINE_SAMPLER_TABLE = '1'
    VIKIT_GPU_DETILE = '1'; VIKIT_XMEM_DISCARD_UNMAPPED = '1'; VIKIT_POOL_BLOCK_PRIORITY = '1'; VIKIT_P4_WS_TRIM = '1'
    VIKIT_VIEW_DESC_CACHE = '1'; VIKIT_BW_TIER = '1'; VIKIT_REAL_OCCLUSION = '1'; VIKIT_SMART_SYNC = '1'
    VIKIT_SUBRESOURCE_DETILE = '1'
}
if (-not $SeriesS) {
    if ($Res -eq '1440') { $settings.VICTORY_NATIVE_1440P = '1' }
    elseif ($Res -eq '1080to1440') { $settings.VICTORY_RENDER_1080P = '1' }
}
if ($Fps -gt 0) { $settings.VICTORY_FRAME_INTERVAL_US = [string][int][math]::Round(1000000 / $Fps) }
foreach ($k in $More.Keys) { $settings[$k] = $More[$k] }
foreach ($k in $settings.Keys) { Set-Item "Env:$k" $settings[$k] }
$env:VICTORY_GAME_DIR = Split-Path -Parent $Exe
if (-not $NoPrepare) {
    & $victory shaders $env:VICTORY_GAME_DIR
    & $victory warm
}
if ($PrepareOnly) { return }
& $victory run $Exe --console $console --execute
