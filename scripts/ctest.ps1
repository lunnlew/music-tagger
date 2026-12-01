# Container test helper: run cargo test inside a Linux rust image with warm caches.
# Why: this sandbox cannot compile C on the host (cl.exe D8050), so rusqlite
# (bundled sqlite3.c) must be built inside a container.
#
# Run isolation (#353): every run gets its own fixture root on the host and bind
# mounts it into the container at the paths test fixtures already use. Cargo
# runs each crate's test binary with the package root as working directory, so
# fixtures live in crates/<crate>/target/tmp-test; one mt-server test uses the
# workspace-level target/tmp-test. Both levels are mounted from a per-run root,
# so no run ever deletes or reuses another run's fixture tree (this also keeps
# stale SQLite files from a previous host run out of the container).
#
# Usage: powershell -File scripts/ctest.ps1 mt-db
#        powershell -File scripts/ctest.ps1 mt-db mt-tagger
#        powershell -File scripts/ctest.ps1 -Proj D:\path\to\checkout mt-db
#        powershell -File scripts/ctest.ps1 -Proj <worktree> -TargetVolume mt-target-<slug> mt-db
param(
  [Parameter(Mandatory = $true, Position = 0, ValueFromRemainingArguments = $true)]
  [string[]]$Crates,

  # Checkout under test. Defaults to the repository this script lives in, so the
  # script also works from a git worktree (the old code hard-coded the main repo).
  [string]$Proj,

  # Docker volume used as CARGO_TARGET_DIR. Defaults to the historical
  # "mt-target"; parallel worktrees should pass their own volume to avoid
  # sharing build caches between checkouts.
  [string]$TargetVolume = 'mt-target'
)

if (-not $Proj) {
  $Proj = Split-Path $PSScriptRoot -Parent
}
if (-not (Test-Path -LiteralPath $Proj -PathType Container)) {
  Write-Error "project directory not found: $Proj"
  exit 2
}
$proj = (Resolve-Path -LiteralPath $Proj).ProviderPath
if (-not (Test-Path -LiteralPath (Join-Path $proj 'Cargo.toml'))) {
  Write-Error "not a music-tagger checkout (Cargo.toml is missing): $proj"
  exit 2
}

# Unique per run: process id + random guid. Two concurrent runs on the same
# checkout therefore never share a fixture root.
$runId = '{0}-{1}' -f $PID, [guid]::NewGuid().ToString('N')
$runRoot = Join-Path (Join-Path (Join-Path $proj 'target') 'ctest-tmp') $runId

# Fixture roots mounted into the container. The host side is empty and owned by
# this run; the container side keeps every fixture path unchanged.
$mountArgs = @()

# Workspace-level target/tmp-test (used by mt-server's discogs concurrency test).
$workspaceFixtureRoot = Join-Path $runRoot 'workspace'
New-Item -ItemType Directory -Force -Path $workspaceFixtureRoot | Out-Null
$workspaceMountPoint = Join-Path (Join-Path $proj 'target') 'tmp-test'
New-Item -ItemType Directory -Force -Path $workspaceMountPoint | Out-Null
$mountArgs += @('-v', "${workspaceFixtureRoot}:/app/target/tmp-test")

# Per-crate target/tmp-test: cargo sets the test binary's working directory to
# the crate root, so `current_dir().join("target/tmp-test")` resolves here.
$cratesDir = Join-Path $proj 'crates'
if (-not (Test-Path -LiteralPath $cratesDir)) {
  Write-Error "crates directory not found: $cratesDir"
  exit 2
}
$crateNames = @(Get-ChildItem -LiteralPath $cratesDir -Directory |
  Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'Cargo.toml') } |
  ForEach-Object { $_.Name })
$crateFixtureRoot = Join-Path $runRoot 'crates'
foreach ($name in $crateNames) {
  $fixtureRoot = Join-Path $crateFixtureRoot $name
  New-Item -ItemType Directory -Force -Path $fixtureRoot | Out-Null
  # Pre-create the mount point so Docker never has to create it (as root) inside
  # the bind-mounted checkout. Creating an existing directory is a no-op.
  $mountPoint = Join-Path (Join-Path (Join-Path $cratesDir $name) 'target') 'tmp-test'
  New-Item -ItemType Directory -Force -Path $mountPoint | Out-Null
  $mountArgs += @('-v', "${fixtureRoot}:/app/crates/$name/target/tmp-test")
}

$pkgArgs = @()
foreach ($c in $Crates) { $pkgArgs += @('-p', $c) }

$dockerArgs = @('run', '--rm',
  '-v', "${proj}:/app",
  '-v', 'mt-cargo-reg:/usr/local/cargo/registry',
  '-v', "${TargetVolume}:/target",
  '-e', 'CARGO_TARGET_DIR=/target',
  '-w', '/app')
$dockerArgs += $mountArgs
$dockerArgs += @('rust:1.96', 'cargo', 'test')
$dockerArgs += $pkgArgs

$exitCode = 1
try {
  & docker @dockerArgs
  $exitCode = $LASTEXITCODE
  if ($null -eq $exitCode) { $exitCode = 1 }
} finally {
  # Remove only this run's own root: it is unique to this process (pid + guid)
  # and no other run can be using it.
  Remove-Item -LiteralPath $runRoot -Recurse -Force -ErrorAction SilentlyContinue
}
exit $exitCode
