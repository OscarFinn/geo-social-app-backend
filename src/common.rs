use crate::error::AppError;
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Serialize, ToSchema)]
pub struct IdResponse {
    pub id: Uuid,
}

pub fn forbidden_or_not_found(exists: bool) -> AppError {
    if exists {
        AppError::Forbidden
    } else {
        AppError::NotFound
    }
}

pub fn validate_coords(lat: f64, lng: f64) -> Result<(), AppError> {
    if !(-90.0..=90.0).contains(&lat) {
        return Err(AppError::BadRequest(
            "lat must be between -90 and 90".into(),
        ));
    }
    if !(-180.0..=180.0).contains(&lng) {
        return Err(AppError::BadRequest(
            "lng must be between -180 and 180".into(),
        ));
    }
    Ok(())
}
