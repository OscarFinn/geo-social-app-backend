#!/usr/bin/env bash
# /map sweep — profiles the unified full-load endpoint (near points + far cells,
# version-4 tagged-section binary). Read-only: no data is mutated. Saved under
# results/map-sweep-<stamp>/:
#
#   1. full grab   — inner=0, outer=500 (initial app-load call): raw vs gzipped-wire totals and the
#                     compression ratio, then each section's tag/count/RAW byte_len parsed straight
#                     from the section table, with near bytes/point and far cells / friend-ids /
#                     bytes-per-cell. (Section byte_lens are RAW — the total is gzipped wire; the
#                     two aren't the same unit, hence both are labelled.)
#   2. far cost    — EXPLAIN (ANALYZE, BUFFERS) of the far heat/patina aggregation over the
#                     500–1500 m ring cells: isolates the server-side far compute (the query we'll
#                     lean on for time-parameterised far later) and checks the plan/index use.
#   3. band sweep  — bands [0,150] [150,300] [300,420] [420,500]: near count (the far grid only
#                     rides the first, inner=0 band), raw + gzipped payload, and time per band.
#   4. movement leg — sweeps a move 0 → 1000 m (2× the near radius) and at each step compares a
#                     single-shot /map/delta against a fresh /map at the moved-to position (both are
#                     one refresh after moving), to find whether/where re-fetching the full /map
#                     becomes cheaper than the delta — in wire bytes and in time. `since` is far-future
#                     so the delta is pure movement (no content upserts/tombstones).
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
OUT="benchmarks/results/map-sweep-$STAMP"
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

# Centre on the densest r9 cell — worst-case disc for both the near and far layers.
IFS=$'\t' read -r LAT LNG < <(psql "$DATABASE_URL" -tA -F$'\t' -c "
  WITH dense AS (
    SELECT h3_r9 FROM posts WHERE published_at IS NOT NULL
    GROUP BY h3_r9 ORDER BY count(*) DESC LIMIT 1)
  SELECT ST_Y(p.location), ST_X(p.location)
  FROM posts p JOIN dense d ON p.h3_r9 = d.h3_r9
  WHERE p.published_at IS NOT NULL LIMIT 1;")
[ -n "${LAT:-}" ] || { echo "no posts found — run loadgen first"; exit 1; }
echo "→ centre: lat=$LAT lng=$LNG"

# --compressed advertises gzip and decodes, so with it %{size_download} is the compressed bytes on
# the wire; without it the server sends the payload uncompressed, so it's the raw size.
CURL=(curl -s --compressed "${AUTH[@]}")
map_url() { echo "$BASE_URL/map?lat=$LAT&lng=$LNG&inner=$1&outer=$2"; }
wire_bytes() { "${CURL[@]}" -o /dev/null -w "%{size_download}" "$1" || echo 0; }
raw_bytes()  { curl -s "${AUTH[@]}" -o /dev/null -w "%{size_download}" "$1" || echo 0; }
ratio() { awk -v r="$1" -v w="$2" 'BEGIN { printf "%.2f", (w > 0) ? r / w : 0 }'; }
per()   { awk -v n="$1" -v d="$2" 'BEGIN { printf "%.1f", (d > 0) ? n / d : 0 }'; }

# Parses the v4 header + section table straight from the binary body via perl — never through a
# bash variable, which would strip the payload's NUL bytes and corrupt the parse. Header: version
# u8, four f64 (base_lat/lng, lat/lng_scale), base_time i64 = 41 bytes; then section_count u8, then
# that many { tag u8, count u32, byte_len u32 } (9 bytes each). Prints "tag count byte_len" per row.
parse_sections() {
  perl -e '
    local $/; my $b = <STDIN>;
    length($b) >= 42 or exit;
    my $off = 41;
    my $section_count = unpack("C", substr($b, $off, 1)); $off += 1;
    for my $i (1..$section_count) {
      my ($tag, $count, $len) = unpack("CVV", substr($b, $off, 9)); $off += 9;
      print "$tag $count $len\n";
    }
  '
}
section_name() { case "$1" in 1) echo "NEAR_POINTS";; 2) echo "FAR_CELLS";; *) echo "tag$1";; esac; }

# Disc predicate helper for the ring EXPLAIN.
dwithin() { echo "ST_DWithin(location::geography, ST_SetSRID(ST_MakePoint($LNG,$LAT),4326)::geography, $1)"; }

