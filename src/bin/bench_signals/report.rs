//! Printing for the scenario pass: the per-scenario table and the design's claims checked against
//! it. These are printed observations, not test assertions — the bench always exits 0.

/// One scenario's read-back numbers — everything the scenario table row and the comparison
/// section need, computed once in `readback::run` and shared between both.
pub struct ScenarioResult {
    pub name: &'static str,
    pub total: i64,
    pub authors: i64,
    pub months: i64,
    pub upvotes: i64,
    pub vel24h: i64,
    pub mom7d: i64,
    pub weeks: f64,
    pub surge: f64,
    pub build_up: f64,
    pub patina_raw: f64,
    pub patina: u8,
    pub pulse_raw: f64,
    pub pulse: u8,
}

pub fn print_scenario_table(results: &[ScenarioResult]) {
    println!("\n── scenario read-back ──");
    println!(
        "{:<20} {:>8} {:>8} {:>6} {:>8} {:>7} {:>7} {:>8} {:>6} {:>10} {:>12} {:>6} {:>12} {:>6}",
        "name",
        "total",
        "authors",
        "months",
        "upvotes",
        "vel24h",
        "mom7d",
        "weeks",
        "surge",
        "build_up",
        "patina_raw",
        "PATINA",
        "pulse_raw",
        "PULSE"
    );
    for r in results {
        println!(
            "{:<20} {:>8} {:>8} {:>6} {:>8} {:>7} {:>7} {:>8.1} {:>6.2} {:>10.2} {:>12.2} {:>6} {:>12.2} {:>6}",
            r.name,
            r.total,
            r.authors,
            r.months,
            r.upvotes,
            r.vel24h,
            r.mom7d,
            r.weeks,
            r.surge,
            r.build_up,
            r.patina_raw,
            r.patina,
            r.pulse_raw,
            r.pulse
        );
    }
}

fn by_name<'a>(results: &'a [ScenarioResult], name: &str) -> &'a ScenarioResult {
    results
        .iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("scenario {name:?} missing from results — scenario set changed?"))
}

fn mark(ok: bool) -> &'static str {
    if ok { "✓" } else { "✗" }
}

/// The design's claims, checked against the read-back numbers and printed with the actual bytes/
/// gaps — see the module doc for what "large" means for the surge-pop check.
pub fn print_comparisons(results: &[ScenarioResult]) {
    let get = |name: &str| by_name(results, name);
    println!("\n── comparison checks ──");

    // 1. Breadth ordering.
    let (flat, broad, oligarchy, mono) = (
        get("dist-flat"),
        get("dist-broad"),
        get("dist-oligarchy"),
        get("dist-monoculture"),
    );
    let ok = flat.patina >= broad.patina
        && broad.patina >= oligarchy.patina
        && oligarchy.patina >= mono.patina;
    println!(
        "{} breadth ordering: flat({}) >= broad({}) >= oligarchy({}) >= monoculture({})",
        mark(ok),
        flat.patina,
        broad.patina,
        oligarchy.patina,
        mono.patina
    );

    // 2. Spam dies.
    let (landmark, spam) = (get("patina-landmark"), get("patina-spam"));
    let gap = landmark.patina as i16 - spam.patina as i16;
    println!(
        "{} spam dies: landmark({}) > spam({}), gap={gap}",
        mark(landmark.patina > spam.patina),
        landmark.patina,
        spam.patina
    );

    // 3. Votes season, never drive.
    let (vote_0, vote_100k) = (get("vote-0"), get("vote-100k"));
    let vote_gap = (vote_100k.patina as i16 - vote_0.patina as i16).abs();
    println!(
        "{} votes don't drive (base): |vote-100k({}) - vote-0({})| = {vote_gap} <= 2",
        mark(vote_gap <= 2),
        vote_100k.patina,
        vote_0.patina
    );
    let (vote_small_0, vote_small_10k) = (get("vote-small-0"), get("vote-small-10k"));
    let vote_small_gap = (vote_small_10k.patina as i16 - vote_small_0.patina as i16).abs();
    println!(
        "{} votes don't drive (small): |vote-small-10k({}) - vote-small-0({})| = {vote_small_gap} <= 2",
        mark(vote_small_gap <= 2),
        vote_small_10k.patina,
        vote_small_0.patina
    );

    // 4. Pulse decay.
    let (spike_today, spike_3d, spike_10d) = (
        get("pulse-spike-today"),
        get("pulse-spike-3d"),
        get("pulse-spike-10d"),
    );
    let ok = spike_today.pulse > spike_3d.pulse && spike_3d.pulse > spike_10d.pulse;
    println!(
        "{} pulse decay: today({}) > 3d({}) > 10d({})",
        mark(ok),
        spike_today.pulse,
        spike_3d.pulse,
        spike_10d.pulse
    );

    // 5. Surge pops. No exact threshold in the design — "large" is judged here as >= 20 byte
    // steps (byte steps per doubling of pulse_raw = PULSE_QUANTISE_K), printed either way.
    let (park_surge, park_steady) = (get("pulse-park-surge"), get("pulse-park-steady"));
    let surge_gap = park_surge.pulse as i16 - park_steady.pulse as i16;
    const LARGE_GAP: i16 = 20;
    println!(
        "{} surge pops: park-surge({}) - park-steady({}) = {surge_gap} (large >= {LARGE_GAP})",
        mark(surge_gap >= LARGE_GAP),
        park_surge.pulse,
        park_steady.pulse
    );

    // 6. Busy is neutral.
    let busy = get("pulse-always-busy");
    let ok = (0.8..=1.2).contains(&busy.surge);
    println!(
        "{} busy is neutral: surge(always-busy) = {:.3} in [0.8, 1.2]",
        mark(ok),
        busy.surge
    );

    // 7. Guards.
    let (young, sparse) = (get("pulse-young-guard"), get("pulse-sparse-guard"));
    println!(
        "{} young-cell guard: surge(young-guard) = {:.3} == 1.0",
        mark(young.surge == 1.0),
        young.surge
    );
    println!(
        "{} sparse-cell guard: surge(sparse-guard) = {:.3} == 1.0",
        mark(sparse.surge == 1.0),
        sparse.surge
    );

    // 8. Dormant is dark.
    let dormant = get("pulse-dormant");
    println!(
        "{} dormant is dark: pulse(dormant) = {} == 0",
        mark(dormant.pulse == 0),
        dormant.pulse
    );
}

