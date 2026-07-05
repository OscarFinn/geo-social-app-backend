//! `COPY`-in helpers for bulk-loading seed rows. Mirrors `src/bin/loadgen.rs`'s text-format COPY
//! pattern (tab-separated, `\N` for null, one flush per chunk) so this bench inserts at the same
//! bulk-load speed instead of one `INSERT` per row.

use chrono::{DateTime, Utc};
use std::fmt::Write as FmtWrite;

pub fn col_str(buf: &mut String, val: &str) {
    // Escape backslash and tab in COPY text format so we never corrupt a row.
    let escaped = val
        .replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n");
    buf.push_str(&escaped);
    buf.push('\t');
}

pub fn col_i64(buf: &mut String, val: i64) {
    write!(buf, "{val}\t").unwrap();
}

pub fn col_f64(buf: &mut String, val: f64) {
    write!(buf, "{val}\t").unwrap();
}

pub fn col_ts(buf: &mut String, ts: DateTime<Utc>) {
    write!(buf, "{}\t", ts.format("%Y-%m-%d %H:%M:%S%.6f+00")).unwrap();
}

pub fn end_row(buf: &mut String) {
    // Replace the trailing tab with a newline to terminate the row.
    if buf.ends_with('\t') {
        buf.pop();
    }
    buf.push('\n');
}

/// Serialises `rows` into COPY text format and streams it to `stmt` in `CHUNK_ROWS`-sized
/// flushes, so a run of hundreds of thousands of rows doesn't buffer the whole payload in memory.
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

    let mut buf = String::with_capacity(CHUNK_ROWS * 96);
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
