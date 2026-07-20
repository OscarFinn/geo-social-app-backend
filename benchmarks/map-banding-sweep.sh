#!/usr/bin/env bash
# /map banding sweep — how /map latency scales with the number of points in the disc, and how that
# degrades when the server is slammed. Feeds the frontend's dynamic-banding decision: how much a wider
# band costs, and whether big bands degrade disproportionately under load (⇒ shrink bands when slow).
#
# Data is laid down by the purpose-built src/bin/bench_map_seed seeder — a uniform-density field so a
# band's point count is a clean function of its radius (area ∝ r²). This script drives NEAR point count
# up level by level (re-seeding each), holding the far grid a constant floor, and at each level measures
# three call shapes under two load states:
#
#   configs   full(i=0)     near band (0,500] + full far grid  — the real initial app-load call
#             near(i=1)     near band (1,500] only, NO far grid — isolates far-grid cost by difference
#             delta         /map/delta for a 50 m move          — within-radius incremental cost
#   load      quiet         single client, nothing else running
#             loaded        same, while BG_CONC concurrent /map calls slam the server (10-conn pool)
#
# For every (level × config × load) it fires SAMPLES requests and records BOTH numbers per request:
#   server_ms  — from the response's `Server-Timing: total;dur=…` header: the handler's wall-clock,
#                network-free (includes pool-acquire wait, so congestion shows here). The portable,
#                transfer-free basis for a target RTT.
#   total_ms   — curl's time_total: server + loopback + (de)serialisation. On localhost the gap to
#                server_ms is your no-network overhead floor.
#
# Output (one results dir, no per-cell litter):
#   summary.txt   aligned table — mean/p50/p95/p99 for both timers, plus gzipped wire bytes
#   samples.tsv   every raw sample (near, cfg, load, server_ms, total_ms) — recompute stats yourself
#   seed.log      seeder output per level
#
# Access tokens live 15 min, so a long run would 401 partway through; the script re-logs-in before each
# cell and aborts loudly if a warm-up probe isn't 200, rather than silently recording error bodies.
#
# Everything runs against the DISPOSABLE bench DB (.env.bench) — the seeder TRUNCATES each level. Start
# the server against that same DB first (e.g. via benchmarks/with-bench-db.sh), then run this.
#
# Requires: curl, jq, psql, oha. Env overrides: BASE_URL, USER_EMAIL, PASSWORD, SAMPLES, NEAR_COUNTS,
# FAR_DENSITY, BG_CONC, ENV_FILE.
set -euo pipefail

ENV_FILE="${ENV_FILE:-.env.bench}"
set -a; [ -f "$ENV_FILE" ] && . "$ENV_FILE"; set +a
BASE_URL="${BASE_URL:-http://127.0.0.1:${PORT:-3000}}"
USER_EMAIL="${USER_EMAIL:-user0@example.com}"
PASSWORD="${PASSWORD:-password123}"
SAMPLES="${SAMPLES:-500}"                                            # requests per (config × load) cell
NEAR_COUNTS="${NEAR_COUNTS:-500 1000 2000 5000 10000 20000 40000}"   # target near-disc point counts
FAR_DENSITY="${FAR_DENSITY:-200}"                                    # posts/km² in the far ring (held constant)
BG_CONC="${BG_CONC:-50}"                                             # concurrent /map calls for "loaded"
: "${DATABASE_URL:?set DATABASE_URL (or add it to $ENV_FILE)}"

# Bench centre — must match src/bin/bench_map_seed's default (passed explicitly to be sure).
LAT=51.5000
LNG=-0.1200
NEAR_R=500
FAR_R=5000
NEAR_AREA_KM2="$(awk -v r="$NEAR_R" 'BEGIN{printf "%.7f", 3.14159265358979*(r/1000.0)^2}')"

for bin in curl jq psql oha; do
  command -v "$bin" >/dev/null || { echo "missing dependency: $bin"; exit 1; }
done

STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="benchmarks/results/map-banding-sweep-$STAMP"
mkdir -p "$OUT"
SUMMARY="$OUT/summary.txt"; SAMPLES_TSV="$OUT/samples.tsv"; SEED_LOG="$OUT/seed.log"
echo "→ results: $OUT"

