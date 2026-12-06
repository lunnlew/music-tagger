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
