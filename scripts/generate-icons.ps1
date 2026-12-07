# Generate original Fluent 2 flat geometric icons and assets for FluentLogi.
# Zero gradients, zero glow effects, 100% original geometric vector rasterization.

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

try {
    Add-Type -AssemblyName System.Drawing.Common -ErrorAction Stop
} catch {
    Add-Type -AssemblyName System.Drawing -ErrorAction Stop
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$iconDir = Join-Path $repoRoot 'design\icon'
$bgDir = Join-Path $repoRoot 'design\bg'
$trayDir = Join-Path $repoRoot 'crates\openlogi-agent\assets'
$icnsDir = Join-Path $repoRoot 'crates\openlogi-desktop\icon'

foreach ($dir in @($iconDir, $bgDir, $trayDir, $icnsDir)) {
    if (-not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
}

function ConvertFrom-HexColor {
    param([Parameter(Mandatory)][string]$Hex)
    $clean = $Hex.TrimStart('#')
    $r = [Convert]::ToInt32($clean.Substring(0, 2), 16)
    $g = [Convert]::ToInt32($clean.Substring(2, 2), 16)
    $b = [Convert]::ToInt32($clean.Substring(4, 2), 16)
    return [System.Drawing.Color]::FromArgb(255, $r, $g, $b)
}

function New-RoundedRectPath {
    param(
        [float]$X,
        [float]$Y,
        [float]$Width,
        [float]$Height,
        [float]$Radius
    )
    $path = [System.Drawing.Drawing2D.GraphicsPath]::new()
    $maxRadius = [Math]::Min($Width, $Height) / 2.0
    $r = [Math]::Min([Math]::Max(0.0, $Radius), $maxRadius)

    if ($r -le 0.01) {
        $path.AddRectangle([System.Drawing.RectangleF]::new($X, $Y, $Width, $Height))
        return $path
    }

    # Vertical capsule special case avoids zero-length horizontal edges at top and bottom apexes.
    if ([Math]::Abs($r - ($Width / 2.0)) -lt 0.05 -and $Height -ge $Width) {
        $d = $Width
        $path.AddArc($X, $Y, $d, $d, 180.0, 180.0)
        $path.AddArc($X, $Y + $Height - $d, $d, $d, 0.0, 180.0)
        $path.CloseFigure()
        return $path
    }

    $d = $r * 2.0
    $path.AddArc($X, $Y, $d, $d, 180.0, 90.0)
    $path.AddArc($X + $Width - $d, $Y, $d, $d, 270.0, 90.0)
    $path.AddArc($X + $Width - $d, $Y + $Height - $d, $d, $d, 0.0, 90.0)
    $path.AddArc($X, $Y + $Height - $d, $d, $d, 90.0, 90.0)
    $path.CloseFigure()
    return $path
}

function ConvertTo-DownscaledPngBytes {
    param(
        [Parameter(Mandatory)][System.Drawing.Bitmap]$HiResBitmap,
        [Parameter(Mandatory)][int]$TargetSize
    )
    $dest = [System.Drawing.Bitmap]::new($TargetSize, $TargetSize, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    try {
        $dg = [System.Drawing.Graphics]::FromImage($dest)
        try {
            $dg.Clear([System.Drawing.Color]::Transparent)
            $dg.CompositingMode = [System.Drawing.Drawing2D.CompositingMode]::SourceOver
            $dg.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
            $dg.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            $dg.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
            $dg.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality

            $attr = [System.Drawing.Imaging.ImageAttributes]::new()
            try {
                $attr.SetWrapMode([System.Drawing.Drawing2D.WrapMode]::TileFlipXY)
                $destRect = [System.Drawing.Rectangle]::new(0, 0, $TargetSize, $TargetSize)
                $dg.DrawImage(
                    $HiResBitmap,
                    $destRect,
                    0,
                    0,
                    $HiResBitmap.Width,
                    $HiResBitmap.Height,
                    [System.Drawing.GraphicsUnit]::Pixel,
                    $attr
                )
            } finally {
                $attr.Dispose()
            }
        } finally {
            $dg.Dispose()
        }

        $ms = [System.IO.MemoryStream]::new()
        try {
            $dest.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
            return $ms.ToArray()
        } finally {
            $ms.Dispose()
        }
    } finally {
        $dest.Dispose()
    }
}

function Draw-MouseGlyph {
    param(
        [Parameter(Mandatory)][System.Drawing.Graphics]$Graphics,
        [Parameter(Mandatory)][float]$CenterX,
        [Parameter(Mandatory)][float]$CenterY,
        [Parameter(Mandatory)][float]$BodyWidth,
        [Parameter(Mandatory)][float]$BodyHeight,
        [Parameter(Mandatory)][float]$StrokeWidth,
        [Parameter(Mandatory)][System.Drawing.Color]$GlyphColor
    )
    $mx = $CenterX - ($BodyWidth / 2.0)
    $my = $CenterY - ($BodyHeight / 2.0)

    $mousePath = New-RoundedRectPath -X $mx -Y $my -Width $BodyWidth -Height $BodyHeight -Radius ($BodyWidth / 2.0)
    $pen = [System.Drawing.Pen]::new($GlyphColor, $StrokeWidth)
    try {
        $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
        $Graphics.DrawPath($pen, $mousePath)
    } finally {
        $pen.Dispose()
        $mousePath.Dispose()
    }

    $wheelW = [Math]::Max($StrokeWidth * 0.95, $BodyWidth * 0.19)
    $wheelH = $BodyHeight * 0.21
    $wx = $CenterX - ($wheelW / 2.0)
    $wy = $my + ($BodyHeight * 0.19)

    $wheelPath = New-RoundedRectPath -X $wx -Y $wy -Width $wheelW -Height $wheelH -Radius ($wheelW / 2.0)
    $brush = [System.Drawing.SolidBrush]::new($GlyphColor)
    try {
        $Graphics.FillPath($brush, $wheelPath)
    } finally {
        $brush.Dispose()
        $wheelPath.Dispose()
    }
}

function New-TileIconPngBytes {
    param(
        [Parameter(Mandatory)][int]$Size,
        [Parameter(Mandatory)][string]$TileHex,
        [Parameter(Mandatory)][string]$BorderHex,
        [Parameter(Mandatory)][string]$GlyphHex
    )
    $scale = if ($Size -ge 1024) { 2 } else { 4 }
    $hi = $Size * $scale

    $tileColor = ConvertFrom-HexColor -Hex $TileHex
    $borderColor = ConvertFrom-HexColor -Hex $BorderHex
    $glyphColor = ConvertFrom-HexColor -Hex $GlyphHex

    $bmp = [System.Drawing.Bitmap]::new($hi, $hi, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    try {
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        try {
            $g.Clear([System.Drawing.Color]::Transparent)
            $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
            $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
            $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality

            $insetTarget = [Math]::Max(0.5, [Math]::Round($Size * 0.03125, 2))
            $tileX = [float]($insetTarget * $scale)
            $tileY = [float]($insetTarget * $scale)
            $tileW = [float](($Size - (2.0 * $insetTarget)) * $scale)
            $tileH = $tileW
            $tileRadius = [float]($tileW * 0.22)

            $tilePath = New-RoundedRectPath -X $tileX -Y $tileY -Width $tileW -Height $tileH -Radius $tileRadius
            $tileBrush = [System.Drawing.SolidBrush]::new($tileColor)
            try {
                $g.FillPath($tileBrush, $tilePath)
            } finally {
                $tileBrush.Dispose()
                $tilePath.Dispose()
            }

            # 1px inner stroke (scaled proportionally above 256px so high-DPI masters match 256px appearance).
            $borderTarget = if ($Size -le 256) { 1.0 } elseif ($Size -le 512) { 2.0 } else { 4.0 }
            $borderW = [float]($borderTarget * $scale)
            $halfBorder = $borderW / 2.0
            $innerPath = New-RoundedRectPath `
                -X ($tileX + $halfBorder) `
                -Y ($tileY + $halfBorder) `
                -Width ($tileW - $borderW) `
                -Height ($tileH - $borderW) `
                -Radius ([Math]::Max(1.0, $tileRadius - $halfBorder))
            $borderPen = [System.Drawing.Pen]::new($borderColor, $borderW)
            try {
                $borderPen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
                $g.DrawPath($borderPen, $innerPath)
            } finally {
                $borderPen.Dispose()
                $innerPath.Dispose()
            }

            $cx = [float]($hi / 2.0)
            $cy = [float]($hi / 2.0)
            $mouseW = [float]($tileW * 0.38)
            $mouseH = [float]($tileW * 0.58)
            $strokeTarget = [Math]::Max(1.35, ($Size - (2.0 * $insetTarget)) * 0.062)
            $mouseStroke = [float]($strokeTarget * $scale)

            Draw-MouseGlyph `
                -Graphics $g `
                -CenterX $cx `
                -CenterY $cy `
                -BodyWidth $mouseW `
                -BodyHeight $mouseH `
                -StrokeWidth $mouseStroke `
                -GlyphColor $glyphColor
        } finally {
            $g.Dispose()
        }

        return ConvertTo-DownscaledPngBytes -HiResBitmap $bmp -TargetSize $Size
    } finally {
        $bmp.Dispose()
    }
}

function New-GlyphOnlyPngBytes {
    param(
        [Parameter(Mandatory)][int]$Size,
        [Parameter(Mandatory)][string]$GlyphHex,
        [float]$WidthFraction = 0.50,
        [float]$HeightFraction = 0.78,
        [float]$StrokeFraction = 0.067
    )
    $scale = if ($Size -ge 1024) { 2 } else { 4 }
    $hi = $Size * $scale
    $glyphColor = ConvertFrom-HexColor -Hex $GlyphHex

    $bmp = [System.Drawing.Bitmap]::new($hi, $hi, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    try {
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        try {
            $g.Clear([System.Drawing.Color]::Transparent)
            $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
            $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
            $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality

            $cx = [float]($hi / 2.0)
            $cy = [float]($hi / 2.0)
            $mouseW = [float]($hi * $WidthFraction)
            $mouseH = [float]($hi * $HeightFraction)
            $strokeTarget = [Math]::Max(1.5, $Size * $StrokeFraction)
            $mouseStroke = [float]($strokeTarget * $scale)

            Draw-MouseGlyph `
                -Graphics $g `
                -CenterX $cx `
                -CenterY $cy `
                -BodyWidth $mouseW `
                -BodyHeight $mouseH `
                -StrokeWidth $mouseStroke `
                -GlyphColor $glyphColor
        } finally {
            $g.Dispose()
        }

        return ConvertTo-DownscaledPngBytes -HiResBitmap $bmp -TargetSize $Size
    } finally {
        $bmp.Dispose()
    }
}

function Write-IcoFile {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][int[]]$Sizes,
        [Parameter(Mandatory)][hashtable]$PngFrames
    )
    $ms = [System.IO.MemoryStream]::new()
    $bw = [System.IO.BinaryWriter]::new($ms)
    try {
        # ICONDIR: Reserved (0), Type (1 = icon), Count
        $bw.Write([uint16]0)
        $bw.Write([uint16]1)
        $bw.Write([uint16]$Sizes.Count)

        $offset = [uint32](6 + (16 * $Sizes.Count))
        foreach ($sz in $Sizes) {
            [byte[]]$data = $PngFrames[$sz]
            $wByte = if ($sz -ge 256) { [byte]0 } else { [byte]$sz }
            $hByte = if ($sz -ge 256) { [byte]0 } else { [byte]$sz }
            $bw.Write($wByte)
            $bw.Write($hByte)
            $bw.Write([byte]0)
            $bw.Write([byte]0)
            $bw.Write([uint16]1)
            $bw.Write([uint16]32)
            $bw.Write([uint32]$data.Length)
            $bw.Write([uint32]$offset)
            $offset += [uint32]$data.Length
        }

        foreach ($sz in $Sizes) {
            [byte[]]$data = $PngFrames[$sz]
            $bw.Write($data)
        }

        $bw.Flush()
        [System.IO.File]::WriteAllBytes($Path, $ms.ToArray())
    } finally {
        $bw.Dispose()
        $ms.Dispose()
    }
}

function ConvertTo-BigEndianUInt32 {
    param([Parameter(Mandatory)][uint32]$Value)
    $bytes = [BitConverter]::GetBytes($Value)
    if ([BitConverter]::IsLittleEndian) {
        [Array]::Reverse($bytes)
    }
    return $bytes
}

function Write-IcnsFile {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][System.Collections.IDictionary]$Chunks
    )
    $totalLen = [uint32]8
    foreach ($type in $Chunks.Keys) {
        [byte[]]$png = $Chunks[$type]
        $totalLen += [uint32](8 + $png.Length)
    }

    $ms = [System.IO.MemoryStream]::new()
    try {
        $magic = [System.Text.Encoding]::ASCII.GetBytes('icns')
        $ms.Write($magic, 0, 4)
        $totalBytes = ConvertTo-BigEndianUInt32 -Value $totalLen
        $ms.Write($totalBytes, 0, 4)

        foreach ($type in $Chunks.Keys) {
            [byte[]]$png = $Chunks[$type]
            $typeBytes = [System.Text.Encoding]::ASCII.GetBytes([string]$type)
            if ($typeBytes.Length -ne 4) {
                throw "Invalid ICNS chunk type: $type"
            }
            $chunkLenBytes = ConvertTo-BigEndianUInt32 -Value ([uint32](8 + $png.Length))
            $ms.Write($typeBytes, 0, 4)
            $ms.Write($chunkLenBytes, 0, 4)
            $ms.Write($png, 0, $png.Length)
        }

        [System.IO.File]::WriteAllBytes($Path, $ms.ToArray())
    } finally {
        $ms.Dispose()
    }
}

# 1. Generate primary (fluentlogi) PNGs and multi-resolution ICO
$allPngSizes = @(1024, 512, 256, 128, 64, 48, 32, 24, 16)
$icoSizes = @(16, 24, 32, 48, 64, 128, 256)

$primaryFrames = @{}
foreach ($sz in $allPngSizes) {
    $primaryFrames[$sz] = New-TileIconPngBytes -Size $sz -TileHex '#005FB8' -BorderHex '#60CDFF' -GlyphHex '#FFFFFF'
}

[System.IO.File]::WriteAllBytes((Join-Path $iconDir 'fluentlogi.png'), $primaryFrames[1024])
foreach ($sz in @(512, 256, 128, 64, 48, 32, 16)) {
    [System.IO.File]::WriteAllBytes((Join-Path $iconDir "fluentlogi-$sz.png"), $primaryFrames[$sz])
}
Write-IcoFile -Path (Join-Path $iconDir 'fluentlogi.ico') -Sizes $icoSizes -PngFrames $primaryFrames

# 2. Generate alternate (fluentlogi-prism) PNG and multi-resolution ICO
$prismFrames = @{}
foreach ($sz in (@(1024) + $icoSizes)) {
    $prismFrames[$sz] = New-TileIconPngBytes -Size $sz -TileHex '#202020' -BorderHex '#3A3A3A' -GlyphHex '#60CDFF'
}
[System.IO.File]::WriteAllBytes((Join-Path $iconDir 'fluentlogi-prism.png'), $prismFrames[1024])
Write-IcoFile -Path (Join-Path $iconDir 'fluentlogi-prism.ico') -Sizes $icoSizes -PngFrames $prismFrames

# 3. Generate Icon Composer packages (fluentlogi.icon and fluentlogi-prism.icon) with flat solid fills
$primaryComposerAssets = Join-Path $iconDir 'fluentlogi.icon\Assets'
$prismComposerAssets = Join-Path $iconDir 'fluentlogi-prism.icon\Assets'
New-Item -ItemType Directory -Path $primaryComposerAssets -Force | Out-Null
New-Item -ItemType Directory -Path $prismComposerAssets -Force | Out-Null

$primaryLayerBytes = New-GlyphOnlyPngBytes -Size 1024 -GlyphHex '#FFFFFF' -WidthFraction 0.356 -HeightFraction 0.544 -StrokeFraction 0.058
$prismLayerBytes = New-GlyphOnlyPngBytes -Size 1024 -GlyphHex '#60CDFF' -WidthFraction 0.356 -HeightFraction 0.544 -StrokeFraction 0.058

[System.IO.File]::WriteAllBytes((Join-Path $primaryComposerAssets 'FluentLogi.png'), $primaryLayerBytes)
[System.IO.File]::WriteAllBytes((Join-Path $prismComposerAssets 'FluentLogi-1.png'), $prismLayerBytes)

$primaryIconJson = @'
{
  "fill" : {
    "solid" : "srgb:0.00000,0.37255,0.72157,1.00000"
  },
  "groups" : [
    {
      "layers" : [
        {
          "glass" : false,
          "image-name" : "FluentLogi.png",
          "name" : "FluentLogi"
        }
      ],
      "shadow" : {
        "kind" : "none",
        "opacity" : 0.0
      },
      "specular" : false,
      "translucency" : {
        "enabled" : false,
        "value" : 0.0
      }
    }
  ],
  "supported-platforms" : {
    "circles" : [
      "watchOS"
    ],
    "squares" : "shared"
  }
}
'@
[System.IO.File]::WriteAllText((Join-Path $iconDir 'fluentlogi.icon\icon.json'), $primaryIconJson, [System.Text.UTF8Encoding]::new($false))

$prismIconJson = @'
{
  "fill" : {
    "solid" : "srgb:0.12549,0.12549,0.12549,1.00000"
  },
  "groups" : [
    {
      "layers" : [
        {
          "glass" : false,
          "image-name" : "FluentLogi-1.png",
          "name" : "FluentLogi-1"
        }
      ],
      "shadow" : {
        "kind" : "none",
        "opacity" : 0.0
      },
      "specular" : false,
      "translucency" : {
        "enabled" : false,
        "value" : 0.0
      }
    }
  ],
  "supported-platforms" : {
    "circles" : [
      "watchOS"
    ],
    "squares" : "shared"
  }
}
'@
[System.IO.File]::WriteAllText((Join-Path $iconDir 'fluentlogi-prism.icon\icon.json'), $prismIconJson, [System.Text.UTF8Encoding]::new($false))

# 4. Generate valid AppIcon.icns container (ic07 = 128px, ic08 = 256px, ic09 = 512px)
$icnsChunks = [ordered]@{
    'ic07' = $primaryFrames[128]
    'ic08' = $primaryFrames[256]
    'ic09' = $primaryFrames[512]
}
Write-IcnsFile -Path (Join-Path $icnsDir 'AppIcon.icns') -Chunks $icnsChunks

# 5. Generate minimal clean flat DMG SVG backgrounds (#F3F3F3 and #202020)
$svgLight = @'
<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 760 480" width="760" height="480">
  <rect width="760" height="480" fill="#F3F3F3"/>
  <path d="M 356 250 L 404 250 M 392 238 L 404 250 L 392 262" fill="none" stroke="#8A8A8A" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
</svg>
'@
$svgDark = @'
<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 760 480" width="760" height="480">
  <rect width="760" height="480" fill="#202020"/>
  <path d="M 356 250 L 404 250 M 392 238 L 404 250 L 392 262" fill="none" stroke="#7A7A7A" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
</svg>
'@
[System.IO.File]::WriteAllText((Join-Path $bgDir 'fluentlogi-dmg-light.svg'), $svgLight, [System.Text.UTF8Encoding]::new($false))
[System.IO.File]::WriteAllText((Join-Path $bgDir 'fluentlogi-dmg-dark.svg'), $svgDark, [System.Text.UTF8Encoding]::new($false))

# 6. Generate 36x36 monochrome tray icons on transparent background
$trayDarkOnLight = New-GlyphOnlyPngBytes -Size 36 -GlyphHex '#1A1A1A' -WidthFraction 0.52 -HeightFraction 0.78 -StrokeFraction 0.067
$trayWhiteOnDark = New-GlyphOnlyPngBytes -Size 36 -GlyphHex '#FFFFFF' -WidthFraction 0.52 -HeightFraction 0.78 -StrokeFraction 0.067
$trayPrismAccent = New-GlyphOnlyPngBytes -Size 36 -GlyphHex '#0078D4' -WidthFraction 0.52 -HeightFraction 0.78 -StrokeFraction 0.067

[System.IO.File]::WriteAllBytes((Join-Path $trayDir 'tray-icon@2x.png'), $trayDarkOnLight)
[System.IO.File]::WriteAllBytes((Join-Path $trayDir 'tray-icon-white@2x.png'), $trayWhiteOnDark)
[System.IO.File]::WriteAllBytes((Join-Path $trayDir 'tray-icon-prism@2x.png'), $trayPrismAccent)

Write-Host 'Successfully generated all FluentLogi Fluent 2 icons and assets.'
