<#
.SYNOPSIS
    门禁预检：确认 Docker 引擎可用，必要时把 Docker Desktop 拉回来。

.DESCRIPTION
    为什么需要它（#270）：
      "合并门禁①跑不了"最常见的根因不是代码，也不是"WSL 发行版损坏"。
      2026-12-02 实测到的真实形态有三种，按出现频率：

      1. **应用进程没在跑**（最常见）—— `com.docker.service` 在，`Docker Desktop.exe` 不在。
         拉起应用约 5–50 秒恢复。
      2. **后台进程是陈的**（`backend already running, signaling show-dashboard`，
         但 `docker-desktop` 发行版 Stopped、`docker version` 报
         `Docker Desktop is unable to start`）。
         真正的修法是**杀掉用户态的 Docker 进程再启动应用**，不是去修 WSL。
      3. **发行版确实起不来**（`wsl -d docker-desktop` 报
         `Wsl/Service/CreateInstance/E_FAIL`）。这一档用户态修不了，
         需要管理员或 `wsl --unregister docker-desktop` 重装发行版 ——
         后者会**销毁 mt-cargo-reg 与全部 mt-target-* 卷**，属不可回退操作，
         必须停下并交人裁决（README §9 第 8 条）。

    它绝不做的：不 `wsl --unregister`、不重装 Docker、不动任何卷。

    第三档的判据（#720）：`wsl` 的诊断输出是 **UTF-16LE**。管道捕获时 PowerShell
    按 ANSI 解码，`E_FAIL` 会变成 `E\0_\0F\0A\0I\0L\0` 这种「每个字符后夹 NUL」的形状，
    直接 `-match 'E_FAIL|CreateInstance|Wsl/Service'` **永不命中** ⇒ 发行版真挂时
    只会打印「原因不明」，而实际是「用户态修不了、必须交人」那一档。
    所以判据同时看两份视图：管道 ANSI 视图（去 NUL 后匹配）与文件视图
    （`cmd` 重定向后按 UTF-16LE 读）。两份都只用于判定，不改变脚本的任何动作。

.PARAMETER TimeoutSeconds
    每一档等待的秒数，默认 90。

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\preflight-docker.ps1

.NOTES
    退出码：0 = 引擎可用；1 = 恢复失败，应写 artifacts\blocked\ 并退出
#>
[CmdletBinding()]
param(
    [int]$TimeoutSeconds = 90
)

$ErrorActionPreference = 'Continue'
$desktopExe = 'C:\Program Files\Docker\Docker\Docker Desktop.exe'

function Test-Engine {
    $null = & docker version --format '{{.Server.Version}}' 2>&1
    return ($LASTEXITCODE -eq 0)
}

function Wait-Engine([int]$seconds) {
    $deadline = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Seconds 5
        if (Test-Engine) { return $true }
    }
    return $false
}

function Stop-UserProcs {
    # 只杀用户态进程；com.docker.service 是系统服务，不动它。
    foreach ($name in @('Docker Desktop', 'com.docker.backend', 'com.docker.build', 'com.docker.dev-envs')) {
        Get-Process -Name $name -ErrorAction SilentlyContinue |
            Stop-Process -Force -ErrorAction SilentlyContinue
    }
}

# 发行版起不来的判据（纯函数，#720）：喂两份视图，任一份（去掉 NUL 后）命中即算。
# -AnsiView  管道捕获的字符串（UTF-16LE 被按 ANSI 解码，字符间夹 NUL）
# -Utf16View 文件重定向后按 UTF-16LE 读出的字符串
function Test-DistroBrokenText {
    [CmdletBinding()]
    param(
        [string]$AnsiView = '',
        [string]$Utf16View = ''
    )
    foreach ($view in @($AnsiView, $Utf16View)) {
        if ([string]::IsNullOrEmpty($view)) { continue }
        # 关键：先去掉 UTF-16LE 被按 ANSI 解码留下的 NUL，再匹配。
        # 不去 NUL 时 `W\0s\0l\0…` 里根本没有连续的 `Wsl/Service`（#720 的原始缺陷）。
        $clean = $view -replace "`0", ''
        if ($clean -match 'E_FAIL|CreateInstance|Wsl/Service') { return $true }
    }
    return $false
}

# 采集 wsl 探针的两份视图。任何一步失败都退化成空字符串，由判据当成「没证据」。
function Get-WslProbeViews {
    $ansi = ''
    try {
        $ansi = (& wsl -d docker-desktop -- echo ok 2>&1 | Out-String)
    } catch {
        $ansi = ''
    }

    $utf16 = ''
    $tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('mt-preflight-wsl-' + [guid]::NewGuid().ToString('N') + '.txt')
    try {
        # cmd 重定向拿 wsl 的原始字节（UTF-16LE），再按 Unicode 读，避开 ANSI 解码
        & cmd /c ('wsl -d docker-desktop -- echo ok > "' + $tmp + '" 2>&1') | Out-Null
        if (Test-Path -LiteralPath $tmp) {
            $utf16 = [System.IO.File]::ReadAllText($tmp, [System.Text.Encoding]::Unicode)
        }
    } catch {
        $utf16 = ''
    } finally {
        Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
    }

    return [pscustomobject]@{ AnsiView = $ansi; Utf16View = $utf16 }
}

# 主体只在「直接执行」时跑；被测试脚本 dot-source 时只加载上面的函数（#720 用例需要）。
if ($MyInvocation.InvocationName -ne '.') {

    # 0) 已经好了
    if (Test-Engine) {
        Write-Host "docker: OK"
        exit 0
    }

    if (-not (Test-Path -LiteralPath $desktopExe)) {
        Write-Host "docker: 引擎不可用，且找不到 $desktopExe"
        exit 1
    }

    # 1) 应用没在跑 → 拉起
    $appRunning = $null -ne (Get-Process -Name 'Docker Desktop' -ErrorAction SilentlyContinue)
    if (-not $appRunning) {
        Write-Host "docker: 应用未运行，拉起 Docker Desktop…"
        Start-Process -FilePath $desktopExe -ErrorAction SilentlyContinue | Out-Null
        if (Wait-Engine $TimeoutSeconds) { Write-Host "docker: 已就绪"; exit 0 }
    }

    # 2) 进程在但引擎不来 → 视为陈的后台进程，清掉重来
    Write-Host "docker: 进程在但引擎未响应，清理陈的 Docker 用户进程后重启…"
    Stop-UserProcs
    Start-Sleep -Seconds 5
    Start-Process -FilePath $desktopExe -ErrorAction SilentlyContinue | Out-Null
    if (Wait-Engine $TimeoutSeconds) { Write-Host "docker: 重启后已就绪"; exit 0 }

    # 3) 用户态修不了：判断是否是发行版起不来
    $probe = Get-WslProbeViews
    $distroBroken = Test-DistroBrokenText -AnsiView $probe.AnsiView -Utf16View $probe.Utf16View

    if ($distroBroken) {
        Write-Host "docker: docker-desktop 发行版无法实例化（E_FAIL）。"
        Write-Host "        用户态修不了；wsl --unregister 会销毁 mt-cargo-reg 与全部 mt-target-* 卷，"
        Write-Host "        属不可回退操作，必须停下交人裁决（README §9 第 8 条）。"
    } else {
        Write-Host "docker: $TimeoutSeconds 秒内仍未就绪，原因不明。"
    }
    exit 1
}
