# Container test helper: run cargo test inside Linux rust image with warm caches.
# Why: this sandbox cannot compile C on the host (cl.exe D8050), so rusqlite
# (bundled sqlite3.c) must be built inside a container.
# Usage: powershell -File scripts/ctest.ps1 mt-db
#        powershell -File scripts/ctest.ps1 mt-db mt-tagger
param(
  [Parameter(Mandatory = $true, ValueFromRemainingArguments = $true)]
  [string[]]$Crates
)

$proj = 'D:\workspace\music-tagger'
$pkgArgs = @()
foreach ($c in $Crates) { $pkgArgs += @('-p', $c) }

docker run --rm `
  -v "${proj}:/app" `
  -v "mt-cargo-reg:/usr/local/cargo/registry" `
  -v "mt-target:/target" `
  -e CARGO_TARGET_DIR=/target `
  -w /app `
  rust:1.96 cargo test @pkgArgs
exit $LASTEXITCODE
