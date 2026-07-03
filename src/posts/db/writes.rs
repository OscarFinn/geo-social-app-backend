use super::super::geo::h3_cells;
use super::super::models::{EditPostRequest, PostType, Visibility};
use super::{SOFT_DELETE_DAYS, post_visible_to, recalculate_vote_counts};
use crate::{auth::middleware::Caller, common::forbidden_or_not_found, error::AppError};
use sqlx::{PgPool, QueryBuilder, Row};
use uuid::Uuid;

// ── Insert ────────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub async fn insert_post(
    pool: &PgPool,
    user_id: Uuid,
    body: &str,
    lat: f64,
    lng: f64,
    image_url: Option<&str>,
    post_type: PostType,
    visibility: Visibility,
    publish: bool,
) -> Result<Uuid, AppError> {
    let h3_r9 = h3_cells(lat, lng)?;
    let wkt = format!("POINT({lng} {lat})");

    let post_id: Uuid = sqlx::query_scalar(
        "INSERT INTO posts (user_id, body, location, h3_r9, image_url, post_type, visibility, published_at)
         VALUES ($1, $2, ST_GeomFromText($3, 4326), $4, $5, $6, $7, CASE WHEN $8 THEN now() ELSE NULL END)
         RETURNING id",
    )
    .bind(user_id).bind(body).bind(&wkt)
    .bind(&h3_r9)
    .bind(image_url).bind(post_type).bind(visibility).bind(publish)
    .fetch_one(pool)
    .await?;

    Ok(post_id)
}

// ── Votes ─────────────────────────────────────────────────────────────────────

pub async fn apply_vote(
    pool: &PgPool,
    post_id: Uuid,
    user_id: Uuid,
    direction: &str,
) -> Result<(), AppError> {
    let mut tx = pool.begin().await?;

    if !post_visible_to(&mut *tx, post_id, Caller::User(user_id)).await? {
        return Err(AppError::NotFound);
    }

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
    .bind(user_id)
    .bind(post_id)
    .bind(direction)
    .execute(&mut *tx)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db_err) if db_err.constraint() == Some("votes_post_id_fkey") => {
            AppError::NotFound
        }
        e => AppError::Internal(e.into()),
    })?;

    recalculate_vote_counts(&mut *tx, post_id).await?;

    tx.commit().await?;
    Ok(())
}

pub async fn remove_vote(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    let mut tx = pool.begin().await?;

    if !post_visible_to(&mut *tx, post_id, Caller::User(user_id)).await? {
        return Err(AppError::NotFound);
    }

    sqlx::query("DELETE FROM votes WHERE user_id = $1 AND post_id = $2")
        .bind(user_id)
        .bind(post_id)
        .execute(&mut *tx)
        .await?;

    recalculate_vote_counts(&mut *tx, post_id).await?;

    tx.commit().await?;
    Ok(())
}

// ── Delete / restore / permanent delete ──────────────────────────────────────

/// Drafts are hard-deleted immediately; published posts are soft-deleted (30-day restore window).
pub async fn delete_post(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    let result = sqlx::query(
        "DELETE FROM posts WHERE id = $1 AND user_id = $2 AND published_at IS NULL AND deleted_at IS NULL",
    )
    .bind(post_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    if result.rows_affected() > 0 {
        return Ok(());
    }

    soft_delete_post(pool, post_id, user_id).await
}

pub async fn soft_delete_post(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    // COALESCE preserves the original deleted_at if the post was already soft-deleted,
    // making this call idempotent.
    let result = sqlx::query(
        "UPDATE posts SET deleted_at = COALESCE(deleted_at, now()), access_at = now() WHERE id = $1 AND user_id = $2",
    )
    .bind(post_id).bind(user_id)
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
            .bind(post_id)
            .fetch_one(pool)
            .await?;
        return Err(forbidden_or_not_found(exists));
    }
    Ok(())
}

