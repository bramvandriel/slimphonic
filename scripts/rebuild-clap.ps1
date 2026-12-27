# The Windows `scripts/ritual.sh rebuild-clap`: release-builds a bundled plugin and
# replaces its committed .clap in plugins/<crate>/<host triple>/ (Os::target_folder).
#
#   scripts\rebuild-clap.ps1 reverb              one plugin (with or without the prefix)
#   scripts\rebuild-clap.ps1 -All                every plugin under plugins/
#
# A .clap on Windows is the cdylib's .dll, renamed. It is written beside the target as
# X.clap.tmp and moved over it: Windows refuses to replace a DLL a running host has
# loaded, so close Slimphonic (and any other host) first if the move fails.
# A CARGO_TARGET_DIR the caller set is honoured (else each plugin uses its own target/).
param(
    [Parameter(Position = 0)][string]$Plugin,
    [switch]$All
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot

$triple = (& rustc -vV | Select-String '^host: (.+)$').Matches[0].Groups[1].Value
if (-not $triple) { throw 'rebuild-clap: rustc -vV names no host triple' }

function Rebuild([string]$name) {
    $name = $name.Trim('/\').Replace('plugins/', '').Replace('plugins\', '')
    if (-not $name.StartsWith('slimphonic_')) { $name = "slimphonic_$name" }
    $dir = Join-Path $repo "plugins\$name"
    if (-not (Test-Path "$dir\Cargo.toml")) { throw "rebuild-clap: no plugin plugins/$name" }
    $crate = (Select-String -Path "$dir\Cargo.toml" -Pattern '^name\s*=\s*"(.+)"' |
        Select-Object -First 1).Matches[0].Groups[1].Value
    # The committed name is the crate without its prefix: slimphonic_reverb -> reverb.clap.
    $clap = $crate -replace '^slimphonic_', ''
    $clap = "$clap.clap"
    $out = Join-Path $dir $triple
    New-Item -ItemType Directory -Force $out | Out-Null
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $dir 'target' }
    $dll = Join-Path $target "release\$crate.dll"
    $started = Get-Date
    Write-Host "== rebuild-clap: $crate -> plugins/$name/$triple/$clap"
    Push-Location $dir
    # An implementer's shell sets this to 1, which compiles the render loops differently (the
    # Sampler's a few percent slower): a committed .clap never depends on the caller's shell.
    $incremental = $env:CARGO_INCREMENTAL
    try {
        $env:CARGO_INCREMENTAL = '0'
        & cargo build --release --quiet
        if ($LASTEXITCODE -ne 0) { throw "rebuild-clap: $crate FAILED (build)" }
    } finally {
        $env:CARGO_INCREMENTAL = $incremental
        Pop-Location
    }
    if (-not (Test-Path $dll)) { throw "rebuild-clap: built, but $dll is missing" }
    Copy-Item $dll "$out\$clap.tmp" -Force
    try {
        Move-Item "$out\$clap.tmp" "$out\$clap" -Force
    } catch {
        throw "rebuild-clap: $crate FAILED (replace): is a host still running it? $_"
    }
    $secs = [int]((Get-Date) - $started).TotalSeconds
    Write-Host "rebuild-clap: $crate OK ($clap replaced, $secs s); commit it with its source"
}

if ($All) {
    Get-ChildItem (Join-Path $repo 'plugins') -Directory |
        Where-Object { Test-Path (Join-Path $_.FullName 'Cargo.toml') } |
        ForEach-Object { Rebuild $_.Name }
} elseif ($Plugin) {
    Rebuild $Plugin
} else {
    throw 'usage: scripts\rebuild-clap.ps1 <plugin> | -All'
}
