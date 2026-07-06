use crate::error::AppError;
use h3o::{CellIndex, LatLng, Resolution};

pub(crate) fn lat_lng_to_cells(
    lat: f64,
    lng: f64,
    resolution: Resolution,
    radius_m: f64,
) -> Result<Vec<String>, AppError> {
    let ll =
        LatLng::new(lat, lng).map_err(|_| AppError::BadRequest("invalid coordinates".into()))?;
    let center = ll.to_cell(resolution);
    let cell_size_m = center.area_m2().sqrt();
    let k = (radius_m / cell_size_m).ceil() as u32;
    Ok(center
        .grid_disk::<Vec<_>>(k)
        .into_iter()
        .map(|c: CellIndex| c.to_string())
        .collect())
}

pub fn h3_cells(lat: f64, lng: f64) -> Result<String, AppError> {
    let ll =
        LatLng::new(lat, lng).map_err(|_| AppError::BadRequest("invalid coordinates".into()))?;
    Ok(ll.to_cell(Resolution::Nine).to_string())
}

/// Parse an H3 cell-id string (as stored in `posts.h3_r9`) into its `u64` wire form. The ids come
/// from our own [`lat_lng_to_cells`]/`h3_r9` column, so a parse failure is an internal invariant
/// break, not bad user input.
pub(crate) fn cell_id_to_u64(cell: &str) -> Result<u64, AppError> {
    cell.parse::<CellIndex>()
        .map(u64::from)
        .map_err(|_| AppError::Internal(anyhow::anyhow!("invalid H3 cell '{cell}'")))
}

/// The `(lat, lng)` centroid, in degrees, of an H3 cell-id string — the inverse of the
/// coordinate→cell mapping. Lets a caller place content dead-centre of a known cell.
pub fn cell_center(cell: &str) -> Result<(f64, f64), AppError> {
    let idx: CellIndex = cell
        .parse()
        .map_err(|_| AppError::Internal(anyhow::anyhow!("invalid H3 cell '{cell}'")))?;
    let ll = LatLng::from(idx);
    Ok((ll.lat(), ll.lng()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAT: f64 = 51.5074;
    const LNG: f64 = -0.1278;

    // ── h3_cells ──────────────────────────────────────────────────────────────

    #[test]
    fn h3_cells_returns_r9_cell() {
        let cell: CellIndex = h3_cells(LAT, LNG).unwrap().parse().expect("valid H3 cell");
        assert_eq!(cell.resolution(), Resolution::Nine);
    }

    #[test]
    fn h3_cells_depend_on_coordinate_order() {
        assert_ne!(h3_cells(LAT, LNG).unwrap(), h3_cells(LNG, LAT).unwrap());
    }

    #[test]
    fn h3_cells_rejects_non_finite_coordinates() {
        assert!(matches!(
            h3_cells(f64::NAN, 0.0),
            Err(AppError::BadRequest(_))
        ));
    }

    // ── lat_lng_to_cells ──────────────────────────────────────────────────────

    #[test]
    fn lat_lng_to_cells_includes_centre() {
        let centre = LatLng::new(LAT, LNG)
            .unwrap()
            .to_cell(Resolution::Nine)
            .to_string();
        let cells = lat_lng_to_cells(LAT, LNG, Resolution::Nine, 500.0).unwrap();
        assert!(cells.contains(&centre));
    }

    #[test]
    fn lat_lng_to_cells_grows_with_radius() {
        let small = lat_lng_to_cells(LAT, LNG, Resolution::Nine, 500.0).unwrap();
        let large = lat_lng_to_cells(LAT, LNG, Resolution::Nine, 5000.0).unwrap();
        assert!(large.len() > small.len());
    }

    #[test]
    fn lat_lng_to_cells_rejects_non_finite_coordinates() {
        assert!(lat_lng_to_cells(f64::NAN, 0.0, Resolution::Nine, 500.0).is_err());
    }
}
