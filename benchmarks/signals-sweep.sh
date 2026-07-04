#!/usr/bin/env bash
# Signals sweep — runs bench_signals (behaviour + calibration bench for the far-cell pulse/patina
# signals) and saves its output. Unlike the other sweeps this never talks to the HTTP server —
# it's a DB-only Rust binary — so there's no server/token setup here, just a straight `cargo run`.
#
# It seeds ~30 named scenario cells into the database, so it only runs through the disposable-clone
# harness:
#   ./benchmarks/with-bench-db.sh ./benchmarks/signals-sweep.sh
# Args pass straight through to the binary, e.g. --calibrate-only or --scenarios-only:
#   ./benchmarks/with-bench-db.sh ./benchmarks/signals-sweep.sh --calibrate-only
#
# Requires: cargo.
set -euo pipefail

ENV_FILE="${ENV_FILE:-.env}"
set -a; [ -f "$ENV_FILE" ] && . "$ENV_FILE"; set +a
: "${DATABASE_URL:?set DATABASE_URL (or add it to .env)}"

# Refuse to run outside the harness — it seeds scenario posts/users, and that must land on a
# throwaway clone, never your dev/prod data.
[ "${BENCH_HARNESS:-0}" = "1" ] || {
  echo "signals-sweep.sh seeds the database — run it through the clone harness:"
  echo "    ./benchmarks/with-bench-db.sh ./benchmarks/signals-sweep.sh"
  exit 1
}

command -v cargo >/dev/null || { echo "missing dependency: cargo"; exit 1; }

STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="benchmarks/results/signals-sweep-$STAMP"
mkdir -p "$OUT"
echo "→ results: $OUT"

cargo run --release --bin bench_signals -- "$@" 2>&1 | tee "$OUT/signals.txt"

echo ""
echo "✓ done → $OUT"
