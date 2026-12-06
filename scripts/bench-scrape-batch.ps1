# 批量刮削基准：同一批曲目上「逐曲」与「聚合批量」的耗时对比（#18 AC5）。
#
# 用途：
#   在**真实 NAS 只读目录**上量出「#18 之前（逐曲串行）」与「#18 之后（按专辑聚合 + 受控并行）」
#   的用户等待时间，给出可复现的数字。
#
# 为什么不用「同一台机器上跑两次同样的代码」：
#   服务端有两层缓存会让第二次白捡便宜——
#     - AcoustID 指纹结果（按曲目，落在本地库的 acoustid 缓存里）
#     - 专辑级发行查询（mt-sources 进程级 1 小时 MB 响应 TTL 缓存，按 URL 命中）
#   所以两条路径必须从**完全相同的库状态**出发：脚本先扫一次库，把库目录复制成两份，
#   一份跑逐曲、一份跑批量，两边都是「刚扫完、零缓存」的起点。
#
# 用法：
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\bench-scrape-batch.ps1 `
#     -Music "\\192.168.3.10\usbshare1\backup-20261121\music\BEYOND"
#
# 说明：
#   - 音乐目录**只读**使用（服务端带 --read-only 启动），不写、不改名、不删除
#   - 数据写在 -Data 指定的本地目录（默认 target/bench-scrape）
#   - 报告写在 -Report 指定的路径（默认 target/bench-scrape\report.json）。
#     **默认不写进 tasks\evidence\**——那是入库的证据，照上面的用法跑一次会覆盖它。
#   - 真实源只读查询（AcoustID / MusicBrainz），不写入任何标签
param(
    [Parameter(Mandatory = $true)][string]$Music,
    [string]$Data = "target/bench-scrape",
    [int]$Port = 8361,
    [string]$Password = "bench",
    [string]$ServerBin = "",
    [int]$Tracks = 10,
    [int]$MinGroup = 2,
    [double]$MinScore = 0.90,
    [int]$ScanTimeoutMin = 20,
    [string]$Report = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# 服务端 /api/scrape/batch 的批量上限（crates/mt-server/src/routes/scrape.rs 的 `const MAX`）。
# 两臂的工作量必须一致，否则对比出来的倍数没有意义。
$MaxBatchTracks = 10

if ([string]::IsNullOrWhiteSpace($ServerBin)) {
    foreach ($cand in @("target\debug\mt-server.exe", "target\release\mt-server.exe")) {
        if (Test-Path $cand) { $ServerBin = $cand; break }
    }
}
if ([string]::IsNullOrWhiteSpace($ServerBin) -or -not (Test-Path $ServerBin)) {
    throw "找不到 mt-server 可执行文件（target\debug\mt-server.exe / target\release\mt-server.exe）。先构建：cargo build -p mt-server"
}
$ServerBin = (Resolve-Path $ServerBin).ProviderPath
# ProviderPath 才是原生路径：Resolve-Path 的 .Path 会带上 "Microsoft.PowerShell.Core\FileSystem::" 前缀，
# 那个前缀交给服务端只会被当成一个不存在的目录（扫出 0 首）。
$MusicDir = (Resolve-Path $Music).ProviderPath
if ([string]::IsNullOrWhiteSpace($Report)) {
    # 默认写到 target 下，**不要**默认写进 tasks\evidence\：
    # 那是入库的证据文件，照脚本头部用法跑一次就把它覆盖了，可核的证据就没了。
    # 要更新入库证据时，请显式 -Report tasks\evidence\...。
    $Report = Join-Path $root "target\bench-scrape\report.json"
}
if ([string]::IsNullOrWhiteSpace($Data)) { $Data = "target/bench-scrape" }
if ([string]::IsNullOrWhiteSpace($Music)) { throw "-Music 不能为空：要给一个真实 NAS 只读目录" }
if ($Tracks -lt 1) { throw "-Tracks 至少为 1（逐曲臂要发这么多次 propose）" }
if ($MinGroup -lt 1) { throw "-MinGroup 至少为 1（聚合按同专辑分组，分组下限不能为 0）" }

# -Report 的相对路径按**仓库根**解析，并在这里定成绝对路径。
# 原因：脚本开头的 `Set-Location $root` 只改 PowerShell 的当前位置，**不改** .NET 的
# CurrentDirectory（PS 5.1 就是这样）。于是下面 New-Item（走 PS 位置）和
# WriteAllText（走 .NET CWD）会把同一个相对路径解释成两个不同的目录——
# 从仓库外启动时，基准会一路跑完，最后抛 DirectoryNotFoundException，报告一个都没写出来。
if (-not [System.IO.Path]::IsPathRooted($Report)) { $Report = Join-Path $root $Report }
$Report = [System.IO.Path]::GetFullPath($Report)

$dataRoot = Join-Path $root $Data
# -Data 是**用户输入**，而下面会 `Remove-Item -Recurse -Force`。`Join-Path` 不折叠 ".."，
# 所以 `-Data ".."` 会解析到仓库**父目录**并把整棵目录删掉。这里先解析成绝对规范路径，
# 再要求它严格落在 <仓库>\target 之下；不满足就拒绝执行，不做任何删除。
$targetRoot = Join-Path $root "target"
if (-not (Test-Path $targetRoot)) { New-Item -ItemType Directory -Force -Path $targetRoot | Out-Null }
# GetFullPath **不去尾部分隔符**：`target/` 解析成 "<repo>\target\"，直接拿它 StartsWith
# "<repo>\target\" 会命中，守卫就放行了，随后 Remove-Item -Recurse 会把整棵 target/ 删掉。
# 所以两边都先 TrimEnd 掉尾分隔符再比较。
$dataAbs = [System.IO.Path]::GetFullPath($dataRoot).TrimEnd('\', '/')
$targetAbs = [System.IO.Path]::GetFullPath($targetRoot).TrimEnd('\', '/')
if ($dataAbs -eq $targetAbs -or
    -not $dataAbs.StartsWith($targetAbs + [System.IO.Path]::DirectorySeparatorChar,
        [System.StringComparison]::OrdinalIgnoreCase)) {
    throw ("-Data 必须落在仓库的 target 目录之下（这是会被递归删除的目录）。" +
        " 收到：`"$Data`" → 解析为 $dataAbs；允许的根：$targetAbs")
}
$dataRoot = $dataAbs
if (Test-Path $dataRoot) { Remove-Item $dataRoot -Recurse -Force }
New-Item -ItemType Directory -Force -Path $dataRoot | Out-Null

