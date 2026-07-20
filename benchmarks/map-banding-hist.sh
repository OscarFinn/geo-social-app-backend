#!/usr/bin/env bash
# ASCII latency histograms from a map-banding-sweep run's samples.tsv — one block per (near, cfg, load)
# cell: a 5-number summary header (min/p50/p95/p99/max) plus binned bars showing the distribution's
# SHAPE (fat tail vs hard cliff), which the summary percentiles alone don't reveal. Reads the raw
# samples, so it re-renders on any past result without re-benchmarking. map-banding-sweep.sh calls this
# automatically at the end; run it by hand to re-view or to switch timers.
#
# Usage: benchmarks/map-banding-hist.sh <results-dir> [server_ms|total_ms]   (default server_ms)
set -euo pipefail
DIR="${1:?usage: map-banding-hist.sh <results-dir> [server_ms|total_ms]}"
TIMER="${2:-server_ms}"
TSV="$DIR/samples.tsv"
[ -f "$TSV" ] || { echo "no samples.tsv in $DIR"; exit 1; }
case "$TIMER" in
  server_ms) COL=4 ;;
  total_ms)  COL=5 ;;
  *) echo "timer must be server_ms or total_ms"; exit 1 ;;
esac
OUT="$DIR/histograms-$TIMER.txt"

awk -F'\t' -v COL="$COL" -v BINS=12 -v BARW=40 '
NR==1 { next }                                    # skip header
{
  key=$1"|"$2"|"$3
  if (!(key in seen)) { seen[key]=1; order[++nk]=key }
  vals[key]=vals[key] " " $COL                    # accumulate this cell'"'"'s samples
}
function pctl(arr, n, p) { return arr[int((n-1)*p)+1] }
END {
  for (i=1; i<=nk; i++) {
    key=order[i]; split(key, kf, "|")
    m=split(vals[key], a, " ")                     # FS=" " ignores the leading space ⇒ no empty field
    for (j=1; j<=m; j++) a[j]+=0
    for (x=2; x<=m; x++) { t=a[x]; y=x-1; while (y>=1 && a[y]>t) { a[y+1]=a[y]; y-- } a[y+1]=t }  # insertion sort
    mn=a[1]; mx=a[m]
    printf "── near=%s cfg=%s load=%s ──  n=%d  min %.1f  p50 %.1f  p95 %.1f  p99 %.1f  max %.1f\n",
      kf[1], kf[2], kf[3], m, mn, pctl(a,m,0.50), pctl(a,m,0.95), pctl(a,m,0.99), mx
    for (b=0; b<BINS; b++) cnt[b]=0
    width=(mx-mn)/BINS; if (width<=0) width=1      # guard a single-value cell
    for (j=1; j<=m; j++) { b=int((a[j]-mn)/width); if (b<0) b=0; if (b>=BINS) b=BINS-1; cnt[b]++ }
    cmax=0; for (b=0; b<BINS; b++) if (cnt[b]>cmax) cmax=cnt[b]
    for (b=0; b<BINS; b++) {
      lo=mn+b*width
      barlen=(cmax>0) ? int(cnt[b]*BARW/cmax) : 0
      bar=""; for (s=0; s<barlen; s++) bar=bar "█"
      printf "  %6.1f–%6.1f ms  %5d  %s\n", lo, lo+width, cnt[b], bar
    }
    print ""
  }
}
' "$TSV" | tee "$OUT"
echo "→ $OUT"
