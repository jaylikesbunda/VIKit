# run_all.ps1 -- end-to-end verification of gdk-host.
#
#   1. build the library, hosttest, C++ header check and synthetic PEs
#   2. run hosttest (all shims; no audio device by default)
#   3. prove the host export tables: XAudio2_9!#1 == XAudio2Create
#   4. run the gdk-abi checker with --hosted and assert HOSTED/BLOCKED
#   5. prove the legacy (no overlay) verdicts are unchanged
#
# No package binary is loaded or executed.  The checker parses PE headers
# only; hosttest loads System32 d3d12.dll / XAudio2_9.dll and, if needed,
# psapi.dll.  The synthetic PEs are generated locally from name-only import
# fixtures.

[CmdletBinding()]
param(
    [switch]$AudioCreate,
    [switch]$NoHostBackends,
    [switch]$NoGpu
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$tools = Split-Path -Parent $root
$build = Join-Path $root 'build'
$check = Join-Path $tools 'gdk-abi\check\gdk_abi_check.py'
$pkg = '.\package'
$log = Join-Path $build 'verification.txt'
$failures = 0

New-Item -ItemType Directory -Force -Path $build | Out-Null
Start-Transcript -Path $log -Force | Out-Null

function Step($name, [scriptblock]$body) {
    Write-Host "`n--- $name"
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $body }
    catch { Write-Host "FAIL: $_"; $script:failures++ }
    finally { $ErrorActionPreference = $prev }
}

function Get-Check([string]$file, [string[]]$extra) {
    $out = & python $check $file @extra 2>&1 | Out-String
    $code = $LASTEXITCODE
    $verdict = ([regex]'verdict: (\S+)').Match($out).Groups[1].Value
    return @{ out = $out; verdict = $verdict; code = $code }
}

function Expect([string]$label, [string]$file, [string[]]$extra,
                [string]$wantVerdict, [int]$wantCode) {
    $r = Get-Check $file $extra
    Write-Host ("  {0,-46} {1,-12} exit={2}" -f $label, $r.verdict, $r.code)
    if ($r.verdict -ne $wantVerdict) {
        Write-Host "  FAIL expected verdict $wantVerdict"
        $script:failures++
    }
    if ($r.code -ne $wantCode) {
        Write-Host "  FAIL expected exit $wantCode"
        $script:failures++
    }
}

