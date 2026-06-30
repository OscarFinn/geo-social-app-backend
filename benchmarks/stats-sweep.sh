#!/usr/bin/env bash
# Points-stats sweep — profiles /posts/points/stats, the high-frequency score-refresh
# poll, under engagement churn. The plain bench (bench.sh) only hits it with since=now
# (nothing changed), so it measures the empty-poll floor and nothing else. This drives
# real engagement so we can see how the endpoint behaves at a dense, actively-engaged
# event. Saved under results/stats-sweep-<stamp>/:
#
#   1. empty poll    — /posts/points/stats, since=now: the fixed cost when nothing moved.
#   2. churn base    — vote(N) vs comment(N) at equal N, isolated. engagement_at is bumped
#                      by BOTH votes (score changes) and comments (score unchanged), so the
#                      query cost is identical — but a comment row is a no-op the client
#                      re-applies for nothing. This part makes that over-fire concrete.
#   3. density sweep — vote-churn accumulating to 10..100000 changed posts under one fixed
#                      since, to graph stats cost vs engagement density (the dense-event case).
#
# It MUTATES the database (parts 2-3), so it only runs through the disposable-clone harness:
#   ./benchmarks/with-bench-db.sh ./benchmarks/stats-sweep.sh
#
# Requires: curl, jq, psql.
set -euo pipefail

ENV_FILE="${ENV_FILE:-.env}"
set -a; [ -f "$ENV_FILE" ] && . "$ENV_FILE"; set +a
BASE_URL="${BASE_URL:-http://127.0.0.1:${PORT:-3000}}"
USER_EMAIL="${USER_EMAIL:-user0@example.com}"
PASSWORD="${PASSWORD:-password123}"
: "${DATABASE_URL:?set DATABASE_URL (or add it to .env)}"

# Refuse to run outside the harness — parts 2-3 churn the DB, and that must land
# on a throwaway clone, never your dev/prod data.
[ "${BENCH_HARNESS:-0}" = "1" ] || {
  echo "stats-sweep.sh mutates the database — run it through the clone harness:"
  echo "    ./benchmarks/with-bench-db.sh ./benchmarks/stats-sweep.sh"
  exit 1
}

for bin in curl jq psql; do
  command -v "$bin" >/dev/null || { echo "missing dependency: $bin"; exit 1; }
done

STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="benchmarks/results/stats-sweep-$STAMP"
mkdir -p "$OUT"
echo "→ results: $OUT"

human() {
  awk -v b="${1:-0}" 'BEGIN {
    split("B KiB MiB GiB", u, " ")
    i = 1; while (b >= 1024 && i < 4) { b /= 1024; i++ }
    if (i == 1) printf "%d %s", b, u[i]; else printf "%.1f %s", b, u[i]
  }'
}

TOKEN="$(curl -s -X POST "$BASE_URL/auth/login" \
  -H 'Content-Type: application/json' \
  -d "{\"email\":\"$USER_EMAIL\",\"password\":\"$PASSWORD\"}" | jq -r .access_token)"
[ "$TOKEN" != "null" ] && [ -n "$TOKEN" ] || { echo "login failed for $USER_EMAIL"; exit 1; }
AUTH=(-H "Authorization: Bearer $TOKEN")

