# Installs, runs and uninstalls the built packages. Changes PATH and Program Files: for CI machines only.
$ErrorActionPreference = 'Stop'
trap { Write-Output "::error title=installers::$_"; exit 1 }
if (-not $env:CI) { throw 'refusing to install packages outside CI' }

function Full-Path {
    $m = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    $u = [Environment]::GetEnvironmentVariable('Path', 'User')
    (("$m;$u" -split ';') | Where-Object { $_ }) -join ';'
}

function Run($file, $arguments) {
    $p = Start-Process $file $arguments -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw "$file $arguments exited with $($p.ExitCode)" }
}

function Check($name, $dir) {
    if (-not (Test-Path "$dir\argus.com")) { throw "${name}: argus.com is missing in $dir" }
    $env:Path = Full-Path
    $found = (Get-Command argus).Source
    if ($found -ne "$dir\argus.com") { throw "${name}: argus resolves to $found" }
    $out = cmd /c 'argus team list 2>&1'
    if ($LASTEXITCODE -ne 0) { throw "${name}: argus team list exited with ${LASTEXITCODE}: $out" }
    cmd /c 'argus no-such-command >nul 2>&1'
    if ($LASTEXITCODE -eq 0) { throw "${name}: a wrong command exited with 0" }
    Write-Output "${name}: installed in $dir, argus runs from PATH"
}

function Check-Gone($name, $dir) {
    if (Test-Path "$dir\argus.com") { throw "${name}: argus.com was left in $dir" }
    $left = (Full-Path) -split ';' | Where-Object { $_.TrimEnd('\') -eq $dir }
    if ($left) { throw "${name}: $dir was left on PATH" }
    Write-Output "${name}: uninstalled cleanly"
}

$env:ARGUS_HOME = Join-Path $env:RUNNER_TEMP 'argus-home'
$before = Full-Path

$setup = (Get-Item target/release/*-setup.exe).FullName
$dir = "$env:LOCALAPPDATA\Argus"
Run $setup '/S'
Check 'NSIS' $dir
# _?= keeps the uninstaller in place so that -Wait covers all of it.
Run "$dir\uninstall.exe" "/S _?=$dir"
Check-Gone 'NSIS' $dir

$msi = (Get-Item target/release/*.msi).FullName
$dir = "$env:ProgramFiles\Argus"
Run msiexec "/i `"$msi`" /qn"
Check 'MSI' $dir
Run msiexec "/x `"$msi`" /qn"
Check-Gone 'MSI' $dir

$changed = Compare-Object ($before -split ';') ((Full-Path) -split ';')
if ($changed) { throw "PATH differs from before the installs: $($changed | ForEach-Object { $_.SideIndicator + $_.InputObject })" }

Write-Output "::notice title=installers::NSIS and MSI install, run from PATH and uninstall cleanly"
# GitHub ends the step with the last program's exit code, and the wrong command above returns 1.
exit 0
