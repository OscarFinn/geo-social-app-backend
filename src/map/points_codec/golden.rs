//! Golden test vectors for the `/map`, `/map/delta`, and `/map/stats` binary payloads.
//!
//! Each [`GoldenFixture`] pairs the exact bytes a real encoder produces with a JSON *sidecar* of the
//! values a correct decoder must recover from those bytes. The `gen_codec_fixtures` binary writes
//! both halves to `tests/fixtures/codec/`, they're committed, and the Flutter client vendors the same
//! files to drive its Dart decode tests. Nothing here is served at runtime — this is a frozen
//! contract shared across two repositories, in the spirit of a crypto known-answer test.
//!
//! The sidecar is the decoder's *output*, not the encoder's input: lat/lng are re-projected and
//! reconstructed with the same IEEE ops the client runs (`base + off / scale`), so a golden test
//! asserts exact `f64` equality across the wire rather than masking quantisation drift. `null` means
//! the section was absent from the wire; `[]` means it was present with count 0 — the sidecar carries
//! that presence distinction as part of the contract.

use super::{FarCell, NearPoint, encode_map, encode_map_delta, encode_map_stats};
use crate::codec::geo;
use crate::map::points_codec::{PointStats, delta_seconds};
use crate::posts::db::READABLE_RADIUS_M;
use crate::posts::models::PostType;
use crate::posts::models::Visibility;
use chrono::TimeZone;
use chrono::{DateTime, Duration, Utc};
use serde_json::json;
use uuid::Uuid;

// A standard northern-hemisphere base (e.g., London)
const BASE_LAT: f64 = 51.5074;
const BASE_LNG: f64 = -0.1278;

// A standard southern-hemisphere base for testing cos-correction (e.g., Sydney)
const SOUTH_LAT: f64 = -33.8688;
const SOUTH_LNG: f64 = 151.2093;

/// One golden vector: the encoder's exact `bytes` and the `expected` decoded sidecar the client must
/// reproduce from them, keyed by `name` (the `<name>.bin` / `<name>.json` file stem).
pub struct GoldenFixture {
    pub name: &'static str,
    pub bytes: Vec<u8>,
    pub expected: serde_json::Value,
}

/// Every golden vector, in a stable order. Consumed by the `gen_codec_fixtures` binary (to write the
/// files) and by the `codec_fixtures` regeneration test (to assert the committed files still match).
pub fn all_fixtures() -> Vec<GoldenFixture> {
    vec![
        map_v4_basic(),
        map_v4_single_point(),
        map_v4_empty(),
        map_v4_inner_band(),
        map_v4_rim_offsets(),
        map_v4_friend_tail(),
        delta_v5_first_call(),
        delta_v5_mid_band(),
        delta_v5_anchor(),
        delta_v5_present_empty(),
        stats_v6_quiet(),
        stats_v6_scores_only(),
        stats_v6_full(),
    ]
}

/// A fixed UUID from a small integer, so fixture ids are stable and their sort order predictable.
fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// The one snapshot instant every fixture encodes against; whole seconds, so it round-trips exactly
/// through the `i64` header and the `publishedAtUnix` deltas.
fn base_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
}

