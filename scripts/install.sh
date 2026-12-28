#!/usr/bin/env sh
# Usage: scripts/install.sh. Copies the release build to %LOCALAPPDATA%\Argus so rebuilds never hit a running exe, adds argus.com (the console launcher) and that folder to the user PATH, and puts a shortcut on the desktop.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --quiet
dir="$(cygpath -u "$LOCALAPPDATA")/Argus"
mkdir -p "$dir"
rm -f "$dir/argus.old.exe" 2>/dev/null || true
if ! cp target/release/argus.exe "$dir/argus.exe" 2>/dev/null; then
    # Windows lets a running exe be renamed, not overwritten; open windows keep the old build.
    mv "$dir/argus.exe" "$dir/argus.old.exe"
    cp target/release/argus.exe "$dir/argus.exe"
    echo "Argus is running: new windows and CLI commands use the new build." >&2
fi
cp target/release/argus-console.exe "$dir/argus.com"
exe=$(cygpath -w "$dir/argus.exe")
winDir=$(cygpath -w "$dir")
powershell.exe -NoProfile -Command "
\$path = [Environment]::GetEnvironmentVariable('Path', 'User')
if ((\$path -split ';') -notcontains '$winDir') {
    [Environment]::SetEnvironmentVariable('Path', ((\$path.TrimEnd(';'), '$winDir') -join ';'), 'User')
    Write-Output 'Added $winDir to your user PATH: new terminals run argus directly.'
}
"

powershell.exe -NoProfile -Command "
\$desktop = [Environment]::GetFolderPath('Desktop')
\$link = (New-Object -ComObject WScript.Shell).CreateShortcut(\"\$desktop\\Argus.lnk\")
\$link.TargetPath = '$exe'
\$link.WorkingDirectory = \$env:USERPROFILE
\$link.Description = 'Argus terminal'
\$link.Save()
Write-Output \"Shortcut: \$desktop\\Argus.lnk -> $exe\"
"
