#!/usr/bin/env bash
# One-time setup of the pristine bench *template* DB.
#
# Creates the template, applies migrations, and fills it with loadgen. Nothing
# connects to it afterwards — it exists only so with-bench-db.sh can clone it
# (Postgres can only CREATE DATABASE ... TEMPLATE from a connection-free DB).
# Re-run whenever the schema or loadgen output changes.
#
# Reads BENCH_BASE_URL from .env.bench. loadgen loads .env itself, so its anchors
# (LOADGEN_EXTRA_ANCHORS) carry over and the template reproduces your dev dataset.
#
# Usage: ./benchmarks/init-bench-base.sh [loadgen args...]
#   Defaults to "--truncate". Pass the same args you used to build your dev DB to
#   match its size, e.g. --truncate --users 10000 --posts 500000
#   Add --corridor 200000 to include the uniform-density block that map-sweep.sh's
#   movement leg runs against — without it that section has no data to sweep.
set -euo pipefail

set -a; [ -f .env.bench ] && . ./.env.bench; set +a
: "${BENCH_BASE_URL:?set BENCH_BASE_URL in .env.bench (copy .env.bench.example)}"

command -v sqlx >/dev/null || { echo "missing dependency: sqlx-cli (cargo install sqlx-cli)"; exit 1; }

echo "→ template DB: $BENCH_BASE_URL"
sqlx database create --database-url "$BENCH_BASE_URL"
sqlx migrate run --source ./migrations --database-url "$BENCH_BASE_URL"

# DATABASE_URL override wins over .env (dotenvy won't override the shell), so
# loadgen --truncate targets the template, never your dev DB.
echo "→ loadgen into template"
DATABASE_URL="$BENCH_BASE_URL" cargo run --release --bin loadgen -- "${@:---truncate}"

echo ""
echo "✓ template ready. Run a benchmark against a fresh clone with:"
echo "    ./benchmarks/with-bench-db.sh ./benchmarks/bench.sh"
