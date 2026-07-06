//! The named scenario set: distribution shapes and intensity ladders for patina, claim anchors
//! (spam vs landmark), a voting family, and a pulse family covering decay/surge/guard behaviour.
//! Every scenario gets its own r9 cell so its posts can be queried in isolation.

use chrono::{Duration, Utc};
use uuid::Uuid;

use super::model::{Scenario, SeedPost, SeedUser};
use super::timing::{
    fixed_ago, largest_remainder_even, round_robin_months, uniform_spread, uniform_spread_range,
    zipf_shares,
};

// Remote mid-Pacific placement — nowhere near loadgen's London anchors, so this bench's cells
// never collide with dev/loadgen data in a shared database. Cells are stepped by latitude only;
// 0.05° (~5.5 km) comfortably clears the "≥ 2 km apart" requirement for r9 cells (~0.1 km²).
const BASE_LAT: f64 = -10.0;
const BASE_LNG: f64 = -140.0;
const CELL_STEP_DEG: f64 = 0.05;

/// The r9 cell id and centroid for scenario index `idx` — every post in that scenario is placed
/// dead-centre of this cell (`geo::cell_center`), the same way `loadgen` derives its corridor cells.
fn scenario_cell(idx: usize) -> (String, f64, f64) {
    let lat = BASE_LAT - idx as f64 * CELL_STEP_DEG;
    let cell = backend::posts::geo::h3_cells(lat, BASE_LNG).expect("valid seed coordinates");
    let (clat, clng) = backend::posts::geo::cell_center(&cell).expect("valid seed cell");
    (cell, clat, clng)
}

/// Reads and post-increments a counter — used for both the user-namespace and cell-index threads
/// so each scenario call site reads as "the next one" rather than juggling raw indices.
fn next_idx(counter: &mut usize) -> usize {
    let idx = *counter;
    *counter += 1;
    idx
}

fn make_users(next_n: &mut usize, count: usize) -> Vec<SeedUser> {
    (0..count)
        .map(|_| {
            let n = *next_n;
            *next_n += 1;
            SeedUser {
                id: Uuid::now_v7(),
                username: format!("bench_sig_user_{n}"),
                email: format!("bench_sig_user_{n}@example.com"),
            }
        })
        .collect()
}

/// Builds a patina-family scenario: `author_post_counts[k]` posts for author `k`, timestamps
/// round-robinned across `tenure_months` calendar months, `total_upvotes` spread evenly across
/// every post in the cell (0 for the distribution/ladder/claim families).
fn family_scenario(
    name: &'static str,
    cell_idx: usize,
    author_post_counts: Vec<i64>,
    tenure_months: i64,
    total_upvotes: i64,
    next_n: &mut usize,
) -> Scenario {
    let (cell, lat, lng) = scenario_cell(cell_idx);
    let users = make_users(next_n, author_post_counts.len());
    let now = Utc::now();
    let total: i64 = author_post_counts.iter().sum();
    let timestamps = round_robin_months(now, total as usize, tenure_months);
    let vote_shares = largest_remainder_even(total_upvotes, total as usize);

    let mut posts = Vec::with_capacity(total as usize);
    let mut i = 0usize;
    for (author_idx, &count) in author_post_counts.iter().enumerate() {
        for _ in 0..count {
            posts.push(SeedPost {
                id: Uuid::now_v7(),
                user_id: users[author_idx].id,
                lat,
                lng,
                h3_r9: cell.clone(),
                upvotes: vote_shares[i],
                published_at: timestamps[i],
            });
            i += 1;
        }
    }
    Scenario {
        name,
        cell,
        users,
        posts,
    }
}

/// Builds a pulse-family scenario: one post per author (breadth tracks volume), each post at its
/// entry in `timestamps`.
fn pulse_scenario(
    name: &'static str,
    cell_idx: usize,
    timestamps: Vec<chrono::DateTime<Utc>>,
    next_n: &mut usize,
) -> Scenario {
    let (cell, lat, lng) = scenario_cell(cell_idx);
    let users = make_users(next_n, timestamps.len());
    let posts = timestamps
        .into_iter()
        .enumerate()
        .map(|(i, published_at)| SeedPost {
            id: Uuid::now_v7(),
            user_id: users[i].id,
            lat,
            lng,
            h3_r9: cell.clone(),
            upvotes: 0,
            published_at,
        })
        .collect();
    Scenario {
        name,
        cell,
        users,
        posts,
    }
}

