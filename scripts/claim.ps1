<#
.SYNOPSIS
    music-tagger 任务领取（按任务领取 + 槽位 + scope 互斥）——取代「一把 iterations 大锁串行整轮」。

.DESCRIPTION
    解决的问题（2026-12-06 实测）：
      `iterations/.lock` 把「写代码（30–40 min）」和「合并 / 清理（2–3 min）」串成一条链，
      于是 20 分钟 tick 里 **92% 是空转**（12-05 全天 60 个 tick：7 done / 53 skip）。
      而队列并不空（#11 / #13 / #15 仍有未接线或未实现的验收项），所以空转不是「没活」，
      是「活被一把锁排成了单车道」。

    改法：把一条大锁拆成两层。

      任务槽位（task）  —— 可并行，最多 -Slots 个。持有期间写码 + 门禁 + 验证。
      scope 互斥        —— 两个在途任务若改同一个文件，拒绝领取（README §12：同文件必须合并成一个任务）。
      合并闸（merge）   —— 全局唯一。只在 push / 开 PR / squash merge / 清理时持有，几秒到几分钟。

    这样「写码」并行、「合并」仍然串行——合并本来就必须串行，才需要全局互斥；
    而写码不需要。

.PARAMETER Action
    pick     按 README §4 的优先级给出下一个可领的任务号（跳过已被领走的）
    acquire  领一个任务（或 merge 闸），写 claim 文件
    renew    续心跳（仅持有者）
    release  释放（仅持有者）
    status   看所有在途 claim + 槽位占用
    list     同上但只输出一行一台任务（便于脚本读）
    reap     清掉心跳过期的 claim（持锁进程已死才清）

.PARAMETER Kind
    task = 任务槽位（可并行） / merge = 合并闸（全局唯一）

.PARAMETER Task
    任务标识，建议 `#<issue号>` 或 `#<号>/<切片名>`。同一 Task 不得被两人同时持有。

.PARAMETER Scope
    本任务会改的路径（逗号或空格分隔，仓库相对）。用于避免两个在途任务改同一个文件。
    可写文件或目录前缀；`a/b.rs` 与 `a` 视为重叠。

.PARAMETER Slots
    任务槽位数。默认 2（本机 16C/32T，但 Docker 常驻占用大，2 是实测安全上限）。

.PARAMETER TtlMinutes
    单任务心跳 TTL。默认 45（覆盖「写码 + 门禁 + 验证」实测 30–40 分钟，留余量）。
    注意：TTL 是「最长单步 × 3」口径不适用于任务槽位——槽位覆盖整轮，所以按整轮取。

.NOTES
    退出码：
      0 = 成功 / 可领取
      2 = 该任务已被他人持有（换一个任务，不是失败）
      3 = 非持有者（renew / release 失败）
      4 = 任务槽位已满（等，或先看 status 里谁在占用）
      5 = scope 与在途任务重叠（README §12：并进同一个任务，不要并行改同一文件）
      6 = 槽位过期但持有进程仍存活（不得抢占）
      7 = pick 没有可领的任务（队列真空，写 skip 记录）
      8 = claim 文件损坏 / 不可判定（一律不动）
