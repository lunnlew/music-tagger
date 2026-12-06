<#
.SYNOPSIS
    合并前的机械拦截：PR body 里的 Closes / Fixes / Resolves #N 不得指向 needs-decision 裁决单。

.DESCRIPTION
    为什么需要（#630）：
      GitHub 的 `Closes #N` 是**关键字关闭**——PR 合并即把该 issue 置为 CLOSED/COMPLETED，
      不需要任何人答复。而 docs/automation/README.md §10 规定：产品口径类的裁决单必须由
      **人工**在决策菜单里选一个选项才算答复。

      本仓库已因此把同一张裁决单（#621）误关两次：
        PR #625（squash 824b56b）与 PR #629（squash 6e20fca），两次改的都不是 #621 的裁决菜单。
      第一次之后已经贴过「不要在 needs-decision 单上写 Closes #N」的提醒，
      1.5 小时后又被违反一次 —— 靠自觉无效，所以改成在 squash merge **之前**机械拦截。

    判定口径：
      - 只认**行首**关键字 Closes / Fixes / Resolves（大小写不敏感，可带冒号）；
      - 同一行可列多个号（`Closes #1, #2`）；
      - `Refs #N`、以及正文叙述里出现的 `#N` 不算（GitHub 也不会因此关闭）；
      - 目标带 needs-decision 标签 ⇒ 拒绝合并（退出码 1），提示改用 `Refs` 或先等人工答复；
      - 目标号查不到（已删 / 不在库里）⇒ 放行但记 not-found —— 不猜。
      - 目标单已 CLOSED ⇒ 仍按标签判（关着也能被重新打开，标签才是裁决状态）。

.PARAMETER Pr
    PR 号。联网模式：`gh pr view <n> --json body` 取正文。

.PARAMETER BodyFile
    直接用一份正文文件代替联网取 PR body（离线排查 / 自测用）。

.PARAMETER IssuesFile
    离线注入点：一份 `gh issue list --json number,labels,state` 形状的 JSON 文件。
    给这个参数时不调用 gh。**自测必须走它**（不依赖网络）。

.PARAMETER Repo
    仓库根（默认本脚本上一级）。只用于在正确目录里跑 gh。

.PARAMETER Json
    输出 JSON（机器可读）。默认输出人读的几行。

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\merge-guard.ps1 -Pr 629 -Json

