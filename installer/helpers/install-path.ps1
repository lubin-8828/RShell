param([Parameter(Mandatory=$true)][string]$Dir)
$ErrorActionPreference = 'Stop'

function Broadcast-EnvironmentChange {
  try {
    Add-Type -Namespace RShellInstaller -Name NativeMethods -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode, SetLastError = true)]
public static extern System.IntPtr SendMessageTimeout(System.IntPtr hWnd, uint Msg, System.UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out System.UIntPtr lpdwResult);
'@
    $result = [System.UIntPtr]::Zero
    [void][RShellInstaller.NativeMethods]::SendMessageTimeout(
      [System.IntPtr]0xffff, 0x001A, [System.UIntPtr]::Zero, 'Environment', 0x0002, 5000, [ref]$result)
  } catch {
    # Broadcasting is best-effort; PATH registry update is authoritative.
  }
}

function Normalize-PathEntry([string]$Entry) {
  $t = $Entry.Trim()
  if ($t.Length -ge 2 -and $t.StartsWith('"') -and $t.EndsWith('"')) {
    $t = $t.Substring(1, $t.Length - 2).Trim()
  }
  $t = $t.TrimEnd('\')
  if ($t -eq '') { return '' }
  try { return [System.IO.Path]::GetFullPath($t).TrimEnd('\').ToLowerInvariant() } catch { return $t.ToLowerInvariant() }
}

try {
  $dir = [System.IO.Path]::GetFullPath($Dir).TrimEnd('\')
  $key = 'HKCU:\Environment'
  $cur = ''
  try { $cur = (Get-ItemProperty -Path $key -Name Path -ErrorAction Stop).Path } catch { $cur = '' }
  if ($null -eq $cur) { $cur = '' }
  $parts = @($cur -split ';' | Where-Object { $_ -and $_.Trim() -ne '' })
  $target = Normalize-PathEntry $dir
  $exists = $false
  foreach ($p in $parts) {
    if ((Normalize-PathEntry $p) -eq $target) { $exists = $true; break }
  }
  if (-not $exists) {
    $parts += $dir
    Set-ItemProperty -Path $key -Name Path -Value ($parts -join ';') -Type ExpandString
    Broadcast-EnvironmentChange
  }
  exit 0
} catch {
  exit 1
}
