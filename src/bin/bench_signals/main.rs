// Run with: cargo run --release --bin bench_signals
//
// Behaviour + calibration bench for the far-cell pulse/patina signals (src/posts/far_signals.rs).
// Two independent passes:
//
//   calibrate — scans the whole `posts` table (no seeding) and dumps the real raw/byte
//               distributions, so PATINA_SLOPE/PATINA_OFFSET/W_UP can be picked from actual data
//               instead of guessed. Must run before scenario seeding pollutes the table.
//   scenarios — seeds ~30 named, deterministic cells (distribution shapes, intensity ladders,
//               voting, claim anchors, pulse decay/surge/guards), reads each back through the same
//               SQL `get_map_far` runs, and prints the design's claims as ✓/✗ against the real
//               numbers.
//
// Default order is calibrate-then-scenarios (order matters — see above). Flags select just one:
//   --calibrate-only
//   --scenarios-only
//
// DB only; never talks to the HTTP server. `.env` is loaded the way loadgen.rs does — a
// shell-set DATABASE_URL wins, which is how benchmarks/with-bench-db.sh points this at a clone.

mod calibrate;
mod copy;
mod model;
mod readback;
mod report;
mod scan;
mod scenarios;
mod seed;
mod timing;

use sqlx::postgres::PgPoolOptions;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Both,
    CalibrateOnly,
    ScenariosOnly,
}

fn parse_mode() -> Mode {
    match std::env::args().nth(1).as_deref() {
        Some("--calibrate-only") => Mode::CalibrateOnly,
        Some("--scenarios-only") => Mode::ScenariosOnly,
        Some(other) => {
            eprintln!("unknown arg: {other} (expected --calibrate-only or --scenarios-only)");
            std::process::exit(1);
        }
        None => Mode::Both,
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await?;

    let mode = parse_mode();

    if mode == Mode::Both || mode == Mode::CalibrateOnly {
        calibrate::run(&pool).await?;
    }

    if mode == Mode::Both || mode == Mode::ScenariosOnly {
        let scenarios = scenarios::all_scenarios();
        let total_posts: usize = scenarios.iter().map(|s| s.posts.len()).sum();
        let total_users: usize = scenarios.iter().map(|s| s.users.len()).sum();
        println!(
            "\n→ seeding {} scenarios ({total_posts} posts / {total_users} users)...",
            scenarios.len()
        );
        seed::seed_scenarios(&pool, &scenarios).await?;
        println!("→ seeded");

        readback::run(&pool, &scenarios).await?;
    }

    Ok(())
}