echo "→ building seeder..."
cargo build --release --bin bench_map_seed >/dev/null 2>&1 || { echo "seeder build failed"; exit 1; }
SEED_BIN="target/release/bench_map_seed"

# Per-cell scratch for the current cell's samples (two columns: server_ms total_ms). Reused every cell
# and removed on exit, so the results dir stays clean.
CELL="$(mktemp)"
NOISE_PID=""
cleanup() { [ -n "$NOISE_PID" ] && { kill "$NOISE_PID" 2>/dev/null || true; wait "$NOISE_PID" 2>/dev/null || true; }; rm -f "$CELL"; }
trap cleanup EXIT

# ── auth (15-min TTL ⇒ refresh per cell) ──────────────────────────────────────
TOKEN=""; AUTH=()
login() {
  TOKEN="$(curl -s -X POST "$BASE_URL/auth/login" -H 'Content-Type: application/json' \
    -d "{\"email\":\"$USER_EMAIL\",\"password\":\"$PASSWORD\"}" | jq -r .access_token)"
  [ "$TOKEN" != null ] && [ -n "$TOKEN" ] || { echo "login failed for $USER_EMAIL — is the server up on $BASE_URL against $ENV_FILE's DB?"; exit 1; }
  AUTH=(-H "Authorization: Bearer $TOKEN")
}
# Fresh token, then warm + assert the URL actually serves a payload (not a 401/error body). Bails loudly
# so the sweep can never silently record error responses as if they were latencies.
ensure_ok() {
  login
  local code; code="$(curl -s --compressed "${AUTH[@]}" -o /dev/null -w '%{http_code}' "$1")"
  [ "$code" = 200 ] || { echo "warm-up probe of $1 returned HTTP $code after fresh login — aborting"; exit 1; }
}

# ── call-shape URLs at the bench centre ───────────────────────────────────────
FULL_URL="$BASE_URL/map?lat=$LAT&lng=$LNG&inner=0&outer=500"
NEAR_URL="$BASE_URL/map?lat=$LAT&lng=$LNG&inner=1&outer=500"
DLAT="$(awk -v lat="$LAT" 'BEGIN{printf "%.7f", lat + 50/111320.0}')"   # 50 m north — a within-radius move
DELTA_URL="$BASE_URL/map/delta?lat=$DLAT&lng=$LNG&prev_lat=$LAT&prev_lng=$LNG&since=2100-01-01T00:00:00Z&inner=0&outer=500"

gz_bytes() { curl -s --compressed "${AUTH[@]}" -o /dev/null -w '%{size_download}' "$1" || echo 0; }

# mean/p50/p95/p99 of column $2 of file $1 → "mean p50 p95 p99".
pctl() {
  awk -v c="$2" '{print $c}' "$1" | sort -n | awk '
    { a[NR]=$1; s+=$1 }
    END { n=NR; if(!n){print "0 0 0 0"; exit}
      printf "%.1f %.1f %.1f %.1f", s/n, a[int((n-1)*0.50)+1], a[int((n-1)*0.95)+1], a[int((n-1)*0.99)+1] }'
}

# Fire $SAMPLES requests at a URL into $CELL, one "server_ms<TAB>total_ms" line each. -D - dumps response
# headers; -o /dev/null drops the body; a single awk pulls both numbers (tolerant of the header's CRLF
# and case) and prints ONE line per request via END, so the two columns always stay aligned.
measure() {
  local url="$1" k resp
  : > "$CELL"
  for ((k=0; k<SAMPLES; k++)); do
    resp="$(curl -s --compressed "${AUTH[@]}" -o /dev/null -D - -w $'\ntime_total=%{time_total}' "$url" 2>/dev/null || true)"
    printf '%s\n' "$resp" | awk '
      tolower($0) ~ /server-timing:[ ]*total;dur=/ { s=$0; sub(/.*[Dd][Uu][Rr]=/,"",s); sv=(s+0) }
      /time_total=/ { t=$0; sub(/.*time_total=/,"",t); tt=(t+0)*1000 }
      END { printf "%.1f\t%.1f\n", sv, tt }' >> "$CELL"
  done
}

