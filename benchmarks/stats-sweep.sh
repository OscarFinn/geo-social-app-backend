#!/usr/bin/env bash
# /map/stats sweep — profiles the value-update poll (near score changes + far pulse/patina/friend
# reconciliation, version-6 tagged-section binary). Read-only: no data is mutated. Saved under
# results/stats-sweep-<stamp>/:
#
#   1. poll legs   — three polls against the dense centre, differing only in `since`:
#                      empty (since=now, nothing can have changed), busy (since=30s ago, the
#                      steady-state polling cadence), stale (since=2d ago, a longer absence). Each
#                      reports wall time, raw vs gzipped payload, and section counts.
#   2. candidacy   — EXPLAIN (ANALYZE, BUFFERS) of the far candidacy scan (the `busy` `since`) over
#                     the same MAP_FAR_RADIUS_M cover the server itself would compute for this
#                     centre, approximated the same way map-sweep.sh's far-cost section does (a
#                     data-driven cell list via ST_DWithin, standing in for the exact H3 grid_disk
#                     cover, which isn't reachable from bash).
#
# Run against the dense bench dataset via the read-only clone harness, or directly against a dev
# server with loadgen data — it never writes.
#
# Requires: curl, perl, psql.
set -euo pipefail

ENV_FILE="${ENV_FILE:-.env}"
set -a; [ -f "$ENV_FILE" ] && . "$ENV_FILE"; set +a
BASE_URL="${BASE_URL:-http://127.0.0.1:${PORT:-3000}}"
USER_EMAIL="${USER_EMAIL:-user0@example.com}"
PASSWORD="${PASSWORD:-password123}"
: "${DATABASE_URL:?set DATABASE_URL (or add it to .env)}"

for bin in curl perl psql; do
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
  -d "{\"email\":\"$USER_EMAIL\",\"password\":\"$PASSWORD\"}" | perl -ne 'print $1 if /"access_token":"([^"]+)"/')"
[ -n "$TOKEN" ] || { echo "login failed for $USER_EMAIL"; exit 1; }
AUTH=(-H "Authorization: Bearer $TOKEN")

# Centre on the densest r9 cell — worst-case candidate set for the far half.
IFS=$'\t' read -r LAT LNG < <(psql "$DATABASE_URL" -tA -F$'\t' -c "
  WITH dense AS (
    SELECT h3_r9 FROM posts WHERE published_at IS NOT NULL
    GROUP BY h3_r9 ORDER BY count(*) DESC LIMIT 1)
  SELECT ST_Y(p.location), ST_X(p.location)
  FROM posts p JOIN dense d ON p.h3_r9 = d.h3_r9
  WHERE p.published_at IS NOT NULL LIMIT 1;")
[ -n "${LAT:-}" ] || { echo "no posts found — run loadgen first"; exit 1; }
echo "→ centre: lat=$LAT lng=$LNG"

# `since` values, from the DB clock so they're never skewed against the server's own now().
NOW_ISO="$(psql "$DATABASE_URL" -tAc "SELECT to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')" | tr -d '[:space:]')"
BUSY_ISO="$(psql "$DATABASE_URL" -tAc "SELECT to_char((now() - interval '30 seconds') AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')" | tr -d '[:space:]')"
STALE_ISO="$(psql "$DATABASE_URL" -tAc "SELECT to_char((now() - interval '2 days') AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')" | tr -d '[:space:]')"

# --compressed advertises gzip and decodes, so with it %{size_download} is the compressed bytes on
# the wire; without it the server sends the payload uncompressed, so it's the raw size.
CURL=(curl -s --compressed "${AUTH[@]}")
stats_url() { echo "$BASE_URL/map/stats?lat=$LAT&lng=$LNG&since=$1"; }
wire_bytes() { "${CURL[@]}" -o /dev/null -w "%{size_download}" "$1" || echo 0; }
raw_bytes()  { curl -s "${AUTH[@]}" -o /dev/null -w "%{size_download}" "$1" || echo 0; }

# Parses the v6 header + section table straight from the binary body via perl — never through a
# bash variable, which would strip the payload's NUL bytes and corrupt the parse. Header: version
# u8, base_time i64 = 9 bytes (stats carry no position); then section_count u8, then that many
# { tag u8, count u32, byte_len u32 } (9 bytes each). Prints "tag count byte_len" per row.
parse_stats_sections() {
  perl -e '
    local $/; my $b = <STDIN>;
    length($b) >= 10 or exit;
    my $off = 9;
    my $section_count = unpack("C", substr($b, $off, 1)); $off += 1;
    for my $i (1..$section_count) {
      my ($tag, $count, $len) = unpack("CVV", substr($b, $off, 9)); $off += 9;
      print "$tag $count $len\n";
    }
  '
}
section_name() { case "$1" in 3) echo "POINT_STATS";; 2) echo "FAR_CELLS";; 5) echo "REMOVED_CELLS";; *) echo "tag$1";; esac; }

