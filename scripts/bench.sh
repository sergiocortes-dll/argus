#!/usr/bin/env sh
# Usage: scripts/bench.sh [runs]. The first run is discarded: the antivirus scans a fresh binary.
# Fails when a median goes over its budget: ARGUS_BUDGET_STARTUP_MS, ARGUS_BUDGET_RSS_MB, ARGUS_BUDGET_CPU_PCT.
set -eu
cd "$(dirname "$0")/.."
runs=${1:-5}
budget_startup=${ARGUS_BUDGET_STARTUP_MS:-300}
budget_rss=${ARGUS_BUDGET_RSS_MB:-150}
budget_cpu=${ARGUS_BUDGET_CPU_PCT:-1}
bin=target/release/argus
[ -x "$bin.exe" ] && bin="$bin.exe"
cargo build --release --quiet
run() {
    RUST_LOG=warn timeout 60 "$bin" --bench | grep '^BENCH' || echo "BENCH status=hung first_frame_ms=0 idle_rss_mb=0 idle_cpu_pct=0 tabs=0"
}
run > /dev/null
out=$(i=0; while [ "$i" -lt "$runs" ]; do
    sleep 1
    run
    i=$((i + 1))
done)
echo "$out"
echo "$out" | awk -v b0="$budget_startup" -v b1="$budget_rss" -v b2="$budget_cpu" '
    { for (i = 2; i <= NF; i++) { split($i, kv, "="); v[kv[1], NR] = kv[2] } }
    $2 != "status=ok" { bad++ }
    END {
        n = NR
        split("first_frame_ms idle_rss_mb idle_cpu_pct", keys, " ")
        budget[1] = b0; budget[2] = b1; budget[3] = b2
        for (k = 1; k <= 3; k++) {
            key = keys[k]
            for (i = 1; i <= n; i++) a[i] = v[key, i] + 0
            for (i = 2; i <= n; i++) for (j = i; j > 1 && a[j-1] > a[j]; j--) { t = a[j]; a[j] = a[j-1]; a[j-1] = t }
            m = n % 2 ? a[(n + 1) / 2] : (a[n / 2] + a[n / 2 + 1]) / 2
            over = m > budget[k] + 0
            printf "median %s=%.2f (min %.2f, max %.2f, budget %s)%s\n", key, m, a[1], a[n], budget[k], over ? " OVER BUDGET" : ""
            if (over) bad++
        }
        if (bad) { printf "%d failure(s): unclean runs or budgets exceeded\n", bad; exit 1 }
    }'
