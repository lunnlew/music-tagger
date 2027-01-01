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
      3 = 非持有者 / 参数不足（renew / release 缺 -Task 且非 -Kind merge、或缺 -Holder；acquire 缺参同）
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

    # 任务槽位的 TTL。覆盖「写码 + 门禁 + 验证」实测 30–40 分钟，留余量。
    [int]$TtlMinutes = 45,

    # 合并闸的独立 TTL。合并只覆盖 push / 开 PR / squash merge / 复验，几分钟量级。
    # **必须与任务 TTL 分开**：共用一个值会让合并闸的短 TTL 去回收活着的任务 claim。
    [int]$MergeTtlMinutes = 10,

    # guard 文件多久算陈旧。正常路径 ≪ 1 秒；30 秒既能从崩溃恢复，又不误清正常竞争。
    [int]$GuardStaleSeconds = 30,

    # pick 的 issue 数据来源：给一个 JSON 文件路径就**完全不联网**（测试用）。
    #
    # 为什么需要：pick 原本只走 `gh issue list`，于是它的分类逻辑（哪张单进第几类、
    # 哪张单被静默丢弃）**无法在任何测试里被断言** —— 2026-12-06 的 `else { continue }`
    # 把 enhancement 单永久丢掉就是因此没被发现：套件 57 条全绿，因为它们一次都没碰 pick。
    # 有这条注入点，claim.test.ps1 才能用固定夹具钉住分类结果。
    # 生产路径不传它，行为完全不变。
    [string]$IssuesFile = '',

    [string]$Repo = '<LOCAL_WORK>\music-tagger'
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

# 按 kind 生效的 TTL。Get-Claims 用它判定每条 claim 是否过期。
$TaskTtl  = $TtlMinutes
$MergeTtl = $MergeTtlMinutes
# $GuardStaleSeconds 已在 param 中定义（可被调用方覆盖，便于测试与排障）。

# task 标识一律归一化为小写再比较（#598 R6）。
#
# 症状：`release -Task '#t1'` 对已持有的 `#T1` 返回 0 `nothing-to-release` —— 用户以为
# 释放了，claim 其实一直残留到 TTL 到期（45 分钟内同 scope 的任务都被 exit 5 挡住）。
# 任务号本身不区分大小写（issue 号 `#598` 与 `#598` 是同一个），所以比较必须归一化。
# 归一化在算文件名之前发生，所以 claim 文件里的 task 与文件名都统一为小写（同一条 claim 只有一个文件名）。
$Task = $Task.Trim().ToLowerInvariant()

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
    $x = $x.Trim('-')
    # 仅靠字符替换会让不同的 task 映射到同一个文件名：
    # "#13/align.rs" 与 "#13/align-rs" 都变成 "13-align-rs"，
    # 于是第二个 acquire 静默覆盖第一个的 claim，第一个持有者的 scope 失去保护
    # （2026-12-06 验证会话实测：两次 acquire 都 exit 0，只剩一个文件）。
    # 加一个短哈希后缀（取自原始串）保证不同 task => 不同文件。
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($s.Trim()))
        $hex = -join ($bytes[0..3] | ForEach-Object { $_.ToString('x2') })
    } finally { $sha.Dispose() }
    if ([string]::IsNullOrWhiteSpace($x)) { return $hex }
    return ("{0}-{1}" -f $x, $hex)
}