# Centre on the densest r9 cell — worst-case disc for the points feed.
IFS=$'\t' read -r LAT LNG < <(psql "$DATABASE_URL" -tA -F$'\t' -c "
  WITH dense AS (
    SELECT h3_r9 FROM posts WHERE published_at IS NOT NULL
    GROUP BY h3_r9 ORDER BY count(*) DESC LIMIT 1)
  SELECT ST_Y(p.location), ST_X(p.location)
  FROM posts p JOIN dense d ON p.h3_r9 = d.h3_r9
  WHERE p.published_at IS NOT NULL LIMIT 1;")
[ -n "${LAT:-}" ] || { echo "no posts found — run loadgen first"; exit 1; }
echo "→ centre: lat=$LAT lng=$LNG"

# Public, published, in-disc posts are what /posts/points/stats can return for this
# caller — report the supply so a capped top density level reads as supply, not a bug.
DISC="ST_DWithin(location::geography, ST_SetSRID(ST_MakePoint($LNG,$LAT),4326)::geography, 500)"
SUPPLY="$(psql "$DATABASE_URL" -tAc "SELECT count(*) FROM posts WHERE $DISC AND deleted_at IS NULL AND published_at IS NOT NULL AND visibility='public'" | tr -d '[:space:]')"
echo "→ in-disc public supply: $SUPPLY"

# ── request helper ────────────────────────────────────────────────────────────
# --compressed: advertise gzip and decode, so %{size_download} is the compressed
# bytes on the wire (what the Flutter client receives) while the body still parses.
CURL=(curl -s --compressed "${AUTH[@]}")
stats_url() { echo "$BASE_URL/posts/points/stats?lat=$LAT&lng=$LNG&since=$1"; }
stats_row() { # label url → label / rows / payload / time
  local label="$1" url="$2" t size rows
  "${CURL[@]}" -o /dev/null "$url" || true                          # warmup
  read -r t size < <("${CURL[@]}" -o /dev/null -w "%{time_total} %{size_download}\n" "$url" || echo "ERR 0")
  # row count N from the binary header (u32 little-endian after the version byte) — same
  # first 5 bytes as the points header, so the same unpack works. Slurp all of stdin so
  # curl finishes writing (a short read would SIGPIPE it).
  rows=$("${CURL[@]}" "$url" | perl -e 'local $/; my $b=<STDIN>; length($b)>=5 or exit; my($v,$n)=unpack("CV",$b); print $n' 2>/dev/null || echo '?')
  printf "  %-14s %-8s %-10s %ss\n" "$label" "$rows" "$(human "$size")" "$t"
}

# ── churn helpers ─────────────────────────────────────────────────────────────
# engagement_at is bumped by the app in code, not a trigger, so raw SQL must set it
# too for the stats query to notice. Votes also move the score; comments don't —
# the bare engagement_at bump models a comment (nothing for stats to actually carry).
psql_n() { local r; r=$(psql "$DATABASE_URL" -tAc "$1" 2>/dev/null | tr -d '[:space:]'); echo "${r:-0}"; }

# vote: score changes + engagement bump. ORDER BY id ASC.
ch_vote() { psql_n "WITH t AS (
  SELECT id FROM posts WHERE $DISC AND deleted_at IS NULL AND published_at IS NOT NULL AND visibility='public' ORDER BY id LIMIT $1),
  upd AS (UPDATE posts p SET upvotes=upvotes+1, engagement_at=now() FROM t WHERE p.id=t.id RETURNING 1) SELECT count(*) FROM upd"; }
# comment: engagement bump only, score untouched. ORDER BY id DESC so it hits a
# different slice than ch_vote at equal N (no overlap to muddy an isolated batch).
ch_comment() { psql_n "WITH t AS (
  SELECT id FROM posts WHERE $DISC AND deleted_at IS NULL AND published_at IS NOT NULL AND visibility='public' ORDER BY id DESC LIMIT $1),
  upd AS (UPDATE posts p SET engagement_at=now() FROM t WHERE p.id=t.id RETURNING 1) SELECT count(*) FROM upd"; }
# vote a distinct slice [offset, offset+N) by id — marches the cumulative density sweep
# across fresh posts so the count under a fixed `since` actually grows.
ch_vote_at() { psql_n "WITH t AS (
  SELECT id FROM posts WHERE $DISC AND deleted_at IS NULL AND published_at IS NOT NULL AND visibility='public' ORDER BY id OFFSET $1 LIMIT $2),
  upd AS (UPDATE posts p SET upvotes=upvotes+1, engagement_at=now() FROM t WHERE p.id=t.id RETURNING 1) SELECT count(*) FROM upd"; }

# `since` from the DB clock, microsecond precision, converted to UTC before the Z
# (the session runs in local time; sub-second precision stops one batch bleeding into
# the next when they land in the same wall-clock second).
now_iso() { psql "$DATABASE_URL" -tAc "SELECT to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')" | tr -d '[:space:]'; }

# ── 1. empty poll (read-only, on the clean clone) ─────────────────────────────
{
echo ""
echo "── empty poll: /points/stats, since=now (fixed cost, nothing changed) ──"
printf "  %-14s %-8s %-10s %s\n" "" "rows" "payload" "time"
stats_row "since=now" "$(stats_url "$(now_iso)")"
} | tee "$OUT/empty-poll.txt" || true

# ── 2. churn base: vote vs comment at equal N (mutates; each isolated) ─────────
BASE_BATCH="${BASE_BATCH:-1000}"
{
echo ""
echo "── churn base: vote(N) vs comment(N) at N=$BASE_BATCH, isolated ──"
echo "   (same query cost; every comment row is a no-op the client re-applies for nothing)"
printf "  %-14s %-8s %-10s %s\n" "type" "rows" "payload" "time"
s="$(now_iso)"; applied=$(ch_vote "$BASE_BATCH");    stats_row "vote($applied)"    "$(stats_url "$s")"
s="$(now_iso)"; applied=$(ch_comment "$BASE_BATCH"); stats_row "comment($applied)" "$(stats_url "$s")"
} | tee "$OUT/churn-base.txt" || true

# ── 3. density sweep: vote-churn, cumulative under one fixed since ─────────────
SINCE_Q="$(now_iso)"
prev=0
{
echo ""
echo "── density sweep: vote-churn accumulating under one since (supply=$SUPPLY) ──"
printf "  %-14s %-8s %-10s %s\n" "engaged" "rows" "payload" "time"
for level in 10 100 1000 10000 100000; do
  delta=$((level - prev))
  ch_vote_at "$prev" "$delta" >/dev/null
  prev=$level
  stats_row "$level" "$(stats_url "$SINCE_Q")"
done
} | tee "$OUT/density-sweep.txt" || true

echo ""
echo "✓ done → $OUT"
