param(
  [Parameter(Mandatory=$true)][string]$RecordFile
)
$ErrorActionPreference = 'SilentlyContinue'
if (-not (Test-Path -LiteralPath $RecordFile)) { exit 0 }
$lines = @(Get-Content -LiteralPath $RecordFile | Where-Object { $_ -and $_.Trim() -ne '' })
foreach ($line in $lines) {
  $target = $line.Trim()
  if (-not $target) { continue }
  $marker = Join-Path $target '.rshell-skill'
  if (Test-Path -LiteralPath $target) {
    if (Test-Path -LiteralPath $marker) {
      Remove-Item -LiteralPath $target -Recurse -Force
    }
  }
}
exit 0
