<#
.SYNOPSIS
    合并前的机械拦截：PR 将要关闭的 issue 里，不得有 needs-decision 裁决单。

.DESCRIPTION
    为什么需要（#630）：
      GitHub 的 closing keyword（`Closes #N` / `Fixes #N` / …）在 PR **合并瞬间**把目标
      issue 置为 CLOSED/COMPLETED，不需要任何人答复。而 docs/automation/README.md §10
      规定：裁决单必须由**人工**在决策菜单里选一个选项才算答复。

      本仓库已因此把同一张裁决单（#621）误关三次：
        PR #625（squash 824b56b）、PR #629（squash 6e20fca）——PR body 的 `Closes #621`；
        PR #647（squash d26fb4b）——**squash commit message** 里的 `Closes #621`。
      第三次就发生在本守卫自己的修复 PR 上，而守卫当时返回 allow/exit 0（#649）。
      头两次之后都贴过「不要在 needs-decision 单上写 Closes #N」的提醒，靠自觉无效，
      所以改成合并前机械拦截。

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

    为什么还必须扫 commit message（#649）：
      `closingIssuesReferences` **不覆盖** squid commit message 这条路。本仓库一律 squash merge，
      GitHub 把分支里各子提交的 message 拼进最终 commit，并对它同样执行 closing keyword 解析。
      d26fb4b 的 message 正文里就有一句 `PR #629 → refuse（它确实写了 Closes #621）`，
      合并后 2 秒 #621 被关闭，而 `gh pr view 647 --json closingIssuesReferences` 是 `[]`
      —— 守卫对这条路完全失明，给出的是**假绿**（比没有守卫更糟）。

      这条路没有 API 可以问「这些 commit 会关闭谁」，只能解析。所以这里对 commit message
      **复用同一份判定函数** `Get-ClosingRefsFromText`（body 与 commit 一个口径，避免两套漂移），
      但只用文档规定的**紧邻**语法：关键字后只允许冒号/空白，再紧跟引用。
      这样 `Closes 无（#621 是 …）`（中间夹了文字）不会被当成关闭 —— 那是 PR #634 body 的真实写法，
      早期宽松版误拦过它；而 d26fb4b 里真实的 `Closes #621` / `close #621` 会被抓到。

      已知取舍：commit message 里的 `the same fix #193437 made for …` 这种散文会被误判为关闭。
      影响面被「目标必须是本仓 needs-decision 单」挡掉绝大部分；真撞上时改一句 message 即可，
      代价远小于丢掉一张裁决单。

    跨仓库（#649 第 1 条）：
      `closingIssuesReferences` 的每一项都带 `repository`。body 写 `Fixes other/repo#17` 时
      GitHub 关的是**对方仓库**的 #17；本仓 #17 恰好是裁决单也不能因此拒绝合并。
      所以只认 `repository.nameWithOwner` 等于本仓的项（缺字段的老 gh 按本仓处理）。
      commit message 里的显式 `owner/repo#N` 同理。

    判定：
      PR 将要关闭的单（closingIssuesReferences ∪ commit message）∩ 带 needs-decision 标签的单 ≠ ∅
        ⇒ 拒绝合并（退出码 1）
      否则                          ⇒ 放行（退出码 0）
      取数失败 / 参数不足 / 本仓 slug 未知  ⇒ 退出码 2（同样不得继续合并）

    needs-decision 判定按**目标号逐个** `gh issue view`（#649 第 2 条）：
    早先按 `gh issue list --label needs-decision --limit 200` 拉一页，裁决单超过 200 张时
    窗口外的号会被当成「不是裁决单」而放行 —— 而漏掉一张裁决单就是这个守卫要堵的事故。
    目标通常 1–3 个，逐个查是常数成本，且精确优先于批量。

.PARAMETER Pr
    PR 号。联网：`gh pr view <n> --json body,closingIssuesReferences,commits,headRepository`。

.PARAMETER ClosingRefsFile
    离线注入点：一份 `gh pr view --json closingIssuesReferences` 形状的 JSON
    （`[{"number":621}, …]` 或 `[621, …]`，可带 `repository`）。给这个参数时不读取 PR。