# ── 1. full grab: inner=0, outer=500 ──────────────────────────────────────────
{
echo ""
echo "── full grab: /map?inner=0&outer=500 ──"
url="$(map_url 0 500)"
"${CURL[@]}" -o /dev/null "$url" >/dev/null 2>&1 || true            # warmup
read -r t wire < <("${CURL[@]}" -o /dev/null -w "%{time_total} %{size_download}\n" "$url" || echo "0 0")
raw="$(raw_bytes "$url")"
echo "  raw: $(human "$raw")   gzipped wire: $(human "$wire")   ratio: $(ratio "$raw" "$wire")x   time: ${t}s"
echo ""
printf "  %-13s %-8s %-11s %s\n" "section" "count" "raw bytes" "notes"
"${CURL[@]}" "$url" | parse_sections | while read -r tag count len; do
  note=""
  case "$tag" in
    1) [ "$count" -gt 0 ] && note="$(per "$len" "$count") B/point" ;;
    2) if [ "$count" -gt 0 ]; then
         friends=$(( (len - count * 14) / 16 ))          # per-cell cols = 8+1+1+4 = 14; friend tail = 16 B each
         note="$friends friend-ids, $(per "$len" "$count") B/cell"
       fi ;;
  esac
  printf "  %-13s %-8s %-11s %s\n" "$(section_name "$tag")" "$count" "$(human "$len")" "$note"
done
} | tee "$OUT/full-grab.txt" || true

# ── 2. far aggregation cost (isolated server compute) ─────────────────────────
# get_map_far runs two independent GROUP BY scans over the candidate cell array — cell_stats
# (pulse/patina inputs) and author_marks (per-author patina terms) — merged in Rust; EXPLAIN both,
# since they have different shapes (per-cell vs per-cell-per-author) and cost profiles.
{
echo ""
echo "── far cost: EXPLAIN (ANALYZE, BUFFERS) of get_map_far's two scans over the 500–1500m ring ──"
CELLS="$(psql "$DATABASE_URL" -tAc "
  SELECT string_agg(DISTINCT quote_literal(h3_r9), ',')
  FROM posts
  WHERE $(dwithin 1500) AND NOT $(dwithin 500)
    AND visibility='public' AND deleted_at IS NULL AND published_at IS NOT NULL")"
if [ -n "$CELLS" ]; then
  echo "  -- cell_stats: pulse/patina inputs per cell --"
  psql "$DATABASE_URL" -c "EXPLAIN (ANALYZE, BUFFERS)
    SELECT h3_r9,
           SUM(cnt)::bigint AS total,
           SUM(c24)::bigint AS last_24h,
           SUM(c7)::bigint AS last_7d,
           COUNT(*) AS active_months,
           (EXTRACT(EPOCH FROM (now() - MIN(first_at))) / 604800.0)::float8 AS weeks_since_first
    FROM (
        SELECT h3_r9,
               COUNT(*) AS cnt,
               COUNT(*) FILTER (WHERE published_at > now() - interval '1 day') AS c24,
               COUNT(*) FILTER (WHERE published_at > now() - interval '7 days') AS c7,
               MIN(published_at) AS first_at
        FROM posts WHERE h3_r9 = ANY(ARRAY[$CELLS])
          AND visibility = 'public' AND deleted_at IS NULL AND published_at IS NOT NULL
        GROUP BY h3_r9, date_trunc('month', published_at)
    ) months
    GROUP BY h3_r9;"
  echo ""
  echo "  -- author_marks: per-(cell, author) patina terms --"
  psql "$DATABASE_URL" -c "EXPLAIN (ANALYZE, BUFFERS)
    SELECT h3_r9, user_id, COUNT(*) AS posts, SUM(upvotes) AS upvotes
    FROM posts WHERE h3_r9 = ANY(ARRAY[$CELLS])
      AND visibility = 'public' AND deleted_at IS NULL AND published_at IS NOT NULL
    GROUP BY h3_r9, user_id;"
else
  echo "  (no far-ring cells at this centre)"
fi
} | tee "$OUT/far-cost.txt" || true