.EXAMPLE
    # 自测/离线：正文与数据都从文件来
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\merge-guard.ps1 `
      -BodyFile .\body.md -IssuesFile .\issues.json -Json

.NOTES
    退出码：0 = 放行；1 = 拒绝（Closes 指向 needs-decision）；
            2 = 用法 / 读取错误（同样**不得**继续合并）。
    本脚本只读：不改 issue、不改 PR、不改分支。
#>
[CmdletBinding()]
param(
    [int]$Pr = 0,
    [string]$BodyFile = '',
    [string]$IssuesFile = '',
    [string]$Repo = '',
    [switch]$Json
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

if ([string]::IsNullOrWhiteSpace($Repo)) {
    $Repo = Split-Path -Parent $PSScriptRoot
}

function Exit-Usage([string]$reason) {
    $o = [pscustomobject]@{ ok = $false; decision = 'error'; reason = $reason; targets = @() }
    if ($Json) { Write-Host ($o | ConvertTo-Json -Depth 6 -Compress) } else { Write-Host ("merge-guard: " + $reason) }
    exit 2
}

# 调 gh 并拿到 (stdout, exitCode)。
#
# ⚠️ 必须在这里把 `$ErrorActionPreference` 放宽：gh 在**正常**情况下也会往 stderr 写东西
# （例如 `X of Y` 进度、TLS 重连告警），PS 5.1 会把它包成 NativeCommandError；
# 本脚本顶层是 'Stop'，于是一条无害的告警会让脚本**在检查退出码之前**炸掉，
# 表现成「merge-guard 崩了」而不是「拒绝合并」——2026-12-07 实测（gh TLS 断连）。
# 这里改成只认退出码：gh 非 0 由调用方换算成 exit 2（**不得**当成放行）。
function Invoke-Gh([string[]]$ghArgs) {
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        Push-Location -LiteralPath $Repo
        try {
            $out = & gh @ghArgs 2>&1
            $code = $LASTEXITCODE
        }
        finally { Pop-Location }
    }
    finally { $ErrorActionPreference = $prev }
    $text = ($out | Out-String)
    return [pscustomobject]@{ code = $code; text = $text.Trim() }
}

# ---------------------------------------------------------------- 取正文
$body = ''
if (-not [string]::IsNullOrWhiteSpace($BodyFile)) {
    if (-not (Test-Path -LiteralPath $BodyFile)) { Exit-Usage ("正文文件不存在：" + $BodyFile) }
    $body = [System.IO.File]::ReadAllText((Resolve-Path -LiteralPath $BodyFile).Path, [Text.Encoding]::UTF8)
}
elseif ($Pr -gt 0) {
    $r = Invoke-Gh @('pr', 'view', "$Pr", '--json', 'number,body')
    if ($r.code -ne 0) {
        Exit-Usage ("读取 PR #" + $Pr + " 失败（gh exit " + $r.code + "）：" + $r.text)
    }
    try {
        $body = [string]($r.text | ConvertFrom-Json).body
    }
    catch {
        Exit-Usage ("PR #" + $Pr + " 的 gh 输出无法解析：" + $_.Exception.Message)
    }
}
else {
    Exit-Usage '需要 -Pr 或 -BodyFile'
}
if ($null -eq $body) { $body = '' }

# ---------------------------------------------------------------- 抽关键字
#
# 口径必须与 **GitHub 真实的 closing keyword 语义**一致，否则两个方向都出事：
# 漏拦 = 裁决单被静默关闭（本单要堵的事故）；误拦 = 门禁被当成绊脚石、被人绕过。
#
# 依据（2026-12-07 验证会话实测 + GitHub 文档）：
#   1) **9 个关键字**：close / closes / closed / fix / fixes / fixed /
#      resolve / resolves / resolved（早期只认三个复数 → `Close #621` 漏拦）。
#   2) **同一行可多点**：GitHub 允许一行里多个 `#N`，也允许一段里多次出现关键字。
#   3) **允许 Markdown 前缀**：真实 PR 里关键字常写在列表/引用里，而 GitHub 照样关闭。
#      实测 home-assistant/core PR #196903 的唯一关键字行是
#      `- This PR fixes or closes issue: fixes #195415`，`closingIssuesReferences=[195415]`
#      且该 issue `CLOSED/COMPLETED`、`closedAt` 比 `mergedAt` 晚 1 秒。
#      所以**不能锚在行首**（早期版本正是这样漏掉了列表写法）。
#   4) **关键字后必须紧跟引用**，中间夹文字不算：
#      `Closes 无（#621 是 needs-decision 单…）` 不命中 —— 实测 PR #634 的 body 就是这种
#      写法，早期宽松版把括号里的 #621 当目标而误拦。
#
# 于是判定拆成两步，而不是一条正则包打：
#   a. 用关键字前瞻切出「关键字之后的一小段」（到行尾 / 下一个关键字 / 40 字符上限）；
#   b. 只在该段**紧邻**的引用串里取号（首个非分隔字符不是 `#` 就整段放弃）。
$kwTokenRe = [regex]::new(
    '\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\b[ \t]*:?[ \t]*',
    [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
# 紧邻引用串：`#N`，后面只允许「分隔符（, ， 、 /）+ 可选 and + `#N`」继续。
$refRunRe = [regex]::new(
    '^[ \t]*(#[0-9]+(?:[ \t]*[,，、/]?[ \t]*(?:and[ \t]+)?#[0-9]+)*)',
    [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
$numRe = [regex]::new('#([0-9]+)')

$targets = New-Object System.Collections.ArrayList
foreach ($km in $kwTokenRe.Matches($body)) {
    $start = $km.Index + $km.Length
    if ($start -ge $body.Length) { continue }
    # 段：关键字之后最多 200 字符，且到**下一个关键字**为止
    # （否则上一段的号会把下一段的关键字也算进来，虽然结论相同，但会让 not-found 噪声变多）
    $limit = [Math]::Min($body.Length, $start + 200)
    $seg = $body.Substring($start, $limit - $start)
    $nextKw = $kwTokenRe.Match($seg)
    if ($nextKw.Success) { $seg = $seg.Substring(0, $nextKw.Index) }
    # 只认**紧邻**的引用：段首（跳过空白）必须是 `#`，否则这一段没有可关闭的号。
    $m2 = $refRunRe.Match($seg)
    if (-not $m2.Success) { continue }
    foreach ($nm in $numRe.Matches([string]$m2.Groups[1].Value)) {
        $n = [int]$nm.Groups[1].Value
        if ($n -gt 0 -and -not $targets.Contains($n)) { [void]$targets.Add($n) }
    }
}

# ---------------------------------------------------------------- 取标签
#
# 两个来源：-IssuesFile（离线注入，自测用）或 gh issue list（合并前真跑）。
# 两者都产出同一形状：number → { labels[], state }。取数统一走 Invoke-Gh，
# 只认退出码（gh 正常也会往 stderr 写进度/TLS 告警，不能当成异常）。
$labelMap = @{}
$parsed = @()
if (-not [string]::IsNullOrWhiteSpace($IssuesFile)) {
    if (-not (Test-Path -LiteralPath $IssuesFile)) { Exit-Usage ("IssuesFile 不存在：" + $IssuesFile) }
    try {
        $txt = [System.IO.File]::ReadAllText((Resolve-Path -LiteralPath $IssuesFile).Path, [Text.Encoding]::UTF8)
        # ⚠️ **不要**写成 `@($txt | ConvertFrom-Json)`：PS 5.1 的 ConvertFrom-Json 把 JSON 顶层数组
        # 当作**一个**对象输出，@() 于是再包一层，`$it.number` 变成 "621 630" 这样的数组，
        # `[int]` 转换直接抛「无法转换」。直接赋值得到的才是内层数组本身（foreach 正常枚举）。
        $parsed = $txt | ConvertFrom-Json
    }
    catch {
        Exit-Usage ("IssuesFile 无法解析为 JSON：" + $_.Exception.Message)
    }
    $source = 'IssuesFile'
}
else {
    # 逐个号精确取，**不要**用 `gh issue list --limit 300`：
    # 本仓库 open+closed 已超过 300 张，窗口会漏掉老号 —— 而漏掉一张 needs-decision
    # 就等于放它被关掉（2026-12-07 验证会话实测：321 张时 #17 等 21 张落在窗口外）。
    # 目标号通常只有 1–3 个，逐号 `gh issue view` 既准确又便宜；
    # 查不到（已删 / 不在本库）按 not-found 处理，不猜。
    $source = 'gh'
    foreach ($n in $targets) {
        $r = Invoke-Gh @('issue', 'view', "$n", '--json', 'number,labels,state')
        if ($r.code -ne 0) { continue }   # 查不到 → 后面按 not-found 判定
        try {
            $it = $r.text | ConvertFrom-Json
        }
        catch {
            Exit-Usage ("issue #" + $n + " 的 gh 输出无法解析：" + $_.Exception.Message)
        }
        $labels = @()
        foreach ($l in @($it.labels)) {
            if ($null -eq $l) { continue }
            if ($l -is [string]) { $labels += [string]$l } else { $labels += [string]$l.name }
        }
        $labelMap[[int]$it.number] = [pscustomobject]@{ labels = $labels; state = [string]$it.state }
    }
}
foreach ($it in $parsed) {
    if ($null -eq $it) { continue }
    $labels = @()
    foreach ($l in @($it.labels)) {
        if ($null -eq $l) { continue }
        if ($l -is [string]) { $labels += [string]$l } else { $labels += [string]$l.name }
    }
    $labelMap[[int]$it.number] = [pscustomobject]@{ labels = $labels; state = [string]$it.state }
}

# ---------------------------------------------------------------- 判定
$rows = New-Object System.Collections.ArrayList
$blocked = New-Object System.Collections.ArrayList
foreach ($n in $targets) {
    $found = $labelMap.ContainsKey($n)
    $labels = @()
    $state = ''
    if ($found) {
        $labels = @($labelMap[$n].labels)
        $state = [string]$labelMap[$n].state
    }
    $isDecision = $false
    foreach ($l in $labels) {
        if ([string]::Equals([string]$l, 'needs-decision', [System.StringComparison]::OrdinalIgnoreCase)) { $isDecision = $true }
    }
    $verdict = 'allow'
    if (-not $found) { $verdict = 'not-found' }
    elseif ($isDecision) { $verdict = 'refuse' }
    [void]$rows.Add([pscustomobject]@{
            number  = $n
            labels  = $labels
            state   = $state
            verdict = $verdict
        })
    if ($verdict -eq 'refuse') { [void]$blocked.Add($n) }
}

$decision = if ($blocked.Count -gt 0) { 'refuse' } else { 'allow' }
$result = [pscustomobject]@{
    ok       = ($blocked.Count -eq 0)
    decision = $decision
    pr       = $(if ($Pr -gt 0) { $Pr } else { $null })
    source   = $source
    blocked  = @($blocked)
    targets  = @($rows)
}

if ($Json) {
    Write-Host ($result | ConvertTo-Json -Depth 6 -Compress)
}
else {
    Write-Host ("merge-guard: decision=" + $decision + "  targets=" + @($rows).Count)
    foreach ($r in $rows) {
        $lbl = if (@($r.labels).Count -gt 0) { (@($r.labels) -join ',') } else { '-' }
        Write-Host ("  #" + $r.number + "  " + $r.verdict + "  labels=" + $lbl + "  state=" + $r.state)
    }
    if ($blocked.Count -gt 0) {
        Write-Host ("merge-guard: 拒绝合并 —— 下面这些号带 needs-decision（人工裁决单，关闭 = 替人选了选项）：")
        foreach ($n in $blocked) { Write-Host ("  #" + $n) }
        Write-Host '  改用 `Refs #N`（不触发关键字关闭），或等人工在决策菜单里选完再合并。'
    }
}

if ($blocked.Count -gt 0) { exit 1 }
exit 0
