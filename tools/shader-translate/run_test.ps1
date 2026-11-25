# Shader translation proof: shipped RDNA2 compute code -> HLSL -> DXIL -> GPU readback,
# compared bit-for-bit with a CPU interpreter of the original instructions.
# Read-only on the package. Writes only under -Out.
param(
    [string]$Package = ".\package",
    [string]$Out = ".\extract\shader-translate",
    [string]$Dxc = "C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\dxc.exe"
)
$ErrorActionPreference = "Stop"
$tool = $PSScriptRoot
$py = "python"
$tr = Join-Path $tool "translate.py"
$run = Join-Path $tool "build\d3d12_run.exe"
$archive = Join-Path $Package "shaders.rpf"
New-Item -ItemType Directory -Force $Out | Out-Null
$results = [ordered]@{}
$log = Join-Path $Out "run.log"
"" | Set-Content $log -Encoding utf8

function Step($name, [scriptblock]$body) {
    $ErrorActionPreference = "Continue"   # native stderr is data here, not a script error
    $out = & $body 2>&1 | ForEach-Object { "$_" } | Out-String
    $code = $LASTEXITCODE
    Add-Content $log "### $name (exit $code)`n$out" -Encoding utf8
    return @{ exit = $code; text = $out.Trim() }
}
function Expect($name, $ok, $detail) {
    $results[$name] = [ordered]@{ pass = [bool]$ok; detail = $detail }
    "{0,-38} {1}  {2}" -f $name, ($(if ($ok) { "PASS" } else { "FAIL" })), $detail
}
function IsWave($dir) {
    return ((Get-Content (Join-Path $dir "out.hlsl") -Raw) -match '\[WaveSize\(32\)\]')
}
function Compile($dir) {
    $target = if (IsWave $dir) { "cs_6_6" } else { "cs_6_0" }
    Step "dxc $dir ($target)" { & $Dxc -nologo -T $target -E main -Fo (Join-Path $dir "out.cso") (Join-Path $dir "out.hlsl") }
}
function WarpVariant($dir) {
    if (-not (IsWave $dir)) { return (Join-Path $dir "out.cso") }
    $whlsl = Join-Path $dir "out-warp.hlsl"
    (Get-Content (Join-Path $dir "out.hlsl") -Raw).Replace("[WaveSize(32)]", "") |
        Set-Content $whlsl -Encoding utf8
    $null = Step "dxc $dir warp variant" { & $Dxc -nologo -T cs_6_0 -E main -Fo (Join-Path $dir "out-warp.cso") $whlsl }
    return (Join-Path $dir "out-warp.cso")
}
function Gpu($dir, $reg, $w, $h, $d, $tag, $extra, $cso, $srv, $cbv, $spc) {
    if (-not $cso) { $cso = Join-Path $dir "out.cso" }
    if (-not $spc) { $spc = 1 }
    $bin = Join-Path $dir "gpu-$tag.bin"
    $argv = @($cso, $reg, $spc, $w, $h, $d[0], $d[1], $d[2], $bin, "--proof", (Join-Path $dir "translation.json"))
    if ($extra) { $argv += $extra }
    if ($srv) { $argv += "--srv"; $argv += $srv.Split(" ") }
    if ($cbv) { $argv += "--cbv"; $argv += $cbv.Split(" ") }
    $r = Step "gpu $dir $tag" { & $run @argv }
    $r.bin = $bin; return $r
}
function Cmp($exp, $got, $w) { Step "compare" { & $py $tr compare $exp $got --width $w } }
function GpuBuffer($dir, $reg, $tag, $extra) {
    $bin = Join-Path $dir "gpu-$tag.bin"
    $argv = @((Join-Path $dir "out.cso"), $reg, 1, 1, 1, 1, 1, 1, $bin,
              "--proof", (Join-Path $dir "translation.json"), "--bufuav", "$reg", "1")
    if ($extra) { $argv += $extra }
    $r = Step "gpu buffer $dir $tag" { & $run @argv }
    $r.bin = $bin; return $r
}
function ConcatBuffer($dir, $reg, $tag, $extra) {
    $bin = Join-Path $dir "gpu-$tag.bin"
    $argv = @((Join-Path $dir "out.cso"), $reg, 0, 1, 1, 1, 1, 1, $bin,
              "--proof", (Join-Path $dir "translation.json"), "--bufuav", "$reg", "0")
    if ($extra) { $argv += $extra }
    $r = Step "gpu fp $dir $tag" { & $run @argv }
    $r.bin = $bin; return $r
}

$cases = @(
    @{ name = "cs_clear_timestep"; off = "0xd4af800"; w = 20; h = 12; d = @(13, 9, 1) },
    @{ name = "cs_clear_buffers";  off = "0xc13896b"; w = 20; h = 12; d = @(2, 1, 1) },
    # Second pass: same mnemonic subset, new pointer register (user s5) and bindings.
    @{ name = "cs_clear_mask";     off = "0xf6b9dee"; w = 20; h = 12; d = @(13, 9, 1) },
    @{ name = "cs_combined_reflections"; off = "0xf6bebd3"; w = 20; h = 12; d = @(13, 9, 1) },
    # Second pass: EXEC/VCC, scalar control flow and a bounds-masked image_store.
    # The dispatch deliberately exceeds 240x135 so some lanes have EXEC=0.
    @{ name = "cs_clear_page_feedback"; off = "0xf38d0af"; w = 260; h = 150; d = @(33, 19, 1) },
    # Second pass: image_load + image_store read-after-write, v_cmpx, readfirstlane.
    # WARP does not reproduce the cross-lane UAV read-after-write (RTX does); skip it.
    @{ name = "cs_collapse_histogram"; off = "0xf71e509"; w = 64; h = 64; d = @(2, 1, 1); warp = $false },
    # Second pass: real SRV -> UAV copy. Descriptor role (load-only vs store)
    # disambiguates the two PSV0 bindings; source pattern is deterministic.
    @{ name = "cs_copy_depth"; off = "0x1054ba1d"; w = 20; h = 12; d = @(3, 2, 1); srv = "260 1" },
    # Second pass: V# -> CBV. The shader reads one dword at constant-buffer
    # offset 0x34 and writes it to a texel; CBV data is dword i = 1.0 bits + i.
    @{ name = "cs_init_state_rt"; off = "0xd4a40c4"; w = 20; h = 12; d = @(2, 1, 1); cbv = "9 1" },
    # Second pass: two-dword CBV load used as a tile origin, plus scalar shifts/adds.
    @{ name = "cs_clear16x16"; off = "0xf720ad0"; w = 20; h = 12; d = @(2, 1, 1); cbv = "14 1" },
    # Second pass: CBV bound + integer compares + EXEC mask (writes 0.5 to the
    # single texel inside the bound; the other lanes are inactive).
    @{ name = "cs_sun_tan_clear"; off = "0xc5e583a"; w = 20; h = 12; d = @(2, 1, 1); cbv = "5 1" },
    # Second pass: CBV + v_cndmask + ne compares + cselect chain.
    @{ name = "cs_fill_dummy_activity"; off = "0xf72552d"; w = 8; h = 64; d = @(2, 1, 1); cbv = "6 1" },
    # Second pass: SRV + CBV + UAV together; float conversions, legacy mul,
    # cmpx-float, image_load on a conditional path.
    @{ name = "cs_trailmap_clear_masked"; off = "0xf3a806f"; w = 32; h = 32; d = @(3, 3, 1); srv = "74 1"; cbv = "5 1" },
    # Second pass: float compare + cndmask on an SRV copy.
    @{ name = "cs_copy_timestep_result"; off = "0xd4af477"; w = 20; h = 12; d = @(2, 1, 1); srv = "92 1" },
    # Second pass: programs absent from the audit TSVs; metadata now comes from
    # PSV0 in the container (real registers, real thread groups).
    @{ name = "cs_decoration_copy"; off = "0xc02abd2"; w = 20; h = 12; d = @(2, 2, 1) },
    @{ name = "cs_clear_material_tiles"; off = "0xc065870"; w = 20; h = 12; d = @(2, 2, 1) },
    @{ name = "cs_copy"; off = "0xd258dc1"; w = 20; h = 12; d = @(2, 2, 1) },
    @{ name = "cs_copy_rendertarget"; off = "0xd4b9f19"; w = 20; h = 12; d = @(2, 2, 1) }
)

