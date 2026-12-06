# 门禁缓存的行为测试。
#
# 为什么必须有：`gate-cache.ps1` 的正确性决定「敢不敢少跑检查」。它一旦骗人
# （缓存了不该缓存的结果、或脏工作树也复用），就会让未验证的代码进主线 ——
# 这比"慢"严重得多。所以缓存键的每个成分都要单独钉住。
#
# 这是行为测试：调 gate-cache.ps1 子进程，断言退出码与 JSON 输出，不读它的源码文本。
#
# Run: powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gate-cache.test.ps1
# Exit: 0 = 全过，1 = 有失败

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$scriptPath = Join-Path $PSScriptRoot 'gate-cache.ps1'
if (-not (Test-Path $scriptPath)) { Write-Host 'gate-cache.ps1 not found next to this test'; exit 1 }

# 独立的临时 git 仓库：缓存目录落在它的 artifacts/ 下，绝不碰真实仓库。
$sandbox = Join-Path ([System.IO.Path]::GetTempPath()) ('gc-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $sandbox | Out-Null

$script:passed = 0
$script:failed = 0
$script:failures = @()

function Invoke-Git([string[]]$a) {
    Push-Location $sandbox
    try { & git @a 2>&1 | Out-Null; return $LASTEXITCODE } finally { Pop-Location }
}
function Run([string[]]$a) {
    $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $scriptPath -Repo $sandbox @a 2>&1
    return @{ code = $LASTEXITCODE; text = ($out | Out-String).Trim() }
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

Write-Host 'gate-cache behaviour tests'
Write-Host ('  isolated repo: ' + $sandbox)
Write-Host ''

# 建仓库：**必须干净**才能进缓存分支
Invoke-Git @('init', '-q')
Invoke-Git @('config', 'user.email', 't@t')
Invoke-Git @('config', 'user.name', 't')
[System.IO.File]::WriteAllText((Join-Path $sandbox 'a.txt'), 'x', (New-Object System.Text.UTF8Encoding($false)))
Invoke-Git @('add', 'a.txt')
Invoke-Git @('commit', '-q', '-m', 'init')

Write-Host 'clean tree: 缓存生效'
# 验证会话（PR 前，2026-12-07）抓到的阻塞：`-Command` 的文档契约是「交给 powershell」，
# 实现却走 `cmd /c`。gates.md §2 给的示例就是 `cd web; npm run lint` —— cmd 里 `;`
# 不是分隔符，直接假红；而失败结果按设计会被缓存，于是同名检查永远回放这条假红。
# 所以这里必须用 powershell 语法（`;`）证明解释器一致，且断言它**真的通过**。
Test-That 'the command is interpreted by powershell, not cmd (";" works)' {
    $r = Run @('-Action', 'run', '-Name', 'ps-semicolon', '-Command', 'Write-Host ok; exit 0')
    Assert-Equal 0 $r.code 'gates.md uses ";" separators — cmd would fail this'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal $true ($j.tail -like '*ok*') 'output captured'
}
Test-That 'first run executes and caches' {
    $r = Run @('-Action', 'run', '-Name', 'smoke', '-Command', 'cmd /c echo one')
    Assert-Equal 0 $r.code 'exit 0'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'ran' $j.state 'first call executed'
    Assert-Equal $true $j.ok 'ok true'
}
Test-That 'second run hits the cache (does NOT execute again)' {
    $r = Run @('-Action', 'run', '-Name', 'smoke', '-Command', 'cmd /c echo one')
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'cache-hit' $j.state 'same sha + same name must reuse'
    Assert-Equal 0 $r.code 'exit still 0'
}
Test-That 'a failing check caches its failure and replays the same exit code' {
    $r1 = Run @('-Action', 'run', '-Name', 'fail', '-Command', 'cmd /c exit 7')
    Assert-Equal 7 $r1.code 'failure exit code must be passed through'
    $r2 = Run @('-Action', 'run', '-Name', 'fail', '-Command', 'cmd /c exit 7')
    Assert-Equal 7 $r2.code 'cached failure must still report 7'
    $j = $r2.text | ConvertFrom-Json
    Assert-Equal 'cache-hit' $j.state 'failure is cached too (so we do not rerun it all day)'
}
Test-That 'different names do not share a cache entry' {
    $r = Run @('-Action', 'run', '-Name', 'other', '-Command', 'cmd /c exit 0')
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'ran' $j.state 'a different check name must execute'
}
Test-That 'different volumes do not share a cache entry' {
    $r1 = Run @('-Action', 'run', '-Name', 'ctest', '-Volume', 'mt-target-a', '-Command', 'cmd /c exit 0')
    $j1 = $r1.text | ConvertFrom-Json
    Assert-Equal 'ran' $j1.state 'volume A executes'
    $r2 = Run @('-Action', 'run', '-Name', 'ctest', '-Volume', 'mt-target-b', '-Command', 'cmd /c exit 0')
    $j2 = $r2.text | ConvertFrom-Json
    Assert-Equal 'ran' $j2.state 'volume B must NOT reuse volume A result (warm-volume false reds are real)'
}

Write-Host ''
Write-Host 'dirty tree: 绝不缓存'
# 这条用例要钉的是「**干净的**缓存条目不得在树变脏后被复用」。
# 上一版只做了「脏时跑两次都是 ran」，于是把「命中缓存前不再判 dirty」的变异放过了：
# 脏树跑第一次不写缓存，第二次自然还是 ran —— 用例绿，而缓存已经在骗人。
# 所以必须**先干净地缓存一次**，再改脏，再跑。
Test-That 'a clean entry is NOT reused once the tree becomes dirty' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $c1 = Run @('-Action', 'run', '-Name', 'dirty', '-Command', 'cmd /c exit 0')
    $j1 = $c1.text | ConvertFrom-Json
    Assert-Equal 'ran' $j1.state 'clean tree populates the cache'

    [System.IO.File]::WriteAllText((Join-Path $sandbox 'a.txt'), 'changed', (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'run', '-Name', 'dirty', '-Command', 'cmd /c exit 0')
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'ran' $j.state 'dirty tree must re-execute, NOT read the clean entry'
    Assert-Equal $false ($j.note -like '*已缓存*') 'must announce it did not cache'
    # 第二次仍然要真跑
    $r2 = Run @('-Action', 'run', '-Name', 'dirty', '-Command', 'cmd /c exit 0')
    $j2 = $r2.text | ConvertFrom-Json
    Assert-Equal 'ran' $j2.state 'dirty tree must not reuse cache (same sha, different content)'
}

Write-Host ''
Write-Host 'clear / show'
Test-That 'clear removes cached entries' {
    $before = Run @('-Action', 'show')
    $b = $before.text | ConvertFrom-Json
    Assert-Equal $true ($b.total -gt 0) 'there is something to clear'
    $r = Run @('-Action', 'clear')
    Assert-Equal 0 $r.code 'clear exit'
    $after = Run @('-Action', 'show')
    $a = $after.text | ConvertFrom-Json
    Assert-Equal 0 $a.total 'cache is empty after clear'
}

Write-Host ''
Write-Host 'new commit invalidates cache'
# 变异测试抓到的缺口（2026-12-07）：去掉「$hit.sha -eq $head.Sha」这层校验后套件仍全绿。
# 原因是缓存**文件名**里已经带了 sha8，所以常规路径下少这层判断也读不到别人的条目。
# 但它不是冗余的：sha8 只是前 8 位，理论上会碰撞；而「读到另一个 commit 的结果」
# 是这类缓存最危险的失效方式（代码变了却复用旧结论）。这里直接写一个
# sha8 相同、完整 sha 不同的条目，钉住「必须再比完整 sha」。
Test-That 'an entry with the same sha8 prefix but a different full sha is NOT reused' {
    # 必须先把树恢复干净：上一个用例把 a.txt 改脏了，脏树按设计不写缓存。
    Invoke-Git @('checkout', '--', 'a.txt')
    $r0 = Run @('-Action', 'run', '-Name', 'clash', '-Command', 'cmd /c exit 0')
    Assert-Equal 0 $r0.code 'baseline ran'
    $j0 = $r0.text | ConvertFrom-Json
    # 找到刚写下的那个缓存文件，把它的完整 sha 改成「同前缀、不同尾巴」
    $cacheDir = Join-Path $sandbox 'artifacts\gate-cache'
    $entry = @(Get-ChildItem $cacheDir -Filter 'clash__*.json' -EA SilentlyContinue) | Select-Object -First 1
    if (-not $entry) { throw ('cache entry for clash not found in ' + $cacheDir) }
    $obj = [System.IO.File]::ReadAllText($entry.FullName, [Text.Encoding]::UTF8) | ConvertFrom-Json
    $fake = $obj.sha.Substring(0, 8) + 'ffffffffffffffffffffffffffffffffffff'
    $obj.sha = $fake
    [System.IO.File]::WriteAllText($entry.FullName, ($obj | ConvertTo-Json -Compress -Depth 5), (New-Object System.Text.UTF8Encoding($false)))

    $r1 = Run @('-Action', 'run', '-Name', 'clash', '-Command', 'cmd /c exit 0')
    $j1 = $r1.text | ConvertFrom-Json
    Assert-Equal 'ran' $j1.state 'same sha8 but different full sha must NOT be trusted'
}

Write-Host ''
Write-Host '未跟踪文件也算脏（缓存只认同一个 commit 的同一个内容）'
# 验证会话（PR 前，2026-12-07）的存活反例：把脏判据改成 `--untracked-files=no`
# 后套件仍 20/20 全绿，但行为变了 —— 未跟踪文件在场时第二次调用返回 cache-hit
# （原实现返回 ran）。未跟踪文件不改变 sha，却可能改变构建/打包结果，
# 所以「脏」必须包含它。
Test-That 'an untracked file makes the tree dirty (no cache reuse)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $r1 = Run @('-Action', 'run', '-Name', 'untracked', '-Command', 'Write-Host ok; exit 0')
    Assert-Equal 0 $r1.code 'baseline ran clean'
    [System.IO.File]::WriteAllText((Join-Path $sandbox 'new-file.txt'), 'y', (New-Object System.Text.UTF8Encoding($false)))
    $r2 = Run @('-Action', 'run', '-Name', 'untracked', '-Command', 'Write-Host ok; exit 0')
    $j2 = $r2.text | ConvertFrom-Json
    Assert-Equal 'ran' $j2.state 'an untracked file must invalidate reuse (--untracked-files=no would say cache-hit)'
}

Remove-Item -Recurse -Force $sandbox -EA SilentlyContinue

Write-Host ''
Write-Host ('passed: {0}' -f $script:passed)
if ($script:failed -gt 0) {
    Write-Host ('FAILED CHECKS: {0}' -f $script:failed)
    foreach ($f in $script:failures) { Write-Host ('  - ' + $f) }
    exit 1
}
Write-Host 'all checks passed'
exit 0
