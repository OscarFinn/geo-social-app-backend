//! `spreadgen` — spatial-spread generator for exercising the frontend's map clustering engine.
//!
//! Lays down a **matrix** of independent tiles in an otherwise-empty region:
//!   - **columns** are the spread styles — uniform, gaussian, ring, clumps, scatter, line;
//!   - **rows** are increasing post counts (the density ladder in `POST_LEVELS`).
//!
//! Each cell fills a small disc with its column's style at its row's post count, so you can point a
//! simulator at a cell's centre and watch how the clustering engine renders that one shape at that
//! one density. Tiles are spaced past the map's far-scan radius, so no cell's points ever bleed into
//! another cell's view — each is inspectable in isolation.
//!
//! Runs are additive and never truncate: each run drops a fresh block south of where you point it,
//! so the London loadgen dataset (and earlier debug blocks) stay put. On finish it prints the next
//! suggested `--origin` so re-running lays down a clean, non-overlapping block. `--dry-run` prints
//! the matrix and totals without touching the database; `--clear` deletes all spreadgen data (its
//! `spread_` user namespace and their posts) and exits, leaving loadgen and real data untouched.
//!
//! Points only — every post is public + published; no votes, comments, or friendships. All generated
//! users share `password123`.
//!
//! Run with: `cargo run --bin spreadgen -- --origin "20.0,10.0"`

use chrono::{DateTime, Utc};
use rand::prelude::*;
use rand_distr::Normal;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use std::f64::consts::TAU;
use std::fmt::Write as FmtWrite;
use std::time::Instant;

use backend::map::db::MAP_FAR_RADIUS_M;
use backend::posts::db::READABLE_RADIUS_M;

#[path = "shared/mod.rs"]
mod seed_common;
use seed_common::{
    col_opt_str, col_str, col_ts, copy_posts_via_stage, copy_table, end_row, hash_seed_password,
};

// ── Geodesy ────────────────────────────────────────────────────────────────────
/// Metres per degree latitude (WGS84 mean). Longitude scales this by cos(latitude).
const M_PER_DEG_LAT: f64 = 111_320.0;

/// Convert a local east/north offset (metres) from a centre into an absolute lat/lng. Good enough
/// for the small, low-latitude debug tiles this tool places — no great-circle correction.
fn offset_to_lat_lng(center_lat: f64, center_lng: f64, east_m: f64, north_m: f64) -> (f64, f64) {
    let dlat = north_m / M_PER_DEG_LAT;
    let dlng = east_m / (M_PER_DEG_LAT * center_lat.to_radians().cos());
    (center_lat + dlat, center_lng + dlng)
}

// ── Spread styles (the columns of the matrix) ────────────────────────────────────
/// The spatial shape a tile's points take within its area radius — one distinct thing to throw at
/// the clustering engine per variant.
///
/// `Scatter` shares `Uniform`'s disc sampler and is a separate style only so the matrix can hold a
/// deliberately sparse field (few points over the whole disc) apart from a filled one; the shape
/// maths is identical.
#[derive(Clone, Copy)]
enum Spread {
    /// Even fill of the disc — equal area density everywhere.
    Uniform,
    /// Concentrated at the centre, thinning outward (Gaussian, σ = radius/3).
    Gaussian,
    /// An annulus with an empty middle — points between 0.6·radius and the edge.
    Ring,
    /// Several tight sub-clusters scattered inside the disc (multi-modal).
    Clumps,
    /// Sparse uniform — same disc sampler as `Uniform`, sized thin by a low point count.
    Scatter,
    /// Strung along a straight chord through the centre, with slight perpendicular jitter.
    Line,
}

