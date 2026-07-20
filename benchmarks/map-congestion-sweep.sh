#!/usr/bin/env bash
# /map congestion sweep — a server-saturation curve. Holds the data field FIXED (one seed, one
# density) and instead drives concurrent load up level by level, measuring how throughput and
# latency respond as the server queue fills. This is the complement to map-banding-sweep.sh, which
# holds concurrency fixed and drives point count up; this script holds point count fixed and drives
# concurrency up.
#
# Data is laid down once by the purpose-built src/bin/bench_map_seed seeder — a uniform-density
# field around a fixed bench centre, at NEAR_TARGET near points (a nominal count converted to a
# density so the seeder's area-uniform scatter can hit it). The far ring is held at a constant
# floor (FAR_DENSITY) throughout, same as map-banding-sweep.
#
# For each level in CONC_LEVELS, oha fires the full /map call (near band + far grid, the real
# initial app-load shape) at that concurrency for DURATION and reports:
#   reqs/sec       throughput at that concurrency
#   success_pct    fraction of requests that came back 2xx (falling off = the server is refusing
#                  or timing out under load)
#   p50/p95/p99    latency distribution in ms, from oha's own histogram
#
# Output (one results dir, no per-level litter beyond the raw oha dumps):
#   curve.tsv        conc / reqs_per_sec / success_pct / p50_ms / p95_ms / p99_ms — graph-ready
#   summary.txt      header block + the same table, human-aligned
#   oha-c<level>.txt raw oha output per concurrency level (kept — one per level, not litter)
#
# Access tokens live 15 min, so a long sweep would 401 partway through; the script re-logs-in
# before every level and warms once on the fresh token before the timed run, same as
# map-banding-sweep's ensure_ok.
#
# Everything runs against the DISPOSABLE bench DB (.env.bench) — the seeder TRUNCATES first. Start
# the server against that same DB first (e.g. via benchmarks/with-bench-db.sh), then run this.
#
# Requires: curl, jq, oha. Env overrides: BASE_URL, USER_EMAIL, PASSWORD, ENV_FILE, NEAR_TARGET,
# FAR_DENSITY, CONC_LEVELS, DURATION.
set -euo pipefail

ENV_FILE="${ENV_FILE:-.env.bench}"
set -a; [ -f "$ENV_FILE" ] && . "$ENV_FILE"; set +a
BASE_URL="${BASE_URL:-http://127.0.0.1:${PORT:-3000}}"
USER_EMAIL="${USER_EMAIL:-user0@example.com}"
PASSWORD="${PASSWORD:-password123}"
NEAR_TARGET="${NEAR_TARGET:-10000}"                                  # fixed near-disc point count → density
FAR_DENSITY="${FAR_DENSITY:-200}"                                    # posts/km² in the far ring (held constant)
CONC_LEVELS="${CONC_LEVELS:-1 2 4 8 16 32 64 128}"                   # concurrency levels to sweep
DURATION="${DURATION:-10s}"                                          # oha run length per level
: "${DATABASE_URL:?set DATABASE_URL (or add it to $ENV_FILE)}"

# Bench centre — must match src/bin/bench_map_seed's default (passed explicitly to be sure).
LAT=51.5000
LNG=-0.1200
NEAR_R=500
NEAR_AREA_KM2="$(awk -v r="$NEAR_R" 'BEGIN{printf "%.7f", 3.14159265358979*(r/1000.0)^2}')"

for bin in curl jq oha; do
  command -v "$bin" >/dev/null || { echo "missing dependency: $bin"; exit 1; }
done

STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="benchmarks/results/map-congestion-sweep-$STAMP"
mkdir -p "$OUT"
SUMMARY="$OUT/summary.txt"; CURVE="$OUT/curve.tsv"
echo "→ results: $OUT"

echo "→ building seeder..."
cargo build --release --bin bench_map_seed >/dev/null 2>&1 || { echo "seeder build failed"; exit 1; }
SEED_BIN="target/release/bench_map_seed"

# ── auth (15-min TTL ⇒ refresh per level) ─────────────────────────────────────
TOKEN=""
login() {
  TOKEN="$(curl -s -X POST "$BASE_URL/auth/login" -H 'Content-Type: application/json' \
    -d "{\"email\":\"$USER_EMAIL\",\"password\":\"$PASSWORD\"}" | jq -r .access_token)"
  [ "$TOKEN" != null ] && [ -n "$TOKEN" ] || { echo "login failed for $USER_EMAIL — is the server up on $BASE_URL against $ENV_FILE's DB?"; exit 1; }
}

