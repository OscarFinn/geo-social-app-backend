//! Purpose-built seeder for the `/map` banding benchmark (`benchmarks/map-banding-sweep.sh`).
//!
//! Lays down a *uniform-density* field of public, published posts around a fixed bench centre so a
//! band's point count is a clean function of its radius (area ∝ r²), with none of loadgen's Gaussian
//! anchor fall-off. Two independent density knobs — `--near-density` (inside `READABLE_RADIUS_M`) and
//! `--far-density` (the 500→5000 m far-grid ring) — let the sweep drive near point count up while
//! holding the far grid a constant floor, so the near-scaling signal isn't confounded by far cost.
//!
//! Always truncates first: it owns the bench database and every sweep level needs a clean field.
//! Point it at the disposable bench DB via `.env.bench` — never dev.
//!
//! Run with: `cargo run --release --bin bench_map_seed -- --near-density 2000 --far-density 200`

use std::f64::consts::PI;
use std::io::Write;
use std::time::Instant;

use argon2::{Argon2, PasswordHasher};
use chrono::{DateTime, Duration, Utc};
use rand::prelude::*;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use backend::map::db::MAP_FAR_RADIUS_M;
use backend::posts::db::READABLE_RADIUS_M;

/// Fixed bench centre. Arbitrary — the seeder truncates everything first, so nothing else shares the
/// field — but pinned so every sweep level and the harness agree on where to aim.
const BENCH_LAT: f64 = 51.5000;
const BENCH_LNG: f64 = -0.1200;

/// Metres per degree latitude (WGS84 mean). Longitude scales this by cos(lat).
const M_PER_DEG_LAT: f64 = 111_320.0;

/// Published-at spread: posts are dealt uniformly across this many days back from now, so the far
/// aggregation's time-window filters (24 h / 7 d / per-month) have a realistic, non-degenerate shape.
const PUBLISHED_SPREAD_DAYS: i64 = 90;

struct Config {
    /// Posts per km² inside `READABLE_RADIUS_M` — the axis the sweep drives.
    near_density: f64,
    /// Posts per km² in the `READABLE_RADIUS_M`→`MAP_FAR_RADIUS_M` ring — held constant across the sweep.
    far_density: f64,
    /// Author pool size. Post authorship is spread across it uniformly.
    users: usize,
    seed: u64,
    center_lat: f64,
    center_lng: f64,
}

impl Config {
    fn from_args() -> Self {
        let mut near_density = 2_000.0;
        let mut far_density = 200.0;
        let mut users = 200usize;
        let mut seed = 42u64;
        let mut center_lat = BENCH_LAT;
        let mut center_lng = BENCH_LNG;

        let args: Vec<String> = std::env::args().collect();
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--near-density" => {
                    i += 1;
                    near_density = args[i].parse().expect("--near-density must be a number");
                }
                "--far-density" => {
                    i += 1;
                    far_density = args[i].parse().expect("--far-density must be a number");
                }
                "--users" => {
                    i += 1;
                    users = args[i].parse().expect("--users must be an integer");
                }
                "--seed" => {
                    i += 1;
                    seed = args[i].parse().expect("--seed must be a u64");
                }
                "--center-lat" => {
                    i += 1;
                    center_lat = args[i].parse().expect("--center-lat must be a number");
                }
                "--center-lng" => {
                    i += 1;
                    center_lng = args[i].parse().expect("--center-lng must be a number");
                }
                other => eprintln!("unknown arg: {other}"),
            }
            i += 1;
        }

        Config {
            near_density,
            far_density,
            users,
            seed,
            center_lat,
            center_lng,
        }
    }
}

struct Post {
    id: Uuid,
    user_id: Uuid,
    lat: f64,
    lng: f64,
    h3_r9: String,
    published_at: DateTime<Utc>,
}

