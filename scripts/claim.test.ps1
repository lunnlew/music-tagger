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
    # 注意：**不要**在本函数里直接 `& powershell ... *>&1`。
    # 文件顶部设了 $ErrorActionPreference='Stop'，子进程写 stderr 时 PS 5.1 会把那条 stderr
    # 变成一个**终止错误**抛进测试体，两层结果：错误信息进不了 $out、整个 Test-That 直接 FAIL
    # （#598 R7/R9 第一版就是这样假红的 —— 看到的是一条 "Cannot validate argument" 而不是断言）。
    # 正确做法：ProcessStartInfo 同时重定向 stdout/stderr，再合并成一段文本返回。
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $argLine = "-NoProfile -ExecutionPolicy Bypass -File `"$scriptPath`" -Repo `"$root`""
    foreach ($x in $a) { $argLine += ' "' + ([string]$x) + '"' }
    $psi.Arguments = $argLine
    $proc = [System.Diagnostics.Process]::Start($psi)
    $stdout = $proc.StandardOutput.ReadToEnd()
    $stderr = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    return @{ code = $proc.ExitCode; text = ((@($stdout, $stderr) | Where-Object { $_ }) -join "`n").Trim() }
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

function Write-FakeClaim([string]$name, [string]$task, [string]$holder, [double]$ageMin, [int]$procId, [string]$kind = 'task', [string]$rawScope = '', [switch]$OmitScope) {
    $hb = (Get-Date).AddMinutes(-$ageMin).ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz')
    # rawScope 显式给了就用它（#628 要造「旧版脚本写下的 scope:[]」这种 claim）；
    # 否则按 kind 给默认值，保持既有用例不变。
    # -OmitScope 造「整个 scope 键都不存在」的 claim（#657 R2：PS 5.1 里 `@($null).Count` 是 1，
    # 缺键的 claim 曾因此既不触发保守判重叠、也匹配不上任何路径 ⇒ 静默放行）。
    $scope = if ($rawScope) { $rawScope } elseif ($kind -eq 'task') { '["crates/mt-core/src/align.rs"]' } else { '[]' }
    $scopeField = if ($OmitScope) { '' } else { '"scope":' + $scope + ',' }
    $json = '{"kind":"' + $kind + '","task":"' + $task + '","holder":"' + $holder + '","pid":' + $procId + ',"host":"' + $env:COMPUTERNAME + '",' + $scopeField + '"heartbeat":"' + $hb + '","acquiredAt":"' + $hb + '","stolenFrom":null}'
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
# #617 R2：`-Filter 'claim-*.json'` 曾经把「临时文件不算 claim」这件事交给 Windows 通配符的
# 「以 .json 结尾」去担保 —— 而 Write-Claim 的临时名是 `claim-task-x.json.tmp.<pid>`。
# 那是命名巧合，不是契约：一旦临时名改成 `claim-task-x.tmp.json`（同样以 .json 结尾），
# 半截 JSON 就会被当 claim 读，整个目录 exit 8，所有轮次的 acquire / renew 一起卡住。
# 下面两条分别钉住「当前命名」与「换成危险命名」两种情形。
Test-That 'in-flight temp file (claim-task-x.json.tmp.<pid>) is not read as a claim' {
    # 当前命名：`claim-task-x.json.tmp.<pid>`。Windows 通配符要求以 `.json` 结尾，
    # 所以「今天恰好安全」—— 这条钉住现状不被回退。
    Reset-Claims
    Write-FakeClaim 'claim-task-good.json' '#g' 'h1' 1 999999
    [System.IO.File]::WriteAllText((Join-Path $claimDir 'claim-task-good.json.tmp.999'), '{"kind":"ta', (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#new', '-Holder', 'h2', '-Scope', 'x/x.rs', '-Slots', '2')
    Assert-Equal 0 $r.code 'a half-written temp file must not corrupt the whole claim dir'
}
Test-That 'a temp file that DOES end in .json is still ignored (name-shape independence)' {
    # 判别性最强的一条：`claim-task-other.tmp.json` 以 .json 结尾，旧实现的
    # `-Filter 'claim-*.json'` 会收它；半截 JSON -> Read-Claim 判 CORRUPT -> acquire exit 8，
    # 整个 claim 目录在那几毫秒里被判「不可判定」。新实现按名字里的 `.tmp.` 判临时文件，
    # 与临时名怎么结尾无关。
    Reset-Claims
    Write-FakeClaim 'claim-task-good.json' '#g' 'h1' 1 999999
    [System.IO.File]::WriteAllText((Join-Path $claimDir 'claim-task-other.tmp.json'), '{"kind":"ta', (New-Object System.Text.UTF8Encoding($false)))
    $s = Run @('-Action', 'status')
    Assert-Equal 0 $s.code 'status still works'
    $j = $s.text | ConvertFrom-Json
    Assert-Equal $false $j.corrupt 'a temp file is not a corrupt claim'
    Assert-Equal 1 @($j.claims).Count 'only the real claim is counted; the temp file is not a claim'
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#new', '-Holder', 'h2', '-Scope', 'x/x.rs', '-Slots', '2')
    Assert-Equal 0 $r.code 'acquire must not be blocked by a temp file that happens to end in .json'
    # 上面压的是 Get-Claims 一侧（status / acquire）。renew / release 走的是**另一条**定位路径
    # Find-ClaimFile —— 2026-12-06 独立验证的 CE2 证明：只把 Find-ClaimFile 退回裸通配符、
    # Get-Claims 保留新过滤器时，整个套件全绿，而这两个动作在「临时名恰好以 .json 结尾」时
    # 会从 3 / 0 变成 8 / 8。两个入口必须各压一次。
    $rn = Run @('-Action', 'renew', '-Kind', 'task', '-Task', '#nope', '-Holder', 'h1')
    Assert-Equal 3 $rn.code 'renew of a never-claimed task is "not found" (3), not "corrupt" (8)'
    $rl = Run @('-Action', 'release', '-Kind', 'task', '-Task', '#nope', '-Holder', 'h1')
    Assert-Equal 0 $rl.code 'release of a never-claimed task stays idempotent (0), not "corrupt" (8)'
}
# #617 R3：`Find-ClaimFile` 的语义是「先找匹配项；只有没找到且目录里有损坏文件时才报 CORRUPT」。
# 若实现退化成「见到损坏就先返回 CORRUPT」，一个坏文件会把**所有人**卡到 TTL 到期 ——
# 目标 claim 明明就在目录里，renew 也照样 exit 8。
Test-That 'a corrupt sibling does not block renewing a healthy claim (R3)' {
    Reset-Claims
    Write-FakeClaim 'claim-task-good.json' '#g' 'h1' 1 999999
    [System.IO.File]::WriteAllText((Join-Path $claimDir 'claim-task-broken.json'), '{broken', (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'renew', '-Kind', 'task', '-Task', '#g', '-Holder', 'h1')
    Assert-Equal 0 $r.code 'target claim exists; one corrupt file must not turn renew into exit 8'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'renewed' $j.state 'the healthy claim really was renewed'
}
Test-That 'a corrupt sibling does not block releasing a healthy claim (R3)' {
    Reset-Claims
    Write-FakeClaim 'claim-task-good.json' '#g' 'h1' 1 999999
    [System.IO.File]::WriteAllText((Join-Path $claimDir 'claim-task-broken.json'), '{broken', (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'release', '-Kind', 'task', '-Task', '#g', '-Holder', 'h1')
    Assert-Equal 0 $r.code 'release must find its own claim despite the corrupt sibling'
    Assert-Equal $false (Test-Path (Join-Path $claimDir 'claim-task-good.json')) 'own claim removed'
    Assert-Equal $true (Test-Path (Join-Path $claimDir 'claim-task-broken.json')) 'the corrupt file is left untouched for a human'
}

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
Test-That 'reap clears a young guard whose holder is already dead' {
    # #606 第 4 项：reap 曾只清「够老」的 guard —— 刚崩掉的（age < GuardStaleSeconds）
    # 只能等下一次 acquire 靠循环内的 grace 自愈。自愈出口不该有这种窗口。
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    $now6 = (Get-Date).ToString('o')
    [System.IO.File]::WriteAllText($g, (('999999|{0}|{1}') -f $env:COMPUTERNAME, $now6), (New-Object System.Text.UTF8Encoding($false)))
    # mtime 保持「刚刚」：age 约等于 0，远小于默认 GuardStaleSeconds(30)
    $r = Run @('-Action', 'reap')
    Assert-Equal 0 $r.code 'reap exit (young dead guard)'
    Assert-Equal $false (Test-Path $g) 'reap must clear a young guard whose holder pid is dead'
}
Test-That 'reap does not steal a young guard held by a live process' {
    # 反方向：持有者还活着就绝不能清（reap 是人工出口，不能变成抢锁工具）。
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    $victim2 = Get-Process | Where-Object { $_.StartTime -and $_.StartTime -lt (Get-Date).AddMinutes(-1) } |
               Sort-Object StartTime | Select-Object -First 1
    if (-not $victim2) { throw 'no long-lived process available to simulate a live guard holder' }
    $now7 = (Get-Date).ToString('o')
    [System.IO.File]::WriteAllText($g, (('{0}|{1}|{2}') -f $victim2.Id, $env:COMPUTERNAME, $now7), (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'reap', '-GuardStaleSeconds', '600')
    Assert-Equal 0 $r.code 'reap exit (live young guard)'
    Assert-Equal $true (Test-Path $g) 'reap must not clear a young guard whose holder is alive'
    Remove-Item -Force $g -EA SilentlyContinue
}
Test-That 'reap clears a guard whose mtime is in the FUTURE' {
    # #606 第 1 项的另一半：负 age 在 reap 里同样不能变成「永远清不掉」。
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    $now8 = (Get-Date).ToString('o')
    [System.IO.File]::WriteAllText($g, (('999999|{0}|{1}') -f $env:COMPUTERNAME, $now8), (New-Object System.Text.UTF8Encoding($false)))
    (Get-Item $g).LastWriteTime = (Get-Date).AddHours(1)
    $r = Run @('-Action', 'reap')
    Assert-Equal 0 $r.code 'reap exit (future mtime)'
    Assert-Equal $false (Test-Path $g) 'reap must clear a guard with a future mtime'
}
Test-That 'reap clears a FUTURE-mtime guard even when its content is unparseable' {
    # 判决残余 1 的闭合：上一条用「死 pid」的内容，会被 dead-pid 分支兜住，
    # 不能单独证明负 age 生效。这里内容故意不可解析，只剩「mtime 在未来」一条能清它。
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    [System.IO.File]::WriteAllText($g, 'half-written', (New-Object System.Text.UTF8Encoding($false)))
    (Get-Item $g).LastWriteTime = (Get-Date).AddHours(1)
    $r = Run @('-Action', 'reap')
    Assert-Equal 0 $r.code 'reap exit (future mtime, unparseable)'
    Assert-Equal $false (Test-Path $g) 'negative age alone must reclaim (content unparseable)'
}
Test-That 'reap leaves a young unparseable guard alone' {
    # 判决残余 2 的闭合：内容不可解析时**不**按「持有者已死」抢锁 ——
    # 否则 reap 会变成一个看到 0 字节 guard 就删的工具，把「刚创建还没写完 pid」的
    # 正常临界区抢掉。年轻且不可解析的 guard 交给 acquire 的 grace（3s）去回收。
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    [System.IO.File]::WriteAllText($g, '', (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'reap')
    Assert-Equal 0 $r.code 'reap exit (young unparseable)'
    Assert-Equal $true (Test-Path $g) 'reap must not steal a young unparseable guard'
    Remove-Item -Force $g -EA SilentlyContinue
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

Write-Host ''
Write-Host 'pick: issue classification (README 4)'
# 2026-12-06 实测的回归：pick 分支里 `else { continue }` 把标签只有 enhancement 的单
# **静默丢出队列**，于是 #494（P1 产品活）从 12-03 起永远选不出来，而套件 57 条全绿
# —— 因为它一次都没碰过 pick（pick 只能靠 gh 联网跑，测不了）。
# 现在 pick 走纯函数 Get-IssueClass + 可注入的 -IssuesFile，下面用固定夹具逐类钉住。
function Write-Issues([object[]]$items) {
    $json = ConvertTo-Json -InputObject @($items) -Depth 5 -Compress
    $p = Join-Path $root 'issues.json'
    [System.IO.File]::WriteAllText($p, $json, (New-Object System.Text.UTF8Encoding($false)))
    return $p
}
function New-Issue([int]$n, [string]$title, [string[]]$labels, [string]$body = '') {
    return [pscustomobject]@{
        number    = $n
        title     = $title
        createdAt = '2026-12-03T08:00:00Z'
        body      = $body
        labels    = @($labels | ForEach-Object { [pscustomobject]@{ name = $_ } })
    }
}
Test-That 'pick reads a local fixture instead of calling gh' {
    Reset-Claims
    $f = Write-Issues @((New-Issue 700 'plain bug' @('bug')))
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 0 $r.code 'pick with fixture'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#700' $j.task 'fixture issue is picked'
}
Test-That 'enhancement-only issue is selectable (was silently dropped -> #494 never pickable)' {
    Reset-Claims
    $f = Write-Issues @((New-Issue 494 '[P1] 关键入口与术语' @('enhancement')))
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 0 $r.code 'enhancement must not be discarded'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#494' $j.task 'enhancement issue picked'
    Assert-Equal 'frontier' $j.class 'enhancement belongs to class 2 (product work)'
}
Test-That 'unlabelled issue is still selectable (falls back to class 5, not dropped)' {
    Reset-Claims
    $f = Write-Issues @((New-Issue 701 'no labels at all' @()))
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 0 $r.code 'an open issue must always be reachable'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#701' $j.task 'unlabelled issue picked'
    Assert-Equal 'internal' $j.class 'unknown shape falls to class 5 (last)'
}
Test-That 'needs-decision issue is skipped, not picked' {
    Reset-Claims
    $f = Write-Issues @((New-Issue 621 '[裁决] 口径未定' @('needs-decision')))
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 7 $r.code 'only a needs-decision issue left => queue is empty for the agent'
}
# 2026-12-08：父单 tracker 只当切片源。挡掉它之后 pick 必须给出**已切好的切片**，
# 否则 frontier 编号单（最老、永远排第一）会把切片永久压住，一轮也做不完。
Test-That 'tracker parent is not picked, its ready-for-agent slice is' {
    Reset-Claims
    $f = Write-Issues @(
        (New-Issue 15 '影子模式 + legacy/shadow/v2 灰度' @('tracker')),
        (New-Issue 792 '影子对齐：钉住不启用 vs 启用（#13 AC3）' @('ready-for-agent'))
    )
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 0 $r.code 'slice must be reachable even though the older tracker exists'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#792' $j.task 'the slice is picked, not the tracker parent'
}
Test-That 'tracker alone yields an empty queue (agent must slice it first)' {
    Reset-Claims
    $f = Write-Issues @((New-Issue 9 '自动化 L1–L3 + 恢复闭环' @('tracker', 'ready-for-agent')))
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 7 $r.code 'a tracker is never handed to the round as doable work'
}
Test-That 'class order: bug beats enhancement, and older wins inside a class' {
    Reset-Claims
    $f = Write-Issues @(
        (New-Issue 494 '[P1] 产品活' @('enhancement')),
        (New-Issue 483 '[P0] bug' @('bug'))
    )
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#483' $j.task 'bug (class 1) outranks enhancement (class 2)'
}
Test-That 'enhancement outranks internal [test] work' {
    Reset-Claims
    $f = Write-Issues @(
        (New-Issue 514 '[test] 整理归档残余' @('auto-detected')),
        (New-Issue 494 '[P1] 产品活' @('enhancement'))
    )
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#494' $j.task 'product work (class 2) outranks [test] residual (class 5)'
}
Test-That 'claimed task is skipped' {
    Reset-Claims
    $null = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#702', '-Holder', 'h1', '-Scope', 'x/x.rs', '-Slots', '2')
    $f = Write-Issues @(
        (New-Issue 702 'already claimed' @('bug')),
        (New-Issue 703 'free bug' @('bug'))
    )
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#703' $j.task 'claimed issue must not be recommended again'
}
# 2026-12-06 实测：修好「静态丢弃」之后，class 2 里最老的是 #1 #7 #8
# （2026-11-27 的顶层 spec 单，正文不指向任何子单）。这类单没有可验收边界，
# 领了 45 分钟必然做不完 → TTL 到期被回收 → 任务静默丢失。
# 正确做法是「先切片」，所以 pick 不该直接推荐它们。
Test-That 'top-level Spec issue without child refs is NOT recommended (must be sliced first)' {
    Reset-Claims
    $f = Write-Issues @(
        (New-Issue 1 'Spec: 刮削识别引擎 v1' @('ready-for-agent') '没有指向任何子单的顶层规格')
    )
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 7 $r.code 'a bare top-level Spec must not be handed out as a task'
}
Test-That 'Spec issue WITH child refs IS recommended (it already has slices)' {
    Reset-Claims
    $f = Write-Issues @(
        (New-Issue 1 'Spec: 刮削识别引擎 v1' @('ready-for-agent') '子单见 #13 与 #15')
    )
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 0 $r.code 'a Spec that names child issues is sliceable and must stay reachable'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#1' $j.task 'Spec with child refs picked'
}
Test-That 'a non-Spec frontier issue is still recommended (guard is deliberately narrow)' {
    Reset-Claims
    $f = Write-Issues @(
        (New-Issue 13 '条件式专辑级对齐' @('ready-for-agent') '')
    )
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 0 $r.code 'narrow guard must not swallow ordinary frontier issues'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#13' $j.task 'ordinary frontier issue picked'
}
# 2026-12-06 验证者抓到的两个真 bug（都让父单保护失效）：
#   a) 判据用 `#\d{2,4}` —— 看不见一位数子单，Spec 正文写「见 #7」会被当成无子单而误挡/误放；
#   b) 注释说「剔除自引用」但代码没做 —— 正文写「本单 #1」会被当成有子单 → 该挡的没挡。
Test-That 'Spec body referencing a ONE-DIGIT child (#7) is treated as having slices' {
    Reset-Claims
    $f = Write-Issues @(
        (New-Issue 1 'Spec: 刮削识别引擎 v1' @('ready-for-agent') '子单：#7 字段级置信度、#8 golden')
    )
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 0 $r.code 'one-digit child refs must count (was: regex demanded 2-4 digits)'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#1' $j.task 'Spec with one-digit child refs is sliceable'
}
Test-That 'self-reference in body does NOT count as a child (must still be blocked)' {
    Reset-Claims
    $f = Write-Issues @(
        (New-Issue 1 'Spec: 刮削识别引擎 v1' @('ready-for-agent') '本单 #1 是顶层规格，暂无切片')
    )
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 7 $r.code 'self-reference must not fake a child ref (comment promised this, code did not)'
}
Test-That 'self-reference does not swallow a real sibling ref (#15 is not #1)' {
    Reset-Claims
    $f = Write-Issues @(
        (New-Issue 1 'Spec: 顶层' @('ready-for-agent') '本单 #1 已拆，见 #15')
    )
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 0 $r.code '#15 must survive self-ref stripping of #1'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#1' $j.task 'sibling ref still counts'
}
# 验证者残余：needs-decision 与其它标签共存时是否仍被跳过（真实队列里 #608 就是这种）
Test-That 'needs-decision wins even when the issue ALSO carries auto-detected' {
    Reset-Claims
    $f = Write-Issues @(
        (New-Issue 608 '[web] 同族品牌色' @('needs-decision', 'auto-detected'))
    )
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    Assert-Equal 7 $r.code 'a pending decision must not be picked even if it also looks like a test failure'
}
# 验证者残余：类内按 createdAt 升序（先老后新）从没被真正钉住（旧夹具时间写死同值）
Test-That 'inside a class, the OLDER issue wins (createdAt ascending)' {
    Reset-Claims
    $older = New-Issue 704 'older bug' @('bug')
    $older.createdAt = '2026-12-01T00:00:00Z'
    $newer = New-Issue 705 'newer bug' @('bug')
    $newer.createdAt = '2026-12-05T00:00:00Z'
    $f = Write-Issues @($newer, $older)
    $r = Run @('-Action', 'pick', '-IssuesFile', $f)
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#704' $j.task 'older issue must be picked first (README 4: created_at ascending)'
}
Write-Host ''
Write-Host 'scope 互斥：空 scope 不得绕过保护（#628）'
# #628：`Test-ScopeOverlap` 对空集合**恒返回 false**，`Parse-Scope ''` 又返回 @()，
# 而 acquire 从不校验 -Scope —— 三处相乘的后果是「不传 -Scope 的任务自动跳过 README
# §5 / §12 的全部 scope 互斥，且不留痕迹」：它会与任何在途任务并行改同一个文件，
# status 上却只是一条 scope=[] 的正常 claim。
# 下面的用例把这条堵死：缺 -Scope 必须 exit 3 且**不落 claim 文件**。
Test-That 'acquire task without -Scope -> exit 3 and no claim file' {
    Reset-Claims
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#ns1', '-Holder', 'h1', '-Slots', '2')
    Assert-Equal 3 $r.code 'a task claim without -Scope must be a usage error'
    Assert-Equal $false (Test-Path (Join-Path $claimDir 'claim-task-ns1.json')) 'no claim file may be created'
    $s = Run @('-Action', 'status')
    $j = $s.text | ConvertFrom-Json
    Assert-Equal 0 @($j.claims).Count 'status shows nothing acquired'
}
Test-That 'acquire task with a separator-only -Scope (",,") -> exit 3' {
    # 空串在子进程参数里会被 PowerShell 吞掉（变成「没传 -Scope」），所以用「只有分隔符」
    # 来压 Parse-Scope 返回 @() 这条路径：它非空、但解析后为空。
    Reset-Claims
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#ns2', '-Holder', 'h1', '-Scope', ',,', '-Slots', '2')
    Assert-Equal 3 $r.code 'a separator-only -Scope parses to @() and must be rejected too'
    Assert-Equal $false (Test-Path (Join-Path $claimDir 'claim-task-ns2.json')) 'no claim file may be created'
}
Test-That 'acquire task with a whitespace-only -Scope -> exit 3' {
    Reset-Claims
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#ns3', '-Holder', 'h1', '-Scope', '   ', '-Slots', '2')
    Assert-Equal 3 $r.code 'whitespace parses to @() and must be rejected too'
}
Test-That 'acquire task without -Task -> exit 3 and no claim file (#624)' {
    # README §11.2：exit 3 = 参数不足（`acquire` 缺 `-Task` 或缺 `-Scope`）。
    # claim.ps1 对 `acquire -Kind task` 不带 `-Task` 直接 exit 3（reason: task 领取需要 -Task）。
    # 这条只压「缺 -Task」这一支：`-Scope` 照常给 ⇒ 命中的一定是 `-Task` 那道校验。
    Reset-Claims
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Holder', 'h1', '-Scope', 'docs/automation', '-Slots', '2')
    Assert-Equal 3 $r.code 'a task claim without -Task must be a usage error'
    $s = Run @('-Action', 'status')
    $j = $s.text | ConvertFrom-Json
    Assert-Equal 0 @($j.claims).Count 'status shows nothing acquired'
}
Test-That 'acquire task with a whitespace-only -Task -> exit 3, no file, machine-readable reason (#694)' {
    # #694：README §11.2 的「缺 -Task ⇒ exit 3」是参数不足，claim.ps1 用 IsNullOrWhiteSpace 判，
    # 所以纯空白必须走同一条分支。把判据退化成 IsNullOrEmpty 时本用例红（空白 task 会被领走）。
    # 三条断言各钉一个形状：
    #   ① 退出码（兄弟形状，不只是「完全没传」）；
    #   ② exit-3 的机器可读负载（reason 不能只剩裸 exit 3 → stdout 为空）；
    #   ③ 直接断言「没落 claim 文件」，不用 status 间接推断（status 看不见的残留也能被抓住）。
    Reset-Claims
    $before = @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue).Count
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '   ', '-Holder', 'h1', '-Scope', 'docs/automation', '-Slots', '2')
    Assert-Equal 3 $r.code 'a whitespace-only -Task must be a usage error'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'task 领取需要 -Task' $j.reason 'the exit-3 payload must name the missing -Task'
    # #700 R1：同一负载的 ok / exit 也必须钉住。只钉 reason 时，把负载改成 ok=$true; exit=0
    # （进程仍 exit 3）会让 stdout 报成功而全套仍绿 —— 「机器可读负载 = 失败」没被证明。
    Assert-Equal $false $j.ok 'the exit-3 payload must say ok=false'
    Assert-Equal 3 $j.exit 'the exit-3 payload must carry exit=3'
    $after = @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue).Count
    Assert-Equal $before $after 'a rejected acquire must not leave a claim file behind'
}
Test-That 'acquire task with a TAB-only -Task -> exit 3 and no claim file (#700)' {
    # #700 R2：把判据退化成 `$Task.Trim(' ')` 或 IsNullOrEmpty 时，制表符会漏出「纯空白」这条分支
    # —— exit 0 且领走一张 task="\t" 的 claim，而 '   ' 那条仍绿。所以补一个非空格的空白形状。
    Reset-Claims
    $before = @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue).Count
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', "`t", '-Holder', 'h1', '-Scope', 'docs/automation', '-Slots', '2')
    Assert-Equal 3 $r.code 'a TAB-only -Task must be a usage error'
    $after = @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue).Count
    Assert-Equal $before $after 'a rejected acquire must not leave a claim file behind'
}
Test-That 'a real -Scope still works after the guard (no regression)' {
    Reset-Claims
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#ns4', '-Holder', 'h1', '-Scope', 'docs/automation', '-Slots', '2')
    Assert-Equal 0 $r.code 'a declared scope still acquires'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'docs/automation' @($j.scope)[0] 'the scope is recorded'
}
Test-That 'the merge gate still needs no -Scope (it is a singleton)' {
    Reset-Claims
    $r = Run @('-Action', 'acquire', '-Kind', 'merge', '-Holder', 'm1', '-MergeTtlMinutes', '10')
    Assert-Equal 0 $r.code 'merge gate must not be blocked by the new -Scope guard'
}
Test-That 'two concurrent tasks cannot both hold an undeclared scope (#628 现场复现)' {
    # 原缺陷的最小复现：`#A scope=[]` 与 `#C scope=web/src/a.tsx` 并行、无任何重叠判定发生。
    # 现在第一条就该被拒，所以第二条拿到的是「唯一的在途任务」。
    Reset-Claims
    $a = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#A', '-Holder', 'ha', '-Slots', '4')
    Assert-Equal 3 $a.code '#A (no -Scope) must be refused'
    $c = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#C', '-Holder', 'hc', '-Scope', 'web/src/a.tsx', '-Slots', '4')
    Assert-Equal 0 $c.code '#C (declared scope) acquires'
    $s = Run @('-Action', 'status')
    $j = $s.text | ConvertFrom-Json
    Assert-Equal 1 @($j.claims).Count 'only one claim exists; the scope-less one never landed'
    Assert-Equal '#C' @($j.claims)[0].task 'and it is the one that declared its scope'
}
Test-That 'a LEGACY scope-less claim on disk blocks any new claim -> exit 5 (#628 验收 ②)' {
    # 验收第 ② 条：空 scope 的 claim **不得**让另一条声明了真实范围的 claim 绕过重叠判定。
    #
    # 只在 acquire 端拒绝「新建空 scope」是不够的：claim 目录跨 worktree、跨脚本版本共享，
    # 一条由**旧版**脚本写下的 `scope: []` claim 在 45 min TTL 内仍然活着。
    # 2026-12-07 验证会话实测：旧脚本领 #A（无 scope）+ 新脚本领 #C -Scope web/src/a.tsx
    # → exit 0、两条并存，status 上都是正常任务。
    #
    # 口径：空 scope 不等于「与谁都重叠」（那会让所有任务互相拒绝），而是
    # 「这条件不能证明自己不重叠」⇒ 保守判重叠（exit 5）。
    Reset-Claims
    Write-FakeClaim 'claim-task-aa.json' '#A' 'ha' 1 999999 'task' '[]'   # 旧版脚本留下的 scope:[]
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#C', '-Holder', 'hc', '-Scope', 'web/src/a.tsx', '-Slots', '4')
    Assert-Equal 5 $r.code 'a legacy scope-less claim must not be bypassed'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#A' $j.theirs 'the conflicting claim is named'
    Assert-Equal 0 @($j.theirScope).Count 'and its empty scope is reported as empty'
    Assert-Equal $false (Test-Path (Join-Path $claimDir 'claim-task-cc.json')) 'no new claim may land'
}
Test-That 'a legacy scope-less claim also blocks a task whose scope would be disjoint' {
    # 极端情形也要挡：声明的范围与谁都不同，但对方没声明 —— 无法证明不重叠。
    Reset-Claims
    Write-FakeClaim 'claim-task-aa.json' '#A' 'ha' 1 999999 'task' '[]'
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#D', '-Holder', 'hd', '-Scope', 'docs/automation', '-Slots', '4')
    Assert-Equal 5 $r.code 'unknown scope cannot be proven disjoint'
}
Test-That 'once the scope-less holder releases, the next claim lands (no permanent block)' {
    Reset-Claims
    Write-FakeClaim 'claim-task-aa.json' '#A' 'ha' 1 999999 'task' '[]'
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#C', '-Holder', 'hc', '-Scope', 'web/src/a.tsx', '-Slots', '4')
    Assert-Equal 5 $r.code 'blocked while the legacy claim lives'
    $null = Run @('-Action', 'release', '-Kind', 'task', '-Task', '#A', '-Holder', 'ha')
    $r2 = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#C', '-Holder', 'hc', '-Scope', 'web/src/a.tsx', '-Slots', '4')
    Assert-Equal 0 $r2.code 'after the blocker is gone the claim lands'
}
Test-That 'an EXPIRED scope-less claim is reaped, so it does not block forever' {
    Reset-Claims
    Write-FakeClaim 'claim-task-aa.json' '#A' 'ha' 90 999999 'task' '[]'
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#C', '-Holder', 'hc', '-Scope', 'web/src/a.tsx', '-Slots', '4')
    Assert-Equal 0 $r.code 'TTL 过后不该永久挡住（回收判据是心跳，不是 pid）'
}
Test-That 'status still lists a legacy scope-less claim instead of hiding it' {
    Reset-Claims
    Write-FakeClaim 'claim-task-aa.json' '#A' 'ha' 1 999999 'task' '[]'
    $s = Run @('-Action', 'status')
    Assert-Equal 0 $s.code 'status works'
    $j = $s.text | ConvertFrom-Json
    Assert-Equal 1 @($j.claims).Count 'the legacy claim is visible'
    Assert-Equal 0 @(@($j.claims)[0].scope).Count 'and its scope is shown as empty (auditable)'
}

Write-Host ''
Write-Host 'scope token 归一化：无意义 token 不得绕过互斥（#657 R1）'
# #657 R1：`-Scope .` 解析后是 `"."`（非空 ⇒ 过得了「缺 -Scope ⇒ exit 3」那道守卫），
# 而 `Test-ScopeOverlap` 是按路径段比较前缀 ⇒ `"."` 与任何真实路径都不重叠。
# 后果与 #628 完全相同：两条任务各用 `-Scope .` 就能并行改同一个文件。
# 口径是**显式拒绝（exit 3）**，不是静默丢弃 —— 丢弃会留下一条看起来正常、
# 实际保护不到任何文件的 claim；而 `crates/../web/a.tsx` 折叠后指向的是**另一个**真实路径。
Test-That 'acquire task with -Scope . -> exit 3 and no claim file (#657 R1)' {
    Reset-Claims
    $before = @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue).Count
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#d1', '-Holder', 'h1', '-Scope', '.', '-Slots', '2')
    Assert-Equal 3 $r.code 'a "." scope points at no path and must be a usage error'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal $false $j.ok 'the exit-3 payload must say ok=false'
    Assert-Equal 3 $j.exit 'the exit-3 payload must carry exit=3'
    Assert-Equal '.' (@($j.rejectedScope) -join ',') 'the rejected token must be named'
    $after = @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue).Count
    Assert-Equal $before $after 'a rejected acquire must not leave a claim file behind'
}
Test-That 'acquire task with -Scope .. -> exit 3 (#657 R1)' {
    Reset-Claims
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#d2', '-Holder', 'h1', '-Scope', '..', '-Slots', '2')
    Assert-Equal 3 $r.code 'a ".." scope escapes the repo root'
}
Test-That 'acquire task with a .. segment inside the path -> exit 3 (#657 R1)' {
    Reset-Claims
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#d3', '-Holder', 'h1', '-Scope', 'crates/../web/src/a.tsx', '-Slots', '2')
    Assert-Equal 3 $r.code 'a .. segment must not be folded into a different path'
}
Test-That 'a meaningful token next to a meaningless one is still rejected (#657 R1)' {
    Reset-Claims
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#d4', '-Holder', 'h1', '-Scope', '., web/src/a.tsx', '-Slots', '2')
    Assert-Equal 3 $r.code 'silently dropping the meaningless token would hide the caller error'
}
Test-That './ prefix and interior /./ still normalise (no regression on legit paths)' {
    Reset-Claims
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#d5', '-Holder', 'h1', '-Scope', './crates/./mt-core', '-Slots', '2')
    Assert-Equal 0 $r.code 'legit dot forms must still acquire'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'crates/mt-core' (@($j.scope) -join ',') 'both forms fold into one real path'
}

Write-Host ''
Write-Host 'claim 缺 scope 键：@($null).Count=1 不得绕过保守判定（#657 R2）'
# #657 R2：`@($null).Count` 在 PS 5.1 里是 **1**（不是 0）⇒ `@($c.raw.scope)` 让「整个 scope 键
# 都不存在」的 claim 既不触发「空 ⇒ 保守判重叠」，也不与任何路径重叠 ⇒ 静默放行。
Test-That 'a claim JSON with no scope key blocks any new claim -> exit 5 (#657 R2)' {
    Reset-Claims
    Write-FakeClaim 'claim-task-ns.json' '#NS' 'hns' 1 999999 'task' '' -OmitScope
    $before = @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue).Count
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#E', '-Holder', 'he', '-Scope', 'web/src/a.tsx', '-Slots', '4')
    Assert-Equal 5 $r.code 'a claim without a scope key cannot be proven disjoint'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal '#NS' $j.theirs 'the offending claim is named'
    Assert-Equal 0 @($j.theirScope).Count 'and its scope is reported as unknown (empty)'
    $after = @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue).Count
    Assert-Equal $before $after 'no new claim may land'
}
Test-That 'a claim with scope:null also blocks (#657 R2)' {
    Reset-Claims
    Write-FakeClaim 'claim-task-nul.json' '#NUL' 'hnul' 1 999999 'task' 'null'
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#F', '-Holder', 'hf', '-Scope', 'docs/automation', '-Slots', '4')
    Assert-Equal 5 $r.code 'scope:null is an unknown scope, not a declared one'
}
Test-That 'status reports a missing scope key as an empty scope (#657 R2)' {
    Reset-Claims
    Write-FakeClaim 'claim-task-ns2.json' '#NS2' 'hns' 1 999999 'task' '' -OmitScope
    $s = Run @('-Action', 'status')
    Assert-Equal 0 $s.code 'status works'
    $j = $s.text | ConvertFrom-Json
    Assert-Equal 1 @($j.claims).Count 'the claim is visible'
    Assert-Equal 0 @(@($j.claims)[0].scope).Count 'and its unknown scope is shown as empty (auditable)'
}