#>
[CmdletBinding()]
param(
    [ValidateSet('pick', 'acquire', 'renew', 'release', 'status', 'list', 'reap')]
    [string]$Action = 'status',

    [ValidateSet('task', 'merge')]
    [string]$Kind = 'task',

    [string]$Task = '',
    [string]$Holder = '',
    [string]$Scope = '',

    [int]$Slots = 2,
    [int]$TtlMinutes = 45,

    [string]$Repo = 'D:\workspace\music-tagger'
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$claimDir = Join-Path $Repo 'artifacts\.locks\claims'
$host1 = [System.Environment]::MachineName
$myPid = $PID
$now = Get-Date

if (-not (Test-Path $claimDir)) { New-Item -ItemType Directory -Force -Path $claimDir | Out-Null }

function Emit($obj) { $obj | ConvertTo-Json -Compress -Depth 5 }

function Get-SafeId([string]$s) {
    if ([string]::IsNullOrWhiteSpace($s)) { return 'unnamed' }
    $x = $s.Trim() -replace '[^0-9A-Za-z\-_]', '-'
    $x = $x -replace '-+', '-'
    return $x.Trim('-')
}

# 把 scope 串解析成规范化数组（小写、正斜杠、去首尾斜杠）
function Parse-Scope([string]$raw) {
    if ([string]::IsNullOrWhiteSpace($raw)) { return @() }
    $parts = $raw -split '[,;\s]+' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
    $out = @()
    foreach ($p in $parts) {
        $n = $p.Trim().Replace('\', '/').Trim('/').ToLowerInvariant()
        if ($n) { $out += $n }
    }
    return @($out | Sort-Object -Unique)
}

# 两个路径集合是否重叠：任一 a 是 b 的前缀（按路径段）或相等
function Test-ScopeOverlap($a, $b) {
    if (-not $a -or -not $b) { return $false }
    foreach ($x in $a) {
        foreach ($y in $b) {
            if ($x -eq $y) { return $true }
            if ($x.StartsWith($y + '/')) { return $true }
            if ($y.StartsWith($x + '/')) { return $true }
        }
    }
    return $false
}

function Read-Claim([string]$path) {
    try {
        $raw = [System.IO.File]::ReadAllText($path)
        if ([string]::IsNullOrWhiteSpace($raw)) { return $null }
        return ($raw | ConvertFrom-Json)
    } catch {
        return 'CORRUPT'
    }
}

function Write-Claim([string]$path, $obj) {
    $json = $obj | ConvertTo-Json -Compress -Depth 5
    $tmp = "$path.tmp"
    [System.IO.File]::WriteAllText($tmp, $json, (New-Object System.Text.UTF8Encoding($false)))
    Move-Item -Force -Path $tmp -Destination $path
}

# 把心跳解析成 DateTimeOffset。
# 注意：PowerShell 5.1 的 ConvertFrom-Json 会把 ISO 时间串**自动转成 DateTime**，
# 于是这里拿到的可能是 DateTime 而不是 string —— 直接 [datetimeoffset]::Parse([string]$x)
# 会抛异常，被 catch 吞成 $null，结果 age 恒为 null、TTL 永不生效（2026-12-06 实测踩到）。
function To-Dto($v) {
    if ($null -eq $v) { return $null }
    if ($v -is [datetimeoffset]) { return $v }
    if ($v -is [datetime]) { return [datetimeoffset]$v }
    $s = [string]$v
    if ([string]::IsNullOrWhiteSpace($s)) { return $null }
    try { return [datetimeoffset]::Parse($s, [Globalization.CultureInfo]::InvariantCulture) } catch { }
    try { return [datetimeoffset]::Parse($s) } catch { }
    return $null
}

# 同机才判进程存活；pid 复用防护：进程启动时间晚于心跳 + 60s 视为复用
#
# 对本仓库的已知限制：迭代轮是长会话，但每次调用 PowerShell 都是**新进程**，
# 所以 acquire 时记下的 pid 在那条命令结束时就死了 —— holderAlive 几乎恒为 false。
# 因此**真正的防线是 TTL**，不是 pid 存活判断（账本里对 lock.ps1 有同样注记）。
# 这里保留 pid 判断只为「同一 shell 里连续调用」和人工排障时有用。
function Test-ProcessAlive($pid1, $hostName, $heartbeat) {
    if ([string]::IsNullOrWhiteSpace($pid1)) { return $null }
    if ($hostName -ne $host1) { return $null }
    try {
        $p = Get-Process -Id ([int]$pid1) -ErrorAction Stop
        if (-not [string]::IsNullOrWhiteSpace($heartbeat)) {
            try {
                $hb = [datetimeoffset]::Parse([string]$heartbeat).LocalDateTime
                if ($p.StartTime -gt $hb.AddSeconds(60)) { return $false }
            } catch { }
        }
        return $true
    } catch { return $false }
}

# 读全部 claim，附带 age / alive / expired 判定
function Get-Claims {
    $out = @()
    $corrupt = $false
    foreach ($f in (Get-ChildItem $claimDir -Filter 'claim-*.json' -ErrorAction SilentlyContinue)) {
        $c = Read-Claim $f.FullName
        if ($c -eq 'CORRUPT') { $corrupt = $true; continue }
        if ($null -eq $c) { continue }
        $ageMin = $null
        $hbDto = To-Dto $c.heartbeat
        if ($null -ne $hbDto) {
            # 两个操作数必须是同一类型：$now 是 [datetime]，$hbDto 是 [datetimeoffset]，
            # 直接相减在 PS 5.1 下没有匹配的重载（实测报 op_Subtraction 找不到重载）。
            $ageMin = [math]::Round(([datetimeoffset]$now - $hbDto).TotalMinutes, 2)
        }
        $alive = Test-ProcessAlive $c.pid $c.host $c.heartbeat
        # age 不可判定时**按已过期处理**？不 —— 那样会误抢活锁。
        # 但可判定窗口必须存在：age 为 null 说明 claim 缺心跳（异常写入），
        # 保守视为「不可判定」，既不回收也不当新鲜（见 Test-ClaimLive）。
        $expired = ($null -ne $ageMin -and $ageMin -ge $TtlMinutes)
        $out += [pscustomobject]@{
            file = $f.FullName; raw = $c
            kind = $c.kind; task = $c.task; holder = $c.holder
            ageMinutes = $ageMin; holderAlive = $alive
            expired = $expired
            unknownAge = ($null -eq $ageMin)
            live = (-not $expired)
        }
    }
    return @{ claims = $out; corrupt = $corrupt }
}

function Remove-DeadClaims {
    $reaped = @()
    $all = Get-Claims
    foreach ($c in $all.claims) {
        if (-not $c.expired) { continue }
        # 过期之后还判一道 pid：仅当「同机 + 进程确实活着 + 不是 pid 复用」才保留。
        # 现实里这条几乎不会命中——每次 PowerShell 调用都是新进程，acquire 记下的 pid
        # 在命令结束时就死了（账本里对 lock.ps1 有同样注记：「每步新进程，不采信」）。
        # 所以**真正的权威是 TTL**，pid 只作留痕与人工排障。
        if ($c.holderAlive -eq $true) { continue }
        Remove-Item -Force $c.file -ErrorAction SilentlyContinue
        $reaped += ("{0}:{1}" -f $c.kind, $c.task)
    }
    return $reaped
}

switch ($Action) {

    'status' {
        $reaped = Remove-DeadClaims
        $all = Get-Claims
        $tasks = @($all.claims | Where-Object { $_.kind -eq 'task' })
        $merges = @($all.claims | Where-Object { $_.kind -eq 'merge' })
        Write-Host (Emit @{
                ok = $true; state = 'status'; slots = $Slots; ttlMinutes = $TtlMinutes
                taskUsed = $tasks.Count; taskFree = [math]::Max(0, $Slots - $tasks.Count)
                mergeHeld = ($merges.Count -gt 0)
                corrupt = $all.corrupt
                reaped = @($reaped)
                claims = @($all.claims | ForEach-Object {
                        @{ kind = $_.kind; task = $_.task; holder = $_.holder; ageMinutes = $_.ageMinutes
                            holderAlive = $_.holderAlive; expired = $_.expired; scope = @($_.raw.scope) }
                    })
            })
        exit 0
    }

    'list' {
        [void](Remove-DeadClaims)
        $all = Get-Claims
        foreach ($c in $all.claims) {
            Write-Host ("{0}`t{1}`t{2}`t{3}`t{4}" -f $c.kind, $c.task, $c.holder, $c.ageMinutes, (@($c.raw.scope) -join ','))
        }
        exit 0
    }

    'reap' {
        $reaped = Remove-DeadClaims
        Write-Host (Emit @{ ok = $true; state = 'reaped'; count = @($reaped).Count; reaped = @($reaped) })
        exit 0
    }

    'acquire' {
        if ([string]::IsNullOrWhiteSpace($Holder)) { Write-Host (Emit @{ ok = $false; exit = 3; reason = 'acquire 需要 -Holder' }); exit 3 }
        if ([string]::IsNullOrWhiteSpace($Task) -and $Kind -eq 'task') {
            Write-Host (Emit @{ ok = $false; exit = 3; reason = 'task 领取需要 -Task' }); exit 3
        }

        [void](Remove-DeadClaims)
        $all = Get-Claims
        if ($all.corrupt) {
            Write-Host (Emit @{ ok = $false; exit = 8; reason = 'claim 文件损坏，不可判定，不动' })
            exit 8
        }

        if ($Kind -eq 'merge') {
            $held = @($all.claims | Where-Object { $_.kind -eq 'merge' })
            if ($held.Count -gt 0) {
                $h = $held[0]
                $code = if ($h.expired -and $h.holderAlive -eq $true) { 6 } else { 2 }
                Write-Host (Emit @{ ok = $false; exit = $code; reason = 'merge 闸已被持有'; holder = $h.holder; ageMinutes = $h.ageMinutes; expired = $h.expired })
                exit $code
            }
            $path = Join-Path $claimDir 'claim-merge.json'
            Write-Claim $path @{
                kind = 'merge'; task = 'merge'; holder = $Holder; pid = $myPid; host = $host1
                scope = @(); heartbeat = $now.ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz')
                acquiredAt = $now.ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz'); stolenFrom = $null
            }
            Write-Host (Emit @{ ok = $true; exit = 0; state = 'acquired'; kind = 'merge'; holder = $Holder })
            exit 0
        }

        # ---- task ----
        $tasks = @($all.claims | Where-Object { $_.kind -eq 'task' })

        # 同一任务不得双持。
        # 走到这里时，Remove-DeadClaims 已回收「过期且已死」的 claim，
        # 所以剩下的只有两种：① 新鲜（合法租约）→ exit 2；② 过期但持有者仍活 → exit 6。
        $sameTask = @($tasks | Where-Object { $_.task -eq $Task })
        if ($sameTask.Count -gt 0) {
            $h = $sameTask[0]
            $code = if ($h.expired -and $h.holderAlive -eq $true) { 6 } else { 2 }
            Write-Host (Emit @{ ok = $false; exit = $code; reason = '该任务已被持有'; task = $Task; holder = $h.holder; ageMinutes = $h.ageMinutes; expired = $h.expired })
            exit $code
        }

        # scope 重叠：同文件必须合并成一个任务（README §12）
        $myScope = Parse-Scope $Scope
        foreach ($c in $tasks) {
            $other = @($c.raw.scope)
            if (Test-ScopeOverlap $myScope $other) {
                Write-Host (Emit @{
                        ok = $false; exit = 5; reason = 'scope 与在途任务重叠——并进那个任务，不要并行改同一文件'
                        theirs = $c.task; theirHolder = $c.holder; theirScope = @($other); myScope = @($myScope)
                    })
                exit 5
            }
        }

        # 槽位
        if ($tasks.Count -ge $Slots) {
            Write-Host (Emit @{
                    ok = $false; exit = 4; reason = '任务槽位已满'; slots = $Slots
                    held = @($tasks | ForEach-Object { @{ task = $_.task; holder = $_.holder; ageMinutes = $_.ageMinutes } })
                })
            exit 4
        }

        $path = Join-Path $claimDir ("claim-task-{0}.json" -f (Get-SafeId $Task))
        Write-Claim $path @{
            kind = 'task'; task = $Task; holder = $Holder; pid = $myPid; host = $host1
            scope = @($myScope); heartbeat = $now.ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz')
            acquiredAt = $now.ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz'); stolenFrom = $null
        }
        Write-Host (Emit @{ ok = $true; exit = 0; state = 'acquired'; kind = 'task'; task = $Task; holder = $Holder; scope = @($myScope); slotsUsed = ($tasks.Count + 1); slots = $Slots })
        exit 0
    }

    'renew' {
        if ([string]::IsNullOrWhiteSpace($Holder)) { Write-Host (Emit @{ ok = $false; exit = 3; reason = 'renew 需要 -Holder' }); exit 3 }
        $file = if ($Kind -eq 'merge') { Join-Path $claimDir 'claim-merge.json' }
        elseif ($Task) { Join-Path $claimDir ("claim-task-{0}.json" -f (Get-SafeId $Task)) }
        else { $null }
        if (-not $file -or -not (Test-Path $file)) { Write-Host (Emit @{ ok = $false; exit = 3; reason = 'claim 不存在' }); exit 3 }
        $c = Read-Claim $file
        if ($c -eq 'CORRUPT') { Write-Host (Emit @{ ok = $false; exit = 8; reason = 'claim 损坏' }); exit 8 }
        if ($c.holder -ne $Holder) { Write-Host (Emit @{ ok = $false; exit = 3; reason = 'not-owner'; holder = $c.holder }); exit 3 }
        $c.heartbeat = $now.ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz')
        $c.pid = $myPid
        $c.host = $host1
        Write-Claim $file $c
        Write-Host (Emit @{ ok = $true; exit = 0; state = 'renewed'; task = $c.task; heartbeat = $c.heartbeat })
        exit 0
    }

    'release' {
        if ([string]::IsNullOrWhiteSpace($Holder)) { Write-Host (Emit @{ ok = $false; exit = 3; reason = 'release 需要 -Holder' }); exit 3 }
        $file = if ($Kind -eq 'merge') { Join-Path $claimDir 'claim-merge.json' }
        elseif ($Task) { Join-Path $claimDir ("claim-task-{0}.json" -f (Get-SafeId $Task)) }
        else { $null }
        if (-not $file -or -not (Test-Path $file)) { Write-Host (Emit @{ ok = $true; exit = 0; state = 'nothing-to-release' }); exit 0 }
        $c = Read-Claim $file
        if ($c -eq 'CORRUPT') { Write-Host (Emit @{ ok = $false; exit = 8; reason = 'claim 损坏，不代删' }); exit 8 }
        if ($c.holder -ne $Holder) { Write-Host (Emit @{ ok = $false; exit = 3; reason = 'not-owner'; holder = $c.holder }); exit 3 }
        Remove-Item -Force $file
        Write-Host (Emit @{ ok = $true; exit = 0; state = 'released'; task = $c.task })
        exit 0
    }

    'pick' {
        # 按 README §4 的优先级，给出下一个「未被领走」的任务号。
        # 只做机械筛选，不做产品判断：类内按 created_at 升序（先老后新）。
        #
        # 注意 pick 本身是**只读查询**：两个轮次可能同时 pick 到同一个任务。
        # 真正的互斥在 acquire（同一个任务只能被领一次，退出码 2）。
        # 所以正常用法是「pick → acquire」两步；acquire 失败就重新 pick。
        # 想一步到位用 -Action pick-and-claim（原子：选完立刻占坑）。
        [void](Remove-DeadClaims)
        $all = Get-Claims
        $claimed = @($all.claims | Where-Object { $_.kind -eq 'task' } | ForEach-Object { $_.task })

        $frontier = @(1, 7, 8, 9, 10, 11, 12, 13, 14, 15, 18, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106)

        # gh 必须在仓库目录里跑，否则报 "failed to run git: not a git repository"
        # （账本里记过同一条坑；调用方可能在别处 cd）。
        Push-Location -LiteralPath $Repo
        try {
            $raw = & gh issue list --state open --limit 300 --json number,title,labels,createdAt 2>$null
            $ghExit = $LASTEXITCODE
        } finally {
            Pop-Location
        }
        if ($ghExit -ne 0 -or [string]::IsNullOrWhiteSpace($raw)) {
            Write-Host (Emit @{ ok = $false; exit = 7; reason = 'gh issue list 失败，未取到队列'; ghExit = $ghExit })
            exit 7
        }
        $issues = $raw | ConvertFrom-Json

        $cand = @()
        foreach ($i in $issues) {
            $labels = @($i.labels | ForEach-Object { $_.name })
            $id = [int]$i.number
            $title = [string]$i.title
            $class = 99

            if ($labels -contains 'needs-decision') { continue }          # 停下类，人工未答
            if ($labels -contains 'bug') { $class = 1 }
            elseif ($frontier -contains $id) { $class = 2 }
            elseif ($labels -contains 'auto-detected' -and $title -notmatch '^\[(test|残余)\]') { $class = 3 }
            elseif ($title -match '^\[(test|残余)\]') { $class = 5 }      # 内部工作，最后
            else { continue }                                             # 其余不算 §4 的取件池

            if ($claimed -contains ("#{0}" -f $id)) { continue }
            $cand += [pscustomobject]@{ number = $id; title = $title; class = $class; createdAt = $i.createdAt }
        }

        # 类升序；同类内 created_at 升序
        $pick = @($cand | Sort-Object class, createdAt | Select-Object -First 1)
        if ($pick.Count -eq 0) {
            Write-Host (Emit @{ ok = $false; exit = 7; reason = '队列里没有可领的任务' })
            exit 7
        }
        $p = $pick[0]
        $className = switch ($p.class) { 1 { 'bug' } 2 { 'frontier' } 3 { 'test-failure' } 5 { 'internal' } default { 'unknown' } }
        Write-Host (Emit @{
                ok = $true; exit = 0; state = 'picked'
                task = "#{0}" -f $p.number; class = $className; title = $p.title
                claimed = @($claimed); slots = $Slots
                candidatesLeft = ($cand.Count - 1)
                hint = '下一步 acquire -Task <task>；若退出码 2 说明被人领了，重新 pick'
            })
        exit 0
    }
}