# 一个 scope token 是否**不指向任何仓库内路径**：`.`、`./`、`/`，或含 `..` 段。
#
# 为什么必须拦（#657 R1）：`-Scope .` 解析后是 `"."`（非空 ⇒ 过得了「缺 -Scope ⇒ exit 3」
# 的守卫），但 `Test-ScopeOverlap` 是按路径段做前缀比较：`"."` 与 `web/src/a.tsx`
# 既不相等、也不是彼此的前缀 ⇒ 判不重叠。于是两条任务各用 `-Scope .` 就能并行改同一个
# 文件，与 #628 要堵的「不声明范围」是**同一后果**，只是入口换成了「非空但无意义」的 token。
#
# 口径：**显式报错（exit 3）**，不是静默丢弃。丢弃会留下一条看起来正常、实际保护不到任何
# 文件的 claim；而 `crates/../web/a.tsx` 折叠后指向的是**另一个**真实路径，
# 静默改写比拒绝更危险。
function Test-IllegalScopeToken([string]$token) {
    if ([string]::IsNullOrWhiteSpace($token)) { return $true }
    # 先按 `/` 切段并丢掉空段与 `.` 段（`./a/b`、`a/./b` 都是正常写法）。
    $segs = @(($token.Trim().Replace('\', '/')) -split '/' | Where-Object { $_ -ne '' -and $_ -ne '.' })
    if ($segs.Count -eq 0) { return $true }                        # `.` / `./` / `/` ⇒ 不指向任何路径
    foreach ($s in $segs) { if ($s -eq '..') { return $true } }    # 逃出仓库根，无法与仓库内路径比较
    return $false
}

# 把 scope 串解析成规范化数组（小写、正斜杠、去首尾斜杠）
function Parse-Scope([string]$raw) {
    if ([string]::IsNullOrWhiteSpace($raw)) { return @() }
    $parts = $raw -split '[,;\s]+' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
    $out = @()
    foreach ($p in $parts) {
        # 无意义 token 一律不进 scope 数组（acquire 端另有显式 exit 3，见那里的注释）。
        if (Test-IllegalScopeToken $p) { continue }
        $n = $p.Trim().Replace('\', '/')
        # 归一化路径：去掉 ./ 与前导斜杠、折叠重复斜杠，再小写。
        # 不处理 "./" 会导致 "./vtmp/zz.rs" 与 "vtmp/zz.rs" 被判为不重叠，
        # 两个任务于是能同时改同一个文件（2026-12-06 验证会话实测 exit 0）。
        $n = $n -replace '^(\./)+', ''
        $n = $n.Trim('/')
        $n = $n -replace '/{2,}', '/'
        $n = $n.ToLowerInvariant()
        # 去掉路径内的 /./ 段
        $n = $n -replace '/\./', '/'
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

# 读一条 claim 的 scope，**一律**规范化成「元素非空」的数组。
#
# 为什么不能直接 `@($c.raw.scope)`（#657 R2）：PS 5.1 里 `@($null).Count` 是 **1**，不是 0。
# claim JSON 里**根本没有** `scope` 键时，`$c.raw.scope` 就是 $null ⇒ `@($null).Count -eq 1`
# ⇒ 既不触发「空 scope ⇒ 保守判重叠」那条（判据是 Count -eq 0），也匹配不上任何路径
# （`Test-ScopeOverlap` 里 `$y` 是 $null 时两边前缀都不成立）⇒ 静默放行，
# 与 #628 要堵的「不声明范围」同一后果。归一化集中在这里，重叠判定与 status 展示才不会各写一份。
function Get-ClaimScope($claim) {
    if ($null -eq $claim -or $null -eq $claim.raw) { return @() }
    $s = $claim.raw.scope
    if ($null -eq $s) { return @() }
    return @($s | Where-Object { $null -ne $_ -and -not [string]::IsNullOrWhiteSpace([string]$_) })
}

# issue → README §4 的类别号。**纯函数**（不联网、不读盘），这样测试能逐类断言。
#
# 返回 1 / 2 / 3 / 5；返回 $null 表示「停下类」（needs-decision 人工未答，不该被领取）。
#
# 为什么抽出来：原先是 pick 分支里的一串 if/elseif，只有 `gh` 联网才跑得到，
# 于是它的正确性**没有任何测试覆盖**。后果是 2026-12-06 实测到的：
# `else { continue }` 把标签只有 `enhancement` 的 4 张 open 单（含 P1 的 #494）
# 永久丢出队列，而套件 57 条全绿——因为它一次都没碰过 pick。
function Get-IssueClass {
    param($Labels, [int]$Id, [string]$Title, $Frontier, $Body = '')

    $labels = @($Labels)
    if ($labels -contains 'needs-decision') { return $null }          # 停下类，人工未答

    # **父单 tracker：只当切片源，永远不被直接领取**（2026-12-08，见 README §4.1）。
    #
    # 为什么用标签而不是「≥3 条验收」这类启发式（验证会话抓到的反例）：
    #   启发式对「主文件 + 必要时备选」这种写法不可判，而且**会撞上它自己产出的切片**
    #   （#792–#795 各 3–4 条验收，会被误判成 tracker ⇒ 切片永远取不到）。
    #   标签是显式的、可被机器读的，且由切片的动作（而非猜测）维护。
    #
    # 为什么必须挡（2026-12-08 实测）：frontier 编号单在第 2 类的排序里**最老**，
    #   于是 #1/#9/#13/#15 每轮都排第一 ⇒ 一轮做不完 ⇒ TTL 回收 ⇒ 退化去做残余，
    #   一整天没有一轮真正落产品变更。挡掉之后 pick 会先给已切好的 `ready-for-agent` 切片。
    #
    # 它们仍然留在队列里（本函数只决定「推不推荐」，不删单）：
    #   每轮先看 `gh issue list --label ready-for-agent --state open`；
    #   空了就把一张 tracker 剩下的验收项切成 ≤45 min 的窄切片。
    if ($labels -contains 'tracker') { return $null }                 # 父单：切片源，不直接领

    # 超大父单**先切片、不被直接领取**：返回 $null 让它留在队列里但不推荐。
    #
    # 为什么（2026-12-06 实测）：修好「静态丢弃」后，class 2 里最老的是 #1 #7 #8
    # （2026-11-27 的顶层 spec 单，正文没有指向任何子单）。这类单没有可验收的边界，
    # 领了就是「做什么由自己定义」，45 分钟必然做不完 → TTL 到期被回收 → 任务丢失。
    # 它们本来就应该被拆成窄切片再领（§4.1 的「frontier issue 的窄切片」）。
    #
    # 判据刻意保守，只挡「明确的父单」：
    #   - frontier 编号 **且** 正文里没有任何 `#N` 子单引用（有子单引用说明已有切片）；
    #   - 标题以 `Spec:` / `spec:` 开头（顶层规格单）。
    # 分不清的一律**不挡**：宁可多推荐一张，也不要因为猜错而让活消失。
    if ($Frontier -contains $Id) {
        $isSpecTitle = $Title -match '^(Spec|spec)\s*[:：]'
        # 子单引用要能看见**一位数**编号（#7 / #8），否则 Spec 单里写「见 #7」会被当成无子单。
        # 同时**剔除正文里对自身的引用**（注释原先这么说、代码没做，2026-12-06 验证抓出：
        # 正文写「本单 #1」会被当成有子单 → 该挡的没挡 → 派发出去做不完）。
        # 自引用形态：#1 / #01 / #001，后面不能紧跟更多数字（避免 #15 里的 #1 误伤）。
        $selfRef = '#0*' + $Id + '\b'
        $bodyNoSelf = [regex]::Replace([string]$Body, $selfRef, ' ')
        $hasChildRef = ([regex]::Matches($bodyNoSelf, '#\d{1,4}\b')).Count -gt 0
        if ($isSpecTitle -and -not $hasChildRef) { return $null }
    }

    # README §4 的五类，按顺序。
    # 注意 §4 第 4 类是「needs-decision 已被人工答复、答复明确可执行」——
    # 这类单被人答完后会被改成 ready-for-agent / enhancement，不该被永久漏掉。
    if ($labels -contains 'bug') { return 1 }
    if ($Frontier -contains $Id) { return 2 }
    if ($labels -contains 'ready-for-agent') { return 2 }
    if ($labels -contains 'auto-detected' -and $Title -notmatch '^\[(test|残余)\]') { return 3 }
    if ($Title -match '^\[(test|残余)\]') { return 5 }      # 内部工作，最后
    # 兜底：**任何**还开着的单都必须有一个归属类，不许静默丢弃。
    #
    # 为什么加这条（2026-12-06 实测）：上次「支持 ready-for-agent」的修复只覆盖了
    # 被打上该标签的单，可 `enhancement` 或**无标签**的单仍落到 `else { continue }`
    # 被丢掉。当时 4 张 open 单因此**永远选不出来**：
    #   #216（已于 PR #465 落地）、#485（移动端 390，单内自注非近期目标）、
    #   #491（已于 PR #570 落地）、#494（P1，验收 2 未落地 —— 真产品活）。
    # 后果是双向的：真活取不到，做完的单也没人复核关闭，队列看起来全是死单。
    #
    # 分流口径：
    #   - `enhancement` / `feature` / `improvement` 是**产品能力**，归第 2 类，
    #     与 frontier / ready-for-agent 同级（它们本来就是同一类东西）。
    #     #494 就是这种：P1 产品活，只因标签不是 ready-for-agent 就被丢了。
    #   - 其余未知形态归第 5 类（内部工作 / 待归类），排在最后：
    #     不抢产品活的优先级，但**至少能被 pick 出来复核**，而不是从队列里消失。
    if ($labels -contains 'enhancement' -or $labels -contains 'feature' -or $labels -contains 'improvement') { return 2 }
    return 5
}

# 找到某个 (kind, task) 对应的 claim 文件路径 —— **靠内容匹配，不靠文件名推导**。
#
# 为什么不能用「反推文件名」（#597）：
#   renew / release 原先是 `Join-Path $claimDir ("claim-task-{0}.json" -f (Get-SafeId $Task))`。
#   文件名规则一旦变化（2026-12-06 给 Get-SafeId 加哈希后缀就是为了不撞名），
#   **改之前写下的在途 claim 就再也找不到**：renew 一律 exit 3「claim 不存在」，
#   而 status / list（遍历目录，不靠文件名）照样把它列出来 —— 症状极其隐蔽。
#   后果：持有者以为续上了，心跳却停在旧值，45 分钟后被 Remove-DeadClaims 回收，
#   任务被别的轮次抢走（acquire 的「同一任务不得双持」随之失效）。
#
# 列出 claim 目录里**真正的 claim 文件**，排除 Write-Claim 落盘途中的临时文件。
#
# 为什么不能只靠 `-Filter 'claim-*.json'`（#617 R2）：临时名是 `"$path.tmp.$myPid"`，
# 即 `claim-task-x.json.tmp.1234`。Windows 通配符要求以 `.json` **结尾**，所以当前命名
# 恰好落在过滤之外 —— 那是**命名巧合**，不是契约。一旦临时名改成 `claim-task-x.tmp.json`
# （同样以 `.json` 结尾），通配符就会把半截 JSON 当 claim 读 → 整个目录 exit 8，
# 在那几毫秒里所有轮次的 acquire / renew 全被卡住。
# 所以这里把「是不是临时文件」从文件名结尾解耦成显式判据：名字里出现 `.tmp.` 一律跳过。
function Get-ClaimFiles {
    if (-not (Test-Path $claimDir)) { return @() }
    $all = @(Get-ChildItem $claimDir -Filter 'claim-*' -ErrorAction SilentlyContinue)
    # 目录必须排除：PS 5.1 的 `Get-ChildItem -Filter` 会把**名字像 claim 的目录**也列出来，
    # 而 ReadAllText 读目录必抛 -> 整个目录被判「损坏」（exit 8），把所有轮次一起卡住。
    # 真实场景不是假想：`claim-merge.json` 若因崩溃留下同名目录（或测试里故意造一个），
    # 就会变成「永远领不到任务」。#598 R9 的用例就是用它验证「写失败不静默成功」。
    return @($all | Where-Object { -not $_.PSIsContainer -and $_.Name -notlike '*.tmp.*' -and $_.Name -like '*.json' })
}

# 现在改成遍历 + 按内容匹配（Get-Claims 本来就已经读出每条的 kind / task）。
# claim 目录常态只有 2–3 个文件，遍历开销可以忽略。
# 返回 $null 表示不存在；返回 'CORRUPT' 表示目录里有读不出来的 claim（调用方按 exit 8 处理）。
function Find-ClaimFile([string]$kind1, [string]$task1) {
    if (-not (Test-Path $claimDir)) { return $null }
    $corrupt = $false
    # 先扫完全部真实 claim：目标存在就返回它，**不要因为先撞见一个损坏文件就提前报 CORRUPT**
    # （#617 R3：目录里有一个坏文件不该把持有者卡到 TTL 到期）。
    foreach ($f in (Get-ClaimFiles)) {
        $c = Read-Claim $f.FullName
        if ($c -eq 'CORRUPT') { $corrupt = $true; continue }
        if ($null -eq $c) { continue }
        if ($c.kind -ne $kind1) { continue }
        # merge 闸是全局唯一的一条，不看 task 字段（历史文件里 task 可能是 'merge'）。
        if ($kind1 -eq 'merge') { return $f.FullName }
        # 大小写不敏感：#598 R6 —— `release -Task '#t1'` 曾对 `#T1` 回 nothing-to-release。
        if (([string]$c.task).Trim().ToLowerInvariant() -eq ([string]$task1).Trim().ToLowerInvariant()) { return $f.FullName }
    }
    if ($corrupt) { return 'CORRUPT' }
    return $null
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
    $tmp = "$path.tmp.$myPid"
    [System.IO.File]::WriteAllText($tmp, $json, (New-Object System.Text.UTF8Encoding($false)))
    try {
        Move-Item -Force -Path $tmp -Destination $path -ErrorAction Stop
    } catch {
        # 并发 Move-Item -Force 在本机偶发 IOException（目标被另一进程短暂持有）。
        # 重试几次；仍失败就抛出，由调用方按「不可判定」处理，不要静默吞掉。
        $ok = $false
        for ($i = 0; $i -lt 5; $i++) {
            Start-Sleep -Milliseconds 40
            try { Move-Item -Force -Path $tmp -Destination $path -ErrorAction Stop; $ok = $true; break } catch { }
        }
        if (-not $ok) { Remove-Item -Force $tmp -ErrorAction SilentlyContinue; throw }
    }
}

# ---- 原子原语 ----
#
# 旧实现是「先读全部 claim 判断能不能领，再写自己的 claim」（check-then-act），
# 两个进程之间没有原子性：验证会话实测两个并发 acquire -Kind merge 有 14/20 轮都拿到闸，
# 两个并发同 scope 的 acquire 12/12 轮都成功。那正是这次改动的核心保证，必须修。
#
# 修法：用**文件独占创建**（CreateNew）当互斥原语，它由操作系统保证原子。
#   - 全局互斥用一把 guard 锁文件；拿不到就短暂重试，超时则报「忙」。
#   - 整个「读 → 判断 → 写」放进 guard 临界区，于是对并发进程是原子的。

$guardPath = Join-Path $claimDir '.guard'

function Enter-CriticalSection {
    param([int]$TimeoutMs = 15000)
    $deadline = (Get-Date).AddMilliseconds($TimeoutMs)
    while ((Get-Date) -lt $deadline) {        try {
            # FileMode::CreateNew 是原子的：已存在就抛，不会覆盖。
            $fs = [System.IO.File]::Open($guardPath, [System.IO.FileMode]::CreateNew,
                [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)
            try {
                $b = [System.Text.Encoding]::UTF8.GetBytes(("{0}|{1}|{2}" -f $myPid, $host1, (Get-Date).ToString('o')))
                $fs.Write($b, 0, $b.Length)
                $fs.Flush()
            } finally { $fs.Close() }
            return $true
        } catch {
            # 已有 guard。判断它是否陈旧 —— **只依赖 mtime，不解析内容**。
            #
            # 曾经的实现去 parse guard 里的 pid 和时间戳，一旦内容不可解析
            # （0 字节 / 半截 / 垃圾），解析在「判定陈旧之前」抛异常并被内层 catch 吞掉，
            # 于是 guard 永远不会被删除：之后每一个 acquire 都等满超时后 exit 1，
            # 且没有任何路径能自愈（status/reap 都不看 guard）。
            # 实测：0 字节 guard 让连续两次 acquire 各卡 15.5s，第三次照样卡。
            # 那就是「自动化从此永远领不到任务」。
            #
            # mtime 永远可读，所以改用它做权威判据；内容只在能解析时作为附加线索。
            #
            # 两级阈值：
            #   GuardStaleSeconds（默认 30s）= 绝对的硬阈值，任何 guard 超过它都清。
            #   UnparseableGraceSeconds（默认 3s）= 「内容不可解析」时的软阈值。
            #     正常临界区 <1s，所以一个 3 秒还不可解析的 guard 必然是崩在写一半的残骸，
            #     不必等满 30 秒（那会让单次 acquire 白等 15 秒超时）。
            $stale = $false
            $unparseableGraceSeconds = 3
            try {
                $lm = (Get-Item -LiteralPath $guardPath -ErrorAction Stop).LastWriteTime
                $age = ((Get-Date) - $lm).TotalSeconds

                # mtime 在未来（时钟回拨 / NTP 跳变 / 跨机器时区）时 $age 为负。
                # 负 age 会让下面所有 `-gt` 判据全部为假 → guard 永不回收 → 退回死锁。
                # （第 3 轮验证实测：mtime +1h 时 acquire exit=1 卡 15.5s，比修复前更差。）
                # 结论：负 age 视为不可信，直接按陈旧处理。
                if ($age -lt 0) { $stale = $true }
                elseif ($age -gt $GuardStaleSeconds) { $stale = $true }

                # 内容不可解析 + 已存在超过 grace => 崩在写一半的残骸，判定陈旧
                if (-not $stale -and $age -gt $unparseableGraceSeconds) {
                    $parseable = $false
                    try {
                        $raw = [System.IO.File]::ReadAllText($guardPath)
                        $parts = $raw.Split('|')
                        if ($parts.Length -ge 3 -and $null -ne (To-Dto $parts[2])) { $parseable = $true }
                    } catch { $parseable = $false }
                    if (-not $parseable) { $stale = $true }
                }
            } catch {
                # 拿不到 mtime 说明 guard 刚被删掉（正常竞争），下一轮 CreateNew 会成功
            }

            # 内容可解析且持锁进程确实死了，也视为陈旧（能更快恢复）。
            # 注意：**不用 guard 内容里的时间戳做判据** —— 那是持锁进程自己写的时间，
            # 只用于留痕；陈旧与否一律以文件 mtime 为准，否则残留一个内容写着远古时间的
            # guard 就会让任何 acquire 立刻抢锁（内容可伪造，mtime 由文件系统维护）。
            if (-not $stale) {
                try {
                    $raw = [System.IO.File]::ReadAllText($guardPath)
                    $parts = $raw.Split('|')
                    if ($parts.Length -ge 3) {
                        $gPid = [int]$parts[0]
                        $alive = $false
                        try { $null = Get-Process -Id $gPid -ErrorAction Stop; $alive = $true } catch { $alive = $false }
                        # 持锁进程已死 + guard 已存在 >2 秒（排除刚创建还没写完 pid 的窗口）
                        if (-not $alive -and $age -gt 2) { $stale = $true }
                    }
                } catch {
                    # 内容不可解析：不做任何判断，交由上面的 mtime 结论
                }
            }

            if ($stale) {
                Remove-Item -Force $guardPath -ErrorAction SilentlyContinue
            }
            Start-Sleep -Milliseconds (Get-Random -Minimum 20 -Maximum 80)
        }
    }

    # 走到这里说明等满 TimeoutMs 仍未拿到 guard。
    #
    # 这里**故意不做「兜底清 guard」**：循环内的 grace 判定已经覆盖了所有可回收情形
    # （不可解析且 >3s 的 guard 在循环里就会被清掉，而超时窗口 15s 远大于 3s）。
    # 曾经加过一段「超时后再判一次 2s 并重试」的兜底，第 3 轮验证用反例证明它是
    # 死代码（整段删掉行为完全一致：0 字节 guard 仍 665ms 恢复），且带一个未测试的
    # 第二阈值，容易与循环内的 3s 混淆。删掉，只保留一条被测过的路径。
    #
    # 残留的 guard 仍有官方出口：`-Action reap`（见 reap 分支）。
    return $false
}

function Exit-CriticalSection {
    Remove-Item -Force $guardPath -ErrorAction SilentlyContinue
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
    foreach ($f in (Get-ClaimFiles)) {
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
        # 按 kind 取各自的 TTL，不要用调用者传入的单一 $TtlMinutes 判所有 claim。
        # 否则用文档里的合并闸命令（-TtlMinutes 10）会拿 10 分钟去量 45 分钟的任务槽位，
        # 把**活着的**任务 claim 当成过期删掉，持有者的 scope 随之失去保护
        # （2026-12-06 验证会话实测：两个 15 分钟前的活 claim 被删，之后别人可领同一 scope）。
        $effTtl = if ($c.kind -eq 'merge') { $MergeTtl } else { $TaskTtl }
        if ($null -ne $ageMin) { $expired = ($ageMin -ge $effTtl) } else { $expired = $false }
        $out += [pscustomobject]@{
            file = $f.FullName; raw = $c
            kind = $c.kind; task = $c.task; holder = $c.holder
            ageMinutes = $ageMin; holderAlive = $alive
            expired = $expired
            ttlUsed = $effTtl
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
                ok = $true; state = 'status'; slots = $Slots
                ttlMinutes = $TaskTtl; mergeTtlMinutes = $MergeTtl
                taskUsed = $tasks.Count; taskFree = [math]::Max(0, $Slots - $tasks.Count)
                mergeHeld = ($merges.Count -gt 0)
                corrupt = $all.corrupt
                reaped = @($reaped)
                claims = @($all.claims | ForEach-Object {
                        @{ kind = $_.kind; task = $_.task; holder = $_.holder; ageMinutes = $_.ageMinutes
                            holderAlive = $_.holderAlive; expired = $_.expired; scope = @(Get-ClaimScope $_) }
                    })
            })
        exit 0
    }

    'list' {
        [void](Remove-DeadClaims)
        $all = Get-Claims
        foreach ($c in $all.claims) {
            Write-Host ("{0}`t{1}`t{2}`t{3}`t{4}" -f $c.kind, $c.task, $c.holder, $c.ageMinutes, (@(Get-ClaimScope $c) -join ','))
        }
        exit 0
    }

    'reap' {
        $reaped = Remove-DeadClaims
        # 同时收拾陈旧的 guard。这是「死锁自愈」的官方出口：
        # 即使 acquire 一直 exit 1，`-Action reap` 也能把卡住的 guard 清掉。
        $guardCleared = $false
        try {
            if (Test-Path -LiteralPath $guardPath) {
                $lm = (Get-Item -LiteralPath $guardPath -ErrorAction Stop).LastWriteTime
                $guardAge = ((Get-Date) - $lm).TotalSeconds
                # 与 acquire 的陈旧判定同口径（#606）：
                #   · mtime 在未来（负 age）⇒ 不可信，按陈旧处理；
                #   · 超过硬阈值 ⇒ 陈旧；
                #   · **持有者已死**（内容可解析且 pid 不在）⇒ 也可回收。
                # 最后一条是 #606 第 4 项：reap 是「死锁自愈」的官方出口，
                # 不该因为崩溃只过去了几秒（age < GuardStaleSeconds）就清不掉，
                # 让用户只能再跑一次 acquire、靠循环内的 grace 兜底。
                $reclaim = ($guardAge -lt 0) -or ($guardAge -gt $GuardStaleSeconds)
                if (-not $reclaim) {
                    try {
                        $gParts = [System.IO.File]::ReadAllText($guardPath).Split('|')
                        if ($gParts.Length -ge 3) {
                            $gPid = [int]$gParts[0]
                            $gAlive = $false
                            try { $null = Get-Process -Id $gPid -ErrorAction Stop; $gAlive = $true } catch { $gAlive = $false }
                            $reclaim = -not $gAlive
                        }
                    } catch {
                        # 内容不可解析（0 字节 / 写了一半）：不按「持有者已死」处理，
                        # 交给上面的 mtime 口径 —— 与 acquire 里的 grace 一致。
                    }
                }
                if ($reclaim) {
                    Remove-Item -Force $guardPath -ErrorAction SilentlyContinue
                    $guardCleared = $true
                }
            }
        } catch { }
        Write-Host (Emit @{ ok = $true; state = 'reaped'; count = @($reaped).Count; reaped = @($reaped); guardCleared = $guardCleared; guardStaleSeconds = $GuardStaleSeconds })
        exit 0
    }

    'acquire' {
        # 结论先存进变量，临界区内只做「读 → 判断 → 写」，所有 exit 放在临界区之外。
        # 原因：Windows PowerShell 的 exit 会终止进程，try/finally 里释放 guard 不可靠，
        # 一旦在临界区内 exit 就会留下 guard 文件，把后续所有 acquire 卡住 30 秒。
        if ([string]::IsNullOrWhiteSpace($Holder)) { Write-Host (Emit @{ ok = $false; exit = 3; reason = 'acquire 需要 -Holder' }); exit 3 }
        if ([string]::IsNullOrWhiteSpace($Task) -and $Kind -eq 'task') {
            Write-Host (Emit @{ ok = $false; exit = 3; reason = 'task 领取需要 -Task' }); exit 3
        }
        # 无意义 token（`.` / `..` / 以 `..` 逃出仓库根）必须在**写 claim 之前**拒绝（#657 R1）。
        # 放在「缺 -Scope」那道校验之前：`.` 解析后非空，走不到「为空 ⇒ exit 3」，必须单独拦。
        if ($Kind -eq 'task') {
            $badScope = @(($Scope -split '[,;\s]+') | Where-Object {
                    -not [string]::IsNullOrWhiteSpace($_) -and (Test-IllegalScopeToken $_)
                })
            if ($badScope.Count -gt 0) {
                Write-Host (Emit @{
                        ok = $false; exit = 3
                        reason = ('-Scope 含不指向仓库内路径的 token（. / .. / 逃出仓库根）：' + (@($badScope) -join ', '))
                        rejectedScope = @($badScope)
                    })
                exit 3
            }
        }
        # task 领取**必须**声明 -Scope（#628）。
        #
        # 为什么在这里拦：`Test-ScopeOverlap` 对空集合恒返回 $false（见它的第一行），
        # `Parse-Scope ''` 又返回 @()，而 acquire 从不校验 -Scope —— 三处相乘的后果是
        # 「不传 -Scope 的任务自动跳过 README §5 / §12 的全部 scope 互斥，且不留痕迹」：
        # 它会与任何在途任务并行改同一个文件，status 上却只是一条 scope=[] 的正常 claim。
        # 2026-12-06 实测：`#A scope=[]` 与 `#C scope=web/src/a.tsx` 并行，无任何重叠判定发生。
        #
        # 口径与缺 -Task 一致（exit 3 = 参数不足），只读/纯文档任务显式传一个不重叠的
        # scope（如 docs/），成本一行。**不**允许「空 scope 当作与谁都重叠」——那会让
        # 所有任务互相拒绝，同样不可用。
        if ($Kind -eq 'task' -and @(Parse-Scope $Scope).Count -eq 0) {
            Write-Host (Emit @{
                    ok = $false; exit = 3
                    reason = 'task 领取需要 -Scope（否则静默跳过 scope 互斥，与任何任务都能并行改同一文件）'
                })
            exit 3
        }

        $resultCode = $null
        $resultPayload = $null
        $gotCritical = $false

        try {
            # 整个「读 → 判断 → 写」必须在临界区内，否则并发下两个进程会都通过判断。
            # （验证会话实测：两个并发 merge acquire 有 14/20 轮都拿到闸，同 scope 的并发 task 12/12 都成功。）
            if (-not (Enter-CriticalSection)) {
                $resultCode = 1
                $resultPayload = @{ ok = $false; exit = 1; reason = 'claim 临界区忙（guard 超时），稍后重试' }
            } else {
                $gotCritical = $true
                [void](Remove-DeadClaims)
                $all = Get-Claims

                if ($all.corrupt) {
                    $resultCode = 8
                    $resultPayload = @{ ok = $false; exit = 8; reason = 'claim 文件损坏，不可判定，不动' }
                }
                elseif ($Kind -eq 'merge') {
                    $held = @($all.claims | Where-Object { $_.kind -eq 'merge' })
                    if ($held.Count -gt 0) {
                        $h = $held[0]
                        $resultCode = if ($h.expired -and $h.holderAlive -eq $true) { 6 } else { 2 }
                        $resultPayload = @{ ok = $false; exit = $resultCode; reason = 'merge 闸已被持有'; holder = $h.holder; ageMinutes = $h.ageMinutes; expired = $h.expired }
                    } else {
                        Write-Claim (Join-Path $claimDir 'claim-merge.json') @{
                            kind = 'merge'; task = 'merge'; holder = $Holder; pid = $myPid; host = $host1
                            scope = @(); heartbeat = $now.ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz')
                            acquiredAt = $now.ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz'); stolenFrom = $null
                        }
                        $resultCode = 0
                        $resultPayload = @{ ok = $true; exit = 0; state = 'acquired'; kind = 'merge'; holder = $Holder; mergeTtlMinutes = $MergeTtl }
                    }
                }
                else {
                    # ---- task ----
                    $tasks = @($all.claims | Where-Object { $_.kind -eq 'task' })

                    # 同一任务不得双持（按归一化后的 $Task 比，不区分大小写；#598 R6）。
                    $sameTask = @($tasks | Where-Object { ([string]$_.task).Trim().ToLowerInvariant() -eq $Task })
                    $myScope = Parse-Scope $Scope
                    $overlap = $null
                    if ($sameTask.Count -eq 0) {
                        foreach ($c in $tasks) {
                            # 归一化走 Get-ClaimScope：缺 `scope` 键 / `scope: null` 也必须落进
                            # 「Count -eq 0」这条（#657 R2 —— PS 5.1 里 `@($null).Count` 是 1，
                            # 直接 `@($c.raw.scope)` 会让缺键 claim 既不触发保守判定、也不重叠）。
                            $theirScope = @(Get-ClaimScope $c)
                            # **已存在的空 scope claim 必须按「与谁都重叠」处理**（#628 另一半）。
                            #
                            # 只在 acquire 端拒绝新建空 scope 是不够的：claim 目录
                            # （`$Repo/artifacts/.locks/claims`）跨 worktree、跨脚本版本共享，
                            # 一条由**旧版**脚本写下的 `scope: []` claim 在 45 min TTL 内仍活着。
                            # 若这里让它静默通过，它就与任何任务都能并行改同一文件 ——
                            # 2026-12-07 验证会话实测：旧脚本领 `#A`（无 scope）+ 新脚本领
                            # `#C -Scope web/src/a.tsx` → exit 0，两条并存。
                            #
                            # 空集合在这里**不**等于「与谁都重叠」（那会让所有任务互相拒绝），
                            # 而是「这条件不能证明自己不重叠」⇒ 保守判重叠，逼持有者补齐 scope
                            # 或等它过期。这比放它静默并行安全。
                            if ($theirScope.Count -eq 0) { $overlap = $c; break }
                            if (Test-ScopeOverlap $myScope $theirScope) { $overlap = $c; break }
                        }
                    }

                    if ($sameTask.Count -gt 0) {
                        $h = $sameTask[0]
                        $resultCode = if ($h.expired -and $h.holderAlive -eq $true) { 6 } else { 2 }
                        $resultPayload = @{ ok = $false; exit = $resultCode; reason = '该任务已被持有'; task = $Task; holder = $h.holder; ageMinutes = $h.ageMinutes; expired = $h.expired }
                    }
                    elseif ($null -ne $overlap) {
                        $resultCode = 5
                        $theirRaw = @(Get-ClaimScope $overlap)
                        $resultPayload = @{
                            ok = $false; exit = 5
                            reason = $(if ($theirRaw.Count -eq 0) {
                                    'scope 与在途任务重叠——对方是未声明 -Scope 的 claim（旧版脚本留下的），保守按重叠处理'
                                } else {
                                    'scope 与在途任务重叠——并进那个任务，不要并行改同一文件'
                                })
                            theirs = $overlap.task; theirHolder = $overlap.holder; theirScope = $theirRaw; myScope = @($myScope)
                        }
                    }
                    elseif ($tasks.Count -ge $Slots) {
                        $resultCode = 4
                        $resultPayload = @{
                            ok = $false; exit = 4; reason = '任务槽位已满'; slots = $Slots
                            held = @($tasks | ForEach-Object { @{ task = $_.task; holder = $_.holder; ageMinutes = $_.ageMinutes } })
                        }
                    }
                    else {
                        Write-Claim (Join-Path $claimDir ("claim-task-{0}.json" -f (Get-SafeId $Task))) @{
                            kind = 'task'; task = $Task; holder = $Holder; pid = $myPid; host = $host1
                            scope = @($myScope); heartbeat = $now.ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz')
                            acquiredAt = $now.ToString('yyyy-MM-ddTHH:mm:ss.fffffffzzz'); stolenFrom = $null
                        }
                        $resultCode = 0
                        $resultPayload = @{ ok = $true; exit = 0; state = 'acquired'; kind = 'task'; task = $Task; holder = $Holder; scope = @($myScope); slotsUsed = ($tasks.Count + 1); slots = $Slots }
                    }
                }
            }
        } finally {
            if ($gotCritical) { Exit-CriticalSection }
        }

        Write-Host (Emit $resultPayload)
        exit $resultCode
    }


    'renew' {
        if ([string]::IsNullOrWhiteSpace($Holder)) { Write-Host (Emit @{ ok = $false; exit = 3; reason = 'renew 需要 -Holder' }); exit 3 }
        if ($Kind -ne 'merge' -and [string]::IsNullOrWhiteSpace($Task)) { Write-Host (Emit @{ ok = $false; exit = 3; reason = 'renew 需要 -Task 或 -Kind merge' }); exit 3 }
        $file = if ($Kind -eq 'merge') { Find-ClaimFile 'merge' $null } else { Find-ClaimFile 'task' $Task }
        if ($file -eq 'CORRUPT') { Write-Host (Emit @{ ok = $false; exit = 8; reason = 'claim 损坏' }); exit 8 }
        if (-not $file) { Write-Host (Emit @{ ok = $false; exit = 3; reason = 'claim 不存在' }); exit 3 }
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
        if ($Kind -ne 'merge' -and [string]::IsNullOrWhiteSpace($Task)) { Write-Host (Emit @{ ok = $false; exit = 3; reason = 'release 需要 -Task 或 -Kind merge' }); exit 3 }
        $file = if ($Kind -eq 'merge') { Find-ClaimFile 'merge' $null } else { Find-ClaimFile 'task' $Task }
        if ($file -eq 'CORRUPT') { Write-Host (Emit @{ ok = $false; exit = 8; reason = 'claim 损坏，不代删' }); exit 8 }
        if (-not $file) { Write-Host (Emit @{ ok = $true; exit = 0; state = 'nothing-to-release' }); exit 0 }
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
        # （这里曾写着「想一步到位用 -Action pick-and-claim」—— 该动作从未实现，
        #  ValidateSet 里也没有它，属于会误导调用方的注释；#598 R7 已删。）
        [void](Remove-DeadClaims)
        $all = Get-Claims
        # #598 R5：claim 目录里有损坏文件时是「不可判定」，不能当作「没有在途任务」继续推荐 ——
        # 那会让人去领一个可能已被（读不出来的）claim 持有的任务。与 acquire 同口径：不动、报 8。
        if ($all.corrupt) {
            Write-Host (Emit @{ ok = $false; exit = 8; reason = 'claim 文件损坏，不可判定，不动'; state = 'pick' })
            exit 8
        }
        $claimed = @($all.claims | Where-Object { $_.kind -eq 'task' } | ForEach-Object { ([string]$_.task).Trim().ToLowerInvariant() })

        $frontier = @(1, 7, 8, 9, 10, 11, 12, 13, 14, 15, 18, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106)

        # gh 必须在仓库目录里跑，否则报 "failed to run git: not a git repository"
        # （账本里记过同一条坑；调用方可能在别处 cd）。
        #
        # -IssuesFile 给了就只读本地夹具，**不联网**（测试专用，见参数注释）。
        if (-not [string]::IsNullOrWhiteSpace($IssuesFile)) {
            if (-not (Test-Path -LiteralPath $IssuesFile)) {
                Write-Host (Emit @{ ok = $false; exit = 7; reason = "IssuesFile 不存在：$IssuesFile" })
                exit 7
            }
            $raw = [System.IO.File]::ReadAllText($IssuesFile, [System.Text.Encoding]::UTF8)
            $ghExit = 0
        } else {
            Push-Location -LiteralPath $Repo
            try {
                $raw = & gh issue list --state open --limit 300 --json number,title,labels,createdAt,body 2>$null
                $ghExit = $LASTEXITCODE
            } finally {
                Pop-Location
            }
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
            $class = Get-IssueClass -Labels $labels -Id $id -Title $title -Frontier $frontier -Body ([string]$i.body)

            # $null = 停下类（needs-decision 未答），跳过。
            if ($null -eq $class) { continue }

            # 切片 id：`#15/align.rs` 这种带后缀的 claim 也要挡住父单 #15，
            # 否则 pick 继续推荐 #15，而它的切片已被领走。
            # 反过来，父单 #15 已被整单领走时，`#15/align.rs` 这个切片也不该再推（由 acquire 判 2）。
            $isClaimed = $false
            foreach ($c in $claimed) {
                # $claimed 已归一化为小写（#598 R6），这里也按小写比，避免 `#T1` 这种旧 claim 漏判。
                if ($c -eq ("#{0}" -f $id)) { $isClaimed = $true; break }
                if ($c -match ("^#{0}/" -f $id)) { $isClaimed = $true; break }
            }
            if ($isClaimed) { continue }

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