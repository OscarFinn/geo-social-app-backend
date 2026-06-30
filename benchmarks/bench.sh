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
#   N    max requests per endpoint in the load phase (default 2000)
#   C    concurrency for the load phase (default 20)
#   CAP  per-endpoint time cap in seconds (default 30): each endpoint runs up to N
#        requests OR CAP seconds, whichever comes first, so one slow path (points)
#        can't stall the whole run.
#
# Discovery-specific concurrency scaling lives in ./benchmarks/discovery-sweep.sh.
set -euo pipefail

# ── Load env (for DATABASE_URL) ──────────────────────────────────────────────
# ENV_FILE defaults to .env; with-bench-db.sh sets it to /dev/null and supplies
# DATABASE_URL/BASE_URL directly so the bench targets the disposable clone.
ENV_FILE="${ENV_FILE:-.env}"
set -a; [ -f "$ENV_FILE" ] && . "$ENV_FILE"; set +a

# 127.0.0.1 (not localhost) — server binds 0.0.0.0 (IPv4); localhost resolves to ::1 first
# on macOS, which the server isn't listening on → connection refused.
BASE_URL="${BASE_URL:-http://127.0.0.1:${PORT:-3000}}"
USER_EMAIL="${USER_EMAIL:-user0@example.com}"   # loadgen users; password is password123
PASSWORD="${PASSWORD:-password123}"
N="${N:-2000}"                # max requests per endpoint in the load phase
C="${C:-20}"                  # concurrency for the load phase
CAP="${CAP:-30}"              # per-endpoint time cap (seconds): N reqs or CAP, whichever first
SEARCH_Q="${SEARCH_Q:-user}"  # matches every loadgen username → worst-case ILIKE scan
: "${DATABASE_URL:?set DATABASE_URL (or add it to .env)}"

for bin in curl jq psql oha; do
  command -v "$bin" >/dev/null || { echo "missing dependency: $bin"; exit 1; }
done

STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="benchmarks/results/bench-$STAMP"
mkdir -p "$OUT"
echo "→ results: $OUT"

# ── Token ────────────────────────────────────────────────────────────────────
TOKEN="$(curl -s -X POST "$BASE_URL/auth/login" \
  -H 'Content-Type: application/json' \
  -d "{\"email\":\"$USER_EMAIL\",\"password\":\"$PASSWORD\"}" | jq -r .access_token)"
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
SINCE="$(psql "$DATABASE_URL" -tAc "SELECT to_char((now() - interval '1 hour') AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')")"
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

# Human-readable byte count: 1234567 → "1.2 MiB". Keeps the payload column legible
# without pulling in numfmt (not installed by default on macOS).
human() {
  awk -v b="${1:-0}" 'BEGIN {
    split("B KiB MiB GiB", u, " ")
    i = 1; while (b >= 1024 && i < 4) { b /= 1024; i++ }
    if (i == 1) printf "%d %s", b, u[i]; else printf "%.1f %s", b, u[i]
  }'
}

