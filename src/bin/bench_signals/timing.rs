//! Deterministic arithmetic for scenario timing and count distribution — no RNG anywhere, so a
//! scenario's shape is fully reproducible from its parameters alone.

use chrono::{DateTime, Duration, Utc};

/// Round-robins `total` posts across `months` calendar-distinct buckets: post `i` lands at
/// `now - 32*(i % months) days`. 32 days always crosses a calendar-month boundary (every month has
/// at most 31 days), so `months` buckets read back as `months` distinct
/// `date_trunc('month', published_at)` values — exactly what `active_months` counts.
pub fn round_robin_months(now: DateTime<Utc>, total: usize, months: i64) -> Vec<DateTime<Utc>> {
    let m = months.max(1);
    (0..total)
        .map(|i| now - Duration::days(32 * ((i as i64) % m)))
        .collect()
}

/// `n` timestamps spaced evenly across `[now - max_ago, now - min_ago]`, inclusive of both ends
/// (post `0` is the newest, at `min_ago`; post `n-1` is the oldest, at `max_ago`). A single post
/// lands at `min_ago`.
pub fn uniform_spread_range(
    now: DateTime<Utc>,
    n: usize,
    min_ago: Duration,
    max_ago: Duration,
) -> Vec<DateTime<Utc>> {
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![now - min_ago];
    }
    let span_secs = (max_ago - min_ago).num_seconds() as f64;
    (0..n)
        .map(|i| {
            let frac = i as f64 / (n - 1) as f64;
            now - min_ago - Duration::seconds((span_secs * frac).round() as i64)
        })
        .collect()
}

/// `n` timestamps spaced evenly from `now` back to `now - span` — the common case of
/// [`uniform_spread_range`] with `min_ago = 0`.
pub fn uniform_spread(now: DateTime<Utc>, n: usize, span: Duration) -> Vec<DateTime<Utc>> {
    uniform_spread_range(now, n, Duration::zero(), span)
}

/// `n` timestamps all at the same instant, `ago` before `now` — a point-mass burst rather than a
/// spread, for the "N posts landed X hours ago" scenarios.
pub fn fixed_ago(now: DateTime<Utc>, n: usize, ago: Duration) -> Vec<DateTime<Utc>> {
    vec![now - ago; n]
}

/// Splits `total` across `weights.len()` buckets in proportion to `weights`, using the largest-
/// remainder method so the shares sum to exactly `total` (rounding a raw proportional share always
/// leaves a few units unassigned or over-assigned; this hands them to the buckets with the largest
/// fractional remainder, one each, until the total matches exactly).
pub fn largest_remainder_weighted(total: i64, weights: &[f64]) -> Vec<i64> {
    let n = weights.len();
    if n == 0 {
        return Vec::new();
    }
    let sum_w: f64 = weights.iter().sum();
    let raw: Vec<f64> = weights.iter().map(|w| total as f64 * w / sum_w).collect();
    let mut shares: Vec<i64> = raw.iter().map(|x| x.floor() as i64).collect();
    let mut remainder = total - shares.iter().sum::<i64>();

    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| {
        let fa = raw[a] - raw[a].floor();
        let fb = raw[b] - raw[b].floor();
        fb.partial_cmp(&fa).unwrap()
    });

    let mut idx = 0;
    while remainder > 0 {
        shares[order[idx % n]] += 1;
        remainder -= 1;
        idx += 1;
    }
    shares
}

/// [`largest_remainder_weighted`] with equal weights — `total` split as evenly as possible across
/// `buckets` buckets (used to spread upvotes evenly across a scenario's posts).
pub fn largest_remainder_even(total: i64, buckets: usize) -> Vec<i64> {
    largest_remainder_weighted(total, &vec![1.0; buckets])
}

/// Zipf shares: author `k` (1-based) gets a count proportional to `1/k`, largest-remainder rounded
/// to sum to exactly `total` across `n` authors.
pub fn zipf_shares(total: i64, n: usize) -> Vec<i64> {
    let weights: Vec<f64> = (1..=n).map(|k| 1.0 / k as f64).collect();
    largest_remainder_weighted(total, &weights)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_robin_months_visits_every_bucket() {
        let now = Utc::now();
        let ts = round_robin_months(now, 12, 6);
        let mut buckets: Vec<i64> = ts.iter().map(|t| (now - *t).num_days() / 32).collect();
        buckets.sort_unstable();
        buckets.dedup();
        assert_eq!(buckets, vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn uniform_spread_range_endpoints() {
        let now = Utc::now();
        let ts = uniform_spread_range(now, 5, Duration::days(1), Duration::days(9));
        assert_eq!(ts[0], now - Duration::days(1));
        assert_eq!(ts[4], now - Duration::days(9));
    }

    #[test]
    fn largest_remainder_sums_to_total() {
        let shares = largest_remainder_weighted(
            10_000,
            &(1..=1000).map(|k| 1.0 / k as f64).collect::<Vec<_>>(),
        );
        assert_eq!(shares.iter().sum::<i64>(), 10_000);
        assert!(shares.iter().all(|&s| s >= 1));
    }

    #[test]
    fn largest_remainder_even_splits_exactly() {
        let shares = largest_remainder_even(1_000, 200);
        assert_eq!(shares.iter().sum::<i64>(), 1_000);
        assert_eq!(shares, vec![5; 200]);
    }
}
