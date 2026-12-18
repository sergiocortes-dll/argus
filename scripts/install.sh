#!/usr/bin/env sh
# Usage: scripts/install.sh. Copies the release build to %LOCALAPPDATA%\Argus so rebuilds never hit a running exe, and puts a shortcut on the desktop.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --quiet
dir="$(cygpath -u "$LOCALAPPDATA")/Argus"
mkdir -p "$dir"
if ! cp target/release/argus.exe "$dir/argus.exe" 2>/dev/null; then
    echo "Argus is running: close it and run scripts/install.sh again." >&2
    exit 1
fi
exe=$(cygpath -w "$dir/argus.exe")
powershell.exe -NoProfile -Command "
\$desktop = [Environment]::GetFolderPath('Desktop')
\$link = (New-Object -ComObject WScript.Shell).CreateShortcut(\"\$desktop\\Argus.lnk\")
\$link.TargetPath = '$exe'
\$link.WorkingDirectory = \$env:USERPROFILE
\$link.Description = 'Argus terminal'
\$link.Save()
Write-Output \"Shortcut: \$desktop\\Argus.lnk -> $exe\"
"
