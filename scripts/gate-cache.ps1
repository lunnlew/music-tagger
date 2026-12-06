<#
.SYNOPSIS
    门禁结果缓存：同一个 commit 的同一项检查只跑一次。

.DESCRIPTION
    为什么需要（2026-12-06 实测）：
    一个任务在一轮里会把同一套检查重复跑 5 遍 —— 写码后一遍、每个变异各一遍、
    rebase 后一遍、PR 前验证会话一遍、合并后复验一遍。而 squash merge 与 rebase
    都**不改自己 diff 的内容**，重复跑的信息增量为零。

    实测账本（39 个 done 轮）：
      gate.sh   平均 1.2 次/轮，最高 3 次（单次约 51s）
      npm test  平均 0.7 次/轮，最高 3 次
      e2e       平均 1.8 次/轮，最高 16 次
      ctest     平均 0.4 次/轮，最高 2 次（单次 2–5 分钟）

    本脚本把「(commit sha, 检查名) → (exit code, 输出摘要)」落到
    `artifacts/gate-cache/`，后续调用直接读缓存。

    缓存的正确性前提（写清楚，避免被当成黑魔法）：
      - key 里含 **commit sha**，代码变了就自动失效；
      - key 里含 **工作树是否干净**（dirty 时不缓存 —— 有未提交改动时，
        sha 相同但内容不同，缓存会骗人）；
      - key 里含 **卷名**（ctest 用不同 target 卷跑出的结果不可互换）；
      - 缓存**不跨机器**（本机路径，`artifacts/` 在 .gitignore 里）。

.PARAMETER Action
    run   = 跑检查，命中缓存就直接返回缓存结果
    show  = 只看缓存状态，不执行
    clear = 清掉某个 sha 或全部缓存

.PARAMETER Name
    检查名，如 gate / ctest-mt-server / npm-test / lint / e2e-organize。

.PARAMETER Command
    要执行的命令（`run` 时必需）。整条命令作为一条字符串交给 powershell。

.PARAMETER Sha
    指定 commit sha。默认取 HEAD。

