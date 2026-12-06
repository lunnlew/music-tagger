# merge-guard.ps1 的行为测试。
#
# 为什么必须有（#630）：这个脚本是「合并前唯一的机械拦截」。它一旦漏判，
# PR body 里的一行 `Closes #N` 就会在合并瞬间把人工裁决单置为 CLOSED——
# 而裁决单的意义正是「必须由人选一个选项」。同一张单（#621）已被这样误关两次
# （PR #625 / #629），第二次还发生在人工提醒之后。所以漏判的代价是产品决定被跳过，
# 不能靠「读一遍代码看着对」来确认。
#
# 这是行为测试：调 merge-guard.ps1 子进程，断言退出码与 JSON 判定。
# 全部走离线注入点（-BodyFile / -IssuesFile），**不依赖网络、不碰真实 issue**。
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
    # ⚠️ 参数名**不要**加引号（PS 5.1 会把带引号的 `"-BodyFile"` 当位置参数值，
    # 于是第一个 [int] 形参收到一个 Object[] 并抛「无法转换」）。值才加引号。
    # 2026-12-07 实测：全加引号时 12 条用例假红，改成只给值加引号后才真正跑起来。
    $esc = { param($s) '"' + ($s -replace '"', '\"') + '"' }
    $argv = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (& $esc $scriptPath), '-Repo', (& $esc $sandbox))
    foreach ($t in $a) {
        if ($t -like '-*') { $argv += $t } else { $argv += (& $esc $t) }
    }
    $argStr = $argv
    $psi.Arguments = ($argStr -join ' ')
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
# 两份 issue 快照：
#   #621 needs-decision（裁决单）、#642 needs-decision（第二张裁决单）
#   #630 auto-detected（普通单）、#634 auto-detected 且已 CLOSED
$issuesJson = @'
[
  {"number":621,"state":"OPEN","labels":[{"name":"needs-decision"}]},
  {"number":642,"state":"OPEN","labels":[{"name":"needs-decision"},{"name":"enhancement"}]},
  {"number":630,"state":"OPEN","labels":[{"name":"auto-detected"}]},
  {"number":634,"state":"CLOSED","labels":[{"name":"auto-detected"}]}
]
'@
$issuesPath = Join-Path $sandbox 'issues.json'
Write-Utf8 $issuesPath $issuesJson

function Body([string]$text) {
    $p = Join-Path $sandbox ('body-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.md')
    Write-Utf8 $p $text
    return $p
}

Write-Host 'merge-guard.ps1 behaviour tests'
Write-Host ('  sandbox: ' + $sandbox)
Write-Host ''

Write-Host 'blocking: Closes/Fixes/Resolves 指向裁决单'
Test-That 'Closes 指向 needs-decision -> exit 1 且 decision=refuse' {
    $b = Body "## 改动`n改了点东西`n`nCloses #621`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 'refuse' $r.json.decision 'decision'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 列表里有 #621'
}
Test-That '小写 closes -> 同样拦截' {
    $b = Body "closes #621`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 'refuse' $r.json.decision 'decision'
}
Test-That '带冒号的 Closes: #621 -> 同样拦截' {
    $b = Body "Closes: #621`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
}
Test-That 'Fixes 与 Resolves 也拦' {
    foreach ($kw in @('Fixes', 'Resolves')) {
        $b = Body ("$kw #621`n")
        $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
        Assert-Equal 1 $r.code ("$kw 应拦截")
    }
}
Test-That '同一行多个号，只有一个带 needs-decision -> 仍拦截' {
    $b = Body "Closes #630, #621`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 1 @($r.json.blocked).Count 'blocked 只有 1 个'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
}
Test-That '多行关键字都看，任一命中即拦' {
    $b = Body "Closes #630`nRefs #642`n`nResolves #642`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 642 @($r.json.blocked)[0] 'blocked 是 #642'
}