$base = "http://127.0.0.1:$Port"
$sess = New-Object Microsoft.PowerShell.Commands.WebRequestSession

function Start-Server([string]$DataDir) {
    # 端口被别的进程占着时，我们起的这个服务端会因 bind 失败而**立刻退出**，
    # 而就绪探测 /healthz 仍会打到那个**别人的**服务端上并返回 200——
    # 于是基准会对着一个未知状态的服务端跑完，产出「看起来正常」但无意义的报告。
    # 所以起服务前先确认端口是空的。
    $probe = $null
    try {
        $probe = New-Object System.Net.Sockets.TcpListener ([System.Net.IPAddress]::Loopback), $Port
        $probe.Start()
    } catch {
        if ($probe) { try { $probe.Stop() } catch { } }
        throw "端口 $Port 已被占用：基准必须起自己的服务端（否则会对着别人的服务端测）。换一个 -Port 再试。"
    } finally {
        if ($probe) { try { $probe.Stop() } catch { } }
    }

    $env:MT_PASSWORD = $Password
    $env:RUST_LOG = "warn"
    $out = Join-Path $DataDir "srv.out"
    $err = Join-Path $DataDir "srv.err"
    # 整条命令行自己拼并**显式加引号**：Start-Process -ArgumentList 数组不会给带空格的
    # 参数加引号（"豆瓣音乐TOP榜 无损音乐合集\002 ..." 会被拆成两个参数，服务端直接报
    # "unexpected argument" 起不来）。这里按 Windows 命令行规则手动加引号。
    $argLine = '--bind "127.0.0.1:{0}" --data "{1}" --music "{2}" --read-only --dist "web/dist"' -f $Port, $DataDir, $MusicDir
    $p = Start-Process -FilePath $ServerBin -WindowStyle Hidden -PassThru -WorkingDirectory $root `
        -ArgumentList $argLine `
        -RedirectStandardOutput $out -RedirectStandardError $err
    for ($i = 0; $i -lt 60; $i++) {
        Start-Sleep -Seconds 1
        # 自己起的进程已经退出 = 服务端起不来（bind 失败等），别再拿别人的 /healthz 充数
        if ($p.HasExited) {
            throw "服务端进程已退出（见 $err），端口 $Port 起不来"
        }
        try {
            Invoke-WebRequest "$base/healthz" -UseBasicParsing -TimeoutSec 3 | Out-Null
            return $p
        } catch { }
    }
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    throw "服务未在 60 秒内就绪（见 $err）"
}

function Stop-Server($Proc) {
    if ($Proc) { Stop-Process -Id $Proc.Id -Force -ErrorAction SilentlyContinue; $Proc.WaitForExit(10000) | Out-Null }
}

