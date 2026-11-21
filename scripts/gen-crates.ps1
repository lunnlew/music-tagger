$ErrorActionPreference = 'Stop'
$proj = 'D:\workspace\music-tagger'

$crates = [ordered]@{
  'core'    = 'Domain model, scoring, templates, version semantics. spec/SPEC-m-core.md'
  'db'      = 'SQLite schema, repositories, version chain. spec/SPEC-m-db.md'
  'scan'    = 'Filesystem walk, incremental scan, dirty check. spec/SPEC-m-scan.md'
  'tagger'  = 'Tag read/write, encoding fix, atomic write. spec/SPEC-m-tagger.md'
  'sidecar' = 'nfo/cover/lrc/mt.json sidecar export. spec/SPEC-m-sidecar.md'
  'sources' = 'MetadataSource trait, rate limit, plugin host. spec/SPEC-m-sources.md'
  'api'     = 'DTOs and ts-rs generated types. spec/SPEC-m-api.md'
  'server'  = 'axum routes, SSE, auth, static assets. spec/SPEC-m-server.md'
  'app'     = 'Tauri shell. spec/SPEC-m-app.md'
  'cli'     = 'Headless entrypoint. spec/SPEC-m-tooling.md'
  'eval'    = 'Golden-set evaluation. spec/SPEC-m-tooling.md'
}

$utf8 = New-Object System.Text.UTF8Encoding($false)

foreach ($c in $crates.Keys) {
  $name = "mt-$c"
  $dir  = Join-Path $proj "crates\$name"
  New-Item -ItemType Directory -Force -Path (Join-Path $dir 'src') | Out-Null

  $toml = @"
[package]
name = "$name"
version.workspace = true
edition.workspace = true
license.workspace = true
description = "$($crates[$c])"

[dependencies]
"@
  [System.IO.File]::WriteAllText((Join-Path $dir 'Cargo.toml'), $toml, $utf8)

  if ($c -eq 'cli') {
    $main = "fn main() { println!(`"music-tagger cli 0.1.0`"); }`n"
    [System.IO.File]::WriteAllText((Join-Path $dir 'src\main.rs'), $main, $utf8)
  } else {
    $lib = "#![forbid(unsafe_code)]`n`n//! ${name}: $($crates[$c])`n"
    [System.IO.File]::WriteAllText((Join-Path $dir 'src\lib.rs'), $lib, $utf8)
  }
}
Write-Output "created $($crates.Count) crates"