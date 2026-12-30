[CmdletBinding()]
param(
    [string]$OutPng = ""
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

if ([string]::IsNullOrWhiteSpace($OutPng)) {
    $OutPng = Join-Path $PSScriptRoot "..\assets\icon-source.png"
}

$outDir = Split-Path -Parent $OutPng
if (-not [string]::IsNullOrWhiteSpace($outDir) -and -not (Test-Path -LiteralPath $outDir)) {
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
}

function New-RoundedRectPath {
    param([float]$X, [float]$Y, [float]$Width, [float]$Height, [float]$Radius)
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $Radius * 2.0
    $path.AddArc($X, $Y, $d, $d, 180, 90)
    $path.AddArc($X + $Width - $d, $Y, $d, $d, 270, 90)
    $path.AddArc($X + $Width - $d, $Y + $Height - $d, $d, $d, 0, 90)
    $path.AddArc($X, $Y + $Height - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

$size = 1024
$bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$g = [System.Drawing.Graphics]::FromImage($bmp)

try {
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $pad = 24.0
    $sqSize = [float]($size - 2.0 * $pad)
    $sqRadius = 215.0

    # Charcoal rounded squircle matching CaelApps icon family
    $outerPath = New-RoundedRectPath -X $pad -Y $pad -Width $sqSize -Height $sqSize -Radius $sqRadius
    try {
        $bgBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
            [System.Drawing.PointF]::new($pad, $pad),
            [System.Drawing.PointF]::new($pad + $sqSize, $pad + $sqSize),
            [System.Drawing.Color]::FromArgb(255, 0x14, 0x17, 0x1C),
            [System.Drawing.Color]::FromArgb(255, 0x1C, 0x21, 0x28)
        )
        $g.FillPath($bgBrush, $outerPath)
        $bgBrush.Dispose()

        $rimInset = 10.0
        $rimPath = New-RoundedRectPath -X ($pad + $rimInset) -Y ($pad + $rimInset) -Width ($sqSize - 2.0 * $rimInset) -Height ($sqSize - 2.0 * $rimInset) -Radius ($sqRadius - $rimInset)
        $rimBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
            [System.Drawing.PointF]::new($pad, $pad),
            [System.Drawing.PointF]::new($pad + $sqSize, $pad + $sqSize),
            [System.Drawing.Color]::FromArgb(255, 0x4B, 0x55, 0x63),
            [System.Drawing.Color]::FromArgb(255, 0x2B, 0x31, 0x3A)
        )
        $rimPen = New-Object System.Drawing.Pen($rimBrush, 14.0)
        $g.DrawPath($rimPen, $rimPath)
        $rimPen.Dispose()
        $rimBrush.Dispose()
        $rimPath.Dispose()

        $edgePen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(180, 0x0B, 0x0D, 0x10), 4.0)
        $g.DrawPath($edgePen, $outerPath)
        $edgePen.Dispose()
    } finally {
        $outerPath.Dispose()
    }

    # Amber-Gold zipper glyph (#FBBF24 -> #D97706) representing CaelZip compression
    $goldBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        [System.Drawing.PointF]::new(240.0, 170.0),
        [System.Drawing.PointF]::new(784.0, 860.0),
        [System.Drawing.Color]::FromArgb(255, 0xFB, 0xBF, 0x24),
        [System.Drawing.Color]::FromArgb(255, 0xD9, 0x77, 0x06)
    )
    try {
        # Outer archive box frame
        $boxPen = New-Object System.Drawing.Pen($goldBrush, 52.0)
        $boxPen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
        $boxPath = New-RoundedRectPath -X 232.0 -Y 184.0 -Width 560.0 -Height 656.0 -Radius 88.0
        $g.DrawPath($boxPen, $boxPath)
        $boxPath.Dispose()
        $boxPen.Dispose()

        # Interlocking zipper teeth along vertical center (x = 512)
        $toothW = 110.0
        $toothH = 44.0
        $ys = @(252.0, 324.0, 396.0, 468.0, 540.0)
        for ($i = 0; $i -lt $ys.Length; $i++) {
            $tx = if ($i % 2 -eq 0) { 398.0 } else { 516.0 }
            $tooth = New-RoundedRectPath -X $tx -Y $ys[$i] -Width $toothW -Height $toothH -Radius 16.0
            $g.FillPath($goldBrush, $tooth)
            $tooth.Dispose()
        }

        # Zipper pull tab
        $slider = New-RoundedRectPath -X 428.0 -Y 618.0 -Width 168.0 -Height 162.0 -Radius 44.0
        $g.FillPath($goldBrush, $slider)
        $slider.Dispose()

        # Cut-out eyelet inside pull tab
        $eyeBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 0x17, 0x1B, 0x21))
        $eye = New-RoundedRectPath -X 476.0 -Y 692.0 -Width 72.0 -Height 52.0 -Radius 18.0
        $g.FillPath($eyeBrush, $eye)
        $eye.Dispose()
        $eyeBrush.Dispose()
    } finally {
        $goldBrush.Dispose()
    }

    $resolvedOut = [System.IO.Path]::GetFullPath($OutPng)
    $bmp.Save($resolvedOut, [System.Drawing.Imaging.ImageFormat]::Png)
    Write-Output "Generated $resolvedOut (${size}x${size})"
} finally {
    $g.Dispose()
    $bmp.Dispose()
}