/// Builds the expected decoded sidecar for one payload — the values a correct decoder recovers from
/// the wire, not the raw encode inputs.
///
/// Each section argument is `None` when that section is absent from the wire (sidecar: `null`) and
/// `Some(slice)` when present (sidecar: an array, possibly empty). The decode-faithful details:
///
/// - **Positions** are re-projected through [`geo::project`] then reconstructed as `base + off / scale`
///   — the same `f64` arithmetic the client performs — so equality is exact, not approximate.
/// - **`publishedAtUnix`** is `base_time - pub_delta` in whole seconds; **`baseTime`** is the header's
///   unix timestamp, matching the `i64` on the wire (not an RFC3339 string).
/// - **Cell ids** are lowercase hex: an H3 res-9 id exceeds 2^53, so a JSON *number* would lose
///   precision once the client parses it.
/// - **Wire order**: `near` and `removed_points` are sorted in place by their encoders before we read
///   them here, so they arrive ordered. `far` and `removed_cells` are consumed by value, so we re-sort
///   our view by ascending `cell_id` to match the encoder rather than trusting the caller to author
///   them sorted.
#[allow(clippy::too_many_arguments)]
fn build_sidecar(
    endpoint: &str,
    version: u8,
    base_lat: Option<f64>,
    base_lng: Option<f64>,
    base_time: DateTime<Utc>,
    near: Option<&[NearPoint]>,
    far: Option<&[FarCell]>,
    point_stats: Option<&[PointStats]>,
    removed_points: Option<&[Uuid]>,
    removed_cells: Option<&[u64]>,
) -> serde_json::Value {
    let base_time_unix = base_time.timestamp();

    let expected_header = if let (Some(b_lat), Some(b_lng)) = (base_lat, base_lng) {
        let (lat_scale, lng_scale) = geo::scales_for(READABLE_RADIUS_M, b_lat);
        json!({
            "baseLat": b_lat,
            "baseLng": b_lng,
            "latScale": lat_scale,
            "lngScale": lng_scale,
            "baseTime": base_time_unix,
        })
    } else {
        json!({
            "baseTime": base_time_unix
        })
    };

    let expected_near = match (near, base_lat, base_lng) {
        (None, _, _) => serde_json::Value::Null,
        (Some(slice), Some(b_lat), Some(b_lng)) => {
            let (lat_scale, lng_scale) = geo::scales_for(READABLE_RADIUS_M, b_lat);
            json!(
                slice
                    .iter()
                    .map(|p| {
                        let (lat_off, lng_off) =
                            geo::project(p.lat, p.lng, b_lat, b_lng, lat_scale, lng_scale);
                        let expected_lat = b_lat + (lat_off as f64 / lat_scale);
                        let expected_lng = b_lng + (lng_off as f64 / lng_scale);
                        let expected_time =
                            base_time_unix - delta_seconds(base_time, p.published_at) as i64;
                        {
                            json!({
                                "id": p.id,
                                "lat": expected_lat,
                                "lng": expected_lng,
                                "score": p.score,
                                "publishedAtUnix": expected_time,
                                "isFriend": p.is_friend,
                                "isOwn": p.is_own,
                                "visibility": p.visibility,
                                "postType": p.post_type,
                            })
                        }
                    })
                    .collect::<Vec<_>>()
            )
        }
        (Some(_), _, _) => unreachable!("Near points but no coords"),
    };

    let expected_far = match far {
        None => serde_json::Value::Null,
        Some(slice) => {
            let mut cells: Vec<&FarCell> = slice.iter().collect();
            cells.sort_by_key(|c| c.cell_id);
            json!(
                cells.iter().map(|fc| {
                    json!({
                        "cellId": format!("{:x}", fc.cell_id),
                        "pulse": fc.pulse,
                        "patina": fc.patina,
                        "friendIds": fc.friend_ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
                    })
                })
            .collect::<Vec<_>>())
        }
    };

    let expected_stats = match point_stats {
        None => serde_json::Value::Null,
        Some(slice) => {
            json!(
                slice
                    .iter()
                    .map(|s| {
                        json!({
                            "id": s.id,
                            "score": s.score,
                        })
                    })
                    .collect::<Vec<_>>()
            )
        }
    };

    let expected_removed_points = match removed_points {
        None => serde_json::Value::Null,
        Some(slice) => json!(slice),
    };

    let expected_removed_cells = match removed_cells {
        None => serde_json::Value::Null,
        Some(slice) => {
            let mut cells = slice.to_vec();
            cells.sort_unstable();
            json!(
                cells
                    .iter()
                    .map(|&cell_id| format!("{:x}", cell_id))
                    .collect::<Vec<_>>()
            )
        }
    };

    json!({
        "endpoint": endpoint,
        "version": version,
        "header": expected_header,
        "nearPoints": expected_near,
        "farCells": expected_far,
        "pointStats": expected_stats,
        "removedPoints": expected_removed_points,
        "removedCells": expected_removed_cells,
    })
}

// ── /map (v4) fixtures ──────────────────────────────────────────────────────

