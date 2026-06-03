use h3o::{CellIndex, LatLng, Resolution};
use crate::error::AppError;

pub(crate) fn lat_lng_to_cells(lat: f64, lng: f64, resolution: Resolution, radius_m: f64) -> Result<Vec<String>, AppError> {
    let ll = LatLng::new(lat, lng)
        .map_err(|_| AppError::BadRequest("invalid coordinates".into()))?;
    let center = ll.to_cell(resolution);
    let cell_size_m = center.area_m2().sqrt();
    let k = (radius_m / cell_size_m).ceil() as u32;
    Ok(center
        .grid_disk::<Vec<_>>(k)
        .into_iter()
        .map(|c: CellIndex| c.to_string())
        .collect())
}

pub(crate) fn resolution_to_column(resolution: u8) -> Result<&'static str, AppError> {
    match resolution {
        9  => Ok("h3_r9"),
        10 => Ok("h3_r10"),
        11 => Ok("h3_r11"),
        12 => Ok("h3_r12"),
        13 => Ok("h3_r13"),
        14 => Ok("h3_r14"),
        _ => Err(AppError::BadRequest("resolution must be 9–14".into())),
    }
}

pub(crate) fn haversine_m(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    const R: f64 = 6_371_000.0;
    let dlat = (lat2 - lat1).to_radians();
    let dlng = (lng2 - lng1).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlng / 2.0).sin().powi(2);
    R * 2.0 * a.sqrt().asin()
}

/// Derives H3 cell indexes at resolutions 9–14 from the given coordinates.
pub fn h3_cells(lat: f64, lng: f64) -> Result<[String; 6], AppError> {
    let ll = LatLng::new(lat, lng)
        .map_err(|_| AppError::BadRequest("invalid coordinates".into()))?;
    Ok([
        ll.to_cell(Resolution::Nine).to_string(),
        ll.to_cell(Resolution::Ten).to_string(),
        ll.to_cell(Resolution::Eleven).to_string(),
        ll.to_cell(Resolution::Twelve).to_string(),
        ll.to_cell(Resolution::Thirteen).to_string(),
        ll.to_cell(Resolution::Fourteen).to_string(),
    ])
}
