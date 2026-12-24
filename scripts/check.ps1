# The Windows check for a unit or a merge (`scripts/ritual.sh` does not run here): clippy, the
# tests and fmt on the checkout this script sits in, each through scripts\buildq.ps1, stopping
# at the first failure. The last line is `check: OK` or `check: FAILED (<step>)`.
#
#   scripts\check.ps1                      clippy, the whole test suite, fmt
#   scripts\check.ps1 -Filter "undo mixer" the tests whose names hold one of these words
#   scripts\check.ps1 -Quick               clippy and fmt only
#
# A CARGO_TARGET_DIR, CARGO_INCREMENTAL or CARGO_BUILD_JOBS the caller set is honoured.
[CmdletBinding()]
param(
    [string]$Filter,
    [switch]$Quick
)
$ErrorActionPreference = 'Stop'
# Git's tar in front of Windows' own fails a test.
$env:PATH = "C:\Windows\System32;$env:PATH"
if (-not $env:CARGO_INCREMENTAL) { $env:CARGO_INCREMENTAL = '1' }
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '4' }
if (Get-Process slimphonic -ErrorAction SilentlyContinue) { Write-Host 'check: note: Slimphonic is running' }

# dead_code: the parts only Linux uses are unused here.
$steps = @(, @('clippy', '--quiet', '--all-targets', '--', '-D', 'warnings', '-A', 'dead_code'))
if (-not $Quick) {
    $test = @('test', '--quiet')
    if ($Filter) { $test += @('--') + @(-split $Filter) }
    $steps += , $test
}
$steps += , @('fmt', '--check')

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    foreach ($step in $steps) {
        Write-Host "== check: cargo $step"
        $code = 1
        try {
            & "$PSScriptRoot\buildq.ps1" cargo @step
            $code = $LASTEXITCODE
        } catch { Write-Host $_ }
        if ($code -ne 0) {
            Write-Host "check: FAILED ($($step[0]))"
            exit 1
        }
    }
} finally { Pop-Location }
Write-Host 'check: OK'