.PARAMETER PrInfoFile
    离线注入点：**整份** `gh pr view --json body,closingIssuesReferences,commits,headRepository`
    的输出（一个对象，不是数组）。用来在离线状态下压 #648 R2 的 fail-closed 分支
    （缺 `closingIssuesReferences` / 缺 `commits` / 拿不到本仓 slug 都必须 exit 2）。
    给了它就不再走 gh，但其余字段的**校验完全同 -Pr 路径**（同一个代码路径，不是复制的）。

.PARAMETER CommitsFile
    离线注入点：一份 `gh pr view --json commits` 形状的 JSON（`[{"messageHeadline":…,"messageBody":…}, …]`，
    也接受 `[{"message":…}]` 或 `["message", …]`）。给这个参数时不读取 PR 的 commits。

.PARAMETER RepoSlug
    本仓 `owner/repo`，用于区分「本仓 #N」与「对方仓库 #N」。
    走 `-Pr` 时依次尝试：`headRepository.nameWithOwner`（仅同仓 PR 可信）→ git remote origin；
    都取不到就 exit 2（不许放行）。离线注入时可显式给。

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
    [string]$PrInfoFile = '',
    [string]$CommitsFile = '',
    [string]$RepoSlug = '',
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
            Write-GhCallLog $ghArgs
            $out = & gh @ghArgs 2>&1
            $code = $LASTEXITCODE
        }
        finally { Pop-Location }
    }
    finally { $ErrorActionPreference = $prev }
    return [pscustomobject]@{ code = $code; text = (($out | Out-String).Trim()) }
}

# gh 的**调用形状**记录器：每次调用 gh 都往 $env:GH_CALL_LOG 追加一行
# （参数用 \u0001 分隔，避免空格歧义）。测试用它断言「按目标号逐个查」而不是
# 「一次性拉一页 needs-decision」（#649 建议修法第 2 条：分页窗口会漏）。
function Write-GhCallLog([string[]]$ghArgs) {
    $log = $env:GH_CALL_LOG
    if ([string]::IsNullOrWhiteSpace($log)) { return }
    try {
        [System.IO.File]::AppendAllText($log, (($ghArgs -join [char]1) + "`n"), (New-Object System.Text.UTF8Encoding($false)))
    }
    catch { }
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

# GitHub 的 closing keyword 有 9 个形态（文档只列了 3 个 + 完整表）。
# 与 body 判定同一份实现：改了这里，两条输入路径一起变，不会漂移。
$script:ClosingKeyword = '(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\b'

# 一个引用：`#N` / `owner/repo#N` / `https://github.com/owner/repo/issues/N`
$script:ClosingRefToken = '(?i)(?:(?<slug1>[A-Za-z0-9_.\-]+/[A-Za-z0-9_.\-]+)\s*#(?<num1>\d+)|https?://(?:www\.)?github\.com/(?<slug2>[A-Za-z0-9_.\-]+/[A-Za-z0-9_.\-]+)/issues/(?<num2>\d+)|#(?<num3>\d+))'

# 链内分隔：英文逗号 / 分号 / 中文顿号逗号 / and / 斜杠 / 空白。
$script:ClosingGap = '(?i)(?:\s*[,;、，]\s*|\s+and\s+|\s*/\s*|\s+)'

# 从一段文本里抽「会被 GitHub 关闭」的引用。
# 只认**紧邻**语法：关键字后允许冒号与空白，再紧跟引用链 —— 这是 GitHub 文档的形态。
# 返回 @( @{ number = 621; slug = '' } , … )，slug 非空表示显式跨仓引用。
function Get-ClosingRefsFromText([string]$text) {
    $out = New-Object System.Collections.ArrayList
    if ([string]::IsNullOrWhiteSpace($text)) { return $out }

    $kw = [regex]::new($script:ClosingKeyword)
    $token = [regex]::new($script:ClosingRefToken)
    # 锚在关键字之后：只允许冒号 / 空白，再**紧邻**引用。
    # 不锚的话（早期写法）`Closes #N 关闭 needs-decision 裁决单（#630）` 会把
    # 几十个字符之后的 #630 也算成「被关闭」—— 那是散文，GitHub 不关。
    $chain = [regex]::new('^\s*:?\s*' + $script:ClosingRefToken + '(?:(?:' + $script:ClosingGap + ')' + $script:ClosingRefToken + ')*')

    foreach ($m in $kw.Matches($text)) {
        $tail = $text.Substring($m.Index + $m.Length)
        $cm = $chain.Match($tail)
        if (-not $cm.Success) { continue }
        foreach ($tm in $token.Matches($cm.Value)) {
            $slug = ''
            $num = ''
            if ($tm.Groups['num1'].Success) { $slug = $tm.Groups['slug1'].Value; $num = $tm.Groups['num1'].Value }
            elseif ($tm.Groups['num2'].Success) { $slug = $tm.Groups['slug2'].Value; $num = $tm.Groups['num2'].Value }
            else { $num = $tm.Groups['num3'].Value }
            $n = 0
            if (-not [int]::TryParse($num, [ref]$n)) { continue }
            if ($n -le 0) { continue }
            [void]$out.Add([pscustomobject]@{ number = $n; slug = ([string]$slug).Trim() })
        }
    }
    return $out
}

function Get-RepoSlugFromGit([string]$root) {
    # 本仓 slug 从 git remote 取（离线、可靠）。gh pr view 没有 baseRepository 字段
    # （实测 Available fields 里只有 headRepository），headRepository 在跨仓 PR 上又是
    # 对方的仓库 —— 所以「本仓是谁」不能靠 gh pr view 推断。
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        Push-Location -LiteralPath $root
        try { $url = (& git remote get-url origin 2>&1 | Out-String).Trim() }
        finally { Pop-Location }
    }
    finally { $ErrorActionPreference = $prev }
    if ([string]::IsNullOrWhiteSpace($url) -or $url -match '^(fatal|error)') { return '' }
    # git@github.com:owner/repo.git / https://github.com/owner/repo(.git)
    $m = [regex]::Match($url, '(?i)github\.com[:/](?<slug>[A-Za-z0-9_.\-]+/[A-Za-z0-9_.\-]+?)(?:\.git)?/?$')
    if ($m.Success) { return $m.Groups['slug'].Value }
    return ''
}

