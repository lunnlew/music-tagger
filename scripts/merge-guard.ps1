<#
.SYNOPSIS
    合并前的机械拦截：PR 将要关闭的 issue 里，不得有 needs-decision 裁决单。

.DESCRIPTION
    为什么需要（#630）：
      GitHub 的 closing keyword（`Closes #N` / `Fixes #N` / …）在 PR **合并瞬间**把目标
      issue 置为 CLOSED/COMPLETED，不需要任何人答复。而 docs/automation/README.md §10
      规定：裁决单必须由**人工**在决策菜单里选一个选项才算答复。

      本仓库已因此把同一张裁决单（#621）误关两次：
        PR #625（squash 824b56b）与 PR #629（squash 6e20fca），两次改的都不是 #621 的决策菜单。
      第一次之后已经贴过「不要在 needs-decision 单上写 Closes #N」的提醒，
      1.5 小时后又被违反一次 —— 靠自觉无效，所以改成合并前机械拦截。

    为什么**不**自己解析 PR body（2026-12-07 两轮验证的结论）：
      第一版按 GitHub 文档用正则抽 `closes|fixes|resolves #N`，两轮验证各抓出一批
      「和 GitHub 实际行为不一致」的反例，方向还是相反的：
        - 误拦：`the same fix #193437 made for …`（home-assistant/core PR #196773 的 body）
          GitHub 的 `closingIssuesReferences` 是空的，正则却当成关闭 → 拒绝合并；
        - 漏拦：`Fixes OWNER/REPO#N` 与 `Fixes https://github.com/o/r/issues/N`
          GitHub 会关（k8s PR #144030 实测关掉了 #134513），正则抽不到 → 放行；
        - 漏拦：`- This PR fixes or closes issue: fixes #195415`（列表前缀）会关，
          早期版本锚在行首 → 放行。
      这三个形态说明「GitHub 到底会关哪些单」是 GitHub 自己的解析结果，不该由本脚本猜。
      现在直接读 `gh pr view <n> --json closingIssuesReferences` —— **它就是合并时会被关闭的那批单**。

    判定：
      PR 将要关闭的单 ∩ 带 needs-decision 标签的单 ≠ ∅  ⇒ 拒绝合并（退出码 1）
      否则                                              ⇒ 放行（退出码 0）
      取数失败 / 参数不足                                ⇒ 退出码 2（同样不得继续合并）

    needs-decision 集合用 `gh issue list --label needs-decision --state all` 取：
    **按标签过滤**，不受 open/closed 总量影响（早先按 `--limit 300` 拉全量会漏老号，
    而漏掉一张裁决单就等于放它被关掉）。

.PARAMETER Pr
    PR 号。联网：`gh pr view <n> --json body,closingIssuesReferences`。

.PARAMETER ClosingRefsFile
    离线注入点：一份 `gh pr view --json closingIssuesReferences` 形状的 JSON
    （`[{"number":621}, …]` 或 `[621, …]`）。给这个参数时不读取 PR。

.PARAMETER IssuesFile
    离线注入点：一份 `gh issue list --json number,labels,state` 形状的 JSON，
    只用来判断「目标是不是裁决单」。给这个参数时不调用 gh。

.PARAMETER Repo
    仓库根（默认本脚本上一级）。只用于在正确目录里跑 gh。

.PARAMETER Json
    输出 JSON（机器可读）。默认输出人读的几行。

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\merge-guard.ps1 -Pr 629