Write-Host ''
Write-Host 'lifecycle guarantees that had no test (#598)'
# 来源：#598（PR #592 的残余跟踪单）。验证会话当时做了变异实验：
#   变异 A = Enter-CriticalSection 直接 return $true -> 套件 25/25 全绿，真双进程 20/20 双持；
#   变异 B = 删掉 keep-alive 分支 -> 25/25 全绿，但过期的活 claim 被静默删掉并 exit 0。
# 下面几条按 issue 的 R1/R2/R3/R5/R6/R7/R9 逐项钉住。

# 供「持有者确实活着」用：-1 分钟前启动的长命进程。
# 不能用 $PID —— 本测试文件是 powershell.exe 跑的子进程，但用例里的「活进程」要满足
# 「启动时间早于 heartbeat + 60s」，否则 Test-ProcessAlive 会按 pid 复用判定为死进程。
$script:liveVictim = Get-Process |
    Where-Object { $_.StartTime -and $_.StartTime -lt (Get-Date).AddMinutes(-1) } |
    Sort-Object StartTime | Select-Object -First 1

Test-That 'expired claim whose holder process is ALIVE -> exit 6 and claim untouched (R2)' {
    # 症状（#598 R2）：删掉 keep-alive 分支后，过期的活 claim 被 Remove-DeadClaims 静默删除，
    # acquire 拿到 0 —— 「不会偷走活着的工作」那条保证没有任何用例盯着。
    if (-not $script:liveVictim) { throw 'no long-lived process available to simulate a live claim holder' }
    Reset-Claims
    $path = Join-Path $claimDir 'claim-task-live-old.json'
    Write-FakeClaim 'claim-task-live-old.json' '#live-old' 'h-live' 60 $script:liveVictim.Id
    $before = [System.IO.File]::ReadAllText($path)
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#live-old', '-Holder', 'newbie',
        '-Scope', 'o/o.rs', '-Slots', '2', '-TtlMinutes', '45')
    Assert-Equal 6 $r.code 'expired but live holder -> exit 6 (not a silent takeover)'
    Assert-Equal $true (Test-Path $path) 'the live claim must not be reaped'
    Assert-Equal $before ([System.IO.File]::ReadAllText($path)) 'the live claim must not be rewritten'
}

