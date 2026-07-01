//! Binary encoding for the `/posts/points/changed`, `/posts/points/stats`, `/map`, and `/map/delta`
//! payloads.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::codec::{
    columns::ColumnWriter,
    container::{
        write_sections, Section, SECTION_FAR_CELLS, SECTION_NEAR_POINTS, SECTION_REMOVED_CELLS,
        SECTION_REMOVED_POINTS,
    },
    geo,
    time::delta_seconds,
};
use super::{db::READABLE_RADIUS_M, models::{PointStats, PostType, Visibility}};

/// A readable point fetched for the binary points payload. Omits `user_id`, which must not reach
/// the client; the four flag fields are packed into one byte by [`pack_flags`].
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct NearPoint {
    pub id: Uuid,
    pub lat: f64,
    pub lng: f64,
    pub score: i32,
    pub published_at: DateTime<Utc>,
    pub is_friend: bool,
    pub is_own: bool,
    pub visibility: Visibility,
    pub post_type: PostType,
}

/// Packs the flags byte: `bit0` is_friend, `bit1` is_own, `bits2-3` visibility, `bits4-5`
/// post_type. Two bits each for the enums, which both have three variants.
pub fn pack_flags(row: &NearPoint) -> u8 {
    let mut f = 0u8;
    if row.is_friend {
        f |= 1 << 0;
    }
    if row.is_own {
        f |= 1 << 1;
    }
    let vis: u8 = match row.visibility {
        Visibility::Public => 0,
        Visibility::Friends => 1,
        Visibility::Private => 2,
    };
    f |= vis << 2;
    let pt: u8 = match row.post_type {
        PostType::Camera => 0,
        PostType::Album => 1,
        PostType::TextOnly => 2,
    };
    f |= pt << 4;
    f
}

/// Writes the six point columns (id, lat_off, lng_off, score, pub_delta, flags) into `w` for
/// an already-sorted row slice. Shared by [`encode_points_delta`] and [`encode_map`] so the near
/// point column layout is guaranteed identical across those payloads.
fn write_point_columns(
    w: &mut ColumnWriter,
    rows: &[NearPoint],
    base_lat: f64,
    base_lng: f64,
    lat_scale: f64,
    lng_scale: f64,
    snapshot_at: DateTime<Utc>,
) {
    // id column
    w.write_column(rows, |w, r| w.write_id(r.id.as_bytes()));
    // lat_off column
    w.write_column(rows, |w, r| {
        let (lat_off, _) = geo::project(r.lat, r.lng, base_lat, base_lng, lat_scale, lng_scale);
        w.write_i16(lat_off);
    });
    // lng_off column
    w.write_column(rows, |w, r| {
        let (_, lng_off) = geo::project(r.lat, r.lng, base_lat, base_lng, lat_scale, lng_scale);
        w.write_i16(lng_off);
    });
    // score column
    w.write_column(rows, |w, r| w.write_i32(r.score));
    // pub_delta column
    w.write_column(rows, |w, r| w.write_u32(delta_seconds(snapshot_at, r.published_at)));
    // flags column
    w.write_column(rows, |w, r| w.write_u8(pack_flags(r)));
}

/// Encodes a binary delta payload for `/posts/points/changed` (version 2).
///
/// Both slices are sorted ascending in place before encoding. The header is followed by the six
/// upsert columns written by [`write_point_columns`], then a raw tail of removed ids.
///
/// Wire format:
/// - Header (49 bytes): `version u8 = 2` | `upsert_count u32` | `removed_count u32`
///   | `base_lat f64` | `base_lng f64` | `lat_scale f64` | `lng_scale f64` | `base_time i64`
/// - Upsert columns (N each, the [`write_point_columns`] layout):
///   `id [u8;16]` | `lat_off i16` | `lng_off i16` | `score i32` | `pub_delta u32` | `flags u8`
/// - Removed-ids tail: `removed_count` × 16-byte UUIDs, sorted ascending.
pub fn encode_points_delta(
    upserts: &mut [NearPoint],
    removed_ids: &mut [Uuid],
    base_lat: f64,
    base_lng: f64,
    snapshot_at: DateTime<Utc>,
) -> Vec<u8> {
    upserts.sort_unstable_by_key(|r| r.id);
    removed_ids.sort_unstable();

    let n = upserts.len();
    let m = removed_ids.len();
    let (lat_scale, lng_scale) = geo::scales_for(READABLE_RADIUS_M, base_lat);
    let base_time = snapshot_at.timestamp();

    // Header: 1 + 4 + 4 + 8 + 8 + 8 + 8 + 8 = 49 bytes
    // Upsert columns: N * 29 bytes; removed tail: M * 16 bytes
    let capacity = 49 + n * 29 + m * 16;
    let mut w = ColumnWriter::with_capacity(capacity);

    // Header
    w.write_u8(2); // version — distinct from the other payload versions so formats can't be confused
    w.write_u32(n as u32);
    w.write_u32(m as u32);
    w.write_f64(base_lat);
    w.write_f64(base_lng);
    w.write_f64(lat_scale);
    w.write_f64(lng_scale);
    w.write_i64(base_time);

    write_point_columns(&mut w, upserts, base_lat, base_lng, lat_scale, lng_scale, snapshot_at);

    // Removed-ids tail
    for id in removed_ids.iter() {
        w.write_id(id.as_bytes());
    }

    w.finish()
}