.EXAMPLE
    # 自测 / 离线：两边的数据都从文件来，不联网
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\merge-guard.ps1 `
      -ClosingRefsFile .\refs.json -IssuesFile .\issues.json -Json

.NOTES
    退出码：0 = 放行；1 = 拒绝（会关闭 needs-decision）；2 = 用法 / 取数错误（不得合并）。
    本脚本只读：不改 issue、不改 PR、不改分支。
#>
[CmdletBinding()]
param(
    [int]$Pr = 0,
    [string]$ClosingRefsFile = '',
    [string]$IssuesFile = '',
    [string]$Repo = '',
    [switch]$Json
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

if ([string]::IsNullOrWhiteSpace($Repo)) {
    $Repo = Split-Path -Parent $PSScriptRoot
}

function Exit-Error([string]$reason) {
    $o = [pscustomobject]@{ ok = $false; decision = 'error'; reason = $reason; blocked = @(); targets = @() }
    if ($Json) { Write-Host ($o | ConvertTo-Json -Depth 6 -Compress) } else { Write-Host ("merge-guard: " + $reason) }
    exit 2
}

# 调 gh：**只认退出码**。
# gh 在正常时也会往 stderr 写进度 / TLS 告警，PS 5.1 会包成 NativeCommandError；
# 本脚本顶层是 'Stop'，若不放宽就会在检查退出码之前炸掉 —— 那样「取数失败」看起来像
# 「脚本崩了」，而不是「明确拒绝」。取数失败必须走 exit 2，绝不能静默放行。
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
    return [pscustomobject]@{ code = $code; text = (($out | Out-String).Trim()) }
}

# PS 5.1 的 ConvertFrom-Json 把 JSON 顶层数组当成**一个**对象输出；
# 再套 `@(...)` 会多包一层（`$x.number` 变成 "1 2" 数组）。所以直接赋值，别套 @()。
function Convert-Array([string]$text) {
    $v = $text | ConvertFrom-Json
    if ($null -eq $v) { return @() }
    return @($v | ForEach-Object { $_ })
}

function Get-Numbers($items) {
    $nums = New-Object System.Collections.ArrayList
    foreach ($it in $items) {
        if ($null -eq $it) { continue }
        $raw = $null
        if ($it -is [int] -or $it -is [long] -or $it -is [double] -or $it -is [string]) { $raw = [string]$it }
        elseif ($null -ne $it.number) { $raw = [string]$it.number }
        if ([string]::IsNullOrWhiteSpace($raw)) { continue }
        $n = 0
        if (-not [int]::TryParse($raw, [ref]$n)) { continue }
        if ($n -gt 0 -and -not $nums.Contains($n)) { [void]$nums.Add($n) }
    }
    return $nums
}

# ---------------------------------------------------------------- 1) PR 会关闭哪些单
$targets = New-Object System.Collections.ArrayList
$source = ''
if (-not [string]::IsNullOrWhiteSpace($ClosingRefsFile)) {
    if (-not (Test-Path -LiteralPath $ClosingRefsFile)) { Exit-Error ("ClosingRefsFile 不存在：" + $ClosingRefsFile) }
    try {
        $txt = [System.IO.File]::ReadAllText((Resolve-Path -LiteralPath $ClosingRefsFile).Path, [Text.Encoding]::UTF8)
        $targets = Get-Numbers (Convert-Array $txt)
    }
    catch { Exit-Error ("ClosingRefsFile 无法解析为 JSON：" + $_.Exception.Message) }
    $source = 'ClosingRefsFile'
}
elseif ($Pr -gt 0) {
    $r = Invoke-Gh @('pr', 'view', "$Pr", '--json', 'body,closingIssuesReferences')
    if ($r.code -ne 0) { Exit-Error ("读取 PR #" + $Pr + " 失败（gh exit " + $r.code + "）：" + $r.text) }
    try {
        $prv = $r.text | ConvertFrom-Json
    }
    catch { Exit-Error ("PR #" + $Pr + " 的 gh 输出无法解析：" + $_.Exception.Message) }
    if ($null -eq $prv.closingIssuesReferences) {
        Exit-Error ("PR #" + $Pr + " 的 gh 输出里没有 closingIssuesReferences 字段（gh 版本过旧？）")
    }
    # 直接用对象（不要 `| ConvertTo-Json -AsArray`：PS 5.1 没有这个开关）。
    $targets = Get-Numbers @($prv.closingIssuesReferences)
    $source = 'closingIssuesReferences'
}
else {
    Exit-Error '需要 -Pr 或 -ClosingRefsFile'
}

# ---------------------------------------------------------------- 2) 哪些是裁决单
$decision = @{}
if (-not [string]::IsNullOrWhiteSpace($IssuesFile)) {
    if (-not (Test-Path -LiteralPath $IssuesFile)) { Exit-Error ("IssuesFile 不存在：" + $IssuesFile) }
    try {
        $txt = [System.IO.File]::ReadAllText((Resolve-Path -LiteralPath $IssuesFile).Path, [Text.Encoding]::UTF8)
        $issues = Convert-Array $txt
    }
    catch { Exit-Error ("IssuesFile 无法解析为 JSON：" + $_.Exception.Message) }
    $issueSource = 'IssuesFile'
}
else {
    # 只拉带标签的那一小撮：按标签过滤，不受总量/分页窗口影响。
    $r = Invoke-Gh @('issue', 'list', '--label', 'needs-decision', '--state', 'all', '--limit', '200', '--json', 'number,labels,state')
    if ($r.code -ne 0) { Exit-Error ("读取 needs-decision 单失败（gh exit " + $r.code + "）：" + $r.text) }
    try {
        $issues = Convert-Array $r.text
    }
    catch { Exit-Error ("gh issue list 输出无法解析：" + $_.Exception.Message) }
    $issueSource = 'gh'
}
foreach ($it in $issues) {
    if ($null -eq $it) { continue }
    $n = 0
    if (-not [int]::TryParse([string]$it.number, [ref]$n)) { continue }
    $isDecision = $false
    foreach ($l in @($it.labels)) {
        if ($null -eq $l) { continue }
        $name = if ($l -is [string]) { [string]$l } else { [string]$l.name }
        if ([string]::Equals($name, 'needs-decision', [System.StringComparison]::OrdinalIgnoreCase)) { $isDecision = $true }
    }
    $decision[$n] = $isDecision
}

# ---------------------------------------------------------------- 3) 判定
$rows = New-Object System.Collections.ArrayList
$blocked = New-Object System.Collections.ArrayList
foreach ($n in $targets) {
    $isDecision = $false
    $known = $decision.ContainsKey($n)
    if ($known) { $isDecision = [bool]$decision[$n] }
    $verdict = if ($isDecision) { 'refuse' } else { 'allow' }
    [void]$rows.Add([pscustomobject]@{
            number  = $n
            verdict = $verdict
            decision = $isDecision
        })
    if ($isDecision) { [void]$blocked.Add($n) }
}

$result = [pscustomobject]@{
    ok            = ($blocked.Count -eq 0)
    decision      = $(if ($blocked.Count -gt 0) { 'refuse' } else { 'allow' })
    pr            = $(if ($Pr -gt 0) { $Pr } else { $null })
    refsSource    = $source
    issueSource   = $issueSource
    closingRefs   = @($targets)
    blocked       = @($blocked)
    targets       = @($rows)
}

if ($Json) {
    Write-Host ($result | ConvertTo-Json -Depth 6 -Compress)
}
else {
    Write-Host ("merge-guard: decision=" + $result.decision + "  closing=" + @($targets).Count + "  source=" + $source)
    foreach ($r in $rows) {
        Write-Host ("  #" + $r.number + "  " + $r.verdict + $(if ($r.decision) { "  (needs-decision)" } else { '' }))
    }
    if ($blocked.Count -gt 0) {
        Write-Host 'merge-guard: 拒绝合并 —— 本 PR 合并时会关闭下面这些裁决单，而它们必须由人在决策菜单里选：'
        foreach ($n in $blocked) { Write-Host ("  #" + $n) }
        Write-Host '  处置：把 body 里的 `Closes #N` 改成 `Refs #N`（或先等人工答复）。'
    }
    elseif (@($targets).Count -eq 0) {
        Write-Host 'merge-guard: 本 PR 不会关闭任何 issue。'
    }
}

if ($blocked.Count -gt 0) { exit 1 }
exit 0
