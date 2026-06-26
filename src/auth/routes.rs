use axum::{extract::State, Json};
use utoipa_axum::{router::OpenApiRouter, routes};
use crate::{
    auth::{
        db::{find_user_by_email, insert_user},
        jwt::{encode_token, ACCESS_TOKEN_EXPIRY_SECS},
        models::{AuthResponse, LoginRequest, LogoutRequest, RefreshRequest, RegisterRequest},
        password::{hash_password, verify_password},
        session_db::{create_session, revoke_session, rotate_session, SessionKind},
        token::{generate_refresh_token, hash_refresh_token},
    },
    error::AppError,
    state::AppState,
};

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(register))
        .routes(routes!(login))
        .routes(routes!(refresh))
        .routes(routes!(logout))
}

/// Register a new user account.
#[utoipa::path(
    post,
    path = "/auth/register",
    tag = "Auth",
    request_body = RegisterRequest,
    responses(
        (status = 200, description = "Registered successfully", body = AuthResponse),
        (status = 400, description = "Invalid input"),
        (status = 409, description = "Username or email already taken"),
    )
)]
async fn register(
    State(state): State<AppState>,
    Json(body): Json<RegisterRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    let password_hash = hash_password(&body.password)?;
    let user_id = insert_user(&state.pool, &body.username, &body.email, &password_hash).await?;

    let access_token = encode_token(user_id, &state.config.jwt_secret)?;
    let refresh_token = generate_refresh_token();
    create_session(
        &state.pool,
        user_id,
        &hash_refresh_token(&refresh_token),
        SessionKind::Persistent,
    )
    .await?;

    Ok(Json(AuthResponse {
        access_token,
        refresh_token,
        user_id,
        expires_in: ACCESS_TOKEN_EXPIRY_SECS,
    }))
}

/// Authenticate with email and password.
///
/// Pass `shared_device: true` for a short-lived session (idle timeout + hard
/// cap) suitable for a borrowed device. Omit or pass `false` for the default
/// persistent session (30-day sliding window, no absolute cap).
#[utoipa::path(
    post,
    path = "/auth/login",
    tag = "Auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Authenticated", body = AuthResponse),
        (status = 401, description = "Invalid credentials"),
    )
)]
async fn login(
    State(state): State<AppState>,
    Json(body): Json<LoginRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    let user = find_user_by_email(&state.pool, &body.email).await?;
    verify_password(&body.password, &user.password_hash)?;

    let kind = if body.shared_device.unwrap_or(false) {
        SessionKind::SharedDevice
    } else {
        SessionKind::Persistent
    };

    let access_token = encode_token(user.id, &state.config.jwt_secret)?;
    let refresh_token = generate_refresh_token();
    create_session(
        &state.pool,
        user.id,
        &hash_refresh_token(&refresh_token),
        kind,
    )
    .await?;

    Ok(Json(AuthResponse {
        access_token,
        refresh_token,
        user_id: user.id,
        expires_in: ACCESS_TOKEN_EXPIRY_SECS,
    }))
}

/// Exchange a refresh token for a new access + refresh token pair.
///
/// The submitted token is immediately spent; a fresh pair is returned.
/// Replaying a spent token signals theft and revokes the entire session family.
#[utoipa::path(
    post,
    path = "/auth/refresh",
    tag = "Auth",
    request_body = RefreshRequest,
    responses(
        (status = 200, description = "Refreshed", body = AuthResponse),
        (status = 401, description = "Unknown, expired, or already-spent token"),
    )
)]
async fn refresh(
    State(state): State<AppState>,
    Json(body): Json<RefreshRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    let old_hash = hash_refresh_token(&body.refresh_token);
    let new_refresh_token = generate_refresh_token();
    let new_hash = hash_refresh_token(&new_refresh_token);

    let user_id = rotate_session(&state.pool, &old_hash, &new_hash).await?;
    let access_token = encode_token(user_id, &state.config.jwt_secret)?;

    Ok(Json(AuthResponse {
        access_token,
        refresh_token: new_refresh_token,
        user_id,
        expires_in: ACCESS_TOKEN_EXPIRY_SECS,
    }))
}

/// Revoke the session containing the given refresh token.
///
/// All tokens in the rotation family are revoked; the user must log in again
/// on this device. Idempotent — an unknown or already-revoked token still
/// returns 200, so logout never leaks token validity.
#[utoipa::path(
    post,
    path = "/auth/logout",
    tag = "Auth",
    request_body = LogoutRequest,
    responses(
        (status = 200, description = "Logged out"),
    )
)]
async fn logout(
    State(state): State<AppState>,
    Json(body): Json<LogoutRequest>,
) -> Result<(), AppError> {
    revoke_session(&state.pool, &hash_refresh_token(&body.refresh_token)).await
}