function Test-LocalSlug([string]$slug, [string]$local) {
    # 没有显式 slug = 本仓引用。
    if ([string]::IsNullOrWhiteSpace($slug)) { return $true }
    # 显式 slug 但不知道本仓是谁：按跨仓处理（宁可漏拦一条散文，也不误拦别人的单）。
    if ([string]::IsNullOrWhiteSpace($local)) { return $false }
    return [string]::Equals($slug.Trim(), $local.Trim(), [System.StringComparison]::OrdinalIgnoreCase)
}

function Get-CommitMessages($commits) {
    $texts = New-Object System.Collections.ArrayList
    foreach ($c in $commits) {
        if ($null -eq $c) { continue }
        if ($c -is [string]) { [void]$texts.Add([string]$c); continue }
        $parts = New-Object System.Collections.ArrayList
        if ($null -ne $c.messageHeadline) { [void]$parts.Add([string]$c.messageHeadline) }
        if ($null -ne $c.messageBody) { [void]$parts.Add([string]$c.messageBody) }
        if ($parts.Count -eq 0 -and $null -ne $c.message) { [void]$parts.Add([string]$c.message) }
        if ($parts.Count -gt 0) { [void]$texts.Add(($parts -join "`n")) }
    }
    return $texts
}

# ---------------------------------------------------------------- 1) PR 会关闭哪些单
$targets = New-Object System.Collections.ArrayList
$commitRefs = New-Object System.Collections.ArrayList
$foreignRefs = New-Object System.Collections.ArrayList
# 每个目标号**实际**来自哪条路径。`via` 只能写它真正命中过的来源 ——
# 否则 closingIssuesReferences 为空时也会记成「body 那条路命中了」，人读输出会误判（验证残余）。
$refsFrom = @{}
$source = ''
$commitSource = ''

