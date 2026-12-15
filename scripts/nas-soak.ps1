#requires -Version 5.1
<#
.SYNOPSIS
  NAS/目录 只读长跑观察：起 mt-server --read-only → 建库/扫描 → 周期采样 healthz deep 与计数 → CSV + 摘要。

.DESCRIPTION
  支撑 #1024（SMB 看门狗 / worker 心跳长跑）与 #1021（真实 NAS 分层验证）。
  - 服务端以 --read-only 启动，不写音乐文件；数据目录/日志/CSV 写到本地 -DataDir。
  - 默认 8 小时（-Minutes 480），24 小时用 -Minutes 1440；Ctrl+C 可提前停止并打印摘要。
  - 采样内容：/healthz?deep=1（HTTP 状态、ok、stalled、tags/fp/scrape 心跳年龄、watchdog），
    扫描 job 状态/进度、库 counts（tracks/tag_pending/missing/no_match）。
  - 输出：<DataDir>\soak.csv（逐行追加，UTF-8），结束时打印摘要；服务 stdout/stderr 在同目录。
  - 只读约束：不改音乐目录文件；服务数据（SQLite）在 -DataDir 本地目录。

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\nas-soak.ps1 -MusicDir '\\nas\music' -Minutes 480
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\nas-soak.ps1 -MusicDir 'fixtures\audio' -Minutes 0.2 -IntervalSec 2
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)][string]$MusicDir,
  [string]$ServerExe,
  [string]$DataDir,
  [string]$Bind = '127.0.0.1:18096',
  [double]$Minutes = 480,
  [int]$IntervalSec = 60,
  [string]$Password = $(if ($env:MT_PASSWORD) { $env:MT_PASSWORD } else { 'music' }),
  [switch]$KeepServer
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not $ServerExe) { $ServerExe = Join-Path $repoRoot 'target\release\mt-server.exe' }
if (-not (Test-Path -LiteralPath $MusicDir)) { throw "MusicDir 不存在: $MusicDir" }
if (-not (Test-Path -LiteralPath $ServerExe)) { throw "ServerExe 不存在: $ServerExe" }
if ($Minutes -le 0) { throw "-Minutes 必须 > 0" }
if ($IntervalSec -lt 1) { throw "-IntervalSec 必须 >= 1" }

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
if (-not $DataDir) { $DataDir = Join-Path $repoRoot "artifacts\soak\$stamp" }
New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
$DataDir = (Resolve-Path -LiteralPath $DataDir).Path
$musicFull = (Resolve-Path -LiteralPath $MusicDir).Path
$csv = Join-Path $DataDir 'soak.csv'
$cookie = Join-Path $DataDir 'cookies.txt'
$respFile = Join-Path $DataDir 'resp.tmp.json'
$reqFile = Join-Path $DataDir 'req.tmp.json'
$outLog = Join-Path $DataDir 'server.out.log'
$errLog = Join-Path $DataDir 'server.err.log'
$base = "http://$Bind"
$origin = $base
$dist = Join-Path $repoRoot 'web\dist'

function Invoke-CurlJson {
  param(
    [string]$Method,
    [string]$Path,
    $Body = $null,
    [switch]$Auth,
    [switch]$SaveCookie,
    [switch]$TolerateError,
    [int]$TimeoutSec = 15
  )
  $curlArgs = @('-s', '-m', [string]$TimeoutSec, '-o', $respFile, '-w', '%{http_code}')
  # 注意：-c 会重写 cookie jar；无 -b 时会把已有 session cookie 丢掉（healthz 轮询曾因此变 401）。
  $hasJar = Test-Path -LiteralPath $cookie
  if ($Auth -or $hasJar) { $curlArgs += @('-b', $cookie) }
  if ($Auth -or $SaveCookie -or $hasJar) { $curlArgs += @('-c', $cookie) }
  if ($Body -ne $null) {
    $json = ($Body | ConvertTo-Json -Depth 6 -Compress)
    [IO.File]::WriteAllText($reqFile, $json, (New-Object System.Text.UTF8Encoding($false)))
    $curlArgs += @('-X', $Method, '-H', 'Content-Type: application/json', '-H', "Origin: $origin", '--data-binary', "@$reqFile")
  } elseif ($Method -ne 'GET') {
    $curlArgs += @('-X', $Method, '-H', "Origin: $origin")
  }
  $curlArgs += "$base$Path"
  $code = & curl.exe @curlArgs 2>$null
  $text = ''
  if (Test-Path -LiteralPath $respFile) {
    $text = Get-Content -LiteralPath $respFile -Raw -Encoding UTF8 -ErrorAction SilentlyContinue
  }
  $obj = $null
  if ($text) { try { $obj = $text | ConvertFrom-Json } catch { $obj = $null } }
  $n = 0
  if (-not [int]::TryParse([string]$code, [ref]$n)) { $n = 0 }
  if (-not $TolerateError -and $n -lt 200) {
    throw "HTTP $n $Method ${Path}: $($text.Substring(0, [Math]::Min(200, $text.Length)))"
  }
  return [pscustomobject]@{ Code = $n; Json = $obj; Text = $text }
}

