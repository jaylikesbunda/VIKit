# run_all.ps1 -- end-to-end verification of the GDK/ERA ABI deliverable.
#
#   1. rebuild the stub layer (hermetic tier),
#   2. run the C and C++ self tests,
#   3. audit the package DLLs and assert the expected verdicts,
#   4. audit a stock Windows PE as a negative control.
#
# No package binary is executed: the checker parses headers only.

[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$pkg = '.\package'
$check = Join-Path $root 'check\gdk_abi_check.py'
$failures = 0

function Step($name, [scriptblock]$body) {
    Write-Host "`n--- $name"
    $prev = $ErrorActionPreference
    # Native programs write progress to stderr; do not turn that into a
    # terminating error.  Real failures are reported via $LASTEXITCODE.
    $ErrorActionPreference = 'Continue'
    try { & $body }
    catch { Write-Host "FAIL: $_"; $script:failures++ }
    finally { $ErrorActionPreference = $prev }
}

Step 'build stub layer' {
    & (Join-Path $root 'tests\build.ps1')
    if ($LASTEXITCODE -ne 0) { throw 'build failed' }
}

Step 'C self test' {
    & (Join-Path $root 'build\stub_selftest.exe') 2>&1 | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "selftest exit $LASTEXITCODE" }
}

Step 'C++ self test' {
    & (Join-Path $root 'build\stub_selftest_cpp.exe') 2>&1 | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "cpp selftest exit $LASTEXITCODE" }
}

Step 'verdict expectations (gdk-host overlay)' {
    $cases = @(
        @{ file = 'XCurl.dll';                          expect = 'CLEAN';       code = 0 },
        @{ file = 'libHttpClient.GDK.dll';              expect = 'CLEAN';       code = 0 },
        @{ file = 'amd_fidelityfx_loader_xbox.dll';     expect = 'CLEAN';       code = 0 },
        @{ file = 'XboxBvhBuilder.dll';                 expect = 'HOSTED';      code = 0 },
        @{ file = 'Bink2Scarlett.dll';                  expect = 'HOSTED';      code = 0 },
        @{ file = 'amd_fidelityfx_upscaler_xbox.dll';   expect = 'HOSTED';      code = 0 }
    )
    foreach ($c in $cases) {
        $out = & python $check (Join-Path $pkg $c.file) --no-host 2>&1 | Out-String
        $verdict = ([regex]'verdict: (\S+)').Match($out).Groups[1].Value
        $code = $LASTEXITCODE
        Write-Host ("  {0,-40} {1,-12} exit={2}" -f $c.file, $verdict, $code)
        if ($verdict -ne $c.expect) { Write-Host "  FAIL expected $($c.expect)"; $script:failures++ }
        if ($code -ne $c.code)     { Write-Host "  FAIL expected exit $($c.code)"; $script:failures++ }
    }
}

Step 'legacy verdict expectations (--no-hosted)' {
    $cases = @(
        @{ file = 'XboxBvhBuilder.dll';                 expect = 'NEEDS-SHIM';  code = 0 },
        @{ file = 'Bink2Scarlett.dll';                  expect = 'NEEDS-SHIM';  code = 0 },
        @{ file = 'amd_fidelityfx_upscaler_xbox.dll';   expect = 'UNSUPPORTED'; code = 1 }
    )
    foreach ($c in $cases) {
        $out = & python $check (Join-Path $pkg $c.file) --no-host --no-hosted 2>&1 | Out-String
        $verdict = ([regex]'verdict: (\S+)').Match($out).Groups[1].Value
        $code = $LASTEXITCODE
        Write-Host ("  {0,-40} {1,-12} exit={2}" -f $c.file, $verdict, $code)
        if ($verdict -ne $c.expect) { Write-Host "  FAIL expected $($c.expect)"; $script:failures++ }
        if ($code -ne $c.code)     { Write-Host "  FAIL expected exit $($c.code)"; $script:failures++ }
    }
}

Step 'negative control: stock Windows PE' {
    $out = & python $check "$env:SystemRoot\System32\notepad.exe" 2>&1 | Out-String
    $verdict = ([regex]'verdict: (\S+)').Match($out).Groups[1].Value
    Write-Host "  notepad.exe -> $verdict"
    if ($verdict -ne 'CLEAN') { $script:failures++ }
}

Write-Host ''
if ($failures) {
    Write-Host "RESULT: $failures failure(s)"
    exit 1
}
Write-Host 'RESULT: all checks passed'
exit 0
