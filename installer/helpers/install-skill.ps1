param(
  [Parameter(Mandatory=$true)][string]$Source,
  [Parameter(Mandatory=$true)][string]$TargetRoot,
  [string]$RecordFile = ''
)
$ErrorActionPreference = 'Stop'
try {
  $src = [System.IO.Path]::GetFullPath($Source)
  if (-not (Test-Path -LiteralPath (Join-Path $src 'SKILL.md'))) {
    throw "RShell skill source missing SKILL.md: $src"
  }
  $root = [System.IO.Path]::GetFullPath($TargetRoot)
  New-Item -ItemType Directory -Force -Path $root | Out-Null
  $dest = Join-Path $root 'rshell'
  if (Test-Path -LiteralPath $dest) {
    Remove-Item -LiteralPath $dest -Recurse -Force
  }
  New-Item -ItemType Directory -Force -Path $dest | Out-Null
  Copy-Item -Path (Join-Path $src '*') -Destination $dest -Recurse -Force
  Set-Content -LiteralPath (Join-Path $dest '.rshell-skill') -Value 'Installed by RShell installer' -Encoding Ascii

  if ($RecordFile -ne '') {
    $record = [System.IO.Path]::GetFullPath($RecordFile)
    $lines = @()
    if (Test-Path -LiteralPath $record) {
      $lines = @(Get-Content -LiteralPath $record | Where-Object { $_ -and $_.Trim() -ne '' })
    }
    if ($lines -notcontains $dest) { $lines += $dest }
    Set-Content -LiteralPath $record -Value $lines -Encoding UTF8
  }
  exit 0
} catch {
  Write-Error $_
  exit 1
}
