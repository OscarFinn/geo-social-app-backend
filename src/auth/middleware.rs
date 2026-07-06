use crate::{auth::jwt::decode_token, error::AppError, state::AppState};
use axum::{
    extract::FromRequestParts,
    http::{HeaderMap, request::Parts},
};
use uuid::Uuid;

/// A request that must be authenticated. Rejects with 401 if there is no valid bearer token.
pub struct AuthUser {
    pub user_id: Uuid,
}

/// Identity of a request that *may* be unauthenticated — used by the read endpoints that are
/// open to logged-out guests.
///
/// Modelled as an enum rather than `Option<Uuid>` deliberately: a guest is a first-class state,
/// and keeping "user identity" distinct from a future "guest identity" means a later guest-session
/// id (`Guest(Uuid)`) can never be mistaken for a user id in an ownership or friendship check —
/// only the `User` arm ever yields an id to those predicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    User(Uuid),
    Guest,
}

impl Caller {
    /// The authenticated user id, or `None` for a guest. For sites that use the id as a plain
    /// value (e.g. excluding self from a search), *not* for a visibility decision — those match
    /// on the enum directly so a guest can never take the authenticated branch.
    pub fn user_id(&self) -> Option<Uuid> {
        match self {
            Caller::User(id) => Some(*id),
            Caller::Guest => None,
        }
    }
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let token = extract_bearer_token(&parts.headers)?;
        let claims = decode_token(token, &state.config.jwt_secret)?;
        Ok(AuthUser {
            user_id: claims.sub,
        })
    }
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        resolve_caller(&parts.headers, &state.config.jwt_secret)
    }
}

/// Resolve the caller from request headers. Three distinct outcomes that must not be conflated:
/// no `Authorization` header is a guest; a valid bearer token is the user; a header that is
/// present but malformed/invalid/expired is rejected (401) rather than downgraded to a guest —
/// a client that sent a token believes it is logged in, so an expired session should surface as
/// an error to re-authenticate, not silently show a degraded guest view.
fn resolve_caller(headers: &HeaderMap, secret: &str) -> Result<Caller, AppError> {
    if headers.get("Authorization").is_none() {
        return Ok(Caller::Guest);
    }
    let token = extract_bearer_token(headers)?;
    let claims = decode_token(token, secret)?;
    Ok(Caller::User(claims.sub))
}

fn extract_bearer_token(headers: &HeaderMap) -> Result<&str, AppError> {
    let header = headers
        .get("Authorization")
        .ok_or(AppError::Unauthorized)?
        .to_str()
        .map_err(|_| AppError::Unauthorized)?;

    header.strip_prefix("Bearer ").ok_or(AppError::Unauthorized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::jwt::encode_token;
    use axum::http::HeaderValue;

    const SECRET: &str = "test-secret";

    fn headers_with(auth: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(v) = auth {
            h.insert("Authorization", HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn no_authorization_header_is_guest() {
        let caller = resolve_caller(&headers_with(None), SECRET).unwrap();
        assert_eq!(caller, Caller::Guest);
    }

    #[test]
    fn valid_bearer_token_is_user() {
        let id = Uuid::new_v4();
        let token = encode_token(id, SECRET).unwrap();
        let caller =
            resolve_caller(&headers_with(Some(&format!("Bearer {token}"))), SECRET).unwrap();
        assert_eq!(caller, Caller::User(id));
    }

    #[test]
    fn malformed_token_is_rejected_not_guest() {
        let err = resolve_caller(&headers_with(Some("Bearer not-a-jwt")), SECRET).unwrap_err();
        assert!(matches!(err, AppError::Unauthorized));
    }

    #[test]
    fn token_signed_with_other_secret_is_rejected() {
        let token = encode_token(Uuid::new_v4(), "a-different-secret").unwrap();
        let err =
            resolve_caller(&headers_with(Some(&format!("Bearer {token}"))), SECRET).unwrap_err();
        assert!(matches!(err, AppError::Unauthorized));
    }

    #[test]
    fn non_bearer_scheme_is_rejected() {
        let err = resolve_caller(&headers_with(Some("Basic abc123")), SECRET).unwrap_err();
        assert!(matches!(err, AppError::Unauthorized));
    }
}