impl Spread {
    fn name(self) -> &'static str {
        match self {
            Spread::Uniform => "uniform",
            Spread::Gaussian => "gaussian",
            Spread::Ring => "ring",
            Spread::Clumps => "clumps",
            Spread::Scatter => "scatter",
            Spread::Line => "line",
        }
    }

    /// Number of sub-clusters a `Clumps` tile splits into.
    const CLUMP_COUNT: usize = 4;
    /// Bearing of a `Line` tile's chord, degrees clockwise from north.
    const LINE_BEARING_DEG: f64 = 45.0;

    /// Draw `n` points for this style, as absolute `(lat, lng)`, filling a disc of `radius_m` around
    /// the tile centre. Style state that must be shared across a tile's points (e.g. clump centres)
    /// is drawn once, up front.
    fn sample<R: Rng>(
        self,
        rng: &mut R,
        center_lat: f64,
        center_lng: f64,
        radius_m: f64,
        n: usize,
    ) -> Vec<(f64, f64)> {
        // Each arm produces local (east, north) offsets in metres; the tail converts to lat/lng.
        let mut local: Vec<(f64, f64)> = Vec::with_capacity(n);

        match self {
            Spread::Uniform | Spread::Scatter => {
                for _ in 0..n {
                    local.push(uniform_disc(rng, radius_m));
                }
            }
            Spread::Gaussian => {
                // σ = radius/3 keeps ~99.7% of points inside the area.
                let normal = Normal::new(0.0, radius_m / 3.0).unwrap();
                for _ in 0..n {
                    local.push((normal.sample(rng), normal.sample(rng)));
                }
            }
            Spread::Ring => {
                let r_in = 0.6 * radius_m;
                for _ in 0..n {
                    // Equal-area radius within the [r_in, radius] band.
                    let u = rng.r#gen::<f64>();
                    let r = (u * (radius_m * radius_m - r_in * r_in) + r_in * r_in).sqrt();
                    let theta = rng.r#gen::<f64>() * TAU;
                    local.push((r * theta.cos(), r * theta.sin()));
                }
            }
            Spread::Clumps => {
                // Sub-cluster centres are drawn once, then each point picks one and jitters around it.
                let centres: Vec<(f64, f64)> = (0..Self::CLUMP_COUNT)
                    .map(|_| uniform_disc(rng, 0.6 * radius_m))
                    .collect();
                let jitter = Normal::new(0.0, radius_m * 0.10).unwrap();
                for _ in 0..n {
                    let (cx, cy) = centres[rng.gen_range(0..centres.len())];
                    local.push((cx + jitter.sample(rng), cy + jitter.sample(rng)));
                }
            }
            Spread::Line => {
                let bearing = Self::LINE_BEARING_DEG.to_radians();
                let jitter = Normal::new(0.0, radius_m * 0.03).unwrap();
                for _ in 0..n {
                    let along = (rng.r#gen::<f64>() * 2.0 - 1.0) * radius_m;
                    let perp = jitter.sample(rng);
                    // Rotate (along = bearing direction, perp = 90° off it) into east/north.
                    let east = along * bearing.sin() + perp * bearing.cos();
                    let north = along * bearing.cos() - perp * bearing.sin();
                    local.push((east, north));
                }
            }
        }

        local
            .into_iter()
            .map(|(east, north)| offset_to_lat_lng(center_lat, center_lng, east, north))
            .collect()
    }
}

/// One point uniformly distributed over a disc of `radius_m`, as a local `(east, north)` offset in
/// metres. `r = radius·√u` gives equal area density (not centre-heavy).
fn uniform_disc<R: Rng>(rng: &mut R, radius_m: f64) -> (f64, f64) {
    let r = radius_m * rng.r#gen::<f64>().sqrt();
    let theta = rng.r#gen::<f64>() * TAU;
    (r * theta.cos(), r * theta.sin())
}

// ── The matrix axes ──────────────────────────────────────────────────────────────
/// The columns: every spread style, left to right. Edit to add or drop a style column.
const STYLES: &[Spread] = &[
    Spread::Uniform,
    Spread::Gaussian,
    Spread::Ring,
    Spread::Clumps,
    Spread::Scatter,
    Spread::Line,
];

/// The rows: post count per cell, increasing top to bottom (the density ladder). Edit to change how
/// many density steps the sweep has, or how far apart they sit.
const POST_LEVELS: &[usize] = &[50, 100, 200, 400, 800, 1600];

/// Posts per user in a cell — a cell's user pool scales with its post count (min one user), so
/// authorship density stays roughly constant as the spatial density climbs down the rows.
const POSTS_PER_USER: usize = 10;

// ── Config ───────────────────────────────────────────────────────────────────────
/// Empty low-latitude region to drop the grid in by default — deliberately clear of loadgen's
/// "Sahara" anchor at (23, 13) and everything in London.
const DEFAULT_ORIGIN_LAT: f64 = 20.0;
const DEFAULT_ORIGIN_LNG: f64 = 10.0;
const DEFAULT_SEED: u64 = 42;
/// One clear kilometre past the map's far-scan radius, so a scan centred on any cell can never reach
/// another cell's points — every cell is viewable in isolation.
const DEFAULT_SPACING_M: f64 = MAP_FAR_RADIUS_M + 1_000.0;
/// A little inside the readable radius, so a cell's whole spread lands in the near disc when the
/// simulator is centred on it.
const DEFAULT_AREA_RADIUS_M: f64 = READABLE_RADIUS_M - 100.0;

struct Config {
    origin_lat: f64,
    origin_lng: f64,
    spacing_m: f64,
    radius_m: f64,
    seed: u64,
    dry_run: bool,
    /// Delete all spreadgen data (the `spread_` user namespace and its posts) and exit, generating
    /// nothing.
    clear: bool,
}