function Api($path, $method = "Get", $body = $null) {
    $p = @{ Uri = "$base$path"; Method = $method; WebSession = $sess; Headers = @{ Origin = $base } }
    if ($null -ne $body) {
        # PowerShell 5.1 的 Invoke-RestMethod 把字符串 body 按 **ANSI** 编码，
        # 中文路径会变成 "??"（服务端拿到的目录名全是问号 → 扫出 0 首）。
        # 这里自己编 UTF-8 字节，并把 charset 写进 Content-Type。
        $p.Body = [System.Text.Encoding]::UTF8.GetBytes(($body | ConvertTo-Json -Depth 6))
        $p.ContentType = "application/json; charset=utf-8"
    }
    Invoke-RestMethod @p
}

function Login {
    $login = @{ password = $Password } | ConvertTo-Json
    Invoke-RestMethod "$base/api/login" -Method Post -Body ([System.Text.Encoding]::UTF8.GetBytes($login)) `
        -ContentType "application/json; charset=utf-8" -Headers @{ Origin = $base } -WebSession $sess | Out-Null
}

# ---------- 阶段 1：扫一次库（种子状态） ----------
Write-Host "[1/5] 扫描 $MusicDir（只读）..." -ForegroundColor Cyan
$seedDir = Join-Path $dataRoot "seed"
New-Item -ItemType Directory -Force -Path $seedDir | Out-Null
$proc = Start-Server $seedDir
try {
    Login
    # 关掉后台自动刮削：它会在扫完库后自动排队刮同一批曲目，与基准抢同一个速率预算，
    # 两条路径的耗时就不再可比。这个设置落在库里，阶段 2 复制库时会被两条路径一起继承。
    Api "/api/config" "Put" @{ key = "scrape.enabled"; value = "0" } | Out-Null
    $lib = Api "/api/libraries" "Post" @{ name = "bench"; base_dir = $MusicDir }
    $libId = $lib.id
    Write-Host "  库 ID = $libId" -ForegroundColor DarkGray

    $sw = [Diagnostics.Stopwatch]::StartNew()
    Api "/api/scan" "Post" @{ library_id = $libId } | Out-Null
    while ($sw.Elapsed.TotalMinutes -lt $ScanTimeoutMin) {
        Start-Sleep -Seconds 5
        $job = (Api "/api/jobs").items | Where-Object { $_.kind -eq "scan" } |
            Sort-Object id -Descending | Select-Object -First 1
        if ($job -and $job.status -ne "running") { break }
    }
    $scanSec = [math]::Round($sw.Elapsed.TotalSeconds, 1)
    $counts = Api "/api/libraries/$libId/counts"
    Write-Host "  扫出 $($counts.total) 首，用时 ${scanSec}s" -ForegroundColor Green

    # 标签是分阶段落的：扫描先落文件，标签由随后的 tags 阶段补齐
    # （扫描报告里的 tags_deferred 就是"标签还没读"）。分组要按 **标签里的** album，
    # 所以这里等标签落齐再分组，等不到就报清楚原因。
    $tagSw = [Diagnostics.Stopwatch]::StartNew()
    $items = @()
    while ($tagSw.Elapsed.TotalMinutes -lt 10) {
        $list = Api "/api/tracks?library_id=$libId&offset=0&limit=2000"
        $items = @($list.items)
        $tagged = @($items | Where-Object { -not [string]::IsNullOrWhiteSpace([string]$_.album) })
        if ($tagged.Count -ge $MinGroup) { break }
        Start-Sleep -Seconds 5
    }
    if ($items.Count -eq 0) { throw "库里没有曲目：$MusicDir" }
    $taggedCount = @($items | Where-Object { -not [string]::IsNullOrWhiteSpace([string]$_.album) }).Count
    if ($taggedCount -lt $MinGroup) {
        throw "扫出 $($items.Count) 首，但只有 $taggedCount 首带 album 标签（批量聚合按标签里的 album 分组，没有标签就没有可聚合的组）：$MusicDir"
    }

    # 按 (album, artist) 分组：批量路径就是按这个键聚合的
    $groups = @{}
    foreach ($it in $items) {
        $album = [string]$it.album
        $artist = [string]$it.artist
        if ([string]::IsNullOrWhiteSpace($album)) { continue }
        $key = "$album|$artist"
        if (-not $groups.ContainsKey($key)) { $groups[$key] = @() }
        $groups[$key] += $it.id
    }
    $picked = $groups.GetEnumerator() | Where-Object { $_.Value.Count -ge $MinGroup } |
        Sort-Object { $_.Value.Count } -Descending | Select-Object -First 1
    if (-not $picked) { throw "没有同专辑的曲目组（至少 $MinGroup 首）：$MusicDir" }
    # 服务端 /api/scrape/batch 的批量上限是 10（crates/mt-server/src/routes/scrape.rs 的 MAX）。
    # 逐曲臂发 N 次 propose 会把 N 首全跑完，聚合臂却只处理前 10 首——两臂工作量不等，
    # 出来的 speedup 不可比，而 JSON 里看不出来。所以这里把 -Tracks 夹到同一个上限。
    if ($Tracks -gt $MaxBatchTracks) {
        Write-Host "  -Tracks=$Tracks 超过服务端批量上限 $MaxBatchTracks，已夹到 $MaxBatchTracks（否则两臂工作量不等，数字不可比）" -ForegroundColor Yellow
        $Tracks = $MaxBatchTracks
    }
    $groupIds = @($picked.Value | Select-Object -First $Tracks)
    $groupKey = $picked.Key
    Write-Host "  选中的专辑组：$groupKey（$($groupIds.Count) 首）" -ForegroundColor Green
}
finally { Stop-Server $proc }

# ---------- 阶段 2：把「刚扫完」的库复制成两份，两条路径各用一份 ----------
Write-Host "[2/5] 复制库状态（两条路径从同一起点出发）..." -ForegroundColor Cyan
$dirA = Join-Path $dataRoot "run-sequential"
$dirB = Join-Path $dataRoot "run-batch"
foreach ($d in @($dirA, $dirB)) {
    New-Item -ItemType Directory -Force -Path $d | Out-Null
    Copy-Item (Join-Path $seedDir "*") $d -Recurse -Force
}

$minScore = $MinScore

# ---------- 阶段 3：逐曲（#18 之前：逐首串行，每首一次提议） ----------
Write-Host "[3/5] 逐曲路径：$($groupIds.Count) 次 /api/scrape/propose ..." -ForegroundColor Cyan
$proc = Start-Server $dirA
try {
    Login
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $seqOk = 0; $seqErr = 0
    foreach ($id in $groupIds) {
        try {
            $r = Api "/api/scrape/propose" "Post" @{ track_id = $id; min_score = $minScore }
            if ($r.ok) { $seqOk++ } else { $seqErr++ }
        } catch { $seqErr++ }
    }
    $sw.Stop()
    $seqSec = [math]::Round($sw.Elapsed.TotalSeconds, 2)
    Write-Host "  逐曲耗时 ${seqSec}s（ok=$seqOk, 无建议/失败=$seqErr）" -ForegroundColor Green
}
finally { Stop-Server $proc }

# ---------- 阶段 4：聚合批量（#18 之后：按专辑聚合 + 受控并行） ----------
Write-Host "[4/5] 聚合路径：一次 /api/scrape/batch ..." -ForegroundColor Cyan
$proc = Start-Server $dirB
try {
    Login
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $batch = Api "/api/scrape/batch" "Post" @{ track_ids = $groupIds; min_score = $minScore }
    $sw.Stop()
    $batchSec = [math]::Round($sw.Elapsed.TotalSeconds, 2)
    $batchOk = @(@($batch.items) | Where-Object { $_.ok }).Count
    Write-Host "  聚合耗时 ${batchSec}s（ok=$batchOk / $($groupIds.Count)）" -ForegroundColor Green
}
finally { Stop-Server $proc }

# ---------- 阶段 5：报告 ----------
$ratio = if ($batchSec -gt 0) { [math]::Round($seqSec / $batchSec, 2) } else { 0 }
# 变量名不要叫 $report：PowerShell 变量名**不区分大小写**，会和上面的 $Report（报告文件路径）撞掉。
$bench = [ordered]@{
    music          = $MusicDir
    server_bin     = $ServerBin
    album_group    = $groupKey
    tracks         = $groupIds.Count
    min_score      = $minScore
    scan_seconds   = $scanSec
    scanned_tracks = $counts.total
    sequential     = [ordered]@{ path = "POST /api/scrape/propose x $($groupIds.Count)"; seconds = $seqSec; ok = $seqOk; no_proposal_or_error = $seqErr }
    batch          = [ordered]@{ path = "POST /api/scrape/batch"; seconds = $batchSec; ok = $batchOk }
    speedup        = $ratio
    generated_at   = (Get-Date).ToString("o")
}
$reportDir = Split-Path -Parent $Report
if ([string]::IsNullOrWhiteSpace($reportDir)) { $reportDir = $root }
New-Item -ItemType Directory -Force -Path $reportDir | Out-Null
[System.IO.File]::WriteAllText($Report, ($bench | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))

Write-Host ""
Write-Host "== 批量刮削基准（#18 AC5）==" -ForegroundColor Cyan
Write-Host "专辑组：$groupKey（$($groupIds.Count) 首）"
Write-Host "逐曲：$seqSec s    聚合批量：$batchSec s    快 $ratio 倍"
Write-Host "报告：$Report"