.PARAMETER Volume
    ctest 用的 target 卷名。非 ctest 检查填空字符串。

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gate-cache.ps1 `
      -Action run -Name gate -Command "sh scripts/gate.sh"

.EXAMPLE
    # 合并后复验：命中缓存则秒回
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gate-cache.ps1 `
      -Action run -Name ctest-mt-server -Volume mt-target-x `
      -Command "powershell -File scripts/ctest.ps1 mt-server -TargetVolume mt-target-x"

.NOTES
    退出码：0 = 检查通过（或被判定为可跳过）；非 0 = 检查失败（原样透传命令的退出码）。
    缓存损坏（JSON 读不出）按「未命中」处理，直接重跑，不阻塞。
#>
[CmdletBinding()]
param(
    [ValidateSet('run', 'show', 'clear')]
    [string]$Action = 'run',

    [string]$Name = '',

    [string]$Command = '',

    [string]$Sha = '',

    [string]$Volume = '',

    [string]$Repo = ''
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

# 仓库根：默认取本脚本的上一级目录，这样在任何 worktree 里跑都对。
if ([string]::IsNullOrWhiteSpace($Repo)) {
    $Repo = Split-Path -Parent $PSScriptRoot
}
$Repo = (Resolve-Path -LiteralPath $Repo).Path

$cacheDir = Join-Path $Repo 'artifacts\gate-cache'

function Emit($obj) { $obj | ConvertTo-Json -Compress -Depth 5 }

if (-not (Test-Path -LiteralPath $cacheDir)) {
    New-Item -ItemType Directory -Force -Path $cacheDir | Out-Null
}

# ---------------------------------------------------------------- 缓存键
#
# 键 = <name>__<sha8>__<clean|dirty>__<volume>.json
#
# 四个成分都不能少：
#   name   —— 不同检查不能互相顶替
#   sha    —— 代码变了必须失效
#   dirty  —— **有未提交改动时 sha 相同但内容不同**，绝不能复用缓存。
#             只记 clean/dirty 两个状态就够：dirty 的条目自己不会被写（见下）。
#   volume —— ctest 在不同 target 卷上的结果不可互换（暖卷假红是已知坑）
function Get-CachePath([string]$sha8, [string]$cleanTag) {
    $safeName = ($Name -replace '[^0-9A-Za-z\-_]', '-').Trim('-')
    $safeVol = if ([string]::IsNullOrWhiteSpace($Volume)) { 'novol' } else { ($Volume -replace '[^0-9A-Za-z\-_]', '-') }
    return Join-Path $cacheDir ("{0}__{1}__{2}__{3}.json" -f $safeName, $sha8, $cleanTag, $safeVol)
}

function Get-HeadInfo {
    Push-Location -LiteralPath $Repo
    try {
        # -Sha 对 run / show 都生效（PR 前验证会话常要按某个 sha 复核，
        # 那时 HEAD 可能已经因为另一次提交而前移）。这不是「装饰参数」：
        # 早先只有 show 认它，run 静默忽略 —— 于是按 -Sha 跑出来的结果被记到了
        # HEAD 名下，缓存键与真实被测代码不是同一个 commit。验证会话把它记成残余。
        $sha = if (-not [string]::IsNullOrWhiteSpace($Sha)) {
            $Sha
        } else {
            (& git rev-parse HEAD 2>$null)
        }
        if ([string]::IsNullOrWhiteSpace($sha)) { $sha = 'nosha' }
        $sha = $sha.Trim()
        # 只认真实的源码改动。要排除两类噪声：
        #   1) `artifacts/` —— 本脚本自己的缓存与输出就写在这里，它必须不算脏，
        #      否则「缓存目录一存在 → 工作树就脏 → 永远不缓存」形成自锁。
        #      （2026-12-07 被 gate-cache.test.ps1 抓到的真 bug。）
        #   2) 未跟踪文件一般不影响编译/测试结果，但**影响打包**，所以仍算脏；
        #      这里只放行 artifacts/。
        $status = @(& git status --porcelain 2>$null | Where-Object {
                $line = [string]$_
                if ($line.Length -lt 4) { return $false }
                $path = $line.Substring(3).Trim().Trim('"')
                # porcelain 的改名格式是 "R  old -> new"，取新名字判
                if ($path -match '->') { $path = ($path -split '->')[-1].Trim() }
                return -not ($path -like 'artifacts/*' -or $path -like 'artifacts\*')
            })
        $isDirty = $status.Count -gt 0
    } finally {
        Pop-Location
    }
    return [pscustomobject]@{ Sha = $sha; Sha8 = $sha.Substring(0, [Math]::Min(8, $sha.Length)); Dirty = $isDirty }
}

# ---------------------------------------------------------------- clear
if ($Action -eq 'clear') {
    $removed = 0
    $pattern = if ([string]::IsNullOrWhiteSpace($Sha) -or $Sha -eq 'all') { '*.json' } else { "*__$(( $Sha.Substring(0,[Math]::Min(8,$Sha.Length)) ))__*.json" }
    Get-ChildItem -LiteralPath $cacheDir -Filter $pattern -ErrorAction SilentlyContinue | ForEach-Object {
        Remove-Item -LiteralPath $_.FullName -Force
        $removed++
    }
    Write-Host (Emit @{ ok = $true; state = 'cleared'; removed = $removed; pattern = $pattern })
    exit 0
}

# ---------------------------------------------------------------- show / run 前置
# show 是"看一眼缓存里有什么"，不需要 -Name；run 才需要。
if ([string]::IsNullOrWhiteSpace($Name) -and $Action -eq 'run') {
    Write-Host (Emit @{ ok = $false; reason = 'run 需要 -Name' })
    exit 2
}
if ($Action -eq 'run' -and [string]::IsNullOrWhiteSpace($Command)) {
    Write-Host (Emit @{ ok = $false; reason = 'run 需要 -Command' })
    exit 2
}

$head = Get-HeadInfo
$cleanTag = if ($head.Dirty) { 'dirty' } else { 'clean' }
$cachePath = Get-CachePath $head.Sha8 $cleanTag

# ---------------------------------------------------------------- show
if ($Action -eq 'show') {
    $entries = @(Get-ChildItem -LiteralPath $cacheDir -Filter '*.json' -ErrorAction SilentlyContinue | ForEach-Object {
            try {
                $j = [System.IO.File]::ReadAllText($_.FullName, [Text.Encoding]::UTF8) | ConvertFrom-Json
                [pscustomobject]@{ file = $_.Name; name = $j.name; sha = $j.sha; exit = $j.exit; ranAt = $j.ranAt; ms = $j.ms }
            } catch {
                [pscustomobject]@{ file = $_.Name; name = 'CORRUPT'; sha = ''; exit = $null; ranAt = ''; ms = $null }
            }
        })
    Write-Host (Emit @{
            ok     = $true; state = 'show'; head = $head.Sha8; dirty = $head.Dirty
            hits   = @($entries | Where-Object { $_.sha -eq $head.Sha })
            total  = $entries.Count
            volume = $Volume
        })
    exit 0
}

# ---------------------------------------------------------------- run：先查缓存
if (-not $head.Dirty -and (Test-Path -LiteralPath $cachePath)) {
    try {
        $hit = [System.IO.File]::ReadAllText($cachePath, [Text.Encoding]::UTF8) | ConvertFrom-Json
        if ($hit.sha -eq $head.Sha -and $null -ne $hit.exit) {
            Write-Host (Emit @{
                    ok = ($hit.exit -eq 0); state = 'cache-hit'; name = $Name
                    sha = $head.Sha8; exit = $hit.exit; ranAt = $hit.ranAt
                    note = '同一 commit 的同一检查已跑过，未重跑'
                })
            exit ([int]$hit.exit)
        }
    } catch {
        # 缓存坏了按未命中处理：重跑比报错好。
    }
}

# ---------------------------------------------------------------- run：执行
#
# 命令交给 **powershell** 执行，不要走 `cmd /c`。
#
# 这条是验证会话在 PR 前抓到的阻塞：本脚本自己的 `.PARAMETER Command` 写的是
# 「整条命令作为一条字符串交给 powershell」，而 gates.md §2 给出的示例正是
#   -Command "cd web; npm run lint"
# 在 cmd 里 `;` 不是分隔符 —— 它会把 `cd web; npm run lint` 整串当成 `cd` 的路径，
# 直接假红；**而失败结果按设计也会被缓存**，于是之后同名检查一律回放这条假红，
# 缓存工具反而变成「永远红」的源头。用 powershell 解析，`;` / `&&` / 管道都与文档一致。
#
# 但只写 `-Command $Command` 还不够：`powershell -Command` 的**进程退出码**不转发
# 原生命令的 `$LASTEXITCODE`（实测 `cmd /c exit 7` → 进程退出 1），门禁会因此把
# 「测试失败 7 条」压成「1」。所以落成临时 .ps1，末尾显式 `exit $LASTEXITCODE`。
$sw = [Diagnostics.Stopwatch]::StartNew()
$stamp = [guid]::NewGuid().ToString('N').Substring(0, 8)
$outFile = Join-Path $cacheDir ("_out__{0}.log" -f $stamp)
$runFile = Join-Path $cacheDir ("_run__{0}.ps1" -f $stamp)
$body = @"
`$global:LASTEXITCODE = 0
$Command
exit `$LASTEXITCODE
"@
# PS 5.1 按 BOM 判编码；命令里可能有中文，写成 UTF-8 with BOM。
[System.IO.File]::WriteAllText($runFile, $body, (New-Object System.Text.UTF8Encoding($true)))
Push-Location -LiteralPath $Repo
try {
    $raw = & powershell -NoProfile -ExecutionPolicy Bypass -File $runFile 2>&1
    $code = $LASTEXITCODE
    if ($null -eq $code) { $code = 0 }
    $text = ($raw | Out-String)
    [System.IO.File]::WriteAllText($outFile, $text, (New-Object System.Text.UTF8Encoding($false)))
} finally {
    Pop-Location
    Remove-Item -LiteralPath $runFile -Force -ErrorAction SilentlyContinue
}
$sw.Stop()

$tail = ''
if (Test-Path -LiteralPath $outFile) {
    try {
        $lines = @([System.IO.File]::ReadAllLines($outFile, [Text.Encoding]::UTF8))
        $start = [Math]::Max(0, $lines.Count - 40)
        $tail = (($lines[$start..($lines.Count - 1)]) -join "`n")
    } catch { }
}

$entry = [pscustomobject]@{
    name  = $Name
    sha   = $head.Sha
    sha8  = $head.Sha8
    volume = $Volume
    exit  = $code
    ms    = [int]$sw.Elapsed.TotalMilliseconds
    ranAt = (Get-Date).ToString('o')
    tail  = $tail
}

# 只有干净工作树才写缓存：dirty 时 sha 相同但内容不同，缓存会骗人。
if (-not $head.Dirty) {
    try {
        [System.IO.File]::WriteAllText($cachePath, ($entry | ConvertTo-Json -Compress -Depth 5), (New-Object System.Text.UTF8Encoding($false)))
    } catch { }
}

Remove-Item -LiteralPath $outFile -Force -ErrorAction SilentlyContinue

Write-Host (Emit @{
        ok    = ($code -eq 0); state = 'ran'; name = $Name
        sha   = $head.Sha8; exit = $code; ms = $entry.ms
        note  = $(if ($head.Dirty) { '工作树有未提交改动，结果未缓存' } else { '结果已缓存' })
        tail  = $tail
    })
exit $code
