#!/usr/bin/env bash
# Run a load-test baseline across the hot paths and save the results.
#
# Requires: curl, jq, psql, oha   (brew install oha jq)
# Requires: the server running (release for real numbers), a loaded dataset
#           (cargo run --release --bin loadgen -- --truncate), and DATABASE_URL (or a .env file).
#
# Usage:   ./benchmarks/bench.sh
# Env overrides:
#   BASE_URL, USER_EMAIL, PASSWORD
#   N         total requests per endpoint in the load phase (default 2000)
#   C         concurrency for the load phase (default 20)
#   DURATION  if set (e.g. DURATION=10s), switches the load phase to time-bounded mode
#             instead of a fixed request count — use when chasing a specific inefficiency.
#
# Discovery-specific concurrency scaling lives in ./benchmarks/discovery-sweep.sh.
set -euo pipefail

# ── Load .env if present (for DATABASE_URL) ──────────────────────────────────
set -a; [ -f .env ] && . ./.env; set +a

# 127.0.0.1 (not localhost) — server binds 0.0.0.0 (IPv4); localhost resolves to ::1 first
# on macOS, which the server isn't listening on → connection refused.
BASE_URL="${BASE_URL:-http://127.0.0.1:3000}"
USER_EMAIL="${USER_EMAIL:-user0@example.com}"   # loadgen users; password is password123
PASSWORD="${PASSWORD:-password123}"
N="${N:-2000}"                # requests per endpoint (load phase) — fixed-count by default
C="${C:-20}"                  # concurrency for the load phase
SEARCH_Q="${SEARCH_Q:-user}"  # matches every loadgen username → worst-case ILIKE scan
: "${DATABASE_URL:?set DATABASE_URL (or add it to .env)}"

for bin in curl jq psql oha; do
  command -v "$bin" >/dev/null || { echo "missing dependency: $bin"; exit 1; }
done

# Load mode: fixed request count by default; time-bounded only if DURATION is set.
if [ -n "${DURATION:-}" ]; then
  MODE=(-z "$DURATION"); MODE_DESC="$DURATION"
else
  MODE=(-n "$N"); MODE_DESC="${N} reqs"
fi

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

