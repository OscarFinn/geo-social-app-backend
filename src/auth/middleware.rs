use axum::{
    extract::FromRequestParts,
    http::{request::Parts, HeaderMap},
};
use uuid::Uuid;
use crate::{error::AppError, auth::jwt::decode_token, state::AppState};

pub struct AuthUser {
    pub user_id: Uuid,
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let token = extract_bearer_token(&parts.headers)?;
        let claims = decode_token(token, &state.config.jwt_secret)?;
        Ok(AuthUser { user_id: claims.sub })
    }
}

fn extract_bearer_token(headers: &HeaderMap) -> Result<&str, AppError> {
    let header = headers
        .get("Authorization")
        .ok_or(AppError::Unauthorized)?
        .to_str()
        .map_err(|_| AppError::Unauthorized)?;

    header
        .strip_prefix("Bearer ")
        .ok_or(AppError::Unauthorized)
}
