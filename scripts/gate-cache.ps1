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

    # 命令从文件读取（UTF-8）。给这个参数时忽略 -Command。
    #
    # 为什么需要：把命令作为**命令行参数**传递时，PowerShell 会先解析引号，
    # 未闭合引号在这一层就被吃掉、变成合法命令 —— 语法错传不进去也测不出来
    # （2026-12-07 实测：直接传参 exit 0，走文件则正确判 1）。
    # 长命令（docker run ... gate.sh）同样会踩引号转义，走文件更稳。
    [string]$CommandFile = '',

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
# 键 = <nameHash>__<sha8>__<clean|dirty>__<volHash>.json
#
# 四个成分都不能少：
#   nameHash —— 不同检查不能互相顶替
#   sha      —— 代码变了必须失效
#   dirty    —— **有未提交改动时 sha 相同但内容不同**，绝不能复用缓存。
#               dirty 的条目自己不会被写（见下）。
#   volHash  —— ctest 在不同 target 卷上的结果不可互换（暖卷假红是已知坑）
#
# ⚠️ **必须用哈希，不能做"把非法字符替换成 -"的归一化**（2026-12-07 验证抓到的阻塞级 bug）：
#   `mt-target-v1.2` 与 `mt-target-v1-2` 归一化后都是 `mt-target-v1-2`，
#   于是两个**不同卷**共用一条缓存 —— 一个卷上的失败会被另一卷当成功复用。
#   检查名同理（`a:b` 与 `a-b` 碰撞）。哈希没有有损折叠，天然不会撞。
#   前缀保留一段可读的人类标签，只用于排查，**不参与**唯一性判定。
function Get-KeyHash([string]$s) {
    if ([string]::IsNullOrEmpty($s)) { return 'none' }
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($s))
        return (-join ($bytes[0..7] | ForEach-Object { $_.ToString('x2') }))
    } finally { $sha.Dispose() }
}

# 只用于人眼排查的可读前缀（截断 + 去非法字符），**不参与唯一性**
function Get-HumanTag([string]$s, [int]$max = 24) {
    if ([string]::IsNullOrWhiteSpace($s)) { return 'none' }
    $t = ($s -replace '[^0-9A-Za-z\-_]', '-').Trim('-')
    if ($t.Length -gt $max) { $t = $t.Substring(0, $max) }
    if ([string]::IsNullOrEmpty($t)) { $t = 'x' }
    return $t
}

function Get-CachePath([string]$sha8, [string]$cleanTag) {
    $nameHash = Get-KeyHash $Name
    $nameTag = Get-HumanTag $Name 20
    $volHash = Get-KeyHash $Volume
    $volTag = Get-HumanTag $Volume 20
    return Join-Path $cacheDir ("{0}-{1}__{2}__{3}__{4}-{5}.json" -f $nameTag, $nameHash, $sha8, $cleanTag, $volTag, $volHash)
}

