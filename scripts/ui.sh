#!/usr/bin/env sh
# Usage: scripts/ui.sh [script...]. Runs tests/ui/*.argus in a hidden window; captures land in target/ui/<script>/.
set -eu
cd "$(dirname "$0")/.."
bin=target/release/argus
[ -x "$bin.exe" ] && bin="$bin.exe"
cargo build --release --quiet
[ $# -gt 0 ] || set -- tests/ui/*.argus
failed=0
for f in "$@"; do
    if out=$(RUST_LOG=warn timeout 90 "$bin" --script "$f" 2>&1); then
        echo "ok   $f"
    else
        echo "FAIL $f: $(echo "$out" | tail -1)"
        failed=$((failed + 1))
    fi
done
[ "$failed" -eq 0 ] || { echo "$failed script(s) failed"; exit 1; }
