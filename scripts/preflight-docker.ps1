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
$wslOut = (& wsl -d docker-desktop -- echo ok 2>&1 | Out-String)
$distroBroken = $wslOut -match 'E_FAIL|CreateInstance|Wsl/Service'

if ($distroBroken) {
    Write-Host "docker: docker-desktop 发行版无法实例化（E_FAIL）。"
    Write-Host "        用户态修不了；wsl --unregister 会销毁 mt-cargo-reg 与全部 mt-target-* 卷，"
    Write-Host "        属不可回退操作，必须停下交人裁决（README §9 第 8 条）。"
} else {
    Write-Host "docker: $TimeoutSeconds 秒内仍未就绪，原因不明。"
}
exit 1
