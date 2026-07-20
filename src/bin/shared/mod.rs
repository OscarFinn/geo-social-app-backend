//! Shared seeding plumbing for the dev/debug data generators (`loadgen`, `spreadgen`).
//!
//! Holds the pieces every generator needs but that carry no domain logic: Postgres `COPY`
//! text-format serialisation, the posts staging-table insert (which turns loose `lat`/`lng`
//! columns into a PostGIS point), and the one shared password hash. Row *shapes* and spatial
//! *distributions* stay in each binary — this module only moves bytes into the database.
//!
//! Each binary uses a subset of these helpers, so unused-item warnings are expected and silenced.
#![allow(dead_code)]

use argon2::{Argon2, PasswordHasher};
use chrono::{DateTime, Utc};
use rand::prelude::*;
use std::fmt::Write as FmtWrite;

// ── COPY text-format column writers ───────────────────────────────────────────
// Postgres text `COPY` is tab-separated with `\N` for NULL. Each writer appends one column plus
// its trailing tab; `end_row` swaps the final tab for a newline to terminate the row.

/// Append one text column, escaping the characters that would otherwise corrupt a `COPY` row.
pub fn col_str(buf: &mut String, val: &str) {
    let escaped = val
        .replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n");
    buf.push_str(&escaped);
    buf.push('\t');
}

/// Append a SQL NULL column.
pub fn col_null(buf: &mut String) {
    buf.push_str("\\N\t");
}

pub fn col_opt_str(buf: &mut String, val: Option<&str>) {
    match val {
        Some(v) => col_str(buf, v),
        None => col_null(buf),
    }
}

pub fn col_ts(buf: &mut String, ts: DateTime<Utc>) {
    write!(buf, "{}\t", ts.format("%Y-%m-%d %H:%M:%S%.6f+00")).unwrap();
}

pub fn col_opt_ts(buf: &mut String, ts: Option<DateTime<Utc>>) {
    match ts {
        Some(t) => col_ts(buf, t),
        None => col_null(buf),
    }
}

/// Terminate a row: replace the trailing tab left by the last column writer with a newline.
pub fn end_row(buf: &mut String) {
    if buf.ends_with('\t') {
        buf.pop();
    }
    buf.push('\n');
}

// ── COPY sender ────────────────────────────────────────────────────────────────
/// Serialises rows into a text buffer, flushing every `CHUNK_ROWS` rows so the whole dataset never
/// has to live in memory as one string.
const CHUNK_ROWS: usize = 10_000;

pub async fn copy_table<T, F>(
    conn: &mut sqlx::PgConnection,
    stmt: &str,
    rows: &[T],
    row_fn: F,
) -> anyhow::Result<()>
where
    F: Fn(&mut String, &T),
{
    let mut copy = conn.copy_in_raw(stmt).await?;

    let mut buf = String::with_capacity(CHUNK_ROWS * 128);
    for (i, row) in rows.iter().enumerate() {
        row_fn(&mut buf, row);
        if (i + 1) % CHUNK_ROWS == 0 {
            copy.send(buf.as_bytes()).await?;
            buf.clear();
        }
    }
    if !buf.is_empty() {
        copy.send(buf.as_bytes()).await?;
    }
    copy.finish().await?;
    Ok(())
}

// ── Posts staging insert ───────────────────────────────────────────────────────
/// COPY posts through a temp staging table, then materialise them into `posts` — the step that
/// turns the loose `lat`/`lng` columns into the `location` PostGIS point. `row_fn` must write the
/// twelve staging columns, in order:
/// `id, user_id, body, lat, lng, h3_r9, image_key, post_type, visibility, pinned_at, published_at,
/// engagement_at`.
pub async fn copy_posts_via_stage<T, F>(
    conn: &mut sqlx::PgConnection,
    rows: &[T],
    row_fn: F,
) -> anyhow::Result<()>
where
    F: Fn(&mut String, &T),
{
    sqlx::query(
        "CREATE TEMP TABLE posts_stage (
            id uuid, user_id uuid, body text,
            lat double precision, lng double precision,
            h3_r9 text,
            image_key text, post_type text, visibility text,
            pinned_at timestamptz, published_at timestamptz, engagement_at timestamptz
        )",
    )
    .execute(&mut *conn)
    .await?;

    copy_table(
        &mut *conn,
        "COPY posts_stage (id, user_id, body, lat, lng, h3_r9, image_key, post_type, visibility, pinned_at, published_at, engagement_at) FROM STDIN WITH (FORMAT text)",
        rows,
        row_fn,
    )
    .await?;

    sqlx::query(
        "INSERT INTO posts
             (id, user_id, body, location,
              h3_r9, image_key, post_type, visibility,
              pinned_at, published_at, engagement_at)
         SELECT id, user_id, body,
                ST_SetSRID(ST_MakePoint(lng, lat), 4326),
                h3_r9, image_key, post_type::post_type, visibility::visibility,
                pinned_at, published_at, engagement_at
         FROM posts_stage",
    )
    .execute(&mut *conn)
    .await?;

    Ok(())
}

// ── Password hash ──────────────────────────────────────────────────────────────
/// One Argon2 hash of `password123`, shared by every generated user — per-user hashing would take
/// minutes. The salt is derived from `seed` via a throwaway RNG, so the hash is reproducible per
/// seed without disturbing the caller's own generation sequence.
pub fn hash_seed_password(seed: u64) -> String {
    let mut salt_bytes = [0u8; 16];
    StdRng::seed_from_u64(seed).fill_bytes(&mut salt_bytes);
    Argon2::default()
        .hash_password_with_salt(b"password123", &salt_bytes)
        .expect("argon2 hash failed")
        .to_string()
}
