# 版本一致性校验（T49）：workspace / tauri / web 三处版本必须一致。
# 跨平台：一律用 Join-Path 拼路径（CI 在 Linux runner 上跑，反斜杠不是分隔符）。
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$utf8 = [System.Text.Encoding]::UTF8

$cargoPath = Join-Path $root "Cargo.toml"
$tauriPath = Join-Path (Join-Path (Join-Path $root "crates") "mt-app") "tauri.conf.json"
$pkgPath = Join-Path (Join-Path $root "web") "package.json"

$cargo = (Select-String -Path $cargoPath -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value
$tauri = ([System.IO.File]::ReadAllText($tauriPath, $utf8) | ConvertFrom-Json).version
$pkg = ([System.IO.File]::ReadAllText($pkgPath, $utf8) | ConvertFrom-Json).version

Write-Output "workspace=$cargo tauri=$tauri web=$pkg"
if ($cargo -ne $tauri -or $cargo -ne $pkg) {
    Write-Error "版本不一致：workspace=$cargo tauri=$tauri web=$pkg"
    exit 1
}
Write-Output "versions consistent"
exit 0