impl Config {
    fn from_args() -> Self {
        let mut cfg = Config {
            origin_lat: DEFAULT_ORIGIN_LAT,
            origin_lng: DEFAULT_ORIGIN_LNG,
            spacing_m: DEFAULT_SPACING_M,
            radius_m: DEFAULT_AREA_RADIUS_M,
            seed: DEFAULT_SEED,
            dry_run: false,
            clear: false,
        };

        let args: Vec<String> = std::env::args().collect();
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--origin" => {
                    i += 1;
                    let (lat, lng) = args[i]
                        .split_once(',')
                        .expect("--origin must be \"lat,lng\"");
                    cfg.origin_lat = lat.trim().parse().expect("--origin: invalid lat");
                    cfg.origin_lng = lng.trim().parse().expect("--origin: invalid lng");
                }
                "--spacing" => {
                    i += 1;
                    cfg.spacing_m = args[i].parse().expect("--spacing must be metres");
                }
                "--radius" => {
                    i += 1;
                    cfg.radius_m = args[i].parse().expect("--radius must be metres");
                }
                "--seed" => {
                    i += 1;
                    cfg.seed = args[i].parse().expect("--seed must be a u64");
                }
                "--dry-run" => cfg.dry_run = true,
                "--clear" => cfg.clear = true,
                other => eprintln!("unknown arg: {other}"),
            }
            i += 1;
        }

        cfg
    }
}

// ── Row types ────────────────────────────────────────────────────────────────────
struct User {
    id: Uuid,
    username: String,
    email: String,
    created_at: DateTime<Utc>,
}

struct Post {
    id: Uuid,
    user_id: Uuid,
    body: String,
    lat: f64,
    lng: f64,
    h3_r9: String,
    pinned_at: DateTime<Utc>,
}

// ── COPY serialisers ─────────────────────────────────────────────────────────────
fn user_copy_row(buf: &mut String, u: &User, password_hash: &str) {
    col_str(buf, &u.id.to_string());
    col_str(buf, &u.username);
    col_str(buf, &u.email);
    col_str(buf, password_hash);
    col_opt_str(buf, None); // display_name
    col_opt_str(buf, None); // bio
    col_opt_str(buf, None); // avatar_key
    col_ts(buf, u.created_at);
    end_row(buf);
}

fn post_stage_copy_row(buf: &mut String, p: &Post) {
    col_str(buf, &p.id.to_string());
    col_str(buf, &p.user_id.to_string());
    col_str(buf, &p.body);
    write!(buf, "{}\t{}\t", p.lat, p.lng).unwrap();
    col_str(buf, &p.h3_r9);
    col_opt_str(buf, None); // image_key
    col_str(buf, "text_only"); // post_type
    col_str(buf, "public"); // visibility
    col_ts(buf, p.pinned_at); // pinned_at
    col_ts(buf, p.pinned_at); // published_at
    col_ts(buf, p.pinned_at); // engagement_at
    end_row(buf);
}

// ── Generation ───────────────────────────────────────────────────────────────────
/// Fills one cell: a user pool sized from its post count, then `posts` points in the column's style
/// around `center` (lat, lng). Returns the cell's users and posts for the caller to accumulate.
fn generate_cell(
    rng: &mut StdRng,
    now: DateTime<Utc>,
    style: Spread,
    posts: usize,
    center: (f64, f64),
    radius_m: f64,
) -> (Vec<User>, Vec<Post>) {
    let (center_lat, center_lng) = center;
    let n_users = (posts / POSTS_PER_USER).max(1);
    let users: Vec<User> = (0..n_users)
        .map(|_| {
            let id = Uuid::now_v7();
            // Full UUID, not a prefix: a v7's leading hex is a millisecond timestamp, so users
            // minted in the same millisecond would collide on a short slice.
            let username = format!("spread_{}", id.simple());
            User {
                email: format!("{username}@debug.local"),
                username,
                id,
                created_at: now,
            }
        })
        .collect();

    let body = format!("{}@{}", style.name(), posts);
    let cell_posts: Vec<Post> = style
        .sample(rng, center_lat, center_lng, radius_m, posts)
        .into_iter()
        .map(|(lat, lng)| {
            let owner = users[rng.gen_range(0..users.len())].id;
            let h3_r9 = backend::geo::h3_cells(lat, lng).expect("valid coordinates");
            Post {
                id: Uuid::now_v7(),
                user_id: owner,
                body: body.clone(),
                lat,
                lng,
                h3_r9,
                pinned_at: now,
            }
        })
        .collect();

    (users, cell_posts)
}

