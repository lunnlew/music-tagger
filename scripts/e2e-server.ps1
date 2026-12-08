<#
.SYNOPSIS
    e2e 用的一次性 mt-server：先验二进制新鲜度，再起服务并打印 BASE（#752 / 父单 #746）。

.DESCRIPTION
    为什么需要它：
      Playwright 的 BASE 指向人工起起来的 mt-server.exe，但仓库里**没有**任何
      「这个二进制是不是新的」的校验，谁忘了重新编译就会拿旧二进制跑出一堆看起来
      很真实的失败。#746 就是这么被误判的：target\release\mt-server.exe 的 mtime 是
      2026-12-04 20:28，而 members 字段是 2026-12-05 20:29 的 031010a（#570）才加的 ——
      旧服务端不发 members，前端 keepMember() 取 g.members[0] 直接抛
      TypeError: Cannot read properties of undefined (reading '0')，
      单子的初判于是写成「同路径重复组触发」，与真正原因无关。

    本脚本做三件事：
      1) 新鲜度前置断言：mt-server.exe 的 mtime 必须**严格晚于**
         crates\mt-server\src\**\*.rs 的最晚 mtime，否则不提供服务、直接失败，
         并提示 `cargo build --release -p mt-server`（-Build 可代跑）。
      2) 起服务：--bind 127.0.0.1:<port> --data <dir> --music <dir> --dist <dir>，
         轮询根路径直到返回 200。
      3) 打印 `BASE=http://127.0.0.1:<port>`（Playwright 只认 BASE），
         并把 pid 落到 artifacts\e2e-server-<port>.pid 供 -Stop 用。

    它绝不做的：不推端口以外的参数、不动任何 docker 卷、不删数据/音乐目录、不启动别的服务。

.PARAMETER Exe
    服务端二进制，默认 <repo>\target\release\mt-server.exe。

.PARAMETER Port
    监听端口，默认 8092。起第二个（base 对照）时换一个，如 8093。

.PARAMETER Data
    数据目录，默认 <repo>\artifacts\e2e-data（不存在则创建）。

.PARAMETER Music
    音乐目录，默认 $env:MT_TEST_MUSIC_DIR，否则 <repo>\target\ui-test-music。

.PARAMETER Dist
    前端产物目录，默认 <repo>\web\dist。

.PARAMETER Build
    新鲜度不通过时先按 docs/RELEASE.md 的顺序重建：杀 mt-server 进程 → 删 exe →
    cargo build --release -p mt-server，再重新判定。宿主的 target\ 缓存必须是暖的
    （MSVC 编不过 bundled sqlite3.c，见 docs/RELEASE.md「构建环境的硬约束」）。

.PARAMETER CheckOnly
    只做路径校验 + 新鲜度判定，不起服务。

.PARAMETER Stop
    停掉本脚本在该端口起过的服务（读 pid 文件），幂等。

.PARAMETER StartTimeoutSeconds
    等服务就绪的秒数，默认 60。

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\e2e-server.ps1
    # 输出 BASE=http://127.0.0.1:8092，另开一个终端：cd web; $env:BASE='http://127.0.0.1:8092'; npx playwright test

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\e2e-server.ps1 -Build -Port 8093

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\e2e-server.ps1 -Stop -Port 8092

.NOTES
    退出码：0 = 就绪 / -Stop 成功 / -CheckOnly 通过；2 = 用法或路径错误；
            3 = 二进制过期（含 -Build 后仍过期）；4 = 服务在超时内没起来。
#>
[CmdletBinding()]
param(
    [string]$Exe = '',
    [int]$Port = 8092,
    [string]$Data = '',
    [string]$Music = '',
    [string]$Dist = '',
    [switch]$Build,
    [switch]$CheckOnly,
    [switch]$Stop,
    [int]$StartTimeoutSeconds = 60
)

$ErrorActionPreference = 'Stop'

# --- 纯函数区：被 e2e-server.test.ps1 dot-source 时只加载这些 -----------------

