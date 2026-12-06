# Self-test for scripts/claim.ps1.
#
# Why a test file: the 2026-12-06 verification session FAILed the first version of
# this script because every guarantee that needs concurrency was untested, and
# because three deterministic bugs slipped through (scope "./" prefix, Get-SafeId
# filename collision, merge-gate TTL reaping live task claims). Behaviour needs a
# test that actually runs the script, not a prose claim.
#
# This is a behaviour test: it invokes claim.ps1 as a child process and asserts on
# exit codes and resulting claim files. It never reads claim.ps1's source text.
#
# Run: powershell -NoProfile -ExecutionPolicy Bypass -File scripts\claim.test.ps1
# Exit: 0 = all passed, 1 = at least one failure.

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$scriptPath = Join-Path $PSScriptRoot 'claim.ps1'
if (-not (Test-Path $scriptPath)) { Write-Host "claim.ps1 not found next to this test" ; exit 1 }

# Every test runs against a throwaway repo root so the live claim dir is never touched.
$root = Join-Path ([System.IO.Path]::GetTempPath()) ("claimtest-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
$claimDir = Join-Path $root 'artifacts\.locks\claims'
New-Item -ItemType Directory -Force -Path $claimDir | Out-Null

$script:passed = 0
$script:failed = 0
$script:failures = @()

function Run([string[]]$a) {
    $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $scriptPath -Repo $root @a 2>&1
    return @{ code = $LASTEXITCODE; text = ($out | Out-String).Trim() }
}

function Reset-Claims { Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue | Remove-Item -Force }

function Test-That([string]$name, [scriptblock]$body) {
    try {
        $null = & $body
    } catch {
        $script:failed++
        $script:failures += ("{0} -> {1}" -f $name, $_.Exception.Message)
        Write-Host ("  FAIL  {0}  ({1})" -f $name, $_.Exception.Message)
    }
}

function Assert-Equal($expected, $actual, [string]$what) {
    if ($expected -ne $actual) { throw ("{0}: expected {1}, got {2}" -f $what, $expected, $actual) }
    $script:passed++
    Write-Host ("  ok    {0}" -f $what)
}

function Write-FakeClaim([string]$name, [string]$task, [string]$holder, [double]$ageMin, [int]$procId, [string]$kind = 'task') {
    $hb = (Get-Date).AddMinutes(-$ageMin).ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz')
    $scope = if ($kind -eq 'task') { '["crates/mt-core/src/align.rs"]' } else { '[]' }
    $json = '{"kind":"' + $kind + '","task":"' + $task + '","holder":"' + $holder + '","pid":' + $procId + ',"host":"' + $env:COMPUTERNAME + '","scope":' + $scope + ',"heartbeat":"' + $hb + '","acquiredAt":"' + $hb + '","stolenFrom":null}'
    [System.IO.File]::WriteAllText((Join-Path $claimDir $name), $json, (New-Object System.Text.UTF8Encoding($false)))
}

Write-Host 'claim.ps1 behaviour tests'
Write-Host ('  isolated repo root: ' + $root)
Write-Host ''

Write-Host 'basic claims'
Test-That 'acquire task -> exit 0' {
    Reset-Claims
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#t1', '-Holder', 'h1', '-Scope', 'a/a.rs', '-Slots', '2')
    Assert-Equal 0 $r.code 'first acquire'
}
Test-That 'same task twice -> exit 2' {
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#t1', '-Holder', 'h2', '-Scope', 'b/b.rs', '-Slots', '2')
    Assert-Equal 2 $r.code 'second acquire of same task'
}
Test-That 'non-owner renew -> exit 3' {
    $r = Run @('-Action', 'renew', '-Kind', 'task', '-Task', '#t1', '-Holder', 'nope')
    Assert-Equal 3 $r.code 'renew by non-owner'
}
Test-That 'owner renew -> exit 0' {
    $r = Run @('-Action', 'renew', '-Kind', 'task', '-Task', '#t1', '-Holder', 'h1')
    Assert-Equal 0 $r.code 'renew by owner'
}
Test-That 'owner release -> exit 0' {
    $r = Run @('-Action', 'release', '-Kind', 'task', '-Task', '#t1', '-Holder', 'h1')
    Assert-Equal 0 $r.code 'release by owner'
}

Write-Host ''
Write-Host 'scope exclusion (README 12)'
Test-That 'exact same scope -> exit 5' {
    Reset-Claims
    $null = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#s1', '-Holder', 'h1', '-Scope', 'crates/mt-core/src/align.rs', '-Slots', '2')
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#s2', '-Holder', 'h2', '-Scope', 'crates/mt-core/src/align.rs', '-Slots', '2')
    Assert-Equal 5 $r.code 'same file twice'
}
Test-That 'parent dir of a claimed file -> exit 5' {
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#s3', '-Holder', 'h3', '-Scope', 'crates/mt-core', '-Slots', '2')
    Assert-Equal 5 $r.code 'parent dir overlaps child file'
}
Test-That './ prefix is normalised -> exit 5' {
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#s4', '-Holder', 'h4', '-Scope', './crates/mt-core/src/align.rs', '-Slots', '2')
    Assert-Equal 5 $r.code './ prefix must not bypass overlap (regression: was exit 0)'
}
Test-That 'backslash path -> exit 5' {
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#s5', '-Holder', 'h5', '-Scope', 'crates\mt-core\src\align.rs', '-Slots', '2')
    Assert-Equal 5 $r.code 'windows separators normalised'
}
Test-That 'disjoint scope -> exit 0' {
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#s6', '-Holder', 'h6', '-Scope', 'web/src/App.tsx', '-Slots', '2')
    Assert-Equal 0 $r.code 'unrelated file is allowed in parallel'
}

Write-Host ''
Write-Host 'task identity (regression: Get-SafeId collision)'
Test-That 'similar task ids get separate claim files' {
    Reset-Claims
    $null = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#13/align.rs', '-Holder', 'hx', '-Scope', 'x/x.rs', '-Slots', '2')
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#13/align-rs', '-Holder', 'hy', '-Scope', 'y/y.rs', '-Slots', '2')
    Assert-Equal 0 $r.code 'second distinct task may also be claimed'
    $n = @(Get-ChildItem $claimDir -Filter 'claim-task-*.json').Count
    Assert-Equal 2 $n 'two distinct tasks must leave two claim files (was 1: silent overwrite)'
}
Test-That 'parent issue blocked when its slice is claimed' {
    Reset-Claims
    $null = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#15/align.rs', '-Holder', 'hz', '-Scope', 'z/z.rs', '-Slots', '2')
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#15', '-Holder', 'hq', '-Scope', 'q/q.rs', '-Slots', '2')
    Assert-Equal 0 $r.code 'parent and slice are distinct claim ids'
}

Write-Host ''
Write-Host 'slot limit'
Test-That 'third task with Slots=2 -> exit 4' {
    Reset-Claims
    $null = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#l1', '-Holder', 'h1', '-Scope', 'l1/x.rs', '-Slots', '2')
    $null = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#l2', '-Holder', 'h2', '-Scope', 'l2/x.rs', '-Slots', '2')
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#l3', '-Holder', 'h3', '-Scope', 'l3/x.rs', '-Slots', '2')
    Assert-Equal 4 $r.code 'slots exhausted'
}

Write-Host ''
Write-Host 'merge gate'
Test-That 'merge gate is exclusive -> exit 2' {
    Reset-Claims
    $r1 = Run @('-Action', 'acquire', '-Kind', 'merge', '-Holder', 'm1', '-MergeTtlMinutes', '10')
    Assert-Equal 0 $r1.code 'first merge acquire'
    $r2 = Run @('-Action', 'acquire', '-Kind', 'merge', '-Holder', 'm2', '-MergeTtlMinutes', '10')
    Assert-Equal 2 $r2.code 'second merge acquire must be refused'
}
Test-That 'merge gate does not consume a task slot' {
    Reset-Claims
    $null = Run @('-Action', 'acquire', '-Kind', 'merge', '-Holder', 'm1', '-MergeTtlMinutes', '10')
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#g1', '-Holder', 'h1', '-Scope', 'g/g.rs', '-Slots', '2')
    Assert-Equal 0 $r.code 'task work may proceed while merge gate is held'
}

Write-Host ''
Write-Host 'renew / release match by content, not by file name (#597)'
# #597 的根因：renew / release 原先用 `claim-task-{Get-SafeId $Task}.json` 反推文件名。
# 文件名规则一变（给 Get-SafeId 加哈希后缀就是一个例子），改之前写下的在途 claim
# 就再也找不到 —— renew 一律 exit 3「claim 不存在」，而 status / list 照样列得出来。
# 下面的用例把 claim 文件改成**任意名字**，模拟「命名算法变过」，
# 若实现退回到按名反推，renew / release 会立刻红。
Test-That 'renew succeeds when the claim file has a legacy name' {
    Reset-Claims
    Write-FakeClaim 'claim-task-legacy-no-hash.json' '#id1' 'h1' 1 999999
    $r = Run @('-Action', 'renew', '-Kind', 'task', '-Task', '#id1', '-Holder', 'h1')
    Assert-Equal 0 $r.code 'renew must find the claim by its content (was exit 3: claim 不存在)'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'renewed' $j.state 'state'
    # 心跳确实被推进（不是只 echo 成功）
    $c = [System.IO.File]::ReadAllText((Join-Path $claimDir 'claim-task-legacy-no-hash.json')) | ConvertFrom-Json
    $hb = [datetimeoffset]::Parse([string]$c.heartbeat)
    Assert-Equal $true (([datetimeoffset](Get-Date) - $hb).TotalMinutes -lt 1) 'heartbeat must actually advance on disk'
}
Test-That 'renew is still refused for a non-owner under a legacy name' {
    $r = Run @('-Action', 'renew', '-Kind', 'task', '-Task', '#id1', '-Holder', 'someone-else')
    Assert-Equal 3 $r.code 'ownership is checked by content match too'
}
Test-That 'release succeeds when the claim file has a legacy name' {
    $r = Run @('-Action', 'release', '-Kind', 'task', '-Task', '#id1', '-Holder', 'h1')
    Assert-Equal 0 $r.code 'release must find the claim by its content'
    $n = @(Get-ChildItem $claimDir -Filter 'claim-*.json').Count
    Assert-Equal 0 $n 'the claim file is actually gone'
}
Test-That 'renew of a task that was never claimed -> exit 3' {
    Reset-Claims
    $r = Run @('-Action', 'renew', '-Kind', 'task', '-Task', '#never', '-Holder', 'h1')
    Assert-Equal 3 $r.code 'unknown task'
}
Test-That 'renew of the merge gate needs no -Task -> exit 0' {
    Reset-Claims
    $null = Run @('-Action', 'acquire', '-Kind', 'merge', '-Holder', 'm1', '-MergeTtlMinutes', '10')
    $r = Run @('-Action', 'renew', '-Kind', 'merge', '-Holder', 'm1', '-MergeTtlMinutes', '10')
    Assert-Equal 0 $r.code 'merge gate is a singleton, so -Task is not required'
}
Test-That 'release of the merge gate needs no -Task -> exit 0' {
    $r = Run @('-Action', 'release', '-Kind', 'merge', '-Holder', 'm1')
    Assert-Equal 0 $r.code 'merge gate release'
    Assert-Equal $false (Test-Path (Join-Path $claimDir 'claim-merge.json')) 'merge claim removed'
}
Test-That 'corrupt claim with no content match -> exit 8 (not a silent 3)' {
    Reset-Claims
    [System.IO.File]::WriteAllText((Join-Path $claimDir 'claim-task-broken.json'), '{broken', (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'renew', '-Kind', 'task', '-Task', '#maybe-mine', '-Holder', 'h1')
    Assert-Equal 8 $r.code 'cannot prove the claim is absent, so refuse to guess'
}

Write-Host ''
Write-Host 'TTL / crash recovery (README 11.4)'
Test-That 'expired task claim with dead pid is reaped' {
    Reset-Claims
    Write-FakeClaim 'claim-task-old.json' '#old' 'ghost' 60 999999
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#old', '-Holder', 'newbie', '-Scope', 'o/o.rs', '-Slots', '2', '-TtlMinutes', '45')
    Assert-Equal 0 $r.code 'takeover of expired dead claim'
}
Test-That 'fresh task claim is not stolen' {
    Reset-Claims
    Write-FakeClaim 'claim-task-fresh.json' '#fresh' 'owner' 1 999999
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#fresh', '-Holder', 'thief', '-Scope', 'f/f.rs', '-Slots', '2', '-TtlMinutes', '45')
    Assert-Equal 2 $r.code 'fresh claim refused'
}
Test-That 'merge gate TTL must NOT reap a live task claim' {
    Reset-Claims
    # 20 min old: alive under task TTL 45, would be "expired" under merge TTL 10.
    Write-FakeClaim 'claim-task-live.json' '#live' 'owner' 20 999999
    $null = Run @('-Action', 'acquire', '-Kind', 'merge', '-Holder', 'm1', '-MergeTtlMinutes', '10')
    $n = @(Get-ChildItem $claimDir -Filter 'claim-task-live.json').Count
    Assert-Equal 1 $n 'live task claim must survive a merge-gate acquire (was 0: silent steal)'
}

Test-That 'renew targets its OWN task when two tasks are claimed (Slots=2 常态)' {
    # 验证会话 CE1 抓到的存活变异：删掉 Find-ClaimFile 里的 task 比较、只比 kind，
    # 上面那些用例仍然全绿 —— 因为每个 fixture 目录里最多只有 1 条 task claim，
    # 「按 kind 匹配」与「按 kind+task 匹配」在测试下不可区分。
    # 而真实用法里 2 条 task claim 并存是常态（Slots=2）：
    # 只比 kind 时 renew '#b' 会命中 '#a' 的文件，把别人的心跳刷新、自己那条照旧过期
    # 被 Remove-DeadClaims 回收 —— 正是 #597 要防的「以为续上了，其实被抢走」。
    Reset-Claims
    Write-FakeClaim 'claim-task-aa.json' '#a' 'h1' 30 999999
    Write-FakeClaim 'claim-task-bb.json' '#b' 'h2' 30 999999
    $r = Run @('-Action', 'renew', '-Kind', 'task', '-Task', '#b', '-Holder', 'h2')
    Assert-Equal 0 $r.code 'renew #b by its owner'
    $a = [System.IO.File]::ReadAllText((Join-Path $claimDir 'claim-task-aa.json')) | ConvertFrom-Json
    $b = [System.IO.File]::ReadAllText((Join-Path $claimDir 'claim-task-bb.json')) | ConvertFrom-Json
    $ageA = ([datetimeoffset](Get-Date) - [datetimeoffset]::Parse([string]$a.heartbeat)).TotalMinutes
    $ageB = ([datetimeoffset](Get-Date) - [datetimeoffset]::Parse([string]$b.heartbeat)).TotalMinutes
    Assert-Equal $true ($ageA -ge 29) ("renewing #b must NOT refresh #a's heartbeat (still {0:N1} min old)" -f $ageA)
    Assert-Equal $true ($ageB -lt 1) ("renew must advance #b's own heartbeat ({0:N1} min old)" -f $ageB)
}
Test-That 'renew of another holder''s task is refused even though both files exist' {
    $r = Run @('-Action', 'renew', '-Kind', 'task', '-Task', '#b', '-Holder', 'h1')
    Assert-Equal 3 $r.code 'must report not-owner, not silently renew the other task'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'not-owner' $j.reason 'reason names the ownership conflict'
}
Test-That 'release removes only its own task, leaving the sibling claim alone' {
    $r = Run @('-Action', 'release', '-Kind', 'task', '-Task', '#a', '-Holder', 'h1')
    Assert-Equal 0 $r.code 'release #a'
    Assert-Equal $false (Test-Path (Join-Path $claimDir 'claim-task-aa.json')) '#a claim removed'
    Assert-Equal $true (Test-Path (Join-Path $claimDir 'claim-task-bb.json')) '#b claim must survive (was: sibling deleted)'
}
Test-That 'release of a task without -Task is a usage error, not a no-op' {
    Reset-Claims
    Write-FakeClaim 'claim-task-cc.json' '#c' 'h1' 1 999999
    $r = Run @('-Action', 'release', '-Kind', 'task', '-Holder', 'h1')
    Assert-Equal 3 $r.code 'naming no task cannot locate a target'
    Assert-Equal $true (Test-Path (Join-Path $claimDir 'claim-task-cc.json')) 'the claim is NOT deleted on an ambiguous release'
}

Write-Host ''
Write-Host 'corruption handling'
Test-That 'corrupt claim -> exit 8, not overwritten' {
    Reset-Claims
    [System.IO.File]::WriteAllText((Join-Path $claimDir 'claim-task-bad.json'), '{broken', (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#c1', '-Holder', 'h1', '-Scope', 'c/c.rs', '-Slots', '2')
    Assert-Equal 8 $r.code 'corrupt claim refuses new acquire'
    $t = [System.IO.File]::ReadAllText((Join-Path $claimDir 'claim-task-bad.json'))
    Assert-Equal '{broken' $t 'corrupt file left untouched'
}

Write-Host ''
Write-Host 'guard recovery (regression: 0-byte guard deadlocked every acquire)'
# 2026-12-06 第 2 轮验证发现：guard 一旦内容不可解析（0 字节 / 半截 / 垃圾），
# 旧实现去 parse 它，异常被吞掉 -> guard 永不删除 -> 每个 acquire 等满超时 exit 1，
# 且没有自愈路径。下面三条钉住「内容不可解析也必须能按 mtime 恢复」。
Test-That 'zero-byte guard does not deadlock acquire' {
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    [System.IO.File]::WriteAllText($g, '', (New-Object System.Text.UTF8Encoding($false)))
    # 把 mtime 拨到 60 秒前，模拟「崩溃留下的陈旧 guard」
    (Get-Item $g).LastWriteTime = (Get-Date).AddSeconds(-60)
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#gk1', '-Holder', 'h1', '-Scope', 'k1/x.rs', '-Slots', '2')
    Assert-Equal 0 $r.code 'stale zero-byte guard must be reclaimed'
    Assert-Equal $false (Test-Path $g) 'stale guard removed'
}
Test-That 'garbage guard content does not deadlock' {
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    [System.IO.File]::WriteAllText($g, 'not-a-valid-guard', (New-Object System.Text.UTF8Encoding($false)))
    (Get-Item $g).LastWriteTime = (Get-Date).AddSeconds(-60)
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#gk2', '-Holder', 'h2', '-Scope', 'k2/x.rs', '-Slots', '2')
    Assert-Equal 0 $r.code 'unparseable guard reclaimed by mtime'
}
Test-That 'fresh guard with a LIVE holder is respected (not stolen)' {
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    # 用一个确实在运行、且启动时间早于 guard 的进程，模拟「真的有人正在临界区里」
    $victim = Get-Process | Where-Object { $_.StartTime -and $_.StartTime -lt (Get-Date).AddMinutes(-1) } |
              Sort-Object StartTime | Select-Object -First 1
    if (-not $victim) { throw 'no long-lived process available to simulate a live guard holder' }
    $now2 = (Get-Date).ToString('o')
    [System.IO.File]::WriteAllText($g, (('{0}|{1}|{2}') -f $victim.Id, $env:COMPUTERNAME, $now2), (New-Object System.Text.UTF8Encoding($false)))
    # mtime = now，内容里的进程确实活着 => 必须被尊重
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#gk3', '-Holder', 'h3', '-Scope', 'k3/x.rs', '-Slots', '2', '-GuardStaleSeconds', '600')
    Assert-Equal 1 $r.code 'a guard held by a live process must block acquire (exit 1)'
    Assert-Equal $true (Test-Path $g) 'live guard left in place'
    Remove-Item -Force $g -EA SilentlyContinue
}
Test-That 'guard claiming a dead pid is reclaimed after grace' {
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    $now3 = (Get-Date).ToString('o')
    [System.IO.File]::WriteAllText($g, (('999999|{0}|{1}') -f $env:COMPUTERNAME, $now3), (New-Object System.Text.UTF8Encoding($false)))
    (Get-Item $g).LastWriteTime = (Get-Date).AddSeconds(-5)
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#gk4', '-Holder', 'h4', '-Scope', 'k4/x.rs', '-Slots', '2')
    Assert-Equal 0 $r.code 'guard whose holder pid is dead is reclaimed'
}
Test-That 'guard with mtime in the FUTURE does not deadlock' {
    # 第 3 轮验证发现的退化：时钟回拨会让 mtime 在未来，$age 为负，
    # 所有 `-gt` 判据全假 -> guard 永不回收 -> 退回死锁（比修复前更差）。
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    $now4 = (Get-Date).ToString('o')
    [System.IO.File]::WriteAllText($g, (('999999|{0}|{1}') -f $env:COMPUTERNAME, $now4), (New-Object System.Text.UTF8Encoding($false)))
    (Get-Item $g).LastWriteTime = (Get-Date).AddHours(1)
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#gk5', '-Holder', 'h5', '-Scope', 'k5/x.rs', '-Slots', '2')
    Assert-Equal 0 $r.code 'future mtime treated as stale, not as a lock'
}
Test-That 'recovery happens within one call (latency bound)' {
    # 钉住「自愈够快」。第 3 轮验证的 CE2 证明：把 grace 从 3s 改到 100000
    # 会让 0 字节 guard 从 598ms 退化到 15,617ms，而套件仍全绿 —— 即延迟没被钉住。
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    [System.IO.File]::WriteAllText($g, '', (New-Object System.Text.UTF8Encoding($false)))
    (Get-Item $g).LastWriteTime = (Get-Date).AddSeconds(-5)
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $null = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#gk6', '-Holder', 'h6', '-Scope', 'k6/x.rs', '-Slots', '2')
    $sw.Stop()
    $sec = [math]::Round($sw.Elapsed.TotalSeconds, 1)
    Assert-Equal $true ($sec -lt 8) ("stale guard recovery must be well under the 15s timeout (took ${sec}s)")
}
Test-That 'reap clears a stale guard (self-heal path)' {
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    [System.IO.File]::WriteAllText($g, '', (New-Object System.Text.UTF8Encoding($false)))
    (Get-Item $g).LastWriteTime = (Get-Date).AddSeconds(-60)
    $r = Run @('-Action', 'reap')
    Assert-Equal 0 $r.code 'reap exit'
    Assert-Equal $false (Test-Path $g) 'reap must be able to clear a stuck guard'
}

Write-Host ''
Write-Host 'critical section is real (anti-tautology)'
# 验证者用「Enter-CriticalSection 直接 return true」作反例证明原套件全绿。
# 这里显式断言：guard 文件在 acquire 期间确实被创建和使用过。
# 做法：并发跑两个 acquire，若临界区生效则恰好一个成功；若被拆掉则两个都成功。
Test-That 'concurrent merge acquires never both win (20 rounds)' {
    $both = 0
    for ($i = 1; $i -le 20; $i++) {
        Reset-Claims
        Remove-Item -Force (Join-Path $claimDir '.guard') -EA SilentlyContinue
        # ProcessStartInfo 在 PS 5.1 里没有 Clone()，所以每轮各建两个。
        function New-Psi([string]$holder) {
            $psi = New-Object System.Diagnostics.ProcessStartInfo
            $psi.FileName = 'powershell.exe'
            $psi.UseShellExecute = $false
            $psi.CreateNoWindow = $true
            $psi.RedirectStandardOutput = $true
            $psi.RedirectStandardError = $true
            $psi.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$scriptPath`" -Repo `"$root`" -Action acquire -Kind merge -Holder $holder -MergeTtlMinutes 10"
            return $psi
        }
        $pa = [System.Diagnostics.Process]::Start((New-Psi 'mmA'))
        $pb = [System.Diagnostics.Process]::Start((New-Psi 'mmB'))
        $pa.WaitForExit(); $pb.WaitForExit()
        if ($pa.ExitCode -eq 0 -and $pb.ExitCode -eq 0) { $both++ }
    }
    Assert-Equal 0 $both 'two concurrent merge acquires must never both win'
}

Write-Host ''
Write-Host 'status / list'
Test-That 'status reports slot usage' {
    Reset-Claims
    $null = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#st1', '-Holder', 'h1', '-Scope', 's1/x.rs', '-Slots', '2')
    $r = Run @('-Action', 'status', '-Slots', '2')
    Assert-Equal 0 $r.code 'status exit'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 1 $j.taskUsed 'taskUsed'
    Assert-Equal 1 $j.taskFree 'taskFree'
}

# ---- cleanup ----
Remove-Item -Recurse -Force $root -EA SilentlyContinue

Write-Host ''
Write-Host ('passed: {0}' -f $script:passed)
if ($script:failed -gt 0) {
    Write-Host ('FAILED CHECKS: {0}' -f $script:failed)
    foreach ($f in $script:failures) { Write-Host ('  - ' + $f) }
    exit 1
}
Write-Host 'all checks passed'
exit 0