/// Offsets a centre by `(dx, dy)` metres (east, north) into a lat/lng, using the local longitude
/// scale so the field stays circular rather than egg-shaped at this latitude.
fn dest(center_lat: f64, center_lng: f64, dx_m: f64, dy_m: f64) -> (f64, f64) {
    let lat = center_lat + dy_m / M_PER_DEG_LAT;
    let lng = center_lng + dx_m / (M_PER_DEG_LAT * center_lat.to_radians().cos());
    (lat, lng)
}

/// Draws `count` area-uniform points in the annulus `[r_lo, r_hi]` (metres) around the centre. Radius
/// is sampled as √(u·(r_hi²−r_lo²)+r_lo²) so density is flat per unit area, not bunched at the centre.
// Bench-only seeder helper; the args are all distinct scatter inputs, no struct earns its keep here.
#[allow(clippy::too_many_arguments)]
fn scatter(
    cfg: &Config,
    rng: &mut StdRng,
    users: &[Uuid],
    r_lo: f64,
    r_hi: f64,
    count: usize,
    now: DateTime<Utc>,
    out: &mut Vec<Post>,
) {
    let spread_secs = PUBLISHED_SPREAD_DAYS * 86_400;
    for _ in 0..count {
        let u: f64 = rng.r#gen();
        let r = (u * (r_hi * r_hi - r_lo * r_lo) + r_lo * r_lo).sqrt();
        let theta: f64 = rng.gen_range(0.0..(2.0 * PI));
        let (lat, lng) = dest(
            cfg.center_lat,
            cfg.center_lng,
            r * theta.cos(),
            r * theta.sin(),
        );
        let h3_r9 = backend::geo::h3_cells(lat, lng).expect("valid coordinates");
        let published_at = now - Duration::seconds(rng.gen_range(0..spread_secs));
        out.push(Post {
            id: Uuid::now_v7(),
            user_id: users[rng.gen_range(0..users.len())],
            lat,
            lng,
            h3_r9,
            published_at,
        });
    }
}

