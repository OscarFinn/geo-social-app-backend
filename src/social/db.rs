use super::models::{FriendRequestResult, FriendRequestView, Relationship};
use crate::auth::middleware::Caller;
use crate::{common::forbidden_or_not_found, error::AppError, users::models::UserCard};
use sqlx::{PgPool, Row};
use uuid::Uuid;

// Private flat row for JOIN queries — converted to FriendRequestView before returning.
#[derive(sqlx::FromRow)]
struct RequestRow {
    request_id: Uuid,
    created_at: chrono::DateTime<chrono::Utc>,
    user_id: Uuid,
    username: String,
    display_name: Option<String>,
    avatar_key: Option<String>,
}

impl From<RequestRow> for FriendRequestView {
    fn from(r: RequestRow) -> Self {
        FriendRequestView {
            request_id: r.request_id,
            created_at: r.created_at,
            user: UserCard {
                id: r.user_id,
                username: r.username,
                display_name: r.display_name,
                avatar_key: r.avatar_key,
                avatar: None,
            },
        }
    }
}

pub async fn relationship_between(
    pool: &PgPool,
    caller_id: Uuid,
    other_id: Uuid,
) -> Result<Relationship, AppError> {
    let row = sqlx::query(
        "SELECT
           EXISTS(SELECT 1 FROM friendships WHERE user_id = $1 AND friend_id = $2) AS is_friend,
           EXISTS(SELECT 1 FROM friend_requests WHERE requester_id = $1 AND addressee_id = $2) AS sent,
           EXISTS(SELECT 1 FROM friend_requests WHERE requester_id = $2 AND addressee_id = $1) AS received",
    )
    .bind(caller_id)
    .bind(other_id)
    .fetch_one(pool)
    .await?;

    Ok(if row.get::<bool, _>("is_friend") {
        Relationship::Friends
    } else if row.get::<bool, _>("sent") {
        Relationship::RequestSent
    } else if row.get::<bool, _>("received") {
        Relationship::RequestReceived
    } else {
        Relationship::None
    })
}

pub async fn send_friend_request(
    pool: &PgPool,
    requester: Uuid,
    addressee: Uuid,
) -> Result<FriendRequestResult, AppError> {
    if requester == addressee {
        return Err(AppError::BadRequest(
            "cannot send a friend request to yourself".into(),
        ));
    }

    let addressee_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE id = $1)")
            .bind(addressee)
            .fetch_one(pool)
            .await?;
    if !addressee_exists {
        return Err(AppError::NotFound);
    }

    // Already friends — idempotent
    let is_friend: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM friendships WHERE user_id = $1 AND friend_id = $2)",
    )
    .bind(requester)
    .bind(addressee)
    .fetch_one(pool)
    .await?;
    if is_friend {
        return Ok(FriendRequestResult {
            relationship: Relationship::Friends,
        });
    }

    // Reverse request exists → auto-accept
    let reverse_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM friend_requests WHERE requester_id = $1 AND addressee_id = $2)",
    )
    .bind(addressee)
    .bind(requester)
    .fetch_one(pool)
    .await?;

    if reverse_exists {
        let mut tx = pool.begin().await?;
        sqlx::query("DELETE FROM friend_requests WHERE requester_id = $1 AND addressee_id = $2")
            .bind(addressee)
            .bind(requester)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1) ON CONFLICT DO NOTHING",
        )
        .bind(requester)
        .bind(addressee)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(FriendRequestResult {
            relationship: Relationship::Friends,
        });
    }

    // Normal insert — ON CONFLICT DO NOTHING makes duplicate sends idempotent
    sqlx::query(
        "INSERT INTO friend_requests (requester_id, addressee_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(requester)
    .bind(addressee)
    .execute(pool)
    .await?;

    Ok(FriendRequestResult {
        relationship: Relationship::RequestSent,
    })
}

