<#
.SYNOPSIS
    PR 前验证证据：证明"新增/改动的测试真的能红"，并产出机器可读 JSON。

.DESCRIPTION
    解决什么问题：
      以前 PR body 里手抄一张"变异表"，评审再去审那张表（#414 / #415 就是这么来的）。
      散文证据无法机械校验，只能靠再审一遍散文。这个脚本把证据变成可执行产物。

    它做的两件事：
      1. 父提交红（parentRed）：新测试放到 base 上跑，必须失败。
         做法：在 base 建 worktree → 把 head 上改动的测试文件拷进去 → 跑 → 期望非 0。
      2. HEAD 绿（headGreen）：同样的测试在 head 上跑，必须通过。

    为什么这样能证明：
      测试如果在 base 上就是绿的，说明它没有断言任何新行为——它是恒真的，
      这类测试是"证据"而不是"证据"。

    Rust 侧的变异：宿主未装 cargo-mutants，脚本报 not-run。
    此时门禁要求**验证子代理手工构造至少 1 个变异并证明测试会红**，
    结论写进 artifacts/verify/<head>-verdict.md（见 docs/automation/verification.md）。

.PARAMETER Base
    PR 的 merge-base（通常是 `git merge-base origin/main <branch>`）。

.PARAMETER Head
    待验证的提交（分支 tip）。

.PARAMETER Repo
    仓库根目录，默认脚本所在仓库。

.PARAMETER OutDir
    证据输出目录，默认 <repo>/artifacts/verify。

.EXAMPLE
    pwsh -File scripts/verify-change.ps1 -Base (git merge-base origin/main HEAD) -Head HEAD

.NOTES
    退出码：0 = parentRed 与 headGreen 都成立（或判定为 not-applicable）
            1 = 证据不成立（parentRed=false 或 headGreen=false）
            2 = 脚本无法运行（参数 / git / node 问题）
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Base,
    [Parameter(Mandatory = $true)][string]$Head,
    [string]$Repo,
    [string]$OutDir
)

$ErrorActionPreference = 'Stop'

if (-not $Repo) { $Repo = Split-Path $PSScriptRoot -Parent }
if (-not $OutDir) { $OutDir = Join-Path $Repo 'artifacts\verify' }
$repo = (Resolve-Path -LiteralPath $Repo).ProviderPath
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$result = [ordered]@{
    base          = $null
    head          = $null
    generatedAt   = (Get-Date).ToString('o')
    changedFiles  = @()
    webTests      = @()
    e2eSpecs      = @()
    perTestFile   = @()
    rustChanged   = @()
    parentRed     = $null
    parentRedKind = $null
    headGreen     = $null
    mutation      = 'not-run'
    mutationNote  = ''
    verdict       = 'inconclusive'
    error         = $null
}

function Finish($code) {
    $result.head = (git -C $repo rev-parse $Head 2>$null)
    $result.base = (git -C $repo rev-parse $Base 2>$null)
    $json = $result | ConvertTo-Json -Depth 5
    $tag = 'unknown'
    if ($result.head -and "$($result.head)".Length -ge 12) { $tag = "$($result.head)".Substring(0, 12) }
    $file = Join-Path $OutDir ("{0}.json" -f $tag)
    [System.IO.File]::WriteAllText($file, $json, (New-Object System.Text.UTF8Encoding($false)))
    Write-Host $json
    Write-Host ""
    Write-Host "written: $file"
    exit $code
}

# ---- 收集改动 ----------------------------------------------------------------
try {
    $changed = @(git -C $repo diff --name-only "$Base...$Head" 2>&1 | Where-Object { $_ -and $_ -notmatch '^fatal' })
} catch {
    $result.error = "git diff failed: $_"
    Finish 2
}
$result.changedFiles = $changed

# 删掉的测试文件不能拿去跑（head 上已经不存在），否则 headGreen 永远 false。
# --diff-filter=d（小写）表示排除删除项。
try {
    $present = @(git -C $repo diff --name-only --diff-filter=d "$Base...$Head" 2>&1 | Where-Object { $_ -and $_ -notmatch '^fatal' })
} catch {
    $present = $changed
}

