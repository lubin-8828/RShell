# Removes RShell/<ref> entries stored in Windows Credential Manager.
$ErrorActionPreference = 'SilentlyContinue'
$out = & cmdkey.exe /list 2>$null
$targets = New-Object System.Collections.Generic.List[string]
foreach ($line in $out) {
  if ($line -match '^\s*Target:\s*(.+)\s*$') {
    $t = $matches[1].Trim()
    if ($t -like 'RShell/*') { $targets.Add($t) }
  }
}
foreach ($t in ($targets | Select-Object -Unique)) {
  & cmdkey.exe "/delete:$t" | Out-Null
}
