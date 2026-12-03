<#
.SYNOPSIS
    统一入口：写 GitHub issue / comment，并拒绝乱码内容。

.DESCRIPTION
    为什么需要它（#458）：
      自动化用 PowerShell 5.1 写中文正文时，若经 `Out-File` / `Set-Content` / `>` / `>>`
      落盘，默认编码不是 UTF-8；gh 再按 UTF-8 读，就会产出「UTF-8 字节被当 GBK 读」的乱码。
      #458 的正文就是这样：第一行正常，之后整段变成 `闃诲锛氶潪鏈夐檺...`。

    本脚本做三件事：
      1. 严格按 UTF-8 读正文文件（缺 BOM 也能正确读）；
      2. **先校验**：出现替换字符或乱码特征字时直接失败，不往上贴；
      3. 用规范化后的 UTF-8（无 BOM）临时文件 + `--body-file` 调 gh。

    正文里不要自己带 BOM。标题仍走 `--title` 参数（实测参数通道不会乱码）。

.PARAMETER Action
    issue  = 新建 issue（需要 -Title）
    comment = 给已有 issue 评论（需要 -Number）

.PARAMETER BodyFile
    正文文件路径（UTF-8）。

.PARAMETER Title
    新建 issue 时的标题。

.PARAMETER Number
    评论时的 issue 号。

.PARAMETER Label
    新建 issue 时的标签，可多个。

.PARAMETER DryRun
    只校验与规范化，不调用 gh。

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gh-write.ps1 `
      -Action comment -Number 458 -BodyFile D:\tmp\body.md

.NOTES
    退出码：0 = 成功；2 = 正文乱码或为空（未提交）；1 = gh 失败
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][ValidateSet('issue', 'comment')][string]$Action,
    [Parameter(Mandatory = $true)][string]$BodyFile,
    [string]$Title,
    [int]$Number,
    [string[]]$Label,
    [switch]$DryRun
)

$ErrorActionPreference = 'Continue'

if (-not (Test-Path -LiteralPath $BodyFile)) {
    Write-Host "gh-write: 正文文件不存在：$BodyFile"
    exit 2
}

# 严格按 UTF-8 读；文件缺 BOM 时 PowerShell 5.1 的 Get-Content 会按 ANSI 读坏，所以不用它
$text = [System.IO.File]::ReadAllText((Resolve-Path -LiteralPath $BodyFile).Path, [System.Text.Encoding]::UTF8)
if ([string]::IsNullOrWhiteSpace($text)) {
    Write-Host "gh-write: 正文为空"
    exit 2
}

# 去掉可能被写进来的 BOM 字符
$text = $text.TrimStart([char]0xFEFF)

# 校验：替换字符（解码失败的标志）
if ($text.IndexOf([char]0xFFFD) -ge 0) {
    Write-Host "gh-write: 正文含替换字符 U+FFFD —— 上游解码已经失败，拒绝提交。"
    Write-Host "          用 [System.IO.File]::WriteAllText(path, text, UTF8Encoding(false)) 重写正文。"
    exit 2
}

# 校验：UTF-8 被当 GBK 读的特征字。正常中文里几乎不出现这些字。
$markers = [char[]]'锛鐨銆鈥鏄浣鍜璇寮鍒闃鎴绋鍔'
$cjk = ($text.ToCharArray() | Where-Object { [int]$_ -ge 0x4E00 -and [int]$_ -le 0x9FFF }).Count
if ($cjk -ge 20) {
    $hit = ($text.ToCharArray() | Where-Object { $markers -contains $_ }).Count
    $ratio = 100.0 * $hit / $cjk
    if ($ratio -gt 2) {
        Write-Host ("gh-write: 正文疑似乱码（GBK 特征字占中日韩字符 {0:N1}%），拒绝提交。" -f $ratio)
        Write-Host "          典型成因：Out-File / Set-Content / > / >> 落盘，或用 Get-Content 读 UTF-8。"
        Write-Host "          改用 [System.IO.File]::WriteAllText(path, text, UTF8Encoding(false))。"
        exit 2
    }
}

# 规范化写出：UTF-8 无 BOM，交给 gh 读
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("gh-body-{0}.md" -f [guid]::NewGuid().ToString('N'))
[System.IO.File]::WriteAllText($tmp, $text, (New-Object System.Text.UTF8Encoding($false)))

try {
    if ($DryRun) {
        Write-Host "gh-write: 校验通过（DryRun，未提交）。规范化后 $($text.Length) 字符。"
        exit 0
    }

    if ($Action -eq 'issue') {
        if ([string]::IsNullOrWhiteSpace($Title)) { Write-Host "gh-write: issue 需要 -Title"; exit 2 }
        $ghArgs = @('issue', 'create', '--title', $Title, '--body-file', $tmp)
        foreach ($l in $Label) { $ghArgs += @('--label', $l) }
    } else {
        if ($Number -le 0) { Write-Host "gh-write: comment 需要 -Number"; exit 2 }
        $ghArgs = @('issue', 'comment', "$Number", '--body-file', $tmp)
    }

    $out = & gh @ghArgs 2>&1
    $code = $LASTEXITCODE
    $out | ForEach-Object { Write-Host $_ }
    exit $code
}
finally {
    Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
}