Write-Host ''
Write-Host 'allowing: 不该拦的一律放行'
Test-That '只命中普通单 -> exit 0' {
    $b = Body "Closes #630`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 'allow' $r.json.decision 'decision'
}
Test-That 'body 里没有关键字 -> exit 0' {
    $b = Body "# 标题`n正文提到 #621 但没说关闭它。`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 0 @($r.json.targets).Count '没有抽到目标'
}
Test-That 'Refs #621 -> 放行（不触发关键字关闭）' {
    $b = Body "Refs #621`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 0 @($r.json.targets).Count 'Refs 不算目标'
}
Test-That '正文叙述里出现「close #621」-> 仍要拦（GitHub 不看语义上下文）' {
    # GitHub 的关键字解析**不看语义上下文**：正文里写「先不 close #621，等人工答复」它照样会关。
    # 早期版本要求关键字在行首，于是这类写法漏拦 —— 而这恰恰是最容易发生的漏拦形态。
    $b = Body "这次先不 close #621，等人工答复。`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code '关键字后面紧跟号就要拦'
    Assert-Equal 621 @($r.json.blocked)[0] '拦的是 #621'
}
Test-That '只提到关键字、后面没有紧跟号 -> 放行' {
    $b = Body "本次不打算 close 任何单，closes 这件事见 #621 的讨论线程。`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 0 @($r.json.targets).Count '关键字后没紧跟号'
}
Test-That '指向已关闭的普通单 -> 放行（标签才是裁决状态）' {
    $b = Body "Closes #634`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 'allow' $r.json.decision 'decision'
}
Test-That '目标号查不到 -> 放行且记为 not-found（不猜）' {
    $b = Body "Closes #99999`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 'not-found' (@($r.json.targets) | Where-Object { $_.number -eq 99999 }).verdict 'verdict'
}
Test-That '行首关键字但没写号 -> 放行' {
    $b = Body "Closes`n看不到号`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
}
Test-That '关键字后面是文字而不是引用 -> 放行（不误拦）' {
    # 2026-12-07 实测：PR #634 的 body 结尾写「Closes 无（#621 是 needs-decision 单…）」，
    # 早期实现把行尾的 #621 当成目标而拒绝合并 —— GitHub 不会因这种写法关闭任何单。
    $b = Body "Closes 无（#621 是 needs-decision 单，不随本 PR 关闭）。`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code 'exit code'
    Assert-Equal 0 @($r.json.targets).Count '不抽到任何目标'
}
Test-That '同一行多号支持 and / 顿号 / 斜杠分隔' {
    $b = Body "Closes #630 and #621`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'and 分隔也抽到 #621'
    $b2 = Body "Fixes #630、#621`n"
    $r2 = Run @('-BodyFile', $b2, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r2.code '顿号分隔也抽到 #621'
}
Test-That '关键字后面先跟文字再跟号 -> 只认紧邻的那些号' {
    $b = Body "Closes #630（另见 #621）`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code '括号里的 #621 不算'
    Assert-Equal 1 @($r.json.targets).Count '只抽到 #630'
}

Write-Host ''
Write-Host 'GitHub 语义等价：9 种关键字 + Markdown 前缀（验证会话实查到的真实写法）'
Test-That '9 种关键字形式都能抽到（close/closes/closed/fix/fixes/fixed/resolve/resolves/resolved）' {
    foreach ($kw in @('close', 'Closes', 'CLOSED', 'Fix', 'fixes', 'Fixed', 'resolve', 'Resolves', 'resolved')) {
        $b = Body ("$kw #621`n")
        $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
        if ($r.code -ne 1) { throw ("$kw 应被识别为关闭关键字（实际 exit " + $r.code + "）") }
    }
    $script:passed++; Write-Host '  ok    9 种关键字全部拦截'
}
Test-That 'Markdown 列表里的关键字 -> 命中（不能锚在行首）' {
    # 实测 home-assistant/core PR #196903 的唯一关键字行是这句，GitHub 照样关闭了 #195415。
    $b = Body "- This PR fixes or closes issue: fixes #621`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code '列表写法必须命中'
    Assert-Equal 621 @($r.json.blocked)[0] '列表写法抽到的号'
}
Test-That '缩进列表 / 星号 / 引用块里的关键字 -> 命中' {
    foreach ($line in @('  - Closes #621', '* Fixes #621', '> Resolves #621')) {
        $b = Body ($line + "`n")
        $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
        if ($r.code -ne 1) { throw ("'" + $line + "' 应命中（实际 exit " + $r.code + "）") }
    }
    $script:passed++; Write-Host '  ok    三种 Markdown 形态都命中'
}
Test-That '表格里「| Closes | #621 |」-> 不命中（GitHub 要求关键字后紧跟引用）' {
    # GitHub 的解析形如 `\b(closes|fixes|…)\b:?\s+#(\d+)`：关键字与 #N 之间只允许冒号与空白。
    # 表格用 `|` 隔开，中间那块不是引用 —— 不该命中。把它钉住，免得为了"多认一点"而误拦。
    $b = Body "| 项 | 值 |`n| Closes | #621 |`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 0 $r.code '表格形态不该命中'
    Assert-Equal 0 @($r.json.targets).Count '不抽到目标'
}
Test-That '一段里两次关键字各带号 -> 两个都抽到' {
    $b = Body "Fixes #630, and closes #621`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 1 $r.code 'exit code'
    Assert-Equal 621 @($r.json.blocked)[0] 'blocked 是 #621'
}

Write-Host ''
Write-Host 'usage errors: 用法/读取错误 = exit 2（同样不得继续合并）'
Test-That '既不给 -Pr 也不给 -BodyFile -> exit 2' {
    $r = Run @('-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 2 $r.code 'exit code'
    Assert-Equal 'error' $r.json.decision 'decision'
}
Test-That 'BodyFile 不存在 -> exit 2' {
    $r = Run @('-BodyFile', (Join-Path $sandbox 'nope.md'), '-IssuesFile', $issuesPath, '-Json')
    Assert-Equal 2 $r.code 'exit code'
}
Test-That 'IssuesFile 不是 JSON -> exit 2（不能当成"没有 needs-decision"放行）' {
    $bad = Join-Path $sandbox 'bad.json'
    Write-Utf8 $bad 'not json at all'
    $b = Body "Closes #621`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $bad, '-Json')
    Assert-Equal 2 $r.code 'exit code'
}

Write-Host ''
Write-Host 'human output'
Test-That '非 -Json 时也给出 blocked 号与替代写法' {
    $b = Body "Closes #621`n"
    $r = Run @('-BodyFile', $b, '-IssuesFile', $issuesPath)
    Assert-Equal 1 $r.code 'exit code'
    if ($r.text -notmatch '#621') { throw '输出里没列出被拦的 #621' }
    if ($r.text -notmatch 'Refs') { throw '输出里没有「改用 Refs」的提示' }
    $script:passed++; Write-Host '  ok    人读输出含被拦号与 Refs 提示'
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
