//! Coordinate quantisation for binary payloads: lat/lng to `i16` offsets from a disc centre.

const M_PER_DEG_LAT: f64 = 111_320.0;

/// Usable `i16` half-range for offsets, below `i16::MAX` so a point at the geodesic disc edge
/// cannot exceed the range once projected onto the flat grid.
const I16_SAFE_RANGE: f64 = 31_000.0;

/// Offset units per degree of latitude, sized so a `radius_m` disc fits within [`I16_SAFE_RANGE`].
pub fn lat_scale_for(radius_m: f64) -> f64 {
    let radius_deg = radius_m / M_PER_DEG_LAT;
    I16_SAFE_RANGE / radius_deg
}

/// `(lat_scale, lng_scale)` for a disc centred at `base_lat`. The lng scale is `cos(base_lat)`
/// corrected so the offsets cover equal distance in metres on both axes.
pub fn scales_for(radius_m: f64, base_lat: f64) -> (f64, f64) {
    let lat_scale = lat_scale_for(radius_m);
    let lng_scale = lat_scale * base_lat.to_radians().cos();
    (lat_scale, lng_scale)
}

/// Quantises an absolute lat/lng to `i16` offsets from the disc centre. Saturates on overflow
/// rather than wrapping.
pub fn project(
    lat: f64,
    lng: f64,
    base_lat: f64,
    base_lng: f64,
    lat_scale: f64,
    lng_scale: f64,
) -> (i16, i16) {
    let lat_off = ((lat - base_lat) * lat_scale).round();
    let lng_off = ((lng - base_lng) * lng_scale).round();
    (saturate_i16(lat_off), saturate_i16(lng_off))
}

fn saturate_i16(v: f64) -> i16 {
    v.clamp(i16::MIN as f64, i16::MAX as f64) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_keeps_500m_disc_inside_the_safe_range() {
        let (lat_scale, _) = scales_for(500.0, 51.5);
        let rim_off = (500.0 / M_PER_DEG_LAT) * lat_scale;
        assert!(rim_off <= I16_SAFE_RANGE, "rim offset {rim_off} exceeded safe range");
        let precision_m = M_PER_DEG_LAT / lat_scale;
        assert!(precision_m < 0.02, "precision {precision_m}m too coarse");
    }

    #[test]
    fn longitude_scale_is_cosine_corrected() {
        let (lat_scale, lng_scale) = scales_for(500.0, 60.0);
        let ratio = lng_scale / lat_scale;
        assert!((ratio - 0.5).abs() < 0.01, "cos(60°) correction wrong: {ratio}");
    }

    #[test]
    fn project_saturates_instead_of_wrapping() {
        let (lat_scale, lng_scale) = scales_for(500.0, 0.0);
        let (lat_off, _) = project(0.05, 0.0, 0.0, 0.0, lat_scale, lng_scale);
        assert_eq!(lat_off, i16::MAX);
        let (lat_off_neg, _) = project(-0.05, 0.0, 0.0, 0.0, lat_scale, lng_scale);
        assert_eq!(lat_off_neg, i16::MIN);
    }

    #[test]
    fn project_round_trips_within_quantum() {
        let (base_lat, base_lng) = (51.5074, -0.1278);
        let (lat_scale, lng_scale) = scales_for(500.0, base_lat);
        let (lat, lng) = (51.5080, -0.1270);
        let (lat_off, lng_off) = project(lat, lng, base_lat, base_lng, lat_scale, lng_scale);
        let back_lat = base_lat + lat_off as f64 / lat_scale;
        let back_lng = base_lng + lng_off as f64 / lng_scale;
        assert!((back_lat - lat).abs() * M_PER_DEG_LAT < 0.02);
        assert!((back_lng - lng).abs() * M_PER_DEG_LAT < 0.02);
    }
}
