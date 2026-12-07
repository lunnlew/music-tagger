# merge-guard.ps1 的行为测试。
#
# 为什么必须有（#630）：这个脚本是「合并前唯一的机械拦截」。它一旦漏判，
# PR body 里的一行 `Closes #N` 就会在合并瞬间把人工裁决单置为 CLOSED——
# 而裁决单的意义正是「必须由人选一个选项」。同一张单（#621）已被这样误关两次
# （PR #625 / #629），第二次还发生在人工提醒之后。
#
# 判据为什么不自己解析 body（2026-12-07 两轮验证的结论）：
#   第一版用正则抽 `closes|fixes|resolves #N`，两轮验证各抓出一批与 GitHub 实际行为相反的反例：
#     误拦 `the same fix #193437 made for …`（GitHub 不关，正则当关闭）
#     漏拦 `Fixes OWNER/REPO#N`、`Fixes https://github.com/o/r/issues/N`（GitHub 会关，正则抽不到）
#     漏拦 `- This PR fixes or closes issue: fixes #195415`（列表前缀会关，早期锚行首）
#   现在直接读 `gh pr view --json closingIssuesReferences` —— 那就是合并时会被关闭的那批单。
#   下面的用例因此以「注入 GitHub 给出的关闭清单」为主，而不是喂 body 文本。
#
# 这是行为测试：调 merge-guard.ps1 子进程，断言退出码与 JSON 判定。
# 全部走离线注入点（-ClosingRefsFile / -IssuesFile），**不依赖网络、不碰真实 issue**。
#
# Run: powershell -NoProfile -ExecutionPolicy Bypass -File scripts\merge-guard.test.ps1
# Exit: 0 = 全过，1 = 有失败

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$scriptPath = Join-Path $PSScriptRoot 'merge-guard.ps1'
if (-not (Test-Path -LiteralPath $scriptPath)) { Write-Host 'merge-guard.ps1 not found next to this test'; exit 1 }

$sandbox = Join-Path ([System.IO.Path]::GetTempPath()) ('mg-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $sandbox | Out-Null

$script:passed = 0
$script:failed = 0
$script:failures = @()

function Write-Utf8([string]$path, [string]$text) {
    [System.IO.File]::WriteAllText($path, $text, (New-Object System.Text.UTF8Encoding($false)))
}

# 子进程调用：用 ProcessStartInfo 直接取 ExitCode，不受外层 PowerShell 语句覆盖。
function Run([string[]]$a) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    # ⚠️ 只有**值**加引号，参数名不加（PS 5.1 会把带引号的 "-BodyFile" 当位置参数值）。
    $esc = { param($s) '"' + ($s -replace '"', '\"') + '"' }
    $argv = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (& $esc $scriptPath), '-Repo', (& $esc $sandbox))
    foreach ($t in $a) {
        if ($t -like '-*') { $argv += $t } else { $argv += (& $esc $t) }
    }
    $psi.Arguments = ($argv -join ' ')
    $p = [System.Diagnostics.Process]::Start($psi)
    $stdout = $p.StandardOutput.ReadToEnd()
    $stderr = $p.StandardError.ReadToEnd()
    $p.WaitForExit()
    $json = $null
    $out = $stdout.Trim()
    if ($out.StartsWith('{')) {
        try { $json = $out | ConvertFrom-Json } catch { }
    }
    return @{ code = $p.ExitCode; text = $out; err = $stderr.Trim(); json = $json }
}

function Test-That([string]$name, [scriptblock]$body) {
    try { $null = & $body } catch {
        $script:failed++
        $script:failures += ("{0} -> {1}" -f $name, $_.Exception.Message)
        Write-Host ("  FAIL  {0}  ({1})" -f $name, $_.Exception.Message)
    }
}
function Assert-Equal($expected, $actual, [string]$what) {
    if ($expected -ne $actual) { throw ("{0}: expected {1}, got {2}" -f $what, $expected, $actual) }
    $script:passed++; Write-Host ("  ok    {0}" -f $what)
}

# ---------------------------------------------------------------- 夹具
#
# issue 快照：#621 / #642 带 needs-decision；#630 普通单；#634 普通且已 CLOSED。
# #485 的标签顺序与真实单**同形**（enhancement 在前、needs-decision 在后）——
# 只放「needs-decision 在首位」的夹具时，「只看首标签」的变异与「遍历全部」等价（#648 R1）。
$issuesJson = @'
[
  {"number":621,"state":"OPEN","labels":[{"name":"needs-decision"}]},
  {"number":642,"state":"OPEN","labels":[{"name":"needs-decision"},{"name":"enhancement"}]},
  {"number":485,"state":"OPEN","labels":[{"name":"enhancement"},{"name":"needs-decision"}]},
  {"number":630,"state":"OPEN","labels":[{"name":"auto-detected"}]},
  {"number":634,"state":"CLOSED","labels":[{"name":"auto-detected"}]}
]
'@
$issuesPath = Join-Path $sandbox 'issues.json'
Write-Utf8 $issuesPath $issuesJson