# ── 3. band sweep: near / far per band ────────────────────────────────────────
{
echo ""
echo "── band sweep: per band — near count, far count (inner=0 only), payload ──"
printf "  %-12s %-7s %-6s %-9s %-9s %s\n" "band(m)" "near" "far" "raw" "gzipped" "time"
for band in "0 150" "150 300" "300 420" "420 500"; do
  read -r inner outer <<< "$band"
  url="$(map_url "$inner" "$outer")"
  "${CURL[@]}" -o /dev/null "$url" >/dev/null 2>&1 || true          # warmup
  read -r t wire < <("${CURL[@]}" -o /dev/null -w "%{time_total} %{size_download}\n" "$url" || echo "0 0")
  raw="$(raw_bytes "$url")"
  near=0; far=0
  # Pipe curl → parse_sections directly (no bash variable) so NUL bytes survive.
  while read -r tag count _len; do
    case "$tag" in 1) near="$count" ;; 2) far="$count" ;; esac
  done < <("${CURL[@]}" "$url" | parse_sections)
  printf "  %-12s %-7s %-6s %-9s %-9s %ss\n" \
    "[$inner,$outer]" "$near" "$far" "$(human "$raw")" "$(human "$wire")" "$t"
done
} | tee "$OUT/band-sweep.txt" || true

# ── 4. movement leg: /map/delta vs a fresh /map as the move grows ─────────────
# Pinned to the uniform-density corridor (loadgen --corridor at CORRIDOR_LAT/LNG) so density is flat
# along the path and the crossover isn't confounded by the anchor clusters' fall-off. Override the
# centre with MOVE_LAT/MOVE_LNG. `prev` stays fixed at the origin for every row — each row is one
# jump of distance d from that same origin, compared against one fresh /map at the destination.
{
echo ""
echo "── movement leg: single-shot /map/delta vs a fresh /map at the moved-to position ──"
echo "   (move 0 → 1000m = 2× near radius; prev fixed at origin; since far-future ⇒ pure movement; cheaper on gzipped wire)"
MLAT="${MOVE_LAT:-51.8000}"; MLNG="${MOVE_LNG:--0.1000}"   # corridor origin — keep in sync with loadgen CORRIDOR_LAT/LNG
echo "   centre: lat=$MLAT lng=$MLNG"
SINCE="2100-01-01T00:00:00Z"
lat_at()    { awk -v lat="$MLAT" -v d="$1" 'BEGIN { printf "%.7f", lat + d / 111320.0 }'; }
full_url()  { echo "$BASE_URL/map?lat=$1&lng=$MLNG&inner=0&outer=500"; }
delta_url() { echo "$BASE_URL/map/delta?lat=$1&lng=$MLNG&prev_lat=$MLAT&prev_lng=$MLNG&since=$SINCE&inner=0&outer=500"; }
# near / far / removed-points / removed-cells counts of a payload, from its section table.
counts_of() {
  local near=0 far=0 rpts=0 rcells=0 tag count
  while read -r tag count _len; do
    case "$tag" in 1) near=$count;; 2) far=$count;; 4) rpts=$count;; 5) rcells=$count;; esac
  done < <("${CURL[@]}" "$1" | parse_sections)
  echo "$near $far $rpts $rcells"
}
printf "  %-6s | %-8s %-8s %-9s %-6s | %-8s %-9s %-6s | %s\n" \
  "move" "Δnear+" "Δrem-pt" "Δ gz" "Δt" "full n" "full gz" "ft" "cheaper"
for d in 0 100 200 300 400 500 600 700 800 900 1000; do
  nlat="$(lat_at "$d")"
  durl="$(delta_url "$nlat")"; furl="$(full_url "$nlat")"
  "${CURL[@]}" -o /dev/null "$durl" >/dev/null 2>&1 || true            # warmup
  read -r dt dwire < <("${CURL[@]}" -o /dev/null -w "%{time_total} %{size_download}\n" "$durl" || echo "0 0")
  read -r ft fwire < <("${CURL[@]}" -o /dev/null -w "%{time_total} %{size_download}\n" "$furl" || echo "0 0")
  read -r dnear _dfar drpts _drcells < <(counts_of "$durl")
  read -r fnear _ _ _ < <(counts_of "$furl")
  cheaper="$(awk -v d="$dwire" -v f="$fwire" 'BEGIN { print (d + 0 <= f + 0) ? "delta" : "FULL" }')"
  printf "  %-6s | %-8s %-8s %-9s %-6s | %-8s %-9s %-6s | %s\n" \
    "$d" "$dnear" "$drpts" "$(human "$dwire")" "${dt}s" "$fnear" "$(human "$fwire")" "${ft}s" "$cheaper"
done
} | tee "$OUT/movement-leg.txt" || true

echo ""
echo "✓ done → $OUT"