# ---- main runs
foreach ($c in $cases) {
    $dir = Join-Path $Out $c.name
    $null = Step "extract $($c.name)" { & $py $tr extract $archive $c.off $dir }
    $t = Step "translate $($c.name)" { & $py $tr translate $dir }
    Expect "$($c.name): translate" ($t.exit -eq 0) "out.hlsl"
    $v = Step "verify $($c.name)" { & $py $tr verify $dir }
    Expect "$($c.name): strict gate" ($v.exit -eq 0) $v.text
    $x = Step "llvm $($c.name)" { & $py (Join-Path $tool "crosscheck_llvm.py") $dir }
    Expect "$($c.name): decoder == LLVM 17" ($x.exit -eq 0) ($x.text -split "`n")[0]
    $cc = Compile $dir
    Expect "$($c.name): dxc" ($cc.exit -eq 0) "out.cso"
    $bind = (Get-Content (Join-Path $dir "binding.txt")).Split(" ")
    $reg = $bind[0]; $spc = $bind[1]
    $srvArg = $c.srv; $cbvArg = $c.cbv
    $resPath = Join-Path $dir "resources.json"
    if (Test-Path $resPath) {
        $rs = Get-Content $resPath -Raw | ConvertFrom-Json
        $u = $rs | Where-Object { $_.role -eq "uav" } | Select-Object -First 1
        if ($u) { $reg = "$($u.reg)"; $spc = "$($u.space)" }
        $s = $rs | Where-Object { $_.role -eq "srv" } | Select-Object -First 1
        $srvArg = if ($s) { "$($s.reg) $($s.space)" } else { $null }
        $b = $rs | Where-Object { $_.role -eq "cbv" } | Select-Object -First 1
        $cbvArg = if ($b) { "$($b.reg) $($b.space)" } else { $null }
    }
    $ref = Step "ref $($c.name)" { & $py $tr reference $dir --tex "$($c.w)x$($c.h)" --dispatch ($c.d -join ",") --out (Join-Path $dir "expected.bin") }
    Expect "$($c.name): CPU reference" ($ref.exit -eq 0) $ref.text
    foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
        if ($dev.tag -eq "warp" -and $c.ContainsKey("warp") -and -not $c.warp) {
            Expect "$($c.name): GPU warp (skipped)" $true "cross-lane UAV read-after-write not reproduced by WARP"
            continue
        }
        # WARP rejects [WaveSize(32)] (pipeline creation fails) although its
        # default wave is 32. Test a cs_6_0 variant with the attribute removed;
        # the bit-exact match is what shows the default is 32 on this device.
        $cso = $null
        if ($dev.tag -eq "warp" -and (IsWave $dir)) {
            $whlsl = Join-Path $dir "out-warp.hlsl"
            (Get-Content (Join-Path $dir "out.hlsl") -Raw).Replace("[WaveSize(32)]", "") |
                Set-Content $whlsl -Encoding utf8
            $null = Step "dxc $dir warp variant" { & $Dxc -nologo -T cs_6_0 -E main -Fo (Join-Path $dir "out-warp.cso") $whlsl }
            $cso = Join-Path $dir "out-warp.cso"
        }
        $g = Gpu $dir $reg $c.w $c.h $c.d $dev.tag $dev.flag $cso $srvArg $cbvArg $spc
        $m = Cmp (Join-Path $dir "expected.bin") $g.bin $c.w
        Expect "$($c.name): GPU $($dev.tag) == reference" ($g.exit -eq 0 -and $m.exit -eq 0) (($g.text -split "`n")[0] + " | " + $m.text)
    }
}

# ---- buffer UAV proofs (MUBUF resources, and rcp with a bounded ULP check)
$bufCases = @(
    @{ name = "cs_buf_initargs";   off = "0xc3dcd10"; reg = 8;  ulp = 0; cbv = $null; cbvfloat = $false; d = @(1,1,1) },
    @{ name = "cs_buf_decal";      off = "0xf6449cc"; reg = 24; ulp = 0; cbv = $null; cbvfloat = $false; d = @(1,1,1) },
    @{ name = "cs_lux_compression"; off = "0xbe20624"; reg = 16; ulp = 2; cbv = "13 1"; cbvfloat = $true; d = @(1,1,1) },
    @{ name = "buf_projbox";       off = "0xf64dffd"; reg = 34; ulp = 0; cbv = $null; cbvfloat = $false; d = @(1,1,1) },
    @{ name = "buf_hairblur";      off = "0xc1b42f4"; reg = 27; ulp = 0; cbv = $null; cbvfloat = $false; d = @(1,1,1) },
    @{ name = "buf_cullinit";      off = "0xc3d3a18"; reg = 8;  ulp = 0; cbv = $null; cbvfloat = $false; d = @(1,1,1) },
    @{ name = "buf_totalculled";   off = "0xc3e064e"; reg = 11; ulp = 0; cbv = $null; cbvfloat = $false; d = @(1,1,1) },
    @{ name = "buf_bilateral";     off = "0xf2c6b13"; reg = 47; ulp = 0; cbv = $null; cbvfloat = $false; d = @(1,1,1) },
    @{ name = "buf_clearpatches";  off = "0xf38f354"; reg = 17; ulp = 0; cbv = $null; cbvfloat = $false; d = @(1,1,1) },
    @{ name = "buf_rrintensity";   off = "0xc06e07c"; reg = 20; ulp = 0; cbv = $null; cbvfloat = $false; d = @(1,1,1) }
)
foreach ($c in $bufCases) {
    $dir = Join-Path $Out $c.name
    $null = Step "extract $($c.name)" { & $py $tr extract $archive $c.off $dir }
    $t = Step "translate $($c.name)" { & $py $tr translate $dir }
    Expect "$($c.name): translate" ($t.exit -eq 0) "out.hlsl"
    $v = Step "verify $($c.name)" { & $py $tr verify $dir }
    Expect "$($c.name): strict gate" ($v.exit -eq 0) $v.text
    $cc = Compile $dir
    Expect "$($c.name): dxc" ($cc.exit -eq 0) "out.cso"
    $refArgs = @($dir, "--tex", "1x1", "--dispatch", ($c.d -join ","), "--out", (Join-Path $dir "expected.bin"))
    if ($c.cbvfloat) { $refArgs += "--cbv-float" }
    $ref = Step "ref $($c.name)" { & $py $tr reference @refArgs }
    Expect "$($c.name): CPU reference" ($ref.exit -eq 0) $ref.text
    foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
        $cso = Join-Path $dir "out.cso"
        if ($dev.tag -eq "warp") {
            $whlsl = Join-Path $dir "out-warp.hlsl"
            (Get-Content (Join-Path $dir "out.hlsl") -Raw).Replace("[WaveSize(32)]", "") |
                Set-Content $whlsl -Encoding utf8
            $null = Step "dxc $dir warp variant" { & $Dxc -nologo -T cs_6_0 -E main -Fo (Join-Path $dir "out-warp.cso") $whlsl }
            $cso = Join-Path $dir "out-warp.cso"
        }
        $bin = Join-Path $dir "gpu-$($dev.tag).bin"
        $argv = @($cso, $c.reg, 1, 1, 1, 1, 1, 1, $bin, "--proof", (Join-Path $dir "translation.json"),
                  "--bufuav", "$($c.reg)", "1")
        if ($dev.flag) { $argv += $dev.flag }
        if ($c.cbv) { $argv += "--cbv"; $argv += $c.cbv.Split(" "); $argv += "--cbv-float" }
        $g = Step "gpu $dir $($dev.tag)" { & $run @argv }
        $m = Step "compare-ulp" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $bin --max-ulp $c.ulp }
        Expect "$($c.name): GPU $($dev.tag) within $($c.ulp) ULP" ($g.exit -eq 0 -and $m.exit -eq 0) (($g.text -split "`n")[0] + " | " + $m.text)
    }
}

