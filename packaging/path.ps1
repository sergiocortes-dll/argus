# Usage: path.ps1 add|remove <folder>. Edits the user PATH, keeping its %VARS% unexpanded.
param(
    [Parameter(Mandatory)][ValidateSet('add', 'remove')][string]$Action,
    [Parameter(Mandatory)][string]$Dir
)
$ErrorActionPreference = 'Stop'
$Dir = $Dir.TrimEnd('\')
$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
$path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
$parts = @($path -split ';' | Where-Object { $_ })
$others = @($parts | Where-Object { $_.TrimEnd('\') -ne $Dir })
$present = $others.Count -ne $parts.Count
if ($present -eq ($Action -eq 'add')) { exit 0 }
if ($Action -eq 'add') { $others += $Dir }
$key.SetValue('Path', ($others -join ';'), 'ExpandString')
# Clearing a variable that does not exist still tells running programs to reload the environment.
[Environment]::SetEnvironmentVariable('ARGUS_PATH_REFRESH', $null, 'User')
Write-Output "PATH: $Action $Dir"
