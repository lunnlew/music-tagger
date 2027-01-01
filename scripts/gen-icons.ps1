$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$dir = '<LOCAL_WORK>\music-tagger\crates\mt-app\icons'
New-Item -ItemType Directory -Force -Path $dir | Out-Null

$bg = [System.Drawing.Color]::FromArgb(255, 204, 69, 32)
$white = [System.Drawing.Color]::White

function New-IconPng([int]$size, [string]$path) {
  $bmp = [System.Drawing.Bitmap]::new($size, $size)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
  $g.Clear([System.Drawing.Color]::Transparent)

  $x = [int](0.04 * $size)
  $w = [int](0.92 * $size)
  $r = [int](0.20 * $size)
  $p = [System.Drawing.Drawing2D.GraphicsPath]::new()
  $p.AddArc($x, $x, $r, $r, 180, 90)
  $p.AddArc($x + $w - $r, $x, $r, $r, 270, 90)
  $p.AddArc($x + $w - $r, $x + $w - $r, $r, $r, 0, 90)
  $p.AddArc($x, $x + $w - $r, $r, $r, 90, 90)
  $p.CloseFigure()

  $bgBrush = [System.Drawing.SolidBrush]::new($bg)
  $whiteBrush = [System.Drawing.SolidBrush]::new($white)
  $g.FillPath($bgBrush, $p)

  $c = [int](0.5 * $size)
  $d = [int](0.56 * $size)
  $g.FillEllipse($whiteBrush, $c - [int]($d / 2), $c - [int]($d / 2), $d, $d)

  $d2 = [int](0.20 * $size)
  $g.FillEllipse($bgBrush, $c - [int]($d2 / 2), $c - [int]($d2 / 2), $d2, $d2)

  $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
  $bgBrush.Dispose(); $whiteBrush.Dispose(); $p.Dispose(); $g.Dispose(); $bmp.Dispose()
}

New-IconPng 32  (Join-Path $dir '32x32.png')
New-IconPng 128 (Join-Path $dir '128x128.png')
New-IconPng 256 (Join-Path $dir '128x128@2x.png')
New-IconPng 512 (Join-Path $dir 'icon.png')

$png = [System.IO.File]::ReadAllBytes((Join-Path $dir '128x128@2x.png'))
$ms = [System.IO.MemoryStream]::new()
$bw = [System.IO.BinaryWriter]::new($ms)
$bw.Write([uint16]0)
$bw.Write([uint16]1)
$bw.Write([uint16]1)
$bw.Write([byte]0)
$bw.Write([byte]0)
$bw.Write([byte]0)
$bw.Write([byte]0)
$bw.Write([uint16]1)
$bw.Write([uint16]32)
$bw.Write([uint32]$png.Length)
$bw.Write([uint32]22)
$bw.Write($png)
$bw.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $dir 'icon.ico'), $ms.ToArray())
$bw.Dispose(); $ms.Dispose()

Get-ChildItem $dir | Select-Object Name, Length | Format-Table -AutoSize