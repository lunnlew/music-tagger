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
    # 必须用 ProcessStartInfo 的 --% 等价方式：`& powershell ... 2>&1` 之后
    # `$LASTEXITCODE` 会被外层语句覆盖，导致断言拿到错误的退出码。
    # 这里用 .NET 进程对象直接取 ExitCode，不受 PowerShell 语句影响。
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    # PS 5.1 没有 ArgumentList，用 Arguments 拼（每个参数加引号并转义）
    $esc = { param($s) '"' + ($s -replace '"','\"') + '"' }
    $argStr = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (& $esc $scriptPath), '-Repo', (& $esc $sandbox)) + ($a | ForEach-Object { & $esc $_ })
    $psi.Arguments = ($argStr -join ' ')
    $p = [System.Diagnostics.Process]::Start($psi)
    $stdout = $p.StandardOutput.ReadToEnd()
    $stderr = $p.StandardError.ReadToEnd()
    $p.WaitForExit()
    return @{ code = $p.ExitCode; text = $stdout.Trim(); err = $stderr.Trim() }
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
# 原写法只做「脏时跑两次都是 ran」，于是把「命中缓存前不再判 dirty」的变异放过了：
# 脏树跑第一次不写缓存、第二次自然还是 ran —— 用例绿，而缓存已经在骗人。
# 必须**先干净地缓存一次**，再改脏，再跑。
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
Write-Host '未跟踪文件也算脏'
# 验证会话（PR 前，2026-12-07）的存活反例：把脏判据改成 `--untracked-files=no`
# 后套件仍全绿，但行为变了 —— 未跟踪文件在场时第二次调用返回 cache-hit
# （原实现返回 ran）。未跟踪文件不改变 sha，却可能改变构建/打包结果，
# 所以「脏」必须包含它。
Test-That 'an untracked file makes the tree dirty (no cache reuse)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $r1 = Run @('-Action', 'run', '-Name', 'untracked', '-Command', 'cmd /c exit 0')
    $j1 = $r1.text | ConvertFrom-Json
    Assert-Equal 'ran' $j1.state 'baseline ran clean'
    $stray = Join-Path $sandbox 'new-file.txt'
    [System.IO.File]::WriteAllText($stray, 'y', (New-Object System.Text.UTF8Encoding($false)))
    $r2 = Run @('-Action', 'run', '-Name', 'untracked', '-Command', 'cmd /c exit 0')
    $j2 = $r2.text | ConvertFrom-Json
    Assert-Equal 'ran' $j2.state 'an untracked file must invalidate reuse (--untracked-files=no would say cache-hit)'
    # 必须清掉未跟踪文件：它留在沙箱里会让**后面所有用例**的工作树都是脏的，
    # 于是那些用例不再写缓存、后续断言连锁失败（实测会连带打挂 2 条无关用例）。
    Remove-Item -LiteralPath $stray -Force -ErrorAction SilentlyContinue
}

Write-Host ''
Write-Host '自动化临时文件不算脏（#637：否则生产路径命中率恒为 0）'
# 症状（2026-12-07 实测，`origin/main` = `a3f5ba5`）：仓库根的 `.tmp-*` 是自动化写
# issue/comment 正文的**必然产物**（`gh-write.ps1` 要求先落盘），而 `.gitignore` 里
# 只有 `*.tmp`（只匹配以 .tmp 结尾），于是一律以 `??` 出现 ⇒ 工作树恒脏 ⇒
# `-Action run` 永不写缓存。真实后果：#621 的提速在生产路径上完全没生效。
#
# 两条用例分别钉住「放行」与「只放行这两个前缀」：
#   1) `.tmp-*.md` 在场时仍然写缓存、第二次必须 cache-hit；
#   2) `.tmp/` 目录同理；
#   3) 反向：**别的前缀**的未跟踪文件（`scratch-*.md`）必须仍判脏 —— 防止有人
#      把放行名单放宽成「所有未跟踪文件」或 `--untracked-files=no`。
Test-That 'an untracked .tmp-*.md file does NOT make the tree dirty (cache still works)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $noise = Join-Path $sandbox '.tmp-issue-body.md'
    [System.IO.File]::WriteAllText($noise, 'body', (New-Object System.Text.UTF8Encoding($false)))
    $r1 = Run @('-Action', 'run', '-Name', 'tmpnoise', '-Command', 'cmd /c exit 0')
    $j1 = $r1.text | ConvertFrom-Json
    Assert-Equal 'ran' $j1.state 'first run executes'
    # 关键断言：脏的话这里不会写缓存，第二次就还是 ran
    $r2 = Run @('-Action', 'run', '-Name', 'tmpnoise', '-Command', 'cmd /c exit 0')
    $j2 = $r2.text | ConvertFrom-Json
    Assert-Equal 'cache-hit' $j2.state 'a .tmp-* file must NOT prevent caching (this was the #637 bug)'
    $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
    Assert-Equal $false $show.dirty 'show must report a clean tree when only .tmp-* is present'
    Remove-Item -LiteralPath $noise -Force -ErrorAction SilentlyContinue
}
Test-That 'an untracked .tmp/ directory does NOT make the tree dirty' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $dir = Join-Path $sandbox '.tmp'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $dir 'snapshot.json'), '{}', (New-Object System.Text.UTF8Encoding($false)))
    $r1 = Run @('-Action', 'run', '-Name', 'tmpdir', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'tmpdir', '-Command', 'cmd /c exit 0')
    Assert-Equal 'cache-hit' ($r2.text | ConvertFrom-Json).state '.tmp/ contents must not block caching'
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}
Test-That 'other untracked files still make the tree dirty (the exemption is NOT widened)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $stray = Join-Path $sandbox 'scratch-note.md'
    [System.IO.File]::WriteAllText($stray, 'z', (New-Object System.Text.UTF8Encoding($false)))
    $r1 = Run @('-Action', 'run', '-Name', 'othernoise', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'othernoise', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a non-.tmp untracked file must still be dirty (may be packed)'
    Remove-Item -LiteralPath $stray -Force -ErrorAction SilentlyContinue
}

Write-Host ''
Write-Host '已跟踪的噪声前缀被改动时必须判脏（#660：豁免只看路径不看状态码的反方向缺陷）'
# 症状：放行判据只看路径前缀，不看 porcelain 的**状态码**。`.tmp-*` 在 `.gitignore` 里，
# 正常只以 `??` 出现；但 `git add -f` 之后它的修改就是 ` M` —— 一次**真实的源码改动**。
# 早先它照样被放行 ⇒ 第二次 `-Action run` 直接 `cache-hit`，门禁拿上一次 commit 的结论
# 放行一个已改动的文件（静默复用旧结论）。`artifacts/` 有同样的问题。
# 第三条是反向钉子：豁免必须停在「未跟踪 + 这两个前缀」，`.tmpfoo` 这类不算。
Test-That 'a modified TRACKED .tmp-*.md file makes the tree dirty (#660)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $tracked = Join-Path $sandbox '.tmp-tracked.md'
    [System.IO.File]::WriteAllText($tracked, 'v1', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', '.tmp-tracked.md')
    $null = Invoke-Git @('commit', '-q', '-m', 'add a tracked .tmp file')
    # 干净树上跑两次：基线必须能命中，否则下面的「不得命中」证明不了任何事
    $r1 = Run @('-Action', 'run', '-Name', 'trackedtmp', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'trackedtmp', '-Command', 'cmd /c exit 0')
    Assert-Equal 'cache-hit' ($r2.text | ConvertFrom-Json).state 'a clean tree does cache (baseline)'
    # 改内容：**已跟踪**文件的改动，必须判脏
    [System.IO.File]::WriteAllText($tracked, 'v2', (New-Object System.Text.UTF8Encoding($false)))
    $r3 = Run @('-Action', 'run', '-Name', 'trackedtmp', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r3.text | ConvertFrom-Json).state 'a modified TRACKED .tmp-* file must NOT be exempt (this was the #660 bug)'
    $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
    Assert-Equal $true $show.dirty 'show must report dirty when a tracked .tmp-* file changed'
    # 提交后应恢复命中 —— 证明这次修复没有把门禁永久堵死
    $null = Invoke-Git @('add', '-f', '.tmp-tracked.md')
    $null = Invoke-Git @('commit', '-q', '-m', 'bump the tracked .tmp file')
    $r4 = Run @('-Action', 'run', '-Name', 'trackedtmp', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r4.text | ConvertFrom-Json).state 'a new commit runs again'
    $r5 = Run @('-Action', 'run', '-Name', 'trackedtmp', '-Command', 'cmd /c exit 0')
    Assert-Equal 'cache-hit' ($r5.text | ConvertFrom-Json).state 'a clean tree still caches after committing'
    # 收尾：把这个已跟踪文件从仓库里摘掉，后面的用例仍从干净树开始
    $null = Invoke-Git @('rm', '-q', '-f', '.tmp-tracked.md')
    $null = Invoke-Git @('commit', '-q', '-m', 'drop the tracked .tmp file')
    Remove-Item -LiteralPath $tracked -Force -ErrorAction SilentlyContinue
}
Test-That 'a modified TRACKED artifacts/ file makes the tree dirty (#660)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $artDir = Join-Path $sandbox 'artifacts'
    New-Item -ItemType Directory -Force -Path $artDir | Out-Null
    $artFile = Join-Path $artDir 'tracked-output.txt'
    [System.IO.File]::WriteAllText($artFile, 'v1', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', 'artifacts/tracked-output.txt')
    $null = Invoke-Git @('commit', '-q', '-m', 'add a tracked artifacts file')
    $r1 = Run @('-Action', 'run', '-Name', 'trackedart', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'trackedart', '-Command', 'cmd /c exit 0')
    Assert-Equal 'cache-hit' ($r2.text | ConvertFrom-Json).state 'a clean tree does cache (baseline)'
    [System.IO.File]::WriteAllText($artFile, 'v2', (New-Object System.Text.UTF8Encoding($false)))
    $r3 = Run @('-Action', 'run', '-Name', 'trackedart', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r3.text | ConvertFrom-Json).state 'a modified TRACKED artifacts/ file must NOT be exempt'
    $null = Invoke-Git @('rm', '-q', '-f', 'artifacts/tracked-output.txt')
    $null = Invoke-Git @('commit', '-q', '-m', 'drop the tracked artifacts file')
    Remove-Item -LiteralPath $artFile -Force -ErrorAction SilentlyContinue
}
Test-That 'an untracked .tmpfoo still makes the tree dirty (the exemption stays narrow, #651 R1)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    # `.tmp-*` 要**连字符**才是豁免形态。放宽成 `.tmp*` 会把 `.tmpfoo` 也放走，
    # 这条用例钉住「必须带连字符」。
    $odd = Join-Path $sandbox '.tmpnotatmp.txt'
    [System.IO.File]::WriteAllText($odd, 'x', (New-Object System.Text.UTF8Encoding($false)))
    $r1 = Run @('-Action', 'run', '-Name', 'tmpodd', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'tmpodd', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'only .tmp-* (with a dash) is exempt; .tmpfoo must stay dirty'
    Remove-Item -LiteralPath $odd -Force -ErrorAction SilentlyContinue
}