function Refs([string]$json) {
    $p = Join-Path $sandbox ('refs-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
    Write-Utf8 $p $json
    return $p
}
function File([string]$text) {
    $p = Join-Path $sandbox ('f-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.txt')
    Write-Utf8 $p $text
    return $p
}
# commits 注入点：给一组 message 字符串，拼成 `gh pr view --json commits` 的形状。
# 刻意**同时**给 messageHeadline 与 messageBody —— squash 后正文也会进最终 message。
#
# ⚠️ 切行符用 `[char]10` + 调用方传**真实换行**，不要写成单引号里的字面 `n`：
#    `-split ([char]10)` 按字面量切，不会把 `` `n `` 展开，于是 messageBody 永远为空
#    （本轮实测：这条错误让 5 条 use case 假红，脚本本身是对的）。
#    用 `"a`nb"` 这种**双引号**写法传参即可（PowerShell 会在传参前展开）。
function Commits([string[]]$messages) {
    $items = @()
    foreach ($m in $messages) {
        $lines = @($m -split ([char]10))
        $head = $lines[0]
        $body = if ($lines.Count -gt 1) { (($lines[1..($lines.Count - 1)]) -join ([char]10)).Trim() } else { '' }
        $items += [pscustomobject]@{ messageHeadline = $head; messageBody = $body }
    }
    $p = Join-Path $sandbox ('c-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
    Write-Utf8 $p ($items | ConvertTo-Json -Depth 5)
    return $p
}

Write-Host 'merge-guard.ps1 behaviour tests'
Write-Host ('  sandbox: ' + $sandbox)
Write-Host ''

Write-Host 'blocking: 关闭清单里有裁决单'
Test-That 'closing 含 needs-decision -> exit 1 / decision=refuse' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":621}]'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 'refuse' $r.json.decision 'decision'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
}
Test-That 'closing 含两个，其中一个裁决单 -> 仍拒绝且只列它' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":630},{"number":621}]'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 1 @($r.json.blocked).Count 'blocked 只有一个'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
}
Test-That '裸数字数组形态也支持（[621]）' {
    $r = Run @('-ClosingRefsFile', (Refs '[621]'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 'refuse' $r.json.decision 'decision'
}
Test-That '第二张裁决单（#642）同样被拦' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":642}]'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 642 @($r.json.blocked)[0] 'blocked 是 #642'
}
Test-That 'needs-decision 不是第一个标签时仍判裁决单（#648 R1）' {
    # 真实 #485 的标签顺序就是 enhancement 在前、needs-decision 在后。
    # 只看首标签的实现会把它从 refuse 变成 allow —— 这条用例专门钉住「遍历全部标签」。
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":485}]'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 'refuse' $r.json.decision 'decision'
    Assert-Equal 485 @($r.json.blocked)[0] 'blocked 是 #485'
}

Write-Host ''
Write-Host 'squash commit message 里的 closing keyword（#649）'
Test-That 'body 无关键字、但 commit 写了 Closes #621 -> 仍拒绝（d26fb4b 的真实形态）' {
    # PR #647 的真实事故：gh pr view --json closingIssuesReferences = []，
    # 而 squash 后的 commit message 正文里有 `Closes #621`，合并 2 秒后 #621 被关闭。
    # 下面这段照抄 d26fb4b 的真实形状（含 `Closes #N` 这种**不带号**的散文，
    # 它不能被当成关闭任何单）。
    $msg = @"
fix(automation): 合并前机械拦截会关掉 needs-decision 裁决单的 PR（#630） (#647)

* fix(automation): 合并前机械拦截 Closes #N 关闭 needs-decision 裁决单（#630）
PR body 里的 ``Closes #N`` 是 GitHub 的关键字关闭，处置是改成 ``Refs #N``。
对真实 PR 复测：PR #629 → refuse（它确实写了 Closes #621）。
"@
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-CommitsFile', (Commits @($msg)), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 'refuse' $r.json.decision 'decision'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
    Assert-Equal 621 @($r.json.commitRefs)[0] 'commitRefs 记下来源是 commit'
    # via 必须只写**真正命中**的来源：这条号的 closingIssuesReferences 是空的，
    # 写成 'closingIssuesReferences+commits' 会让人以为 body 那条路也命中了。
    Assert-Equal 'CommitsFile' @($r.json.targets)[0].via 'via 只写 commit 那条路'
}
Test-That 'via 在两条路都命中时写出两个来源' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":621}]'), '-CommitsFile', (Commits @("fix: a`n`nCloses #621")), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    $via = @($r.json.targets)[0].via
    if ($via -notmatch 'ClosingRefsFile' -or $via -notmatch 'CommitsFile') { throw ('via 应含两个来源，实际：' + $via) }
    $script:passed++; Write-Host '  ok    via 含两个来源'
}
Test-That 'commit 里的散文提及 `Closes 无（#621…）` 不算关闭' {
    # PR #634 的 body 就是这个写法，早期宽松版对它误拦/误放都出现过。
    # 关键字后必须**紧邻**引用；中间夹文字不是 closing keyword 语法。
    $msg = "fix: keep Refs only`n`nCloses 无（#621 是 needs-decision 单，等人工答复）"
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-CommitsFile', (Commits @($msg)), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 'allow' $r.json.decision 'decision'
    Assert-Equal 0 @($r.json.commitRefs).Count 'commitRefs 为空'
}
Test-That 'commit 里的 Fixes 同样被认（9 种关键字形态之一）' {
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-CommitsFile', (Commits @("fix: x`n`nFixes #621")), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
}
Test-That 'commit 里的 Resolved 也认（过去式形态）' {
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-CommitsFile', (Commits @("chore: y`n`nResolved #642")), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 642 @($r.json.blocked)[0] 'blocked 是 #642'
}
Test-That 'commit 里的 Refs #621 不拦（只引用不关闭）' {
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-CommitsFile', (Commits @("feat: z`n`nRefs #621")), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 0 @($r.json.commitRefs).Count 'commitRefs 为空'
}
Test-That 'commit 里多号链（Closes #1, #621）逐个判定' {
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-CommitsFile', (Commits @("fix: multi`n`nCloses #630, #621")), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
    Assert-Equal 2 @($r.json.commitRefs).Count '两个号都被记下'
}
Test-That 'commit 里 and 链（Closes #630 and #621）逐个判定（#668 R1）' {
    # 分隔符表里有 `\s+and\s+`，但没有用例钉它：把那一项删掉后全套仍绿，
    # 而 `Closes #630 and #621` 会从 refuse/blocked=[621] 变成 allow/blocked=[] ——
    # 方向正是「裁决单被静默放行」，即本守卫要堵的事故。
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-CommitsFile', (Commits @("fix: andchain`n`nCloses #630 and #621")), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
    Assert-Equal 2 @($r.json.commitRefs).Count '两个号都被记下'
}
Test-That 'body 与 commit 指向同一张单 -> blocked 只出现一次' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":621}]'), '-CommitsFile', (Commits @("fix: a`n`nCloses #621")), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 1 @($r.json.blocked).Count 'blocked 去重后只有一个'
}
Test-That 'CommitsFile 不存在 -> exit 2' {
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-CommitsFile', (Join-Path $sandbox 'nope-commits.json'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 2 $r.code 'exit code'
}
Test-That 'CommitsFile 不是 JSON -> exit 2' {
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-CommitsFile', (File 'not json'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 2 $r.code 'exit code'
}

