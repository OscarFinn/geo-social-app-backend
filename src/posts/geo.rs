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

/// Cells whose **entire** hex lies within `radius_m` of the point — the set the near layer has
/// fully covered, which the far (discovery) layer subtracts so the two never double-count.
///
/// A cell is absorbed only when `distance(point, cell_centroid) + circumradius ≤ radius_m`. By the
/// triangle inequality that guarantees every vertex is inside, so the test never *falsely* absorbs a
/// straddling cell — such a cell stays in the far layer and the far layer never develops holes. It's
/// conservative in the safe direction (may keep a cell that's marginally inside; never drops one
/// that isn't). Using the true `circumradius` (max centre-to-vertex distance, ~constant per
/// resolution, computed once from the centre cell) keeps it nearly as tight as an exact all-vertex
/// test while touching only each candidate's centroid, not its full boundary. When `radius_m` is
/// smaller than a cell, even the centre fails and the set is empty — correct: nothing is absorbed
/// yet. Returns cell-id strings, matching [`lat_lng_to_cells`] and the `posts.h3_r9` column.
pub(crate) fn fully_absorbed_cells(
    lat: f64,
    lng: f64,
    resolution: Resolution,
    radius_m: f64,
) -> Result<Vec<String>, AppError> {
    let ll = LatLng::new(lat, lng)
        .map_err(|_| AppError::BadRequest("invalid coordinates".into()))?;
    let center = ll.to_cell(resolution);
    let cell_size_m = center.area_m2().sqrt();
    let center_centroid = LatLng::from(center);
    let circumradius = center
        .boundary()
        .iter()
        .map(|v| center_centroid.distance_m(*v))
        .fold(0.0_f64, f64::max);
    // Any cell within this grid distance could plausibly be absorbed; the circle test decides.
    let k = (radius_m / cell_size_m).ceil() as u32;
    Ok(center
        .grid_disk::<Vec<_>>(k)
        .into_iter()
        .filter(|c: &CellIndex| ll.distance_m(LatLng::from(*c)) + circumradius <= radius_m)
        .map(|c| c.to_string())
        .collect())
}

pub fn h3_cells(lat: f64, lng: f64) -> Result<String, AppError> {
    let ll = LatLng::new(lat, lng)
        .map_err(|_| AppError::BadRequest("invalid coordinates".into()))?;
    Ok(ll.to_cell(Resolution::Nine).to_string())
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

    // ── fully_absorbed_cells ──────────────────────────────────────────────────

    #[test]
    fn fully_absorbed_empty_when_radius_smaller_than_a_cell() {
        // 100 m is well under an r9 cell's circumradius (~170 m), so even the centre cell can't be
        // fully inside — nothing is absorbed.
        let cells = fully_absorbed_cells(LAT, LNG, Resolution::Nine, 100.0).unwrap();
        assert!(cells.is_empty(), "expected empty, got {}", cells.len());
    }

    #[test]
    fn fully_absorbed_is_a_subset_of_the_covering_set() {
        // Every absorbed cell has all vertices within the radius, so it must also appear in the
        // (superset) covering set for the same radius.
        let absorbed: std::collections::HashSet<String> =
            fully_absorbed_cells(LAT, LNG, Resolution::Nine, 800.0).unwrap().into_iter().collect();
        let covering: std::collections::HashSet<String> =
            lat_lng_to_cells(LAT, LNG, Resolution::Nine, 800.0).unwrap().into_iter().collect();
        assert!(!absorbed.is_empty());
        assert!(absorbed.is_subset(&covering));
    }

    #[test]
    fn fully_absorbed_grows_with_radius() {
        let small = fully_absorbed_cells(LAT, LNG, Resolution::Nine, 500.0).unwrap();
        let large = fully_absorbed_cells(LAT, LNG, Resolution::Nine, 2000.0).unwrap();
        assert!(large.len() > small.len());
    }
}
