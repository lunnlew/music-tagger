# 版本一致性校验（T49）：workspace / tauri / web 三处版本必须一致。
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$utf8 = [System.Text.Encoding]::UTF8

$cargo = (Select-String -Path "$root\Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value
$tauri = ([System.IO.File]::ReadAllText("$root\crates\mt-app\tauri.conf.json", $utf8) | ConvertFrom-Json).version
$pkg = ([System.IO.File]::ReadAllText("$root\web\package.json", $utf8) | ConvertFrom-Json).version

Write-Output "workspace=$cargo tauri=$tauri web=$pkg"
if ($cargo -ne $tauri -or $cargo -ne $pkg) {
    Write-Error "版本不一致：workspace=$cargo tauri=$tauri web=$pkg"
    exit 1
}
Write-Output "versions consistent"
exit 0