Write-Host ''
Write-Host '真实仓库必须忽略自动化临时文件（#651 R3）'
# R3：`.gitignore` 里的 `/.tmp-*` 与 `/.tmp/` 两行**没有测试守护** —— 本套件跑在
# 临时仓库里（沙箱 `git init`，没有 .gitignore），所以删掉那两行后本套件仍全绿：
# A（gate-cache.ps1 的放行判据）独立兜住了行为，测试看不见 C 的缺失。
#
# 这里**问 git 自己的行为**（`git check-ignore`），不读 `.gitignore` 的文本：
# 期望值来自 git 的忽略规则语义（规格），不是从被测实现里读出来的值
# （testing.md §4 的 oracle provenance）。
#
# 前置条件：`$PSScriptRoot` 必须位于一个 git 工作树内（门禁场景天然满足）；
# 非 git 归档导出里跑本套件会在第一条断言抛错，而不是静默跳过。
#
# 只读查询：不写、不改真实仓库的任何文件，也不碰真实仓库的工作树状态。
#
# 断言与 `.gitignore` 规则的**一一对应**（每条都必须是唯一能钉住它的那一条，
# 否则就是假绿守卫 —— 第 2 轮验证实测抓到过一条）：
#   1) `/.tmp-*`（:53）→ `.tmp-issue-body.md` 被忽略
#   2) `/.tmp-*`（:53）→ `.tmp-snapshot.json`（非 .md）也被忽略（认整个模式族）
#   3) `/.tmp-*`（:53）→ `web/.tmp-probe.md` **不被**忽略（根锚定）
#   4) `/.tmp-*`（:53）→ `.tmpfoo.txt` **不被**忽略（第二个字符必须是连字符）
#   5) 反向对照：普通文件**不被**忽略（挡「check-ignore 恒返回 0」）
#   6) `/.tmp-*`（:53）→ `.tmp-651-r3-body.md` 被忽略（数字开头的产品名也要认，
#      收窄成 `/.tmp-[a-z]*` 后重新变成 `??` 噪声 —— #766 R1）
#   7) `*.tmp`（:21）→ `foo.tmp` 被忽略（钉住后缀规则本身；它同时是
#      「`/.tmp/`（:54）冗余」这一判断的前提 —— #766 R2）
#   8) `*.tmp`（:21）→ `web/foo.tmp` 也被忽略（后缀规则**不含前导斜杠** ⇒ 任意层级生效；
#      改成 `/*.tmp` 后 `web/` 下的 `*.tmp` 重新变成 `??`，而 1–7 全绿 —— #779）
#
# ⚠️ **`/.tmp/`（:54）这一行不做断言**：实测它被 :21 的 `*.tmp` 完全覆盖
# （`*.tmp` 不含斜杠 ⇒ 匹配任意层级的 basename，`.tmp` 目录名本身即命中），
# 所以对 `.tmp/` 下任何文件断言「被忽略」在删掉 :54 后仍然绿 —— 那是假绿守卫。
# 若要钉 :54，只能断言 `git check-ignore -v` 命中的**规则行**，而那正是
# testing.md §1 禁止的源码/配置文本断言，故不做；:54 在当前规则集下行为冗余。
Test-That 'the real repository ignores .tmp-* (the .gitignore guard, #651 R3)' {
    $top = (& git -C $PSScriptRoot rev-parse --show-toplevel 2>$null)
    if ($LASTEXITCODE -ne 0 -or -not $top) {
        throw ('cannot locate the repository root from {0} (git rev-parse --show-toplevel failed)' -f $PSScriptRoot)
    }
    $repoRoot = (@($top) | Select-Object -First 1).Trim()
    # 1) 文件形态：仓库根的 `.tmp-<slug>.md`（gh-write.ps1 的正文产物）必须被忽略
    & git -C $repoRoot check-ignore -q -- '.tmp-issue-body.md'
    Assert-Equal 0 $LASTEXITCODE 'the real repo must ignore .tmp-*.md (the .gitignore guard, #651 R3)'
    # 2) 扩展名不能被收窄：`/.tmp-*` 认的是**整个模式族**，不只 `.md`。
    #    收窄成 `/.tmp-*.md` 后，其它扩展名的自动化临时文件会重新变成 `??` 噪声
    #    （会被 `git add -A` 顺带提交、也会被 `git clean -fd` 删掉）。
    & git -C $repoRoot check-ignore -q -- '.tmp-snapshot.json'
    Assert-Equal 0 $LASTEXITCODE 'the ignore rule must cover the whole .tmp-* family, not only .md (#651 R3)'
    # 3) 根锚定不能丢：`/.tmp-*` 只忽略**仓库根**的临时文件。
    #    去掉根锚定（写成 `.tmp-*`）后 `web/.tmp-x.md` 会被忽略 ——
    #    而 gate-cache 的 dirty 判据看不见被忽略的文件 ⇒ 门禁缓存的命中与否
    #    悄悄改变；同时违反 `.gitignore` 自己写的「只忽略仓库根」。
    & git -C $repoRoot check-ignore -q -- 'web/.tmp-probe.md'
    Assert-Equal 1 $LASTEXITCODE 'the rule must stay anchored at the repo root (web/ must NOT be ignored, #651 R3)'
    # 4) 形态不能被放宽：`.tmpfoo`（第二个字符不是连字符）不属于豁免形态，
    #    `.gitignore` 也不该认它 —— 与 R1 同一口径，两侧一起钉。
    & git -C $repoRoot check-ignore -q -- '.tmpfoo.txt'
    Assert-Equal 1 $LASTEXITCODE 'the ignore pattern must stay narrow (.tmpfoo is not an exempt form, #651 R1/R3)'
    # 5) 反向对照：普通文件**不得**被忽略。
    #    没有它，「check-ignore 恒返回 0」这种坏实现也会让上面几条变绿。
    & git -C $repoRoot check-ignore -q -- 'not-an-automation-temp-file.md'
    Assert-Equal 1 $LASTEXITCODE 'a normal file must NOT be ignored (guards against a vacuous check-ignore)'
    # 6) 命名形态：生产里的产物是 `.tmp-<issue 号>-<slug>.md`（数字开头）。
    #    收窄成 `/.tmp-[a-z]*` 后 `.tmp-651-r3-body.md` 重新变成 `??`，而上面 1–5 全绿
    #    ⇒ 必须有一个数字开头的样本（#766 R1）。
    & git -C $repoRoot check-ignore -q -- '.tmp-651-r3-body.md'
    Assert-Equal 0 $LASTEXITCODE 'numeric-leading .tmp-<issue>-<slug>.md must be ignored too (#766 R1)'
    # 7) 后缀规则 `*.tmp`（:21）本身没有守护：删掉它之后 `foo.tmp` 变成 `??`，
    #    而上面几条仍全绿。它同时是「`/.tmp/`（:54）行为冗余」这个判断的前提 ——
    #    若 :21 消失，:54 就成了唯一兜底，那条「不做断言」的理由随之失效（#766 R2）。
    & git -C $repoRoot check-ignore -q -- 'foo.tmp'
    Assert-Equal 0 $LASTEXITCODE 'the *.tmp suffix rule must keep ignoring foo.tmp (#766 R2)'
    # 8) 后缀规则**不被根锚定**：`*.tmp`（:21）没有前导斜杠 ⇒ 任意层级生效。
    #    改成 `/*.tmp` 后 `web/foo.tmp` 重新变成 `??` 噪声，而上面 1–7 全绿。
    #    注意方向与本用例第 3 条相反（`/.tmp-*` 必须**根锚定**）—— 两条一起才钉住
    #    「两条 .tmp 规则各自的作用域」（#779）。
    & git -C $repoRoot check-ignore -q -- 'web/foo.tmp'
    Assert-Equal 0 $LASTEXITCODE 'the *.tmp suffix rule must apply at any depth (web/foo.tmp, #779)'
}

