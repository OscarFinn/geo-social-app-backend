#!/usr/bin/env bash
# Radial-cursor sweep — simulates the client's progressive outward point fetch under a throttled
# link, to show time-to-first-band vs time-to-full. The win isn't fewer total bytes; it's how soon
# the near map is usable when bandwidth is scarce (a congested festival cell).
#
# Read-only. Run against the dense bench dataset via the clone harness:
#   ./benchmarks/with-bench-db.sh ./benchmarks/radial-sweep.sh
# Tune the throttle with RATE (curl --limit-rate syntax; default 200k ≈ a bad cell).
#
# Requires: curl, perl, psql.
set -euo pipefail

ENV_FILE="${ENV_FILE:-.env}"
set -a; [ -f "$ENV_FILE" ] && . "$ENV_FILE"; set +a
BASE_URL="${BASE_URL:-http://127.0.0.1:${PORT:-3000}}"
USER_EMAIL="${USER_EMAIL:-user0@example.com}"
PASSWORD="${PASSWORD:-password123}"
: "${DATABASE_URL:?set DATABASE_URL (or add it to .env)}"
RATE="${RATE:-200k}"

for bin in curl perl psql; do
  command -v "$bin" >/dev/null || { echo "missing dependency: $bin"; exit 1; }
done

STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="benchmarks/results/radial-sweep-$STAMP"
mkdir -p "$OUT"
echo "→ results: $OUT  (throttle: $RATE)"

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

# Warm curl primes the server/query cache unthrottled; the measured curl is rate-limited so the
# time reflects transfer under a scarce link, not the first-call query cost.
CURL_WARM=(curl -s --compressed "${AUTH[@]}")
CURL=(curl -s --compressed --limit-rate "$RATE" "${AUTH[@]}")

band_row() { # label inner outer  → label / points / payload / throttled time
  local label="$1" inner="$2" outer="$3" url t size n
  url="$BASE_URL/posts/points?lat=$LAT&lng=$LNG&inner=$inner&outer=$outer"
  "${CURL_WARM[@]}" -o /dev/null "$url" || true
  read -r t size < <("${CURL[@]}" -o /dev/null -w "%{time_total} %{size_download}\n" "$url" || echo "ERR 0")
  n=$("${CURL_WARM[@]}" "$url" | perl -e 'local $/; my $b=<STDIN>; length($b)>=5 or exit; my(undef,$n)=unpack("CV",$b); print $n' 2>/dev/null || echo '?')
  printf "  %-16s %-8s %-10s %ss\n" "$label" "$n" "$(human "$size")" "$t"
}

{
echo ""
echo "── radial sweep @ $RATE: first-paint band, then the outward annuli, vs the full grab ──"
printf "  %-16s %-8s %-10s %s\n" "band(m)" "points" "payload" "time"
band_row "first 0–150"  0   150
band_row "annulus 150–300" 150 300
band_row "annulus 300–420" 300 420
band_row "annulus 420–500" 420 500
band_row "FULL 0–500"    0   500
} | tee "$OUT/radial.txt" || true

echo ""
echo "✓ done → $OUT  (compare 'first 0–150' time to 'FULL 0–500' — that's the time-to-usable win)"
