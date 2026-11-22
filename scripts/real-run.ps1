# 真实库试跑：只读扫描 + 限量刮削 + 报告
# 用法：
#   .\scripts\real-run.ps1 -Music "\\192.168.3.10\usbshare1\backup-20261121\music" -Limit 200
# 说明：
#   - 音乐目录只读使用，不写、不改名、不删除
#   - 数据写在 -Data 指定的目录（默认 target/realrun）
#   - 报告输出到 -Report（默认 tasks/evidence/real-run.json）

param(
    [Parameter(Mandatory = $true)][string]$Music,
    [string]$Data = "target/realrun",
    [int]$Limit = 200,
    [string]$Password = "run",
    [int]$Port = 8360,
    [string]$Report = "tasks/evidence/real-run.json"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$bin = Join-Path $root "target/release/mt-server.exe"
if (-not (Test-Path $bin)) { throw "先构建：cargo build -p mt-server --release" }

New-Item -ItemType Directory -Force -Path $Data | Out-Null
$env:MT_PASSWORD = $Password
$env:RUST_LOG = "warn"
$env:MT_SCRAPE_MIN_SCORE = "0.95"

Write-Host "== 启动服务（只读音乐目录）==" -ForegroundColor Cyan
$proc = Start-Process -FilePath $bin -WindowStyle Hidden -PassThru -WorkingDirectory $root `
    -ArgumentList @("--bind", "127.0.0.1:$Port", "--data", (Resolve-Path $Data),
                    "--music", $Music, "--dist", "web/dist") `
    -RedirectStandardOutput "$Data/srv.out" -RedirectStandardError "$Data/srv.err"

$base = "http://127.0.0.1:$Port"
for ($i = 0; $i -lt 30; $i++) {
    Start-Sleep -Seconds 2
    try { Invoke-WebRequest "$base/healthz" -UseBasicParsing -TimeoutSec 3 | Out-Null; break } catch { }
}

$sess = New-Object Microsoft.PowerShell.Commands.WebRequestSession
$login = @{ password = $Password } | ConvertTo-Json
Invoke-RestMethod "$base/api/login" -Method Post -Body $login -ContentType "application/json" `
    -Headers @{ Origin = $base } -WebSession $sess | Out-Null

function Api($path, $method = "Get", $body = $null) {
    $p = @{ Uri = "$base$path"; Method = $method; WebSession = $sess; Headers = @{ Origin = $base } }
    if ($body) { $p.Body = ($body | ConvertTo-Json -Depth 6); $p.ContentType = "application/json" }
    Invoke-RestMethod @p
}

# 1) 建库（幂等：同名库已存在则复用）
$libs = Api "/api/libraries"
$lib = $libs | Where-Object { $_.name -eq "realrun" } | Select-Object -First 1
if (-not $lib) {
    Write-Host "== 建库 realrun -> $Music ==" -ForegroundColor Cyan
    Api "/api/libraries" "Post" @{ name = "realrun"; base_dir = $Music } | Out-Null
    $libs = Api "/api/libraries"
    $lib = $libs | Where-Object { $_.name -eq "realrun" } | Select-Object -First 1
}
$libId = $lib.id
Write-Host "库 ID = $libId" -ForegroundColor Green

# 2) 扫描（只读遍历）
Write-Host "== 扫描中（10 万文件走 SMB 会比较久）==" -ForegroundColor Cyan
$sw = [Diagnostics.Stopwatch]::StartNew()
Api "/api/scan" "Post" @{ library_id = $libId } | Out-Null
do {
    Start-Sleep -Seconds 5
    $jobs = (Api "/api/jobs").items
    $scan = $jobs | Where-Object { $_.kind -eq "scan" } | Sort-Object id -Descending | Select-Object -First 1
} while ($scan -and $scan.status -eq "running" -and $sw.Elapsed.TotalMinutes -lt 10)
$scanMin = [math]::Round($sw.Elapsed.TotalMinutes, 1)

$counts = Api "/api/libraries/$libId/counts"
Write-Host "扫描完成：$($counts.total) 首，用时 $scanMin 分钟" -ForegroundColor Green

# 3) 指纹（限量）
Write-Host "== 计算指纹（fpcalc）==" -ForegroundColor Cyan
Api "/api/fingerprint/scan" "Post" @{} | Out-Null
$fpSw = [Diagnostics.Stopwatch]::StartNew()
do {
    Start-Sleep -Seconds 5
    $fp = Api "/api/fingerprint/state"
} while ($fp.pending -gt 0 -and $fpSw.Elapsed.TotalMinutes -lt 10)
Write-Host "指纹：done=$($fp.done) pending=$($fp.pending) missing=$($fp.missing)" -ForegroundColor Green

# 4) 刮削：交给后台 worker，观察 Limit 秒
Write-Host "== 刮削（后台 worker，最多等 $([math]::Max(30, $Limit)) 秒）==" -ForegroundColor Cyan
$waitSec = [math]::Max(30, [math]::Min(600, $Limit))
Start-Sleep -Seconds $waitSec
$after = Api "/api/libraries/$libId/counts"
$props = Api "/api/scrape/proposals"

$report = [ordered]@{
    music          = $Music
    library_id     = $libId
    scanned_tracks = $counts.total
    scan_minutes   = $scanMin
    fingerprint    = [ordered]@{ done = $fp.done; missing = $fp.missing }
    scrape_wait_s  = $waitSec
    suggestions    = $props.total
    counts         = $after
    generated_at   = (Get-Date).ToString("o")
}
New-Item -ItemType Directory -Force -Path (Split-Path $Report) | Out-Null
$report | ConvertTo-Json -Depth 5 | Set-Content -Path $Report -Encoding UTF8

Write-Host ""
Write-Host "== 结果 ==" -ForegroundColor Cyan
Write-Host "曲目 $($after.total) | 待确认 $($after.suggested) | 失败 $($after.failed) | 未匹配 $($after.no_match) | 重复 $($after.duplicate)"
Write-Host "报告：$Report"

Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