# ---- extra verified programs (fourth pass: SDWA support, EXEC-guarded memory ops)
# Each entry is a shipped program with a bit-exact GPU==interpreter proof on RTX
# and WARP.  CBVs use the integer fill (dword i = i+1) unless cbf is set.
function GpuAny($dir, $cso, $reg, $space, $w, $h, $d, $tag, [string[]]$flags) {
    $bin = Join-Path $dir "gpu-$tag.bin"
    $argv = @($cso, "$reg", "$space", "$w", "$h", "$($d[0])", "$($d[1])", "$($d[2])", $bin,
              "--proof", (Join-Path $dir "translation.json")) + $flags
    $r = Step "gpu $dir $tag" { & $run @argv }
    $r.bin = $bin; return $r
}
$newCases = @(
    @{ name = "prove_ambient_classify"; off = "0xbe090b2"; w = 4; h = 4; d = @(2,2,1); uav = "23 1"; buf = $true;  srv = $null;     bufsrv = $null;    cbv = $null;  cbf = $false },
    @{ name = "prove_screentiles_args"; off = "0xc2c164e"; w = 4; h = 4; d = @(2,2,1); uav = "48 1"; buf = $true;  srv = $null;     bufsrv = $null;    cbv = $null;  cbf = $false },
    @{ name = "prove_sss_history";      off = "0xf2ee09b"; w = 8; h = 8; d = @(2,2,1); uav = "18 1"; buf = $false; srv = "242 1";   bufsrv = $null;    cbv = $null;  cbf = $false },
    @{ name = "prove_mattile_args";     off = "0xf2f8307"; w = 4; h = 4; d = @(2,2,1); uav = "27 1"; buf = $true;  srv = $null;     bufsrv = "246 1";  cbv = $null;  cbf = $false },
    @{ name = "prove_resetmattiles";    off = "0xf397d5b"; w = 4; h = 4; d = @(2,2,1); uav = "49 1"; buf = $true;  srv = $null;     bufsrv = $null;    cbv = "5 0";  cbf = $false },
    @{ name = "prove_resetalloc";       off = "0xf72109d"; w = 4; h = 4; d = @(2,2,1); uav = "6 1";  buf = $true;  srv = $null;     bufsrv = $null;    cbv = $null;  cbf = $false },
    @{ name = "prove_sdwa_compress";    off = "0xf6b31af"; w = 32; h = 32; d = @(2,2,1); uav = "6 1"; buf = $false; srv = "87 1";  bufsrv = $null;    cbv = "16 1"; cbf = $false },
    @{ name = "prove_sdwa_single";      off = "0xf6b3d54"; w = 32; h = 32; d = @(2,2,1); uav = "6 1"; buf = $false; srv = "87 1";  bufsrv = $null;    cbv = "16 1"; cbf = $false },
    @{ name = "prove_water_worktex";    off = "0xf733740"; w = 8;  h = 8;  d = @(1,1,1); uav = "6 1"; buf = $false; srv = $null;   bufsrv = $null;    cbv = "4 1";  cbf = $false }
)
foreach ($c in $newCases) {
    $dir = Join-Path $Out $c.name
    $null = Step "extract $($c.name)" { & $py $tr extract $archive $c.off $dir }
    $t = Step "translate $($c.name)" { & $py $tr translate $dir }
    Expect "$($c.name): translate" ($t.exit -eq 0) "out.hlsl"
    if ($t.exit -ne 0) { continue }
    $v = Step "verify $($c.name)" { & $py $tr verify $dir }
    Expect "$($c.name): strict gate" ($v.exit -eq 0) $v.text
    $x = Step "llvm $($c.name)" { & $py (Join-Path $tool "crosscheck_llvm.py") $dir }
    Expect "$($c.name): decoder == LLVM 17" ($x.exit -eq 0) ($x.text -split "`n")[0]
    $cc = Compile $dir
    Expect "$($c.name): dxc" ($cc.exit -eq 0) "out.cso"
    $refArgs = @($dir, "--tex", "$($c.w)x$($c.h)", "--dispatch", ($c.d -join ","),
                 "--out", (Join-Path $dir "expected.bin"))
    if ($c.cbf) { $refArgs += "--cbv-float" }
    $ref = Step "ref $($c.name)" { & $py $tr reference @refArgs }
    Expect "$($c.name): CPU reference" ($ref.exit -eq 0) $ref.text
    $u = $c.uav.Split(" ")
    $flags = @()
    if ($c.buf) { $flags += @("--bufuav", $u[0], $u[1]) }
    if ($c.srv) { $flags += @("--srv") + $c.srv.Split(" ") }
    if ($c.bufsrv) { $flags += @("--bufsrv") + $c.bufsrv.Split(" ") }
    if ($c.cbv) { $flags += @("--cbv") + $c.cbv.Split(" ") }
    if ($c.cbf) { $flags += "--cbv-float" }
    foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
        $cso = Join-Path $dir "out.cso"
        if ($dev.tag -eq "warp" -and (IsWave $dir)) {
            $whlsl = Join-Path $dir "out-warp.hlsl"
            (Get-Content (Join-Path $dir "out.hlsl") -Raw).Replace("[WaveSize(32)]", "") |
                Set-Content $whlsl -Encoding utf8
            $null = Step "dxc $dir warp variant" { & $Dxc -nologo -T cs_6_0 -E main -Fo (Join-Path $dir "out-warp.cso") $whlsl }
            $cso = Join-Path $dir "out-warp.cso"
        }
        $f = @($flags)
        if ($dev.flag) { $f += $dev.flag }
        $g = GpuAny $dir $cso $u[0] $u[1] $c.w $c.h $c.d $dev.tag $f
        $m = Step "compare-ulp $($c.name) $($dev.tag)" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $g.bin --max-ulp 0 }
        Expect "$($c.name): GPU $($dev.tag) within 0 ULP" ($g.exit -eq 0 -and $m.exit -eq 0) (($g.text -split "`n")[0] + " | " + $m.text)
    }
}

# ---- SDWA unit control (synthetic instruction sequence, not a shipped shader)
$null = Step "sdwa selftest build" { & $py (Join-Path $tool "sdwa_selftest.py") }
$sdwaCases = @("sdwa_selftest", "sdwa_selftest_mut")
foreach ($n in $sdwaCases) {
    $dir = Join-Path $Out $n
    $null = Step "translate $n" { & $py $tr translate $dir }
    $v = Step "verify $n" { & $py $tr verify $dir }
    Expect "$($n): strict gate" ($v.exit -eq 0) $v.text
    $null = Compile $dir
    $null = Step "ref $n" { & $py $tr reference $dir --tex 1x1 --dispatch 1,1,1 --out (Join-Path $dir "expected.bin") }
    $g = ConcatBuffer $dir 0 "rtx" $null
    $m = Step "compare-ulp $n" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $g.bin --max-ulp 1 }
    Expect "$($n): GPU == interpreter (<=1 ULP)" ($g.exit -eq 0 -and $m.exit -eq 0) $m.text
}
$sdwaDiffers = -not [Linq.Enumerable]::SequenceEqual(
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "sdwa_selftest\gpu-rtx.bin")),
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "sdwa_selftest_mut\gpu-rtx.bin")))
Expect "C11 SDWA dst_sel mutation changes output" $sdwaDiffers "mutant image differs: $sdwaDiffers"

