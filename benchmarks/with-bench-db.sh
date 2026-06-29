#!/usr/bin/env bash
# Orchestrated bench harness: run a benchmark against a fresh, disposable clone
# of the template DB, served by a throwaway release server, then tear it down.
# Real end-to-end numbers with full repeatability — every run starts identical,
# so destructive tests (insert/delete churn) leave nothing behind.
#
# Per run it:
#   1. clones the bench DB from the template (fast file copy)
#   2. launches target/release/backend on the bench PORT, pointed at the clone
#   3. runs the command you pass (via ENV_FILE=.env.bench, so it targets the clone)
#   4. reports what the run changed in the DB, then drops the clone
#
# Your dev server is never touched. The template must exist — run
# ./benchmarks/init-bench-base.sh first. Config comes from .env.bench; JWT/R2 are
# inherited from .env by the server itself.
#
# Usage:  ./benchmarks/with-bench-db.sh <bench command...>
#   e.g.  ./benchmarks/with-bench-db.sh ./benchmarks/points-sweep.sh
# Env overrides: KEEP_DB=1 keeps the clone after the run (for inspection).
set -euo pipefail

set -a; [ -f .env.bench ] && . ./.env.bench; set +a
: "${DATABASE_URL:?set DATABASE_URL in .env.bench (copy .env.bench.example)}"
: "${BENCH_BASE_URL:?set BENCH_BASE_URL in .env.bench}"
: "${BENCH_ADMIN_URL:?set BENCH_ADMIN_URL in .env.bench}"
[ $# -ge 1 ] || { echo "usage: $0 <bench command...>"; exit 1; }
KEEP_DB="${KEEP_DB:-0}"
PORT="${PORT:-3001}"

for bin in psql curl cargo; do
  command -v "$bin" >/dev/null || { echo "missing dependency: $bin"; exit 1; }
done

# Database names (last path segment of each URL) for the clone DDL.
dbname() { printf '%s' "$1" | sed -E 's#.*/([^/?]+)(\?.*)?$#\1#'; }
BENCH_DB="$(dbname "$DATABASE_URL")"
BASE_DB="$(dbname "$BENCH_BASE_URL")"

psql "$BENCH_BASE_URL" -tAc "SELECT 1" >/dev/null 2>&1 \
  || { echo "template '$BASE_DB' missing — run ./benchmarks/init-bench-base.sh first"; exit 1; }

# CREATE DATABASE ... TEMPLATE errors if the source has *any* other connection,
# so first kick anything off the template (e.g. an autovacuum worker spawned by
# the big loadgen insert). The clone is a file copy of the whole DB, so it takes
# a few silent seconds for a large template — print the size so that pause doesn't
# read as a hang. No -q, so any error is visible.
SRC_SIZE="$(psql "$BENCH_ADMIN_URL" -tAc "SELECT pg_size_pretty(pg_database_size('$BASE_DB'))" 2>/dev/null || echo '?')"
echo "→ cloning $BASE_DB → $BENCH_DB (copying $SRC_SIZE, a few seconds)..."
psql "$BENCH_ADMIN_URL" -v ON_ERROR_STOP=1 <<SQL
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '$BASE_DB' AND pid <> pg_backend_pid();
DROP DATABASE IF EXISTS $BENCH_DB WITH (FORCE);
CREATE DATABASE $BENCH_DB TEMPLATE $BASE_DB;
SQL
echo "→ clone ready"

echo "→ building release server (incremental)"
cargo build --release --bin backend

echo "→ launching bench server on :$PORT"
DATABASE_URL="$DATABASE_URL" PORT="$PORT" ./target/release/backend > /tmp/bench-server.log 2>&1 &
SERVER_PID=$!

# Net row-count change in the clone vs the template — shows what the run mutated,
# so you can confirm the benchmark exercised the operations you expect.
COUNTS_SQL="
  SELECT 'posts', count(*) FROM posts
  UNION ALL SELECT 'posts_deleted', count(*) FROM posts WHERE deleted_at IS NOT NULL
  UNION ALL SELECT 'votes', count(*) FROM votes
  UNION ALL SELECT 'comments', count(*) FROM comments
  UNION ALL SELECT 'friendships', count(*) FROM friendships"
report_changes() {
  psql "$BENCH_BASE_URL" -tA -F'|' -c "$COUNTS_SQL" 2>/dev/null | sort > /tmp/bench-base-counts.txt || return 0
  psql "$DATABASE_URL"   -tA -F'|' -c "$COUNTS_SQL" 2>/dev/null | sort > /tmp/bench-after-counts.txt || return 0
  echo ""
  echo "── DB changes during run (clone vs template) ──"
  join -t'|' /tmp/bench-base-counts.txt /tmp/bench-after-counts.txt \
    | awk -F'|' '{printf "  %-16s base=%-9s after=%-9s delta=%+d\n", $1, $2, $3, $3-$2}'
}

# Always tear down (and report) on any exit, including error or Ctrl-C.
cleanup() {
  kill "$SERVER_PID" 2>/dev/null || true
  wait "$SERVER_PID" 2>/dev/null || true
  if psql "$DATABASE_URL" -tAc "SELECT 1" >/dev/null 2>&1; then
    report_changes
    [ "$KEEP_DB" = "1" ] || psql "$BENCH_ADMIN_URL" -q -c "DROP DATABASE IF EXISTS $BENCH_DB WITH (FORCE);" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

printf "→ waiting for server"
for _ in $(seq 1 60); do
  curl -s -o /dev/null "http://127.0.0.1:$PORT/api.json" && { echo " — up"; break; }
  printf "."; sleep 0.5
done
curl -s -o /dev/null "http://127.0.0.1:$PORT/api.json" \
  || { echo " — server never came up; see /tmp/bench-server.log"; exit 1; }

echo "→ running: $*"
echo ""
# ENV_FILE=.env.bench makes the bench script source the bench config — bench DB
# for psql, bench PORT for the BASE_URL it hits — so it targets the clone.
# BENCH_HARNESS=1 is the token destructive scripts check before they'll run.
ENV_FILE=.env.bench BENCH_HARNESS=1 "$@"