if (-not [string]::IsNullOrWhiteSpace($ClosingRefsFile)) {
    if (-not (Test-Path -LiteralPath $ClosingRefsFile)) { Exit-Error ("ClosingRefsFile 不存在：" + $ClosingRefsFile) }
    try {
        $txt = [System.IO.File]::ReadAllText((Resolve-Path -LiteralPath $ClosingRefsFile).Path, [Text.Encoding]::UTF8)
        $rawItems = Convert-Array $txt
    }
    catch { Exit-Error ("ClosingRefsFile 无法解析为 JSON：" + $_.Exception.Message) }
    # 带 repository 的项按「是否本仓」过滤（#649 第 1 条）。
    foreach ($it in $rawItems) {
        if ($null -eq $it) { continue }
        if ($it -is [int] -or $it -is [long] -or $it -is [double] -or $it -is [string]) {
            $n = 0
            if ([int]::TryParse([string]$it, [ref]$n) -and $n -gt 0 -and -not $targets.Contains($n)) {
                [void]$targets.Add($n)
                $refsFrom[$n] = @('ClosingRefsFile')
            }
            continue
        }
        if ($null -eq $it.number) { continue }
        $n = 0
        if (-not [int]::TryParse([string]$it.number, [ref]$n) -or $n -le 0) { continue }
        $slug = ''
        if ($null -ne $it.repository -and $null -ne $it.repository.nameWithOwner) { $slug = [string]$it.repository.nameWithOwner }
        if (-not (Test-LocalSlug $slug $RepoSlug)) {
            [void]$foreignRefs.Add([pscustomobject]@{ number = $n; slug = $slug; from = 'closingIssuesReferences' })
            continue
        }
        if (-not $targets.Contains($n)) { [void]$targets.Add($n) }
        if (-not $refsFrom.ContainsKey($n)) { $refsFrom[$n] = @('ClosingRefsFile') }
    }
    $source = 'ClosingRefsFile'
}
elseif ($Pr -gt 0 -or -not [string]::IsNullOrWhiteSpace($PrInfoFile)) {
    # -Pr 走 gh；-PrInfoFile 走文件。**两者之后的校验是同一条代码路径** ——
    # 否则「离线注入能测到、真实路径测不到」，fail-closed 就又会无人守（#648 R2）。
    if (-not [string]::IsNullOrWhiteSpace($PrInfoFile)) {
        if (-not (Test-Path -LiteralPath $PrInfoFile)) { Exit-Error ("PrInfoFile 不存在：" + $PrInfoFile) }
        try {
            $prvTxt = [System.IO.File]::ReadAllText((Resolve-Path -LiteralPath $PrInfoFile).Path, [Text.Encoding]::UTF8)
        }
        catch { Exit-Error ("PrInfoFile 无法读取：" + $_.Exception.Message) }
        $label = 'PrInfoFile'
    }
    else {
        $r = Invoke-Gh @('pr', 'view', "$Pr", '--json', 'body,closingIssuesReferences,commits,headRepository')
        if ($r.code -ne 0) { Exit-Error ("读取 PR #" + $Pr + " 失败（gh exit " + $r.code + "）：" + $r.text) }
        $prvTxt = $r.text
        $label = ("PR #" + $Pr)
    }
    try {
        $prv = $prvTxt | ConvertFrom-Json
    }
    catch { Exit-Error ($label + " 的输出无法解析：" + $_.Exception.Message) }
    if ($null -eq $prv) { Exit-Error ($label + " 的输出为空") }
    if ($null -eq $prv.closingIssuesReferences) {
        Exit-Error ($label + " 的输出里没有 closingIssuesReferences 字段（gh 版本过旧？）——不得当成「不关闭任何单」放行")
    }
    # 本仓 slug 是本轮的必需输入（用来分辨跨仓引用）；取不到就不许放行。
    # 顺序：-RepoSlug 参数 > PrInfoFile 里的 headRepository（同仓 PR 才可信）> git remote。
    if ([string]::IsNullOrWhiteSpace($RepoSlug)) {
        if (-not [string]::IsNullOrWhiteSpace($PrInfoFile) -and $null -ne $prv.headRepository -and
            $null -ne $prv.isCrossRepository -and -not [bool]$prv.isCrossRepository -and
            -not [string]::IsNullOrWhiteSpace([string]$prv.headRepository.nameWithOwner)) {
            $RepoSlug = [string]$prv.headRepository.nameWithOwner
        }
        if ([string]::IsNullOrWhiteSpace($RepoSlug)) { $RepoSlug = Get-RepoSlugFromGit $Repo }
        if ([string]::IsNullOrWhiteSpace($RepoSlug)) {
            Exit-Error ($label + " 无法确定本仓 owner/repo（git remote origin 不是 GitHub？）——无法分辨跨仓引用，不得放行")
        }
    }
    # 直接用对象（不要 `| ConvertTo-Json -AsArray`：PS 5.1 没有这个开关）。
    foreach ($it in @($prv.closingIssuesReferences)) {
        if ($null -eq $it) { continue }
        $n = 0
        if ($null -eq $it.number) { continue }
        if (-not [int]::TryParse([string]$it.number, [ref]$n) -or $n -le 0) { continue }
        $slug = ''
        if ($null -ne $it.repository -and $null -ne $it.repository.nameWithOwner) { $slug = [string]$it.repository.nameWithOwner }
        if (-not (Test-LocalSlug $slug $RepoSlug)) {
            [void]$foreignRefs.Add([pscustomobject]@{ number = $n; slug = $slug; from = 'closingIssuesReferences' })
            continue
        }
        if (-not $targets.Contains($n)) { [void]$targets.Add($n) }
        if (-not $refsFrom.ContainsKey($n)) { $refsFrom[$n] = @('closingIssuesReferences') }
        elseif (-not $refsFrom[$n].Contains('closingIssuesReferences')) { $refsFrom[$n] += 'closingIssuesReferences' }
    }
    $source = 'closingIssuesReferences'

    # squash merge 会把子提交的 message 拼进最终 commit，GitHub 对它同样解析 closing keyword。
    # 这条字段缺失同样必须 exit 2 —— 它是本单要堵的那条路的唯一来源。
    if ($null -eq $prv.commits) {
        Exit-Error ($label + " 的输出里没有 commits 字段（gh 版本过旧？）——squash commit message 无法核对，不得放行")
    }
    foreach ($msg in (Get-CommitMessages @($prv.commits))) {
        foreach ($ref in (Get-ClosingRefsFromText $msg)) {
            if (-not (Test-LocalSlug $ref.slug $RepoSlug)) {
                [void]$foreignRefs.Add([pscustomobject]@{ number = $ref.number; slug = $ref.slug; from = 'commit' })
                continue
            }
            if (-not $commitRefs.Contains($ref.number)) { [void]$commitRefs.Add($ref.number) }
            if (-not $targets.Contains($ref.number)) { [void]$targets.Add($ref.number) }
            if (-not $refsFrom.ContainsKey($ref.number)) { $refsFrom[$ref.number] = @('commits') }
            elseif (-not $refsFrom[$ref.number].Contains('commits')) { $refsFrom[$ref.number] += 'commits' }
        }
    }
    $commitSource = 'commits'
}
else {
    Exit-Error '需要 -Pr / -PrInfoFile / -ClosingRefsFile'
}