FULL_URL="$BASE_URL/map?lat=$LAT&lng=$LNG&inner=0&outer=500"

# Parses one oha --no-tui output file into "reqs_per_sec\tsuccess_pct\tp50_ms\tp95_ms\tp99_ms".
# oha's wording and units vary by version: the percentile section may be "Latency distribution" or
# "Response time distribution", labels may be "50%" or "50.00%", and each time carries its own unit
# (secs/ms/µs). We match the decimal-tolerant labels and convert from whatever unit oha printed, so
# the ms output is correct regardless of version. A missing line leaves its field "-".
parse_oha() {
  awk '
    function to_ms(v, u) {
      if (u ~ /^s/)  return v * 1000       # secs
      if (u ~ /^u|^µ/) return v / 1000     # µs
      return v                             # ms (oha default for these magnitudes)
    }
    function pct(line,   n, u) {
      sub(/.*in[ \t]*/, "", line)          # "121.0073 ms"
      n = line + 0                         # leading number
      sub(/^[0-9.]+[ \t]*/, "", line)      # drop it → "ms"
      sub(/[ \t].*/, "", line)             # drop any trailing → unit token
      return to_ms(n, line)
    }
    BEGIN { rps="-"; succ="-"; p50="-"; p95="-"; p99="-" }
    /[Rr]equests\/sec:/ { s=$0; sub(/.*[Rr]equests\/sec:[ \t]*/,"",s); rps=sprintf("%.1f", s+0) }
    /[Ss]uccess rate:/  { s=$0; sub(/.*[Ss]uccess rate:[ \t]*/,"",s); sub(/%.*/,"",s); succ=sprintf("%.2f", s+0) }
    /^[ \t]*50(\.0+)?% in/ { p50=sprintf("%.1f", pct($0)) }
    /^[ \t]*95(\.0+)?% in/ { p95=sprintf("%.1f", pct($0)) }
    /^[ \t]*99(\.0+)?% in/ { p99=sprintf("%.1f", pct($0)) }   # 99.0% only; 99.9/99.99 fail the \.0+
    END { printf "%s\t%s\t%s\t%s\t%s\n", rps, succ, p50, p95, p99 }
  ' "$1"
}

dens="$(awk -v c="$NEAR_TARGET" -v a="$NEAR_AREA_KM2" 'BEGIN{printf "%.2f", c/a}')"
echo "→ seeding once: near_target=$NEAR_TARGET (density=$dens/km²) far_density=$FAR_DENSITY/km²"
"$SEED_BIN" --near-density "$dens" --far-density "$FAR_DENSITY" \
  --center-lat "$LAT" --center-lng "$LNG" \
  || { echo "seed failed"; exit 1; }

{
  echo "# /map congestion sweep — $STAMP"
  echo "# centre ($LAT,$LNG)  near_target=$NEAR_TARGET (density=$dens/km²)  far_density=$FAR_DENSITY/km²  duration=$DURATION/level"
  echo ""
  printf "%-6s %-10s %-9s %-8s %-8s %-8s\n" "conc" "reqs/s" "success%" "p50ms" "p95ms" "p99ms"
} | tee "$SUMMARY"
printf "conc\treqs_per_sec\tsuccess_pct\tp50_ms\tp95_ms\tp99_ms\n" > "$CURVE"

for level in $CONC_LEVELS; do
  login   # fresh token — a long sweep would otherwise 401 partway through on an expired one

  # Warm once on the fresh token before the timed run, and bail loudly rather than silently
  # recording error responses as if they were latencies.
  code="$(curl -s -H "Authorization: Bearer $TOKEN" -o /dev/null -w '%{http_code}' "$FULL_URL")"
  [ "$code" = 200 ] || { echo "warm-up probe returned HTTP $code at c=$level — aborting"; exit 1; }

  oha --no-tui -z "$DURATION" -c "$level" -H "Authorization: Bearer $TOKEN" "$FULL_URL" > "$OUT/oha-c$level.txt"

  IFS=$'\t' read -r rps succ p50 p95 p99 < <(parse_oha "$OUT/oha-c$level.txt")
  printf "%s\t%s\t%s\t%s\t%s\t%s\n" "$level" "$rps" "$succ" "$p50" "$p95" "$p99" >> "$CURVE"
  printf "%-6s %-10s %-9s %-8s %-8s %-8s\n" "$level" "$rps" "$succ" "$p50" "$p95" "$p99" | tee -a "$SUMMARY"
done

echo ""
echo "✓ sweep done → $SUMMARY  (graph-ready: $CURVE)"
