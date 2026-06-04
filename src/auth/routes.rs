use axum::{extract::State, Json};
use utoipa_axum::{router::OpenApiRouter, routes};
use crate::{
    auth::{
        db::{find_user_by_email, insert_user},
        jwt::encode_token,
        models::{AuthResponse, LoginRequest, RegisterRequest},
        password::{hash_password, verify_password},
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
    let token = encode_token(user_id, &state.config.jwt_secret)?;
    Ok(Json(AuthResponse { token, user_id }))
}

/// Authenticate with email and password, receive a JWT.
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
    let token = encode_token(user.id, &state.config.jwt_secret)?;
    Ok(Json(AuthResponse { token, user_id: user.id }))
}