/// Several near points spanning the visibility/post-type/flag combinations, with a negative score and
/// a southern-hemisphere base (exercising the cos-correction), plus three friend-bearing far cells.
fn map_v4_basic() -> GoldenFixture {
    let mut near = vec![
        NearPoint {
            id: id(1),
            lat: SOUTH_LAT + 0.001,
            lng: SOUTH_LNG + 0.001,
            score: 10,
            published_at: base_time() - Duration::seconds(100),
            is_friend: true,
            is_own: false,
            visibility: Visibility::Public,
            post_type: PostType::Camera,
        },
        NearPoint {
            id: id(2),
            lat: SOUTH_LAT - 0.002,
            lng: SOUTH_LNG + 0.001,
            score: -5,
            published_at: base_time() - Duration::seconds(200),
            is_friend: false,
            is_own: true,
            visibility: Visibility::Friends,
            post_type: PostType::Album,
        },
        NearPoint {
            id: id(3),
            lat: SOUTH_LAT + 0.000,
            lng: SOUTH_LNG - 0.003,
            score: 0,
            published_at: base_time() - Duration::seconds(300),
            is_friend: true,
            is_own: true,
            visibility: Visibility::Private,
            post_type: PostType::TextOnly,
        },
    ];

    let far = Some(vec![
        FarCell {
            cell_id: 0x89283082803ffff,
            pulse: 128,
            patina: 10,
            friend_ids: vec![id(10)],
        },
        FarCell {
            cell_id: 0x89283082807ffff,
            pulse: 255,
            patina: 0,
            friend_ids: vec![id(11), id(12)],
        },
        FarCell {
            cell_id: 0x8928308280bffff,
            pulse: 0,
            patina: 255,
            friend_ids: vec![id(13)],
        },
    ]);

    let bytes = encode_map(SOUTH_LAT, SOUTH_LNG, base_time(), &mut near, far.clone());
    let expected = build_sidecar(
        "/map",
        4,
        Some(SOUTH_LAT),
        Some(SOUTH_LNG),
        base_time(),
        Some(&near),
        far.as_deref(),
        None,
        None,
        None,
    );
    GoldenFixture {
        name: "map_v4_basic",
        bytes,
        expected,
    }
}

/// One near point and one far cell — the single-row case for every column.
fn map_v4_single_point() -> GoldenFixture {
    let mut near = vec![NearPoint {
        id: id(1),
        lat: BASE_LAT + 0.001,
        lng: BASE_LNG + 0.001,
        score: 5,
        published_at: base_time() - Duration::seconds(50),
        is_friend: false,
        is_own: false,
        visibility: Visibility::Public,
        post_type: PostType::Camera,
    }];
    let far = Some(vec![FarCell {
        cell_id: 0x89283082803ffff,
        pulse: 10,
        patina: 20,
        friend_ids: vec![],
    }]);

    let bytes = encode_map(BASE_LAT, BASE_LNG, base_time(), &mut near, far.clone());
    let expected = build_sidecar(
        "/map",
        4,
        Some(BASE_LAT),
        Some(BASE_LNG),
        base_time(),
        Some(&near),
        far.as_deref(),
        None,
        None,
        None,
    );
    GoldenFixture {
        name: "map_v4_single_point",
        bytes,
        expected,
    }
}
/// Zero near points and a far section present with count 0 — both arrays empty, not null.
fn map_v4_empty() -> GoldenFixture {
    let mut near = vec![];
    let far = Some(vec![]);
    let bytes = encode_map(BASE_LAT, BASE_LNG, base_time(), &mut near, far.clone());
    let expected = build_sidecar(
        "/map",
        4,
        Some(BASE_LAT),
        Some(BASE_LNG),
        base_time(),
        Some(&near),
        far.as_deref(),
        None,
        None,
        None,
    );
    GoldenFixture {
        name: "map_v4_empty",
        bytes,
        expected,
    }
}
/// An inner-band expansion call: `far` is `None`, so `farCells` is null — no invented empty grid.
fn map_v4_inner_band() -> GoldenFixture {
    let mut near = vec![NearPoint {
        id: id(1),
        lat: BASE_LAT + 0.001,
        lng: BASE_LNG + 0.001,
        score: 5,
        published_at: base_time() - Duration::seconds(50),
        is_friend: false,
        is_own: false,
        visibility: Visibility::Public,
        post_type: PostType::Camera,
    }];
    let far = None; // Omitted!
    let bytes = encode_map(BASE_LAT, BASE_LNG, base_time(), &mut near, far.clone());
    let expected = build_sidecar(
        "/map",
        4,
        Some(BASE_LAT),
        Some(BASE_LNG),
        base_time(),
        Some(&near),
        far.as_deref(),
        None,
        None,
        None,
    );
    GoldenFixture {
        name: "map_v4_inner_band",
        bytes,
        expected,
    }
}
/// Points near the rim in all four quadrants — the large ±`i16` offsets, both signs on each axis.
fn map_v4_rim_offsets() -> GoldenFixture {
    let offset = 0.0045; // ~500m
    let mut near = vec![
        NearPoint {
            id: id(1),
            lat: BASE_LAT + offset,
            lng: BASE_LNG + offset,
            score: 0,
            published_at: base_time(),
            is_friend: false,
            is_own: false,
            visibility: Visibility::Public,
            post_type: PostType::Camera,
        },
        NearPoint {
            id: id(2),
            lat: BASE_LAT + offset,
            lng: BASE_LNG - offset,
            score: 0,
            published_at: base_time(),
            is_friend: false,
            is_own: false,
            visibility: Visibility::Public,
            post_type: PostType::Camera,
        },
        NearPoint {
            id: id(3),
            lat: BASE_LAT - offset,
            lng: BASE_LNG + offset,
            score: 0,
            published_at: base_time(),
            is_friend: false,
            is_own: false,
            visibility: Visibility::Public,
            post_type: PostType::Camera,
        },
        NearPoint {
            id: id(4),
            lat: BASE_LAT - offset,
            lng: BASE_LNG - offset,
            score: 0,
            published_at: base_time(),
            is_friend: false,
            is_own: false,
            visibility: Visibility::Public,
            post_type: PostType::Camera,
        },
    ];
    let far = Some(vec![]);
    let bytes = encode_map(BASE_LAT, BASE_LNG, base_time(), &mut near, far.clone());
    let expected = build_sidecar(
        "/map",
        4,
        Some(BASE_LAT),
        Some(BASE_LNG),
        base_time(),
        Some(&near),
        far.as_deref(),
        None,
        None,
        None,
    );
    GoldenFixture {
        name: "map_v4_rim_offsets",
        bytes,
        expected,
    }
}
/// Friend counts `[0, 3, 1, 0]` across four cells — the CSR tail with an empty first and empty last
/// slice, proving the prefix offsets stay aligned around empty runs.
fn map_v4_friend_tail() -> GoldenFixture {
    let mut near = vec![];
    let far = Some(vec![
        FarCell {
            cell_id: 0x89283082803ffff,
            pulse: 0,
            patina: 0,
            friend_ids: vec![],
        }, // 0
        FarCell {
            cell_id: 0x89283082807ffff,
            pulse: 0,
            patina: 0,
            friend_ids: vec![id(20), id(21), id(22)],
        }, // 3
        FarCell {
            cell_id: 0x8928308280bffff,
            pulse: 0,
            patina: 0,
            friend_ids: vec![id(23)],
        }, // 1
        FarCell {
            cell_id: 0x8928308280fffff,
            pulse: 0,
            patina: 0,
            friend_ids: vec![],
        }, // 0
    ]);
    let bytes = encode_map(BASE_LAT, BASE_LNG, base_time(), &mut near, far.clone());
    let expected = build_sidecar(
        "/map",
        4,
        Some(BASE_LAT),
        Some(BASE_LNG),
        base_time(),
        Some(&near),
        far.as_deref(),
        None,
        None,
        None,
    );
    GoldenFixture {
        name: "map_v4_friend_tail",
        bytes,
        expected,
    }
}

