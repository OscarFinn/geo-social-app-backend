// TODO: switch sqlx::query() to sqlx::query!() macros once offline mode is configured
use sqlx::{PgPool, QueryBuilder, Row};
use uuid::Uuid;
use h3o::{CellIndex, LatLng, Resolution};
use crate::error::AppError;
use super::models::{DeletedPostSummary, DiscoveryCluster, FeedChangedResult, MapPost, Post, PostFilter, PostStats, SortOrder};

pub const READABLE_RADIUS_M: f64 = 500.0;
pub const DISCOVERY_RADIUS_M: f64 = 5000.0;
pub const SOFT_DELETE_DAYS: i32 = 30;

// ── H3 helpers ────────────────────────────────────────────────────────────────

fn lat_lng_to_cells(lat: f64, lng: f64, resolution: Resolution, radius_m: f64) -> Result<Vec<String>, AppError> {
    let ll = LatLng::new(lat, lng)
        .map_err(|_| AppError::BadRequest("invalid coordinates".into()))?;
    let center = ll.to_cell(resolution);
    let cell_size_m = center.area_m2().sqrt();
    let k = (radius_m / cell_size_m).ceil() as u32;
    Ok(center
        .grid_disk::<Vec<_>>(k)
        .into_iter()
        .map(|c: CellIndex| c.to_string())
        .collect())
}

/// Returns H3 cell IDs within `radius_m` metres of the given point at `resolution`.
/// Used by route handlers for viewport culling before hitting the DB.
pub fn cells_within_radius(lat: f64, lng: f64, resolution: u8, radius_m: f64) -> Result<Vec<String>, AppError> {
    let res = Resolution::try_from(resolution)
        .map_err(|_| AppError::BadRequest("resolution must be 11, 12, 13 or 14".into()))?;
    lat_lng_to_cells(lat, lng, res, radius_m)
}

fn resolution_to_column(resolution: u8) -> Result<&'static str, AppError> {
    match resolution {
        11 => Ok("h3_r11"),
        12 => Ok("h3_r12"),
        13 => Ok("h3_r13"),
        14 => Ok("h3_r14"),
        _ => Err(AppError::BadRequest("resolution must be 11, 12, 13 or 14".into())),
    }
}

// ── Shared query builder helpers ──────────────────────────────────────────────

fn push_filter_conditions(qb: &mut QueryBuilder<sqlx::Postgres>, filter: &PostFilter) {
    if let Some(from) = filter.from {
        qb.push(" AND p.created_at >= ").push_bind(from);
    }
    if let Some(to) = filter.to {
        qb.push(" AND p.created_at <= ").push_bind(to);
    }
    if let Some(months) = &filter.months {
        qb.push(" AND EXTRACT(MONTH FROM p.created_at)::int = ANY(").push_bind(months.clone()).push(")");
    }
}

fn push_st_dwithin(qb: &mut QueryBuilder<sqlx::Postgres>, lat: f64, lng: f64, radius_m: f64) {
    qb.push(" AND ST_DWithin(p.location::geography, ST_SetSRID(ST_MakePoint(");
    qb.push_bind(lng);
    qb.push(", ");
    qb.push_bind(lat);
    qb.push(format!("), 4326)::geography, {radius_m})"));
}