Write-Host ''
Write-Host '跨仓引用不计入本仓判定（#649 第 1 条）'
Test-That 'Fixes other/repo#17 -> 放行（关的是对方仓库的 #17）' {
    # 本仓 #621 是裁决单，对方仓库的 #621 与本次合并无关。
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":621,"repository":{"nameWithOwner":"other/repo"}}]'), '-IssuesFile', $issuesPath, '-RepoSlug', 'lunnlew/music-tagger', '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 'allow' $r.json.decision 'decision'
    Assert-Equal 0 @($r.json.closingRefs).Count '本仓关闭清单为空'
    Assert-Equal 'other/repo' @($r.json.foreignRefs)[0].slug '跨仓引用被单列'
}
Test-That '同一份清单里本仓的 #621 仍被拦（跨仓项不影响本仓项）' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":621},{"number":621,"repository":{"nameWithOwner":"other/repo"}}]'), '-IssuesFile', $issuesPath, '-RepoSlug', 'lunnlew/music-tagger', '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
    Assert-Equal 1 @($r.json.foreignRefs).Count '跨仓那条被单列'
}
Test-That 'repository.nameWithOwner 是本仓 -> 照常判定（不能因带字段就放行）' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":621,"repository":{"nameWithOwner":"lunnlew/music-tagger"}}]'), '-IssuesFile', $issuesPath, '-RepoSlug', 'lunnlew/music-tagger', '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
}
Test-That 'commit 里显式 other/repo#621 不算本仓关闭' {
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-CommitsFile', (Commits @("fix: q`n`nFixes other/repo#621")), '-IssuesFile', $issuesPath, '-RepoSlug', 'lunnlew/music-tagger', '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 0 @($r.json.commitRefs).Count 'commitRefs 为空'
}
Test-That 'commit 里完整 URL 形式（github.com/o/r/issues/N）也识别' {
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-CommitsFile', (Commits @("fix: q`n`nFixes https://github.com/other/repo/issues/621")), '-IssuesFile', $issuesPath, '-RepoSlug', 'lunnlew/music-tagger', '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 'other/repo' @($r.json.foreignRefs)[0].slug 'URL 里的 slug 被抽出'
}

