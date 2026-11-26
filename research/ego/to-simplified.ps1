# 简体归一：用 Windows 内核的 LCMapStringEx(LCMAP_SIMPLIFIED_CHINESE)。
# 逐行文本进出（不用 JSON：Windows PowerShell 5.1 的 JSON 往返不稳）。
param([Parameter(Mandatory=$true)][string]$InFile, [Parameter(Mandatory=$true)][string]$OutFile)

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class LC {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern int LCMapStringEx(string lpLocaleName, uint dwMapFlags,
        string lpSrcStr, int cchSrc, StringBuilder lpDestStr, int cchDest,
        IntPtr lpVersionInformation, IntPtr lpReserved, IntPtr sortHandle);
    public static string ToSimplified(string s) {
        const uint LCMAP_SIMPLIFIED_CHINESE = 0x02000000;
        if (string.IsNullOrEmpty(s)) return s;
        int n = LCMapStringEx("zh-CN", LCMAP_SIMPLIFIED_CHINESE, s, s.Length,
            null, 0, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
        if (n <= 0) return s;
        var sb = new StringBuilder(n);
        LCMapStringEx("zh-CN", LCMAP_SIMPLIFIED_CHINESE, s, s.Length, sb, n,
            IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
        return sb.ToString();
    }
}
"@

$lines = [System.IO.File]::ReadAllLines($InFile, [System.Text.Encoding]::UTF8)
$out = New-Object System.Collections.Generic.List[string]
foreach ($line in $lines) {
    $out.Add([LC]::ToSimplified($line))
}
[System.IO.File]::WriteAllLines($OutFile, $out, (New-Object System.Text.UTF8Encoding($false)))
Write-Output ("converted " + $out.Count)
