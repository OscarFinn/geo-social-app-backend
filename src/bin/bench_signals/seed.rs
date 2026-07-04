//! Bulk-loads a scenario set into the database via the staging-table `COPY` pattern from
//! `src/bin/loadgen.rs`: users go straight into `users`; posts land in a temp staging table first,
//! then a single `INSERT ... SELECT` builds the PostGIS `location` column and casts the enum text
//! columns. `posts` carries only `h3_r9` (migration 0005 dropped r10–r14), so the stage only needs
//! the one resolution.
//!
//! A single fixed dummy password hash is shared by every seeded user — hashing ~50k rows through
//! Argon2 would take minutes for identity data this bench never authenticates as.

use chrono::Utc;
use sqlx::PgPool;

use super::copy::{col_f64, col_i64, col_str, col_ts, copy_table, end_row};
use super::model::{Scenario, SeedPost, SeedUser};

const DUMMY_PASSWORD_HASH: &str = "bench-signals-dummy-hash";

fn users_copy_row(buf: &mut String, u: &SeedUser) {
    col_str(buf, &u.id.to_string());
    col_str(buf, &u.username);
    col_str(buf, &u.email);
    col_str(buf, DUMMY_PASSWORD_HASH);
    end_row(buf);
}

fn posts_stage_copy_row(buf: &mut String, p: &SeedPost) {
    col_str(buf, &p.id.to_string());
    col_str(buf, &p.user_id.to_string());
    col_f64(buf, p.lat);
    col_f64(buf, p.lng);
    col_str(buf, &p.h3_r9);
    col_i64(buf, p.upvotes);
    col_ts(buf, p.published_at);
    end_row(buf);
}

/// Inserts every scenario's users and posts. Users go in one `COPY` across all scenarios; posts go
/// through one shared staging table so the `ST_MakePoint`/enum-cast `INSERT ... SELECT` runs once
/// instead of once per scenario.
pub async fn seed_scenarios(pool: &PgPool, scenarios: &[Scenario]) -> anyhow::Result<()> {
    let mut conn = pool.acquire().await?;

    let users: Vec<&SeedUser> = scenarios.iter().flat_map(|s| s.users.iter()).collect();
    let posts: Vec<&SeedPost> = scenarios.iter().flat_map(|s| s.posts.iter()).collect();

    copy_table(
        &mut conn,
        "COPY users (id, username, email, password_hash) FROM STDIN WITH (FORMAT text)",
        &users,
        |buf, u| users_copy_row(buf, u),
    )
    .await?;

    sqlx::query(
        "CREATE TEMP TABLE bench_signals_posts_stage (
            id uuid, user_id uuid,
            lat double precision, lng double precision,
            h3_r9 text, upvotes bigint,
            published_at timestamptz
        )",
    )
    .execute(&mut *conn)
    .await?;

    copy_table(
        &mut conn,
        "COPY bench_signals_posts_stage (id, user_id, lat, lng, h3_r9, upvotes, published_at) FROM STDIN WITH (FORMAT text)",
        &posts,
        |buf, p| posts_stage_copy_row(buf, p),
    )
    .await?;

    let now = Utc::now();
    sqlx::query(
        "INSERT INTO posts
             (id, user_id, body, location, h3_r9, post_type, visibility, upvotes,
              pinned_at, published_at, engagement_at, access_at)
         SELECT id, user_id, 'bench signal post',
                ST_SetSRID(ST_MakePoint(lng, lat), 4326),
                h3_r9, 'text_only', 'public', upvotes,
                published_at, published_at, published_at, $1
         FROM bench_signals_posts_stage",
    )
    .bind(now)
    .execute(&mut *conn)
    .await?;

    Ok(())
}