# ── Phase 1: single-request probe (uncontended latency + payload size) ────────
# One warmup request (discarded), then one timed — so this is the warm, c=1 cost.
# The timed call also reports response size (size_download), so each endpoint
# shows both how long it took and how many bytes it sent back.
# The whole probe phase is tee'd to probe.txt: the file is the permanent record,
# the terminal is just a live view of the same thing.
{
echo ""
echo "── probe (single request, warm) ──"
printf "  %-16s %10s  %10s\n" "endpoint" "time" "payload"
probe() { # name url [extra curl args...]
  local name="$1" url="$2"; shift 2
  # --compressed mirrors the Flutter client (sends Accept-Encoding: gzip, decodes
  # the reply), so size_download below is the gzipped bytes actually on the wire.
  curl -s --compressed -o /dev/null "${AUTH[@]}" "$@" "$url" || true  # warmup
  local t size
  # Trailing newline matters: without it `read` hits EOF and returns non-zero,
  # which under `set -e` would abort the whole script.
  read -r t size < <(curl -s --compressed -o /dev/null -w "%{time_total} %{size_download}\n" "${AUTH[@]}" "$@" "$url" || echo "ERR 0")
  printf "  %-16s %9ss  %10s\n" "$name" "$t" "$(human "$size")"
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

# ── Points payload breakdown (the initial app-load grab) ─────────────────────
# /posts/points is the full point set the client downloads to draw the map on
# load. `gzipped` is what the device actually pulls over the wire; `per-point` is
# the *uncompressed* JSON per marker (decoded body / point count) — the field-bloat
# metric that dropping image_url / rounding coords improves, separate from what
# gzip then does to it on the wire.
PTS_BODY="$(curl -s --compressed "${AUTH[@]}" "$POINTS")"
PTS_RAW=$(printf '%s' "$PTS_BODY" | wc -c | tr -d ' ')
PTS_N=$(printf '%s' "$PTS_BODY" | jq '.points | length')
PTS_WIRE=$(curl -s --compressed -o /dev/null -w '%{size_download}' "${AUTH[@]}" "$POINTS")
echo ""
echo "── points payload (initial app-load grab) ──"
if [ "${PTS_N:-0}" -gt 0 ]; then
  printf "  points=%s  gzipped=%s  per-point(raw)=%s\n" \
    "$PTS_N" "$(human "$PTS_WIRE")" "$(human $((PTS_RAW / PTS_N)))"
else
  printf "  points=0  gzipped=%s  per-point(raw)=n/a\n" "$(human "$PTS_WIRE")"
fi
} | tee "$OUT/probe.txt" || true

# ── pg_stat_statements per-endpoint capture (best-effort) ────────────────────
# Each endpoint's load run resets pg_stat_statements first, then captures that
# endpoint's top queries afterwards — tagged with the endpoint name. Capturing
# in isolation is what makes the tag accurate (a query shape shared by two
# endpoints would otherwise merge). Rows accumulate in a scratch table and are
# written once, sorted slowest-first across all endpoints, so you can scan the
# endpoint column to see which path is slow without reverse-engineering the SQL.
HAS_PGSS="$(psql "$DATABASE_URL" -tAc "SELECT 1 FROM pg_extension WHERE extname='pg_stat_statements'" || true)"
if [ "$HAS_PGSS" = "1" ]; then
  psql "$DATABASE_URL" -q -c "
    DROP TABLE IF EXISTS bench_pgss;
    CREATE TABLE bench_pgss (endpoint text, calls bigint, mean_ms numeric, max_ms numeric, query text);" >/dev/null
fi

# Wipe stats so the next endpoint's load is measured on its own.
pgss_reset() { [ "$HAS_PGSS" = "1" ] && psql "$DATABASE_URL" -tAc "SELECT pg_stat_statements_reset();" >/dev/null || true; }

# Stash the just-run endpoint's top queries (by mean), tagged with its name.
pgss_capture() { # name
  [ "$HAS_PGSS" = "1" ] || return 0
  psql "$DATABASE_URL" -q >/dev/null <<SQL
    INSERT INTO bench_pgss
    SELECT '$1', calls, round(mean_exec_time::numeric, 2), round(max_exec_time::numeric, 2), query
    FROM pg_stat_statements
    WHERE query NOT LIKE '%pg_stat_statements%' AND query NOT LIKE '%bench_pgss%'
    ORDER BY mean_exec_time DESC LIMIT 5;
SQL
}

# ── Phase 2: load test (up to N requests per endpoint, capped at CAP seconds) ─
echo ""
echo "── load (≤$N reqs or ${CAP}s, whichever first @ c=$C) ──"
load() { # name url [extra oha args...]
  local name="$1" url="$2"; shift 2
  pgss_reset
  local start=$SECONDS
  # Aim for N requests but interrupt at CAP seconds — oha prints its summary on
  # SIGINT, so we always get stats for whatever it completed. A watchdog fires
  # the signal; if oha finishes first we just cancel the watchdog.
  oha --no-tui -n "$N" -c "$C" -H "Accept-Encoding: gzip" "${AUTH[@]}" "$@" "$url" > "$OUT/$name.txt" 2>&1 &
  local opid=$!
  ( sleep "$CAP"; kill -INT "$opid" 2>/dev/null ) &
  local wpid=$!
  wait "$opid" 2>/dev/null || true
  kill "$wpid" 2>/dev/null || true
  wait "$wpid" 2>/dev/null || true
  pgss_capture "$name"

  # Distil oha's output into named fields. NR==1 guards against grep matching
  # more than one line; "$2 $3" keeps the unit (secs vs ms) so a number can't be
  # misread. completed = sum of the "[code] N responses" rows.
  local completed rps avg slow sizereq total elapsed cap_note
  completed=$(grep -iE '\[[0-9]+\] [0-9]+ responses' "$OUT/$name.txt" | awk '{s+=$2} END {print s+0}')
  rps=$(grep -i  "Requests/sec" "$OUT/$name.txt" | awk 'NR==1{printf "%.0f", $2}')
  avg=$(grep -i  "Average"      "$OUT/$name.txt" | awk 'NR==1{print $2, $3}')
  slow=$(grep -i "Slowest"      "$OUT/$name.txt" | awk 'NR==1{print $2, $3}')
  sizereq=$(grep -i "Size/request" "$OUT/$name.txt" | awk 'NR==1{print $2, $3}')
  total=$(grep -i   "Total data"   "$OUT/$name.txt" | awk 'NR==1{print $2, $3}')
  elapsed=$((SECONDS - start))
  cap_note=""; [ "$elapsed" -ge "$CAP" ] && cap_note=" (hit ${CAP}s cap)"

  # Prepend a clear, self-contained summary to the saved file. The file is the
  # permanent record, so the distilled numbers — including payload — live there,
  # not just on screen.
  { printf 'BENCH SUMMARY  %s\n' "$name"
    printf '  completed   : %s / %s requests%s\n' "$completed" "$N" "$cap_note"
    printf '  wall time   : %ss\n'                 "$elapsed"
    printf '  req/s       : %s\n'                  "$rps"
    printf '  avg / slow  : %s / %s\n'             "$avg" "$slow"
    printf '  size/request: %s\n'                  "$sizereq"
    printf '  total data  : %s\n'                  "$total"
    printf -- '----------------------------------------\n\n'
    cat "$OUT/$name.txt"
  } > "$OUT/$name.txt.tmp" && mv "$OUT/$name.txt.tmp" "$OUT/$name.txt"

  printf "  %-14s %3ds  %5s/%-5s req/s=%-6s avg=%-11s size/req=%s\n" \
    "$name" "$elapsed" "$completed" "$N" "$rps" "$avg" "$sizereq"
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

# ── pg_stat_statements per-endpoint report ───────────────────────────────────
# One file, every endpoint's queries merged and ordered slowest-first (by mean),
# endpoint as the leftmost column. Not echoed — the wrapped SQL is unreadable in
# the terminal; read the file instead.
if [ "$HAS_PGSS" = "1" ]; then
  psql "$DATABASE_URL" -c "
    SELECT endpoint, calls, mean_ms, max_ms, query
    FROM bench_pgss ORDER BY mean_ms DESC LIMIT 20;" > "$OUT/pg_stat_statements.txt"
  psql "$DATABASE_URL" -q -c "DROP TABLE IF EXISTS bench_pgss;" >/dev/null
  echo ""
  echo "→ pg_stat_statements (per endpoint, slowest first): $OUT/pg_stat_statements.txt"
fi

echo ""
echo "✓ done → $OUT"
