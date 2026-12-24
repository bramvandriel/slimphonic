# The Windows `scripts/buildq.sh`: one app build at a time, in line, for several agents working
# at once (15 GB of memory holds one). It returns the command's exit code.
#
#   scripts\buildq.ps1 cargo test --quiet '--' a b        from PowerShell
#   powershell -NoProfile -ExecutionPolicy RemoteSigned -File scripts/buildq.ps1 cargo test ...
#
# The second form works from Git Bash too, and where Windows' default policy refuses scripts.
# From PowerShell, quote the '--': a bare one is swallowed before a script sees it.
# BUILDQ_FIRST=1 (a merge) goes ahead of everyone who has not started: the others hand their
# turn back while its event exists. The lock and the event are kernel objects, so Windows
# drops both when their process dies, killed or not.
$ErrorActionPreference = 'Stop'
if (-not $args) { throw 'usage: scripts\buildq.ps1 <command...>' }
$exe = (Get-Command $args[0] -CommandType Application | Select-Object -First 1).Source
# PowerShell 5.1 mangles quotes inside an argument, so the command line is quoted here and
# handed over untouched (`--%` expands only %NAME%, and an empty variable not at all).
$env:BUILDQ_LINE = ' ' + (@($args | Select-Object -Skip 1 | ForEach-Object {
    if ($_ -match '^[^\s"]+$') { $_ }
    else { '"' + ($_ -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"' }
}) -join ' ')

$firstName = 'Global\slimphonic-buildq-first'
$first = $null
$held = $false
$lock = New-Object System.Threading.Mutex $false, 'Global\slimphonic-buildq'
try {
    if ($env:BUILDQ_FIRST) {
        $first = New-Object System.Threading.EventWaitHandle $false, 'ManualReset', $firstName
    }
    while (-not $held) {
        # Abandoned: the holder was killed, and the lock is now ours.
        try { $held = $lock.WaitOne() } catch [System.Threading.AbandonedMutexException] { $held = $true }
        $ahead = $null
        if (-not $first -and [System.Threading.EventWaitHandle]::TryOpenExisting($firstName, [ref]$ahead)) {
            $ahead.Dispose()
            $lock.ReleaseMutex()
            $held = $false
            Start-Sleep -Seconds 2
        }
    }
    # A build that a killed holder left behind, or one started outside the queue.
    while (Get-CimInstance Win32_Process -Filter "Name='rustc.exe'" |
            Where-Object { $_.CommandLine -like '*--crate-name slimphonic *' }) { Start-Sleep -Seconds 3 }
    # Under Stop, a caller's 2>&1 would turn the command's first stderr line into a failure.
    $ErrorActionPreference = 'Continue'
    & $exe --% %BUILDQ_LINE%
    $code = $LASTEXITCODE
} finally {
    if ($held) { $lock.ReleaseMutex() }
    $lock.Dispose()
    if ($first) { $first.Dispose() }
}
exit $code
