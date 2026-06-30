#!/usr/bin/env bash
# Points-feed sweep — one run that profiles every factor affecting the map's
# point load, so it can be re-run after each optimisation to see what moved.
# Saved under results/points-sweep-<stamp>/:
#
#   1. full grab     — /posts/points, the initial app-load payload (baseline).
#   2. movement      — /posts/points/changed across 0..400m moves (since=now, so
#                      only membership changes: points entering/leaving the disc).
#   3. churn base    — one batch of each change type on its own (new, delete,
#                      hide, show, undelete) to compare per-type cost at equal count.
#   4. churn quantity — a *mix* of those actions accumulating to 10..100000 changes
#                      under one fixed since, to graph cost vs total churn.
#
# It MUTATES the database (parts 3-4), so it only runs through the disposable-clone
# harness:
#   ./benchmarks/with-bench-db.sh ./benchmarks/points-sweep.sh
#
# Requires: curl, jq, psql.
set -euo pipefail

ENV_FILE="${ENV_FILE:-.env}"
set -a; [ -f "$ENV_FILE" ] && . "$ENV_FILE"; set +a
BASE_URL="${BASE_URL:-http://127.0.0.1:${PORT:-3000}}"
USER_EMAIL="${USER_EMAIL:-user0@example.com}"
PASSWORD="${PASSWORD:-password123}"
: "${DATABASE_URL:?set DATABASE_URL (or add it to .env)}"

# Refuse to run outside the harness — parts 3-4 churn the DB, and that must land
# on a throwaway clone, never your dev/prod data.
[ "${BENCH_HARNESS:-0}" = "1" ] || {
  echo "points-sweep.sh mutates the database — run it through the clone harness:"
  echo "    ./benchmarks/with-bench-db.sh ./benchmarks/points-sweep.sh"
  exit 1
}

for bin in curl jq psql; do
  command -v "$bin" >/dev/null || { echo "missing dependency: $bin"; exit 1; }
done

STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="benchmarks/results/points-sweep-$STAMP"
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

# ── request helpers ───────────────────────────────────────────────────────────
# CURL uses --compressed: it advertises gzip and decodes the reply, so the body
# still parses for jq and %{size_download} is the compressed bytes on the wire —
# the same gzipped payload the Flutter client receives.
# The trailing newline in -w matters: without it `read` hits EOF and returns
# non-zero, which under `set -e` would abort the script.
CURL=(curl -s --compressed "${AUTH[@]}")
full_row() { # label url   → label / points / payload / time
  local label="$1" url="$2" t size n
  "${CURL[@]}" -o /dev/null "$url" || true                         # warmup
  read -r t size < <("${CURL[@]}" -o /dev/null -w "%{time_total} %{size_download}\n" "$url" || echo "ERR 0")
  # point count N from the binary header (u32 little-endian after the version byte).
  # Slurp all of stdin so curl finishes writing — a short read would SIGPIPE it.
  n=$("${CURL[@]}" "$url" | perl -e 'local $/; my $b=<STDIN>; length($b)>=5 or exit; my(undef,$n)=unpack("CV",$b); print $n' 2>/dev/null || echo '?')
  printf "  %-12s %-8s %-10s %ss\n" "$label" "$n" "$(human "$size")" "$t"
}
changed_row() { # label url   → label / upserts / removed / payload / time
  local label="$1" url="$2" t size body up rm
  "${CURL[@]}" -o /dev/null "$url" || true                         # warmup
  read -r t size < <("${CURL[@]}" -o /dev/null -w "%{time_total} %{size_download}\n" "$url" || echo "ERR 0")
  body="$("${CURL[@]}" "$url")"
  up=$(printf '%s' "$body" | jq '.upserts | length' 2>/dev/null || echo '?')
  rm=$(printf '%s' "$body" | jq '.removed_ids | length' 2>/dev/null || echo '?')
  printf "  %-12s %-8s %-8s %-10s %ss\n" "$label" "$up" "$rm" "$(human "$size")" "$t"
}

# ── churn helpers ─────────────────────────────────────────────────────────────
# The 500m disc predicate, reused by every churn statement.
DISC="ST_DWithin(location::geography, ST_SetSRID(ST_MakePoint($LNG,$LAT),4326)::geography, 500)"
# h3_r9 copied from an in-disc post — the points query filters on location, not
# h3, so this only satisfies the NOT NULL column on insert. (Migration 0005
# dropped h3_r10..r14; posts carries r9 only.)
H9="$(psql "$DATABASE_URL" -tAc "SELECT h3_r9 FROM posts WHERE $DISC LIMIT 1")"

# Each applies up to N (capped by supply) and echoes how many rows it changed.
# access_at is set explicitly — the app bumps it in code, not via a trigger, so
# raw SQL must too for /changed to notice.
psql_n() { local r; r=$(psql "$DATABASE_URL" -tAc "$1" 2>/dev/null | tr -d '[:space:]'); echo "${r:-0}"; }

ch_new() { psql_n "WITH ins AS (
  INSERT INTO posts (user_id, body, location, h3_r9, post_type, visibility, published_at)
  SELECT u.id, 'churn', ST_SetSRID(ST_MakePoint($LNG,$LAT),4326), '$H9', 'text_only','public', now()
  FROM generate_series(1,$1) g CROSS JOIN (SELECT id FROM users LIMIT 1) u
  RETURNING 1) SELECT count(*) FROM ins"; }