function Get-HeadInfo {
    Push-Location -LiteralPath $Repo
    try {
        # -Sha 对 run / show 都生效（PR 前验证会话常要按某个 sha 复核，
        # 那时 HEAD 可能已因另一次提交而前移）。这不是「装饰参数」：
        # 早先只有 show 认它，run 静默忽略 —— 于是按 -Sha 跑出来的结果被记到
        # HEAD 名下，缓存键与真实被测 commit 不是同一个（验证会话记为残余）。
        $sha = if (-not [string]::IsNullOrWhiteSpace($Sha)) {
            $Sha
        } else {
            (& git rev-parse HEAD 2>$null)
        }
        if ([string]::IsNullOrWhiteSpace($sha)) { $sha = 'nosha' }
        $sha = $sha.Trim()
        # 只认真实的源码改动。要排除三类噪声：
        #   1) `artifacts/` —— 本脚本自己的缓存与输出就写在这里，它必须不算脏，
        #      否则「缓存目录一存在 → 工作树就脏 → 永远不缓存」形成自锁。
        #      （2026-12-07 被 gate-cache.test.ps1 抓到的真 bug。）
        #   2) 未跟踪文件一般不影响编译/测试结果，但**影响打包**，所以仍算脏；
        #      这里只放行 artifacts/ 与下面的 .tmp-*。
        #   3) 仓库根的 `.tmp-*` / `.tmp/` —— 自动化写 issue/comment 正文与稽核快照的
        #      **必然产物**（`scripts/gh-write.ps1` 要求先落盘再提交）。它们从不提交、
        #      也从不参与编译/测试/打包（已核实 `scripts/tauri-build.ps1` 只取
        #      `target\release\bundle`，不扫仓库根；`web/dist` 只由 `web/` 构建）。
        #      不放行它们时，只要自动化按契约写过一次正文，工作树就永远脏 ⇒
        #      `-Action run` 永不写缓存 ⇒ 生产路径命中率恒为 0（#637）。
        #      **只放行这两个前缀，不放宽到所有未跟踪文件** —— 别的未跟踪文件
        #      仍算脏（可能被打包带走），既有用例 `an untracked file makes the tree dirty` 钉着这一点。
        #
        # 🚨 **放行只对"未跟踪"成立，必须连状态码一起看**（#660：这是与 #637 方向相反的缺陷）：
        #   porcelain 的第一列/第二列是**状态码**，不是路径的一部分。
        #   `.tmp-*` 被 `.gitignore` 忽略（`/.tmp-*`），正常只会以 `??`（未跟踪）出现 ——
        #   那是噪声。但只要有人 `git add -f` 把它纳入版本库，之后的修改就是 ` M`，
        #   那是一次**真实的源码改动**，路径前缀照样匹配 `.tmp-*`。
        #   早先只看路径不看状态码，于是已跟踪的 `.tmp-*` / `artifacts/` 被改后仍判"不脏"
        #   ⇒ 第二次 `-Action run` **cache-hit**，门禁拿上一次 commit 的结论放行一个已改动的文件
        #   —— 缓存静默复用旧结论，是比"白跑"严重得多的失效方向。
        #   所以放行条件 = 「路径匹配噪声前缀」**且**「状态码是 `??`」。
        $status = @(& git status --porcelain 2>$null | Where-Object {
                $line = [string]$_
                if ($line.Length -lt 4) { return $false }
                # 前两列是状态码：`??` 未跟踪 / ` M` 已跟踪被改 / `A ` 暂存新增 / `R ` 改名 …
                $code = $line.Substring(0, 2)
                $path = $line.Substring(3).Trim().Trim('"')
                # porcelain 的改名格式是 "R  old -> new"，取新名字判
                if ($path -match '->') { $path = ($path -split '->')[-1].Trim() }
                $isUntracked = ($code -eq '??')
                return -not ($isUntracked -and (
                        $path -like 'artifacts/*' -or $path -like 'artifacts\*' -or
                        $path -like '.tmp-*' -or $path -like '.tmp\*' -or $path -like '.tmp/*'
                    ))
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
# -CommandFile 优先：从文件读命令，避开命令行引号解析（见参数注释）
if (-not [string]::IsNullOrWhiteSpace($CommandFile)) {
    if (-not (Test-Path -LiteralPath $CommandFile)) {
        Write-Host (Emit @{ ok = $false; reason = "CommandFile 不存在：$CommandFile" })
        exit 2
    }
    $Command = [System.IO.File]::ReadAllText((Resolve-Path -LiteralPath $CommandFile).Path, [System.Text.Encoding]::UTF8)
}
if ($Action -eq 'run' -and [string]::IsNullOrWhiteSpace($Command)) {
    Write-Host (Emit @{ ok = $false; reason = 'run 需要 -Command 或 -CommandFile' })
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
# 命令交给 **PowerShell** 执行，不是 `cmd /c`（2026-12-07 验证抓到的阻塞级 bug）：
#   文档里写的是 `cd web; npm run lint` —— 分号在 cmd 里不是分隔符，
#   `cmd /c` 会报 "The system cannot find the path specified." 并 exit 1，
#   而这个假红**会被写入缓存**，同 sha 下永远复用。
#   用 PowerShell 执行则 `;` 是合法的句子分隔符，与文档一致。
#   纯 cmd 风格的单条命令（如 `cmd /c exit 7`）在 PowerShell 里同样能跑。
#
# 输出重定向仍走文件而不是 PowerShell 的 `>`，避免 UTF-16 落盘（README §17 同源坑）。
$sw = [Diagnostics.Stopwatch]::StartNew()
#
# ── 退出码怎么取才可靠 ────────────────────────────────────────────────
# 这一块踩了四个坑，每个都是实测出来的，全部记在这里避免下次重犯：
#
# 坑 1 `& powershell -Command "& { <cmd> }"` 不带出内层退出码
#      实测 `cmd /c exit 7` 外层拿到 0 → 失败被缓存成成功。
#      解法：子进程里显式 `exit <码>`。
#
# 坑 2 「命令不存在」是语句级错误，**不设置** `$LASTEXITCODE`
#      `exit $LASTEXITCODE` 于是带出旧值（常常 0）。
#      实测 `sh scripts/gate.sh`（本机无 sh）→ CommandNotFound → 外层 exit 0。
#      解法：一并检查错误集里的 CommandNotFound。
#
# 坑 3 「语法错」同上，但判据在 `CategoryInfo.Category` 而非 FQID
#      `npm run lint && npm test`：`&&` 在 PS 5.1 不是合法分隔符 → 解析失败 →
#      被判 exit 0 并**写入缓存**，整个 sha 复用假绿（第 3 轮验证抓到）。
#      解法：ParseException / Category==ParserError 也算致命。
#
# 坑 4（最隐蔽）用 here-string 传命令，会把语法错误**吃掉**
#      先前把命令塞进 `Invoke-Expression @'<cmd>'@`。单引号 here-string 不解析内容，
#      于是 `Write-Output "unterminated` 变成"合法"输入、静默执行、exit 0 ——
#      假绿。解法：**命令写进独立文件**，子进程用 `. <文件>` 点源执行，
#      完全不经过任何引号/here-string 转义层。
#
# 判据（宁可真红也不要假绿，但也不能假红）：
#   致命 = CommandNotFound 或 ParseException / ParserError
#   **不致命** = NativeCommandError（docker/cargo 把正常进度写 stderr，exit 0）
# ─────────────────────────────────────────────────────────────────────
$sw = [Diagnostics.Stopwatch]::StartNew()
$outFile = Join-Path $cacheDir ("_out__{0}.log" -f [guid]::NewGuid().ToString('N').Substring(0, 8))
$cmdFile = Join-Path $cacheDir ("_cmd__{0}.ps1" -f [guid]::NewGuid().ToString('N').Substring(0, 8))
# 命令原样落盘（UTF-8 无 BOM）。写失败就直接报错，不要静默降级。
[System.IO.File]::WriteAllText($cmdFile, $Command, (New-Object System.Text.UTF8Encoding($false)))
$runnerFile = Join-Path $cacheDir ("_run__{0}.ps1" -f [guid]::NewGuid().ToString('N').Substring(0, 8))
$runner = @"
# ── 执行模型：命令在**独立子进程**里跑，退出码就是结论 ──────────────────
#
# 2026-12-07 前三轮验证连续挖出四类假绿（失败被判 exit 0 并写入缓存）：
#   1. 键碰撞 → 不同卷/检查名互相顶替
#   2. 语法错 → bash 风格的双 ampersand 连接符在 PS 5.1 不是合法分隔符
#   3. 运行时错误 → throw / Get-Content 缺文件 / [int]::Parse('abc')
#   4. **豁免可伪造** → 靠 `$fid -match 'NativeCommandError'` 豁免，
#      而 `-ErrorId` 是调用方可控字符串：`Write-Error -ErrorId NativeCommandError`
#      能伪造豁免，把真错误放过去。
#
# 现在的做法：**不做任何基于错误文本的判断**。
# 子进程里设 `$ErrorActionPreference = 'Stop'`，于是：
#   - cmdlet 的运行时错误（throw / 缺文件 / 类型转换 / Write-Error）
#     → **终止** → 子进程退出码非 0 → 判失败。伪造不了。
#   - native 命令把正常进度写 stderr（docker / cargo）
#     → 只是 NativeCommandError 记录，**不终止** → 退出码仍是 0 → 判成功。
#     实测：PS 5.1 里 native stderr 不受 ErrorActionPreference 影响。
#   - 原生程序退出码 → 子进程最后 `exit $LASTEXITCODE` 原样透传。
# 命令**单独跑在子进程**还有一个好处：命令体里的 `exit 0` 只终止那个子进程，
# 不会绕过父进程的判定。
Set-Location -LiteralPath '$Repo'
`$ErrorActionPreference = 'Stop'
`$global:LASTEXITCODE = 0
`$code = [System.IO.File]::ReadAllText('$cmdFile', [System.Text.Encoding]::UTF8)
`$sb = `$null
`$parseFailed = `$false
try {
    `$sb = [scriptblock]::Create(`$code)
} catch {
    `$parseFailed = `$true
    [Console]::Error.WriteLine('gate-cache: 命令解析失败 -> ' + [string]`$_.Exception.Message)
}
if (`$parseFailed) { exit 1 }
try {
    & `$sb
} catch {
    [Console]::Error.WriteLine('gate-cache: 命令执行出错 -> ' + [string]`$_.Exception.Message)
    exit 1
}
`$native = `$LASTEXITCODE
if (`$null -ne `$native) {
    `$n = 0
    if (-not [int]::TryParse([string]`$native, [ref]`$n)) { exit 1 }   # 非法退出码按失败
    exit `$n
}
exit 0
"@
[System.IO.File]::WriteAllText($runnerFile, $runner, (New-Object System.Text.UTF8Encoding($true)))
# 用 cmd 层重定向，**不要**用 PowerShell 的 `*>`：
# `*>` 会把子进程写到 stderr 的内容包装成 NativeCommandError 抛给本脚本，
# 而 `$ErrorActionPreference='Stop'` 下这个错误会**中断本脚本**，
# 于是 JSON 结果行根本不输出（2026-12-07 第 5 次实测）。
# cmd 层重定向只是纯字节级转发，不参与 PowerShell 的错误流。
$cmdLine = '"' + (Get-Command powershell.exe).Source + '" -NoProfile -ExecutionPolicy Bypass -File "' + $runnerFile + '" > "' + $outFile + '" 2>&1'
cmd /c $cmdLine | Out-Null
$code = $LASTEXITCODE
$code = $LASTEXITCODE
$sw.Stop()
Remove-Item -LiteralPath $cmdFile -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $runnerFile -Force -ErrorAction SilentlyContinue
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
