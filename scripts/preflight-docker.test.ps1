# preflight-docker.ps1 的发行版 E_FAIL 判据测试（#720）。
#
# 为什么需要：wsl 的诊断输出是 UTF-16LE。管道捕获时 PowerShell 按 ANSI 解码，
# `E_FAIL` 会变成 `E\0_\0F\0A\0I\0L\0`（每个字符后夹 NUL），旧判据
# `-match 'E_FAIL|CreateInstance|Wsl/Service'` 永不命中 ⇒ 发行版真挂时脚本
# 只会打印「原因不明」，而实际是「用户态修不了、必须交人」那一档 —— 诊断口径说错，
# 会诱导人执行 `wsl --unregister`，而那会销毁 mt-cargo-reg 与全部 mt-target-* 卷。
#
# 这是判据的行为测试：dot-source 生产脚本只加载纯函数，喂构造的两份视图。
# 不依赖 Docker、不调 wsl、不碰任何卷、不断言源码文本。
#
# Run: powershell -NoProfile -ExecutionPolicy Bypass -File scripts\preflight-docker.test.ps1
# Exit: 0 = 全过，1 = 有失败

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$scriptPath = Join-Path $PSScriptRoot 'preflight-docker.ps1'
if (-not (Test-Path -LiteralPath $scriptPath)) { Write-Host 'preflight-docker.ps1 not found next to this test'; exit 1 }

# 生产脚本的主体被 $MyInvocation 守卫挡住：dot-source 只加载函数，不会跑预检。
. $scriptPath
$ErrorActionPreference = 'Stop'
if (-not (Get-Command Test-DistroBrokenText -ErrorAction SilentlyContinue)) {
    Write-Host 'Test-DistroBrokenText not found after dot-sourcing preflight-docker.ps1'
    exit 1
}

$script:passed = 0
$script:failed = 0
$script:failures = @()

function Test-That([string]$name, [scriptblock]$body) {
    try {
        & $body
        $script:passed++
        Write-Host "  ok    $name"
    } catch {
        $script:failed++
        $script:failures += ("{0} :: {1}" -f $name, $_.Exception.Message)
        Write-Host ("  FAIL  {0} :: {1}" -f $name, $_.Exception.Message)
    }
}

function Assert-True([bool]$cond, [string]$msg) {
    if (-not $cond) { throw $msg }
}

# 造「UTF-16LE 的 ASCII 文本被按 ANSI 解码」的形状：每个字符后夹一个 NUL。
function ConvertTo-AnsiViewOfUtf16([string]$text) {
    $sb = New-Object System.Text.StringBuilder
    foreach ($ch in $text.ToCharArray()) {
        [void]$sb.Append($ch)
        [void]$sb.Append([char]0)
    }
    return $sb.ToString()
}

Test-That 'ANSI 视图里夹 NUL 的 E_FAIL 能命中（#720 的原始缺陷）' {
    $ansi = ConvertTo-AnsiViewOfUtf16 'Wsl/Service/CreateInstance/E_FAIL'
    Assert-True (Test-DistroBrokenText -AnsiView $ansi) '含 NUL 的 ANSI 视图应判为发行版损坏'
}

Test-That 'UTF-16LE 视图（按 Unicode 解码）能命中' {
    $utf16 = "无法启动分发。错误代码: 6，失败步骤: 2`r`n错误代码: Wsl/Service/CreateInstance/E_FAIL`r`n"
    Assert-True (Test-DistroBrokenText -Utf16View $utf16) 'UTF-16 视图应判为发行版损坏'
}

Test-That '正常输出 ok 不误报' {
    $okAnsi = ConvertTo-AnsiViewOfUtf16 'ok'
    Assert-True (-not (Test-DistroBrokenText -AnsiView $okAnsi -Utf16View "ok`r`n")) 'ok 不应判为损坏'
}

Test-That '空输入不误报' {
    Assert-True (-not (Test-DistroBrokenText)) '空输入不应判为损坏'
    Assert-True (-not (Test-DistroBrokenText -AnsiView '' -Utf16View '')) '空字符串不应判为损坏'
}

Test-That '旧判据漏掉到新判据命中的差异被钉住（回归基线）' {
    $ansi = ConvertTo-AnsiViewOfUtf16 'Wsl/Service/CreateInstance/E_FAIL'
    # 未去 NUL 时，ANSI 视图里没有连续的 Wsl/Service —— 这正是 #720 的失效点
    Assert-True (-not ($ansi -match 'E_FAIL|CreateInstance|Wsl/Service')) '未去 NUL 的 ANSI 视图本不该命中（旧判据失效的回归基线）'
    Assert-True (Test-DistroBrokenText -AnsiView $ansi) '去 NUL 后必须命中'
}

Test-That '只有普通英文诊断、无失败标记时不误报' {
    $plain = ConvertTo-AnsiViewOfUtf16 'Press any key to continue'
    Assert-True (-not (Test-DistroBrokenText -AnsiView $plain -Utf16View "Press any key to continue`r`n")) '无失败标记不应判为损坏'
}

Write-Host ''
if ($script:failed -gt 0) {
    Write-Host ("preflight-docker.test: {0} passed, {1} FAILED" -f $script:passed, $script:failed)
    foreach ($f in $script:failures) { Write-Host ("  - " + $f) }
    exit 1
}
Write-Host ("preflight-docker.test: all {0} passed" -f $script:passed)
exit 0