Test-That 'critical-section busy guard -> exit 1 and no claim written (R3)' {
    # #598 R3：占住 .guard 后 acquire 必须报「忙」（1）并且**不落任何 claim**。
    # 与上面「live guard」那条的区别：那条断言 guard 不被偷，这条断言调用方拿到的是 1 而不是别的码。
    Reset-Claims
    $g = Join-Path $claimDir '.guard'
    if (-not $script:liveVictim) { throw 'no long-lived process available to simulate a live guard holder' }
    [System.IO.File]::WriteAllText($g,
        (('{0}|{1}|{2}') -f $script:liveVictim.Id, $env:COMPUTERNAME, (Get-Date).ToString('o')),
        (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#g1', '-Holder', 'hg',
        '-Scope', 'g/g.rs', '-Slots', '2', '-GuardStaleSeconds', '600')
    Assert-Equal 1 $r.code 'busy guard -> exit 1'
    Assert-Equal 0 @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue).Count 'exit 1 must not write a claim'
    Remove-Item -Force $g -EA SilentlyContinue
}

Test-That 'two concurrent acquires with the SAME scope: exactly one 0 and one 5 (R1)' {
    # #598 R1 的另一半（merge 闸那条已存在）：scope 互斥在真并发下只能有一个赢。
    # 若临界区被拆掉，两个进程都读完「没有 claim」再各写一条 -> 两个 0（或一个 0 一个 0）。
    $pairs = @()
    for ($i = 1; $i -le 10; $i++) {
        Reset-Claims
        Remove-Item -Force (Join-Path $claimDir '.guard') -EA SilentlyContinue
        function New-TaskPsi([string]$holder, [string]$task) {
            $psi = New-Object System.Diagnostics.ProcessStartInfo
            $psi.FileName = 'powershell.exe'
            $psi.UseShellExecute = $false
            $psi.CreateNoWindow = $true
            $psi.RedirectStandardOutput = $true
            $psi.RedirectStandardError = $true
            $psi.Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$scriptPath`" -Repo `"$root`" -Action acquire -Kind task -Task `"$task`" -Holder $holder -Scope web/src/shared.ts -Slots 2"
            return $psi
        }
        $pa = [System.Diagnostics.Process]::Start((New-TaskPsi 'ssA' '#ssA'))
        $pb = [System.Diagnostics.Process]::Start((New-TaskPsi 'ssB' '#ssB'))
        $pa.WaitForExit(); $pb.WaitForExit()
        $codes = @($pa.ExitCode, $pb.ExitCode) | Sort-Object
        $pairs += ($codes -join ',')
    }
    $good = @($pairs | Where-Object { $_ -eq '0,5' }).Count
    Assert-Equal 10 $good ('two processes with the same scope must never both win (got: ' + (($pairs | Sort-Object -Unique) -join ' | ') + ')')
}

