# The Windows check for a unit or a merge (`scripts/ritual.sh` does not run here), on the
# checkout this script sits in: fmt at once, then clippy and the tests in one turn of
# scripts\buildq.ps1, stopping at the first failure. The last line is `check: OK` or
# `check: FAILED (<step>)`.
#
#   scripts\check.ps1                      fmt, clippy, the whole test suite
#   scripts\check.ps1 -Filter "undo mixer" the tests whose names hold one of these words
#   scripts\check.ps1 -Quick               fmt and clippy only
#
# A -Filter that matches no test still ends in OK: read the test counts.
# It queues itself, so it needs no buildq.ps1 around it; one around it does no harm.
# A CARGO_TARGET_DIR or CARGO_BUILD_JOBS the caller set is honoured.
# -InTurn is how the script calls itself inside the turn; never pass it by hand.
[CmdletBinding()]
param(
    [string]$Filter,
    [switch]$Quick,
    [switch]$InTurn
)
$ErrorActionPreference = 'Stop'

function Step([string[]]$cargo) {
    Write-Host "== check: cargo $cargo"
    # Under Stop, a caller's 2>&1 would turn cargo's first stderr line into a failure.
    $ErrorActionPreference = 'Continue'
    & cargo @cargo
    if ($LASTEXITCODE -ne 0) {
        Write-Host "check: FAILED ($($cargo[0]))"
        exit 1
    }
}

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    if (-not $InTurn) {
        if (Get-Process slimphonic -ErrorAction SilentlyContinue) { Write-Host 'check: note: Slimphonic is running' }
        Step @('fmt', '--check')
        $self = @('-NoProfile', '-ExecutionPolicy', 'RemoteSigned', '-File', $PSCommandPath, '-InTurn')
        if ($Quick) { $self += '-Quick' }
        if ($Filter) { $self += @('-Filter', $Filter) }
        & "$PSScriptRoot\buildq.ps1" powershell @self
        exit $LASTEXITCODE
    }
    # Git's tar in front of Windows' own fails a test.
    $env:PATH = "C:\Windows\System32;$env:PATH"
    if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '4' }
    # dead_code: the parts only Linux uses are unused here.
    Step @('clippy', '--quiet', '--all-targets', '--', '-D', 'warnings', '-A', 'dead_code')
    if (-not $Quick) {
        $test = @('test', '--quiet')
        if ($Filter) { $test += @('--') + @(-split $Filter) }
        Step $test
    }
} finally { Pop-Location }
Write-Host 'check: OK'
