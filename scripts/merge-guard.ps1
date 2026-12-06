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
# 只认**行首关键字 + 紧跟的 issue 引用**，与 GitHub 的 closing keyword 语义一致：
#   `Closes #621` / `Closes: #621` / `Closes #630, #621` / `Fixes #1 and #2`  → 命中
#   `Closes 无（#621 是 needs-decision 单…）`                                 → **不命中**
#     （关键字后面不是引用而是文字，GitHub 不会因此关闭；2026-12-07 实测 PR #634 的 body
#      就是这种写法，早期版本把它误判成「要关 #621」而拒绝合并 —— 误拦会逼人绕过门禁。）
#   `Refs #621`、正文叙述里的 `#N`                                          → 不命中
#
# 关键字后面只允许「冒号 / 空白 / 逗号顿号等分隔符 / and」+ 若干个 `#N`。
$kwRe = [regex]::new(
    '(?m)^[ \t]*(?:closes|fixes|resolves)[ \t]*:?[ \t]*(#[0-9]+(?:[ \t]*[,，、/]?[ \t]*(?:and[ \t]+)?#[0-9]+)*)',
    [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
$numRe = [regex]::new('#([0-9]+)')

$targets = New-Object System.Collections.ArrayList
foreach ($m in $kwRe.Matches($body)) {
    $tail = [string]$m.Groups[1].Value
    foreach ($nm in $numRe.Matches($tail)) {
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
    $r = Invoke-Gh @('issue', 'list', '--state', 'all', '--limit', '300', '--json', 'number,labels,state')
    if ($r.code -ne 0) {
        Exit-Usage ("读取 issue 标签失败（gh exit " + $r.code + "）：" + $r.text)
    }
    try {
        # 同上：不再套 @()
        $parsed = $r.text | ConvertFrom-Json
    }
    catch {
        Exit-Usage ("gh issue list 输出无法解析：" + $_.Exception.Message)
    }
    $source = 'gh'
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