pub async fn restore_post(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<(), AppError> {
    let result = sqlx::query(
        "UPDATE posts SET deleted_at = NULL, access_at = now()
         WHERE id = $1 AND user_id = $2
           AND deleted_at IS NOT NULL
           AND deleted_at > now() - make_interval(days => $3)",
    )
    .bind(post_id)
    .bind(user_id)
    .bind(SOFT_DELETE_DAYS)
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
            .bind(post_id)
            .fetch_one(pool)
            .await?;
        return Err(forbidden_or_not_found(exists));
    }
    Ok(())
}

/// Permanently delete an owned, already-soft-deleted post. Returns the deleted row's
/// `image_url` (if any) via `RETURNING` so the caller can delete the backing R2 object.
pub async fn hard_delete_post(
    pool: &PgPool,
    post_id: Uuid,
    user_id: Uuid,
) -> Result<Option<String>, AppError> {
    let deleted: Option<(Option<String>,)> = sqlx::query_as(
        "DELETE FROM posts WHERE id = $1 AND user_id = $2 AND deleted_at IS NOT NULL
         RETURNING image_url",
    )
    .bind(post_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    match deleted {
        Some((image_url,)) => Ok(image_url),
        // No row deleted: distinguish "not yours" (403) from "doesn't exist" (404).
        None => {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
                    .bind(post_id)
                    .fetch_one(pool)
                    .await?;
            Err(forbidden_or_not_found(exists))
        }
    }
}

// ── Drafts ────────────────────────────────────────────────────────────────────

pub async fn publish_draft(pool: &PgPool, post_id: Uuid, user_id: Uuid) -> Result<Uuid, AppError> {
    let body: Option<String> = sqlx::query_scalar(
        "SELECT body FROM posts WHERE id = $1 AND user_id = $2 AND published_at IS NULL AND deleted_at IS NULL",
    )
    .bind(post_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    match body {
        None => {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM posts WHERE id = $1)")
                    .bind(post_id)
                    .fetch_one(pool)
                    .await?;
            return Err(forbidden_or_not_found(exists));
        }
        Some(ref b) if b.trim().is_empty() => {
            return Err(AppError::BadRequest(
                "cannot publish a post with an empty body".into(),
            ));
        }
        Some(ref b) if b.chars().count() > 1000 => {
            return Err(AppError::BadRequest(
                "body cannot exceed 1000 characters".into(),
            ));
        }
        _ => {}
    }

    sqlx::query(
        "UPDATE posts SET published_at = now(), access_at = now() WHERE id = $1 AND user_id = $2 AND published_at IS NULL",
    )
    .bind(post_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok(post_id)
}

pub async fn edit_post(
    pool: &PgPool,
    post_id: Uuid,
    user_id: Uuid,
    req: &EditPostRequest,
) -> Result<(), AppError> {
    let row =
        sqlx::query("SELECT user_id, published_at FROM posts WHERE id = $1 AND deleted_at IS NULL")
            .bind(post_id)
            .fetch_optional(pool)
            .await?;

    let row = row.ok_or(AppError::NotFound)?;
    let owner: Uuid = row.get("user_id");
    let published_at: Option<chrono::DateTime<chrono::Utc>> = row.get("published_at");

    if owner != user_id {
        return Err(AppError::Forbidden);
    }

    if let Some(ref b) = req.body {
        if published_at.is_some() {
            return Err(AppError::Forbidden);
        }
        if b.chars().count() > 1000 {
            return Err(AppError::BadRequest(
                "body cannot exceed 1000 characters".into(),
            ));
        }
    }

    if req.body.is_none() && req.visibility.is_none() {
        return Ok(());
    }

    let mut qb = QueryBuilder::new("UPDATE posts SET ");
    let mut needs_comma = false;
    if let Some(ref b) = req.body {
        qb.push("body = ").push_bind(b.as_str());
        needs_comma = true;
    }
    if let Some(v) = req.visibility {
        if needs_comma {
            qb.push(", ");
        }
        qb.push("visibility = ").push_bind(v);
        qb.push(", access_at = now()");
    }
    qb.push(" WHERE id = ")
        .push_bind(post_id)
        .push(" AND user_id = ")
        .push_bind(user_id);
    qb.build().execute(pool).await?;

    Ok(())
}