/// Percentile helper shared with `calibrate` — nearest-rank on a pre-sorted slice.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx]
}

/// A 16-bucket histogram of byte values (0..255 in steps of 16), printed as `[lo, hi]: count`.
pub fn print_byte_histogram(label: &str, bytes: &[u8]) {
    let mut buckets = [0usize; 16];
    for &b in bytes {
        buckets[(b as usize) / 16] += 1;
    }
    println!("  {label} histogram (bucket width 16):");
    for (i, count) in buckets.iter().enumerate() {
        let lo = i * 16;
        let hi = lo + 15;
        println!("    [{lo:>3}, {hi:>3}]: {count}");
    }
}

/// Prints p10/p50/p90/p99/max for a named metric from an already-sorted slice.
pub fn print_percentiles(label: &str, sorted: &[f64]) {
    let max = sorted.last().copied().unwrap_or(0.0);
    println!(
        "  {label}: p10={:.2} p50={:.2} p90={:.2} p99={:.2} max={:.2}",
        percentile(sorted, 0.10),
        percentile(sorted, 0.50),
        percentile(sorted, 0.90),
        percentile(sorted, 0.99),
        max
    );
}

/// One row of the calibrate pass's top-10 patina cells table.
pub struct TopPatinaCell<'a> {
    pub cell: &'a str,
    pub total: i64,
    pub authors: i64,
    pub months: i64,
    pub patina_raw: f64,
    pub patina: u8,
}

pub fn print_top_patina_cells(rows: &[TopPatinaCell]) {
    println!("\n  top-10 patina cells:");
    println!(
        "  {:<18} {:>8} {:>8} {:>7} {:>12} {:>6}",
        "cell", "total", "authors", "months", "patina_raw", "PATINA"
    );
    for r in rows {
        println!(
            "  {:<18} {:>8} {:>8} {:>7} {:>12.2} {:>6}",
            r.cell, r.total, r.authors, r.months, r.patina_raw, r.patina
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_of_single_value() {
        assert_eq!(percentile(&[42.0], 0.5), 42.0);
    }

    #[test]
    fn percentile_p50_of_sorted_range() {
        let sorted: Vec<f64> = (0..=100).map(|n| n as f64).collect();
        assert_eq!(percentile(&sorted, 0.50), 50.0);
    }
}