function Get-NewestSourceMtime {
    <# 递归取目录下 *.rs 的最晚 mtime；目录不存在或没有 .rs 时返回 $null。 #>
    param([string]$SourceRoot)
    if ([string]::IsNullOrWhiteSpace($SourceRoot)) { return $null }
    if (-not (Test-Path -LiteralPath $SourceRoot)) { return $null }
    $files = Get-ChildItem -LiteralPath $SourceRoot -Recurse -File -Filter '*.rs' -ErrorAction SilentlyContinue
    if (-not $files) { return $null }
    return ($files | Measure-Object -Property LastWriteTime -Maximum).Maximum
}

function Test-BinaryFresh {
    <# 判定 exe 是否比源文件新。exe 必须**严格晚于**最新源文件；同龄算过期。 #>
    param(
        [datetime]$ExeMtime,
        [Nullable[datetime]]$NewestSourceMtime,
        [string]$ExePath = '',
        [string]$SourceRoot = ''
    )
    if ($null -eq $NewestSourceMtime) {
        return [pscustomobject]@{
            Fresh  = $true
            Reason = "未找到源文件（$SourceRoot），跳过新鲜度校验"
        }
    }
    $newest = [datetime]$NewestSourceMtime
    if ($ExeMtime -gt $newest) {
        $mins = [math]::Round(($ExeMtime - $newest).TotalMinutes, 1)
        return [pscustomobject]@{
            Fresh  = $true
            Reason = ("exe（{0:yyyy-MM-dd HH:mm:ss}）比最新源文件（{1:yyyy-MM-dd HH:mm:ss}）新 {2} 分钟" -f $ExeMtime, $newest, $mins)
        }
    }
    return [pscustomobject]@{
        Fresh  = $false
        Reason = ("exe（{0:yyyy-MM-dd HH:mm:ss}）不晚于最新源文件（{1:yyyy-MM-dd HH:mm:ss}）⇒ 旧二进制，" +
                  "会跑出假红。先重建：cargo build --release -p mt-server（或本脚本加 -Build）") -f $ExeMtime, $newest
    }
}

function Wait-HttpReady {
    <# 轮询到根路径返回 200；超时返回 $false。 #>
    param([string]$Base, [int]$TimeoutSeconds = 60)
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        try {
            $resp = Invoke-WebRequest -Uri $Base -UseBasicParsing -TimeoutSec 3
            if ($resp.StatusCode -eq 200) { return $true }
        } catch {
            Start-Sleep -Milliseconds 400
        }
    }
    return $false
}

# --- 主体：只在「直接执行」时跑 -------------------------------------------------