# #670：`#660` 只钉住了状态码的两端（`??` 未跟踪 / ` M` 已跟踪被改）。
# porcelain 还有另外两种「已跟踪 + 路径仍匹配 `.tmp-*`」的形态 ——
#   `A ` 暂存新增（`git add -f` 之后还没提交）
#   `R ` 暂存改名（`git mv` 之后还没提交）
# 放宽一点点（把 `A ` 也算「未跟踪」）套件曾经仍然全绿，而行为会静默回退：
# 第二次 `-Action run` 直接 `cache-hit`，正是 #660 要堵的那类假绿。
Test-That 'a STAGED add of a .tmp-*.md file makes the tree dirty (#670)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $staged = Join-Path $sandbox '.tmp-staged.md'
    [System.IO.File]::WriteAllText($staged, 'staged', (New-Object System.Text.UTF8Encoding($false)))
    # 暂存但不提交 => porcelain 第一列是 `A `，不是 `??`
    $null = Invoke-Git @('add', '-f', '.tmp-staged.md')
    $r1 = Run @('-Action', 'run', '-Name', 'stagedadd', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'stagedadd', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a staged (A ) .tmp-* file is a real change and must NOT reuse the cache'
    $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
    Assert-Equal $true $show.dirty 'show must report dirty when a .tmp-* file is staged, not merely untracked'
    # 收尾：撤掉暂存并删文件，让后面的用例仍从干净树开始
    $null = Invoke-Git @('reset', '-q', 'HEAD', '--', '.tmp-staged.md')
    Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
}
Test-That 'a STAGED rename of a .tmp-*.md file makes the tree dirty (#670)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $orig = Join-Path $sandbox '.tmp-rename-a.md'
    [System.IO.File]::WriteAllText($orig, 'rename-me', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', '.tmp-rename-a.md')
    $null = Invoke-Git @('commit', '-q', '-m', 'add a .tmp file to be renamed')
    # 暂存改名但不提交 => porcelain "R  .tmp-rename-a.md -> .tmp-rename-b.md"
    $null = Invoke-Git @('mv', '.tmp-rename-a.md', '.tmp-rename-b.md')
    $r1 = Run @('-Action', 'run', '-Name', 'stagedrename', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'stagedrename', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a staged rename (R ) touching .tmp-* must NOT be exempt'
    # 收尾：提交改名再摘掉，恢复干净树
    $null = Invoke-Git @('commit', '-q', '-m', 'rename the .tmp file')
    $null = Invoke-Git @('rm', '-q', '-f', '.tmp-rename-b.md')
    $null = Invoke-Git @('commit', '-q', '-m', 'drop the renamed .tmp file')
}

# #676：`A ` / `R ` 只钉住了「暂存后不再动」的两种形态。porcelain 还有
#   `AM` 暂存新增后又改工作树 / `RM` 暂存改名后又改工作树
# 这两种同族形态：路径仍匹配 `.tmp-*`，但工作树里还有未暂存的真实改动。
# 若放行判据放宽成「`??` 或 `AM`」，第二次 `-Action run` 会 `cache-hit`，
# 用户可见后果是缓存拿旧结论放行一个正在被改的文件 —— 与 #660 同一失效方向。
Test-That 'a STAGED add followed by a working-tree edit (AM) of a .tmp-*.md file makes the tree dirty (#676)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $am = Join-Path $sandbox '.tmp-am.md'
    [System.IO.File]::WriteAllText($am, 'staged', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', '.tmp-am.md')
    # 暂存之后又改工作树 => porcelain "AM .tmp-am.md"
    [System.IO.File]::WriteAllText($am, 'staged then edited', (New-Object System.Text.UTF8Encoding($false)))
    $r1 = Run @('-Action', 'run', '-Name', 'stagedam', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'stagedam', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a staged-then-edited (AM) .tmp-* file is a real change and must NOT reuse the cache'
    $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
    Assert-Equal $true $show.dirty 'show must report dirty for an AM .tmp-* file'
    $null = Invoke-Git @('reset', '-q', 'HEAD', '--', '.tmp-am.md')
    Remove-Item -LiteralPath $am -Force -ErrorAction SilentlyContinue
}
Test-That 'a STAGED rename followed by a working-tree edit (RM) of a .tmp-*.md file makes the tree dirty (#676)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $orig = Join-Path $sandbox '.tmp-rm-a.md'
    [System.IO.File]::WriteAllText($orig, 'rename-me', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', '.tmp-rm-a.md')
    $null = Invoke-Git @('commit', '-q', '-m', 'add a .tmp file to be renamed and edited')
    $null = Invoke-Git @('mv', '.tmp-rm-a.md', '.tmp-rm-b.md')
    # 暂存改名之后又改新名字的工作树内容 => porcelain "RM .tmp-rm-a.md -> .tmp-rm-b.md"
    $renamed = Join-Path $sandbox '.tmp-rm-b.md'
    [System.IO.File]::WriteAllText($renamed, 'renamed then edited', (New-Object System.Text.UTF8Encoding($false)))
    $r1 = Run @('-Action', 'run', '-Name', 'stagedrm', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'stagedrm', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a renamed-then-edited (RM) .tmp-* file is a real change and must NOT reuse the cache'
    $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
    Assert-Equal $true $show.dirty 'show must report dirty for an RM .tmp-* file'
    # 收尾：撤掉未提交的改名与改动，再删掉已提交的原文件
    $null = Invoke-Git @('reset', '-q', '--hard', 'HEAD')
    $null = Invoke-Git @('rm', '-q', '-f', '.tmp-rm-a.md')
    $null = Invoke-Git @('commit', '-q', '-m', 'drop the renamed .tmp file')
}
Test-That 'a STAGED add of an artifacts/ file makes the tree dirty (#676)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $art = Join-Path $sandbox 'artifacts/staged-output.txt'
    [System.IO.File]::WriteAllText($art, 'staged artifact', (New-Object System.Text.UTF8Encoding($false)))
    # 暂存新增（不提交）=> porcelain "A  artifacts/staged-output.txt"
    $null = Invoke-Git @('add', '-f', 'artifacts/staged-output.txt')
    $r1 = Run @('-Action', 'run', '-Name', 'artifactsstaged', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'artifactsstaged', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a staged (A ) artifacts/ file is a real change and must NOT reuse the cache'
    $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
    Assert-Equal $true $show.dirty 'show must report dirty when an artifacts/ file is staged'
    $null = Invoke-Git @('reset', '-q', 'HEAD', '--', 'artifacts/staged-output.txt')
    Remove-Item -LiteralPath $art -Force -ErrorAction SilentlyContinue
}

# #681 R1：放行名单里除了 `.tmp-*`（连字符文件）还有 `.tmp/`（**目录**），
# 而 #676 只钉住了前者。同一失效方向：`git add -f .tmp/x.md` 之后再编辑
# ⇒ porcelain "AM .tmp/x.md"，路径仍匹配 `.tmp/*`，但工作树里还有真实改动。
# 若放行判据对 `.tmp/` 放行 `AM`，第二次 `-Action run` 会 `cache-hit`，
# 缓存拿旧结论放行一个正在被改的文件。
Test-That 'a STAGED add followed by a working-tree edit (AM) of a file under .tmp/ makes the tree dirty (#681)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $dir = Join-Path $sandbox '.tmp'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $am = Join-Path $dir 'am.md'
    [System.IO.File]::WriteAllText($am, 'staged', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', '.tmp/am.md')
    # 暂存之后又改工作树 => porcelain "AM .tmp/am.md"
    [System.IO.File]::WriteAllText($am, 'staged then edited', (New-Object System.Text.UTF8Encoding($false)))
    $r1 = Run @('-Action', 'run', '-Name', 'tmpdir-am', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'tmpdir-am', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a staged-then-edited (AM) file under .tmp/ is a real change and must NOT reuse the cache'
    $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
    Assert-Equal $true $show.dirty 'show must report dirty for an AM file under .tmp/'
    $null = Invoke-Git @('reset', '-q', 'HEAD', '--', '.tmp/am.md')
    Remove-Item -LiteralPath $am -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $dir -Force -ErrorAction SilentlyContinue
}

# #681 R2：`artifacts/` 只钉住了 `A `（暂存新增），暂存改名 `R ` 仍无用例。
# 同样是"路径匹配噪声前缀，但状态码不是 ??" ⇒ 必须算脏。
Test-That 'a STAGED rename of an artifacts/ file makes the tree dirty (#681)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $orig = Join-Path $sandbox 'artifacts/r-orig.txt'
    [System.IO.File]::WriteAllText($orig, 'rename-me', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', 'artifacts/r-orig.txt')
    $null = Invoke-Git @('commit', '-q', '-m', 'add an artifacts file to be renamed')
    # 暂存改名但不提交 => porcelain "R  artifacts/r-orig.txt -> artifacts/r-new.txt"
    $null = Invoke-Git @('mv', 'artifacts/r-orig.txt', 'artifacts/r-new.txt')
    $r1 = Run @('-Action', 'run', '-Name', 'artifacts-rename', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
    $r2 = Run @('-Action', 'run', '-Name', 'artifacts-rename', '-Command', 'cmd /c exit 0')
    Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a staged rename (R ) under artifacts/ is a real change and must NOT reuse the cache'
    $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
    Assert-Equal $true $show.dirty 'show must report dirty when an artifacts/ file is renamed'
    # 收尾：撤掉未提交的改名，再删掉已提交的原文件
    $null = Invoke-Git @('reset', '-q', '--hard', 'HEAD')
    $null = Invoke-Git @('rm', '-q', '-f', 'artifacts/r-orig.txt')
    $null = Invoke-Git @('commit', '-q', '-m', 'drop the artifacts file')
}

# #685 R1：`.tmp/`（目录）这一族还差 `R `（暂存改名）与 `RM`（暂存改名后再改工作树）。
# 同一失效方向：路径前缀匹配放行名单，但状态码不是 `??` ⇒ 是真实改动。
# 若判据对 `.tmp/` 放行 `R `/`RM`，第二次 `-Action run` 会 `cache-hit`，
# 缓存拿旧结论放行一个正在被改的文件。
# 收尾一律放 `finally`：断言失败时也要把沙箱拉回干净。否则残留会让后面的用例
# 「因为别人脏而通过」，把变异证据糊掉 —— 实测：AM 用例失败后沙箱留着 "AM" 行，
# 后面那条 RM 用例就再也杀不掉了（这正是本单要防的假绿方向）。
Test-That 'a STAGED rename of a file under .tmp/ makes the tree dirty (#685 R1)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $dir = Join-Path $sandbox '.tmp'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $orig = Join-Path $dir 'r-orig.md'
    [System.IO.File]::WriteAllText($orig, 'rename-me', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', '.tmp/r-orig.md')
    $null = Invoke-Git @('commit', '-q', '-m', 'add a .tmp file to be renamed')
    try {
        # 暂存改名但不提交 => porcelain "R  .tmp/r-orig.md -> .tmp/r-new.md"
        $null = Invoke-Git @('mv', '.tmp/r-orig.md', '.tmp/r-new.md')
        $r1 = Run @('-Action', 'run', '-Name', 'tmpdir-rename', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
        $r2 = Run @('-Action', 'run', '-Name', 'tmpdir-rename', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a staged rename (R ) under .tmp/ is a real change and must NOT reuse the cache'
        $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
        Assert-Equal $true $show.dirty 'show must report dirty for an R file under .tmp/'
    }
    finally {
        # 收尾：撤掉未提交的改名，再删掉已提交的原文件
        $null = Invoke-Git @('reset', '-q', '--hard', 'HEAD')
        $null = Invoke-Git @('rm', '-q', '-f', '.tmp/r-orig.md')
        $null = Invoke-Git @('commit', '-q', '-m', 'drop the renamed .tmp file')
        Remove-Item -LiteralPath $dir -Force -ErrorAction SilentlyContinue
    }
}
Test-That 'a STAGED rename followed by a working-tree edit (RM) of a file under .tmp/ makes the tree dirty (#685 R1)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $dir = Join-Path $sandbox '.tmp'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $orig = Join-Path $dir 'rm-orig.md'
    [System.IO.File]::WriteAllText($orig, 'rename-me', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', '.tmp/rm-orig.md')
    $null = Invoke-Git @('commit', '-q', '-m', 'add a .tmp file to be renamed')
    try {
        $null = Invoke-Git @('mv', '.tmp/rm-orig.md', '.tmp/rm-new.md')
        # 改名之后又改新名字的内容 => porcelain "RM .tmp/rm-orig.md -> .tmp/rm-new.md"
        [System.IO.File]::WriteAllText((Join-Path $dir 'rm-new.md'), 'renamed then edited', (New-Object System.Text.UTF8Encoding($false)))
        $r1 = Run @('-Action', 'run', '-Name', 'tmpdir-rm', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
        $r2 = Run @('-Action', 'run', '-Name', 'tmpdir-rm', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a staged-rename-then-edited (RM) file under .tmp/ is a real change and must NOT reuse the cache'
        $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
        Assert-Equal $true $show.dirty 'show must report dirty for an RM file under .tmp/'
    }
    finally {
        $null = Invoke-Git @('reset', '-q', '--hard', 'HEAD')
        $null = Invoke-Git @('rm', '-q', '-f', '.tmp/rm-orig.md')
        $null = Invoke-Git @('commit', '-q', '-m', 'drop the renamed .tmp file')
        Remove-Item -LiteralPath $dir -Force -ErrorAction SilentlyContinue
    }
}

# #696：`.tmp/`（目录）这一族的 ` M`（**已跟踪**文件被改）是同一族剩下的空格。
# #660 钉住了 `.tmp-*` 与 `artifacts/` 的 ` M`，PR #685 钉住了 `.tmp/` 的 `R `/`RM`，
# 但 `.tmp/` 的 ` M` 没有用例。验证会话实测的反例：把放行判据放宽成
# 「`.tmp/` 下的 ` M` 也算未跟踪」后，` M .tmp/tracked.md` 的 `show.dirty` 由 true 变 false，
# 而当时的 117 项仍全绿 —— 缓存会拿上一次 commit 的结论放行一个正在被改的文件。
# #701：fixture 从 `.tmp/tracked.md` 换成 **`.tmp/sub/tracked.json`**，一条同时钉住两个
# 存活变异 —— ① 嵌套路径（放行只对 `^\.tmp[\\/].+[\\/].+$` 生效）、② 非 `.md` 扩展名
# （放行只对非 `.md` 的 `.tmp/` 文件生效）。两者都会让这条用例仍绿而行为已经回退。
Test-That 'a modified TRACKED file under .tmp/ makes the tree dirty (#696)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $dir = Join-Path $sandbox '.tmp/sub'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $p = Join-Path $dir 'tracked.json'
    [System.IO.File]::WriteAllText($p, 'v1', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', '.tmp/sub/tracked.json')
    $null = Invoke-Git @('commit', '-q', '-m', 'track a .tmp file')
    try {
        # 干净树上先证明能命中：否则下面的「不得命中」证明不了任何事
        $r1 = Run @('-Action', 'run', '-Name', 'tmpdir-modified', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
        $r2 = Run @('-Action', 'run', '-Name', 'tmpdir-modified', '-Command', 'cmd /c exit 0')
        Assert-Equal 'cache-hit' ($r2.text | ConvertFrom-Json).state 'a clean tree does cache (baseline)'
        # 已跟踪文件被改 => porcelain " M .tmp/sub/tracked.json"
        [System.IO.File]::WriteAllText($p, 'v2', (New-Object System.Text.UTF8Encoding($false)))
        $r3 = Run @('-Action', 'run', '-Name', 'tmpdir-modified', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r3.text | ConvertFrom-Json).state 'a modified TRACKED file under .tmp/ is a real change and must NOT reuse the cache'
        $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
        Assert-Equal $true $show.dirty 'show must report dirty for a modified tracked file under .tmp/'
    }
    finally {
        $null = Invoke-Git @('reset', '-q', '--hard', 'HEAD')
        $null = Invoke-Git @('rm', '-q', '-f', '.tmp/sub/tracked.json')
        $null = Invoke-Git @('commit', '-q', '-m', 'drop the tracked .tmp file')
        Remove-Item -LiteralPath (Join-Path $sandbox '.tmp') -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# #705：#701 把 fixture 从 `.tmp/tracked.md` **替换**成 `.tmp/sub/tracked.json`
# （是替换，不是新增一条），于是「已跟踪的**顶层** `.tmp/<x>.md` 被改（` M`）」这一形状
# 没有钉子。存活变异（验证会话按纪律只试了 2 个反例，没执行这条）：
#   把放行判据写成只对顶层 ` M` 生效 ——
#     ($path -like '.tmp/*') -and ($path -notlike '.tmp/*/*') -and ($code -eq ' M')
#   新 fixture 是嵌套路径，不被放行 ⇒ 那条用例仍绿；而全仓没有别的用例断言顶层 ` M`
#   （`.tmp/am.md` 是 `AM`、`.tmp/r-*`/`.tmp/rm-*` 是 `R `/`RM`、`.tmp/snapshot.json` 是 `??`）
#   ⇒ 套件全绿而 ` M .tmp/x.md` 被判噪声，缓存拿上一次 commit 的结论放行一个正在被改的文件。
# 嵌套与顶层两个方向必须各有一个钉子，所以这条是独立用例，不是往 #696 那条里塞。
Test-That 'a modified TRACKED top-level .tmp/*.md file makes the tree dirty (#705)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    New-Item -ItemType Directory -Force -Path (Join-Path $sandbox '.tmp') | Out-Null
    $p = Join-Path $sandbox '.tmp/top.md'
    [System.IO.File]::WriteAllText($p, 'v1', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', '.tmp/top.md')
    $null = Invoke-Git @('commit', '-q', '-m', 'track a top-level .tmp file')
    try {
        # 干净树上先证明能命中：否则下面的「不得命中」证明不了任何事
        $r1 = Run @('-Action', 'run', '-Name', 'tmpdir-toplevel-modified', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
        $r2 = Run @('-Action', 'run', '-Name', 'tmpdir-toplevel-modified', '-Command', 'cmd /c exit 0')
        Assert-Equal 'cache-hit' ($r2.text | ConvertFrom-Json).state 'a clean tree does cache (baseline)'
        # 已跟踪文件被改 => porcelain " M .tmp/top.md"
        [System.IO.File]::WriteAllText($p, 'v2', (New-Object System.Text.UTF8Encoding($false)))
        $r3 = Run @('-Action', 'run', '-Name', 'tmpdir-toplevel-modified', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r3.text | ConvertFrom-Json).state 'a modified TRACKED top-level .tmp/*.md is a real change and must NOT reuse the cache'
        $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
        Assert-Equal $true $show.dirty 'show must report dirty for a modified tracked top-level .tmp file'
    }
    finally {
        $null = Invoke-Git @('reset', '-q', '--hard', 'HEAD')
        $null = Invoke-Git @('rm', '-q', '-f', '.tmp/top.md')
        $null = Invoke-Git @('commit', '-q', '-m', 'drop the tracked top-level .tmp file')
        Remove-Item -LiteralPath (Join-Path $sandbox '.tmp') -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# #724 R1：`.tmp/` 这一族是「深度 × 扩展名」的 2×2 矩阵，PR #723 之后只钉住两格 ——
# `.tmp/top.md`（#705：顶层 + `.md`）与 `.tmp/sub/tracked.json`（#701：嵌套 + `.json`）。
# 缺的两格是「嵌套 + `.md`」与「顶层 + `.json`」：把放行逼成只对其中一格生效时
# （例如 ` M` 只对 `^\.tmp/[^/]+/[^/]+\.md$` 放行），既有两条用例的 fixture 都不匹配
# 该路径 ⇒ 两条仍判脏 ⇒ **全套件仍绿**，而那一格的 ` M` 已经被当成噪声
# ⇒ 缓存拿上一次 commit 的结论放行一个正在被改的文件。
# 两格各一条用例（不塞进同一条循环里：一条红不该把另一格盖住 —— 变异证明时
# 必须同时看到「该红的红了」与「不该红的还绿着」）。
function Assert-TrackedTmpFileIsDirty([string]$rel, [string]$name) {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $p = Join-Path $sandbox $rel
    New-Item -ItemType Directory -Force -Path (Split-Path -Path $p -Parent) | Out-Null
    [System.IO.File]::WriteAllText($p, 'v1', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', $rel)
    $null = Invoke-Git @('commit', '-q', '-m', ('track ' + $rel))
    try {
        # 干净树上先证明能命中：否则下面的「不得命中」证明不了任何事
        $r1 = Run @('-Action', 'run', '-Name', $name, '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state ($rel + ': first run executes')
        $r2 = Run @('-Action', 'run', '-Name', $name, '-Command', 'cmd /c exit 0')
        Assert-Equal 'cache-hit' ($r2.text | ConvertFrom-Json).state ($rel + ': a clean tree does cache (baseline)')
        # 已跟踪文件被改 => porcelain " M <那个路径>"
        [System.IO.File]::WriteAllText($p, 'v2', (New-Object System.Text.UTF8Encoding($false)))
        $r3 = Run @('-Action', 'run', '-Name', $name, '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r3.text | ConvertFrom-Json).state ($rel + ': a modified TRACKED file is a real change and must NOT reuse the cache')
        $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
        Assert-Equal $true $show.dirty ($rel + ': show must report dirty')
    }
    finally {
        $null = Invoke-Git @('reset', '-q', '--hard', 'HEAD')
        $null = Invoke-Git @('rm', '-q', '-f', $rel)
        $null = Invoke-Git @('commit', '-q', '-m', ('drop ' + $rel))
        Remove-Item -LiteralPath (Join-Path $sandbox '.tmp') -Recurse -Force -ErrorAction SilentlyContinue
    }
}
Test-That 'a modified TRACKED nested .tmp/sub/*.md file makes the tree dirty (#724 R1)' {
    Assert-TrackedTmpFileIsDirty '.tmp/sub/nested.md' 'tmpgrid-nested-md'
}
Test-That 'a modified TRACKED top-level .tmp/*.json file makes the tree dirty (#724 R1)' {
    Assert-TrackedTmpFileIsDirty '.tmp/top.json' 'tmpgrid-toplevel-json'
}
# #685 R2：`artifacts/` 这一族还差 `AM`（暂存新增后编辑）与 `RM`（暂存改名后编辑）。
# `artifacts/` 是本脚本自己的缓存目录，正常只会以 `??` 出现 ⇒ 放行；
# 但一旦被 `git add -f` 暂存过，状态码就变成 `A `/`AM`/`R `/`RM` ⇒ 是真实改动，必须算脏。
Test-That 'a STAGED add followed by a working-tree edit (AM) of an artifacts/ file makes the tree dirty (#685 R2)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $artDir = Join-Path $sandbox 'artifacts'
    New-Item -ItemType Directory -Force -Path $artDir | Out-Null
    $am = Join-Path $artDir 'am-output.txt'
    [System.IO.File]::WriteAllText($am, 'staged artifact', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', 'artifacts/am-output.txt')
    try {
        # 暂存之后又改工作树 => porcelain "AM artifacts/am-output.txt"
        [System.IO.File]::WriteAllText($am, 'staged artifact then edited', (New-Object System.Text.UTF8Encoding($false)))
        $r1 = Run @('-Action', 'run', '-Name', 'artifacts-am', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
        $r2 = Run @('-Action', 'run', '-Name', 'artifacts-am', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a staged-then-edited (AM) file under artifacts/ is a real change and must NOT reuse the cache'
        $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
        Assert-Equal $true $show.dirty 'show must report dirty for an AM file under artifacts/'
    }
    finally {
        $null = Invoke-Git @('reset', '-q', 'HEAD', '--', 'artifacts/am-output.txt')
        Remove-Item -LiteralPath $am -Force -ErrorAction SilentlyContinue
    }
}
Test-That 'a STAGED rename followed by a working-tree edit (RM) of an artifacts/ file makes the tree dirty (#685 R2)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $artDir = Join-Path $sandbox 'artifacts'
    New-Item -ItemType Directory -Force -Path $artDir | Out-Null
    $orig = Join-Path $artDir 'rm-orig.txt'
    [System.IO.File]::WriteAllText($orig, 'rename-me', (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Git @('add', '-f', 'artifacts/rm-orig.txt')
    $null = Invoke-Git @('commit', '-q', '-m', 'add an artifacts file to be renamed')
    try {
        $null = Invoke-Git @('mv', 'artifacts/rm-orig.txt', 'artifacts/rm-new.txt')
        # 改名之后又改新名字的内容 => porcelain "RM artifacts/rm-orig.txt -> artifacts/rm-new.txt"
        [System.IO.File]::WriteAllText((Join-Path $artDir 'rm-new.txt'), 'renamed then edited', (New-Object System.Text.UTF8Encoding($false)))
        $r1 = Run @('-Action', 'run', '-Name', 'artifacts-rm', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r1.text | ConvertFrom-Json).state 'first run executes'
        $r2 = Run @('-Action', 'run', '-Name', 'artifacts-rm', '-Command', 'cmd /c exit 0')
        Assert-Equal 'ran' ($r2.text | ConvertFrom-Json).state 'a staged-rename-then-edited (RM) file under artifacts/ is a real change and must NOT reuse the cache'
        $show = (Run @('-Action', 'show')).text | ConvertFrom-Json
        Assert-Equal $true $show.dirty 'show must report dirty for an RM file under artifacts/'
    }
    finally {
        $null = Invoke-Git @('reset', '-q', '--hard', 'HEAD')
        $null = Invoke-Git @('rm', '-q', '-f', 'artifacts/rm-orig.txt')
        $null = Invoke-Git @('commit', '-q', '-m', 'drop the renamed artifacts file')
    }
}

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

# #653 R1：`clear` 支持 `-Sha`（只清指定 sha 的条目），但套件里 `clear` 只被测过一次 ——
# 那次**不带 `-Sha`**，断言的是「全清空后 total=0」。
# 若把 `clear` 改成忽略 `-Sha`（永远全清），套件仍然全绿。用户可见后果：
# 本来只想清某个 commit 的过期条目，结果把当前 commit 的有效缓存也清了 ——
# 失效方向是「多跑几次门禁」，不致命，但会让人怀疑缓存坏了从而绕过它。
Test-That 'clear -Sha removes only the entries of that sha (#653 R1)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $pinnedSha = '0123456789abcdef0123456789abcdef01234567'
    $name = 'clearsha'
    $otherName = 'clearsha-other'

    # 同一个 Name 下落两条条目：钉住的那条 + HEAD 那条
    $null = Run @('-Action', 'run', '-Name', $name, '-Command', 'cmd /c exit 0', '-Sha', $pinnedSha)
    $null = Run @('-Action', 'run', '-Name', $name, '-Command', 'cmd /c exit 0')
    # 另一个 Name 下落一条（HEAD）
    $null = Run @('-Action', 'run', '-Name', $otherName, '-Command', 'cmd /c exit 0')

    $cleared = (Run @('-Action', 'clear', '-Sha', $pinnedSha)).text | ConvertFrom-Json
    Assert-Equal 1 $cleared.removed 'clear -Sha must remove exactly the one entry of that sha'

    # HEAD 那条还在：再跑一次必须 cache-hit（而不是 ran）
    $again = (Run @('-Action', 'run', '-Name', $name, '-Command', 'cmd /c exit 0')).text | ConvertFrom-Json
    Assert-Equal 'cache-hit' $again.state 'clear -Sha must NOT drop the HEAD entry of the same name'
    # 另一个 Name 的条目也还在
    $other = (Run @('-Action', 'run', '-Name', $otherName, '-Command', 'cmd /c exit 0')).text | ConvertFrom-Json
    Assert-Equal 'cache-hit' $other.state 'clear -Sha must NOT drop entries of other names'
    # 被清的那条确实没了：再跑一次必须 ran（条目已被清掉，要重跑）
    $pinnedAgain = (Run @('-Action', 'run', '-Name', $name, '-Command', 'cmd /c exit 0', '-Sha', $pinnedSha)).text | ConvertFrom-Json
    Assert-Equal 'ran' $pinnedAgain.state 'the cleared entry must be gone (re-running must execute again)'
}

# #724 R2：`clear -Sha` 的三个边界形状。R1 只钉住「同名两条 + 另一 Name」这一格，
# 范围外没钉的是下面三种 —— 共同风险是「clear 退化成先全清再报数」而无人发现：
#   ① `-Sha all` —— 与不带 `-Sha` 等价（全清）。脚本里这是个**没写进文档的别名**，
#      改掉不会被任何用例发现；
#   ② `-Sha <不存在的 sha>`（8+ 位）—— 必须 removed=0，且一条都不许少；
#   ③ `-Sha <短于 8 位>` —— 实现用 `Substring(0, Min(8, len))` 作通配，
#      短 sha 永远匹配不到任何条目 ⇒ **静默** removed=0。
#      账本 2026-12-07 15:25 实测：`-Sha e7b5ebb` 报 cleared 却一条没清，白跑一次。
#      这里把「短 sha 静默不生效」钉成**明确约定**；若以后改成「<8 位直接 exit 2」，
#      这条用例必须跟着断言退出码 —— 不许让它在两种行为下都绿。
# 全部用**相对**计数（前一条用例会在缓存里留条目），避免把套件执行顺序锁死。
Test-That 'clear -Sha pins the all / absent / short-sha edge shapes (#724 R2)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $pre = ((Run @('-Action', 'show')).text | ConvertFrom-Json).total
    $names = @('edgeshape-a', 'edgeshape-b', 'edgeshape-c')
    foreach ($n in $names) { $null = Run @('-Action', 'run', '-Name', $n, '-Command', 'cmd /c exit 0') }
    $seeded = ((Run @('-Action', 'show')).text | ConvertFrom-Json).total
    Assert-Equal ($pre + 3) $seeded 'three fresh entries were seeded'

    # ② 不存在的（8+ 位）sha：removed=0，既有条目一条不少，且仍然读得出来
    $absent = (Run @('-Action', 'clear', '-Sha', 'ffffffffffffffffffffffffffffffffffffffff')).text | ConvertFrom-Json
    Assert-Equal 0 $absent.removed 'clear -Sha <absent sha> removes nothing'
    Assert-Equal $seeded ((Run @('-Action', 'show')).text | ConvertFrom-Json).total 'clear -Sha <absent sha> must NOT touch existing entries'
    $hit = (Run @('-Action', 'run', '-Name', 'edgeshape-a', '-Command', 'cmd /c exit 0')).text | ConvertFrom-Json
    Assert-Equal 'cache-hit' $hit.state 'an absent-sha clear leaves the entries readable (still cache-hit)'

    # ③ 短于 8 位：静默不生效（当前口径），一条都不许少
    $short = (Run @('-Action', 'clear', '-Sha', '60085d4')).text | ConvertFrom-Json
    Assert-Equal 0 $short.removed 'a sub-8-char -Sha silently matches nothing (documented trap, #724 R2)'
    Assert-Equal $seeded ((Run @('-Action', 'show')).text | ConvertFrom-Json).total 'a short -Sha clears nothing'

    # ① `-Sha all`：全清（与不带 -Sha 等价的别名）
    $all = (Run @('-Action', 'clear', '-Sha', 'all')).text | ConvertFrom-Json
    Assert-Equal $seeded $all.removed 'clear -Sha all clears every entry (alias for no -Sha)'
    Assert-Equal 0 ((Run @('-Action', 'show')).text | ConvertFrom-Json).total 'cache is empty after clear -Sha all'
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
    $entry = @(Get-ChildItem $cacheDir -Filter 'clash*__*.json' -EA SilentlyContinue) | Select-Object -First 1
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
Write-Host 'key collisions (blocking bug found by verification 2026-12-07)'
# 验证者抓到的阻塞级 bug：键做「把非法字符替换成 -」的有损归一化，于是
#   `mt-target-v1.2` 与 `mt-target-v1-2` 落到同一个 key —— 一个卷上的失败
#   被另一个卷当成功复用。检查名同理（`a:b` 与 `a-b`）。
# 现在 key 用 SHA256 哈希，不做有损折叠。下面三条钉住「只差一个被归一化的字符」的维度。
Test-That 'volumes differing only in a normalised character do NOT share a cache entry' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $r1 = Run @('-Action', 'run', '-Name', 'ctest-x', '-Volume', 'mt-target-v1.2', '-Command', 'cmd /c exit 0')
    Assert-Equal 0 $r1.code 'volume with dot passes'
    $r2 = Run @('-Action', 'run', '-Name', 'ctest-x', '-Volume', 'mt-target-v1-2', '-Command', 'cmd /c exit 7')
    Assert-Equal 7 $r2.code 'a DIFFERENT volume must actually run (was: reused the other volume''s success)'
    $j2 = $r2.text | ConvertFrom-Json
    Assert-Equal 'ran' $j2.state 'must not be a cache hit across volumes that only differ by a normalised char'
}
Test-That 'names differing only in a normalised character do NOT share a cache entry' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $r1 = Run @('-Action', 'run', '-Name', 'a:b', '-Command', 'cmd /c exit 0')
    Assert-Equal 0 $r1.code 'name with colon passes'
    $r2 = Run @('-Action', 'run', '-Name', 'a-b', '-Command', 'cmd /c exit 7')
    Assert-Equal 7 $r2.code 'a different name must actually run'
    $j2 = $r2.text | ConvertFrom-Json
    Assert-Equal 'ran' $j2.state 'name collision must not be trusted'
}

Write-Host ''
Write-Host 'command dialect (blocking bug found by verification 2026-12-07)'
# 验证者抓到的第二个阻塞：命令走 `cmd /c`，而文档写的是 PowerShell 的 `cd web; npm run lint`。
# 分号在 cmd 里不是分隔符 → 报错 exit 1 → **这个假红被写入缓存**，同 sha 永远复用。
# 现在命令交给 PowerShell 执行，与文档一致。
Test-That 'PowerShell-style multi-statement command runs (cd web; ... must not fake-fail)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $r = Run @('-Action', 'run', '-Name', 'psdialect', '-Command', '$null = 1; exit 0')
    Assert-Equal 0 $r.code 'semicolon must be a valid statement separator (was: cmd /c could not parse it)'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'ran' $j.state 'it really ran'
}
Test-That 'Set-Location works inside the command (documents use `cd web`)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $r = Run @('-Action', 'run', '-Name', 'cdtest', '-Command', 'Set-Location ..; exit 0')
    Assert-Equal 0 $r.code 'relative navigation inside the command must work'
}

Write-Host ''
Write-Host 'a null exit must not be treated as success'
Test-That 'entry with null exit is NOT trusted as a pass' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $r0 = Run @('-Action', 'run', '-Name', 'nullexit', '-Command', 'cmd /c exit 0')
    Assert-Equal 0 $r0.code 'baseline'
    $cacheDir = Join-Path $sandbox 'artifacts\gate-cache'
    $entry = @(Get-ChildItem $cacheDir -Filter 'nullexit*__*.json' -EA SilentlyContinue) | Select-Object -First 1
    if (-not $entry) { throw 'nullexit entry not found' }
    $obj = [System.IO.File]::ReadAllText($entry.FullName, [Text.Encoding]::UTF8) | ConvertFrom-Json
    $obj.exit = $null
    [System.IO.File]::WriteAllText($entry.FullName, ($obj | ConvertTo-Json -Compress -Depth 5), (New-Object System.Text.UTF8Encoding($false)))
    $r1 = Run @('-Action', 'run', '-Name', 'nullexit', '-Command', 'cmd /c exit 5')
    Assert-Equal 5 $r1.code 'a null-exit entry must be re-run, not reported as pass'
    $j1 = $r1.text | ConvertFrom-Json
    Assert-Equal 'ran' $j1.state 'null exit means unusable entry'
}

Write-Host ''
Write-Host 'a command that does not exist must FAIL (never a fake pass)'
# 最坏的一种骗人（2026-12-07 实测发现）：PowerShell 里「命令不存在 / 语法错」是
# **语句级错误**，它**不设置** `$LASTEXITCODE`，于是 `exit $LASTEXITCODE` 会带出旧值（0）。
# 结果：任何写错的命令假通过、并被写进缓存 —— 未验证的代码会进主线。
# 下面两条钉住「语句级错误也必须非 0」。
Test-That 'a nonexistent command exits non-zero (was: silently 0)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $r = Run @('-Action', 'run', '-Name', 'bogus', '-Command', 'this-command-does-not-exist-xyz')
    Assert-Equal 1 $r.code 'a missing command must be a failure'
    # Write-Host 的输出在 stdout 里；用正则取 exit 字段更稳，不依赖整段是纯 JSON
    $m = [regex]::Match($r.text, '"exit":(-?\d+)')
    Assert-Equal $true $m.Success 'a JSON result line must be present'
    Assert-Equal 1 ([int]$m.Groups[1].Value) 'the reported exit must be non-zero'
}
Test-That 'a real shell command that is missing also fails (sh is absent on this host)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $r = Run @('-Action', 'run', '-Name', 'bogus2', '-Command', 'sh scripts/gate.sh')
    Assert-Equal 1 $r.code 'missing native binary must not be a fake pass'
}
Test-That 'a genuine success still exits 0' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $r = Run @('-Action', 'run', '-Name', 'realok', '-Command', 'Write-Output ok')
    Assert-Equal 0 $r.code 'a working command must pass'
}

function Test-SyntaxCase([string]$label, [string]$cmd) {
    # 不要在这里 checkout：前一个用例可能留下 dirty 状态，
    # 但语法错判定与工作树干净度无关，checkout 失败反而会中止断言
    # （2026-12-07 实测：因此 4 条语法错用例在变异下仍"全绿"）。
    # **必须换一个从未用过的 Name**：同一 name 在之前的运行里已经缓存了
    # exit=1，变异后就命中旧缓存仍返回 1 —— 用例会假绿，钉不住被删掉的判定。
    # （2026-12-07 实测：变异"去掉语法错判定"后 4 条全绿，就是这个原因。）
    $uniq = $label + '-' + [guid]::NewGuid().ToString('N').Substring(0, 6)
    $cf = Join-Path $sandbox ("cmd-$uniq.ps1")
    [System.IO.File]::WriteAllText($cf, $cmd, (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'run', '-Name', $uniq, '-CommandFile', $cf)
    Assert-Equal 1 $r.code ("syntax error must be fatal: " + $cmd)
}
Test-That 'unclosed double quote is a syntax error' {
    Test-SyntaxCase 'syn-dq' 'Write-Output "unterminated'
}
Test-That 'unclosed single quote is a syntax error' {
    Test-SyntaxCase 'syn-sq' "Write-Output 'unterm"
}
Test-That 'unbalanced brace is a syntax error' {
    Test-SyntaxCase 'syn-paren' 'if ( { x'
}
Test-That 'bash-style && is a syntax error in PS 5.1' {
    Test-SyntaxCase 'syn-and' 'npm run lint && npm test'
}
Test-That 'CommandFile preserves quotes (the reason the above can work at all)' {
    Invoke-Git @('checkout', '--', 'a.txt')
    $cf = Join-Path $sandbox 'cmd-quote-preserve.ps1'
    [System.IO.File]::WriteAllText($cf, "Write-Output 'has space and quotes'", (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'run', '-Name', 'qpreserve', '-CommandFile', $cf)
    Assert-Equal 0 $r.code 'a quoted string passed via file runs fine'
}
Write-Host ''
Write-Host 'runtime errors must be fatal (2026-12-07 round-3 finding)'
# 第 3 轮验证抓到整类漏网：原先只拦 ParseException / CommandNotFound，
# 而 PowerShell 的**运行时**错误不影响 `$LASTEXITCODE`，于是被判 exit 0 并**写入缓存**。
# 实测这些都会假绿：throw / Get-Content 缺文件 / Get-Item 缺路径 / [int]::Parse('abc')。
# 规则已改成「除了 NativeCommandError（docker/cargo 的正常 stderr），任何错误都算失败」。
function Test-RuntimeFatal([string]$label, [string]$cmd) {
    $uniq = $label + '-' + [guid]::NewGuid().ToString('N').Substring(0, 6)
    $cf = Join-Path $sandbox ("rt-$uniq.ps1")
    [System.IO.File]::WriteAllText($cf, $cmd, (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'run', '-Name', $uniq, '-CommandFile', $cf)
    Assert-Equal 1 $r.code ("runtime error must be fatal: " + $cmd)
}
Test-That 'throw is fatal (was silently 0)' {
    Test-RuntimeFatal 'rt-throw' "throw 'boom'"
}
Test-That 'Get-Content on a missing file is fatal' {
    Test-RuntimeFatal 'rt-gc' 'Get-Content C:\no-such-file-4869.txt'
}
Test-That 'Get-Item on a missing path is fatal' {
    Test-RuntimeFatal 'rt-gi' 'Get-Item C:\no-such-dir-4869'
}
Test-That 'a failed type conversion is fatal' {
    Test-RuntimeFatal 'rt-int' "[int]::Parse('abc')"
}
Test-That 'a missing process name is fatal' {
    Test-RuntimeFatal 'rt-gp' 'Get-Process -Name no-such-proc-4869'
}
# 反面：docker/cargo 把正常进度写 stderr，绝不能判失败（否则是假红，会让人绕过缓存）
Test-That 'stderr progress with exit 0 is NOT fatal (docker/cargo shape)' {
    $uniq = 'rt-stderr-' + [guid]::NewGuid().ToString('N').Substring(0, 6)
    $cf = Join-Path $sandbox "rt-$uniq.ps1"
    [System.IO.File]::WriteAllText($cf, 'cmd /c "echo progress 1>&2 & exit 0"', (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'run', '-Name', $uniq, '-CommandFile', $cf)
    Assert-Equal 0 $r.code 'normal stderr output must not be treated as failure'
}
Write-Host ''
Write-Host 'no forged exemption (2026-12-07 round-4 finding)'
# 第 4 轮验证抓到：判定靠 `$fid -match 'NativeCommandError'` 豁免，
# 而 `-ErrorId` 是**调用方可控的字符串** —— `Write-Error -ErrorId NativeCommandError`
# 能伪造豁免，把真错误放过去并写入缓存。
# 现在改用 `$ErrorActionPreference='Stop'`：cmdlet 错误一律终止，
# **不存在任何基于错误文本的豁免**，伪造无从下手。
function Test-Forge([string]$label, [string]$cmd) {
    $uniq = $label + '-' + [guid]::NewGuid().ToString('N').Substring(0, 6)
    $cf = Join-Path $sandbox ("fg-$uniq.ps1")
    [System.IO.File]::WriteAllText($cf, $cmd, (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'run', '-Name', $uniq, '-CommandFile', $cf)
    Assert-Equal 1 $r.code ('forged exemption must not work: ' + $cmd)
}
Test-That 'Write-Error -ErrorId NativeCommandError cannot forge the exemption' {
    Test-Forge 'fg-native' "Write-Error -ErrorId NativeCommandError 'x'"
}
Test-That 'an error after a successful statement still fails (early exit cannot bypass)' {
    Test-Forge 'fg-after' "cmd /c exit 0`nGet-Content C:\no-such-file-4869.txt"
}
Test-That 'plain Write-Error still fails (default error id)' {
    Test-Forge 'fg-plain' "Write-Error 'boom'"
}
Write-Host ''
Write-Host '-Sha 对 run 也生效'
# 验证会话（PR 前，2026-12-07）的残余：-Sha 早先只有 show 认它，run 静默忽略 ——
# 于是「按某个 sha 复核」跑出来的结果被记到 HEAD 名下，缓存键与真实被测 commit
# 不是同一个；这正是缓存最危险的失效方式（复用了别的 commit 的结论）。
Test-That '-Sha is honoured on run, not only on show' {
    Invoke-Git @('checkout', '--', 'a.txt')
    # 本用例跑在套件末尾，而前面的用例会在沙箱里留下未跟踪的 `cmd-*.ps1` 等临时文件
    # —— 那些文件让工作树变脏，脏树按设计不写缓存，于是本用例永远拿不到 cache-hit。
    # 清掉未跟踪文件（保留 artifacts/，那是缓存目录）再测。
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $other = 'deadbeefdeadbeefdeadbeefdeadbeefdeadbeef'
    $r1 = Run @('-Action', 'run', '-Name', 'pinned', '-Command', 'cmd /c exit 0', '-Sha', $other)
    $j1 = $r1.text | ConvertFrom-Json
    Assert-Equal 'ran' $j1.state 'first run with an explicit sha executes'
    Assert-Equal $other.Substring(0, 8) $j1.sha 'the reported sha must be the requested one, not HEAD'
    $r2 = Run @('-Action', 'run', '-Name', 'pinned', '-Command', 'cmd /c exit 0', '-Sha', $other)
    $j2 = $r2.text | ConvertFrom-Json
    Assert-Equal 'cache-hit' $j2.state 'the same explicit sha must hit its own entry'
}

Write-Host ''
Write-Host 'show -Sha 与 HEAD 条目互不串用'
# 残余单 #635（PR #634 验证判决）的存活反例 CE1：把 `Get-HeadInfo` 改成「只有 run 认 -Sha」
# 之后套件仍全绿 —— `show` 完全没有用例。下面两条分别钉住：
#   1) `show -Sha <非 HEAD>` 报的是**被请求的那个 sha**，不是 HEAD；
#   2) 同一 Name 下「钉住的 sha」与「HEAD」是两条独立条目，互不命中。
# 第 2 条挡住最危险的一种实现漂移：**缓存键退回用 HEAD，但结果里的 sha 字段仍报 -Sha**
# （看起来对了，实际复用的是别的 commit 的结论）。
Test-That 'show -Sha reports the requested sha, not HEAD' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $other = 'feedfacefeedfacefeedfacefeedfacefeedface'
    $null = Run @('-Action', 'run', '-Name', 'showpinned', '-Command', 'cmd /c exit 0', '-Sha', $other)
    $headSha8 = (& git -C $sandbox rev-parse HEAD).Trim().Substring(0, 8)

    $s = (Run @('-Action', 'show', '-Sha', $other)).text | ConvertFrom-Json
    Assert-Equal $other.Substring(0, 8) $s.head 'show must report the -Sha it was given, not the repository HEAD'
    # 反向断言：若实现退回「忽略 show 的 -Sha」，head 会等于真 HEAD 的前 8 位
    Assert-Equal $true ($s.head -ne $headSha8) 'the reported head must differ from the real HEAD (catches: show ignores -Sha)'
    Assert-Equal 1 @($s.hits).Count 'exactly one entry is pinned to the requested sha'
    Assert-Equal $other ($s.hits[0].sha) 'the hit must be the pinned entry'
}

Test-That 'a pinned entry and the HEAD entry coexist and never hit each other' {
    Invoke-Git @('checkout', '--', 'a.txt')
    Invoke-Git @('clean', '-fd', '-e', 'artifacts')
    $pinned = 'cafebabecafebabecafebabecafebabecafebabe'
    $name = 'sha-mix'

    # 1) 先按 -Sha 跑一次（钉住条目）
    $p1 = (Run @('-Action', 'run', '-Name', $name, '-Command', 'cmd /c exit 0', '-Sha', $pinned)).text | ConvertFrom-Json
    Assert-Equal 'ran' $p1.state 'pinned first run executes'
    # 2) 再按 HEAD 跑一次（HEAD 条目）—— 必须真跑，不能复用钉住的那条
    $h1 = (Run @('-Action', 'run', '-Name', $name, '-Command', 'cmd /c exit 0')).text | ConvertFrom-Json
    Assert-Equal 'ran' $h1.state 'the HEAD run must NOT reuse the pinned entry (key must not fall back to HEAD)'
    # 3) 两条各自命中自己的条目
    $p2 = (Run @('-Action', 'run', '-Name', $name, '-Command', 'cmd /c exit 0', '-Sha', $pinned)).text | ConvertFrom-Json
    Assert-Equal 'cache-hit' $p2.state 'the pinned entry must be reusable'
    Assert-Equal $pinned.Substring(0, 8) $p2.sha 'and it must still report the pinned sha'
    $h2 = (Run @('-Action', 'run', '-Name', $name, '-Command', 'cmd /c exit 0')).text | ConvertFrom-Json
    Assert-Equal 'cache-hit' $h2.state 'the HEAD entry must also be reusable'
    # 4) 两条条目共存：同一 Name 下应有 2 条不同 sha 的记录
    # #653 R2：原来这里断言「磁盘上有 2 个 <name>*__*.json 文件」，
    # 那把行为断言绑死在缓存**文件名的布局**上（<nameTag>-<nameHash>__<sha8>__<cleanTag>__…）——
    # 将来把整键哈希成一段、或改分隔符，行为完全没变而这条会红，属 change detector。
    # 改成用 `show` 表达同一条行为：两个 sha 的条目各自都能被 show 按 name 查到。
    $s = (Run @('-Action', 'show')).text | ConvertFrom-Json
    Assert-Equal 1 (@($s.hits | Where-Object { $_.name -eq $name }).Count) 'show(hits) reports the HEAD entry for this name'
    $sPinned = (Run @('-Action', 'show', '-Sha', $pinned)).text | ConvertFrom-Json
    Assert-Equal 1 (@($sPinned.hits | Where-Object { $_.name -eq $name }).Count) 'show -Sha reports the pinned entry under the same name (both entries coexist)'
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

Write-Host ''
Write-Host 'syntax error must be fatal (2026-12-07 round-4 finding)'
# 第 3 轮验证抓到：`npm run lint && npm test`（`&&` 在 PS 5.1 不是合法分隔符）
# 被判 exit 0 并**写入缓存** -> 整个 sha 复用假绿。
# 第 4 轮又发现：用 here-string 传命令会把未闭合引号"吃掉"，同样假绿。
# 现在命令写进独立文件、由 [scriptblock]::Create() 显式解析，下面逐类钉住。
# 走 -CommandFile 而不是 -Command：
# 命令行参数传递时 PowerShell 会先解析引号，`Write-Output "unterminated` 里的
# 引号在这一层就被吃掉、变成合法命令 —— 语法错根本传不进去，用例会假绿
# （2026-12-07 实测：-Command 传 exit 0，-CommandFile 传 exit 1）。
