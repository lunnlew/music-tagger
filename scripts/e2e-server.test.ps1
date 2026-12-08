# e2e-server.ps1 的新鲜度判据测试（#752 / 父单 #746）。
#
# 为什么需要：这条判据的全部价值就是「旧二进制不许拿来跑 e2e」。
# #746 把「服务端不发 members」误判成「同路径重复组崩溃」，根因就是没人检查
# target\release\mt-server.exe 是不是比源码旧。判据写错（比如同龄算新、
# 只看顶层文件、源目录缺失时判过期）会让同类假红重新发生，而且更难发现 ——
# 它不会报错，只会安静放行。
#
# 这是判据的行为测试：dot-source 生产脚本只加载纯函数，喂构造的时间戳与临时目录。
# 不依赖 Docker、不起服务、不碰 target\。
#
# Run: powershell -NoProfile -ExecutionPolicy Bypass -File scripts\e2e-server.test.ps1
# Exit: 0 = 全过，1 = 有失败

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$scriptPath = Join-Path $PSScriptRoot 'e2e-server.ps1'
if (-not (Test-Path -LiteralPath $scriptPath)) { Write-Host 'e2e-server.ps1 not found next to this test'; exit 1 }

# 主体被 $MyInvocation 守卫挡住：dot-source 只加载函数，不会起服务。
. $scriptPath
$ErrorActionPreference = 'Stop'
if (-not (Get-Command Test-BinaryFresh -ErrorAction SilentlyContinue)) {
    Write-Host 'Test-BinaryFresh not found after dot-sourcing e2e-server.ps1'
    exit 1
}
if (-not (Get-Command Get-NewestSourceMtime -ErrorAction SilentlyContinue)) {
    Write-Host 'Get-NewestSourceMtime not found after dot-sourcing e2e-server.ps1'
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

$script:tmpRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("e2e-server-test-" + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $script:tmpRoot -Force

try {

    Test-That 'exe 比最新源文件新 ⇒ 放行' {
        $exe = Get-Date '2026-12-05 21:00:00'
        $src = Get-Date '2026-12-05 20:29:00'
        $v = Test-BinaryFresh -ExeMtime $exe -NewestSourceMtime $src -ExePath 'x' -SourceRoot 'y'
        Assert-True $v.Fresh '应判新鲜'
    }

    Test-That 'exe 比最新源文件旧 ⇒ 判过期（#746 的原始缺陷）' {
        $exe = Get-Date '2026-12-04 20:28:00'
        $src = Get-Date '2026-12-05 20:29:00'
        $v = Test-BinaryFresh -ExeMtime $exe -NewestSourceMtime $src -ExePath 'x' -SourceRoot 'y'
        Assert-True (-not $v.Fresh) '应判过期'
    }

    Test-That 'exe 与最新源文件同龄 ⇒ 判过期（必须严格晚于，不能 >=）' {
        $same = Get-Date '2026-12-05 20:29:00'
        $v = Test-BinaryFresh -ExeMtime $same -NewestSourceMtime $same -ExePath 'x' -SourceRoot 'y'
        Assert-True (-not $v.Fresh) '同龄应判过期'
    }

    Test-That '过期原因里给出能直接跑的构建命令' {
        $v = Test-BinaryFresh -ExeMtime (Get-Date '2026-12-04 20:28:00') `
            -NewestSourceMtime (Get-Date '2026-12-05 20:29:00') -ExePath 'x' -SourceRoot 'y'
        Assert-True ($v.Reason -match 'cargo build') ('Reason 未给构建命令：' + $v.Reason)
    }

    Test-That '源目录缺失（拿不到源 mtime）⇒ 不误杀，放行并说明跳过' {
        $v = Test-BinaryFresh -ExeMtime (Get-Date '2026-12-04 20:28:00') `
            -NewestSourceMtime $null -ExePath 'x' -SourceRoot 'missing'
        Assert-True $v.Fresh '拿不到源 mtime 时不应判过期'
        Assert-True ($v.Reason -match '跳过') ('Reason 未说明跳过：' + $v.Reason)
    }

    Test-That 'Get-NewestSourceMtime 递归取最深层 .rs 的最大 mtime' {
        $root = Join-Path $script:tmpRoot 'src'
        $deep = Join-Path $root 'routes'
        $null = New-Item -ItemType Directory -Path $deep -Force
        $old = Join-Path $root 'old.rs'
        $new = Join-Path $deep 'new.rs'
        [System.IO.File]::WriteAllText($old, '// old')
        Start-Sleep -Milliseconds 30
        [System.IO.File]::WriteAllText($new, '// new')
        [System.IO.File]::SetLastWriteTime($old, (Get-Date '2026-12-01 10:00:00'))
        [System.IO.File]::SetLastWriteTime($new, (Get-Date '2026-12-05 20:29:00'))
        $newest = Get-NewestSourceMtime -SourceRoot $root
        Assert-True ($null -ne $newest) '应拿到 mtime'
        Assert-True ((([datetime]$newest) -eq (Get-Date '2026-12-05 20:29:00'))) (
            '未取到最深层最新文件：' + $newest)
    }

    Test-That 'Get-NewestSourceMtime 忽略非 .rs 文件' {
        $root = Join-Path $script:tmpRoot 'src2'
        $null = New-Item -ItemType Directory -Path $root -Force
        $rs = Join-Path $root 'a.rs'
        $txt = Join-Path $root 'b.txt'
        [System.IO.File]::WriteAllText($rs, '// a')
        [System.IO.File]::WriteAllText($txt, 'b')
        [System.IO.File]::SetLastWriteTime($rs, (Get-Date '2026-12-01 10:00:00'))
        [System.IO.File]::SetLastWriteTime($txt, (Get-Date '2026-12-06 10:00:00'))
        $newest = Get-NewestSourceMtime -SourceRoot $root
        Assert-True ($null -ne $newest) '应拿到 mtime'
        Assert-True ((([datetime]$newest) -eq (Get-Date '2026-12-01 10:00:00'))) (
            '把非 .rs 文件算进去了：' + $newest)
    }

    Test-That 'Get-NewestSourceMtime 目录不存在 ⇒ $null' {
        $newest = Get-NewestSourceMtime -SourceRoot (Join-Path $script:tmpRoot 'nope')
        Assert-True ($null -eq $newest) '应返回 $null'
    }

    Test-That 'Wait-HttpReady 对没人监听的端口在超时内返回 $false' {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $ok = Wait-HttpReady -Base 'http://127.0.0.1:1' -TimeoutSeconds 2
        $sw.Stop()
        Assert-True (-not $ok) '不应就绪'
        Assert-True ($sw.Elapsed.TotalSeconds -lt 10) ('等待过久：' + $sw.Elapsed.TotalSeconds)
    }

} finally {
    Remove-Item -LiteralPath $script:tmpRoot -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host ''
if ($script:failed -gt 0) {
    Write-Host ("FAILED {0} / {1}" -f $script:failed, ($script:passed + $script:failed))
    $script:failures | ForEach-Object { Write-Host ('  - ' + $_) }
    exit 1
}
Write-Host ("PASSED {0}" -f $script:passed)
exit 0
