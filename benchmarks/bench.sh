#!/usr/bin/env bash
# Run a load-test baseline across the hot paths and save the results.
#
# Requires: curl, jq, psql, oha   (brew install oha jq)
# Requires: the server running, a loaded dataset (cargo run --release --bin loadgen),
#           and DATABASE_URL set (or a .env file in the project root).
#
# Usage:   ./benchmarks/bench.sh
# Env overrides: BASE_URL, USER_EMAIL, PASSWORD, N (requests), C (concurrency)
set -euo pipefail

# ── Load .env if present (for DATABASE_URL) ──────────────────────────────────
set -a; [ -f .env ] && . ./.env; set +a

# 127.0.0.1 (not localhost) — the server binds 0.0.0.0 (IPv4); localhost resolves to
# IPv6 ::1 first on macOS, which the server isn't listening on → connection refused.
BASE_URL="${BASE_URL:-http://127.0.0.1:3000}"
USER_EMAIL="${USER_EMAIL:-user0@example.com}"   # loadgen users; password is password123
PASSWORD="${PASSWORD:-password123}"
N="${N:-2000}"        # requests per endpoint
C="${C:-20}"          # concurrency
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

# ── pg_stat_statements reset (best-effort) ───────────────────────────────────
HAS_PGSS="$(psql "$DATABASE_URL" -tAc "SELECT 1 FROM pg_extension WHERE extname='pg_stat_statements'" || true)"
[ "$HAS_PGSS" = "1" ] && psql "$DATABASE_URL" -c "SELECT pg_stat_statements_reset();" >/dev/null

AUTH=(-H "Authorization: Bearer $TOKEN")
run() { # name url [extra oha args...]
  local name="$1" url="$2"; shift 2
  echo "→ $name"
  oha --no-tui -n "$N" -c "$C" "${AUTH[@]}" "$@" "$url" | tee "$OUT/$name.txt"
}

run feed       "$BASE_URL/posts/feed?resolution=12&cell=$CELL&lat=$LAT&lng=$LNG&sort=score&limit=50"
run map        "$BASE_URL/posts/map?resolution=12&cells=$CELL&lat=$LAT&lng=$LNG&sort=score"
run discovery  "$BASE_URL/posts/discovery?lat=$LAT&lng=$LNG"
run singlepost "$BASE_URL/posts/$POST_ID?lat=$LAT&lng=$LNG"
run stats      "$BASE_URL/posts/stats?ids=$POST_ID"
# vote write mutates (one user re-voting one post = upsert); measures the upsert + recompute path
run vote       "$BASE_URL/posts/$POST_ID/vote" -m POST -H "Content-Type: application/json" -d '{"direction":"up"}'

# ── pg_stat_statements top queries ───────────────────────────────────────────
if [ "$HAS_PGSS" = "1" ]; then
  psql "$DATABASE_URL" -c "
    SELECT calls, round(mean_exec_time::numeric,2) AS mean_ms,
           round(max_exec_time::numeric,2) AS max_ms, query
    FROM pg_stat_statements ORDER BY mean_exec_time DESC LIMIT 20;" | tee "$OUT/pg_stat_statements.txt"
fi

echo "✓ done → $OUT"
