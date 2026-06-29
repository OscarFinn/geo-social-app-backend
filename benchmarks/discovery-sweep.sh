#!/usr/bin/env bash
# Discovery-only concurrency sweep: does discovery latency scale with load?
#
# Split out of bench.sh — discovery was the one path whose latency moved with concurrency, so it
# gets its own focused tool. Run this when discovery specifically needs attention; the main
# cross-endpoint baseline (bench.sh) no longer carries it.
#
# Requires: curl, jq, psql, oha. Server running + a loaded dataset + DATABASE_URL (or .env).
# Usage:   ./benchmarks/discovery-sweep.sh
# Env overrides: BASE_URL, USER_EMAIL, PASSWORD, DURATION (per-level, default 5s), LEVELS
set -euo pipefail

# ENV_FILE defaults to .env; with-bench-db.sh sets it to .env.bench to aim this
# at the disposable clone instead.
ENV_FILE="${ENV_FILE:-.env}"
set -a; [ -f "$ENV_FILE" ] && . "$ENV_FILE"; set +a

BASE_URL="${BASE_URL:-http://127.0.0.1:${PORT:-3000}}"
USER_EMAIL="${USER_EMAIL:-user0@example.com}"
PASSWORD="${PASSWORD:-password123}"
DURATION="${DURATION:-5s}"          # load time per concurrency level
LEVELS="${LEVELS:-1 4 20}"          # concurrency levels to sweep
: "${DATABASE_URL:?set DATABASE_URL (or add it to .env)}"

for bin in curl jq psql oha; do
  command -v "$bin" >/dev/null || { echo "missing dependency: $bin"; exit 1; }
done

STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="benchmarks/results/discovery-sweep-$STAMP"
mkdir -p "$OUT"
echo "→ results: $OUT"

TOKEN="$(curl -s -X POST "$BASE_URL/auth/login" \
  -H 'Content-Type: application/json' \
  -d "{\"email\":\"$USER_EMAIL\",\"password\":\"$PASSWORD\"}" | jq -r .access_token)"
[ "$TOKEN" != "null" ] && [ -n "$TOKEN" ] || { echo "login failed for $USER_EMAIL"; exit 1; }
AUTH=(-H "Authorization: Bearer $TOKEN")

# Coords from a post in the densest cell, so the discovery aggregate has real work to do.
IFS=$'\t' read -r LAT LNG < <(psql "$DATABASE_URL" -tA -F$'\t' -c "
  WITH dense AS (
    SELECT h3_r12 FROM posts WHERE published_at IS NOT NULL
    GROUP BY h3_r12 ORDER BY count(*) DESC LIMIT 1)
  SELECT ST_Y(p.location), ST_X(p.location)
  FROM posts p JOIN dense d ON p.h3_r12 = d.h3_r12
  WHERE p.published_at IS NOT NULL LIMIT 1;")
[ -n "${LAT:-}" ] || { echo "no posts found — run loadgen first"; exit 1; }

DISCOVERY="$BASE_URL/posts/discovery?lat=$LAT&lng=$LNG"
echo "→ discovery=$DISCOVERY"
echo ""
echo "── discovery concurrency sweep ($DURATION each) ──"
for cc in $LEVELS; do
  oha --no-tui -z "$DURATION" -c "$cc" "${AUTH[@]}" "$DISCOVERY" > "$OUT/discovery-c$cc.txt" || true
  rps=$(grep -i "Requests/sec" "$OUT/discovery-c$cc.txt" | awk '{printf "%.0f", $2}' || true)
  avg=$(grep -i "Average"      "$OUT/discovery-c$cc.txt" | awk '{print $2}' || true)
  printf "  c=%-3s req/s=%-6s avg=%s\n" "$cc" "$rps" "$avg"
done

echo ""
echo "✓ done → $OUT"
