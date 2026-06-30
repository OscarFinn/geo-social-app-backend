//! Binary encoding for the `/posts/points`, `/posts/points/changed`, and `/posts/points/stats`
//! payloads.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::codec::{
    columns::ColumnWriter,
    geo,
    time::delta_seconds,
};
use super::{db::READABLE_RADIUS_M, models::{PointStats, PostType, Visibility}};

/// A readable point fetched for the binary points payload. Omits `user_id`, which must not reach
/// the client; the four flag fields are packed into one byte by [`pack_flags`].
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SkeletonRow {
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
pub fn pack_flags(row: &SkeletonRow) -> u8 {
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
/// an already-sorted row slice. Called by both [`encode_points`] and [`encode_points_delta`] so
/// the column layout is guaranteed identical between the two formats.
fn write_point_columns(
    w: &mut ColumnWriter,
    rows: &[SkeletonRow],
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

/// Encodes a mutable slice of skeleton rows into the compact binary points payload.
///
/// Rows are sorted ascending by `id` in place before encoding. The header is followed by
/// six columnar arrays (ids, lat offsets, lng offsets, scores, pub-time deltas, flags),
/// each with N entries in the sorted row order. All integers are little-endian.
///
/// Wire format:
/// - Header: `version u8` `count u32` `base_lat f64` `base_lng f64` `lat_scale f64` `lng_scale f64` `base_time i64`
/// - Columns (N each): `id [u8; 16]` | `lat_off i16` | `lng_off i16` | `score i32` | `pub_delta u32` | `flags u8`
pub fn encode_points(
    rows: &mut [SkeletonRow],
    base_lat: f64,
    base_lng: f64,
    snapshot_at: DateTime<Utc>,
) -> Vec<u8> {
    rows.sort_unstable_by_key(|r| r.id);

    let n = rows.len();
    let (lat_scale, lng_scale) = geo::scales_for(READABLE_RADIUS_M, base_lat);
    let base_time = snapshot_at.timestamp();

    // Header: 1 + 4 + 8 + 8 + 8 + 8 + 8 = 45 bytes
    // Columns: N * (16 + 2 + 2 + 4 + 4 + 1) = N * 29 bytes
    let capacity = 45 + n * 29;
    let mut w = ColumnWriter::with_capacity(capacity);

    // Header
    w.write_u8(1); // version
    w.write_u32(n as u32);
    w.write_f64(base_lat);
    w.write_f64(base_lng);
    w.write_f64(lat_scale);
    w.write_f64(lng_scale);
    w.write_i64(base_time);

    write_point_columns(&mut w, rows, base_lat, base_lng, lat_scale, lng_scale, snapshot_at);

    w.finish()
}

/// Encodes a binary delta payload for `/posts/points/changed` (version 2).
///
/// Both slices are sorted ascending in place before encoding. The header is followed by the same
/// six upsert columns as [`encode_points`], then a raw tail of removed ids.
///
/// Wire format:
/// - Header (49 bytes): `version u8 = 2` | `upsert_count u32` | `removed_count u32`
///   | `base_lat f64` | `base_lng f64` | `lat_scale f64` | `lng_scale f64` | `base_time i64`
/// - Upsert columns (N each, identical layout to [`encode_points`]):
///   `id [u8;16]` | `lat_off i16` | `lng_off i16` | `score i32` | `pub_delta u32` | `flags u8`
/// - Removed-ids tail: `removed_count` × 16-byte UUIDs, sorted ascending.
pub fn encode_points_delta(
    upserts: &mut [SkeletonRow],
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
    w.write_u8(2); // version — distinct from encode_points (1) so formats can't be confused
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
    w.write_u8(3); // version — distinct from encode_points (1) and encode_points_delta (2)
    w.write_u32(n as u32);
    w.write_i64(base_time);

    // id column
    w.write_column(stats, |w, s| w.write_id(s.id.as_bytes()));
    // score column
    w.write_column(stats, |w, s| w.write_i32(s.score));

    w.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(visibility: Visibility, post_type: PostType, is_friend: bool, is_own: bool) -> SkeletonRow {
        SkeletonRow {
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

    #[test]
    fn encode_points_round_trips_header_and_columns() {
        use crate::codec::columns::ColumnReader;
        use chrono::TimeZone;
        use uuid::uuid;

        let base_lat = 51.5074f64;
        let base_lng = -0.1278f64;
        let snapshot_at = Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap();

        // Three rows with distinct ids so sort order is deterministic.
        let id_a = uuid!("00000000-0000-0000-0000-000000000001");
        let id_b = uuid!("00000000-0000-0000-0000-000000000002");
        let id_c = uuid!("00000000-0000-0000-0000-000000000003");

        let published_100s_ago = snapshot_at - chrono::Duration::seconds(100);
        let published_200s_ago = snapshot_at - chrono::Duration::seconds(200);
        let published_300s_ago = snapshot_at - chrono::Duration::seconds(300);

        let mut rows = vec![
            // Deliberately out of id order to verify the sort.
            SkeletonRow { id: id_c, lat: 51.5078, lng: -0.1275, score: 3, published_at: published_300s_ago, is_friend: false, is_own: true,  visibility: Visibility::Private, post_type: PostType::TextOnly },
            SkeletonRow { id: id_a, lat: 51.5074, lng: -0.1278, score: 1, published_at: published_100s_ago, is_friend: false, is_own: false, visibility: Visibility::Public,  post_type: PostType::Camera },
            SkeletonRow { id: id_b, lat: 51.5076, lng: -0.1276, score: 2, published_at: published_200s_ago, is_friend: true,  is_own: false, visibility: Visibility::Friends, post_type: PostType::Album },
        ];

        let buf = encode_points(&mut rows, base_lat, base_lng, snapshot_at);

        // Expected byte size: 45 header + 3 * 29 columns = 132
        assert_eq!(buf.len(), 132, "unexpected encoded size");

        let mut r = ColumnReader::new(&buf);

        // Header
        assert_eq!(r.read_u8(), 1, "version");
        assert_eq!(r.read_u32(), 3, "count");
        assert!((r.read_f64() - base_lat).abs() < 1e-15, "base_lat");
        assert!((r.read_f64() - base_lng).abs() < 1e-15, "base_lng");
        let lat_scale = r.read_f64();
        let lng_scale = r.read_f64();
        assert_eq!(r.read_i64(), snapshot_at.timestamp(), "base_time");

        // id column — sorted order a, b, c
        assert_eq!(r.read_id(), *id_a.as_bytes());
        assert_eq!(r.read_id(), *id_b.as_bytes());
        assert_eq!(r.read_id(), *id_c.as_bytes());

        // lat_off column — decode and check round-trip within quantum
        let lat_off_a = r.read_i16();
        let lat_off_b = r.read_i16();
        let lat_off_c = r.read_i16();
        let back_lat_a = base_lat + lat_off_a as f64 / lat_scale;
        let back_lat_b = base_lat + lat_off_b as f64 / lat_scale;
        let back_lat_c = base_lat + lat_off_c as f64 / lat_scale;
        assert!((back_lat_a - 51.5074).abs() < 0.0001, "lat_a round-trip: {back_lat_a}");
        assert!((back_lat_b - 51.5076).abs() < 0.0001, "lat_b round-trip: {back_lat_b}");
        assert!((back_lat_c - 51.5078).abs() < 0.0001, "lat_c round-trip: {back_lat_c}");

        // lng_off column
        let lng_off_a = r.read_i16();
        let lng_off_b = r.read_i16();
        let lng_off_c = r.read_i16();
        let back_lng_a = base_lng + lng_off_a as f64 / lng_scale;
        let back_lng_b = base_lng + lng_off_b as f64 / lng_scale;
        let back_lng_c = base_lng + lng_off_c as f64 / lng_scale;
        assert!((back_lng_a - (-0.1278)).abs() < 0.0001, "lng_a round-trip: {back_lng_a}");
        assert!((back_lng_b - (-0.1276)).abs() < 0.0001, "lng_b round-trip: {back_lng_b}");
        assert!((back_lng_c - (-0.1275)).abs() < 0.0001, "lng_c round-trip: {back_lng_c}");

        // score column
        assert_eq!(r.read_i32(), 1); // id_a
        assert_eq!(r.read_i32(), 2); // id_b
        assert_eq!(r.read_i32(), 3); // id_c

        // pub_delta column
        assert_eq!(r.read_u32(), 100); // id_a
        assert_eq!(r.read_u32(), 200); // id_b
        assert_eq!(r.read_u32(), 300); // id_c

        // flags column
        let flags_a = r.read_u8(); // public, camera, not friend, not own
        let flags_b = r.read_u8(); // friends, album, is_friend, not own
        let flags_c = r.read_u8(); // private, text_only, not friend, is_own
        assert_eq!(flags_a & 0b1, 0,  "a: not friend");
        assert_eq!((flags_a >> 1) & 1, 0, "a: not own");
        assert_eq!((flags_a >> 2) & 0b11, 0, "a: public");
        assert_eq!((flags_a >> 4) & 0b11, 0, "a: camera");

        assert_eq!(flags_b & 0b1, 1,  "b: is_friend");
        assert_eq!((flags_b >> 2) & 0b11, 1, "b: friends");
        assert_eq!((flags_b >> 4) & 0b11, 1, "b: album");

        assert_eq!((flags_c >> 1) & 1, 1, "c: is_own");
        assert_eq!((flags_c >> 2) & 0b11, 2, "c: private");
        assert_eq!((flags_c >> 4) & 0b11, 2, "c: text_only");
    }

    /// Verifies the delta payload: header is version 2 with both counts, upsert columns are
    /// id-sorted and identical in layout to encode_points, removed-ids tail follows immediately.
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
            SkeletonRow { id: id_b, lat: base_lat, lng: base_lng, score: 2, published_at: published_200s_ago, is_friend: true, is_own: false, visibility: Visibility::Friends, post_type: PostType::Album },
            SkeletonRow { id: id_a, lat: base_lat, lng: base_lng, score: 1, published_at: published_100s_ago, is_friend: false, is_own: true, visibility: Visibility::Public, post_type: PostType::Camera },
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
}