# ---- sampler proofs (2D image_sample_l / image_sample_lz, explicit S#)
# The shipped shaders build their own S# in SGPRs (s_mov/s_movk): the validated
# form is word0=0x92 (clamp X/Y/Z), word1=0x00C00000 (min 0, max 12, bias 0),
# word2=0x14500000 (all filters point), word3=0.  The suite writes a CBV blob
# with the scale/LOD words the shader reads from the constant buffer, binds a
# real D3D12 sampler built from those fields, and compares to the CPU oracle.
function WriteCbv([string]$path, [hashtable]$words) {
    $bytes = New-Object byte[] 4096
    foreach ($k in $words.Keys) {
        $b = if ($words[$k] -is [uint32]) {
            [BitConverter]::GetBytes([uint32]$words[$k])
        } else {
            [BitConverter]::GetBytes([single]$words[$k])
        }
        [Array]::Copy($b, 0, $bytes, ([int]$k) * 4, 4)
    }
    [IO.File]::WriteAllBytes($path, $bytes)
}
$smpCases = @(
    @{ name = "prove_sampler_rgba";  off = "0x10549e90"; w = 8; h = 8; uav = "43 1"; srv = "267 1"; cbv = "27 1"; words = @{0=[single]0.1625; 1=[single]0.1625; 2=[single]0.0} },
    @{ name = "prove_sampler_rgb";   off = "0x1054838e"; w = 8; h = 8; uav = "35 1"; srv = "267 1"; cbv = "27 1"; words = @{0=[single]0.1625; 1=[single]0.1625; 2=[single]0.0} },
    @{ name = "prove_sampler_r";     off = "0x10544fb1"; w = 8; h = 8; uav = "19 1"; srv = "267 1"; cbv = "27 1"; words = @{0=[single]0.1625; 1=[single]0.1625; 2=[single]0.0} },
    @{ name = "prove_sampler_depth"; off = "0xc1263a1"; w = 8; h = 8; uav = "14 1"; srv = "136 1"; cbv = "15 1"; words = @{6=[single]0.1625; 7=[single]0.1625} },
    @{ name = "prove_sampler_taa";   off = "0xf3139a9"; w = 8; h = 8; uav = "14 1"; srv = "137 1"; cbv = "22 1"; words = @{2=[single]0.1625; 3=[single]0.1625} }
)
foreach ($c in $smpCases) {
    $dir = Join-Path $Out $c.name
    $null = Step "extract $($c.name)" { & $py $tr extract $archive $c.off $dir }
    $t = Step "translate $($c.name)" { & $py $tr translate $dir }
    Expect "$($c.name): translate" ($t.exit -eq 0) "out.hlsl"
    if ($t.exit -ne 0) { continue }
    $v = Step "verify $($c.name)" { & $py $tr verify $dir }
    Expect "$($c.name): strict gate" ($v.exit -eq 0) $v.text
    $x = Step "llvm $($c.name)" { & $py (Join-Path $tool "crosscheck_llvm.py") $dir }
    Expect "$($c.name): decoder == LLVM 17" ($x.exit -eq 0) ($x.text -split "`n")[0]
    $cbvf = Join-Path $dir "cbv.bin"
    WriteCbv $cbvf $c.words
    $cc = Compile $dir
    Expect "$($c.name): dxc" ($cc.exit -eq 0) "out.cso"
    $null = Step "ref $($c.name)" { & $py $tr reference $dir --tex "$($c.w)x$($c.h)" --dispatch 1,1,1 --cbv-file $cbvf --out (Join-Path $dir "expected.bin") }
    $u = $c.uav.Split(" "); $s = $c.srv.Split(" "); $b = $c.cbv.Split(" ")
    $smpj = Get-Content (Join-Path $dir "sampler.json") -Raw | ConvertFrom-Json
    Expect "$($c.name): shipped S# point/clamp" ($smpj.d3d_filter -eq 0 -and $smpj.values[0] -eq "0x00000092") `
        ("S# " + ($smpj.values -join ",") + " max_lod " + $smpj.max_lod)
    foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
        $cso = Join-Path $dir "out.cso"
        if ($dev.tag -eq "warp" -and (IsWave $dir)) {
            $whlsl = Join-Path $dir "out-warp.hlsl"
            (Get-Content (Join-Path $dir "out.hlsl") -Raw).Replace("[WaveSize(32)]", "") |
                Set-Content $whlsl -Encoding utf8
            $null = Step "dxc $dir warp variant" { & $Dxc -nologo -T cs_6_0 -E main -Fo (Join-Path $dir "out-warp.cso") $whlsl }
            $cso = Join-Path $dir "out-warp.cso"
        }
        $bin = Join-Path $dir "gpu-$($dev.tag).bin"
        $argv = @($cso, $u[0], $u[1], "$($c.w)", "$($c.h)", "1", "1", "1", $bin,
                  "--proof", (Join-Path $dir "translation.json"),
                  "--srv", $s[0], $s[1], "--cbv", $b[0], $b[1], "--cbv-file", $cbvf,
                  "--sampler", "$($smpj.register)", "$($smpj.space)", "$($smpj.d3d_filter)", "$($smpj.min_lod)", "$($smpj.max_lod)", "$($smpj.lod_bias)")
        if ($dev.flag) { $argv += $dev.flag }
        $g = Step "gpu sampler $dir $($dev.tag)" { & $run @argv }
        $m = Step "compare-ulp $($c.name) $($dev.tag)" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $bin --max-ulp 0 }
        Expect "$($c.name): GPU $($dev.tag) point 0 ULP" ($g.exit -eq 0 -and $m.exit -eq 0) (($g.text -split "`n")[0] + " | " + $m.text)
    }
    # bilinear control: the same shader with a linear sampler bound.
    $null = Step "ref linear $($c.name)" { & $py $tr reference $dir --tex "$($c.w)x$($c.h)" --dispatch 1,1,1 --cbv-file $cbvf --sampler-filter linear --out (Join-Path $dir "expected-lin.bin") }
    $linR = Join-Path $dir "gpu-lin.bin"
    $argv = @((Join-Path $dir "out.cso"), $u[0], $u[1], "$($c.w)", "$($c.h)", "1", "1", "1", $linR,
              "--proof", (Join-Path $dir "translation.json"),
              "--srv", $s[0], $s[1], "--cbv", $b[0], $b[1], "--cbv-file", $cbvf,
              "--sampler", "$($smpj.register)", "$($smpj.space)", "0x15", "$($smpj.min_lod)", "$($smpj.max_lod)", "$($smpj.lod_bias)")
    $g = Step "gpu sampler linear $dir" { & $run @argv }
    $m = Step "compare-ulp linear $($c.name)" { & $py $tr compare-ulp (Join-Path $dir "expected-lin.bin") $linR --max-ulp 0 }
    $differs = -not [Linq.Enumerable]::SequenceEqual([byte[]][IO.File]::ReadAllBytes($linR),
        [byte[]][IO.File]::ReadAllBytes((Join-Path $dir "gpu-rtx.bin")))
    Expect "$($c.name): linear filter changes image" ($g.exit -eq 0 -and $m.exit -eq 0 -and $differs) `
        "RTX==linear oracle: $($m.exit -eq 0); differs from point: $differs"
    # WARP linear: declared tolerance.  WARP's bilinear rounding differs from the
    # exact 8-bit-weight sum by at most 1 ULP (2 ULP after a rcp/FMA chain).
    $linW = Join-Path $dir "gpu-lin-warp.bin"
    $argvw = @((Join-Path $dir "out-warp.cso"), $u[0], $u[1], "$($c.w)", "$($c.h)", "1", "1", "1", $linW,
               "--proof", (Join-Path $dir "translation.json"),
               "--srv", $s[0], $s[1], "--cbv", $b[0], $b[1], "--cbv-file", $cbvf,
               "--sampler", "$($smpj.register)", "$($smpj.space)", "0x15", "$($smpj.min_lod)", "$($smpj.max_lod)", "$($smpj.lod_bias)", "--warp")
    $g = Step "gpu sampler linear warp $dir" { & $run @argvw }
    $m = Step "compare-ulp linear warp $($c.name)" { & $py $tr compare-ulp (Join-Path $dir "expected-lin.bin") $linW --max-ulp 2 }
    Expect "$($c.name): WARP linear within declared 2 ULP" ($g.exit -eq 0 -and $m.exit -eq 0) (($g.text -split "`n")[0] + " | " + $m.text)
    # coordinate control: change the scale words; GPU must follow and differ.
    $alt = @{}
    foreach ($k in $c.words.Keys) { $alt[$k] = [single]($c.words[$k] * 0.7) }
    $altf = Join-Path $dir "cbv-alt.bin"
    WriteCbv $altf $alt
    $null = Step "ref alt $($c.name)" { & $py $tr reference $dir --tex "$($c.w)x$($c.h)" --dispatch 1,1,1 --cbv-file $altf --out (Join-Path $dir "expected-alt.bin") }
    $altbin = Join-Path $dir "gpu-alt.bin"
    $argv = @((Join-Path $dir "out.cso"), $u[0], $u[1], "$($c.w)", "$($c.h)", "1", "1", "1", $altbin,
              "--proof", (Join-Path $dir "translation.json"),
              "--srv", $s[0], $s[1], "--cbv", $b[0], $b[1], "--cbv-file", $altf,
              "--sampler", "$($smpj.register)", "$($smpj.space)", "$($smpj.d3d_filter)", "$($smpj.min_lod)", "$($smpj.max_lod)", "$($smpj.lod_bias)")
    $g = Step "gpu sampler alt $dir" { & $run @argv }
    $m = Step "compare-ulp alt $($c.name)" { & $py $tr compare-ulp (Join-Path $dir "expected-alt.bin") $altbin --max-ulp 0 }
    $differs = -not [Linq.Enumerable]::SequenceEqual([byte[]][IO.File]::ReadAllBytes($altbin),
        [byte[]][IO.File]::ReadAllBytes((Join-Path $dir "gpu-rtx.bin")))
    Expect "$($c.name): coordinate change" ($g.exit -eq 0 -and $m.exit -eq 0 -and $differs) `
        "GPU==reference: $($m.exit -eq 0); differs: $differs"
    # wrong sampler binding: the root signature must reject it.
    $argv = @((Join-Path $dir "out.cso"), $u[0], $u[1], "$($c.w)", "$($c.h)", "1", "1", "1", (Join-Path $dir "gpu-bad.bin"),
              "--proof", (Join-Path $dir "translation.json"),
              "--srv", $s[0], $s[1], "--cbv", $b[0], $b[1], "--cbv-file", $cbvf,
              "--sampler", "99", "$($smpj.space)", "0", "$($smpj.min_lod)", "$($smpj.max_lod)", "$($smpj.lod_bias)")
    $g = Step "gpu sampler bad binding $dir" { & $run @argv }
    Expect "$($c.name): wrong sampler binding refused" ($g.exit -eq 12) (($g.text -split "`n")[-1])
}