// ── /map/delta (v5) fixtures ────────────────────────────────────────────────

/// A first delta call carrying every section: near upserts, removed points, far cells, removed cells.
fn delta_v5_first_call() -> GoldenFixture {
    let mut near = vec![NearPoint {
        id: id(1),
        lat: BASE_LAT + 0.001,
        lng: BASE_LNG,
        score: 0,
        published_at: base_time(),
        is_friend: true,
        is_own: false,
        visibility: Visibility::Public,
        post_type: PostType::Camera,
    }];
    let mut removed_points = Some(vec![id(2), id(3)]);
    let far = Some(vec![FarCell {
        cell_id: 0x89283082803ffff,
        pulse: 100,
        patina: 100,
        friend_ids: vec![],
    }]);
    let removed_cells = Some(vec![0x89283082807ffff]);
    let bytes = encode_map_delta(
        BASE_LAT,
        BASE_LNG,
        base_time(),
        &mut near,
        removed_points.as_deref_mut(),
        far.clone(),
        removed_cells.clone(),
    );
    let expected = build_sidecar(
        "/map/delta",
        5,
        Some(BASE_LAT),
        Some(BASE_LNG),
        base_time(),
        Some(&near),
        far.as_deref(),
        None,
        removed_points.as_deref(),
        removed_cells.as_deref(),
    );
    GoldenFixture {
        name: "delta_v5_first_call",
        bytes,
        expected,
    }
}
/// A mid-sweep band call: `NEAR_POINTS` only, every other section absent (null).
fn delta_v5_mid_band() -> GoldenFixture {
    let mut near = vec![NearPoint {
        id: id(1),
        lat: BASE_LAT + 0.001,
        lng: BASE_LNG,
        score: 0,
        published_at: base_time(),
        is_friend: true,
        is_own: false,
        visibility: Visibility::Public,
        post_type: PostType::Camera,
    }];
    let mut removed_points: Option<Vec<Uuid>> = None;
    let far = None;
    let removed_cells = None;
    let bytes = encode_map_delta(
        BASE_LAT,
        BASE_LNG,
        base_time(),
        &mut near,
        removed_points.as_deref_mut(),
        far.clone(),
        removed_cells.clone(),
    );
    let expected = build_sidecar(
        "/map/delta",
        5,
        Some(BASE_LAT),
        Some(BASE_LNG),
        base_time(),
        Some(&near),
        far.as_deref(),
        None,
        removed_points.as_deref(),
        removed_cells.as_deref(),
    );
    GoldenFixture {
        name: "delta_v5_mid_band",
        bytes,
        expected,
    }
}
/// The content anchor call: near upserts plus removed points, but both far sections absent (null).
fn delta_v5_anchor() -> GoldenFixture {
    let mut near = vec![NearPoint {
        id: id(1),
        lat: BASE_LAT + 0.001,
        lng: BASE_LNG,
        score: 0,
        published_at: base_time(),
        is_friend: true,
        is_own: false,
        visibility: Visibility::Public,
        post_type: PostType::Camera,
    }];
    let mut removed_points = Some(vec![id(4)]);
    let far = None;
    let removed_cells = None;
    let bytes = encode_map_delta(
        BASE_LAT,
        BASE_LNG,
        base_time(),
        &mut near,
        removed_points.as_deref_mut(),
        far.clone(),
        removed_cells.clone(),
    );
    let expected = build_sidecar(
        "/map/delta",
        5,
        Some(BASE_LAT),
        Some(BASE_LNG),
        base_time(),
        Some(&near),
        far.as_deref(),
        None,
        removed_points.as_deref(),
        removed_cells.as_deref(),
    );
    GoldenFixture {
        name: "delta_v5_anchor",
        bytes,
        expected,
    }
}
/// `REMOVED_POINTS` present with count 0 — pins `[]` (present, nothing removed) vs `null` (absent).
fn delta_v5_present_empty() -> GoldenFixture {
    let mut near = vec![];
    let mut removed_points = Some(vec![]);
    let far = None;
    let removed_cells = None;
    let bytes = encode_map_delta(
        BASE_LAT,
        BASE_LNG,
        base_time(),
        &mut near,
        removed_points.as_deref_mut(),
        far.clone(),
        removed_cells.clone(),
    );
    let expected = build_sidecar(
        "/map/delta",
        5,
        Some(BASE_LAT),
        Some(BASE_LNG),
        base_time(),
        Some(&near),
        far.as_deref(),
        None,
        removed_points.as_deref(),
        removed_cells.as_deref(),
    );
    GoldenFixture {
        name: "delta_v5_present_empty",
        bytes,
        expected,
    }
}

