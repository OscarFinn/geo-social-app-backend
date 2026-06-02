#!/usr/bin/env bash
# Run a load-test baseline across the hot paths and save the results.
#
# Requires: curl, jq, psql, oha   (brew install oha jq)
# Requires: the server running (release for real numbers), a loaded dataset
#           (cargo run --release --bin loadgen), and DATABASE_URL (or a .env file).
#
# Usage:   ./benchmarks/bench.sh
# Env overrides: BASE_URL, USER_EMAIL, PASSWORD, DURATION (per-endpoint load time), C (concurrency)
set -euo pipefail

# ── Load .env if present (for DATABASE_URL) ──────────────────────────────────
set -a; [ -f .env ] && . ./.env; set +a

# 127.0.0.1 (not localhost) — server binds 0.0.0.0 (IPv4); localhost resolves to ::1 first
# on macOS, which the server isn't listening on → connection refused.
BASE_URL="${BASE_URL:-http://127.0.0.1:3000}"
USER_EMAIL="${USER_EMAIL:-user0@example.com}"   # loadgen users; password is password123
PASSWORD="${PASSWORD:-password123}"
DURATION="${DURATION:-10s}"   # per-endpoint load duration (bounded so nothing hangs)
C="${C:-20}"                  # concurrency for the load phase
: "${DATABASE_URL:?set DATABASE_URL (or add it to .env)}"

for bin in curl jq psql oha; do
  command -v "$bin" >/dev/null || { echo "missing dependency: $bin"; exit 1; }
done

STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="benchmarks/results/$STAMP"
mkdir -p "$OUT"
echo "→ results: $OUT"

# ── Token ────────────────────────────────────────────────────────────────────
TOKEN="$(curl -s -X POST "$BASE_URL/auth/login" \
  -H 'Content-Type: application/json' \
  -d "{\"email\":\"$USER_EMAIL\",\"password\":\"$PASSWORD\"}" | jq -r .token)"
[ "$TOKEN" != "null" ] && [ -n "$TOKEN" ] || { echo "login failed for $USER_EMAIL"; exit 1; }
AUTH=(-H "Authorization: Bearer $TOKEN")

# ── Representative params (dense cell + a post in it + its coords) ────────────
# lat/lng come from a post INSIDE the chosen cell so the 500m ST_DWithin filter
# actually returns that cell's posts.
IFS=$'\t' read -r CELL POST_ID LAT LNG < <(psql "$DATABASE_URL" -tA -F$'\t' -c "
  WITH dense AS (
    SELECT h3_r12 FROM posts WHERE published_at IS NOT NULL
    GROUP BY h3_r12 ORDER BY count(*) DESC LIMIT 1)
  SELECT p.h3_r12, p.id, ST_Y(p.location), ST_X(p.location)
  FROM posts p JOIN dense d ON p.h3_r12 = d.h3_r12
  WHERE p.published_at IS NOT NULL LIMIT 1;")
[ -n "${CELL:-}" ] || { echo "no posts found — run loadgen first"; exit 1; }
echo "→ cell=$CELL  post=$POST_ID  lat=$LAT  lng=$LNG"

# endpoint URLs (reused by probe + load)
FEED="$BASE_URL/posts/feed?resolution=12&cell=$CELL&lat=$LAT&lng=$LNG&sort=score&limit=50"
MAP="$BASE_URL/posts/map?resolution=12&cells=$CELL&lat=$LAT&lng=$LNG&sort=score"
DISCOVERY="$BASE_URL/posts/discovery?lat=$LAT&lng=$LNG"
SINGLE="$BASE_URL/posts/$POST_ID?lat=$LAT&lng=$LNG"
STATS="$BASE_URL/posts/stats?ids=$POST_ID"
VOTE="$BASE_URL/posts/$POST_ID/vote"

# ── Phase 1: single-request probe (uncontended latency) ──────────────────────
# One warmup request (discarded), then one timed — so this is the warm, c=1 cost.
echo ""
echo "── probe (single request, warm) ──"
probe() { # name url
  curl -s -o /dev/null "${AUTH[@]}" "$2" || true                     # warmup
  local t; t=$(curl -s -o /dev/null -w "%{time_total}" "${AUTH[@]}" "$2" || echo "ERR")
  printf "  %-12s %ss\n" "$1" "$t"
}
probe feed "$FEED"
probe map "$MAP"
probe discovery "$DISCOVERY"
probe singlepost "$SINGLE"
probe stats "$STATS"

# ── pg_stat_statements reset (best-effort) ───────────────────────────────────
HAS_PGSS="$(psql "$DATABASE_URL" -tAc "SELECT 1 FROM pg_extension WHERE extname='pg_stat_statements'" || true)"
[ "$HAS_PGSS" = "1" ] && psql "$DATABASE_URL" -c "SELECT pg_stat_statements_reset();" >/dev/null

# ── Phase 2: load test, bounded by DURATION (never hangs) ────────────────────
echo ""
echo "── load ($DURATION @ c=$C) ──"
load() { # name url [extra oha args...]
  local name="$1" url="$2"; shift 2
  local start=$SECONDS
  oha --no-tui -z "$DURATION" -c "$C" "${AUTH[@]}" "$@" "$url" > "$OUT/$name.txt" || true
  local rps avg slow
  rps=$(grep -i "Requests/sec" "$OUT/$name.txt" | awk '{printf "%.0f", $2}' || true)
  avg=$(grep -i "Average"      "$OUT/$name.txt" | awk '{print $2}' || true)
  slow=$(grep -i "Slowest"     "$OUT/$name.txt" | awk '{print $2}' || true)
  printf "  %-12s %2ds   req/s=%-6s avg=%-10s slowest=%s\n" "$name" "$((SECONDS-start))" "$rps" "$avg" "$slow"
}
load feed       "$FEED"
load map        "$MAP"
load discovery  "$DISCOVERY"
load singlepost "$SINGLE"
load stats      "$STATS"
load vote       "$VOTE" -m POST -H "Content-Type: application/json" -d '{"direction":"up"}'

# ── Phase 3: discovery concurrency sweep (does latency scale with load?) ─────
echo ""
echo "── discovery concurrency sweep (5s each) ──"
for cc in 1 4 20; do
  oha --no-tui -z 5s -c "$cc" "${AUTH[@]}" "$DISCOVERY" > "$OUT/discovery-c$cc.txt" || true
  rps=$(grep -i "Requests/sec" "$OUT/discovery-c$cc.txt" | awk '{printf "%.0f", $2}' || true)
  avg=$(grep -i "Average"      "$OUT/discovery-c$cc.txt" | awk '{print $2}' || true)
  printf "  c=%-3s req/s=%-6s avg=%s\n" "$cc" "$rps" "$avg"
done

# ── pg_stat_statements top queries ───────────────────────────────────────────
if [ "$HAS_PGSS" = "1" ]; then
  echo ""
  psql "$DATABASE_URL" -c "
    SELECT calls, round(mean_exec_time::numeric,2) AS mean_ms,
           round(max_exec_time::numeric,2) AS max_ms, query
    FROM pg_stat_statements ORDER BY mean_exec_time DESC LIMIT 20;" | tee "$OUT/pg_stat_statements.txt"
fi

echo ""
echo "✓ done → $OUT"