# ── Representative params (dense cell + a post in it + its coords + its author) ─
# lat/lng come from a post INSIDE the chosen cell so the 500m ST_DWithin filter
# actually returns that cell's posts. TARGET_USER is that post's author, so the
# profile / user-posts endpoints query a user with in-range content.
IFS=$'\t' read -r CELL POST_ID LAT LNG TARGET_USER < <(psql "$DATABASE_URL" -tA -F$'\t' -c "
  WITH dense AS (
    SELECT h3_r9 FROM posts WHERE published_at IS NOT NULL
    GROUP BY h3_r9 ORDER BY count(*) DESC LIMIT 1)
  SELECT p.h3_r9, p.id, ST_Y(p.location), ST_X(p.location), p.user_id
  FROM posts p JOIN dense d ON p.h3_r9 = d.h3_r9
  WHERE p.published_at IS NOT NULL LIMIT 1;")
[ -n "${CELL:-}" ] || { echo "no posts found — run loadgen first"; exit 1; }
echo "→ cell=$CELL  post=$POST_ID  lat=$LAT  lng=$LNG  target_user=$TARGET_USER"

# SINCE: 1 hour ago (via DB clock to avoid local clock-skew issues).
# Used by delta endpoints as a realistic steady-state poll window.
SINCE="$(psql "$DATABASE_URL" -tAc "SELECT to_char(now() - interval '1 hour', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')")"
echo "→ since=$SINCE"

# BY_IDS_BODY: JSON body for POST /posts/by-ids — 20 real IDs from the dense cell.
BY_IDS_BODY="$(psql "$DATABASE_URL" -tAc "
  SELECT json_build_object(
    'lat', $LAT::float,
    'lng', $LNG::float,
    'ids', json_agg(id)
  )
  FROM (SELECT id FROM posts WHERE h3_r9 = '$CELL' AND published_at IS NOT NULL LIMIT 20) t")"

# endpoint URLs (reused by probe + load)
# posts
DISCOVERY="$BASE_URL/posts/discovery?lat=$LAT&lng=$LNG"
DISC_CHANGED="$BASE_URL/posts/discovery/changed?lat=$LAT&lng=$LNG&prev_lat=$LAT&prev_lng=$LNG&since=$SINCE"
SINGLE="$BASE_URL/posts/$POST_ID?lat=$LAT&lng=$LNG"
STATS="$BASE_URL/posts/stats?ids=$POST_ID"
COMMENTS="$BASE_URL/posts/$POST_ID/comments"
POINTS="$BASE_URL/posts/points?lat=$LAT&lng=$LNG"
POINTS_CHANGED="$BASE_URL/posts/points/changed?lat=$LAT&lng=$LNG&prev_lat=$LAT&prev_lng=$LNG&since=$SINCE"
POINTS_STATS="$BASE_URL/posts/points/stats?lat=$LAT&lng=$LNG&since=$SINCE"
BY_IDS="$BASE_URL/posts/by-ids"
VOTE="$BASE_URL/posts/$POST_ID/vote"
# profiles / social
ME="$BASE_URL/me"
PROFILE="$BASE_URL/users/$TARGET_USER"
USERPOSTS="$BASE_URL/users/$TARGET_USER/posts?lat=$LAT&lng=$LNG&limit=50"
SEARCH="$BASE_URL/users/search?q=$SEARCH_Q"
FRIENDS="$BASE_URL/me/friends"
REQ_IN="$BASE_URL/me/friend-requests/incoming"
REQ_OUT="$BASE_URL/me/friend-requests/outgoing"
DRAFTS="$BASE_URL/me/drafts"
ME_POSTS="$BASE_URL/me/posts?limit=50"
ME_DELETED="$BASE_URL/me/posts/deleted"

# ── Phase 1: single-request probe (uncontended latency) ──────────────────────
# One warmup request (discarded), then one timed — so this is the warm, c=1 cost.
echo ""
echo "── probe (single request, warm) ──"
probe() { # name url [extra curl args...]
  local name="$1" url="$2"; shift 2
  curl -s -o /dev/null "${AUTH[@]}" "$@" "$url" || true              # warmup
  local t; t=$(curl -s -o /dev/null -w "%{time_total}" "${AUTH[@]}" "$@" "$url" || echo "ERR")
  printf "  %-16s %ss\n" "$name" "$t"
}
probe discovery     "$DISCOVERY"
probe disc_changed  "$DISC_CHANGED"
probe singlepost    "$SINGLE"
probe stats         "$STATS"
probe comments      "$COMMENTS"
probe points        "$POINTS"
probe points_chg    "$POINTS_CHANGED"
probe points_stats  "$POINTS_STATS"
probe by_ids        "$BY_IDS" -m POST -H "Content-Type: application/json" -d "$BY_IDS_BODY"
probe me            "$ME"
probe profile       "$PROFILE"
probe userposts     "$USERPOSTS"
probe search        "$SEARCH"
probe friends       "$FRIENDS"
probe req_in        "$REQ_IN"
probe req_out       "$REQ_OUT"
probe drafts        "$DRAFTS"
probe me_posts      "$ME_POSTS"
probe me_deleted    "$ME_DELETED"

# ── pg_stat_statements reset (best-effort) ───────────────────────────────────
HAS_PGSS="$(psql "$DATABASE_URL" -tAc "SELECT 1 FROM pg_extension WHERE extname='pg_stat_statements'" || true)"
[ "$HAS_PGSS" = "1" ] && psql "$DATABASE_URL" -c "SELECT pg_stat_statements_reset();" >/dev/null

# ── Phase 2: load test (fixed request count by default; DURATION overrides) ───
echo ""
echo "── load ($MODE_DESC @ c=$C) ──"
load() { # name url [extra oha args...]
  local name="$1" url="$2"; shift 2
  local start=$SECONDS
  oha --no-tui "${MODE[@]}" -c "$C" "${AUTH[@]}" "$@" "$url" > "$OUT/$name.txt" || true
  local rps avg slow
  rps=$(grep -i "Requests/sec" "$OUT/$name.txt" | awk '{printf "%.0f", $2}' || true)
  avg=$(grep -i "Average"      "$OUT/$name.txt" | awk '{print $2}' || true)
  slow=$(grep -i "Slowest"     "$OUT/$name.txt" | awk '{print $2}' || true)
  printf "  %-14s %2ds   req/s=%-6s avg=%-10s slowest=%s\n" "$name" "$((SECONDS-start))" "$rps" "$avg" "$slow"
}
# posts (reads)
load discovery     "$DISCOVERY"
load disc_changed  "$DISC_CHANGED"
load singlepost    "$SINGLE"
load stats         "$STATS"
load comments      "$COMMENTS"
load points        "$POINTS"
load points_chg    "$POINTS_CHANGED"
load points_stats  "$POINTS_STATS"
# profiles / social (reads)
load me            "$ME"
load profile       "$PROFILE"
load userposts     "$USERPOSTS"
load search        "$SEARCH"
load friends       "$FRIENDS"
load req_in        "$REQ_IN"
load req_out       "$REQ_OUT"
load drafts        "$DRAFTS"
load me_posts      "$ME_POSTS"
load me_deleted    "$ME_DELETED"
# writes
load by_ids        "$BY_IDS" -m POST -H "Content-Type: application/json" -d "$BY_IDS_BODY"
load vote          "$VOTE"   -m POST -H "Content-Type: application/json" -d '{"direction":"up"}'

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