/// Serialises one post as a COPY text row for the staging table.
fn post_copy_row(buf: &mut String, p: &Post) {
    use std::fmt::Write;
    let ts = p.published_at.format("%Y-%m-%d %H:%M:%S%.6f+00");
    // body / post_type / visibility are fixed; image_key is null (\N).
    writeln!(
        buf,
        "{}\t{}\tbench map field\t{}\t{}\t{}\t\\N\ttext_only\tpublic\t{ts}\t{ts}\t{ts}",
        p.id, p.user_id, p.lat, p.lng, p.h3_r9,
    )
    .unwrap();
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    let cfg = Config::from_args();
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");

    let near_r = READABLE_RADIUS_M;
    let far_r = MAP_FAR_RADIUS_M;
    let near_area_km2 = PI * (near_r / 1000.0).powi(2);
    let far_area_km2 = PI * ((far_r / 1000.0).powi(2) - (near_r / 1000.0).powi(2));
    let near_count = (cfg.near_density * near_area_km2).round() as usize;
    let far_count = (cfg.far_density * far_area_km2).round() as usize;

    println!(
        "bench_map_seed: centre ({:.4},{:.4}) / near {:.0}/km² → {near_count} posts (≤{near_r:.0} m) / far {:.0}/km² → {far_count} posts ({near_r:.0}–{far_r:.0} m) / {} users / seed {}",
        cfg.center_lat, cfg.center_lng, cfg.near_density, cfg.far_density, cfg.users, cfg.seed,
    );

    let total_start = Instant::now();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await?;
    let mut conn = pool.acquire().await?;

    // One shared Argon2 hash for the whole pool — per-user hashing would take minutes. Salt is derived
    // from the seed so the same seed reproduces the same hash. Login stays user0@example.com/password123.
    print!("Hashing password... ");
    std::io::stdout().flush().ok();
    let mut salt = [0u8; 16];
    StdRng::seed_from_u64(cfg.seed).fill_bytes(&mut salt);
    let password_hash = Argon2::default()
        .hash_password_with_salt(b"password123", &salt)
        .expect("argon2 hash failed")
        .to_string();
    println!("done");

    let mut rng = StdRng::seed_from_u64(cfg.seed);
    let now = Utc::now();

    let user_ids: Vec<Uuid> = (0..cfg.users).map(|_| Uuid::now_v7()).collect();

    print!("Generating {near_count} near + {far_count} far posts... ");
    std::io::stdout().flush().ok();
    let mut posts = Vec::with_capacity(near_count + far_count);
    scatter(
        &cfg, &mut rng, &user_ids, 0.0, near_r, near_count, now, &mut posts,
    );
    scatter(
        &cfg, &mut rng, &user_ids, near_r, far_r, far_count, now, &mut posts,
    );
    println!("done");

    println!("Truncating posts, users, votes, comments...");
    sqlx::query("TRUNCATE votes, comments, posts, users CASCADE")
        .execute(&mut *conn)
        .await?;

    // ── COPY users ────────────────────────────────────────────────────────────
    print!("COPY {} users... ", cfg.users);
    std::io::stdout().flush().ok();
    let mut copy = conn
        .copy_in_raw(
            "COPY users (id, username, email, password_hash, created_at) FROM STDIN WITH (FORMAT text)",
        )
        .await?;
    let mut buf = String::new();
    let created = now.format("%Y-%m-%d %H:%M:%S%.6f+00");
    for (n, id) in user_ids.iter().enumerate() {
        buf.push_str(&format!(
            "{id}\tuser{n}\tuser{n}@example.com\t{password_hash}\t{created}\n"
        ));
    }
    copy.send(buf.as_bytes()).await?;
    copy.finish().await?;
    println!("done");

    // ── COPY posts via staging table ───────────────────────────────────────────
    print!("COPY {} posts (staging)... ", posts.len());
    std::io::stdout().flush().ok();
    let t = Instant::now();
    sqlx::query(
        "CREATE TEMP TABLE posts_stage (
            id uuid, user_id uuid, body text,
            lat double precision, lng double precision,
            h3_r9 text, image_key text, post_type text, visibility text,
            pinned_at timestamptz, published_at timestamptz, engagement_at timestamptz
        )",
    )
    .execute(&mut *conn)
    .await?;

    let mut copy = conn
        .copy_in_raw(
            "COPY posts_stage (id, user_id, body, lat, lng, h3_r9, image_key, post_type, visibility, pinned_at, published_at, engagement_at) FROM STDIN WITH (FORMAT text)",
        )
        .await?;
    // Flush in chunks so a huge field doesn't buffer the whole COPY in memory at once.
    let mut buf = String::with_capacity(1 << 20);
    for (i, p) in posts.iter().enumerate() {
        post_copy_row(&mut buf, p);
        if (i + 1) % 10_000 == 0 {
            copy.send(buf.as_bytes()).await?;
            buf.clear();
        }
    }
    if !buf.is_empty() {
        copy.send(buf.as_bytes()).await?;
    }
    copy.finish().await?;

    sqlx::query(
        "INSERT INTO posts
             (id, user_id, body, location, h3_r9, image_key, post_type, visibility,
              pinned_at, published_at, engagement_at)
         SELECT id, user_id, body,
                ST_SetSRID(ST_MakePoint(lng, lat), 4326),
                h3_r9, image_key, post_type::post_type, visibility::visibility,
                pinned_at, published_at, engagement_at
         FROM posts_stage",
    )
    .execute(&mut *conn)
    .await?;
    println!("done ({:.1}s)", t.elapsed().as_secs_f32());

    print!("ANALYZE... ");
    std::io::stdout().flush().ok();
    sqlx::query("ANALYZE posts, users")
        .execute(&mut *conn)
        .await?;
    println!("done");

    println!("✓ seeded in {:.1}s", total_start.elapsed().as_secs_f32());
    Ok(())
}