fn push_post_select(qb: &mut QueryBuilder<sqlx::Postgres>, caller_id: Uuid) {
    qb.push(
        "SELECT p.id, p.user_id, u.username, p.body,
                ST_X(p.location) AS lng, ST_Y(p.location) AS lat,
                p.upvotes, p.downvotes, p.created_at,
                COALESCE(
                    ARRAY_AGG(pm.url ORDER BY pm.\"order\") FILTER (WHERE pm.url IS NOT NULL),
                    ARRAY[]::text[]
                ) AS media_urls,
                (SELECT direction FROM votes WHERE post_id = p.id AND user_id = "
    );
    qb.push_bind(caller_id);
    qb.push(
        ") AS user_vote,
                (SELECT COUNT(*) FROM comments WHERE post_id = p.id) AS comment_count
         FROM posts p
         JOIN users u ON u.id = p.user_id
         LEFT JOIN post_media pm ON pm.post_id = p.id"
    );
}

fn row_to_post(row: &sqlx::postgres::PgRow) -> Post {
    Post {
        id: row.get("id"),
        user_id: row.get("user_id"),
        username: row.get("username"),
        body: row.get("body"),
        lat: row.get("lat"),
        lng: row.get("lng"),
        upvotes: row.get("upvotes"),
        downvotes: row.get("downvotes"),
        created_at: row.get("created_at"),
        media_urls: row.get("media_urls"),
        user_vote: row.get("user_vote"),
        comment_count: row.get("comment_count"),
    }
}

// ── Insert ────────────────────────────────────────────────────────────────────

pub async fn insert_post(
    pool: &PgPool,
    user_id: Uuid,
    body: &str,
    lat: f64,
    lng: f64,
    media_urls: &[String],
) -> Result<Uuid, AppError> {
    let ll = LatLng::new(lat, lng)
        .map_err(|_| AppError::BadRequest("invalid coordinates".into()))?;

    let h3_r11 = ll.to_cell(Resolution::Eleven).to_string();
    let h3_r12 = ll.to_cell(Resolution::Twelve).to_string();
    let h3_r13 = ll.to_cell(Resolution::Thirteen).to_string();
    let h3_r14 = ll.to_cell(Resolution::Fourteen).to_string();
    let wkt = format!("POINT({lng} {lat})");

    let mut tx = pool.begin().await?;

    let row = sqlx::query(
        "INSERT INTO posts (user_id, body, location, h3_r11, h3_r12, h3_r13, h3_r14)
         VALUES ($1, $2, ST_GeomFromText($3, 4326), $4, $5, $6, $7)
         RETURNING id",
    )
    .bind(user_id).bind(body).bind(&wkt)
    .bind(&h3_r11).bind(&h3_r12).bind(&h3_r13).bind(&h3_r14)
    .fetch_one(&mut *tx)
    .await?;

    let post_id: Uuid = row.get("id");

    for (i, url) in media_urls.iter().enumerate() {
        sqlx::query(
            "INSERT INTO post_media (post_id, url, \"order\") VALUES ($1, $2, $3)",
        )
        .bind(post_id).bind(url).bind(i as i32)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(post_id)
}

// ── Map view ──────────────────────────────────────────────────────────────────

/// Returns one slim tile per H3 cell. The tile includes a count of in-range posts
/// (via window function) and the top post's thumbnail image (ST_DWithin enforces
/// the 500m boundary so the thumbnail is always accessible to the caller).
pub async fn get_map_posts(
    pool: &PgPool,
    resolution: u8,
    cells: &[String],
    lat: f64,
    lng: f64,
    filter: &PostFilter,
    sort: SortOrder,
) -> Result<Vec<MapPost>, AppError> {
    let col = resolution_to_column(resolution)?;
    let order_expr = match sort {
        SortOrder::Score => "p.upvotes - p.downvotes DESC",
        SortOrder::New => "p.created_at DESC",
    };

    let mut qb = QueryBuilder::new(format!(
        "SELECT DISTINCT ON (p.{col})
                p.{col} AS cell_id,
                p.id AS top_post_id,
                COUNT(*) OVER (PARTITION BY p.{col}) AS post_count,
                (SELECT pm.url FROM post_media pm
                 WHERE pm.post_id = p.id
                 ORDER BY pm.\"order\" LIMIT 1) AS top_post_image
         FROM posts p
         WHERE p.{col} = ANY("
    ));
    qb.push_bind(cells);
    qb.push(") AND p.deleted_at IS NULL");
    push_st_dwithin(&mut qb, lat, lng, READABLE_RADIUS_M);
    push_filter_conditions(&mut qb, filter);
    qb.push(format!(" ORDER BY p.{col}, {order_expr}"));

    let rows = qb.build().fetch_all(pool).await?;

    Ok(rows.iter().map(|row| MapPost {
        cell_id: row.get("cell_id"),
        resolution,
        post_count: row.get("post_count"),
        top_post_id: row.get("top_post_id"),
        top_post_image: row.get("top_post_image"),
    }).collect())
}

// ── Feed (list view) ──────────────────────────────────────────────────────────

/// Returns full posts for a single H3 cell at any resolution, paginated.
/// ST_DWithin enforces the 500m boundary precisely.
pub async fn get_feed_posts(
    pool: &PgPool,
    resolution: u8,
    cell: &str,
    lat: f64,
    lng: f64,
    filter: &PostFilter,
    sort: SortOrder,
    limit: u32,
    offset: u32,
    caller_id: Uuid,
) -> Result<Vec<Post>, AppError> {
    let col = resolution_to_column(resolution)?;
    let order_expr = match sort {
        SortOrder::Score => "p.upvotes - p.downvotes DESC",
        SortOrder::New => "p.created_at DESC",
    };

    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, caller_id);
    qb.push(format!(" WHERE p.{col} = "));
    qb.push_bind(cell);
    qb.push(" AND p.deleted_at IS NULL");
    push_st_dwithin(&mut qb, lat, lng, READABLE_RADIUS_M);
    push_filter_conditions(&mut qb, filter);
    qb.push(format!(" GROUP BY p.id, u.username ORDER BY {order_expr} LIMIT "));
    qb.push_bind(limit as i64);
    qb.push(" OFFSET ");
    qb.push_bind(offset as i64);

    let rows = qb.build().fetch_all(pool).await?;
    Ok(rows.iter().map(row_to_post).collect())
}

// ── Single post ───────────────────────────────────────────────────────────────

pub async fn get_post_by_id(pool: &PgPool, post_id: Uuid, caller_id: Uuid) -> Result<Post, AppError> {
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, caller_id);
    qb.push(" WHERE p.id = ");
    qb.push_bind(post_id);
    qb.push(" AND p.deleted_at IS NULL GROUP BY p.id, u.username");

    let row = qb.build().fetch_one(pool).await.map_err(|e| match e {
        sqlx::Error::RowNotFound => AppError::NotFound,
        e => AppError::Internal(e.into()),
    })?;

    Ok(row_to_post(&row))
}

// ── Discovery ─────────────────────────────────────────────────────────────────

pub async fn get_discovery_clusters(
    pool: &PgPool,
    lat: f64,
    lng: f64,
    filter: &PostFilter,
) -> Result<Vec<DiscoveryCluster>, AppError> {
    let cells = lat_lng_to_cells(lat, lng, Resolution::Eleven, DISCOVERY_RADIUS_M)?;

    let mut qb = QueryBuilder::new(
        "SELECT p.h3_r11, COUNT(*) AS post_count
         FROM posts p
         WHERE p.h3_r11 = ANY("
    );
    qb.push_bind(cells.as_slice());
    qb.push(") AND p.deleted_at IS NULL");
    push_filter_conditions(&mut qb, filter);
    qb.push(" GROUP BY p.h3_r11 ORDER BY post_count DESC");

    let rows = qb.build().fetch_all(pool).await?;

    Ok(rows.iter().map(|row| DiscoveryCluster {
        h3_r11: row.get("h3_r11"),
        post_count: row.get("post_count"),
    }).collect())
}

// ── Votes ─────────────────────────────────────────────────────────────────────

pub async fn apply_vote(
    pool: &PgPool,
    post_id: Uuid,
    user_id: Uuid,
    direction: &str,
) -> Result<(), AppError> {
    let mut tx = pool.begin().await?;

    sqlx::query(
        "INSERT INTO votes (user_id, post_id, direction)
         VALUES ($1, $2, $3)
         ON CONFLICT (user_id, post_id) DO UPDATE
             SET direction  = EXCLUDED.direction,
                 created_at = CASE
                     WHEN votes.direction != EXCLUDED.direction THEN now()
                     ELSE votes.created_at
                 END",
    )
    .bind(user_id).bind(post_id).bind(direction)
    .execute(&mut *tx)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db_err) if db_err.constraint() == Some("votes_post_id_fkey") => {
            AppError::NotFound
        }
        e => AppError::Internal(e.into()),
    })?;

    sqlx::query(
        "UPDATE posts SET
            upvotes     = (SELECT count(*) FROM votes WHERE post_id = $1 AND direction = 'up'),
            downvotes   = (SELECT count(*) FROM votes WHERE post_id = $1 AND direction = 'down'),
            activity_at = now()
         WHERE id = $1",
    )
    .bind(post_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn remove_vote(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    let mut tx = pool.begin().await?;

    sqlx::query("DELETE FROM votes WHERE user_id = $1 AND post_id = $2")
        .bind(user_id).bind(post_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        "UPDATE posts SET
            upvotes     = (SELECT count(*) FROM votes WHERE post_id = $1 AND direction = 'up'),
            downvotes   = (SELECT count(*) FROM votes WHERE post_id = $1 AND direction = 'down'),
            activity_at = now()
         WHERE id = $1",
    )
    .bind(post_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

// ── Stats ─────────────────────────────────────────────────────────────────────

pub async fn get_post_stats(
    pool: &PgPool,
    post_ids: &[Uuid],
    caller_id: Uuid,
) -> Result<Vec<PostStats>, AppError> {
    if post_ids.is_empty() {
        return Ok(vec![]);
    }
    let mut qb = QueryBuilder::new(
        "SELECT p.id AS post_id, p.upvotes, p.downvotes,
                (SELECT direction FROM votes WHERE post_id = p.id AND user_id = "
    );
    qb.push_bind(caller_id);
    qb.push(
        ") AS user_vote,
                (SELECT COUNT(*) FROM comments WHERE post_id = p.id) AS comment_count
         FROM posts p
         WHERE p.id = ANY("
    );
    qb.push_bind(post_ids);
    qb.push(") AND p.deleted_at IS NULL");

    let rows = qb.build().fetch_all(pool).await?;
    Ok(rows.iter().map(|row| PostStats {
        post_id: row.get("post_id"),
        upvotes: row.get("upvotes"),
        downvotes: row.get("downvotes"),
        user_vote: row.get("user_vote"),
        comment_count: row.get("comment_count"),
    }).collect())
}

// ── Feed changed ──────────────────────────────────────────────────────────────

pub async fn get_feed_changed(
    pool: &PgPool,
    resolution: u8,
    cell: &str,
    lat: f64,
    lng: f64,
    since: chrono::DateTime<chrono::Utc>,
    caller_id: Uuid,
) -> Result<FeedChangedResult, AppError> {
    // Capture next_since server-side so the client never relies on its own clock.
    let next_since = chrono::Utc::now();

    let col = resolution_to_column(resolution)?;

    // Full post objects for posts created after `since` in this cell.
    let mut added_qb = QueryBuilder::new("");
    push_post_select(&mut added_qb, caller_id);
    added_qb.push(format!(" WHERE p.{col} = "));
    added_qb.push_bind(cell);
    added_qb.push(" AND p.deleted_at IS NULL AND p.created_at > ");
    added_qb.push_bind(since);
    push_st_dwithin(&mut added_qb, lat, lng, READABLE_RADIUS_M);
    added_qb.push(" GROUP BY p.id, u.username ORDER BY p.created_at DESC");

    let added_rows = added_qb.build().fetch_all(pool).await?;
    let added: Vec<Post> = added_rows.iter().map(row_to_post).collect();

    // IDs of posts soft-deleted after `since` in this cell.
    let mut removed_qb = QueryBuilder::new(format!(
        "SELECT p.id FROM posts p WHERE p.{col} = "
    ));
    removed_qb.push_bind(cell);
    removed_qb.push(" AND p.deleted_at IS NOT NULL AND p.deleted_at > ");
    removed_qb.push_bind(since);
    push_st_dwithin(&mut removed_qb, lat, lng, READABLE_RADIUS_M);

    let removed_rows = removed_qb.build().fetch_all(pool).await?;
    let removed: Vec<Uuid> = removed_rows.iter().map(|r| r.get("id")).collect();

    // IDs of active posts whose engagement changed after `since`.
    let mut stats_qb = QueryBuilder::new(format!(
        "SELECT p.id FROM posts p WHERE p.{col} = "
    ));
    stats_qb.push_bind(cell);
    stats_qb.push(" AND p.deleted_at IS NULL AND p.created_at <= ");
    stats_qb.push_bind(since);
    stats_qb.push(" AND p.activity_at > ");
    stats_qb.push_bind(since);
    push_st_dwithin(&mut stats_qb, lat, lng, READABLE_RADIUS_M);

    let stats_rows = stats_qb.build().fetch_all(pool).await?;
    let stats_changed: Vec<Uuid> = stats_rows.iter().map(|r| r.get("id")).collect();

    Ok(FeedChangedResult { added, removed, stats_changed, next_since })
}

// ── Soft delete / restore / permanent delete ──────────────────────────────────

pub async fn soft_delete_post(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    // COALESCE preserves the original deleted_at if the post was already soft-deleted,
    // making this call idempotent.
    let result = sqlx::query(
        "UPDATE posts SET deleted_at = COALESCE(deleted_at, now()) WHERE id = $1 AND user_id = $2",
    )
    .bind(post_id).bind(user_id)
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
            .bind(post_id)
            .fetch_one(pool)
            .await?;
        return Err(if exists { AppError::Forbidden } else { AppError::NotFound });
    }
    Ok(())
}

pub async fn restore_post(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    let result = sqlx::query(
        "UPDATE posts SET deleted_at = NULL
         WHERE id = $1 AND user_id = $2
           AND deleted_at IS NOT NULL
           AND deleted_at > now() - make_interval(days => $3)",
    )
    .bind(post_id).bind(user_id).bind(SOFT_DELETE_DAYS)
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
            .bind(post_id)
            .fetch_one(pool)
            .await?;
        return Err(if exists { AppError::Forbidden } else { AppError::NotFound });
    }
    Ok(())
}

pub async fn hard_delete_post(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    let result = sqlx::query(
        "DELETE FROM posts WHERE id = $1 AND user_id = $2 AND deleted_at IS NOT NULL",
    )
    .bind(post_id).bind(user_id)
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
            .bind(post_id)
            .fetch_one(pool)
            .await?;
        return Err(if exists { AppError::Forbidden } else { AppError::NotFound });
    }
    Ok(())
}

// ── Author's own posts ────────────────────────────────────────────────────────

pub async fn get_my_posts(
    pool: &PgPool,
    user_id: Uuid,
    limit: u32,
    offset: u32,
) -> Result<Vec<Post>, AppError> {
    let mut qb = QueryBuilder::new("");
    push_post_select(&mut qb, user_id);
    qb.push(" WHERE p.user_id = ");
    qb.push_bind(user_id);
    qb.push(" AND p.deleted_at IS NULL GROUP BY p.id, u.username ORDER BY p.created_at DESC LIMIT ");
    qb.push_bind(limit as i64);
    qb.push(" OFFSET ");
    qb.push_bind(offset as i64);

    let rows = qb.build().fetch_all(pool).await?;
    Ok(rows.iter().map(row_to_post).collect())
}

pub async fn get_my_deleted_posts(pool: &PgPool, user_id: Uuid) -> Result<Vec<DeletedPostSummary>, AppError> {
    let rows = sqlx::query(
        "SELECT p.id, p.created_at, p.deleted_at,
                LEFT(p.body, 80) AS preview,
                (SELECT pm.url FROM post_media pm
                 WHERE pm.post_id = p.id
                 ORDER BY pm.\"order\" LIMIT 1) AS first_image
         FROM posts p
         WHERE p.user_id = $1
           AND p.deleted_at IS NOT NULL
           AND p.deleted_at > now() - make_interval(days => $2)
         ORDER BY p.deleted_at DESC",
    )
    .bind(user_id).bind(SOFT_DELETE_DAYS)
    .fetch_all(pool)
    .await?;

    Ok(rows.iter().map(|row| DeletedPostSummary {
        id: row.get("id"),
        preview: row.get("preview"),
        first_image: row.get("first_image"),
        created_at: row.get("created_at"),
        deleted_at: row.get("deleted_at"),
    }).collect())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use sqlx::PgPool;

    async fn seed_user(pool: &PgPool) -> Uuid {
        sqlx::query(
            "INSERT INTO users (username, email, password_hash)
             VALUES ('testuser', 'test@example.com', 'hash')
             RETURNING id",
        )
        .fetch_one(pool).await.unwrap().get("id")
    }

    async fn seed_user_named(pool: &PgPool, name: &str) -> Uuid {
        sqlx::query(
            "INSERT INTO users (username, email, password_hash)
             VALUES ($1, $2, 'hash')
             RETURNING id",
        )
        .bind(name)
        .bind(format!("{name}@example.com"))
        .fetch_one(pool).await.unwrap().get("id")
    }

    async fn seed_post_at(pool: &PgPool, user_id: Uuid, lat: f64, lng: f64, created_at: DateTime<Utc>) -> Uuid {
        let ll = LatLng::new(lat, lng).unwrap();
        let h3_r11 = ll.to_cell(Resolution::Eleven).to_string();
        let h3_r12 = ll.to_cell(Resolution::Twelve).to_string();
        let h3_r13 = ll.to_cell(Resolution::Thirteen).to_string();
        let h3_r14 = ll.to_cell(Resolution::Fourteen).to_string();
        let wkt = format!("POINT({lng} {lat})");
        sqlx::query(
            "INSERT INTO posts (user_id, body, location, h3_r11, h3_r12, h3_r13, h3_r14, created_at)
             VALUES ($1, 'test post', ST_GeomFromText($2, 4326), $3, $4, $5, $6, $7)
             RETURNING id",
        )
        .bind(user_id).bind(&wkt)
        .bind(&h3_r11).bind(&h3_r12).bind(&h3_r13).bind(&h3_r14)
        .bind(created_at)
        .fetch_one(pool).await.unwrap().get("id")
    }

    fn ts(s: &str) -> DateTime<Utc> { s.parse().unwrap() }

    const LAT: f64 = 51.5074;
    const LNG: f64 = -0.1278;
    fn no_filter() -> PostFilter { PostFilter { from: None, to: None, months: None } }

    // ── insert / get ──────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn insert_post_stores_body_and_location(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "hello world", LAT, LNG, &[]).await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.body, "hello world");
        assert!((post.lat - LAT).abs() < 1e-6);
        assert!((post.lng - LNG).abs() < 1e-6);
        assert!(post.media_urls.is_empty());
    }

    #[sqlx::test]
    async fn insert_post_stores_media_in_order(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let urls = vec![
            "https://cdn.example.com/a.jpg".to_string(),
            "https://cdn.example.com/b.jpg".to_string(),
        ];
        let post_id = insert_post(&pool, user_id, "with media", LAT, LNG, &urls).await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.media_urls, urls);
    }

    #[sqlx::test]
    async fn get_post_by_id_not_found(pool: PgPool) {
        let err = get_post_by_id(&pool, Uuid::new_v4(), Uuid::new_v4()).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    // ── map ───────────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn get_map_posts_returns_one_per_cell(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        insert_post(&pool, user_id, "post a", LAT, LNG, &[]).await.unwrap();
        insert_post(&pool, user_id, "post b", LAT, LNG, &[]).await.unwrap();

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Twelve).to_string();
        let results = get_map_posts(&pool, 12, &[cell], LAT, LNG, &no_filter(), SortOrder::Score)
            .await.unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].post_count, 2);
        assert!(results[0].top_post_image.is_none()); // text posts have no image
    }

    #[sqlx::test]
    async fn get_map_posts_excludes_deleted(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let id_a = insert_post(&pool, user_id, "post a", LAT, LNG, &[]).await.unwrap();
        insert_post(&pool, user_id, "post b", LAT, LNG, &[]).await.unwrap();
        soft_delete_post(&pool, id_a, user_id).await.unwrap();

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Twelve).to_string();
        let results = get_map_posts(&pool, 12, &[cell], LAT, LNG, &no_filter(), SortOrder::Score)
            .await.unwrap();

        assert_eq!(results[0].post_count, 1);
    }

    // ── feed ──────────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn get_feed_posts_returns_full_posts(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        insert_post(&pool, user_id, "hello world", LAT, LNG, &[]).await.unwrap();

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(&pool, 14, &cell, LAT, LNG, &no_filter(), SortOrder::Score, 50, 0, user_id)
            .await.unwrap();

        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].body, "hello world");
    }

    #[sqlx::test]
    async fn get_feed_posts_ordered_by_score(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let id_a = insert_post(&pool, user_id, "post a", LAT, LNG, &[]).await.unwrap();
        let id_b = insert_post(&pool, user_id, "post b", LAT, LNG, &[]).await.unwrap();
        apply_vote(&pool, id_b, user_id, "up").await.unwrap();

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(&pool, 14, &cell, LAT, LNG, &no_filter(), SortOrder::Score, 50, 0, user_id)
            .await.unwrap();

        assert_eq!(posts[0].id, id_b);
        assert_eq!(posts[1].id, id_a);
    }

    #[sqlx::test]
    async fn get_feed_posts_sort_new(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let id_old = seed_post_at(&pool, user_id, LAT, LNG, ts("2024-01-01T12:00:00Z")).await;
        let id_new = seed_post_at(&pool, user_id, LAT, LNG, ts("2024-06-01T12:00:00Z")).await;

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(&pool, 14, &cell, LAT, LNG, &no_filter(), SortOrder::New, 50, 0, user_id)
            .await.unwrap();

        assert_eq!(posts[0].id, id_new);
        assert_eq!(posts[1].id, id_old);
    }

    #[sqlx::test]
    async fn get_feed_posts_month_filter(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let june_id = seed_post_at(&pool, user_id, LAT, LNG, ts("2024-06-15T12:00:00Z")).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2024-12-15T12:00:00Z")).await;

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(
            &pool, 14, &cell, LAT, LNG,
            &PostFilter { from: None, to: None, months: Some(vec![6]) },
            SortOrder::Score, 50, 0, user_id,
        ).await.unwrap();

        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].id, june_id);
    }

    #[sqlx::test]
    async fn get_feed_posts_date_range_filter(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let id_2024 = seed_post_at(&pool, user_id, LAT, LNG, ts("2024-06-15T12:00:00Z")).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2025-06-15T12:00:00Z")).await;

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(
            &pool, 14, &cell, LAT, LNG,
            &PostFilter {
                from: Some(ts("2024-01-01T00:00:00Z")),
                to:   Some(ts("2024-12-31T23:59:59Z")),
                months: None,
            },
            SortOrder::Score, 50, 0, user_id,
        ).await.unwrap();

        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].id, id_2024);
    }

    #[sqlx::test]
    async fn get_feed_posts_combined_filter(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2023-06-15T12:00:00Z")).await; // outside range
        let june_2024 = seed_post_at(&pool, user_id, LAT, LNG, ts("2024-06-15T12:00:00Z")).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2024-12-15T12:00:00Z")).await; // wrong month

        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let posts = get_feed_posts(
            &pool, 14, &cell, LAT, LNG,
            &PostFilter {
                from: Some(ts("2024-01-01T00:00:00Z")),
                to:   Some(ts("2024-12-31T23:59:59Z")),
                months: Some(vec![6]),
            },
            SortOrder::Score, 50, 0, user_id,
        ).await.unwrap();

        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].id, june_2024);
    }

    #[sqlx::test]
    async fn get_feed_posts_pagination(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        for i in 0..5 {
            insert_post(&pool, user_id, &format!("post {i}"), LAT, LNG, &[]).await.unwrap();
        }
        let cell = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Fourteen).to_string();
        let page1 = get_feed_posts(&pool, 14, &cell, LAT, LNG, &no_filter(), SortOrder::Score, 3, 0, user_id)
            .await.unwrap();
        let page2 = get_feed_posts(&pool, 14, &cell, LAT, LNG, &no_filter(), SortOrder::Score, 3, 3, user_id)
            .await.unwrap();
        assert_eq!(page1.len(), 3);
        assert_eq!(page2.len(), 2);
    }

    // ── votes ─────────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn apply_vote_updates_counts(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "vote me", LAT, LNG, &[]).await.unwrap();
        apply_vote(&pool, post_id, user_id, "up").await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.upvotes, 1);
        assert_eq!(post.downvotes, 0);
    }

    #[sqlx::test]
    async fn apply_vote_changing_direction_recalculates(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "flip me", LAT, LNG, &[]).await.unwrap();
        apply_vote(&pool, post_id, user_id, "up").await.unwrap();
        apply_vote(&pool, post_id, user_id, "down").await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.upvotes, 0);
        assert_eq!(post.downvotes, 1);
    }

    #[sqlx::test]
    async fn remove_vote_decrements_count(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "unvote me", LAT, LNG, &[]).await.unwrap();
        apply_vote(&pool, post_id, user_id, "up").await.unwrap();
        remove_vote(&pool, post_id, user_id).await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.upvotes, 0);
    }

    #[sqlx::test]
    async fn remove_vote_is_idempotent(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "no vote", LAT, LNG, &[]).await.unwrap();
        remove_vote(&pool, post_id, user_id).await.unwrap();
        let post = get_post_by_id(&pool, post_id, user_id).await.unwrap();
        assert_eq!(post.upvotes, 0);
    }

    // ── soft delete / restore / hard delete ───────────────────────────────────

    #[sqlx::test]
    async fn soft_delete_hides_post(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "delete me", LAT, LNG, &[]).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap();
        let err = get_post_by_id(&pool, post_id, user_id).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn soft_delete_is_idempotent(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "delete me", LAT, LNG, &[]).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap(); // should not error
    }

    #[sqlx::test]
    async fn soft_delete_wrong_user_returns_forbidden(pool: PgPool) {
        let user_a = seed_user_named(&pool, "alice").await;
        let user_b = seed_user_named(&pool, "bob").await;
        let post_id = insert_post(&pool, user_a, "mine", LAT, LNG, &[]).await.unwrap();
        let err = soft_delete_post(&pool, post_id, user_b).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    #[sqlx::test]
    async fn soft_delete_nonexistent_returns_not_found(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let err = soft_delete_post(&pool, Uuid::new_v4(), user_id).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn restore_makes_post_accessible(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "restore me", LAT, LNG, &[]).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap();
        restore_post(&pool, post_id, user_id).await.unwrap();
        get_post_by_id(&pool, post_id, user_id).await.unwrap();
    }

    #[sqlx::test]
    async fn restore_wrong_user_returns_forbidden(pool: PgPool) {
        let user_a = seed_user_named(&pool, "alice").await;
        let user_b = seed_user_named(&pool, "bob").await;
        let post_id = insert_post(&pool, user_a, "mine", LAT, LNG, &[]).await.unwrap();
        soft_delete_post(&pool, post_id, user_a).await.unwrap();
        let err = restore_post(&pool, post_id, user_b).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    #[sqlx::test]
    async fn hard_delete_removes_post(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "gone", LAT, LNG, &[]).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap();
        hard_delete_post(&pool, post_id, user_id).await.unwrap();
        let err = soft_delete_post(&pool, post_id, user_id).await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn hard_delete_requires_soft_delete_first(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "active", LAT, LNG, &[]).await.unwrap();
        let err = hard_delete_post(&pool, post_id, user_id).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    // ── my posts ──────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn get_my_posts_returns_active_posts(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        insert_post(&pool, user_id, "post a", LAT, LNG, &[]).await.unwrap();
        insert_post(&pool, user_id, "post b", LAT, LNG, &[]).await.unwrap();
        let posts = get_my_posts(&pool, user_id, 50, 0).await.unwrap();
        assert_eq!(posts.len(), 2);
    }

    #[sqlx::test]
    async fn get_my_posts_excludes_deleted(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let id_a = insert_post(&pool, user_id, "post a", LAT, LNG, &[]).await.unwrap();
        insert_post(&pool, user_id, "post b", LAT, LNG, &[]).await.unwrap();
        soft_delete_post(&pool, id_a, user_id).await.unwrap();
        let posts = get_my_posts(&pool, user_id, 50, 0).await.unwrap();
        assert_eq!(posts.len(), 1);
    }

    #[sqlx::test]
    async fn get_my_deleted_posts_returns_deleted(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        let post_id = insert_post(&pool, user_id, "deleted", LAT, LNG, &[]).await.unwrap();
        soft_delete_post(&pool, post_id, user_id).await.unwrap();
        let deleted = get_my_deleted_posts(&pool, user_id).await.unwrap();
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].id, post_id);
    }

    // ── discovery ─────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn get_discovery_clusters_live_query(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        insert_post(&pool, user_id, "discoverable", LAT, LNG, &[]).await.unwrap();
        let clusters = get_discovery_clusters(&pool, LAT, LNG, &no_filter()).await.unwrap();
        assert!(!clusters.is_empty());
        assert_eq!(clusters.iter().map(|c| c.post_count).sum::<i64>(), 1);
    }

    #[sqlx::test]
    async fn get_discovery_clusters_month_filter(pool: PgPool) {
        let user_id = seed_user(&pool).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2024-06-15T12:00:00Z")).await;
        seed_post_at(&pool, user_id, LAT, LNG, ts("2024-12-15T12:00:00Z")).await;
        let filter = PostFilter { from: None, to: None, months: Some(vec![6]) };
        let clusters = get_discovery_clusters(&pool, LAT, LNG, &filter).await.unwrap();
        assert_eq!(clusters.iter().map(|c| c.post_count).sum::<i64>(), 1);
    }
}