// ── /map/stats (v6) fixtures ────────────────────────────────────────────────

/// A quiet poll: the 9-byte header and zero sections — every section null.
fn stats_v6_quiet() -> GoldenFixture {
    let mut stats = vec![];
    let far = vec![];
    let removed_cells = vec![];
    let bytes = encode_map_stats(&mut stats, far, removed_cells, base_time());
    let expected = build_sidecar(
        "/map/stats",
        6,
        None,
        None,
        base_time(),
        None,
        None,
        None,
        None,
        None,
    );
    GoldenFixture {
        name: "stats_v6_quiet",
        bytes,
        expected,
    }
}
/// `POINT_STATS` only — score updates with no far reconciliation.
fn stats_v6_scores_only() -> GoldenFixture {
    let mut stats = vec![
        PointStats {
            id: id(1),
            score: 42,
        },
        PointStats {
            id: id(2),
            score: -10,
        },
    ];
    let far = vec![];
    let removed_cells = vec![];
    let bytes = encode_map_stats(&mut stats, far.clone(), removed_cells.clone(), base_time());
    let expected = build_sidecar(
        "/map/stats",
        6,
        None,
        None,
        base_time(),
        None,
        None,
        Some(&stats),
        None,
        None,
    );
    GoldenFixture {
        name: "stats_v6_scores_only",
        bytes,
        expected,
    }
}
/// All three stats sections together: `POINT_STATS`, far upserts, and removed cells.
fn stats_v6_full() -> GoldenFixture {
    let mut stats = vec![PointStats {
        id: id(1),
        score: 5,
    }];
    let far = vec![FarCell {
        cell_id: 0x89283082803ffff,
        pulse: 255,
        patina: 0,
        friend_ids: vec![],
    }];
    let removed_cells = vec![0x8928308280bffff, 0x8928308280fffff];
    let bytes = encode_map_stats(&mut stats, far.clone(), removed_cells.clone(), base_time());
    let expected = build_sidecar(
        "/map/stats",
        6,
        None,
        None,
        base_time(),
        None,
        Some(&far),
        Some(&stats),
        None,
        Some(&removed_cells),
    );
    GoldenFixture {
        name: "stats_v6_full",
        bytes,
        expected,
    }
}
