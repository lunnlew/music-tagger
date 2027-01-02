# Tauri 打包助手：设置签名环境变量并调用 Tauri CLI。
# 用 PowerShell 而不是 cmd 设环境变量：cmd 的 `set /p` / `for /f` 读**没有结尾换行**
# 的文件会得到空值（私钥与口令文件都没有换行），而且失败是静默的。
param(
  [switch]$SkipFrontend
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

# 关键前提 1：NSIS 写临时文件会被工作区的杀软拦（见 docs/TROUBLESHOOTING.md）
$tmp = Join-Path $Root "target\tmp"
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
$env:TEMP = $tmp
$env:TMP = $tmp

# 关键前提 2：createUpdaterArtifacts=true -> 没有签名密钥打包会失败。
# 私钥 secret 必须是 **base64(整个私钥文件)**（不是原文、不是那行裸 base64），
# 见 docs/AUTO-UPDATE.md「已验证的输入形态」。
$keyFile = Join-Path $env:LOCALAPPDATA "MusicShelf\updater-private.key"
$pwFile = Join-Path $env:LOCALAPPDATA "MusicShelf\updater-password.txt"
if (-not (Test-Path $keyFile)) { $keyFile = Join-Path $Root "target\pubcfg\updater-private.key" }
if (-not (Test-Path $pwFile)) { $pwFile = Join-Path $Root "target\pubcfg\updater-password.txt" }
if (-not (Test-Path $keyFile)) { throw "updater private key not found" }
if (-not (Test-Path $pwFile)) { throw "updater password not found" }

$secret = [Convert]::ToBase64String([IO.File]::ReadAllBytes($keyFile))
$password = ([IO.File]::ReadAllText($pwFile)).Trim()
$env:TAURI_SIGNING_PRIVATE_KEY = $secret
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = $password
# v1 兼容
$env:TAURI_PRIVATE_KEY = $secret
$env:TAURI_PRIVATE_KEY_PASSWORD = $password
Write-Host "[i] signing secret len $($secret.Length), password len $($password.Length)"

# 关键前提 3：前端必须先构建（Tauri 把 web/dist 嵌进二进制）
if (-not $SkipFrontend) {
  Write-Host "[1/3] building web frontend..."
  Push-Location (Join-Path $Root "web")
  try { & npm run build; if ($LASTEXITCODE -ne 0) { throw "web build failed" } }
  finally { Pop-Location }
}

Write-Host "[2/3] tauri build (nsis + msi + signed updater artifacts)..."
& npx --yes @tauri-apps/cli@2 build
if ($LASTEXITCODE -ne 0) { throw "tauri build failed" }

Write-Host "[3/3] artifacts:"
# 若设置了 CARGO_TARGET_DIR（例如 F 盘短路径），Tauri 产物在 "$env:CARGO_TARGET_DIR\release\bundle"；
# 否则才在仓库的 target\release\bundle 下。
$bundleDir = if ($env:CARGO_TARGET_DIR) {
  Join-Path $env:CARGO_TARGET_DIR "release\bundle"
} else {
  Join-Path $Root "target\release\bundle"
}
Get-ChildItem $bundleDir -Recurse -File |
  Select-Object @{n = "name"; e = { $_.Name } }, Length, LastWriteTime |
  Format-Table -AutoSize