/// The full scenario set, in the order the spec lists them. `next_n` (the user-namespace counter)
/// and each scenario's cell index thread through so every scenario gets disjoint users and a
/// distinct cell.
// Pushes, not one `vec![…]`: every element threads `&mut next_n` / `&mut cell_idx`, which a
// single vec! expression cannot borrow mutably more than once.
#[allow(clippy::vec_init_then_push)]
pub fn all_scenarios() -> Vec<Scenario> {
    let mut next_n = 0usize;
    let mut cell_idx = 0usize;
    let now = Utc::now();
    let mut scenarios = Vec::new();

    // ── Patina: distribution family (10,000 posts, 6 months tenure, 0 upvotes) ──────────────────
    scenarios.push(family_scenario(
        "dist-monoculture",
        next_idx(&mut cell_idx),
        vec![10_000],
        6,
        0,
        &mut next_n,
    ));
    scenarios.push(family_scenario(
        "dist-oligarchy",
        next_idx(&mut cell_idx),
        vec![1_000; 10],
        6,
        0,
        &mut next_n,
    ));
    scenarios.push(family_scenario(
        "dist-broad",
        next_idx(&mut cell_idx),
        vec![10; 1_000],
        6,
        0,
        &mut next_n,
    ));
    scenarios.push(family_scenario(
        "dist-flat",
        next_idx(&mut cell_idx),
        vec![1; 10_000],
        6,
        0,
        &mut next_n,
    ));
    scenarios.push(family_scenario(
        "dist-zipf",
        next_idx(&mut cell_idx),
        zipf_shares(10_000, 1_000),
        6,
        0,
        &mut next_n,
    ));

    // ── Patina: intensity ladders (authors = total/10, uniform over tenure, 0 upvotes) ──────────
    let ladder_totals = [100i64, 1_000, 10_000, 100_000];
    let ladder_fixed_names = [
        "ladder-fixed-100",
        "ladder-fixed-1k",
        "ladder-fixed-10k",
        "ladder-fixed-100k",
    ];
    for (name, &total) in ladder_fixed_names.iter().zip(ladder_totals.iter()) {
        let authors = (total / 10) as usize;
        scenarios.push(family_scenario(
            name,
            next_idx(&mut cell_idx),
            vec![10; authors],
            12,
            0,
            &mut next_n,
        ));
    }
    let ladder_grow_names = [
        "ladder-grow-100",
        "ladder-grow-1k",
        "ladder-grow-10k",
        "ladder-grow-100k",
    ];
    let ladder_grow_months = [1i64, 3, 12, 24];
    for ((name, &total), &months) in ladder_grow_names
        .iter()
        .zip(ladder_totals.iter())
        .zip(ladder_grow_months.iter())
    {
        let authors = (total / 10) as usize;
        scenarios.push(family_scenario(
            name,
            next_idx(&mut cell_idx),
            vec![10; authors],
            months,
            0,
            &mut next_n,
        ));
    }

    // ── Patina: voting (upvotes spread evenly across the cell's posts) ─────────────────────────
    let vote_names = ["vote-0", "vote-1k", "vote-10k", "vote-100k"];
    let vote_totals = [0i64, 1_000, 10_000, 100_000];
    for (name, &upvotes) in vote_names.iter().zip(vote_totals.iter()) {
        scenarios.push(family_scenario(
            name,
            next_idx(&mut cell_idx),
            vec![4; 50],
            6,
            upvotes,
            &mut next_n,
        ));
    }
    let vote_small_names = ["vote-small-0", "vote-small-10k"];
    let vote_small_totals = [0i64, 10_000];
    for (name, &upvotes) in vote_small_names.iter().zip(vote_small_totals.iter()) {
        scenarios.push(family_scenario(
            name,
            next_idx(&mut cell_idx),
            vec![2; 5],
            6,
            upvotes,
            &mut next_n,
        ));
    }

    // ── Patina: claim anchors ────────────────────────────────────────────────────────────────────
    scenarios.push(family_scenario(
        "patina-spam",
        next_idx(&mut cell_idx),
        vec![2_500; 2],
        1,
        0,
        &mut next_n,
    ));
    scenarios.push(family_scenario(
        "patina-landmark",
        next_idx(&mut cell_idx),
        vec![1; 400],
        24,
        0,
        &mut next_n,
    ));

    // ── Pulse family (1 post per author; 0 upvotes) ─────────────────────────────────────────────
    let steady_26w = || uniform_spread(now, 260, Duration::weeks(26));

    let mut spike_today = steady_26w();
    spike_today.extend(fixed_ago(now, 100, Duration::hours(12)));
    scenarios.push(pulse_scenario(
        "pulse-spike-today",
        next_idx(&mut cell_idx),
        spike_today,
        &mut next_n,
    ));

    let mut spike_3d = steady_26w();
    spike_3d.extend(fixed_ago(now, 100, Duration::hours(72)));
    scenarios.push(pulse_scenario(
        "pulse-spike-3d",
        next_idx(&mut cell_idx),
        spike_3d,
        &mut next_n,
    ));

    let mut spike_10d = steady_26w();
    spike_10d.extend(fixed_ago(now, 100, Duration::hours(240)));
    scenarios.push(pulse_scenario(
        "pulse-spike-10d",
        next_idx(&mut cell_idx),
        spike_10d,
        &mut next_n,
    ));

    scenarios.push(pulse_scenario(
        "pulse-steady",
        next_idx(&mut cell_idx),
        steady_26w(),
        &mut next_n,
    ));

    scenarios.push(pulse_scenario(
        "pulse-dormant",
        next_idx(&mut cell_idx),
        uniform_spread_range(now, 260, Duration::weeks(4), Duration::weeks(26)),
        &mut next_n,
    ));

    scenarios.push(pulse_scenario(
        "pulse-always-busy",
        next_idx(&mut cell_idx),
        uniform_spread(now, 10_400, Duration::weeks(52)),
        &mut next_n,
    ));

    let park_steady = || uniform_spread(now, 52, Duration::weeks(26));
    scenarios.push(pulse_scenario(
        "pulse-park-steady",
        next_idx(&mut cell_idx),
        park_steady(),
        &mut next_n,
    ));

    let mut park_surge = park_steady();
    park_surge.extend(uniform_spread(now, 20, Duration::days(6)));
    scenarios.push(pulse_scenario(
        "pulse-park-surge",
        next_idx(&mut cell_idx),
        park_surge,
        &mut next_n,
    ));

    scenarios.push(pulse_scenario(
        "pulse-young-guard",
        next_idx(&mut cell_idx),
        uniform_spread(now, 20, Duration::days(2)),
        &mut next_n,
    ));

    scenarios.push(pulse_scenario(
        "pulse-sparse-guard",
        next_idx(&mut cell_idx),
        uniform_spread(now, 4, Duration::weeks(10)),
        &mut next_n,
    ));

    scenarios
}
