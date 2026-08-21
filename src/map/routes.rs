use super::MapPhaseTimings;
use super::db::{
    MAP_FAR_RADIUS_M, get_map_far, get_map_far_delta, get_map_friend_resync, get_map_near,
    get_map_near_delta, get_map_stats,
};
use super::models::{MapDeltaQuery, MapFriendQuery, MapQuery, MapStatsQuery};
use super::points_codec::{FarCell, encode_map, encode_map_delta, encode_map_stats};
use crate::{
    auth::middleware::{AuthUser, Caller},
    common::validate_coords,
    error::AppError,
    geo::{cell_id_to_u64, lat_lng_to_cells},
    posts::db::READABLE_RADIUS_M,
    social::db::fetch_friend_ids,
    state::AppState,
};
use axum::{
    extract::{Query, State},
    http::header,
    response::IntoResponse,
};
use std::time::Instant;
use utoipa_axum::{router::OpenApiRouter, routes};

/// Milliseconds elapsed since `start`, as a fractional value for `Server-Timing`.
fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(map))
        .routes(routes!(map_delta))
        .routes(routes!(map_stats))
        .routes(routes!(map_friend))
}

/// Unified map-state full load: the near (readable-disc) point layer plus the far (abstract
/// pulse/patina) cell layer, from one position and one snapshot. Encoded as a tagged-section
/// binary payload (version 4) — see [`encode_map`]. Open to guests.
///
/// Filtering (`from`/`to`/months`/`friends_only`) is deliberately out of scope here — `MapQuery`
/// carries none of it, so both the near query and the far aggregation always run unfiltered.
///
/// `inner == 0` (the initial call) fetches and sends the full far grid — the plain `MAP_FAR_RADIUS_M`
/// covering, with no server-side dedup against the near disc. `inner > 0` (an expansion call) sends
/// near points only, no far section; the client owns masking the near/far seam itself.
#[utoipa::path(
    get,
    path = "/map",
    tag = "Map",
    params(MapQuery),
    responses(
        (status = 200, description = "Near points + far cells (binary)", content_type = "application/octet-stream"),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn map(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<MapQuery>,
) -> Result<impl IntoResponse, AppError> {
    validate_coords(params.lat, params.lng)?;
    let outer = params
        .outer
        .unwrap_or(READABLE_RADIUS_M)
        .min(READABLE_RADIUS_M);
    let inner = params.inner.unwrap_or(0.0);
    if inner < 0.0 || inner >= outer {
        return Err(AppError::BadRequest(
            "inner must be >= 0 and < outer".into(),
        ));
    }

    // One friend prefetch shared across both layers — get_map_near and get_map_far each take the
    // id list instead of re-deriving it from the caller. Filtering is parked: the near query and
    // far aggregation are always unfiltered.
    let t = Instant::now();
    let friends = fetch_friend_ids(&state.pool, caller).await?;
    let friends_ms = elapsed_ms(t);

    let t = Instant::now();
    let (mut near, snapshot_at) = get_map_near(
        &state.pool,
        params.lat,
        params.lng,
        inner,
        outer,
        caller,
        &friends,
    )
    .await?;
    let near_ms = elapsed_ms(t);

    let mut far_ms = None;
    let far = if inner == 0.0 {
        let far_cell_strs = lat_lng_to_cells(
            params.lat,
            params.lng,
            h3o::Resolution::Nine,
            MAP_FAR_RADIUS_M,
        )?;

        let t = Instant::now();
        let by_cell = get_map_far(&state.pool, &far_cell_strs, &friends).await?;
        far_ms = Some(elapsed_ms(t));
        let cells = by_cell
            .into_iter()
            .map(|(cell, agg)| {
                Ok(FarCell {
                    cell_id: cell_id_to_u64(&cell)?,
                    pulse: agg.pulse,
                    patina: agg.patina,
                    friend_ids: agg.friend_ids,
                })
            })
            .collect::<Result<Vec<_>, AppError>>()?;
        Some(cells)
    } else {
        None
    };

    let bytes = encode_map(params.lat, params.lng, snapshot_at, &mut near, far);
    let mut res = ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response();
    res.extensions_mut().insert(MapPhaseTimings {
        friends_ms,
        near_ms,
        far_ms,
    });
    Ok(res)
}

/// Unified map-state delta: near-point and far-cell changes since the client's last snapshot,
/// encoded as a tagged-section binary payload (version 5) — see [`encode_map_delta`]. Open to guests.
///
/// A refresh is a banded sweep. The first call (`inner == 0`) carries the movement removals plus the
/// far reconciliation (`FAR_CELLS` + `REMOVED_CELLS`); mid-sweep band calls carry near additions
/// only; the anchor call (`outer` at the readable radius) carries the content upserts and tombstones.
/// Filtering is parked, matching `/map`. The client keeps the first call's `base_time` as its next
/// `since`.
#[utoipa::path(
    get,
    path = "/map/delta",
    tag = "Map",
    params(MapDeltaQuery),
    responses(
        (status = 200, description = "Near + far delta (binary)", content_type = "application/octet-stream"),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn map_delta(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<MapDeltaQuery>,
) -> Result<impl IntoResponse, AppError> {
    validate_coords(params.lat, params.lng)?;
    validate_coords(params.prev_lat, params.prev_lng)?;
    let outer = params
        .outer
        .unwrap_or(READABLE_RADIUS_M)
        .min(READABLE_RADIUS_M);
    let inner = params.inner.unwrap_or(0.0);
    if inner < 0.0 || inner >= outer {
        return Err(AppError::BadRequest(
            "inner must be >= 0 and < outer".into(),
        ));
    }

    // One friend prefetch shared by both layers.
    let t = Instant::now();
    let friends = fetch_friend_ids(&state.pool, caller).await?;
    let friends_ms = elapsed_ms(t);

    let t = Instant::now();
    let (mut upserts, mut removed, snapshot_at) = get_map_near_delta(
        &state.pool,
        params.lat,
        params.lng,
        params.prev_lat,
        params.prev_lng,
        inner,
        outer,
        params.since,
        caller,
        &friends,
    )
    .await?;
    let near_ms = elapsed_ms(t);

    // Far reconciliation rides the first (inner == 0) call only.
    let mut far_ms = None;
    let (far, removed_cells) = if inner == 0.0 {
        let t = Instant::now();
        let (cells, removed_cells) = get_map_far_delta(
            &state.pool,
            params.lat,
            params.lng,
            params.prev_lat,
            params.prev_lng,
            params.since,
            &friends,
        )
        .await?;
        far_ms = Some(elapsed_ms(t));
        (Some(cells), Some(removed_cells))
    } else {
        (None, None)
    };

    let bytes = encode_map_delta(
        params.lat,
        params.lng,
        snapshot_at,
        &mut upserts,
        removed.as_deref_mut(),
        far,
        removed_cells,
    );
    let mut res = ([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response();
    res.extensions_mut().insert(MapPhaseTimings {
        friends_ms,
        near_ms,
        far_ms,
    });
    Ok(res)
}

/// Unified map-state value-update poll: near score changes plus far pulse/patina/friend
/// reconciliation since the client's last poll, encoded as a tagged-section binary payload
/// (version 6) — see [`encode_map_stats`]. Open to guests.
///
/// This is the frequent stationary poll — it changes *values* under content the client already
/// holds, never *membership* (that's `/map/delta`'s job). Every section is omitted when there's
/// nothing to report, so the common empty poll is a near-minimal response.
#[utoipa::path(
    get,
    path = "/map/stats",
    tag = "Map",
    params(MapStatsQuery),
    responses(
        (status = 200, description = "Near + far value updates (binary)", content_type = "application/octet-stream"),
        (status = 400, description = "Invalid params"),
        (status = 401, description = "Malformed or expired token"),
    )
)]
async fn map_stats(
    State(state): State<AppState>,
    caller: Caller,
    Query(params): Query<MapStatsQuery>,
) -> Result<impl IntoResponse, AppError> {
    validate_coords(params.lat, params.lng)?;

    let friends = fetch_friend_ids(&state.pool, caller).await?;
    let (mut near, far, removed_cells, snapshot_at) = get_map_stats(
        &state.pool,
        params.lat,
        params.lng,
        params.since,
        caller,
        &friends,
    )
    .await?;

    let bytes = encode_map_stats(&mut near, far, removed_cells, snapshot_at);
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}

/// Friend-relationship resync: one author's posts re-anchored against the caller's current
/// position and friend list, encoded with the `/map/delta` v5 encoder. Auth required — a
/// guest has no relationships to resync. Out of band from the delta poll: the response's
/// `base_time` must never be adopted as `since`.
#[utoipa::path(
    get,
    path = "/map/friend",
    tag = "Map",
    params(MapFriendQuery),
    responses(
        (status = 200, description = "Near + far resync for one author (binary)", content_type = "application/octet-stream"),
        (status = 400, description = "Invalid params, or user_id is the caller"),
        (status = 401, description = "Unauthorized"),
    )
)]
async fn map_friend(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<MapFriendQuery>,
) -> Result<impl IntoResponse, AppError> {
    validate_coords(params.lat, params.lng)?;
    if params.user_id == auth.user_id {
        return Err(AppError::BadRequest(
            "user_id must not be the caller".into(),
        ));
    }

    let friends = fetch_friend_ids(&state.pool, Caller::User(auth.user_id)).await?;
    let (mut near, mut removed, far, removed_cells, snapshot_at) = get_map_friend_resync(
        &state.pool,
        params.lat,
        params.lng,
        auth.user_id,
        params.user_id,
        &friends,
    )
    .await?;

    let bytes = encode_map_delta(
        params.lat,
        params.lng,
        snapshot_at,
        &mut near,
        removed.as_deref_mut(),
        Some(far),
        Some(removed_cells),
    );
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}
