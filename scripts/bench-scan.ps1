# SC2 基准：5 万个空文件（5,000 目录 x 10）的全量扫描计时。
# 注意：沙箱里不能用 %TEMP%，目录放 target\bench-scan。
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $root "target\bench-scan\music"
if (Test-Path (Join-Path $root "target\bench-scan")) { Remove-Item (Join-Path $root "target\bench-scan") -Recurse -Force }
New-Item -ItemType Directory -Force -Path $dir | Out-Null

Write-Output "generating 50,000 files..."
$sw = [System.Diagnostics.Stopwatch]::StartNew()
for ($a = 0; $a -lt 5000; $a++) {
    $album = Join-Path $dir ("album-" + $a.ToString("D4"))
    New-Item -ItemType Directory -Force -Path $album | Out-Null
    for ($t = 1; $t -le 10; $t++) {
        $p = Join-Path $album ("track-" + $t.ToString("D2") + ".flac")
        [System.IO.File]::WriteAllBytes($p, [byte[]](0, 0, 0, 0, 0))
    }
}
Write-Output ("generate: " + $sw.Elapsed)

Write-Output "scanning (debug binary)..."
Push-Location $root
$sw2 = [System.Diagnostics.Stopwatch]::StartNew()
$out = (& cargo run -q -p mt-cli -- scan --dir $dir 2>&1) -join "`n"
$sw2.Stop()
Write-Output $out
Pop-Location
Write-Output ("scan elapsed: " + $sw2.Elapsed)

$json = @{
  sc = "SC2"; files = 50000; dirs = 5000;
  generate_s = [math]::Round($sw.Elapsed.TotalSeconds, 2);
  scan_s = [math]::Round($sw2.Elapsed.TotalSeconds, 2);
  note = "debug binary, 空文件, jwalk"
} | ConvertTo-Json
[System.IO.File]::WriteAllText((Join-Path $root "tasks\evidence\sc2-scan-bench.json"), $json, (New-Object System.Text.UTF8Encoding($false)))
Write-Output "evidence: tasks\evidence\sc2-scan-bench.json"