/// Encodes score-only updates for `/posts/points/stats` (version 3).
///
/// Rows are sorted ascending by `id` in place before encoding. Stats carry no position, so the
/// header omits the coord/scale fields; only `base_time` is kept (the snapshot a client echoes
/// as the next `since`). The header is followed by two columnar arrays — ids then scores — each
/// with N entries in sorted row order. All integers are little-endian.
///
/// Wire format:
/// - Header (13 bytes): `version u8 = 3` | `count u32` | `base_time i64`
/// - Columns (N each): `id [u8; 16]` | `score i32`
pub fn encode_points_stats(stats: &mut [PointStats], snapshot_at: DateTime<Utc>) -> Vec<u8> {
    stats.sort_unstable_by_key(|s| s.id);

    let n = stats.len();
    let base_time = snapshot_at.timestamp();

    // Header: 1 + 4 + 8 = 13 bytes; columns: N * (16 + 4) = N * 20 bytes.
    let capacity = 13 + n * 20;
    let mut w = ColumnWriter::with_capacity(capacity);

    // Header
    w.write_u8(3); // version — distinct from encode_points_delta (2) so formats can't be confused
    w.write_u32(n as u32);
    w.write_i64(base_time);

    // id column
    w.write_column(stats, |w, s| w.write_id(s.id.as_bytes()));
    // score column
    w.write_column(stats, |w, s| w.write_i32(s.score));

    w.finish()
}

// ── /map (version 4) ──────────────────────────────────────────────────────────

/// One far-layer cell aggregate: an abstract heat/patina signal plus the friends who've posted
/// there. Carries no position — the client derives the cell's centroid from `cell_id` via its own
/// H3 module.
pub struct FarCell {
    pub cell_id: u64,
    pub heat: u8,
    pub patina: u8,
    pub friend_ids: Vec<Uuid>,
}

/// Builds the `FAR_CELLS` section body: CSR-encoded columns (`cell_id u64 | heat u8 | patina u8
/// | friend_off u32`, one row per cell, cells sorted ascending by `cell_id`) followed by the flat
/// friend-uuid tail. `friend_off[i]` is the prefix-sum start offset into the flat tail for cell
/// `i`; the implicit `friend_off[n] = total_friends` end is recovered from the tail's length, so
/// no separate per-cell count is stored.
fn encode_far_cells(mut cells: Vec<FarCell>) -> (u32, Vec<u8>) {
    cells.sort_unstable_by_key(|c| c.cell_id);

    let n = cells.len();
    let total_friends: usize = cells.iter().map(|c| c.friend_ids.len()).sum();
    let capacity = n * (8 + 1 + 1 + 4) + total_friends * 16;
    let mut w = ColumnWriter::with_capacity(capacity);

    // cell_id column
    w.write_column(&cells, |w, c| w.write_u64(c.cell_id));
    // heat column
    w.write_column(&cells, |w, c| w.write_u8(c.heat));
    // patina column
    w.write_column(&cells, |w, c| w.write_u8(c.patina));
    // friend_off column — prefix sum of friend counts up to (not including) this cell
    let mut running = 0u32;
    w.write_column(&cells, |w, c| {
        w.write_u32(running);
        running += c.friend_ids.len() as u32;
    });
    // flat friend-uuid tail, cell order
    for cell in &cells {
        for id in &cell.friend_ids {
            w.write_id(id.as_bytes());
        }
    }

    (n as u32, w.finish())
}