function To-IntOrMinusOne($v) {
  if ($null -eq $v) { return -1 }
  try { return [int]$v } catch { return -1 }
}

function Quote-Arg([string]$v) {
  # Start-Process 的数组参数会被按空格直接拼接；含空格/引号的路径必须自己加引号（R181）。
  if ($v -match '[\s"]') { return '"' + ($v -replace '"', '\"') + '"' }
  return $v
}

# 端口被占用就明确失败（避免误读别的服务）
$probe = Invoke-CurlJson -Method 'GET' -Path '/healthz' -TimeoutSec 2 -TolerateError
if ($probe.Code -eq 200) { throw "端口 $Bind 上已有服务在响应 /healthz，请换 -Bind 或先停掉它" }

$env:MT_PASSWORD = $Password
$serverArgs = @('--bind', $Bind, '--data', $DataDir, '--music', $musicFull, '--read-only')
if (Test-Path -LiteralPath $dist) { $serverArgs += @('--dist', $dist) }
$serverArgLine = ($serverArgs | ForEach-Object { Quote-Arg $_ }) -join ' '
Write-Host "[soak] 启动 $ServerExe --read-only bind=$Bind music=$musicFull data=$DataDir"
$proc = Start-Process -FilePath $ServerExe -ArgumentList $serverArgLine -PassThru -WindowStyle Hidden `
  -RedirectStandardOutput $outLog -RedirectStandardError $errLog

$started = Get-Date
$deadline = $started.AddMinutes($Minutes)
$samples = 0
$stalledSamples = 0
$everStalled = @{}
$maxTags = -1; $maxFp = -1; $maxScrape = -1
$maxWdActive = -1; $maxWdTimedOut = -1
$lastScanStatus = ''
$lastScanProgress = ''
$lastScanTotal = ''
$lastTracks = ''
$lastTagPending = ''
$lastMissing = ''
$lastNoMatch = ''
$exitCode = 0

try {
  # 就绪：浅层 /healthz 200
  $ready = $false
  for ($i = 0; $i -lt 120; $i++) {
    $h = Invoke-CurlJson -Method 'GET' -Path '/healthz' -TimeoutSec 2 -TolerateError
    if ($h.Code -eq 200) { $ready = $true; break }
    Start-Sleep -Milliseconds 500
  }
  if (-not $ready) { throw "服务未在 60s 内就绪: $base/healthz（看 $errLog）" }

  $login = Invoke-CurlJson -Method 'POST' -Path '/api/login' -Body @{ password = $Password } -SaveCookie -TimeoutSec 10
  if ($login.Code -ne 200) { throw "登录失败 HTTP $($login.Code)" }

  $libName = "soak-$stamp"
  $lib = Invoke-CurlJson -Method 'POST' -Path '/api/libraries' -Auth -Body @{ name = $libName; base_dir = $musicFull }
  $libId = $lib.Json.id
  if (-not $libId) { throw "建库失败: $($lib.Text)" }

  $scan = Invoke-CurlJson -Method 'POST' -Path '/api/scan' -Auth -Body @{ library_id = $libId }
  $jobId = $scan.Json.job_id
  if (-not $jobId) { throw "启动扫描失败: $($scan.Text)" }
  Write-Host "[soak] library=$libId job=$jobId 目标时长=$Minutes 分钟 采样间隔=$IntervalSec 秒"

  $header = 'timestamp,http,ok,stalled,tags_age,fp_age,scrape_age,watchdog_active,watchdog_timed_out,scan_status,scan_progress,scan_total,tracks,tag_pending,missing,no_match'
  [IO.File]::WriteAllText($csv, $header + "`n", (New-Object System.Text.UTF8Encoding($false)))

  while ((Get-Date) -lt $deadline) {
    $now = Get-Date
    $h = Invoke-CurlJson -Method 'GET' -Path '/healthz?deep=1' -TimeoutSec 15 -TolerateError
    $ok = ''
    $stalledList = @()
    $tagsAge = ''
    $fpAge = ''
    $scrapeAge = ''
    $wdActive = ''
    $wdTimedOut = ''
    if ($h.Json -ne $null) {
      $ok = [string]$h.Json.ok
      if ($h.Json.stalled) { $stalledList = @($h.Json.stalled) }
      if ($h.Json.workers_age_secs) {
        $tagsAge = $h.Json.workers_age_secs.tags
        $fpAge = $h.Json.workers_age_secs.fp
        $scrapeAge = $h.Json.workers_age_secs.scrape
      }
      if ($h.Json.watchdog) {
        $wdActive = $h.Json.watchdog.active
        $wdTimedOut = $h.Json.watchdog.timed_out
      }
    }
    if ($stalledList.Count -gt 0) {
      $stalledSamples++
      foreach ($s in $stalledList) { $everStalled[[string]$s] = $true }
    }
    $t = To-IntOrMinusOne $tagsAge
    if ($t -gt $maxTags) { $maxTags = $t }
    $f = To-IntOrMinusOne $fpAge
    if ($f -gt $maxFp) { $maxFp = $f }
    $sc = To-IntOrMinusOne $scrapeAge
    if ($sc -gt $maxScrape) { $maxScrape = $sc }
    $wa = To-IntOrMinusOne $wdActive
    if ($wa -gt $maxWdActive) { $maxWdActive = $wa }
    $wt = To-IntOrMinusOne $wdTimedOut
    if ($wt -gt $maxWdTimedOut) { $maxWdTimedOut = $wt }

    $scanStatus = ''
    $scanProgress = ''
    $scanTotal = ''
    try {
      $j = Invoke-CurlJson -Method 'GET' -Path "/api/jobs/$jobId" -Auth -TimeoutSec 15 -TolerateError
      if ($j.Json -ne $null) {
        $scanStatus = [string]$j.Json.status
        $scanProgress = [string]$j.Json.progress
        $scanTotal = [string]$j.Json.total
      }
    } catch { }
    $lastScanStatus = $scanStatus; $lastScanProgress = $scanProgress; $lastScanTotal = $scanTotal

    $tracks = ''
    $tagPending = ''
    $missing = ''
    $noMatch = ''
    try {
      $c = Invoke-CurlJson -Method 'GET' -Path "/api/libraries/$libId/counts" -Auth -TimeoutSec 30 -TolerateError
      if ($c.Json -ne $null) {
        $tracks = [string]$c.Json.total
        $tagPending = [string]$c.Json.tag_pending
        $missing = [string]$c.Json.missing
        $noMatch = [string]$c.Json.no_match
      }
    } catch { }
    $lastTracks = $tracks; $lastTagPending = $tagPending; $lastMissing = $missing; $lastNoMatch = $noMatch

    $stalledText = ($stalledList -join '|')
    $row = @(
      $now.ToString('yyyy-MM-ddTHH:mm:ss'),
      [string]$h.Code,
      $ok,
      $stalledText,
      [string]$tagsAge,
      [string]$fpAge,
      [string]$scrapeAge,
      [string]$wdActive,
      [string]$wdTimedOut,
      $scanStatus,
      $scanProgress,
      $scanTotal,
      $tracks,
      $tagPending,
      $missing,
      $noMatch
    ) -join ','
    [IO.File]::AppendAllText($csv, $row + "`n", (New-Object System.Text.UTF8Encoding($false)))
    $samples++
    $stalledShow = if ($stalledText) { $stalledText } else { '-' }
    Write-Host ("[{0}] http={1} ok={2} stalled={3} tags={4}s fp={5}s scrape={6}s scan={7} {8}/{9} tracks={10} pending={11}" -f `
      $now.ToString('HH:mm:ss'), $h.Code, $ok, $stalledShow, $tagsAge, $fpAge, $scrapeAge, $scanStatus, $scanProgress, $scanTotal, $tracks, $tagPending)

    $elapsed = ((Get-Date) - $now).TotalSeconds
    $sleepMs = [int][Math]::Max(0, ($IntervalSec - $elapsed) * 1000)
    $remainMs = [int][Math]::Max(0, ($deadline - (Get-Date)).TotalMilliseconds)
    if ($sleepMs -gt $remainMs) { $sleepMs = $remainMs }
    if ($sleepMs -gt 0) { Start-Sleep -Milliseconds $sleepMs }
  }
} catch {
  Write-Warning "soak 中止: $($_.Exception.Message)"
  $exitCode = 1
} finally {
  if (-not $KeepServer -and $proc -and -not $proc.HasExited) {
    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
  }
  $elapsedMin = ((Get-Date) - $started).TotalMinutes
  $stalledNames = if ($everStalled.Count -gt 0) { ($everStalled.Keys | Sort-Object) -join ', ' } else { '无' }
  Write-Host ''
  Write-Host '=== soak 摘要 ==='
  Write-Host ("数据目录: {0}" -f $DataDir)
  Write-Host ("时长: {0:N1} 分钟 / 采样 {1} 次 / CSV {2}" -f $elapsedMin, $samples, $csv)
  Write-Host ("stalled 采样: {0} 次; 出现过的 worker: {1}" -f $stalledSamples, $stalledNames)
  Write-Host ("最大心跳年龄(s): tags={0} fp={1} scrape={2}; watchdog active max={3} timed_out max={4}" -f `
    $maxTags, $maxFp, $maxScrape, $maxWdActive, $maxWdTimedOut)
  Write-Host ("最后扫描 job: {0} {1}/{2}; counts: tracks={3} tag_pending={4} missing={5} no_match={6}" -f `
    $lastScanStatus, $lastScanProgress, $lastScanTotal, $lastTracks, $lastTagPending, $lastMissing, $lastNoMatch)
  if ($KeepServer -and $proc) { Write-Host ("--KeepServer: 服务仍运行 pid={0} base={1}" -f $proc.Id, $base) }
  Write-Host ("服务日志: {0} / {1}" -f $outLog, $errLog)
  Remove-Item -LiteralPath $cookie, $respFile, $reqFile -Force -ErrorAction SilentlyContinue
}
exit $exitCode
