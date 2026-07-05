//! The two `get_map_far` aggregation queries (`src/posts/db/reads.rs`), copied verbatim except for
//! an optional cell filter — `None` scans the whole `posts` table (calibrate mode), `Some(cells)`
//! restricts to a scenario's cells (read-back mode). Kept as the single source of truth for both
//! callers so a query drift between them can't hide a bug.

use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::HashMap;
use uuid::Uuid;

use backend::posts::far_signals::AuthorMarks;

/// One cell's raw pulse inputs, before `distinct_authors` (which comes from the author-marks scan)
/// is folded in.
pub struct CellStats {
    pub total: i64,
    pub last_24h: i64,
    pub last_7d: i64,
    pub active_months: i64,
    pub weeks_since_first: f64,
}

/// Per-cell `total`/`last_24h`/`last_7d`/`active_months`/`weeks_since_first` over public, active,
/// published posts — identical predicate and two-level GROUP BY to `get_map_far`'s cell-stats scan
/// (inner `(h3_r9, month)` grain, outer `h3_r9` sum/re-derive).
pub async fn scan_cell_stats(
    pool: &PgPool,
    cells: Option<&[String]>,
) -> anyhow::Result<HashMap<String, CellStats>> {
    let mut qb = QueryBuilder::<Postgres>::new(
        "SELECT h3_r9,
                SUM(cnt)::bigint AS total,
                SUM(c24)::bigint AS last_24h,
                SUM(c7)::bigint AS last_7d,
                COUNT(*) AS active_months,
                (EXTRACT(EPOCH FROM (now() - MIN(first_at))) / 604800.0)::float8 AS weeks_since_first
         FROM (
             SELECT h3_r9,
                    COUNT(*) AS cnt,
                    COUNT(*) FILTER (WHERE published_at > now() - interval '1 day') AS c24,
                    COUNT(*) FILTER (WHERE published_at > now() - interval '7 days') AS c7,
                    MIN(published_at) AS first_at
             FROM posts WHERE ",
    );
    if let Some(cells) = cells {
        qb.push("h3_r9 = ANY(").push_bind(cells).push(") AND ");
    }
    qb.push(
        "visibility = 'public' AND deleted_at IS NULL AND published_at IS NOT NULL
         GROUP BY h3_r9, date_trunc('month', published_at)
         ) months
         GROUP BY h3_r9",
    );

    let rows: Vec<(String, i64, i64, i64, i64, f64)> = qb.build_query_as().fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(
            |(cell, total, last_24h, last_7d, active_months, weeks_since_first)| {
                (
                    cell,
                    CellStats {
                        total,
                        last_24h,
                        last_7d,
                        active_months,
                        weeks_since_first,
                    },
                )
            },
        )
        .collect())
}

/// Per-`(cell, author)` post/upvote totals over the same post set — identical predicate and
/// GROUP BY to `get_map_far`'s author-marks scan. A cell's `distinct_authors` is the row count per
/// cell; its `PatinaInputs` is the grouped `AuthorMarks` list.
pub async fn scan_author_marks(
    pool: &PgPool,
    cells: Option<&[String]>,
) -> anyhow::Result<HashMap<String, Vec<AuthorMarks>>> {
    let mut qb = QueryBuilder::<Postgres>::new(
        "SELECT h3_r9, user_id, COUNT(*) AS posts, SUM(upvotes) AS upvotes FROM posts WHERE ",
    );
    if let Some(cells) = cells {
        qb.push("h3_r9 = ANY(").push_bind(cells).push(") AND ");
    }
    qb.push("visibility = 'public' AND deleted_at IS NULL AND published_at IS NOT NULL GROUP BY h3_r9, user_id");

    let rows: Vec<(String, Uuid, i64, i64)> = qb.build_query_as().fetch_all(pool).await?;
    let mut by_cell: HashMap<String, Vec<AuthorMarks>> = HashMap::new();
    for (cell, _user_id, posts, upvotes) in rows {
        by_cell
            .entry(cell)
            .or_default()
            .push(AuthorMarks { posts, upvotes });
    }
    Ok(by_cell)
}