/// Encodes the unified `/map` payload (version 4): the near-point layer (the [`write_point_columns`]
/// column layout) plus an optional full far-cell grid, in a tagged-section container (see
/// [`crate::codec::container`]).
///
/// `near` is sorted ascending by id in place, then written via [`write_point_columns`] — the shared
/// column writer that keeps the near layout identical to the [`encode_points_delta`] payload. `far`
/// is the full discovery grid (sent once on the `inner == 0` call); later `inner > 0` expansion
/// calls pass `None` and the payload carries the near band only — the client owns masking the
/// near/far seam itself.
///
/// Wire format:
/// - Header: `version u8 = 4` | `base_lat f64` | `base_lng f64` | `lat_scale f64` | `lng_scale f64`
///   | `base_time i64`, followed by `write_sections`' `section_count u8` + section table.
/// - `NEAR_POINTS` section: the six point columns from [`write_point_columns`].
/// - `FAR_CELLS` section (only when `far` is `Some`): CSR cell columns + flat friend-uuid tail
///   (see [`encode_far_cells`]).
pub fn encode_map(
    base_lat: f64,
    base_lng: f64,
    snapshot_at: DateTime<Utc>,
    near: &mut [NearPoint],
    far: Option<Vec<FarCell>>,
) -> Vec<u8> {
    near.sort_unstable_by_key(|r| r.id);

    let (lat_scale, lng_scale) = geo::scales_for(READABLE_RADIUS_M, base_lat);
    let base_time = snapshot_at.timestamp();

    // Header: 1 + 8 + 8 + 8 + 8 + 8 = 41 bytes.
    let mut top = ColumnWriter::with_capacity(41);
    top.write_u8(4); // version
    top.write_f64(base_lat);
    top.write_f64(base_lng);
    top.write_f64(lat_scale);
    top.write_f64(lng_scale);
    top.write_i64(base_time);

    // NEAR_POINTS section body — its own writer so write_point_columns can stay ignorant of the
    // section-table framing wrapped around it.
    let mut near_w = ColumnWriter::with_capacity(near.len() * 29);
    write_point_columns(&mut near_w, near, base_lat, base_lng, lat_scale, lng_scale, snapshot_at);
    let near_section = Section::new(SECTION_NEAR_POINTS, near.len() as u32, near_w.finish());

    match far {
        Some(cells) => {
            let (count, body) = encode_far_cells(cells);
            let far_section = Section::new(SECTION_FAR_CELLS, count, body);
            write_sections(&mut top, &[near_section, far_section]);
        }
        None => {
            write_sections(&mut top, &[near_section]);
        }
    }
    top.finish()
}

/// `REMOVED_POINTS` section body: a sorted tail of 16-byte removed post ids.
fn encode_removed_ids(ids: &mut [Uuid]) -> (u32, Vec<u8>) {
    ids.sort_unstable();
    let mut w = ColumnWriter::with_capacity(ids.len() * 16);
    for id in ids.iter() {
        w.write_id(id.as_bytes());
    }
    (ids.len() as u32, w.finish())
}

/// `REMOVED_CELLS` section body: a single sorted `cell_id u64` column.
fn encode_removed_cells(mut cell_ids: Vec<u64>) -> (u32, Vec<u8>) {
    cell_ids.sort_unstable();
    let n = cell_ids.len();
    let mut w = ColumnWriter::with_capacity(n * 8);
    w.write_column(&cell_ids, |w, &id| w.write_u64(id));
    (n as u32, w.finish())
}