if ($MyInvocation.InvocationName -ne '.') {

    $repo = Split-Path -Parent $PSScriptRoot
    if ([string]::IsNullOrWhiteSpace($Exe)) { $Exe = Join-Path $repo 'target\release\mt-server.exe' }
    if ([string]::IsNullOrWhiteSpace($Data)) { $Data = Join-Path $repo 'artifacts\e2e-data' }
    if ([string]::IsNullOrWhiteSpace($Music)) {
        if (-not [string]::IsNullOrWhiteSpace($env:MT_TEST_MUSIC_DIR)) { $Music = $env:MT_TEST_MUSIC_DIR }
        else { $Music = Join-Path $repo 'target\ui-test-music' }
    }
    if ([string]::IsNullOrWhiteSpace($Dist)) { $Dist = Join-Path $repo 'web\dist' }

    $pidFile = Join-Path $repo ("artifacts\e2e-server-{0}.pid" -f $Port)
    $base = "http://127.0.0.1:$Port"

    if ($Stop) {
        if (-not (Test-Path -LiteralPath $pidFile)) {
            Write-Host "e2e-server: 没有 $Port 端口的 pid 文件，无需停止"
            exit 0
        }
        $rawPid = ([System.IO.File]::ReadAllText($pidFile, [Text.Encoding]::UTF8)).Trim()
        $targetPid = 0
        if ([int]::TryParse($rawPid, [ref]$targetPid)) {
            $proc = Get-Process -Id $targetPid -ErrorAction SilentlyContinue
            if ($proc) {
                Stop-Process -Id $targetPid -Force -ErrorAction SilentlyContinue
                Write-Host "e2e-server: 已停止 pid $targetPid（端口 $Port）"
            } else {
                Write-Host "e2e-server: pid $targetPid 已不在，清理 pid 文件"
            }
        } else {
            Write-Host "e2e-server: pid 文件内容不可解析（$rawPid），清理"
        }
        Remove-Item -LiteralPath $pidFile -Force -ErrorAction SilentlyContinue
        exit 0
    }

    if (-not (Test-Path -LiteralPath $Exe)) {
        Write-Host "e2e-server: 找不到服务端二进制 $Exe"
        Write-Host "            先构建：cargo build --release -p mt-server"
        exit 2
    }
    if (-not (Test-Path -LiteralPath (Join-Path $Dist 'index.html'))) {
        Write-Host "e2e-server: $Dist 里没有 index.html"
        Write-Host "            先在 web\ 里出产物：npm run build"
        exit 2
    }
    if (-not (Test-Path -LiteralPath $Data)) { $null = New-Item -ItemType Directory -Path $Data -Force }
    if (-not (Test-Path -LiteralPath $Music)) { $null = New-Item -ItemType Directory -Path $Music -Force }

    $exeItem = Get-Item -LiteralPath $Exe
    $sourceRoot = Join-Path $repo 'crates\mt-server\src'
    $newestSource = Get-NewestSourceMtime -SourceRoot $sourceRoot
    $verdict = Test-BinaryFresh -ExeMtime $exeItem.LastWriteTime -NewestSourceMtime $newestSource `
        -ExePath $Exe -SourceRoot $sourceRoot

    if (-not $verdict.Fresh -and $Build) {
        Write-Host "e2e-server: 二进制过期，按 docs/RELEASE.md 重建…"
        $exeName = [System.IO.Path]::GetFileNameWithoutExtension($Exe)
        Get-Process -Name $exeName -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $Exe) { Remove-Item -LiteralPath $Exe -Force -ErrorAction SilentlyContinue }
        Push-Location $repo
        try {
            & cargo build --release -p mt-server
            $buildExit = $LASTEXITCODE
        } finally {
            Pop-Location
        }
        if ($buildExit -ne 0) {
            Write-Host "e2e-server: cargo build 退出码 $buildExit，重建失败"
            exit 3
        }
        $exeItem = Get-Item -LiteralPath $Exe
        $newestSource = Get-NewestSourceMtime -SourceRoot $sourceRoot
        $verdict = Test-BinaryFresh -ExeMtime $exeItem.LastWriteTime -NewestSourceMtime $newestSource `
            -ExePath $Exe -SourceRoot $sourceRoot
    }

    if (-not $verdict.Fresh) {
        Write-Host ("e2e-server: 新鲜度不通过 —— " + $verdict.Reason)
        exit 3
    }

    if ($CheckOnly) {
        Write-Host ("e2e-server: OK —— " + $verdict.Reason)
        exit 0
    }

    # 端口若已被别的进程占着，先报清楚，不要起一个注定绑不上的服务
    $existing = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
    if ($existing) {
        Write-Host "e2e-server: 端口 $Port 已被占用（pid $($existing[0].OwningProcess)），先 -Stop 或换 -Port"
        exit 2
    }

    $logDir = Join-Path $repo 'artifacts\e2e-server'
    if (-not (Test-Path -LiteralPath $logDir)) { $null = New-Item -ItemType Directory -Path $logDir -Force }
    $outLog = Join-Path $logDir ("{0}.out.log" -f $Port)
    $errLog = Join-Path $logDir ("{0}.err.log" -f $Port)

    $serverArgs = @('--bind', "127.0.0.1:$Port", '--data', $Data, '--music', $Music, '--dist', $Dist)
    $proc = Start-Process -FilePath $Exe -ArgumentList $serverArgs -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput $outLog -RedirectStandardError $errLog

    if (-not (Wait-HttpReady -Base $base -TimeoutSeconds $StartTimeoutSeconds)) {
        Write-Host "e2e-server: $StartTimeoutSeconds 秒内 $base 没有返回 200，已放弃"
        Write-Host "            日志：$outLog / $errLog"
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        exit 4
    }

    $null = New-Item -ItemType Directory -Path (Split-Path -Parent $pidFile) -Force -ErrorAction SilentlyContinue
    [System.IO.File]::WriteAllText($pidFile, [string]$proc.Id, (New-Object System.Text.UTF8Encoding($false)))
    Write-Host ("e2e-server: 就绪（" + $verdict.Reason + "）")
    Write-Host ("BASE=" + $base)
    Write-Host ("PID=" + $proc.Id)
    exit 0
}