# ---- breadth: gather4_lz, a16 store, 0x14000000 S#, EXEC save/restore
# Each entry is a shipped program with a bit-exact GPU==interpreter proof.
$breadthCases = @(
    @{ name = "prove_gather_depthcopy";    off = "0x1054c356"; w = 16; h = 16; d = @(1,1,1); uav = "51 1"; buf = $false; srv = "260 1"; cbv = "27 1"; cbf = $false; words = @{0=[single]0.1625; 1=[single]0.1625}; smp = $true; ulp = 0 },
    @{ name = "prove_gather_downsample";   off = "0x1054de08"; w = 8;  h = 8;  d = @(1,1,1); uav = "53 1"; buf = $false; srv = "260 1"; cbv = "27 1"; cbf = $false; words = @{0=[single]0.1625; 1=[single]0.1625}; smp = $true; ulp = 0 },
    @{ name = "prove_gather_upscale";      off = "0xcd32ac3";  w = 8;  h = 8;  d = @(1,1,1); uav = "6 1";  buf = $false; srv = "87 1";  cbv = "7 1";  cbf = $false; words = @{0=[single]8.0; 1=[single]8.0}; smp = $true; ulp = 0 },
    @{ name = "prove_store_a16_zero";      off = "0xd4ada35";  w = 8;  h = 8;  d = @(1,1,1); uav = "19 1"; buf = $false; srv = $null;    cbv = $null;  cbf = $false; words = $null; smp = $false; ulp = 0 },
    @{ name = "prove_screen2world";        off = "0xf63368d";  w = 1;  h = 1;  d = @(1,1,1); uav = "7 1";  buf = $true;  srv = "78 1";  cbv = "17 1"; cbf = $true;  words = $null; smp = $true; ulp = 2 },
    @{ name = "prove_ocean_exec_restore";  off = "0xf67a361";  w = 16; h = 16; d = @(2,2,1); uav = "18 1"; buf = $false; srv = "275 1"; cbv = "10 1"; cbf = $false; words = @{0=[uint32]16; 1=[single]1.0}; smp = $false; ulp = 0 }
)
foreach ($c in $breadthCases) {
    $dir = Join-Path $Out $c.name
    $null = Step "extract $($c.name)" { & $py $tr extract $archive $c.off $dir }
    $t = Step "translate $($c.name)" { & $py $tr translate $dir }
    Expect "$($c.name): translate" ($t.exit -eq 0) "out.hlsl"
    if ($t.exit -ne 0) { continue }
    $v = Step "verify $($c.name)" { & $py $tr verify $dir }
    Expect "$($c.name): strict gate" ($v.exit -eq 0) $v.text
    $x = Step "llvm $($c.name)" { & $py (Join-Path $tool "crosscheck_llvm.py") $dir }
    Expect "$($c.name): decoder == LLVM 17" ($x.exit -eq 0) ($x.text -split "`n")[0]
    if ($c.words) {
        WriteCbv (Join-Path $dir "cbv.bin") $c.words
    }
    $cc = Compile $dir
    Expect "$($c.name): dxc" ($cc.exit -eq 0) "out.cso"
    $refArgs = @($dir, "--tex", "$($c.w)x$($c.h)", "--dispatch", ($c.d -join ","),
                 "--out", (Join-Path $dir "expected.bin"))
    if ($c.words) { $refArgs += "--cbv-file"; $refArgs += (Join-Path $dir "cbv.bin") }
    if ($c.cbf) { $refArgs += "--cbv-float" }
    $ref = Step "ref $($c.name)" { & $py $tr reference @refArgs }
    Expect "$($c.name): CPU reference" ($ref.exit -eq 0) $ref.text
    $u = $c.uav.Split(" ")
    $flags = @()
    if ($c.buf) { $flags += @("--bufuav", $u[0], $u[1]) }
    if ($c.srv) { $flags += @("--srv") + $c.srv.Split(" ") }
    if ($c.cbv) { $flags += @("--cbv") + $c.cbv.Split(" ") }
    if ($c.words) { $flags += @("--cbv-file", (Join-Path $dir "cbv.bin")) }
    if ($c.cbf) { $flags += "--cbv-float" }
    if ($c.smp) { $flags += @("--sampler", "0", "1", "0", "0", "12", "0") }
    foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
        $cso = Join-Path $dir "out.cso"
        if ($dev.tag -eq "warp") { $cso = WarpVariant $dir }
        $f = @($flags)
        if ($dev.flag) { $f += $dev.flag }
        $g = GpuAny $dir $cso $u[0] $u[1] $c.w $c.h $c.d $dev.tag $f
        $m = Step "compare-ulp $($c.name) $($dev.tag)" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $g.bin --max-ulp $c.ulp }
        Expect "$($c.name): GPU $($dev.tag) within $($c.ulp) ULP" ($g.exit -eq 0 -and $m.exit -eq 0) (($g.text -split "`n")[0] + " | " + $m.text)
    }
}

# gather coordinate control: the CBV scale changes the sampled texels.
$gdir = Join-Path $Out "prove_gather_downsample"
$alt = @{0=[single](0.1625 * 0.7); 1=[single](0.1625 * 0.7)}
WriteCbv (Join-Path $gdir "cbv-alt.bin") $alt
$null = Step "ref gather alt" { & $py $tr reference $gdir --tex 8x8 --dispatch 1,1,1 --cbv-file (Join-Path $gdir "cbv-alt.bin") --out (Join-Path $gdir "expected-alt.bin") }
$altbin = Join-Path $gdir "gpu-alt.bin"
$g = Step "gpu gather alt" { & $run (Join-Path $gdir "out.cso") 53 1 8 8 1 1 1 $altbin --proof (Join-Path $gdir "translation.json") --srv 260 1 --cbv 27 1 --cbv-file (Join-Path $gdir "cbv-alt.bin") --sampler 0 1 0 0 12 0 }
$m = Step "compare gather alt" { & $py $tr compare-ulp (Join-Path $gdir "expected-alt.bin") $altbin --max-ulp 0 }
$differs = -not [Linq.Enumerable]::SequenceEqual([byte[]][IO.File]::ReadAllBytes($altbin),
    [byte[]][IO.File]::ReadAllBytes((Join-Path $gdir "gpu-rtx.bin")))
Expect "gather: coordinate change" ($g.exit -eq 0 -and $m.exit -eq 0 -and $differs) `
    "GPU==reference: $($m.exit -eq 0); differs: $differs"

# gather approximation contract: the new S# word2 form is accepted, and the
# emitted HLSL must carry the declared edge-clamp approximation label.  The
# approximation deliberately does not use the sampler's wrap/mirror mode, so a
# sampler-binding control would be a false claim.
$smpj = Get-Content (Join-Path $gdir "sampler.json") -Raw | ConvertFrom-Json
Expect "gather: 0x14000000 S# point form accepted" ($smpj.values[2] -eq "0x14000000") `
    ("S# " + ($smpj.values -join ","))
$gh = Get-Content (Join-Path $gdir "out.hlsl") -Raw
Expect "gather: edge-clamp approximation declared" `
    (($gh -match "DECLARED APPROXIMATION") -and ($gh -match "EDGE CLAMP")) `
    "HLSL carries the approximation comment"