ch_delete() { psql_n "WITH t AS (
  SELECT id FROM posts WHERE $DISC AND deleted_at IS NULL AND published_at IS NOT NULL AND visibility='public' ORDER BY id LIMIT $1),
  upd AS (UPDATE posts p SET deleted_at=now(), access_at=now() FROM t WHERE p.id=t.id RETURNING 1) SELECT count(*) FROM upd"; }
ch_hide() { psql_n "WITH t AS (
  SELECT id FROM posts WHERE $DISC AND deleted_at IS NULL AND published_at IS NOT NULL AND visibility='public' ORDER BY id DESC LIMIT $1),
  upd AS (UPDATE posts p SET visibility='private', access_at=now() FROM t WHERE p.id=t.id RETURNING 1) SELECT count(*) FROM upd"; }
ch_show() { psql_n "WITH t AS (
  SELECT id FROM posts WHERE $DISC AND deleted_at IS NULL AND published_at IS NOT NULL AND visibility IN ('private','friends') ORDER BY id LIMIT $1),
  upd AS (UPDATE posts p SET visibility='public', access_at=now() FROM t WHERE p.id=t.id RETURNING 1) SELECT count(*) FROM upd"; }
ch_undelete() { psql_n "WITH t AS (
  SELECT id FROM posts WHERE $DISC AND deleted_at IS NOT NULL ORDER BY id LIMIT $1),
  upd AS (UPDATE posts p SET deleted_at=NULL, access_at=now() FROM t WHERE p.id=t.id RETURNING 1) SELECT count(*) FROM upd"; }

# `since` from the DB clock, to microsecond precision. Two things matter here:
# convert to UTC before the literal Z (the session runs in local time, e.g. BST,
# so labelling a local timestamp Z would put `since` an hour in the future); and
# keep sub-second precision — flooring to the second lets one type's churn bleed
# into the next type's window when they land in the same wall-clock second.
now_iso() { psql "$DATABASE_URL" -tAc "SELECT to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')" | tr -d '[:space:]'; }
changed_url() { echo "$BASE_URL/posts/points/changed?lat=$LAT&lng=$LNG&prev_lat=$1&prev_lng=$2&since=$3"; }

# ── 1. full grab ──────────────────────────────────────────────────────────────
{
echo ""
echo "── full points (initial app-load grab) ──"
printf "  %-12s %-8s %-10s %s\n" "" "points" "payload" "time"
full_row "full" "$BASE_URL/posts/points?lat=$LAT&lng=$LNG"
} | tee "$OUT/full-grab.txt" || true

# ── 2. movement (read-only, runs on the clean clone before any churn) ─────────
SINCE_NOW="$(now_iso)"
{
echo ""
echo "── movement sweep: /points/changed, since=now (isolates membership) ──"
printf "  %-12s %-8s %-8s %-10s %s\n" "move(m)" "upserts" "removed" "payload" "time"
for d in 0 50 100 200 400; do
  read -r PLAT PLNG < <(awk -v lat="$LAT" -v lng="$LNG" -v d="$d" 'BEGIN { printf "%.8f %.8f\n", lat + d/111320.0, lng }')
  changed_row "$d" "$(changed_url "$PLAT" "$PLNG" "$SINCE_NOW")"
done
} | tee "$OUT/movement.txt" || true

# ── 3. churn base comparison (mutates; advancing since isolates each type) ────
# Order matters: delete precedes undelete so there's a pool to restore from.
BASE_BATCH="${BASE_BATCH:-1000}"
{
echo ""
echo "── churn base comparison (one $BASE_BATCH batch per type, isolated) ──"
printf "  %-12s %-8s %-8s %-10s %s\n" "type" "upserts" "removed" "payload" "time"
for kind in new delete hide show undelete; do
  s="$(now_iso)"
  applied=$("ch_$kind" "$BASE_BATCH")
  changed_row "$kind($applied)" "$(changed_url "$LAT" "$LNG" "$s")"
done
} | tee "$OUT/churn-base.txt" || true

# ── 4. churn quantity sweep (mutates; mixed actions, cumulative, fixed since) ─
# Seed a deleted pool BEFORE pinning since, so undelete has material that counts
# as churn (the seed deletes are older than `since`, so they don't).
ch_delete 25000 >/dev/null
SINCE_B="$(now_iso)"
prev=0
{
echo ""
echo "── churn quantity sweep: mixed churn, cumulative under one since ──"
printf "  %-12s %-8s %-8s %-10s %s\n" "changed" "upserts" "removed" "payload" "time"
for level in 10 100 1000 10000 100000; do
  delta=$((level - prev)); prev=$level
  each=$((delta / 5))
  applied=0
  applied=$((applied + $(ch_delete   "$each")))
  applied=$((applied + $(ch_hide     "$each")))
  applied=$((applied + $(ch_show     "$each")))
  applied=$((applied + $(ch_undelete "$each")))
  # `new` (unbounded) makes up any shortfall from the supply-capped types.
  rest=$((delta - applied))
  [ "$rest" -gt 0 ] && ch_new "$rest" >/dev/null
  changed_row "$level" "$(changed_url "$LAT" "$LNG" "$SINCE_B")"
done
} | tee "$OUT/churn-quantity.txt" || true

echo ""
echo "✓ done → $OUT"