Test-That 'task identity is case-insensitive for release and renew (R6)' {
    # #598 R6：`release -Task '#t1'` 曾对 `#T1` 回 0 nothing-to-release，claim 残留到 TTL 到期。
    Reset-Claims
    $r0 = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#CaseTask', '-Holder', 'hc', '-Scope', 'c/c.rs', '-Slots', '2')
    Assert-Equal 0 $r0.code 'acquire with mixed case'
    $j0 = @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue | Select-Object -First 1)
    Assert-Equal 1 $j0.Count 'acquire must write a claim file'
    $c0 = [System.IO.File]::ReadAllText($j0[0].FullName, [System.Text.Encoding]::UTF8) | ConvertFrom-Json
    Assert-Equal '#casetask' $c0.task 'task recorded in the claim must be normalized to lower case'
    $r = Run @('-Action', 'release', '-Kind', 'task', '-Task', '#casetask', '-Holder', 'hc')
    Assert-Equal 0 $r.code 'release with different case'
    $j = $r.text | ConvertFrom-Json
    Assert-Equal 'released' $j.state 'must actually release, not report nothing-to-release'
    Assert-Equal 0 @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue).Count 'claim file must be gone'

    $null = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#caSetask', '-Holder', 'hc', '-Scope', 'c/c.rs', '-Slots', '2')
    $rn = Run @('-Action', 'renew', '-Kind', 'task', '-Task', '#CASETASK', '-Holder', 'hc')
    Assert-Equal 0 $rn.code 'renew with different case'
    $r2 = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#casetask', '-Holder', 'hc2', '-Scope', 'd/d.rs', '-Slots', '2')
    Assert-Equal 2 $r2.code 'a differently-cased acquire of the SAME task must still be refused'
    $null = Run @('-Action', 'release', '-Kind', 'task', '-Task', '#CAseTask', '-Holder', 'hc')
}