# ── 1. poll legs: empty / busy / stale ────────────────────────────────────────
{
echo ""
echo "── poll legs: /map/stats at the dense centre, differing only in \`since\` ──"
printf "  %-8s %-24s %-9s %-9s %s\n" "leg" "since" "raw" "gzipped" "time"
for leg in "empty $NOW_ISO" "busy $BUSY_ISO" "stale $STALE_ISO"; do
  read -r name since <<< "$leg"
  url="$(stats_url "$since")"
  "${CURL[@]}" -o /dev/null "$url" >/dev/null 2>&1 || true            # warmup
  read -r t wire < <("${CURL[@]}" -o /dev/null -w "%{time_total} %{size_download}\n" "$url" || echo "0 0")
  raw="$(raw_bytes "$url")"
  printf "  %-8s %-24s %-9s %-9s %ss\n" "$name" "$since" "$(human "$raw")" "$(human "$wire")" "$t"
  echo "    sections:"
  "${CURL[@]}" "$url" | parse_stats_sections | while read -r tag count len; do
    printf "      %-13s count=%-8s raw_bytes=%s\n" "$(section_name "$tag")" "$count" "$(human "$len")"
  done
done
} | tee "$OUT/poll-legs.txt" || true

# ── 2. candidacy scan cost (isolated server compute) ──────────────────────────
# The far half's one grouped scan: which viewport cells might read differently now than at
# `since`. EXPLAIN it at the `busy` cadence over a data-driven stand-in for the server's exact
# lat_lng_to_cells(..., MAP_FAR_RADIUS_M) cover (5000m disc), the same substitution map-sweep.sh's
# far-cost section makes for its own EXPLAINs.
{
echo ""
echo "── candidacy cost: EXPLAIN (ANALYZE, BUFFERS) of the far candidacy scan (since=busy) ──"
CELLS="$(psql "$DATABASE_URL" -tAc "
  SELECT string_agg(DISTINCT quote_literal(h3_r9), ',')
  FROM posts
  WHERE ST_DWithin(location::geography, ST_SetSRID(ST_MakePoint($LNG,$LAT),4326)::geography, 5000)")"
if [ -n "$CELLS" ]; then
  psql "$DATABASE_URL" -c "EXPLAIN (ANALYZE, BUFFERS)
    SELECT h3_r9 FROM posts
    WHERE h3_r9 = ANY(ARRAY[$CELLS])
      AND (engagement_at > '$BUSY_ISO'
           OR access_at > '$BUSY_ISO'
           OR published_at > '$BUSY_ISO'::timestamptz - interval '7 days')
    GROUP BY h3_r9;"
else
  echo "  (no far-cover cells at this centre)"
fi
} | tee "$OUT/candidacy-cost.txt" || true

echo ""
echo "✓ done → $OUT"