pub async fn accept_friend_request(
    pool: &PgPool,
    request_id: Uuid,
    caller: Uuid,
) -> Result<(), AppError> {
    let row = sqlx::query("SELECT requester_id, addressee_id FROM friend_requests WHERE id = $1")
        .bind(request_id)
        .fetch_optional(pool)
        .await?;

    let row = row.ok_or(AppError::NotFound)?;
    let requester_id: Uuid = row.get("requester_id");
    let addressee_id: Uuid = row.get("addressee_id");

    if addressee_id != caller {
        return Err(AppError::Forbidden);
    }

    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1) ON CONFLICT DO NOTHING",
    )
    .bind(caller)
    .bind(requester_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM friend_requests WHERE id = $1")
        .bind(request_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    Ok(())
}

pub async fn delete_friend_request(
    pool: &PgPool,
    request_id: Uuid,
    caller: Uuid,
) -> Result<(), AppError> {
    let result = sqlx::query(
        "DELETE FROM friend_requests WHERE id = $1 AND (requester_id = $2 OR addressee_id = $2)",
    )
    .bind(request_id)
    .bind(caller)
    .execute(pool)
    .await?;

    if result.rows_affected() == 0 {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM friend_requests WHERE id = $1)")
                .bind(request_id)
                .fetch_one(pool)
                .await?;
        return Err(forbidden_or_not_found(exists));
    }
    Ok(())
}

pub async fn list_incoming_requests(
    pool: &PgPool,
    caller: Uuid,
) -> Result<Vec<FriendRequestView>, AppError> {
    sqlx::query_as::<_, RequestRow>(
        "SELECT fr.id AS request_id, fr.created_at,
                u.id AS user_id, u.username, u.display_name, u.avatar_key
         FROM friend_requests fr
         JOIN users u ON u.id = fr.requester_id
         WHERE fr.addressee_id = $1
         ORDER BY fr.created_at DESC",
    )
    .bind(caller)
    .fetch_all(pool)
    .await
    .map(|rows| rows.into_iter().map(Into::into).collect())
    .map_err(Into::into)
}

pub async fn list_outgoing_requests(
    pool: &PgPool,
    caller: Uuid,
) -> Result<Vec<FriendRequestView>, AppError> {
    sqlx::query_as::<_, RequestRow>(
        "SELECT fr.id AS request_id, fr.created_at,
                u.id AS user_id, u.username, u.display_name, u.avatar_key
         FROM friend_requests fr
         JOIN users u ON u.id = fr.addressee_id
         WHERE fr.requester_id = $1
         ORDER BY fr.created_at DESC",
    )
    .bind(caller)
    .fetch_all(pool)
    .await
    .map(|rows| rows.into_iter().map(Into::into).collect())
    .map_err(Into::into)
}