Test-That 'pick is not offered a task while a claim file is corrupt (R5)' {
    # #598 R5：pick 曾在目录损坏时当「空目录」继续推荐（acquire 的同场景是 exit 8）。
    Reset-Claims
    $fixture = Join-Path $root 'issues-fixture.json'
    [System.IO.File]::WriteAllText($fixture,
        '[{"number":900,"title":"[test] fixture issue","labels":[{"name":"auto-detected"}],"createdAt":"2026-01-01T00:00:00Z","body":""}]',
        (New-Object System.Text.UTF8Encoding($false)))
    [System.IO.File]::WriteAllText((Join-Path $claimDir 'claim-task-broken.json'), '{broken', (New-Object System.Text.UTF8Encoding($false)))
    $r = Run @('-Action', 'pick', '-IssuesFile', $fixture)
    Assert-Equal 8 $r.code 'pick must report exit 8 instead of recommending from an undecidable state'
    Assert-Equal $true ($r.text -notmatch '#900') 'pick must not recommend anything when the claim dir is corrupt'

    # 反方向：没有损坏文件时 pick 照常工作（别把 8 写成恒真）。
    Remove-Item -Force (Join-Path $claimDir 'claim-task-broken.json') -EA SilentlyContinue
    $ok = Run @('-Action', 'pick', '-IssuesFile', $fixture)
    Assert-Equal 0 $ok.code 'pick works again once the corrupt file is gone'
    Assert-Equal $true ($ok.text -match '#900') 'and it does recommend the fixture issue'
}
    # 坏文件与可读 claim 并存（反例：只在「没有可读 claim」时才报 8 的实现会漏掉这一格）
    $a = Run @('-Action', 'acquire', '-Kind', 'task', '-Task', '#901', '-Holder', 'other', '-Scope', 'x/x.rs', '-Slots', '2')
    Assert-Equal 0 $a.code 'seed a readable claim for the coexistence case'
    [System.IO.File]::WriteAllText((Join-Path $claimDir 'claim-task-broken2.json'), '{broken', (New-Object System.Text.UTF8Encoding($false)))
    $r3 = Run @('-Action', 'pick', '-IssuesFile', $fixture)
    Assert-Equal 8 $r3.code 'pick must stay exit 8 when a readable claim is also present'
    Assert-Equal $true ($r3.text -notmatch '#900') 'and must still recommend nothing'
    Remove-Item -Force (Join-Path $claimDir 'claim-task-broken2.json') -EA SilentlyContinue
    $null = Run @('-Action', 'release', '-Kind', 'task', '-Task', '#901', '-Holder', 'other')