# 离线注入 commit message（-Pr 路径已在上面的分支里处理）
if (-not [string]::IsNullOrWhiteSpace($CommitsFile)) {
    if (-not (Test-Path -LiteralPath $CommitsFile)) { Exit-Error ("CommitsFile 不存在：" + $CommitsFile) }
    try {
        $ctxt = [System.IO.File]::ReadAllText((Resolve-Path -LiteralPath $CommitsFile).Path, [Text.Encoding]::UTF8)
        $commits = Convert-Array $ctxt
    }
    catch { Exit-Error ("CommitsFile 无法解析为 JSON：" + $_.Exception.Message) }
    foreach ($msg in (Get-CommitMessages $commits)) {
        foreach ($ref in (Get-ClosingRefsFromText $msg)) {
            if (-not (Test-LocalSlug $ref.slug $RepoSlug)) {
                [void]$foreignRefs.Add([pscustomobject]@{ number = $ref.number; slug = $ref.slug; from = 'commit' })
                continue
            }
            if (-not $commitRefs.Contains($ref.number)) { [void]$commitRefs.Add($ref.number) }
            if (-not $targets.Contains($ref.number)) { [void]$targets.Add($ref.number) }
            if (-not $refsFrom.ContainsKey($ref.number)) { $refsFrom[$ref.number] = @('CommitsFile') }
            elseif (-not $refsFrom[$ref.number].Contains('CommitsFile')) { $refsFrom[$ref.number] += 'CommitsFile' }
        }
    }
    $commitSource = 'CommitsFile'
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
    $issueSource = 'IssuesFile'
}
else {
    # 按目标号逐个查（#649 第 2 条）：只取需要的那 1–3 个号，不受 needs-decision 总量 /
    # 分页窗口影响。早先用 `--limit 200` 一页拉完，裁决单超过 200 张时窗口外的号会被
    # 当成「不是裁决单」而放行 —— 漏掉一张等于放它被关掉。
    foreach ($n in @($targets)) {
        $r = Invoke-Gh @('issue', 'view', "$n", '--json', 'number,labels,state')
        if ($r.code -ne 0) {
            # 「号在本仓不存在」与「取数失败」必须分开：
            #   前者 ⇒ 不是裁决单，放行（commit message 里常有引用外部仓库的散文，
            #           例如 d26fb4b 正文抄了 home-assistant/core 的 `fixes #195415`）；
            #   后者 ⇒ exit 2，绝不放过（#630 第 2 轮验证的阻塞之一：限流/401/TLS
            #           失败被当成 not-found，等于在最该拦的时候放行）。
            if ($r.text -match 'Could not resolve to an issue or pull request') {
                $decision[$n] = $false
                continue
            }
            Exit-Error ("读取 issue #" + $n + " 标签失败（gh exit " + $r.code + "）：" + $r.text)
        }
        try {
            $iv = $r.text | ConvertFrom-Json
        }
        catch { Exit-Error ("issue #" + $n + " 的 gh 输出无法解析：" + $_.Exception.Message) }
        $isDecision = $false
        foreach ($l in @($iv.labels)) {
            if ($null -eq $l) { continue }
            $name = if ($l -is [string]) { [string]$l } else { [string]$l.name }
            if ([string]::Equals($name, 'needs-decision', [System.StringComparison]::OrdinalIgnoreCase)) { $isDecision = $true }
        }
        $decision[$n] = $isDecision
    }
    $issueSource = 'gh-per-target'
}