/// Encodes the `/map/delta` payload (version 5): a tagged-section container carrying whichever delta
/// sections apply to the call. `near_upserts` is always emitted (`NEAR_POINTS`); `removed_points`,
/// `far`, and `removed_cells` are emitted only when `Some`.
///
/// A section's *presence* is the authoritative signal that its reconciliation is complete for the
/// call. The two anchors of a movement+content delta split the sections: the first (`inner == 0`)
/// call carries movement `REMOVED_POINTS` + `FAR_CELLS` + `REMOVED_CELLS`; the anchor
/// (`outer` reaching the readable radius) call folds content upserts into `NEAR_POINTS` and carries
/// content `REMOVED_POINTS`; a mid-sweep band call carries `NEAR_POINTS` only. The client must not
/// read an *absent* removal section as "nothing removed". Section bodies reuse the same encoders as
/// [`encode_map`], so the near columns and the far CSR block never diverge across the map payloads.
///
/// Wire format: header `version u8 = 5` | `base_lat f64` | `base_lng f64` | `lat_scale f64`
/// | `lng_scale f64` | `base_time i64`, then `write_sections`' section table + bodies, in table
/// order: `NEAR_POINTS` (the six point columns), then any of `REMOVED_POINTS` (16-byte ids),
/// `FAR_CELLS` (CSR cells + friend tail), `REMOVED_CELLS` (sorted `cell_id u64` column).
pub fn encode_map_delta(
    base_lat: f64,
    base_lng: f64,
    snapshot_at: DateTime<Utc>,
    near_upserts: &mut [NearPoint],
    removed_points: Option<&mut [Uuid]>,
    far: Option<Vec<FarCell>>,
    removed_cells: Option<Vec<u64>>,
) -> Vec<u8> {
    near_upserts.sort_unstable_by_key(|r| r.id);

    let (lat_scale, lng_scale) = geo::scales_for(READABLE_RADIUS_M, base_lat);
    let base_time = snapshot_at.timestamp();

    // Header: 1 + 8 + 8 + 8 + 8 + 8 = 41 bytes.
    let mut top = ColumnWriter::with_capacity(41);
    top.write_u8(5); // version — distinct from encode_map (4) so the two map formats can't be confused
    top.write_f64(base_lat);
    top.write_f64(base_lng);
    top.write_f64(lat_scale);
    top.write_f64(lng_scale);
    top.write_i64(base_time);

    // Sections in table order, skipping any the call doesn't carry. NEAR_POINTS is always present
    // (band adds, plus content upserts on the anchor call).
    let mut sections: Vec<Section> = Vec::with_capacity(4);

    let mut near_w = ColumnWriter::with_capacity(near_upserts.len() * 29);
    write_point_columns(&mut near_w, near_upserts, base_lat, base_lng, lat_scale, lng_scale, snapshot_at);
    sections.push(Section::new(SECTION_NEAR_POINTS, near_upserts.len() as u32, near_w.finish()));

    if let Some(removed) = removed_points {
        let (count, body) = encode_removed_ids(removed);
        sections.push(Section::new(SECTION_REMOVED_POINTS, count, body));
    }
    if let Some(cells) = far {
        let (count, body) = encode_far_cells(cells);
        sections.push(Section::new(SECTION_FAR_CELLS, count, body));
    }
    if let Some(cells) = removed_cells {
        let (count, body) = encode_removed_cells(cells);
        sections.push(Section::new(SECTION_REMOVED_CELLS, count, body));
    }

    write_sections(&mut top, &sections);
    top.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(visibility: Visibility, post_type: PostType, is_friend: bool, is_own: bool) -> NearPoint {
        NearPoint {
            id: Uuid::nil(),
            lat: 0.0,
            lng: 0.0,
            score: 0,
            published_at: Utc::now(),
            is_friend,
            is_own,
            visibility,
            post_type,
        }
    }

    #[test]
    fn flags_pack_each_field_into_its_bits() {
        let f = pack_flags(&row(Visibility::Friends, PostType::Album, true, false));
        assert_eq!(f & 0b1, 1);
        assert_eq!((f >> 1) & 0b1, 0);
        assert_eq!((f >> 2) & 0b11, 1);
        assert_eq!((f >> 4) & 0b11, 1);

        let g = pack_flags(&row(Visibility::Private, PostType::TextOnly, false, true));
        assert_eq!(g & 0b1, 0);
        assert_eq!((g >> 1) & 0b1, 1);
        assert_eq!((g >> 2) & 0b11, 2);
        assert_eq!((g >> 4) & 0b11, 2);
    }

    /// Verifies the delta payload: header is version 2 with both counts, upsert columns are
    /// id-sorted and identical in layout to the shared write_point_columns output, removed-ids
    /// tail follows immediately.
    #[test]
    fn encode_points_delta_round_trips() {
        use crate::codec::columns::ColumnReader;
        use chrono::TimeZone;
        use uuid::uuid;

        let base_lat = 51.5074f64;
        let base_lng = -0.1278f64;
        let snapshot_at = Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap();

        let id_a = uuid!("00000000-0000-0000-0000-000000000001");
        let id_b = uuid!("00000000-0000-0000-0000-000000000002");
        let id_removed = uuid!("00000000-0000-0000-0000-000000000099");

        let published_100s_ago = snapshot_at - chrono::Duration::seconds(100);
        let published_200s_ago = snapshot_at - chrono::Duration::seconds(200);

        // Deliberately out of id order to verify the sort.
        let mut upserts = vec![
            NearPoint { id: id_b, lat: base_lat, lng: base_lng, score: 2, published_at: published_200s_ago, is_friend: true, is_own: false, visibility: Visibility::Friends, post_type: PostType::Album },
            NearPoint { id: id_a, lat: base_lat, lng: base_lng, score: 1, published_at: published_100s_ago, is_friend: false, is_own: true, visibility: Visibility::Public, post_type: PostType::Camera },
        ];
        let mut removed = vec![id_removed];

        let buf = encode_points_delta(&mut upserts, &mut removed, base_lat, base_lng, snapshot_at);

        // 49 header + 2*29 upserts + 1*16 removed = 49 + 58 + 16 = 123
        assert_eq!(buf.len(), 123, "unexpected encoded size");

        let mut r = ColumnReader::new(&buf);

        // Header
        assert_eq!(r.read_u8(), 2, "version");
        assert_eq!(r.read_u32(), 2, "upsert_count");
        assert_eq!(r.read_u32(), 1, "removed_count");
        assert!((r.read_f64() - base_lat).abs() < 1e-15, "base_lat");
        assert!((r.read_f64() - base_lng).abs() < 1e-15, "base_lng");
        let _lat_scale = r.read_f64();
        let _lng_scale = r.read_f64();
        assert_eq!(r.read_i64(), snapshot_at.timestamp(), "base_time");

        // id column — sorted order a, b
        assert_eq!(r.read_id(), *id_a.as_bytes());
        assert_eq!(r.read_id(), *id_b.as_bytes());

        // lat_off, lng_off (two each — just consume)
        r.read_i16(); r.read_i16(); // lat_off a, b
        r.read_i16(); r.read_i16(); // lng_off a, b

        // score column
        assert_eq!(r.read_i32(), 1); // id_a
        assert_eq!(r.read_i32(), 2); // id_b

        // pub_delta column
        assert_eq!(r.read_u32(), 100); // id_a
        assert_eq!(r.read_u32(), 200); // id_b

        // flags column (two bytes — just consume)
        r.read_u8(); r.read_u8();

        // Removed-ids tail
        assert_eq!(r.read_id(), *id_removed.as_bytes());
        assert_eq!(r.position(), buf.len(), "no trailing bytes");
    }

    /// Verifies the stats payload: version-3 header (count + base_time only, no coords), then
    /// id-sorted id and score columns.
    #[test]
    fn encode_points_stats_round_trips() {
        use crate::codec::columns::ColumnReader;
        use chrono::TimeZone;
        use uuid::uuid;

        let snapshot_at = Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap();

        let id_a = uuid!("00000000-0000-0000-0000-000000000001");
        let id_b = uuid!("00000000-0000-0000-0000-000000000002");
        let id_c = uuid!("00000000-0000-0000-0000-000000000003");

        // Deliberately out of id order to verify the sort.
        let mut stats = vec![
            PointStats { id: id_c, score: 30 },
            PointStats { id: id_a, score: -5 },
            PointStats { id: id_b, score: 12 },
        ];
        let n = stats.len();

        let buf = encode_points_stats(&mut stats, snapshot_at);

        // 13 header + 3 * 20 columns = 73
        assert_eq!(buf.len(), 13 + n * 20, "unexpected encoded size");

        let mut r = ColumnReader::new(&buf);

        // Header
        assert_eq!(r.read_u8(), 3, "version");
        assert_eq!(r.read_u32(), n as u32, "count");
        assert_eq!(r.read_i64(), snapshot_at.timestamp(), "base_time");

        // id column — sorted order a, b, c
        assert_eq!(r.read_id(), *id_a.as_bytes());
        assert_eq!(r.read_id(), *id_b.as_bytes());
        assert_eq!(r.read_id(), *id_c.as_bytes());

        // score column — same sorted order
        assert_eq!(r.read_i32(), -5); // id_a
        assert_eq!(r.read_i32(), 12); // id_b
        assert_eq!(r.read_i32(), 30); // id_c

        assert_eq!(r.position(), buf.len(), "no trailing bytes");
    }

    /// Verifies the `/map` FullGrid case: version-4 header (no counts — those live in the
    /// section table), two sections (NEAR_POINTS, FAR_CELLS), and that the FAR_CELLS CSR offsets
    /// recover each cell's exact friend list — including a cell with zero friends.
    #[test]
    fn encode_map_full_grid_round_trips_sections_and_csr_offsets() {
        use crate::codec::columns::ColumnReader;
        use chrono::TimeZone;
        use uuid::uuid;

        let base_lat = 51.5074f64;
        let base_lng = -0.1278f64;
        let snapshot_at = Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap();

        let id_a = uuid!("00000000-0000-0000-0000-000000000001");
        let id_b = uuid!("00000000-0000-0000-0000-000000000002");
        let mut near = vec![
            NearPoint { id: id_b, lat: base_lat, lng: base_lng, score: 2, published_at: snapshot_at, is_friend: true, is_own: false, visibility: Visibility::Friends, post_type: PostType::Album },
            NearPoint { id: id_a, lat: base_lat, lng: base_lng, score: 1, published_at: snapshot_at, is_friend: false, is_own: true, visibility: Visibility::Public, post_type: PostType::Camera },
        ];

        let friend_1 = uuid!("00000000-0000-0000-0000-0000000000f1");
        let friend_2 = uuid!("00000000-0000-0000-0000-0000000000f2");
        // Deliberately out of cell-id order and with one empty-friend cell, to verify both the
        // cell sort and the CSR offset math (including the zero-friend edge case).
        let far = Some(vec![
            FarCell { cell_id: 200, heat: 10, patina: 20, friend_ids: vec![] },
            FarCell { cell_id: 100, heat: 5, patina: 9, friend_ids: vec![friend_1, friend_2] },
        ]);

        let buf = encode_map(base_lat, base_lng, snapshot_at, &mut near, far);
        let mut r = ColumnReader::new(&buf);

        // Header
        assert_eq!(r.read_u8(), 4, "version");
        assert!((r.read_f64() - base_lat).abs() < 1e-15, "base_lat");
        assert!((r.read_f64() - base_lng).abs() < 1e-15, "base_lng");
        let _lat_scale = r.read_f64();
        let _lng_scale = r.read_f64();
        assert_eq!(r.read_i64(), snapshot_at.timestamp(), "base_time");

        // Section table
        assert_eq!(r.read_u8(), 2, "section count");
        let (near_tag, near_count, near_len) = (r.read_u8(), r.read_u32(), r.read_u32());
        let (far_tag, far_count, far_len) = (r.read_u8(), r.read_u32(), r.read_u32());
        assert_eq!(near_tag, SECTION_NEAR_POINTS);
        assert_eq!(near_count, 2, "near count");
        assert_eq!(near_len, 2 * 29, "near body length");
        assert_eq!(far_tag, SECTION_FAR_CELLS);
        assert_eq!(far_count, 2, "far cell count");
        // 2 cells * (8+1+1+4) + 2 friend uuids * 16
        assert_eq!(far_len, 2 * 14 + 2 * 16, "far body length");

        // NEAR_POINTS body — id-sorted (a, b); just walk past the six columns.
        assert_eq!(r.read_id(), *id_a.as_bytes());
        assert_eq!(r.read_id(), *id_b.as_bytes());
        r.read_i16(); r.read_i16(); // lat_off
        r.read_i16(); r.read_i16(); // lng_off
        r.read_i32(); r.read_i32(); // score
        r.read_u32(); r.read_u32(); // pub_delta
        r.read_u8(); r.read_u8(); // flags

        // FAR_CELLS body — cell-id sorted (100, 200).
        assert_eq!(r.read_u64(), 100, "cell 100 first");
        assert_eq!(r.read_u64(), 200, "cell 200 second");
        assert_eq!(r.read_u8(), 5, "cell 100 heat");
        assert_eq!(r.read_u8(), 10, "cell 200 heat");
        assert_eq!(r.read_u8(), 9, "cell 100 patina");
        assert_eq!(r.read_u8(), 20, "cell 200 patina");
        let off_100 = r.read_u32();
        let off_200 = r.read_u32();
        assert_eq!(off_100, 0, "cell 100 friend_off");
        assert_eq!(off_200, 2, "cell 200 friend_off — after cell 100's 2 friends");

        // Flat friend tail: cell 100's two friends, cell 200 contributes none.
        assert_eq!(r.read_id(), *friend_1.as_bytes());
        assert_eq!(r.read_id(), *friend_2.as_bytes());
        // off_200..total(=2) is empty — cell 200's friend slice is friend_tail[2..2].
        assert_eq!(off_200 as usize, 2, "cell 200's slice starts at the tail end (no friends)");

        assert_eq!(r.position(), buf.len(), "no trailing bytes");
    }

    /// The first (movement) `/map/delta` call: all four sections present, in table order, each body
    /// round-tripping — including the far CSR offsets with a zero-friend cell.
    #[test]
    fn encode_map_delta_first_call_round_trips_all_sections() {
        use crate::codec::columns::ColumnReader;
        use chrono::TimeZone;
        use uuid::uuid;

        let base_lat = 51.5074f64;
        let base_lng = -0.1278f64;
        let snapshot_at = Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap();

        let id_a = uuid!("00000000-0000-0000-0000-000000000001");
        let id_b = uuid!("00000000-0000-0000-0000-000000000002");
        let mut near = vec![
            NearPoint { id: id_b, lat: base_lat, lng: base_lng, score: 2, published_at: snapshot_at, is_friend: true, is_own: false, visibility: Visibility::Friends, post_type: PostType::Album },
            NearPoint { id: id_a, lat: base_lat, lng: base_lng, score: 1, published_at: snapshot_at, is_friend: false, is_own: true, visibility: Visibility::Public, post_type: PostType::Camera },
        ];

        let id_removed = uuid!("00000000-0000-0000-0000-000000000099");
        let mut removed_points = vec![id_removed];

        let friend_1 = uuid!("00000000-0000-0000-0000-0000000000f1");
        let friend_2 = uuid!("00000000-0000-0000-0000-0000000000f2");
        // Out of cell-id order + a zero-friend cell, to verify the cell sort and CSR offsets.
        let far = Some(vec![
            FarCell { cell_id: 200, heat: 10, patina: 20, friend_ids: vec![] },
            FarCell { cell_id: 100, heat: 5, patina: 9, friend_ids: vec![friend_1, friend_2] },
        ]);
        let removed_cells = Some(vec![300u64, 100, 200]);

        let buf = encode_map_delta(base_lat, base_lng, snapshot_at, &mut near, Some(&mut removed_points), far, removed_cells);
        let mut r = ColumnReader::new(&buf);

        // Header
        assert_eq!(r.read_u8(), 5, "version");
        assert!((r.read_f64() - base_lat).abs() < 1e-15);
        assert!((r.read_f64() - base_lng).abs() < 1e-15);
        let _lat_scale = r.read_f64();
        let _lng_scale = r.read_f64();
        assert_eq!(r.read_i64(), snapshot_at.timestamp());

        // Section table — NEAR_POINTS, REMOVED_POINTS, FAR_CELLS, REMOVED_CELLS.
        assert_eq!(r.read_u8(), 4, "section count");
        let (near_tag, near_count, near_len) = (r.read_u8(), r.read_u32(), r.read_u32());
        let (rp_tag, rp_count, rp_len) = (r.read_u8(), r.read_u32(), r.read_u32());
        let (far_tag, far_count, far_len) = (r.read_u8(), r.read_u32(), r.read_u32());
        let (rc_tag, rc_count, rc_len) = (r.read_u8(), r.read_u32(), r.read_u32());
        assert_eq!((near_tag, near_count, near_len), (SECTION_NEAR_POINTS, 2, 2 * 29));
        assert_eq!((rp_tag, rp_count, rp_len), (SECTION_REMOVED_POINTS, 1, 16));
        assert_eq!((far_tag, far_count, far_len), (SECTION_FAR_CELLS, 2, 2 * 14 + 2 * 16));
        assert_eq!((rc_tag, rc_count, rc_len), (SECTION_REMOVED_CELLS, 3, 3 * 8));

        // NEAR_POINTS body — id-sorted (a, b); walk the six columns.
        assert_eq!(r.read_id(), *id_a.as_bytes());
        assert_eq!(r.read_id(), *id_b.as_bytes());
        r.read_i16(); r.read_i16();
        r.read_i16(); r.read_i16();
        r.read_i32(); r.read_i32();
        r.read_u32(); r.read_u32();
        r.read_u8(); r.read_u8();

        // REMOVED_POINTS body.
        assert_eq!(r.read_id(), *id_removed.as_bytes());

        // FAR_CELLS body — cell-id sorted (100, 200), CSR offsets recover each friend slice.
        assert_eq!(r.read_u64(), 100);
        assert_eq!(r.read_u64(), 200);
        assert_eq!(r.read_u8(), 5);
        assert_eq!(r.read_u8(), 10);
        assert_eq!(r.read_u8(), 9);
        assert_eq!(r.read_u8(), 20);
        assert_eq!(r.read_u32(), 0, "cell 100 friend_off");
        assert_eq!(r.read_u32(), 2, "cell 200 friend_off — after cell 100's 2 friends");
        assert_eq!(r.read_id(), *friend_1.as_bytes());
        assert_eq!(r.read_id(), *friend_2.as_bytes());

        // REMOVED_CELLS body — sorted ascending.
        assert_eq!(r.read_u64(), 100);
        assert_eq!(r.read_u64(), 200);
        assert_eq!(r.read_u64(), 300);

        assert_eq!(r.position(), buf.len(), "no trailing bytes");
    }

    /// A mid-sweep band call carries `NEAR_POINTS` only — no removal or far sections at all.
    #[test]
    fn encode_map_delta_mid_sweep_is_near_only() {
        use crate::codec::columns::ColumnReader;
        use chrono::TimeZone;
        use uuid::uuid;

        let base_lat = 51.5074f64;
        let base_lng = -0.1278f64;
        let snapshot_at = Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap();

        let id_a = uuid!("00000000-0000-0000-0000-000000000001");
        let mut near = vec![
            NearPoint { id: id_a, lat: base_lat, lng: base_lng, score: 1, published_at: snapshot_at, is_friend: false, is_own: true, visibility: Visibility::Public, post_type: PostType::Camera },
        ];

        let buf = encode_map_delta(base_lat, base_lng, snapshot_at, &mut near, None, None, None);
        let mut r = ColumnReader::new(&buf);

        assert_eq!(r.read_u8(), 5, "version");
        r.read_f64(); r.read_f64(); r.read_f64(); r.read_f64();
        r.read_i64();

        assert_eq!(r.read_u8(), 1, "only NEAR_POINTS present");
        let (tag, count, len) = (r.read_u8(), r.read_u32(), r.read_u32());
        assert_eq!((tag, count, len), (SECTION_NEAR_POINTS, 1, 29));

        assert_eq!(r.read_id(), *id_a.as_bytes());
        r.read_i16(); r.read_i16(); r.read_i32(); r.read_u32(); r.read_u8();
        assert_eq!(r.position(), buf.len(), "no trailing bytes");
    }

    /// The load-bearing contract: a *present-but-empty* removal section (an anchor call that found
    /// no tombstones) is distinct on the wire from an *absent* one (a mid-sweep call). Both here
    /// pass no far layer; the difference is `Some(&mut [])` vs `None` for `removed_points`.
    #[test]
    fn encode_map_delta_present_empty_removal_differs_from_absent() {
        use crate::codec::columns::ColumnReader;
        use chrono::TimeZone;

        let base_lat = 51.5074f64;
        let base_lng = -0.1278f64;
        let snapshot_at = Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap();

        let mut near: Vec<NearPoint> = vec![];
        let mut empty_removed: Vec<Uuid> = vec![];

        let buf = encode_map_delta(base_lat, base_lng, snapshot_at, &mut near, Some(&mut empty_removed), None, None);
        let mut r = ColumnReader::new(&buf);

        assert_eq!(r.read_u8(), 5, "version");
        r.read_f64(); r.read_f64(); r.read_f64(); r.read_f64();
        r.read_i64();

        // Two sections — NEAR_POINTS (empty) and a present-but-empty REMOVED_POINTS.
        assert_eq!(r.read_u8(), 2, "section count");
        let (near_tag, near_count, _) = (r.read_u8(), r.read_u32(), r.read_u32());
        let (rp_tag, rp_count, rp_len) = (r.read_u8(), r.read_u32(), r.read_u32());
        assert_eq!((near_tag, near_count), (SECTION_NEAR_POINTS, 0));
        assert_eq!((rp_tag, rp_count, rp_len), (SECTION_REMOVED_POINTS, 0, 0), "empty removal is present, not absent");
    }
}