# Background pool-saturating load for the "loaded" pass: BG_CONC concurrent /map full calls, using the
# current (fresh) token so it stays valid for the whole cell.
start_noise() { oha --no-tui -z 3600s -c "$BG_CONC" "${AUTH[@]}" "$FULL_URL" >/dev/null 2>&1 & NOISE_PID=$!; sleep 1; }
stop_noise()  { [ -n "$NOISE_PID" ] && { kill "$NOISE_PID" 2>/dev/null || true; wait "$NOISE_PID" 2>/dev/null || true; }; NOISE_PID=""; }

{
  echo "# /map banding sweep — $STAMP"
  echo "# centre ($LAT,$LNG)  samples/cell=$SAMPLES  far_density=$FAR_DENSITY/km²  bg_conc=$BG_CONC"
  echo "# server_ms = Server-Timing (network-free);  total_ms = curl time_total (incl. loopback)"
  echo ""
  printf "%-7s %-7s %-6s %-7s %-7s | %-33s | %-33s\n" \
    "near" "far" "cfg" "load" "gzB" "server_ms mean/p50/p95/p99" "total_ms mean/p50/p95/p99"
} | tee "$SUMMARY"
printf "near\tcfg\tload\tserver_ms\ttotal_ms\n" > "$SAMPLES_TSV"

measure_cell() {  # near far cfg url
  local near="$1" far="$2" cfg="$3" url="$4" gz
  ensure_ok "$url"                 # fresh token + warm + health check
  gz="$(gz_bytes "$url")"
  for load in quiet loaded; do
    [ "$load" = loaded ] && start_noise
    measure "$url"
    [ "$load" = loaded ] && stop_noise
    printf "%-7s %-7s %-6s %-7s %-7s | %-33s | %-33s\n" \
      "$near" "$far" "$cfg" "$load" "$gz" "$(pctl "$CELL" 1)" "$(pctl "$CELL" 2)" | tee -a "$SUMMARY"
    awk -v n="$near" -v c="$cfg" -v l="$load" '{print n"\t"c"\t"l"\t"$1"\t"$2}' "$CELL" >> "$SAMPLES_TSV"
  done
}

: > "$SEED_LOG"
for target in $NEAR_COUNTS; do
  dens="$(awk -v c="$target" -v a="$NEAR_AREA_KM2" 'BEGIN{printf "%.2f", c/a}')"
  echo ""
  echo "══ level: ~$target near points (near_density=$dens/km²) ══" | tee -a "$SUMMARY"
  echo "══ level ~$target (density=$dens) ══" >> "$SEED_LOG"
  "$SEED_BIN" --near-density "$dens" --far-density "$FAR_DENSITY" \
    --center-lat "$LAT" --center-lng "$LNG" >> "$SEED_LOG" 2>&1 \
    || { echo "seed failed — see $SEED_LOG"; exit 1; }

  # Actual counts in the field (target is nominal; report what's really there).
  disc() { echo "ST_DWithin(location::geography, ST_SetSRID(ST_MakePoint($LNG,$LAT),4326)::geography, $1)"; }
  NEAR_ACT="$(psql "$DATABASE_URL" -tAc "SELECT count(*) FROM posts WHERE $(disc $NEAR_R) AND published_at IS NOT NULL")"
  FAR_ACT="$(psql "$DATABASE_URL" -tAc "SELECT count(*) FROM posts WHERE $(disc $FAR_R) AND NOT $(disc $NEAR_R) AND published_at IS NOT NULL")"

  measure_cell "$NEAR_ACT" "$FAR_ACT" "full" "$FULL_URL"
  measure_cell "$NEAR_ACT" "$FAR_ACT" "near" "$NEAR_URL"
  measure_cell "$NEAR_ACT" "$FAR_ACT" "delta" "$DELTA_URL"
done

echo ""
echo "✓ sweep done → $SUMMARY  (raw samples: $SAMPLES_TSV)"

# Render server_ms distribution histograms from the raw samples. Re-run by hand for total_ms:
#   benchmarks/map-banding-hist.sh "$OUT" total_ms
echo ""
echo "── histograms (server_ms) ──"
benchmarks/map-banding-hist.sh "$OUT" server_ms >/dev/null
echo "✓ histograms → $OUT/histograms-server_ms.txt"
