param(
  [string]$Version = "0.1.0",
  [switch]$SkipBuild,
  [switch]$SkipInstaller,
  [switch]$SkipZip
)
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

if (-not $SkipBuild) {
  Write-Host "[1/5] Building frontend..."
  npm run --prefix apps/gui build
  if ($LASTEXITCODE -ne 0) { throw "frontend build failed" }
  Write-Host "[2/5] Building Rust release binaries..."
  cargo build --workspace --release
  if ($LASTEXITCODE -ne 0) { throw "workspace release build failed" }
  cargo build --release --manifest-path apps/gui/src-tauri/Cargo.toml --features custom-protocol
  if ($LASTEXITCODE -ne 0) { throw "GUI release build failed" }
}

$Stage = Join-Path $Root "dist\RShell-$Version-win-x64"
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
$Res = Join-Path $Stage "resources"
$Scripts = Join-Path $Res "scripts"
$SkillSrc = Join-Path $Root "skills\rshell"
if (-not (Test-Path (Join-Path $SkillSrc "SKILL.md"))) { throw "missing maintained skill: $SkillSrc\SKILL.md" }
New-Item -ItemType Directory -Force -Path $Stage, $Scripts, (Join-Path $Res "skills") | Out-Null

$Cli = Join-Path $Root "target\release\rshell.exe"
$Daemon = Join-Path $Root "target\release\rshelld.exe"
$Gui = Join-Path $Root "apps\gui\src-tauri\target\release\rshell-gui.exe"
if (-not (Test-Path $Gui)) { $Gui = Join-Path $Root "target\release\rshell-gui.exe" }
foreach ($f in @($Cli, $Daemon, $Gui)) {
  if (-not (Test-Path $f)) { throw "missing release binary: $f" }
}
Copy-Item $Cli (Join-Path $Stage "rshell.exe")
Copy-Item $Daemon (Join-Path $Stage "rshelld.exe")
Copy-Item $Gui (Join-Path $Stage "rshell-gui.exe")
Copy-Item (Join-Path $Root "installer\helpers\*.ps1") $Scripts
Copy-Item $SkillSrc (Join-Path $Res "skills\rshell") -Recurse -Force
Copy-Item (Join-Path $Root "README.md") (Join-Path $Res "README.md") -ErrorAction SilentlyContinue
if (Test-Path (Join-Path $Root "docs")) {
  New-Item -ItemType Directory -Force -Path (Join-Path $Res "docs") | Out-Null
  Copy-Item (Join-Path $Root "docs\REQUIREMENTS.md") (Join-Path $Res "docs") -ErrorAction SilentlyContinue
  Copy-Item (Join-Path $Root "docs\tests") (Join-Path $Res "docs\tests") -Recurse -ErrorAction SilentlyContinue
}
Set-Content -Path (Join-Path $Stage "VERSION.txt") -Value "RShell $Version" -Encoding ascii

Write-Host "[3/5] Staging complete: $Stage"

$Setup = Join-Path $Root "dist\RShell_${Version}_x64-setup.exe"
if (-not $SkipInstaller) {
  Write-Host "[4/5] Building NSIS installer..."
  $Makensis = $null
  foreach ($p in @("C:\Program Files (x86)\NSIS\makensis.exe", "C:\Program Files\NSIS\makensis.exe")) {
    if (Test-Path $p) { $Makensis = $p; break }
  }
  if (-not $Makensis) {
    $cmd = Get-Command makensis.exe -ErrorAction SilentlyContinue
    if ($cmd) { $Makensis = $cmd.Source }
  }
  if (-not $Makensis) { throw "makensis.exe not found (install NSIS 3)" }
  & $Makensis "/DVERSION=$Version" "/DSTAGE_DIR=$Stage" "/DOUT_FILE=$Setup" (Join-Path $Root "installer\RShell.nsi")
  if ($LASTEXITCODE -ne 0) { throw "makensis failed" }
  Write-Host "Installer: $Setup"
}

if (-not $SkipZip) {
  $Zip = Join-Path $Root "dist\RShell_${Version}_x64-portable.zip"
  if (Test-Path $Zip) { Remove-Item -Force $Zip }
  Compress-Archive -Path (Join-Path $Stage "*") -DestinationPath $Zip -Force
  Write-Host "[5/5] Portable zip: $Zip"
}
Write-Host "Done."