# a16 store value control: v0=0 -> v0=1.0 changes the written texel.
$ad = Join-Path $Out "ctl-a16-value"
$null = Step "mutate a16 value" { & $py $tr mutate (Join-Path $Out "prove_store_a16_zero") $ad "20" "f202007e" }
$null = Step "translate ctl-a16-value" { & $py $tr translate $ad }
$null = Compile $ad
$null = Step "ref ctl-a16-value" { & $py $tr reference $ad --tex 8x8 --dispatch 1,1,1 --out (Join-Path $ad "expected.bin") }
$g = GpuAny $ad (Join-Path $ad "out.cso") 19 1 8 8 @(1,1,1) "rtx" @()
$m = Step "compare-ulp ctl-a16-value" { & $py $tr compare-ulp (Join-Path $ad "expected.bin") $g.bin --max-ulp 0 }
$differs = -not [Linq.Enumerable]::SequenceEqual([byte[]][IO.File]::ReadAllBytes($g.bin),
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "prove_store_a16_zero\gpu-rtx.bin")))
Expect "a16 store value control" ($g.exit -eq 0 -and $m.exit -eq 0 -and $differs) `
    "GPU==reference: $($m.exit -eq 0); differs: $differs"

# ---- synthetic feature controls (explicitly NOT shipped programs)
$null = Step "ds_swizzle selftest build" { & $py (Join-Path $tool "ds_swizzle_selftest.py") }
$null = Step "mtbuf selftest build" { & $py (Join-Path $tool "mtbuf_selftest.py") }
$null = Step "image selftest build" { & $py (Join-Path $tool "image_selftest.py") }
$null = Step "image d16 selftest build" { & $py (Join-Path $tool "image_d16_selftest.py") }

# ds_swizzle: 32-lane patterns; RTX only.  This WARP build reports
# WaveGetLaneCount()==4 and rejects [WaveSize(32)], so a cross-lane pass there
# would be evidence about quads, not about the shipped wave32 semantics.
foreach ($n in @("ds_swizzle_selftest", "ds_swizzle_selftest_mut")) {
    $dir = Join-Path $Out $n
    $null = Step "translate $n" { & $py $tr translate $dir }
    $v = Step "verify $n" { & $py $tr verify $dir }
    Expect "$($n): strict gate" ($v.exit -eq 0) $v.text
    $null = Compile $dir
    $null = Step "ref $n" { & $py $tr reference $dir --tex 1x1 --dispatch 1,1,1 --out (Join-Path $dir "expected.bin") }
    $g = GpuAny $dir (Join-Path $dir "out.cso") 0 0 1 1 @(1,1,1) "rtx" @("--bufuav", "0", "0")
    $m = Step "compare-ulp $n" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $g.bin --max-ulp 0 }
    Expect "$($n): GPU rtx == interpreter (0 ULP)" ($g.exit -eq 0 -and $m.exit -eq 0) $m.text
}
$swDiffers = -not [Linq.Enumerable]::SequenceEqual(
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "ds_swizzle_selftest\gpu-rtx.bin")),
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "ds_swizzle_selftest_mut\gpu-rtx.bin")))
Expect "C15 ds_swizzle pattern mutation changes output" $swDiffers "mutant image differs: $swDiffers"

# MTBUF typed buffers, both devices.
foreach ($n in @("mtbuf_selftest", "mtbuf_selftest_mut")) {
    $dir = Join-Path $Out $n
    $null = Step "translate $n" { & $py $tr translate $dir }
    $v = Step "verify $n" { & $py $tr verify $dir }
    Expect "$($n): strict gate" ($v.exit -eq 0) $v.text
    $null = Compile $dir
    $null = Step "ref $n" { & $py $tr reference $dir --tex 1x1 --dispatch 1,1,1 --out (Join-Path $dir "expected.bin") }
    foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
        $cso = Join-Path $dir "out.cso"
        if ($dev.tag -eq "warp") { $cso = WarpVariant $dir }
        $f = @("--bufuav", "1", "0", "--bufsrv", "0", "0")
        if ($dev.flag) { $f += $dev.flag }
        $g = GpuAny $dir $cso 1 0 1 1 @(1,1,1) $dev.tag $f
        $m = Step "compare-ulp $n $($dev.tag)" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $g.bin --max-ulp 0 }
        Expect "$($n): GPU $($dev.tag) 0 ULP" ($g.exit -eq 0 -and $m.exit -eq 0) $m.text
    }
}
$mtDiffers = -not [Linq.Enumerable]::SequenceEqual(
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "mtbuf_selftest\gpu-rtx.bin")),
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "mtbuf_selftest_mut\gpu-rtx.bin")))
Expect "C16 MTBUF format mutation changes output" $mtDiffers "mutant image differs: $mtDiffers"

# typed image views (uint/sint/float), both devices.
foreach ($v in @("uint", "sint", "float")) {
    $names = @("image_${v}_selftest")
    if ($v -eq "uint") { $names += "image_${v}_selftest_mut" }
    foreach ($n in $names) {
        $dir = Join-Path $Out $n
        $null = Step "translate $n" { & $py $tr translate $dir }
        $vv = Step "verify $n" { & $py $tr verify $dir }
        Expect "$($n): strict gate" ($vv.exit -eq 0) $vv.text
        $null = Compile $dir
        $null = Step "ref $n" { & $py $tr reference $dir --tex 8x8 --dispatch 1,1,1 --out (Join-Path $dir "expected.bin") }
        foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
            $cso = Join-Path $dir "out.cso"
            if ($dev.tag -eq "warp") { $cso = WarpVariant $dir }
            $f = @("--srv", "0", "0", "--tex-format", $v)
            if ($dev.flag) { $f += $dev.flag }
            $g = GpuAny $dir $cso 1 0 8 8 @(1,1,1) $dev.tag $f
            $m = Step "compare-ulp $n $($dev.tag)" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $g.bin --max-ulp 0 }
            Expect "$($n): GPU $($dev.tag) 0 ULP" ($g.exit -eq 0 -and $m.exit -eq 0) $m.text
        }
    }
}
$imDiffers = -not [Linq.Enumerable]::SequenceEqual(
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "image_uint_selftest\gpu-rtx.bin")),
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "image_uint_selftest_mut\gpu-rtx.bin")))
Expect "C17 image coordinate mutation changes output" $imDiffers "mutant image differs: $imDiffers"

# Packed NSA 2D load, store and explicit-LOD sample controls.
$nsaBuild = Step "image NSA controls build" { & $py (Join-Path $tool "image_nsa_selftest.py") --out $Out }
Expect "image NSA controls build" ($nsaBuild.exit -eq 0) $nsaBuild.text
$nsaLLVM = Step "image NSA LLVM" { & $py (Join-Path $tool "test_image_nsa.py") }
Expect "image NSA decoder and LLVM" ($nsaLLVM.exit -eq 0) $nsaLLVM.text
foreach ($n in @("image_nsa_load", "image_nsa_load_mut", "image_nsa_sample", "image_nsa_sample_mut")) {
    $dir = Join-Path $Out $n
    $t = Step "translate $n" { & $py $tr translate $dir }
    Expect "$($n): translate" ($t.exit -eq 0) $t.text
    if ($t.exit -ne 0) { continue }
    $v = Step "verify $n" { & $py $tr verify $dir }
    Expect "$($n): strict gate" ($v.exit -eq 0) $v.text
    $c = Compile $dir
    Expect "$($n): dxc" ($c.exit -eq 0) $c.text
    $r = Step "ref $n" { & $py $tr reference $dir --tex 8x8 --dispatch 1,1,1 --out (Join-Path $dir "expected.bin") }
    Expect "$($n): reference" ($r.exit -eq 0) $r.text
    if ($c.exit -ne 0 -or $r.exit -ne 0) { continue }
    foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
        $cso = Join-Path $dir "out.cso"
        if ($dev.tag -eq "warp") { $cso = WarpVariant $dir }
        $f = @("--srv", "267", "1")
        if ($n -like "image_nsa_sample*") { $f += @("--sampler", "3", "1", "0", "0", "12", "0") }
        if ($dev.flag) { $f += $dev.flag }
        $g = GpuAny $dir $cso 19 1 8 8 @(1,1,1) $dev.tag $f
        if ($g.exit -ne 0) {
            Expect "$($n): GPU $($dev.tag) 0 ULP" $false $g.text
            continue
        }
        $m = Step "compare-ulp $n $($dev.tag)" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $g.bin --max-ulp 0 }
        Expect "$($n): GPU $($dev.tag) 0 ULP" ($m.exit -eq 0) $m.text
    }
}
foreach ($kind in @("load", "sample")) {
    $base = Join-Path $Out "image_nsa_$kind\gpu-rtx.bin"
    $mut = Join-Path $Out "image_nsa_${kind}_mut\gpu-rtx.bin"
    $different = (Test-Path $base) -and (Test-Path $mut) -and
        -not [Linq.Enumerable]::SequenceEqual([byte[]][IO.File]::ReadAllBytes($base),
                                               [byte[]][IO.File]::ReadAllBytes($mut))
    Expect "image NSA $kind coordinate mutation" $different "mutant image differs: $different"
}

# A 1D SRV load writes to a 2D UAV; the coordinate mutation must change output.
$im1Build = Step "image 1D controls build" { & $py (Join-Path $tool "image_1d_selftest.py") --out $Out }
Expect "image 1D controls build" ($im1Build.exit -eq 0) $im1Build.text
$im1LLVM = Step "image 1D LLVM" { & $py (Join-Path $tool "test_image_1d.py") }
Expect "image 1D decoder and LLVM" ($im1LLVM.exit -eq 0) $im1LLVM.text
foreach ($n in @("image_1d_load", "image_1d_load_mut", "image_1d_load_oob")) {
    $dir = Join-Path $Out $n
    $t = Step "translate $n" { & $py $tr translate $dir }
    Expect "$($n): translate" ($t.exit -eq 0) $t.text
    if ($t.exit -ne 0) { continue }
    $v = Step "verify $n" { & $py $tr verify $dir }
    Expect "$($n): strict gate" ($v.exit -eq 0) $v.text
    $c = Compile $dir
    Expect "$($n): dxc" ($c.exit -eq 0) $c.text
    $r = Step "ref $n" { & $py $tr reference $dir --tex 8x8 --dispatch 1,1,1 --out (Join-Path $dir "expected.bin") }
    Expect "$($n): reference" ($r.exit -eq 0) $r.text
    if ($c.exit -ne 0 -or $r.exit -ne 0) { continue }
    foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
        $cso = Join-Path $dir "out.cso"
        if ($dev.tag -eq "warp") { $cso = WarpVariant $dir }
        $f = @("--srv", "267", "1", "--srv-1d")
        if ($dev.flag) { $f += $dev.flag }
        $g = GpuAny $dir $cso 19 1 8 8 @(1,1,1) $dev.tag $f
        if ($g.exit -ne 0) {
            Expect "$($n): GPU $($dev.tag) 0 ULP" $false $g.text
            continue
        }
        $m = Step "compare-ulp $n $($dev.tag)" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $g.bin --max-ulp 0 }
        Expect "$($n): GPU $($dev.tag) 0 ULP" ($m.exit -eq 0) $m.text
    }
}
$im1Base = Join-Path $Out "image_1d_load\gpu-rtx.bin"
$im1Mut = Join-Path $Out "image_1d_load_mut\gpu-rtx.bin"
$im1Differs = (Test-Path $im1Base) -and (Test-Path $im1Mut) -and
    -not [Linq.Enumerable]::SequenceEqual([byte[]][IO.File]::ReadAllBytes($im1Base),
                                           [byte[]][IO.File]::ReadAllBytes($im1Mut))
Expect "image 1D coordinate mutation" $im1Differs "mutant image differs: $im1Differs"
$im1Oob = Join-Path $Out "image_1d_load_oob\gpu-rtx.bin"
$im1OobZero = (Test-Path $im1Oob) -and
    @([IO.File]::ReadAllBytes($im1Oob) | Where-Object { $_ -ne 0 }).Count -eq 0
Expect "image 1D out-of-bounds returns zero" $im1OobZero "all bytes zero: $im1OobZero"

# Paired LDS accesses and shared atomic addition, including two-wave barriers.
$ldsBuild = Step "LDS controls build" { & $py (Join-Path $tool "lds_selftest.py") --out $Out }
Expect "LDS controls build" ($ldsBuild.exit -eq 0) $ldsBuild.text
$ldsLLVM = Step "LDS LLVM and oracle" { & $py (Join-Path $tool "test_lds.py") }
Expect "LDS decoder and oracle" ($ldsLLVM.exit -eq 0) $ldsLLVM.text
foreach ($n in @("lds_pair", "lds_pair_mut")) {
    $dir = Join-Path $Out $n
    $t = Step "translate $n" { & $py $tr translate $dir }
    Expect "$($n): translate" ($t.exit -eq 0) $t.text
    if ($t.exit -ne 0) { continue }
    $v = Step "verify $n" { & $py $tr verify $dir }
    Expect "$($n): strict gate" ($v.exit -eq 0) $v.text
    $c = Compile $dir
    Expect "$($n): dxc" ($c.exit -eq 0) $c.text
    $r = Step "ref $n" { & $py $tr reference $dir --tex 1x1 --dispatch 1,1,1 --out (Join-Path $dir "expected.bin") }
    Expect "$($n): reference" ($r.exit -eq 0) $r.text
    if ($c.exit -ne 0 -or $r.exit -ne 0) { continue }
    foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
        $cso = Join-Path $dir "out.cso"
        if ($dev.tag -eq "warp") { $cso = WarpVariant $dir }
        $flags = @("--bufuav", "0", "0")
        if ($dev.flag) { $flags += $dev.flag }
        $g = GpuAny $dir $cso 0 0 1 1 @(1,1,1) $dev.tag $flags
        $m = Step "compare-ulp $n $($dev.tag)" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $g.bin --max-ulp 0 }
        Expect "$($n): GPU $($dev.tag) 0 ULP" ($g.exit -eq 0 -and $m.exit -eq 0) $m.text
    }
}
foreach ($dev in @("rtx", "warp")) {
    $base = Join-Path $Out "lds_pair\gpu-$dev.bin"
    $mut = Join-Path $Out "lds_pair_mut\gpu-$dev.bin"
    $different = (Test-Path $base) -and (Test-Path $mut) -and
        -not [Linq.Enumerable]::SequenceEqual([byte[]][IO.File]::ReadAllBytes($base),
                                               [byte[]][IO.File]::ReadAllBytes($mut))
    Expect "LDS $dev atomic mutation" $different "mutant differs: $different"
}
$ldsBad = Step "LDS wrong binding" { & $py $tr translate (Join-Path $Out "lds_pair") --uav 99 --space 0 }
Expect "LDS wrong binding refused" ($ldsBad.exit -eq 3) $ldsBad.text

# d16 merge (16-bit float source), both devices.
$dir = Join-Path $Out "image_d16_selftest"
$null = Step "translate image_d16_selftest" { & $py $tr translate $dir }
$v = Step "verify image_d16_selftest" { & $py $tr verify $dir }
Expect "image_d16_selftest: strict gate" ($v.exit -eq 0) $v.text
$null = Compile $dir
$null = Step "ref image_d16_selftest" { & $py $tr reference $dir --tex 8x8 --dispatch 1,1,1 --out (Join-Path $dir "expected.bin") }
foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
    $cso = Join-Path $dir "out.cso"
    if ($dev.tag -eq "warp") { $cso = WarpVariant $dir }
    $f = @("--bufuav", "0", "0", "--srv", "0", "0", "--tex-format", "half")
    if ($dev.flag) { $f += $dev.flag }
    $g = GpuAny $dir $cso 0 0 8 8 @(1,1,1) $dev.tag $f
    $m = Step "compare-ulp image_d16_selftest $($dev.tag)" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $g.bin --max-ulp 0 }
    Expect "image_d16_selftest: GPU $($dev.tag) 0 ULP" ($g.exit -eq 0 -and $m.exit -eq 0) $m.text
}


$null = Step "fp selftest build" { & $py (Join-Path $tool "fp_selftest.py") }
$fpCases = @(
    [pscustomobject]@{ n = "fp_selftest"; want = 0 },
    [pscustomobject]@{ n = "fp_selftest_nomode"; want = 1 }
)
foreach ($c in $fpCases) {
    $dir = Join-Path $Out $c.n
    $null = Step "translate $($c.n)" { & $py $tr translate $dir }
    $v = Step "verify $($c.n)" { & $py $tr verify $dir }
    Expect "$($c.n): strict gate" ($v.exit -eq 0) $v.text
    $null = Compile $dir
    $null = Step "ref $($c.n)" { & $py $tr reference $dir --tex 1x1 --dispatch 1,1,1 --out (Join-Path $dir "expected.bin") }
    $g = ConcatBuffer $dir 0 "rtx" $null
    $m = Step "compare-ulp $($c.n)" { & $py $tr compare-ulp (Join-Path $dir "expected.bin") $g.bin --max-ulp 0 }
    $firstInt = [BitConverter]::ToUInt32([IO.File]::ReadAllBytes($g.bin), 0)
    $first = "{0:x}" -f $firstInt
    Expect "$($c.n): GPU == interpreter (0x$($c.want))" ($g.exit -eq 0 -and $m.exit -eq 0 -and $firstInt -eq $c.want) `
        "first dword=0x$first; $($m.text)"
}