# node --test 只认 web/scripts/**/*.test.mjs。Playwright spec（web/e2e/**/*.spec.ts）不能交给
# node --test：它们在 node 测试器下必然报错，会把 headGreen 永远判成 false，
# 于是「任何需要改 spec 的需求都无法合并」（#216 的 15 条键盘用例就是这么被挡住的）。
# spec 的父提交红由验证子代理按 verification.md §4 手工证明（需要活的 BASE）。
$result.webTests = @($present | Where-Object { $_ -match '^web/scripts/.*\.test\.mjs$' })
$result.e2eSpecs = @($present | Where-Object { $_ -match '^web/e2e/.*\.spec\.ts$' })
$result.rustChanged = @($changed | Where-Object { $_ -match '^crates/.*\.rs$' })

if ($result.rustChanged.Count -gt 0) {
    $result.mutationNote = 'cargo-mutants 未安装：Rust 变异需验证子代理手工构造，结论写入 verdict.md'
}

if ($changed.Count -eq 0) {
    $result.error = 'base...head 无改动'
    $result.verdict = 'not-applicable'
    Finish 0
}

# ---- 只对 web 测试做父提交红 / HEAD 绿 ---------------------------------------
# Rust 测试内联在生产文件里，无法单独搬到 base 上跑；改由手工变异证明。
if ($result.webTests.Count -eq 0) {
    $result.parentRed = $null
    $result.headGreen = $null
    $result.verdict = 'not-applicable'
    $result.mutationNote = '本次改动不含 web 测试文件；Rust 侧按 verification.md 手工变异证明'
    if ($result.e2eSpecs.Count -gt 0) {
        $result.mutationNote = ('含 {0} 个 Playwright spec：需要活的 BASE，由验证子代理按 verification.md §4 手工证明（spec 在基线上应红）' -f $result.e2eSpecs.Count)
    }
    Finish 0
}