pub async fn list_friends(pool: &PgPool, caller: Uuid) -> Result<Vec<UserCard>, AppError> {
    sqlx::query_as::<_, UserCard>(
        "SELECT u.id, u.username, u.display_name, u.avatar_key
         FROM friendships f
         JOIN users u ON u.id = f.friend_id
         WHERE f.user_id = $1
         ORDER BY u.username",
    )
    .bind(caller)
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

/// Removes the friendship (idempotent — a no-op against a stranger is not an error). A tombstone
/// row is written for both directions, but only when the delete actually removed a friendship:
/// an unconditional write would let anyone mint a tombstone against a stranger via a no-op
/// unfriend and walk through the `/map/friend` removal gate that tombstone existence guards.
pub async fn unfriend(pool: &PgPool, caller: Uuid, friend_id: Uuid) -> Result<(), AppError> {
    let mut tx = pool.begin().await?;
    let result = sqlx::query(
        "DELETE FROM friendships
         WHERE (user_id = $1 AND friend_id = $2) OR (user_id = $2 AND friend_id = $1)",
    )
    .bind(caller)
    .bind(friend_id)
    .execute(&mut *tx)
    .await?;

    if result.rows_affected() > 0 {
        sqlx::query(
            "INSERT INTO friendship_removals (user_id, other_id) VALUES ($1, $2), ($2, $1)
             ON CONFLICT (user_id, other_id) DO UPDATE SET removed_at = now()",
        )
        .bind(caller)
        .bind(friend_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

// ── Map support ────────────────────────────────────────────────────────────────

/// The caller's friend ids, or an empty list for a guest. Fetched once so the points query can
/// resolve friendship by array membership instead of a per-row subquery. `pub(crate)` so callers
/// that need to share one prefetch across multiple queries (e.g. the `/map` handler, across its
/// near and far layers) can fetch it themselves instead of going through
/// [`crate::map::db::get_map_near`].
pub(crate) async fn fetch_friend_ids(pool: &PgPool, caller: Caller) -> Result<Vec<Uuid>, AppError> {
    match caller {
        Caller::User(id) => Ok(sqlx::query_scalar(
            "SELECT friend_id FROM friendships WHERE user_id = $1",
        )
        .bind(id)
        .fetch_all(pool)
        .await?),
        Caller::Guest => Ok(Vec::new()),
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;

    async fn seed_user(pool: &PgPool, username: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO users (username, email, password_hash)
             VALUES ($1, $2, 'hash') RETURNING id",
        )
        .bind(username)
        .bind(format!("{username}@example.com"))
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn friendship_exists(pool: &PgPool, a: Uuid, b: Uuid) -> bool {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM friendships WHERE user_id = $1 AND friend_id = $2)",
        )
        .bind(a)
        .bind(b)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn request_exists(pool: &PgPool, requester: Uuid, addressee: Uuid) -> bool {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM friend_requests WHERE requester_id = $1 AND addressee_id = $2)",
        )
        .bind(requester).bind(addressee)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    // ── relationship_between ──────────────────────────────────────────────────

    #[sqlx::test]
    async fn relationship_none_initially(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        assert_eq!(
            relationship_between(&pool, a, b).await.unwrap(),
            Relationship::None
        );
    }

    #[sqlx::test]
    async fn relationship_request_sent(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        send_friend_request(&pool, a, b).await.unwrap();
        assert_eq!(
            relationship_between(&pool, a, b).await.unwrap(),
            Relationship::RequestSent
        );
        assert_eq!(
            relationship_between(&pool, b, a).await.unwrap(),
            Relationship::RequestReceived
        );
    }

    #[sqlx::test]
    async fn relationship_friends_after_accept(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        let res = send_friend_request(&pool, a, b).await.unwrap();
        assert_eq!(res.relationship, Relationship::RequestSent);
        let req_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM friend_requests WHERE requester_id = $1 AND addressee_id = $2",
        )
        .bind(a)
        .bind(b)
        .fetch_one(&pool)
        .await
        .unwrap();
        accept_friend_request(&pool, req_id, b).await.unwrap();
        assert_eq!(
            relationship_between(&pool, a, b).await.unwrap(),
            Relationship::Friends
        );
        assert_eq!(
            relationship_between(&pool, b, a).await.unwrap(),
            Relationship::Friends
        );
    }

    // ── send_friend_request ───────────────────────────────────────────────────

    #[sqlx::test]
    async fn send_request_to_self_rejected(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let err = send_friend_request(&pool, a, a).await.unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[sqlx::test]
    async fn send_request_to_nonexistent_user(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let err = send_friend_request(&pool, a, Uuid::new_v4())
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn send_request_returns_request_sent(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        let res = send_friend_request(&pool, a, b).await.unwrap();
        assert_eq!(res.relationship, Relationship::RequestSent);
        assert!(request_exists(&pool, a, b).await);
    }

    #[sqlx::test]
    async fn send_request_duplicate_is_idempotent(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        send_friend_request(&pool, a, b).await.unwrap();
        let res = send_friend_request(&pool, a, b).await.unwrap();
        assert_eq!(res.relationship, Relationship::RequestSent);
    }

    #[sqlx::test]
    async fn send_request_already_friends_idempotent(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        // Manually create friendship
        sqlx::query("INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1)")
            .bind(a)
            .bind(b)
            .execute(&pool)
            .await
            .unwrap();
        let res = send_friend_request(&pool, a, b).await.unwrap();
        assert_eq!(res.relationship, Relationship::Friends);
    }

    #[sqlx::test]
    async fn reverse_send_auto_accepts(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        send_friend_request(&pool, a, b).await.unwrap();
        // B sends back → should auto-accept
        let res = send_friend_request(&pool, b, a).await.unwrap();
        assert_eq!(res.relationship, Relationship::Friends);
        assert!(friendship_exists(&pool, a, b).await);
        assert!(friendship_exists(&pool, b, a).await);
        assert!(!request_exists(&pool, a, b).await);
    }

    // ── accept_friend_request ─────────────────────────────────────────────────

    #[sqlx::test]
    async fn accept_by_non_addressee_forbidden(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        let c = seed_user(&pool, "carol").await;
        send_friend_request(&pool, a, b).await.unwrap();
        let req_id: Uuid =
            sqlx::query_scalar("SELECT id FROM friend_requests WHERE requester_id = $1")
                .bind(a)
                .fetch_one(&pool)
                .await
                .unwrap();
        let err = accept_friend_request(&pool, req_id, c).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    #[sqlx::test]
    async fn accept_nonexistent_request(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let err = accept_friend_request(&pool, Uuid::new_v4(), a)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    #[sqlx::test]
    async fn accept_creates_both_friendship_rows(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        send_friend_request(&pool, a, b).await.unwrap();
        let req_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM friend_requests WHERE requester_id = $1 AND addressee_id = $2",
        )
        .bind(a)
        .bind(b)
        .fetch_one(&pool)
        .await
        .unwrap();
        accept_friend_request(&pool, req_id, b).await.unwrap();
        assert!(friendship_exists(&pool, a, b).await);
        assert!(friendship_exists(&pool, b, a).await);
        assert!(!request_exists(&pool, a, b).await);
    }

    // ── delete_friend_request ─────────────────────────────────────────────────

    #[sqlx::test]
    async fn addressee_can_decline_request(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        send_friend_request(&pool, a, b).await.unwrap();
        let req_id: Uuid =
            sqlx::query_scalar("SELECT id FROM friend_requests WHERE requester_id = $1")
                .bind(a)
                .fetch_one(&pool)
                .await
                .unwrap();
        delete_friend_request(&pool, req_id, b).await.unwrap();
        assert!(!request_exists(&pool, a, b).await);
    }

    #[sqlx::test]
    async fn requester_can_cancel_request(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        send_friend_request(&pool, a, b).await.unwrap();
        let req_id: Uuid =
            sqlx::query_scalar("SELECT id FROM friend_requests WHERE requester_id = $1")
                .bind(a)
                .fetch_one(&pool)
                .await
                .unwrap();
        delete_friend_request(&pool, req_id, a).await.unwrap();
        assert!(!request_exists(&pool, a, b).await);
    }

    #[sqlx::test]
    async fn third_party_cannot_delete_request(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        let c = seed_user(&pool, "carol").await;
        send_friend_request(&pool, a, b).await.unwrap();
        let req_id: Uuid =
            sqlx::query_scalar("SELECT id FROM friend_requests WHERE requester_id = $1")
                .bind(a)
                .fetch_one(&pool)
                .await
                .unwrap();
        let err = delete_friend_request(&pool, req_id, c).await.unwrap_err();
        assert!(matches!(err, AppError::Forbidden));
    }

    #[sqlx::test]
    async fn delete_nonexistent_request(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let err = delete_friend_request(&pool, Uuid::new_v4(), a)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }

    // ── unfriend ──────────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn unfriend_removes_both_rows(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        sqlx::query("INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1)")
            .bind(a)
            .bind(b)
            .execute(&pool)
            .await
            .unwrap();
        unfriend(&pool, a, b).await.unwrap();
        assert!(!friendship_exists(&pool, a, b).await);
        assert!(!friendship_exists(&pool, b, a).await);
    }

    #[sqlx::test]
    async fn unfriend_not_friends_is_ok(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        unfriend(&pool, a, b).await.unwrap(); // no error
    }

    async fn tombstone_exists(pool: &PgPool, a: Uuid, b: Uuid) -> bool {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM friendship_removals WHERE user_id = $1 AND other_id = $2)",
        )
        .bind(a)
        .bind(b)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    #[sqlx::test]
    async fn unfriend_writes_tombstone_both_directions(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        sqlx::query("INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1)")
            .bind(a)
            .bind(b)
            .execute(&pool)
            .await
            .unwrap();
        unfriend(&pool, a, b).await.unwrap();
        assert!(tombstone_exists(&pool, a, b).await);
        assert!(tombstone_exists(&pool, b, a).await);
    }

    #[sqlx::test]
    async fn unfriend_noop_against_stranger_writes_no_tombstone(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        unfriend(&pool, a, b).await.unwrap();
        assert!(!tombstone_exists(&pool, a, b).await);
        assert!(!tombstone_exists(&pool, b, a).await);
    }

    #[sqlx::test]
    async fn unfriend_after_reunfriend_refreshes_stamp(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        sqlx::query("INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1)")
            .bind(a)
            .bind(b)
            .execute(&pool)
            .await
            .unwrap();
        unfriend(&pool, a, b).await.unwrap();
        let first: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
            "SELECT removed_at FROM friendship_removals WHERE user_id = $1 AND other_id = $2",
        )
        .bind(a)
        .bind(b)
        .fetch_one(&pool)
        .await
        .unwrap();
        // Re-friend then unfriend again — the tombstone stamp must advance, not stay stuck at
        // the first removal.
        sqlx::query("INSERT INTO friendships (user_id, friend_id) VALUES ($1, $2), ($2, $1)")
            .bind(a)
            .bind(b)
            .execute(&pool)
            .await
            .unwrap();
        unfriend(&pool, a, b).await.unwrap();
        let second: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
            "SELECT removed_at FROM friendship_removals WHERE user_id = $1 AND other_id = $2",
        )
        .bind(a)
        .bind(b)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(second >= first);
    }

    // ── list helpers ──────────────────────────────────────────────────────────

    #[sqlx::test]
    async fn list_incoming_shows_requester(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        send_friend_request(&pool, a, b).await.unwrap();
        let incoming = list_incoming_requests(&pool, b).await.unwrap();
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].user.username, "alice");
    }

    #[sqlx::test]
    async fn list_outgoing_shows_addressee(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        send_friend_request(&pool, a, b).await.unwrap();
        let outgoing = list_outgoing_requests(&pool, a).await.unwrap();
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].user.username, "bob");
    }

    #[sqlx::test]
    async fn list_friends_ordered_by_username(pool: PgPool) {
        let a = seed_user(&pool, "alice").await;
        let b = seed_user(&pool, "bob").await;
        let c = seed_user(&pool, "carol").await;
        sqlx::query(
            "INSERT INTO friendships (user_id, friend_id) VALUES ($1,$2),($2,$1),($1,$3),($3,$1)",
        )
        .bind(a)
        .bind(b)
        .bind(c)
        .execute(&pool)
        .await
        .unwrap();
        let friends = list_friends(&pool, a).await.unwrap();
        assert_eq!(friends.len(), 2);
        assert_eq!(friends[0].username, "bob");
        assert_eq!(friends[1].username, "carol");
    }
}