try {
    Step 'build gdk-host' {
        $buildArgs = @('-File', (Join-Path $root 'tests\build.ps1'))
        if ($NoHostBackends) { $buildArgs += '-NoHostBackends' }
        if ($NoGpu -or $NoHostBackends) { $buildArgs += '-NoGpu' }
        & powershell -NoProfile -ExecutionPolicy Bypass @buildArgs
        if ($LASTEXITCODE -ne 0) { throw 'build failed' }
    }

    Step 'hosttest' {
        $testArgs = @()
        if ($AudioCreate) { $testArgs += '--audio-create' }
        & (Join-Path $build 'hosttest.exe') @testArgs 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "hosttest exit $LASTEXITCODE" }
    }

    Step 'xgameruntime seam test' {
        & (Join-Path $build 'xgameruntime_test.exe') 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) {
            throw "xgameruntime_test exit $LASTEXITCODE"
        }
    }

    Step 'DStorage factory (open/enqueue/status/completion/decompress)' {
        & (Join-Path $build 'dstorage_test.exe') 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "dstorage_test exit $LASTEXITCODE" }
    }

    Step 'DStorage GPU destinations (buffer/texture/subresources/tiled)' {
        & (Join-Path $build 'dstorage_gpu_test.exe') 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) {
            throw "dstorage_gpu_test exit $LASTEXITCODE"
        }
    }

    Step 'BCPack verified layers + constant-lane rANS' {
        & (Join-Path $build 'bcpack_decode_test.exe') 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) {
            throw "bcpack_decode_test exit $LASTEXITCODE"
        }
    }

    Step 'topology / timing / input / offline policy' {
        & (Join-Path $build 'platform_test.exe') 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "platform_test exit $LASTEXITCODE" }
    }

    Step 'console-format source voice (XMA2/ADPCM decoder seam)' {
        & (Join-Path $build 'audio_voice_test.exe') 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "audio_voice_test exit $LASTEXITCODE" }
    }

    Step 'xtaskqueue / xasync / xthread / provider test' {
        & (Join-Path $build 'xtaskqueue_test.exe') 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) {
            throw "xtaskqueue_test exit $LASTEXITCODE"
        }
    }

    Step 'Xbox import stand-ins (d3d12_xs / xmem physical pages / XAudio2 ordinals / APU / refusals)' {
        $standinArgs = @()
        if ($NoGpu -or $NoHostBackends) { $standinArgs += '--no-gpu' }
        if (-not $AudioCreate) { $standinArgs += '--no-audio' }
        $standinLog = Join-Path $build 'xbox-standins-test.txt'
        & (Join-Path $build 'xbox_standins_test.exe') @standinArgs 2>&1 |
            Tee-Object -FilePath $standinLog | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "xbox_standins_test exit $LASTEXITCODE" }
    }

    Step 'second-wave surfaces (working-set bound / audited ABIs / GPU staging / PLS / title profile / input / RoActivation)' {
        $extrasLog = Join-Path $build 'gdkhost-extras-test.txt'
        & (Join-Path $build 'gdkhost_extras_test.exe') 2>&1 |
            Tee-Object -FilePath $extrasLog | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "gdkhost_extras_test exit $LASTEXITCODE" }
    }

    Step 'xtaskqueue differential vs libHttpClient oracle (skips if absent)' {        & python -B (Join-Path $root 'tests\xtaskqueue_diff.py') --runs 1 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "xtaskqueue_diff exit $LASTEXITCODE" }
    }

    if (-not ($NoGpu -or $NoHostBackends)) {
        Step 'GPU round-trip (RTX 3060 / hardware)' {
            $log = Join-Path $build 'gpu-test-hardware.txt'
            & (Join-Path $build 'xmem_gpu_test.exe') --verbose 2>&1 |
                Tee-Object -FilePath $log | Out-Host
            if ($LASTEXITCODE -eq 2) {
                Write-Host '  SKIP: no D3D12 hardware device'
            } elseif ($LASTEXITCODE -ne 0) {
                throw "xmem_gpu_test (hardware) exit $LASTEXITCODE"
            }
        }
        Step 'GPU round-trip (WARP)' {
            $log = Join-Path $build 'gpu-test-warp.txt'
            & (Join-Path $build 'xmem_gpu_test.exe') --warp --verbose 2>&1 |
                Tee-Object -FilePath $log | Out-Host
            if ($LASTEXITCODE -eq 2) {
                Write-Host '  SKIP: WARP unavailable'
            } elseif ($LASTEXITCODE -ne 0) {
                throw "xmem_gpu_test (WARP) exit $LASTEXITCODE"
            }
        }
    }

    Step 'C++17 header/link check' {
        & (Join-Path $build 'cpp_consumer.exe') 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) { throw 'cpp_consumer failed' }
    }

    Step 'host export-table evidence' {
        & python (Join-Path $root 'tests\probe_exports.py') 2>&1 | Out-Host
        if ($LASTEXITCODE -ne 0) { throw 'probe_exports failed' }
    }

    Step 'checker: hosted overlay on synthetic PEs' {
        Expect 'synthetic_hosted.dll' (Join-Path $build 'synthetic_hosted.dll') `
            @('--hosted', '--no-host') 'HOSTED' 0
        Expect 'synthetic_xgameruntime.dll' (Join-Path $build 'synthetic_xgameruntime.dll') `
            @('--hosted', '--no-host') 'HOSTED' 0
        Expect 'synthetic_boundary.dll' (Join-Path $build 'synthetic_boundary.dll') `
            @('--hosted', '--no-host') 'BLOCKED' 1
    }

    Step 'checker: package modules with --hosted' {
        $cases = @(
            @{ file = 'Bink2Scarlett.dll';                expect = 'HOSTED' },
            @{ file = 'XboxBvhBuilder.dll';               expect = 'HOSTED' },
            @{ file = 'amd_fidelityfx_upscaler_xbox.dll'; expect = 'HOSTED' },
            @{ file = 'XCurl.dll';                        expect = 'CLEAN'  },
            @{ file = 'libHttpClient.GDK.dll';            expect = 'CLEAN'  },
            @{ file = 'amd_fidelityfx_loader_xbox.dll';   expect = 'CLEAN'  }
        )
        foreach ($c in $cases) {
            Expect $c.file (Join-Path $pkg $c.file) `
                @('--hosted', '--no-host') $c.expect 0
        }
    }

    Step 'checker: whole package with --hosted' {
        $r = Get-Check $pkg @('--hosted', '--no-host')
        $summary = $r.out
        Write-Host ($summary -split "`n" | Select-String -Pattern 'clean|hosted|blocked|unsupported' |
                    ForEach-Object { $_.Line.Trim() } | Out-String)
        # The auditor's contract: exit 1 means at least one import is missing.
        # The package legitimately carries the title executable
        # (title.exe) whose console-only imports cannot resolve
        # on a PC; that is the one unsupported entry, and it is reported, not
        # hidden.  Anything else unsupported is a failure.
        if ($r.code -ne 0) {
            $unsupported = ($summary -split "`n" | Select-String -Pattern '^\s+\?\?\s+(\S+):\s+\d+\s+unresolvable')
            if ($r.code -ne 1 -or $unsupported.Count -ne 1 -or
                $unsupported[0].Line -notmatch 'console_title\.exe') {
                Write-Host '  FAIL package exit code names an unexpected unsupported PE'
                $script:failures++
            }
        }
        if ($summary -notmatch 'blocked\s+:\s+0') {
            Write-Host '  FAIL package unexpectedly reports BLOCKED'
            $script:failures++
        }
        if ($summary -notmatch 'hosted\s+:\s+3') {
            Write-Host '  FAIL expected three HOSTED package DLLs'
            $script:failures++
        }
    }

    Step 'checker: legacy verdicts unchanged without overlay' {
        Expect 'Bink2Scarlett.dll (legacy)' (Join-Path $pkg 'Bink2Scarlett.dll') `
            @('--no-host', '--no-hosted') 'NEEDS-SHIM' 0
        Expect 'XboxBvhBuilder.dll (legacy)' (Join-Path $pkg 'XboxBvhBuilder.dll') `
            @('--no-host', '--no-hosted') 'NEEDS-SHIM' 0
        Expect 'upscaler (legacy)' (Join-Path $pkg 'amd_fidelityfx_upscaler_xbox.dll') `
            @('--no-host', '--no-hosted') 'UNSUPPORTED' 1
    }

    Step 'negative control: stock Windows PE' {
        Expect 'notepad.exe' "$env:SystemRoot\System32\notepad.exe" `
            @('--hosted') 'CLEAN' 0
    }

    Write-Host ''
    if ($failures) {
        Write-Host "RESULT: $failures failure(s)"
    } else {
        Write-Host 'RESULT: all gdk-host checks passed'
    }
}
finally {
    Stop-Transcript | Out-Null
}

if ($failures) { exit 1 }
exit 0