// ── Readout ──────────────────────────────────────────────────────────────────────
/// Print the matrix as a table: one row per density level, one column per style, each cell showing
/// its centre `lat,lng` for pasting into the simulator.
fn print_matrix(centres: &[Vec<(f64, f64)>]) {
    const LABEL_W: usize = 14;
    const CELL_W: usize = 22;
    print!("{:<LABEL_W$}", "posts \\ style");
    for style in STYLES {
        print!("{:<CELL_W$}", style.name());
    }
    println!();

    for (&posts, row) in POST_LEVELS.iter().zip(centres) {
        print!("{:<LABEL_W$}", posts);
        for &(lat, lng) in row {
            print!("{:<CELL_W$}", format!("{lat:.6},{lng:.6}"));
        }
        println!();
    }
}

// ── Clear ────────────────────────────────────────────────────────────────────────
/// Delete every spreadgen-created row — the `spread_` user namespace and the posts those users own
/// — leaving loadgen and real data untouched. Posts go first, since they reference `users`.
async fn clear_spread(url: &str) -> anyhow::Result<()> {
    let pool = PgPoolOptions::new().max_connections(1).connect(url).await?;
    let posts = sqlx::query(
        "DELETE FROM posts p USING users u \
         WHERE p.user_id = u.id AND u.username LIKE 'spread\\_%'",
    )
    .execute(&pool)
    .await?
    .rows_affected();
    let users = sqlx::query("DELETE FROM users WHERE username LIKE 'spread\\_%'")
        .execute(&pool)
        .await?
        .rows_affected();
    println!("Cleared spreadgen data: {posts} posts, {users} users");
    Ok(())
}

// ── Main ─────────────────────────────────────────────────────────────────────────
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    let cfg = Config::from_args();

    if cfg.clear {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
        return clear_spread(&url).await;
    }

    let cols = STYLES.len();
    let rows = POST_LEVELS.len();
    println!(
        "spreadgen: {rows} density rows × {cols} style columns / origin ({:.5}, {:.5}) / spacing {:.0}m / radius {:.0}m / seed {}{}",
        cfg.origin_lat,
        cfg.origin_lng,
        cfg.spacing_m,
        cfg.radius_m,
        cfg.seed,
        if cfg.dry_run { " / DRY RUN" } else { "" },
    );

    // ── Generate in memory ────────────────────────────────────────────────────
    let now = Utc::now();
    let mut rng = StdRng::seed_from_u64(cfg.seed);
    let mut users: Vec<User> = Vec::new();
    let mut posts: Vec<Post> = Vec::new();
    let mut centres: Vec<Vec<(f64, f64)>> = vec![vec![(0.0, 0.0); cols]; rows];

    for (r, &n_posts) in POST_LEVELS.iter().enumerate() {
        for (c, &style) in STYLES.iter().enumerate() {
            // Columns march east (one per style), rows march south (increasing posts).
            let center = offset_to_lat_lng(
                cfg.origin_lat,
                cfg.origin_lng,
                c as f64 * cfg.spacing_m,
                -(r as f64) * cfg.spacing_m,
            );
            centres[r][c] = center;
            let (cell_users, cell_posts) =
                generate_cell(&mut rng, now, style, n_posts, center, cfg.radius_m);
            users.extend(cell_users);
            posts.extend(cell_posts);
        }
    }

    println!(
        "Generated {} users / {} posts across {} cells",
        users.len(),
        posts.len(),
        rows * cols,
    );

    // ── Insert (skipped on --dry-run) ─────────────────────────────────────────
    if cfg.dry_run {
        println!("(dry run — nothing written)");
    } else {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await?;
        let mut conn = pool.acquire().await?;
        let password_hash = hash_seed_password(cfg.seed);

        let t = Instant::now();
        copy_table(
            &mut conn,
            "COPY users (id, username, email, password_hash, display_name, bio, avatar_key, created_at) FROM STDIN WITH (FORMAT text)",
            &users,
            |buf, u| user_copy_row(buf, u, &password_hash),
        )
        .await?;
        copy_posts_via_stage(&mut conn, &posts, post_stage_copy_row).await?;
        sqlx::query("ANALYZE users, posts")
            .execute(&mut *conn)
            .await?;
        println!("Inserted in {:.1}s", t.elapsed().as_secs_f32());
    }

    // ── Matrix readout ────────────────────────────────────────────────────────
    println!();
    print_matrix(&centres);

    // Next origin: south of this whole block, one spacing clear of the last row.
    let (next_lat, _) = offset_to_lat_lng(
        cfg.origin_lat,
        cfg.origin_lng,
        0.0,
        -((rows + 1) as f64) * cfg.spacing_m,
    );
    println!(
        "\nNext block: --origin \"{next_lat:.6},{:.6}\"",
        cfg.origin_lng
    );
    println!("All users: password123");

    Ok(())
}