# ---------------------------------------------------------------- 3) 判定
$rows = New-Object System.Collections.ArrayList
$blocked = New-Object System.Collections.ArrayList
foreach ($n in $targets) {
    $isDecision = $false
    if ($decision.ContainsKey($n)) { $isDecision = [bool]$decision[$n] }
    $via = @()
    if ($refsFrom.ContainsKey($n)) { $via += @($refsFrom[$n]) }
    $verdict = if ($isDecision) { 'refuse' } else { 'allow' }
    [void]$rows.Add([pscustomobject]@{
            number  = $n
            verdict = $verdict
            decision = $isDecision
            via     = ($via -join '+')
        })
    if ($isDecision) { [void]$blocked.Add($n) }
}

$result = [pscustomobject]@{
    ok            = ($blocked.Count -eq 0)
    decision      = $(if ($blocked.Count -gt 0) { 'refuse' } else { 'allow' })
    pr            = $(if ($Pr -gt 0) { $Pr } else { $null })
    repoSlug      = $(if ([string]::IsNullOrWhiteSpace($RepoSlug)) { $null } else { $RepoSlug })
    refsSource    = $source
    commitSource  = $(if ($commitSource -eq '') { $null } else { $commitSource })
    issueSource   = $issueSource
    closingRefs   = @($targets)
    commitRefs    = @($commitRefs)
    foreignRefs   = @($foreignRefs | ForEach-Object { [pscustomobject]@{ number = $_.number; slug = $_.slug; from = $_.from } })
    blocked       = @($blocked)
    targets       = @($rows)
}

if ($Json) {
    Write-Host ($result | ConvertTo-Json -Depth 6 -Compress)
}
else {
    Write-Host ("merge-guard: decision=" + $result.decision + "  closing=" + @($targets).Count + "  source=" + $source + $(if ($commitSource -ne '') { ' + ' + $commitSource } else { '' }))
    foreach ($r in $rows) {
        Write-Host ("  #" + $r.number + "  " + $r.verdict + $(if ($r.decision) { "  (needs-decision)" } else { '' }) + $(if ($r.via) { "  [" + $r.via + "]" } else { '' }))
    }
    if (@($foreignRefs).Count -gt 0) {
        Write-Host '  跨仓引用（不计入本仓判定）：'
        foreach ($f in $foreignRefs) { Write-Host ("  " + $f.slug + "#" + $f.number + "  [" + $f.from + "]") }
    }
    if ($blocked.Count -gt 0) {
        Write-Host 'merge-guard: 拒绝合并 —— 本 PR 合并时会关闭下面这些裁决单，而它们必须由人在决策菜单里选：'
        foreach ($n in $blocked) { Write-Host ("  #" + $n) }
        Write-Host '  处置：把 `Closes #N` 改成 `Refs #N`（PR body 与 commit message 都要查），或先等人工答复。'
    }
    elseif (@($targets).Count -eq 0) {
        Write-Host 'merge-guard: 本 PR 不会关闭任何 issue。'
    }
}

if ($blocked.Count -gt 0) { exit 1 }
exit 0
