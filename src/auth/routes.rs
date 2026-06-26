use axum::{extract::State, Json};
use utoipa_axum::{router::OpenApiRouter, routes};
use crate::{
    auth::{
        db::{find_user_by_email, insert_user},
        jwt::{encode_token, ACCESS_TOKEN_EXPIRY_SECS},
        models::{AuthResponse, LoginRequest, RegisterRequest},
        password::{hash_password, verify_password},
        session_db::{create_session, SessionKind},
        token::{generate_refresh_token, hash_refresh_token},
    },
    error::AppError,
    state::AppState,
};

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(register))
        .routes(routes!(login))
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
