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

#[cfg(test)]
mod tests {
    use super::*;

    const LAT: f64 = 51.5074;
    const LNG: f64 = -0.1278;

    // ── resolution_to_column ──────────────────────────────────────────────────
    // Literal column names guard against a typo drifting from the DB schema.

    #[test]
    fn resolution_to_column_maps_each_resolution() {
        assert_eq!(resolution_to_column(9).unwrap(), "h3_r9");
        assert_eq!(resolution_to_column(10).unwrap(), "h3_r10");
        assert_eq!(resolution_to_column(11).unwrap(), "h3_r11");
        assert_eq!(resolution_to_column(12).unwrap(), "h3_r12");
        assert_eq!(resolution_to_column(13).unwrap(), "h3_r13");
        assert_eq!(resolution_to_column(14).unwrap(), "h3_r14");
    }

    #[test]
    fn resolution_to_column_rejects_out_of_range() {
        assert!(resolution_to_column(8).is_err());
        assert!(resolution_to_column(15).is_err());
    }

    // ── h3_cells ──────────────────────────────────────────────────────────────

    #[test]
    fn h3_cells_returns_six_resolutions_in_order() {
        use Resolution::*;
        let expected = [Nine, Ten, Eleven, Twelve, Thirteen, Fourteen];
        let cells = h3_cells(LAT, LNG).unwrap();
        for (s, res) in cells.iter().zip(expected) {
            let cell: CellIndex = s.parse().expect("valid H3 cell");
            assert_eq!(cell.resolution(), res);
        }
    }

    #[test]
    fn h3_cells_depend_on_coordinate_order() {
        // Guards the PostGIS POINT(lng lat) footgun: swapping the arguments must
        // change the result, proving both coordinates are used in the right roles.
        assert_ne!(h3_cells(LAT, LNG).unwrap(), h3_cells(LNG, LAT).unwrap());
    }

    #[test]
    fn h3_cells_rejects_non_finite_coordinates() {
        // h3o only rejects non-finite values; range validation (−90..90 / −180..180)
        // is the route layer's job via validate_coords, not this helper's.
        assert!(matches!(h3_cells(f64::NAN, 0.0), Err(AppError::BadRequest(_))));
    }

    // ── lat_lng_to_cells ──────────────────────────────────────────────────────

    #[test]
    fn lat_lng_to_cells_includes_centre() {
        let centre = LatLng::new(LAT, LNG).unwrap().to_cell(Resolution::Nine).to_string();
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
