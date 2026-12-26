Add-Type -AssemblyName System.Drawing
$dir = Join-Path $PSScriptRoot '..\apps\gui\src-tauri\icons'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
function New-Icon([int]$size, [string]$path) {
  $bmp = New-Object System.Drawing.Bitmap($size, $size)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.SmoothingMode = 'AntiAlias'
  $g.Clear([System.Drawing.Color]::FromArgb(15, 23, 42))
  $brush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(56, 189, 248))
  $font = New-Object System.Drawing.Font('Consolas', [float]($size * 0.42), [System.Drawing.FontStyle]::Bold, [System.Drawing.GraphicsUnit]::Pixel)
  $fmt = New-Object System.Drawing.StringFormat
  $fmt.Alignment = 'Center'; $fmt.LineAlignment = 'Center'
  $g.DrawString('>_', $font, $brush, (New-Object System.Drawing.RectangleF(0, 0, $size, $size)), $fmt)
  $g.Dispose()
  $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
  if ($size -eq 256) {
    $iconPath = Join-Path $dir 'icon.ico'
    $icoBmp = New-Object System.Drawing.Bitmap(32, 32)
    $g2 = [System.Drawing.Graphics]::FromImage($icoBmp)
    $g2.InterpolationMode = 'HighQualityBicubic'
    $g2.DrawImage($bmp, 0, 0, 32, 32)
    $g2.Dispose()
    $hIcon = $icoBmp.GetHicon()
    $icon = [System.Drawing.Icon]::FromHandle($hIcon)
    $fs = [System.IO.File]::Open($iconPath, [System.IO.FileMode]::Create)
    $icon.Save($fs)
    $fs.Close()
  }
  $bmp.Dispose()
}
New-Icon 32 (Join-Path $dir '32x32.png')
New-Icon 128 (Join-Path $dir '128x128.png')
New-Icon 256 (Join-Path $dir '128x128@2x.png')