Test-That 'the never-implemented pick-and-claim is not advertised (R7)' {
    # #598 R7：注释曾承诺 `-Action pick-and-claim`，ValidateSet 里没有它 —— 调用方会撞上参数校验错误。
    # 断言口径：**非 0 且不产出任何 claim**。具体码由 PowerShell 的参数绑定决定（实测 1），
    # 钉死「非 0」而不是某个具体数字，否则换解释器版本就会假红。
    Reset-Claims
    $r = Run @('-Action', 'pick-and-claim')
    Assert-Equal $true ($r.code -ne 0) ('an unknown action must fail loudly, got exit ' + $r.code)
    Assert-Equal 0 @(Get-ChildItem $claimDir -Filter 'claim-*.json' -EA SilentlyContinue).Count 'a rejected action must not write a claim'
}

Test-That 'Write-Claim never reports success when the last Move fails (R9)' {
    # #598 R9：Move-Item 连续 5 次失败时必须**抛出**，不能静默成功（否则调用方以为领到了）。
    #
    # 造真实失败：目标 claim 路径上放一个**拒绝写 ACL 的目录**。
    # 为什么不是「放一个同名文件」：那会让读层先判「merge 闸已被持有」并 exit 2，
    # 根本走不到写层（第一版就是这样，断言的是读层的输出）。目录不会被当成 claim 读
    # （Get-ClaimFiles 已排除目录），于是流程进到 Write-Claim，Move-Item 必失败。
    Reset-Claims
    $target = Join-Path $claimDir 'claim-merge.json'
    New-Item -ItemType Directory -Force -Path $target | Out-Null
    $id = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
    $rule = New-Object System.Security.AccessControl.FileSystemAccessRule($id, 'Write', 'Deny')
    $ruleDel = New-Object System.Security.AccessControl.FileSystemAccessRule($id, 'Delete', 'Deny')
    $acl = Get-Acl $target
    $acl.AddAccessRule($rule)
    $acl.AddAccessRule($ruleDel)
    Set-Acl $target $acl
    try {
        $r = Run @('-Action', 'acquire', '-Kind', 'merge', '-Holder', 'hm', '-MergeTtlMinutes', '10')
        Assert-Equal $true ($r.code -ne 0) ('a failing claim write must not be reported as acquired, got exit ' + $r.code)
        Assert-Equal $true ($r.text -match 'Exception|Cannot|Unauthorized|拒绝|失败|error') ('the failure must surface in output, got: ' + $r.text.Substring(0, [math]::Min(220, $r.text.Length)))
        # 目标位置不能被半途改成「看起来像 claim 的文件」。
        Assert-Equal $true (Test-Path $target -PathType Container) 'the blocked destination must stay a directory (nothing half-written)'
    } finally {
        $acl2 = Get-Acl $target
        [void]$acl2.RemoveAccessRule($rule)
        [void]$acl2.RemoveAccessRule($ruleDel)
        Set-Acl $target $acl2
        Remove-Item -Recurse -Force $target -EA SilentlyContinue
    }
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