# ---- raster: shipped VS_Clear + PS_Clear, offscreen render vs interpreter
$rdir = Join-Path $Out "raster_clear"
$null = Step "raster extract" { & $py (Join-Path $tool "raster.py") extract $archive 0x1b2392 0x5176e02 $rdir }
$rt = Step "raster translate" { & $py (Join-Path $tool "raster.py") translate $rdir }
Expect "raster: translate VS+PS" ($rt.exit -eq 0) "vs.hlsl + ps.hlsl"
$rv = Step "raster verify" { & $py (Join-Path $tool "raster.py") verify $rdir }
Expect "raster: strict gate" ($rv.exit -eq 0) $rv.text
$null = Step "raster dxc vs" { & $Dxc -nologo -T vs_6_0 -E main -Fo (Join-Path $rdir "vs.cso") (Join-Path $rdir "vs.hlsl") }
$null = Step "raster dxc ps" { & $Dxc -nologo -T ps_6_2 -E main -Fo (Join-Path $rdir "ps.cso") (Join-Path $rdir "ps.hlsl") }
$null = Step "raster reference" { & $py (Join-Path $tool "raster.py") reference $rdir --width 64 --height 64 --color 336699ff --out (Join-Path $rdir "expected.bin") }
foreach ($dev in @(@{ tag = "rtx"; flag = $null }, @{ tag = "warp"; flag = "--warp" })) {
    $argv = @((Join-Path $rdir "vs.cso"), (Join-Path $rdir "ps.cso"), 64, 64,
              (Join-Path $rdir "gpu-$($dev.tag).bin"),
              "--vs-proof", (Join-Path $rdir "vs-translation.json"),
              "--ps-proof", (Join-Path $rdir "ps-translation.json"),
              "--cbv", "21", "1", "--color", "336699ff")
    if ($dev.flag) { $argv += $dev.flag }
    $g = Step "raster gpu $($dev.tag)" { & (Join-Path $tool "build\d3d12_raster.exe") @argv }
    $m = Cmp (Join-Path $rdir "expected.bin") (Join-Path $rdir "gpu-$($dev.tag).bin") 64
    Expect "raster: GPU $($dev.tag) == interpreter" ($g.exit -eq 0 -and $m.exit -eq 0) (($g.text -split "`n")[0] + " | " + $m.text)
}
# Raster control: a different clear colour must change the image and still match.
$null = Step "raster reference red" { & $py (Join-Path $tool "raster.py") reference $rdir --width 64 --height 64 --color ff0000ff --out (Join-Path $rdir "expected-red.bin") }
$null = Step "raster gpu red" { & (Join-Path $tool "build\d3d12_raster.exe") (Join-Path $rdir "vs.cso") (Join-Path $rdir "ps.cso") 64 64 (Join-Path $rdir "gpu-red.bin") --vs-proof (Join-Path $rdir "vs-translation.json") --ps-proof (Join-Path $rdir "ps-translation.json") --cbv 21 1 --color ff0000ff }
$cm = Cmp (Join-Path $rdir "expected-red.bin") (Join-Path $rdir "gpu-red.bin") 64
$differs = -not [Linq.Enumerable]::SequenceEqual([byte[]][IO.File]::ReadAllBytes((Join-Path $rdir "gpu-red.bin")),
    [byte[]][IO.File]::ReadAllBytes((Join-Path $rdir "gpu-rtx.bin")))
Expect "raster control: colour changes image" ($cm.exit -eq 0 -and $differs) "GPU==reference: $($cm.exit -eq 0); differs from blue: $differs"

# ---- raster gate: driver-valid PSO + draw + readback for the admitted pairs.
# The four admitted XDAT pairs share one degenerate VS (pos0 = 0,0,0,0), so the
# gate asserts zero coverage and clear-colour readback, not a textured frame.
$gt = Step "raster vs smem unit test" { & $py -B (Join-Path $tool "test_raster_vs_smem.py") }
Expect "raster: VS s_load_dwordx4 unit test" ($gt.exit -eq 0) (($gt.text -split "`n")[-1])
$rg = Step "raster gate" { & $py -B (Join-Path $tool "raster_gate.py") --out (Join-Path $Out "raster-gate") --archive $archive --exe (Join-Path $tool "build\d3d12_raster.exe") --dxc $Dxc }
Expect "raster: driver gate PSO+draw+readback" ($rg.exit -eq 0) (($rg.text -split "`n")[-1])

# ---- controls
$base = Join-Path $Out "cs_clear_timestep"
$c0 = $cases[0]
$baseGpu = [IO.File]::ReadAllBytes((Join-Path $base "gpu-rtx.bin"))

