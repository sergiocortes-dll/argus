#!/usr/bin/env sh
# Startup and idle memory of the release build: `scripts/bench.sh [runs]` (default 5).
# Prints each run and the medians; goals are < 300 ms to the first frame and < 150 MB idle
# with 3 tabs.
set -eu
cd "$(dirname "$0")/.."
runs=${1:-5}
bin=target/release/argus
[ -x "$bin.exe" ] && bin="$bin.exe"
cargo build --release --quiet
out=$(i=0; while [ "$i" -lt "$runs" ]; do
    RUST_LOG=warn "$bin" --bench | grep '^BENCH'
    i=$((i + 1))
done)
echo "$out"
echo "$out" | awk '
    { for (i = 2; i <= NF; i++) { split($i, kv, "="); v[kv[1], NR] = kv[2] } }
    $2 != "status=ok" { bad++ }
    END {
        n = NR
        for (k = 0; k < 2; k++) {
            key = k ? "idle_rss_mb" : "first_frame_ms"
            for (i = 1; i <= n; i++) a[i] = v[key, i] + 0
            for (i = 2; i <= n; i++) for (j = i; j > 1 && a[j-1] > a[j]; j--) { t = a[j]; a[j] = a[j-1]; a[j-1] = t }
            m = n % 2 ? a[(n + 1) / 2] : (a[n / 2] + a[n / 2 + 1]) / 2
            printf "median %s=%.1f (min %.1f, max %.1f)\n", key, m, a[1], a[n]
        }
        if (bad) printf "%d run(s) did not reach idle\n", bad
    }'
