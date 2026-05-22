use axum::{extract::State, routing::post, Json, Router};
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

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/register", post(register))
        .route("/auth/login", post(login))
}

async fn register(
    State(state): State<AppState>,
    Json(body): Json<RegisterRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    let password_hash = hash_password(&body.password)?;
    let user_id = insert_user(&state.pool, &body.username, &body.email, &password_hash).await?;
    let token = encode_token(user_id, &state.config.jwt_secret)?;
    Ok(Json(AuthResponse { token, user_id }))
}

async fn login(
    State(state): State<AppState>,
    Json(body): Json<LoginRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    let user = find_user_by_email(&state.pool, &body.email).await?;
    verify_password(&body.password, &user.password_hash)?;
    let token = encode_token(user.id, &state.config.jwt_secret)?;
    Ok(Json(AuthResponse { token, user_id: user.id }))
}