Test-That 'PrInfoFile 里的跨仓项按 repository 过滤（#668 R3）' {
    # 同一段「按 repository.nameWithOwner 过滤本仓/他仓」的判定在 -ClosingRefsFile
    # 与 -PrInfoFile 两条分支各写一遍，此前只有前者有跨仓用例。
    # 这里只放他仓 #621：本仓 #621 是裁决单，但他仓的 #621 与本次合并无关 ⇒ 必须放行。
    $prInfo = @'
{"body":"x","closingIssuesReferences":[{"number":621,"repository":{"nameWithOwner":"other/repo"}}],"commits":[],"isCrossRepository":false,"headRepository":{"nameWithOwner":"lunnlew/music-tagger"}}
'@
    $p = Join-Path $sandbox ('prinfo-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
    Write-Utf8 $p $prInfo
    $r = Run @('-PrInfoFile', $p, '-IssuesFile', $issuesPath, '-RepoSlug', 'lunnlew/music-tagger', '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 'allow' $r.json.decision 'decision'
    Assert-Equal 0 @($r.json.closingRefs).Count '本仓关闭清单为空'
    Assert-Equal 'other/repo' @($r.json.foreignRefs)[0].slug '跨仓引用被单列'
}
Test-That 'PrInfoFile 里本仓与跨仓混合 -> 只拦本仓那张' {
    $prInfo = @'
{"body":"x","closingIssuesReferences":[{"number":621,"repository":{"nameWithOwner":"other/repo"}},{"number":642}],"commits":[],"isCrossRepository":false,"headRepository":{"nameWithOwner":"lunnlew/music-tagger"}}
'@
    $p = Join-Path $sandbox ('prinfo-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
    Write-Utf8 $p $prInfo
    $r = Run @('-PrInfoFile', $p, '-IssuesFile', $issuesPath, '-RepoSlug', 'lunnlew/music-tagger', '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 642 @($r.json.blocked)[0] 'blocked 是本仓的 #642'
    Assert-Equal 1 @($r.json.foreignRefs).Count '跨仓那条被单列'
}

Write-Host ''
Write-Host 'allowing: 不该拦的一律放行'
Test-That 'closing 只有普通单 -> exit 0' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":630}]'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 'allow' $r.json.decision 'decision'
}
Test-That 'closing 为空数组（PR 不关任何单）-> exit 0' {
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 0 @($r.json.closingRefs).Count '关闭清单为空'
}
Test-That 'closing 指向已关闭的普通单 -> 放行（标签才是裁决状态）' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":634}]'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
}
Test-That 'closing 指向不在快照里的号 -> 放行（不是裁决单）' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":99999}]'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 'allow' $r.json.decision 'decision'
}
Test-That 'GitHub 说 body 里那句 fix #N 不关闭 -> 就不拦（#196773 的真实形态）' {
    # 实测 home-assistant/core PR #196773：body 写 `the same fix #193437 made for the 3H`，
    # 合并后 closingIssuesReferences 为空。判据若自己解析 body 就会误拦。
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 0 @($r.json.closingRefs).Count '不拦'
}

Write-Host ''
Write-Host 'error: 取数 / 参数错误一律 exit 2（不得当成放行）'
Test-That '既不给 -Pr 也不给 -ClosingRefsFile -> exit 2' {
    $r = Run @('-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 2 $r.code 'exit code'
    Assert-Equal 'error' $r.json.decision 'decision'
}
Test-That 'ClosingRefsFile 不存在 -> exit 2' {
    $r = Run @('-ClosingRefsFile', (Join-Path $sandbox 'nope.json'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 2 $r.code 'exit code'
}
Test-That 'ClosingRefsFile 不是 JSON -> exit 2' {
    $r = Run @('-ClosingRefsFile', (File 'not json'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 2 $r.code 'exit code'
}
Test-That 'IssuesFile 不是 JSON -> exit 2（不能当成"没有裁决单"放行）' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":621}]'), '-IssuesFile', (File 'not json'), '-Json')
    Assert-Equal 2 $r.code 'exit code'
}
Test-That 'gh 输出缺 closingIssuesReferences 字段 -> exit 2（fail-closed，不得放行）' {
    # #648 R2：删掉这段 fail-closed 判断后，这套用例原本仍全绿（29/29），
    # 而真实场景下脚本会从 exit 2 变成 exit 0 —— 门禁在最该拦的时候静默放行。
    # gh 版本过旧 / 字段改名的场景下「取不到关闭清单」必须拒绝合并。
    $prInfo = @'
{"body":"x","commits":[{"messageHeadline":"fix: a","messageBody":""}],"isCrossRepository":false,"headRepository":{"nameWithOwner":"lunnlew/music-tagger"}}
'@
    $p = Join-Path $sandbox ('prinfo-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
    Write-Utf8 $p $prInfo
    $r = Run @('-PrInfoFile', $p, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 2 $r.code 'exit code'
    Assert-Equal 'error' $r.json.decision 'decision'
}
Test-That 'gh 输出缺 commits 字段 -> exit 2（squash message 无法核对，不得放行）' {
    $prInfo = @'
{"body":"x","closingIssuesReferences":[],"isCrossRepository":false,"headRepository":{"nameWithOwner":"lunnlew/music-tagger"}}
'@
    $p = Join-Path $sandbox ('prinfo-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
    Write-Utf8 $p $prInfo
    $r = Run @('-PrInfoFile', $p, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 2 $r.code 'exit code'
    Assert-Equal 'error' $r.json.decision 'decision'
}
Test-That '本仓 slug 取不到（无 headRepository、git remote 也拿不到）-> exit 2' {
    # -Repo 指向一个没有 git remote 的临时目录 ⇒ 无法分辨跨仓引用 ⇒ 不许放行。
    $prInfo = @'
{"body":"x","closingIssuesReferences":[],"commits":[]}
'@
    $p = Join-Path $sandbox ('prinfo-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
    Write-Utf8 $p $prInfo
    $noGit = Join-Path $sandbox ('nogit-' + [guid]::NewGuid().ToString('N').Substring(0, 6))
    New-Item -ItemType Directory -Force -Path $noGit | Out-Null
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $esc = { param($s) '"' + ($s -replace '"', '\"') + '"' }
    $psi.Arguments = (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (& $esc $scriptPath),
            '-Repo', (& $esc $noGit), '-PrInfoFile', (& $esc $p), '-IssuesFile', (& $esc $issuesPath), '-Json') -join ' ')
    $proc = [System.Diagnostics.Process]::Start($psi)
    $out = $proc.StandardOutput.ReadToEnd()
    $proc.WaitForExit()
    Assert-Equal 2 $proc.ExitCode 'exit code'
    if ($out -notmatch '"decision":"error"') { throw ('decision 必须是 error，实际输出：' + $out) }
    $script:passed++; Write-Host '  ok    decision=error'
}
Test-That 'PrInfoFile 不存在 -> exit 2' {
    $r = Run @('-PrInfoFile', (Join-Path $sandbox 'nope-prinfo.json'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 2 $r.code 'exit code'
}
Test-That 'PrInfoFile 走与 -Pr 相同的判定路径（commit 关闭裁决单 -> 1）' {
    # 这条同时证明 -PrInfoFile 不是「另一套实现」：同样的输入在真实路径上也会 refuse。
    $prInfo = @'
{"body":"x","closingIssuesReferences":[],"commits":[{"messageHeadline":"fix: a","messageBody":"Closes #621"}],"isCrossRepository":false,"headRepository":{"nameWithOwner":"lunnlew/music-tagger"}}
'@
    $p = Join-Path $sandbox ('prinfo-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.json')
    Write-Utf8 $p $prInfo
    $r = Run @('-PrInfoFile', $p, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
}
Test-That 'gh 取数失败 -> exit 2（**不是** exit 0 放行）' {
    # 用一个必失败的 -Repo（不存在）让 gh 在错误目录里跑；关键断言是「不许 0」。
    # 验证会话第 2 轮的阻塞之一正是「标签查询失败被当成 not-found 放行」。
    $badRepo = Join-Path $sandbox ('no-such-repo-' + [guid]::NewGuid().ToString('N').Substring(0, 6))
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $esc = { param($s) '"' + ($s -replace '"', '\"') + '"' }
    $psi.Arguments = (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (& $esc $scriptPath),
            '-Repo', (& $esc $badRepo), '-Pr', '1', '-Json') -join ' ')
    $p = [System.Diagnostics.Process]::Start($psi)
    $out = $p.StandardOutput.ReadToEnd()
    $p.WaitForExit()
    if ($p.ExitCode -eq 0) { throw ('gh 取数失败却返回 exit 0（放行）—— 这正是要堵的假绿：' + $out) }
    $script:passed++; Write-Host '  ok    gh 失败时不是 exit 0'
}

Write-Host ''
Write-Host 'gh 分支的调用形状（#649 建议修法第 2 条：按目标号逐个查，不走分页窗口）'
Test-That 'gh 分支对每个目标号各调一次 issue view（不是 issue list 拉一页）' {
    # 用 stub gh 顶替 PATH 上的真 gh：它只回答 `issue view <n>`，并在日志里记下调用形状。
    # 若实现退回 `gh issue list --label needs-decision --limit 200`，
    # 目标号 621 就会被漏掉（裁决单超过 200 张时的真实故障形态）⇒ 判定变成 allow ⇒ 用例红。
    $stubDir = Join-Path $sandbox 'stub-bin'
    New-Item -ItemType Directory -Force -Path $stubDir | Out-Null
    $stub = Join-Path $stubDir 'gh.cmd'
    # %GH_STUB_LOG% 由测试进程注入；stub 把参数写进日志，再按 args 回答。
    $stubBody = @(
        '@echo off',
        'echo %*>> "%GH_STUB_LOG%"',
        'if "%1"=="issue" if "%2"=="view" (',
        '  echo {"number":%3,"state":"OPEN","labels":[{"name":"needs-decision"}]}',
        '  exit /b 0',
        ')',
        'echo {"number":1,"labels":[{"name":"auto-detected"}]}',
        'exit /b 0'
    ) -join "`r`n"
    [System.IO.File]::WriteAllText($stub, $stubBody, (New-Object System.Text.UTF8Encoding($false)))

    $stubLog = Join-Path $sandbox 'gh-calls.log'
    $env:GH_CALL_LOG = $stubLog
    $env:GH_STUB_LOG = $stubLog
    $prevPath = $env:PATH
    $env:PATH = $stubDir + ';' + $prevPath
    try {
        $r = Run @('-ClosingRefsFile', (Refs '[{"number":621}]'), '-Json')
    }
    finally {
        $env:PATH = $prevPath
        $env:GH_CALL_LOG = ''
        $env:GH_STUB_LOG = ''
    }
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 'refuse' $r.json.decision 'decision'
    # 调用形状：必须有 `issue view 621`，且**没有** `issue list --label needs-decision`。
    $calls = ''
    if (Test-Path $stubLog) { $calls = [System.IO.File]::ReadAllText($stubLog, [Text.Encoding]::UTF8) }
    if ($calls -notmatch 'issue\s+view\s+621') { throw ('没有按目标号逐个查（调用记录：' + $calls + '）') }
    if ($calls -match 'issue\s+list') { throw ('仍在用 issue list 拉一页（分页窗口会漏）：' + $calls) }
    $script:passed++; Write-Host '  ok    按目标号逐个 issue view，且没有 issue list'
}

Write-Host ''
Write-Host '真实 -Pr 路径（gh 取数）也扫 commit message（#668 R2）'
Test-That 'stub gh 的 pr view 返回带 Closes #621 的 commits -> refuse' {
    # -Pr 与 -PrInfoFile 走同一条校验路径（这是有意的设计），但此前只有 -PrInfoFile 被覆盖：
    # 把 `$prv.commits` 那一段解析改坏（或 `gh pr view` 的 --json 字段表漏掉 commits），
    # 现有用例仍全绿，而真实合并路径会从 refuse 变成 allow。
    $stubDir = Join-Path $sandbox 'stub-pr'
    New-Item -ItemType Directory -Force -Path $stubDir | Out-Null
    $stub = Join-Path $stubDir 'gh.cmd'
    # pr view -> 原样吐 GH_PR_JSON；issue view -> 一律回答「是裁决单」。
    # pr 分支先用 findstr 检查 --json 字段表里真的请求了 `commits`：真实 gh 会按字段表投影，
    # stub 若无视字段表，`--json` 漏掉 commits 时它会照样吐整份 JSON —— 那条回归就被掩掉了
    # （实测：把 commits 从字段表里删掉，缺少这道检查时全套仍绿）。
    $stubBody = @(
        '@echo off',
        'echo %*>> "%GH_STUB_LOG%"',
        'if "%1"=="pr" if "%2"=="view" (',
        '  echo %*| findstr /C:"commits" >nul || exit /b 1',
        '  type "%GH_PR_JSON%"',
        '  exit /b 0',
        ')',
        'if "%1"=="issue" if "%2"=="view" (',
        '  echo {"number":%3,"state":"OPEN","labels":[{"name":"needs-decision"}]}',
        '  exit /b 0',
        ')',
        'exit /b 1'
    ) -join "`r`n"
    [System.IO.File]::WriteAllText($stub, $stubBody, (New-Object System.Text.UTF8Encoding($false)))

    $prJson = Join-Path $sandbox 'pr-real-path.json'
    Write-Utf8 $prJson '{"body":"x","closingIssuesReferences":[],"commits":[{"messageHeadline":"fix: a","messageBody":"Closes #621"}],"isCrossRepository":false,"headRepository":{"nameWithOwner":"lunnlew/music-tagger"}}'

    $stubLog = Join-Path $sandbox 'gh-pr-calls.log'
    $env:GH_STUB_LOG = $stubLog
    $env:GH_CALL_LOG = $stubLog
    $env:GH_PR_JSON = $prJson
    $prevPath = $env:PATH
    $env:PATH = $stubDir + ';' + $prevPath
    try {
        $r = Run @('-Pr', '4242', '-RepoSlug', 'lunnlew/music-tagger', '-Json')
    }
    finally {
        $env:PATH = $prevPath
        $env:GH_STUB_LOG = ''
        $env:GH_CALL_LOG = ''
        $env:GH_PR_JSON = ''
    }
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 'refuse' $r.json.decision 'decision'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
    Assert-Equal 4242 $r.json.pr 'pr 号被记下'
    $calls = ''
    if (Test-Path $stubLog) { $calls = [System.IO.File]::ReadAllText($stubLog, [Text.Encoding]::UTF8) }
    if ($calls -notmatch 'pr\s+view\s+4242') { throw ('-Pr 没有走 gh pr view（调用记录：' + $calls + '）') }
    if ($calls -notmatch 'issue\s+view\s+621') { throw ('没有按目标号逐个查标签（调用记录：' + $calls + '）') }
    $script:passed++; Write-Host '  ok    走 gh pr view + 逐个 issue view'
}
Test-That 'stub gh 的 pr view 返回空 commits -> allow（不误拦干净 PR）' {
    $stubDir = Join-Path $sandbox 'stub-pr2'
    New-Item -ItemType Directory -Force -Path $stubDir | Out-Null
    $stub = Join-Path $stubDir 'gh.cmd'
    $stubBody = @(
        '@echo off',
        'if "%1"=="pr" if "%2"=="view" (',
        '  type "%GH_PR_JSON%"',
        '  exit /b 0',
        ')',
        'if "%1"=="issue" if "%2"=="view" (',
        '  echo {"number":%3,"state":"OPEN","labels":[{"name":"auto-detected"}]}',
        '  exit /b 0',
        ')',
        'exit /b 1'
    ) -join "`r`n"
    [System.IO.File]::WriteAllText($stub, $stubBody, (New-Object System.Text.UTF8Encoding($false)))
    $prJson = Join-Path $sandbox 'pr-clean.json'
    Write-Utf8 $prJson '{"body":"x","closingIssuesReferences":[],"commits":[{"messageHeadline":"feat: b","messageBody":"Refs #621"}],"isCrossRepository":false,"headRepository":{"nameWithOwner":"lunnlew/music-tagger"}}'
    $env:GH_PR_JSON = $prJson
    $prevPath = $env:PATH
    $env:PATH = $stubDir + ';' + $prevPath
    try {
        $r = Run @('-Pr', '4243', '-RepoSlug', 'lunnlew/music-tagger', '-Json')
    }
    finally {
        $env:PATH = $prevPath
        $env:GH_PR_JSON = ''
    }
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 'allow' $r.json.decision 'decision'
}

# #687 R1：`Get-CommitMessages` 拼的是 headline + body。真实 squash 合并时
# **子提交的标题**会被拼进最终 commit message（#649 的事故形态），
# 而 GitHub 对 commit message 同样解析 closing keyword ⇒ 标题里的关键字与正文里的同等有效。
# 此前只有正文被钉住：把 messageHeadline 丢掉，全套仍全绿，
# 而真实 `-Pr` 路径会从 refuse 变成 allow ⇒ 本仓裁决单在合并瞬间被关掉。
Test-That 'stub gh 的 pr view 把 Closes #621 放在 commit 标题 -> 仍 refuse（#687 R1）' {
    $stubDir = Join-Path $sandbox 'stub-pr3'
    New-Item -ItemType Directory -Force -Path $stubDir | Out-Null
    $stub = Join-Path $stubDir 'gh.cmd'
    $stubBody = @(
        '@echo off',
        'if "%1"=="pr" if "%2"=="view" (',
        '  echo %*| findstr /C:"commits" >nul || exit /b 1',
        '  type "%GH_PR_JSON%"',
        '  exit /b 0',
        ')',
        'if "%1"=="issue" if "%2"=="view" (',
        '  echo {"number":%3,"state":"OPEN","labels":[{"name":"needs-decision"}]}',
        '  exit /b 0',
        ')',
        'exit /b 1'
    ) -join "`r`n"
    [System.IO.File]::WriteAllText($stub, $stubBody, (New-Object System.Text.UTF8Encoding($false)))

    $prJson = Join-Path $sandbox 'pr-headline.json'
    # 关键字只在**标题**里，正文是空的 —— 这一格此前没有任何用例钉住
    Write-Utf8 $prJson '{"body":"x","closingIssuesReferences":[],"commits":[{"messageHeadline":"Closes #621","messageBody":""}],"isCrossRepository":false,"headRepository":{"nameWithOwner":"lunnlew/music-tagger"}}'

    $env:GH_PR_JSON = $prJson
    $prevPath = $env:PATH
    $env:PATH = $stubDir + ';' + $prevPath
    try {
        $r = Run @('-Pr', '4244', '-RepoSlug', 'lunnlew/music-tagger', '-Json')
    }
    finally {
        $env:PATH = $prevPath
        $env:GH_PR_JSON = ''
    }
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 'refuse' $r.json.decision 'decision'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
}

# #687 R2：本仓 slug 的取法（`-Pr` 分支）是 `-RepoSlug` 参数 >
# `PrInfoFile` 的 headRepository（**只有同仓 PR 才可信**）> `git remote origin`。
# 若把回退从 git remote 换成 `$prv.headRepository.nameWithOwner`，
# 跨仓 PR（head = someone/fork）里写的「Closes lunnlew/music-tagger#621」
# 会被当成**他仓**引用放行 ⇒ 本仓裁决单 #621 在合并瞬间被关掉。
# 本用例**不传** `-RepoSlug`：本仓 slug 只能从 git remote 取。
Test-That '跨仓 PR 的 headRepository 不能被当成本仓 slug（#687 R2）' {
    $stubDir = Join-Path $sandbox 'stub-pr4'
    New-Item -ItemType Directory -Force -Path $stubDir | Out-Null
    $stub = Join-Path $stubDir 'gh.cmd'
    $stubBody = @(
        '@echo off',
        'if "%1"=="pr" if "%2"=="view" (',
        '  echo %*| findstr /C:"commits" >nul || exit /b 1',
        '  type "%GH_PR_JSON%"',
        '  exit /b 0',
        ')',
        'if "%1"=="issue" if "%2"=="view" (',
        '  echo {"number":%3,"state":"OPEN","labels":[{"name":"needs-decision"}]}',
        '  exit /b 0',
        ')',
        'exit /b 1'
    ) -join "`r`n"
    [System.IO.File]::WriteAllText($stub, $stubBody, (New-Object System.Text.UTF8Encoding($false)))

    $prJson = Join-Path $sandbox 'pr-crossrepo.json'
    # 跨仓 PR：head 是别人的 fork ⇒ headRepository 说的不是「本仓是谁」
    Write-Utf8 $prJson '{"body":"x","closingIssuesReferences":[],"commits":[{"messageHeadline":"fix: a","messageBody":"Closes lunnlew/music-tagger#621"}],"isCrossRepository":true,"headRepository":{"nameWithOwner":"someone/fork"}}'

    # 本仓 slug 只能从 git remote 取：给沙箱仓库挂一个 origin
    $null = (& git -C $sandbox init -q 2>&1 | Out-String)
    $null = (& git -C $sandbox remote add origin https://github.com/lunnlew/music-tagger.git 2>&1 | Out-String)

    $env:GH_PR_JSON = $prJson
    $prevPath = $env:PATH
    $env:PATH = $stubDir + ';' + $prevPath
    try {
        $r = Run @('-Pr', '4245', '-Json')
    }
    finally {
        $env:PATH = $prevPath
        $env:GH_PR_JSON = ''
    }
    # 收尾：摘掉 origin 并删掉 .git，后面的用例仍按「取不到本仓 slug」处理
    $null = (& git -C $sandbox remote remove origin 2>&1 | Out-String)
    Remove-Item -LiteralPath (Join-Path $sandbox '.git') -Recurse -Force -ErrorAction SilentlyContinue

    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 'refuse' $r.json.decision 'decision'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是本仓的 #621'
}

Write-Host ''
Write-Host 'human output'
Test-That '非 -Json 时也给出 blocked 号与替代写法' {
    $r = Run @('-ClosingRefsFile', (Refs '[{"number":621}]'), '-IssuesFile', $issuesPath)
    Assert-Equal 1 $r.code 'exit code'
    if ($r.text -notmatch '#621') { throw '输出里没列出被拦的 #621' }
    if ($r.text -notmatch 'Refs') { throw '输出里没有「改用 Refs」的提示' }
    $script:passed++; Write-Host '  ok    人读输出含被拦号与 Refs 提示'
}
Test-That 'PR 不关任何单时人读输出明确说「不会关闭任何 issue」' {
    $r = Run @('-ClosingRefsFile', (Refs '[]'), '-IssuesFile', $issuesPath)
    Assert-Equal 0 $r.code 'exit code'
    if ($r.text -notmatch '不会关闭') { throw '没有明确说明不关闭任何单' }
    $script:passed++; Write-Host '  ok    有明确说明'
}

Write-Host ''
Remove-Item -LiteralPath $sandbox -Recurse -Force -ErrorAction SilentlyContinue
if ($script:failed -gt 0) {
    Write-Host ("merge-guard.test: {0} passed, {1} FAILED" -f $script:passed, $script:failed)
    foreach ($f in $script:failures) { Write-Host ("  - " + $f) }
    exit 1
}
Write-Host ("merge-guard.test: all {0} passed" -f $script:passed)
exit 0
