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
# 清掉宿主上残留的测试库目录：容器内路径是 /app/...，宿主留下的同名目录
# 会让容器里的 SQLite 打开时报 disk I/O error（实测 13 项测试因此失败）。
Remove-Item -Recurse -Force (Join-Path $proj 'target\tmp-test') -ErrorAction SilentlyContinue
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