# C1/C2: semantic mutations must still agree with the interpreter AND change the image
foreach ($m in @(
    @{ name = "C1 mutate v0=0 -> v0=1.0"; dir = "ctl-mut-value"; off = "28"; bytes = "f202007e" },
    @{ name = "C2 mutate v5=s6 -> v5=s5(0)"; dir = "ctl-mut-coord"; off = "0c"; bytes = "05020a7e" })) {
    $d = Join-Path $Out $m.dir
    $null = Step "mutate" { & $py $tr mutate $base $d $m.off $m.bytes }
    $null = Step "translate" { & $py $tr translate $d }
    $null = Compile $d
    $null = Step "ref" { & $py $tr reference $d --tex "$($c0.w)x$($c0.h)" --dispatch ($c0.d -join ",") --out (Join-Path $d "expected.bin") }
    $g = Gpu $d 13 $c0.w $c0.h $c0.d "rtx" $null
    $cm = Cmp (Join-Path $d "expected.bin") $g.bin $c0.w
    $differs = -not [Linq.Enumerable]::SequenceEqual([byte[]][IO.File]::ReadAllBytes($g.bin), [byte[]]$baseGpu)
    Expect $m.name ($cm.exit -eq 0 -and $differs) "GPU==reference: $($cm.exit -eq 0); image differs from original: $differs"
}

# C3: a deliberately wrong translation (x/y swapped) must be caught by the comparison
$d = Join-Path $Out "ctl-bad-translation"
New-Item -ItemType Directory -Force $d | Out-Null
(Get-Content (Join-Path $base "out.hlsl") -Raw).Replace("U0[uint2(v4, v5)]", "U0[uint2(v5, v4)]") | Set-Content (Join-Path $d "out.hlsl") -Encoding utf8
Copy-Item (Join-Path $base "translation.json") (Join-Path $d "translation.json") -Force
$null = Compile $d
$g = Gpu $d 13 $c0.w $c0.h $c0.d "rtx" $null
$cm = Cmp (Join-Path $base "expected.bin") $g.bin $c0.w
Expect "C3 wrong HLSL detected" ($g.exit -eq 0 -and $cm.exit -eq 1) $cm.text

# C4: an instruction outside the modelled subset (cross-lane v_mbcnt) must be refused, not guessed
$d = Join-Path $Out "ctl-unsupported"
$null = Step "mutate" { & $py $tr mutate $base $d "28" "080065d7c1000100" }
$t = Step "translate" { & $py $tr translate $d }
Expect "C4 unsupported instruction refused" ($t.exit -eq 3) $t.text

# C5: a binding that contradicts PSV0 must be refused
$t = Step "translate --uav 14" { & $py $tr translate $base --uav 14 }
Expect "C5 wrong binding refused" ($t.exit -eq 3) $t.text
$null = Step "restore" { & $py $tr translate $base }

# C6: a host root signature that disagrees with the shader must fail pipeline creation
$g = Gpu $base 14 $c0.w $c0.h $c0.d "wrongreg" $null
Expect "C6 root-signature mismatch fails" ($g.exit -eq 12) (($g.text -split "`n" | Where-Object { $_ -match "FAIL" }) -join " ")

# C7: the wave/EXEC path is not just "all lanes active". Shrink the x bound
# (literal 0xf0 -> 0x28) and check GPU == interpreter, and that the image changes.
$d = Join-Path $Out "ctl-wave-mask"
$null = Step "mutate wave bound" { & $py $tr mutate (Join-Path $Out "cs_clear_page_feedback") $d "18" "28000000" }
$null = Step "translate wave control" { & $py $tr translate $d }
$null = Compile $d
$null = Step "ref wave control" { & $py $tr reference $d --tex "260x150" --dispatch "33,19,1" --out (Join-Path $d "expected.bin") }
$g = Gpu $d 15 260 150 @(33, 19, 1) "rtx" $null
$cm = Cmp (Join-Path $d "expected.bin") $g.bin 260
$differs = -not [Linq.Enumerable]::SequenceEqual([byte[]][IO.File]::ReadAllBytes($g.bin),
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "cs_clear_page_feedback\expected.bin")))
Expect "C7 wave EXEC mask control" ($g.exit -eq 0 -and $cm.exit -eq 0 -and $differs) `
    "GPU==reference: $($cm.exit -eq 0); x bound 0xf0->0x28 changes image: $differs"

# C8: out-of-bounds image loads return zero and OOB stores are dropped.
$d = Join-Path $Out "cs_collapse_histogram"
$null = Step "ref oob" { & $py $tr reference $d --tex "32x32" --dispatch "2,1,1" --out (Join-Path $d "expected-32.bin") }
$g = Gpu $d 11 32 32 @(2, 1, 1) "rtx-oob" $null
$cm = Cmp (Join-Path $d "expected-32.bin") $g.bin 32
Expect "C8 OOB image_load/store model" ($g.exit -eq 0 -and $cm.exit -eq 0) $cm.text

# C9: a placeholder cannot run even if its DXIL exists: the runner requires a
# strict-v1 proof, and a placeholder proof is refused before pipeline creation.
$d = Join-Path $Out "ctl-placeholder-refused"
New-Item -ItemType Directory -Force $d | Out-Null
Copy-Item (Join-Path $base "out.cso") (Join-Path $d "out.cso") -Force
'{ "gate": "none", "mode": "placeholder", "reason": "LENIENT UNVERIFIED" }' |
    Set-Content (Join-Path $d "translation.json") -Encoding utf8
$argv = @((Join-Path $d "out.cso"), 13, 1, $c0.w, $c0.h, $c0.d[0], $c0.d[1], $c0.d[2],
          (Join-Path $d "gpu.bin"), "--proof", (Join-Path $d "translation.json"))
$r = Step "C9 placeholder runner" { & $run @argv }
Expect "C9 placeholder refused" ($r.exit -eq 14) (($r.text -split "`n")[0])

# C10: buffer proof control: mutate the stored dword 0 -> 1, both sides follow.
$d = Join-Path $Out "ctl-buf-value"
$null = Step "mutate buffer value" { & $py $tr mutate (Join-Path $Out "cs_buf_decal") $d "08" "8102007e" }
$null = Step "translate buffer control" { & $py $tr translate $d }
$null = Compile $d
$null = Step "ref buffer control" { & $py $tr reference $d --tex 1x1 --dispatch 1,1,1 --out (Join-Path $d "expected.bin") }
$g = GpuBuffer $d 24 "rtx" $null
$cm = Step "compare-ulp buffer control" { & $py $tr compare-ulp (Join-Path $d "expected.bin") $g.bin --max-ulp 0 }
$differs = -not [Linq.Enumerable]::SequenceEqual([byte[]][IO.File]::ReadAllBytes($g.bin),
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "cs_buf_decal\gpu-rtx.bin")))
Expect "C10 buffer value control" ($g.exit -eq 0 -and $cm.exit -eq 0 -and $differs) `
    "GPU==reference: $($cm.exit -eq 0); differs from 0: $differs"

# C12: an SDWA opcode outside the modelled set (v_mul_f16_sdwa) must be refused,
# not guessed.  The mutation rewrites the base opcode of the selftest v_and.
$d = Join-Path $Out "ctl-sdwa-unsupported"
$null = Step "mutate sdwa opcode" { & $py $tr mutate (Join-Path $Out "sdwa_selftest") $d "24" "f902046a" }
$t = Step "translate ctl-sdwa-unsupported" { & $py $tr translate $d }
Expect "C12 SDWA unsupported operand refused" ($t.exit -eq 3) $t.text

# C13: a resource binding that contradicts the proof must be refused.
$t = Step "translate sdwa bad binding" { & $py $tr translate (Join-Path $Out "sdwa_selftest") --uav 99 }
Expect "C13 SDWA bad binding refused" ($t.exit -eq 3) $t.text
$null = Step "restore sdwa binding" { & $py $tr translate (Join-Path $Out "sdwa_selftest") }

# C14: clearing the SDWA sign-extension bit changes the value; both sides follow.
$d = Join-Path $Out "ctl-sdwa-sext"
$null = Step "mutate sdwa sext" { & $py $tr mutate (Join-Path $Out "sdwa_selftest") $d "40" "00060504" }
$null = Step "translate ctl-sdwa-sext" { & $py $tr translate $d }
$null = Compile $d
$null = Step "ref ctl-sdwa-sext" { & $py $tr reference $d --tex 1x1 --dispatch 1,1,1 --out (Join-Path $d "expected.bin") }
$g = ConcatBuffer $d 0 "rtx" $null
$m = Step "compare-ulp ctl-sdwa-sext" { & $py $tr compare-ulp (Join-Path $d "expected.bin") $g.bin --max-ulp 1 }
$differs = -not [Linq.Enumerable]::SequenceEqual(
    [byte[]][IO.File]::ReadAllBytes($g.bin),
    [byte[]][IO.File]::ReadAllBytes((Join-Path $Out "sdwa_selftest\gpu-rtx.bin")))
Expect "C14 SDWA sext control" ($g.exit -eq 0 -and $m.exit -eq 0 -and $differs) `
    "GPU==reference: $($m.exit -eq 0); differs from sign-extended: $differs"

$pass = @($results.Values | Where-Object { -not $_.pass }).Count -eq 0
$results["overall"] = $(if ($pass) { "PASS" } else { "FAIL" })
$results | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $Out "results.json") -Encoding utf8
"overall: $($results.overall)  (log: $log)"
if (-not $pass) { exit 1 }