$tmpRoot = Join-Path $repo 'target\verify'
New-Item -ItemType Directory -Force -Path $tmpRoot | Out-Null
$baseWt = Join-Path $tmpRoot ('base-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
$headWt = Join-Path $tmpRoot ('head-' + [guid]::NewGuid().ToString('N').Substring(0, 8))

function Remove-Wt($path) {
    # 先拆 node_modules junction：否则 Remove-Item -Recurse 会顺着重解析点
    # 把主仓库真实的 web/node_modules 删掉（这类事故 #353 已经发生过一次）。
    $link = Join-Path $path 'web\node_modules'
    if (Test-Path -LiteralPath $link) {
        $item = Get-Item -LiteralPath $link -Force -ErrorAction SilentlyContinue
        if ($item -and ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) {
            try { [System.IO.Directory]::Delete($link, $false) } catch { }
        }
    }
    try {
        git -C $repo worktree remove --force $path 2>$null | Out-Null
    } catch { }
    if (Test-Path -LiteralPath $path) {
        Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction SilentlyContinue
    }
}

function Link-NodeModules($worktree) {
    # web 测试要 import typescript 等依赖；worktree 里没有 node_modules。
    # 用 junction 复用主仓库的依赖（只读），不复制。
    $target = Join-Path $repo 'web\node_modules'
    $link = Join-Path $worktree 'web\node_modules'
    if ((Test-Path -LiteralPath $target) -and -not (Test-Path -LiteralPath $link)) {
        try { New-Item -ItemType Junction -Path $link -Target $target -Force | Out-Null } catch { }
    }
}

function Run-WebTests($worktree, [string[]]$files) {
    $web = Join-Path $worktree 'web'
    if (-not (Test-Path -LiteralPath $web)) { return @{ ok = $false; out = 'no web directory'; code = 1 } }
    $nodeArgs = @('--test')
    foreach ($t in $files) { $nodeArgs += ($t -replace '^web/', './') }
    Push-Location $web
    try {
        $savedEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        $out = & node @nodeArgs 2>&1 | Out-String
        $code = $LASTEXITCODE
        $ErrorActionPreference = $savedEap
        if ($null -eq $code) { $code = 1 }
    } finally { Pop-Location }
    return @{ ok = ($code -eq 0); out = $out; code = $code }
}

# 区分"断言失败"（强证据）与"模块不存在/语法错误"（弱证据）
function Get-RedKind($out) {
    if ($out -match 'Cannot find module|MODULE_NOT_FOUND|SyntaxError|Unexpected token') { return 'structural' }
    return 'assertion'
}

try {
    # git 会把进度写到 stderr；$ErrorActionPreference='Stop' 下 2>&1 会把它变成
    # 终止性错误。所以这两条必须在 Continue 下跑。
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    git -C $repo worktree add --detach $baseWt $Base 2>&1 | Out-Null
    git -C $repo worktree add --detach $headWt $Head 2>&1 | Out-Null
    $ErrorActionPreference = $saved
    if (-not (Test-Path -LiteralPath $baseWt) -or -not (Test-Path -LiteralPath $headWt)) {
        throw "worktree not created: base=$baseWt head=$headWt"
    }
    Link-NodeModules $baseWt
    Link-NodeModules $headWt
    if (-not (Test-Path -LiteralPath (Join-Path $repo 'web\node_modules'))) {
        $result.mutationNote = 'web/node_modules 不存在：先 npm ci，否则测试会以"模块缺失"假红'
    }
} catch {
    $result.error = "worktree add failed: $_"
    Remove-Wt $baseWt; Remove-Wt $headWt
    Finish 2
}

try {
    # 把 head 上的测试文件搬到 base 工作树：新测试 + 旧实现
    foreach ($f in $result.webTests) {
        $srcFile = Join-Path $headWt $f
        $dstFile = Join-Path $baseWt $f
        if (Test-Path -LiteralPath $srcFile) {
            $dstDir = Split-Path -Parent $dstFile
            if (-not (Test-Path -LiteralPath $dstDir)) { New-Item -ItemType Directory -Force -Path $dstDir | Out-Null }
            Copy-Item -LiteralPath $srcFile -Destination $dstFile -Force
        }
    }

    # 逐文件跑，而不是把一批测试塞给一次 node --test：
    # 新增模块的用例在 base 上只能给出「模块缺失」（弱证据），
    # 同一批里按行为断言的用例是强证据。合并成一次跑时，只要有一个文件
    # import 不到新模块，整批就被判成 structural，强证据被吞掉
    # （#216 的 runReviewPlan 用例就这么被埋过一次）。
    $perFile = @()
    foreach ($f in $result.webTests) {
        $headFile = Run-WebTests $headWt @($f)
        $baseFile = Run-WebTests $baseWt @($f)
        $red = (-not $baseFile.ok)
        $perFile += [ordered]@{
            file          = $f
            headGreen     = [bool]$headFile.ok
            parentRed     = $red
            parentRedKind = if ($red) { Get-RedKind $baseFile.out } else { 'none' }
        }
    }
    $result.perTestFile = $perFile

    $result.headGreen = [bool](-not @($perFile | Where-Object { -not $_.headGreen }).Count)
    $result.parentRed = [bool](@($perFile | Where-Object { $_.parentRed }).Count -gt 0)
    $strongRed = @($perFile | Where-Object { $_.parentRedKind -eq 'assertion' }).Count -gt 0
    $result.parentRedKind = if ($strongRed) { 'assertion' } elseif ($result.parentRed) { 'structural' } else { 'none' }

    if ($result.headGreen -and $result.parentRed) {
        $result.verdict = 'pass'
    } elseif (-not $result.headGreen) {
        $result.verdict = 'fail-head-not-green'
    } elseif (-not $result.parentRed) {
        $result.verdict = 'fail-test-not-red-on-base'
    }
} catch {
    $result.error = "run failed: $_"
} finally {
    Remove-Wt $baseWt
    Remove-Wt $headWt
}

if ($result.verdict -eq 'pass') { Finish 0 } else { Finish 1 }
