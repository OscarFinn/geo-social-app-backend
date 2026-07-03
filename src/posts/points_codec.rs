//! Binary encoding for the `/posts/points/stats`, `/map`, and `/map/delta` payloads.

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
/// an already-sorted row slice. Shared by [`encode_map`] and [`encode_map_delta`] so the near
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
    w.write_u8(3); // version — distinct from the other payload versions so formats can't be confused
    w.write_u32(n as u32);
    w.write_i64(base_time);

    // id column
    w.write_column(stats, |w, s| w.write_id(s.id.as_bytes()));
    // score column
    w.write_column(stats, |w, s| w.write_i32(s.score));

    w.finish()
}

// ── /map (version 4) ──────────────────────────────────────────────────────────

/// One far-layer cell aggregate: an abstract pulse/patina signal plus the friends who've posted
/// there. Carries no position — the client derives the cell's centroid from `cell_id` via its own
/// H3 module.
#[derive(Debug, Clone)]
pub struct FarCell {
    pub cell_id: u64,
    pub pulse: u8,
    pub patina: u8,
    pub friend_ids: Vec<Uuid>,
}

/// Builds the `FAR_CELLS` section body: CSR-encoded columns (`cell_id u64 | pulse u8 | patina u8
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
    // pulse column
    w.write_column(&cells, |w, c| w.write_u8(c.pulse));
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
/// column writer that keeps the near layout identical to the [`encode_map_delta`] payload. `far`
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

    // ── Structured decoder + reference client ──────────────────────────────────
    //
    // Inverts `encode_map` (version 4) and `encode_map_delta` (version 5) so tests can assert
    // against decoded structs instead of walking raw bytes. `ClientState`/`apply_delta` double as
    // an executable spec for the real client's merge rules.

    use crate::codec::columns::ColumnReader;
    use crate::codec::container::{SECTION_FAR_CELLS, SECTION_NEAR_POINTS, SECTION_REMOVED_CELLS, SECTION_REMOVED_POINTS};
    use std::collections::HashMap;

    /// The fixed 41-byte prefix shared by `encode_map` and `encode_map_delta`: disc centre,
    /// projection scales, and the snapshot time a client echoes back as the next `since`.
    #[derive(Debug, Clone, PartialEq)]
    struct DecodedHeader {
        version: u8,
        base_lat: f64,
        base_lng: f64,
        lat_scale: f64,
        lng_scale: f64,
        base_time: i64,
    }

    /// One decoded near-point row: coordinates un-projected back to absolute lat/lng, and the
    /// packed flags byte unpacked into its four fields.
    #[derive(Debug, Clone)]
    struct DecodedPoint {
        id: Uuid,
        lat: f64,
        lng: f64,
        score: i32,
        pub_delta: u32,
        is_friend: bool,
        is_own: bool,
        visibility: Visibility,
        post_type: PostType,
    }

    /// One decoded far-cell row, with its CSR friend slice resolved into an owned `Vec`.
    #[derive(Debug, Clone, PartialEq)]
    struct DecodedCell {
        cell_id: u64,
        pulse: u8,
        patina: u8,
        friend_ids: Vec<Uuid>,
    }

    /// Decoded `/map` (version 4) payload: the near band plus an optional full far-cell grid —
    /// `None` iff the FAR_CELLS section was absent from the wire.
    #[derive(Debug, Clone)]
    struct DecodedMap {
        header: DecodedHeader,
        near: Vec<DecodedPoint>,
        far: Option<Vec<DecodedCell>>,
    }

    /// Decoded `/map/delta` (version 5) payload. `near` is always present on the wire; the three
    /// optional fields mirror section presence exactly — `None` means the section was absent from
    /// this call (no removal information carried), `Some(vec![])` means it was present but empty.
    #[derive(Debug, Clone)]
    struct DecodedDelta {
        header: DecodedHeader,
        near: Vec<DecodedPoint>,
        removed_points: Option<Vec<Uuid>>,
        far: Option<Vec<DecodedCell>>,
        removed_cells: Option<Vec<u64>>,
    }

    /// Reads the 41-byte header common to `encode_map` and `encode_map_delta`.
    fn decode_header(r: &mut ColumnReader) -> DecodedHeader {
        DecodedHeader {
            version: r.read_u8(),
            base_lat: r.read_f64(),
            base_lng: r.read_f64(),
            lat_scale: r.read_f64(),
            lng_scale: r.read_f64(),
            base_time: r.read_i64(),
        }
    }

    /// A decoded section: its entry count and body bytes, keyed by tag so callers can look up a
    /// section by its `SECTION_*` constant.
    struct DecodedSection<'a> {
        count: u32,
        body: &'a [u8],
    }

    /// Reads the `write_sections` framing (section count, then the `{tag, count, byte_len}`
    /// table) and returns each section keyed by tag. Bodies are located by walking the table's
    /// `byte_len`s in order, exactly as `write_sections` concatenated them.
    fn decode_sections<'a>(r: &mut ColumnReader<'a>, buf: &'a [u8]) -> HashMap<u8, DecodedSection<'a>> {
        let section_count = r.read_u8();
        let table: Vec<(u8, u32, u32)> =
            (0..section_count).map(|_| (r.read_u8(), r.read_u32(), r.read_u32())).collect();

        let mut sections = HashMap::with_capacity(table.len());
        let mut offset = r.position();
        for (tag, count, byte_len) in table {
            let start = offset;
            let end = start + byte_len as usize;
            sections.insert(tag, DecodedSection { count, body: &buf[start..end] });
            offset = end;
        }
        sections
    }

    /// Un-projects a quantised offset pair back to absolute lat/lng, inverting [`geo::project`].
    fn unproject(lat_off: i16, lng_off: i16, header: &DecodedHeader) -> (f64, f64) {
        let lat = header.base_lat + lat_off as f64 / header.lat_scale;
        let lng = header.base_lng + lng_off as f64 / header.lng_scale;
        (lat, lng)
    }

    /// Unpacks a `pack_flags` byte into its four fields, inverting `pack_flags`'s bit layout.
    fn unpack_flags(f: u8) -> (bool, bool, Visibility, PostType) {
        let is_friend = f & 0b1 != 0;
        let is_own = (f >> 1) & 0b1 != 0;
        let visibility = match (f >> 2) & 0b11 {
            0 => Visibility::Public,
            1 => Visibility::Friends,
            2 => Visibility::Private,
            other => panic!("invalid visibility bits: {other}"),
        };
        let post_type = match (f >> 4) & 0b11 {
            0 => PostType::Camera,
            1 => PostType::Album,
            2 => PostType::TextOnly,
            other => panic!("invalid post_type bits: {other}"),
        };
        (is_friend, is_own, visibility, post_type)
    }

    /// Decodes the six `write_point_columns` columns (id, lat_off, lng_off, score, pub_delta,
    /// flags) — each a full-length column, in that order — into `count` [`DecodedPoint`]s.
    fn decode_near_points(body: &[u8], count: u32, header: &DecodedHeader) -> Vec<DecodedPoint> {
        let n = count as usize;
        let mut r = ColumnReader::new(body);

        let ids: Vec<Uuid> = (0..n).map(|_| Uuid::from_bytes(r.read_id())).collect();
        let lat_offs: Vec<i16> = (0..n).map(|_| r.read_i16()).collect();
        let lng_offs: Vec<i16> = (0..n).map(|_| r.read_i16()).collect();
        let scores: Vec<i32> = (0..n).map(|_| r.read_i32()).collect();
        let pub_deltas: Vec<u32> = (0..n).map(|_| r.read_u32()).collect();
        let flags: Vec<u8> = (0..n).map(|_| r.read_u8()).collect();

        (0..n)
            .map(|i| {
                let (lat, lng) = unproject(lat_offs[i], lng_offs[i], header);
                let (is_friend, is_own, visibility, post_type) = unpack_flags(flags[i]);
                DecodedPoint {
                    id: ids[i],
                    lat,
                    lng,
                    score: scores[i],
                    pub_delta: pub_deltas[i],
                    is_friend,
                    is_own,
                    visibility,
                    post_type,
                }
            })
            .collect()
    }

    /// Decodes a `REMOVED_POINTS` body: `count` 16-byte ids.
    fn decode_removed_points(body: &[u8], count: u32) -> Vec<Uuid> {
        let mut r = ColumnReader::new(body);
        (0..count).map(|_| Uuid::from_bytes(r.read_id())).collect()
    }

    /// Decodes a `REMOVED_CELLS` body: a single `cell_id u64` column.
    fn decode_removed_cells(body: &[u8], count: u32) -> Vec<u64> {
        let mut r = ColumnReader::new(body);
        (0..count).map(|_| r.read_u64()).collect()
    }

    /// Decodes a `FAR_CELLS` body: the CSR cell columns, then resolves each cell's friend slice
    /// out of the flat tail via its `friend_off`. The final `friend_off[count]` isn't stored on
    /// the wire — it's recovered from the tail's length, mirroring `encode_far_cells`.
    fn decode_far_cells(body: &[u8], count: u32) -> Vec<DecodedCell> {
        let n = count as usize;
        let mut r = ColumnReader::new(body);

        let cell_ids: Vec<u64> = (0..n).map(|_| r.read_u64()).collect();
        let pulses: Vec<u8> = (0..n).map(|_| r.read_u8()).collect();
        let patinas: Vec<u8> = (0..n).map(|_| r.read_u8()).collect();
        let friend_offs: Vec<u32> = (0..n).map(|_| r.read_u32()).collect();

        let tail_len = body.len() - n * (8 + 1 + 1 + 4);
        let total_friends = (tail_len / 16) as u32;

        let tail_start = r.position();
        let mut friend_tail = Vec::with_capacity(total_friends as usize);
        for i in 0..total_friends as usize {
            let start = tail_start + i * 16;
            let id_bytes: [u8; 16] = body[start..start + 16].try_into().unwrap();
            friend_tail.push(Uuid::from_bytes(id_bytes));
        }

        (0..n)
            .map(|i| {
                let start = friend_offs[i] as usize;
                let end = if i + 1 < n { friend_offs[i + 1] as usize } else { total_friends as usize };
                DecodedCell {
                    cell_id: cell_ids[i],
                    pulse: pulses[i],
                    patina: patinas[i],
                    friend_ids: friend_tail[start..end].to_vec(),
                }
            })
            .collect()
    }

    /// Inverts [`encode_map`]: decodes the header (asserting version 4), the always-present
    /// NEAR_POINTS section, and FAR_CELLS if present (`None` otherwise).
    fn decode_map(buf: &[u8]) -> DecodedMap {
        let mut r = ColumnReader::new(buf);
        let header = decode_header(&mut r);
        assert_eq!(header.version, 4, "decode_map called on a non-version-4 payload");

        let sections = decode_sections(&mut r, buf);

        let near_section = sections.get(&SECTION_NEAR_POINTS).expect("NEAR_POINTS is always present");
        let near = decode_near_points(near_section.body, near_section.count, &header);
        let far = sections.get(&SECTION_FAR_CELLS).map(|s| decode_far_cells(s.body, s.count));

        DecodedMap { header, near, far }
    }

    /// Inverts [`encode_map_delta`]: decodes the header (asserting version 5), the
    /// always-present NEAR_POINTS section, and each optional section as `Some(..)` iff its tag
    /// appeared in the table — including present-but-empty (`Some(vec![])`), never collapsed to
    /// `None`.
    fn decode_delta(buf: &[u8]) -> DecodedDelta {
        let mut r = ColumnReader::new(buf);
        let header = decode_header(&mut r);
        assert_eq!(header.version, 5, "decode_delta called on a non-version-5 payload");

        let sections = decode_sections(&mut r, buf);

        let near_section = sections.get(&SECTION_NEAR_POINTS).expect("NEAR_POINTS is always present");
        let near = decode_near_points(near_section.body, near_section.count, &header);
        let removed_points =
            sections.get(&SECTION_REMOVED_POINTS).map(|s| decode_removed_points(s.body, s.count));
        let far = sections.get(&SECTION_FAR_CELLS).map(|s| decode_far_cells(s.body, s.count));
        let removed_cells =
            sections.get(&SECTION_REMOVED_CELLS).map(|s| decode_removed_cells(s.body, s.count));

        DecodedDelta { header, near, removed_points, far, removed_cells }
    }

    /// A reference client's in-memory view of the map: near points and far cells, each keyed for
    /// O(1) upsert/removal. Exists to spell out the merge rules an equivalent client applies when
    /// folding a `/map/delta` payload into state seeded from `/map` — see [`apply_delta`].
    struct ClientState {
        near: HashMap<Uuid, DecodedPoint>,
        far: HashMap<u64, DecodedCell>,
    }

    impl ClientState {
        /// Seeds state from a full `/map` load.
        fn from_map(m: DecodedMap) -> Self {
            let near = m.near.into_iter().map(|p| (p.id, p)).collect();
            let far = m.far.unwrap_or_default().into_iter().map(|c| (c.cell_id, c)).collect();
            Self { near, far }
        }

        /// Applies one decoded delta in place, in the order that makes a same-call id collision
        /// resolve removal-wins: upsert near points, then apply point removals, then upsert far
        /// cells, then apply cell removals. The server never emits an id in both an upsert and a
        /// removal within the same delta — this ordering is a defensive guarantee for the client,
        /// not a behaviour the wire format relies on.
        ///
        /// An absent removal section (`None`) is a no-op: it carries no removal information for
        /// this call and must never be read as "remove everything" or "remove nothing known".
        fn apply_delta(&mut self, d: &DecodedDelta) {
            for p in &d.near {
                self.near.insert(p.id, p.clone());
            }
            if let Some(removed) = &d.removed_points {
                for id in removed {
                    self.near.remove(id);
                }
            }
            if let Some(cells) = &d.far {
                for c in cells {
                    self.far.insert(c.cell_id, c.clone());
                }
            }
            if let Some(removed) = &d.removed_cells {
                for id in removed {
                    self.far.remove(id);
                }
            }
        }
    }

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

    /// Exhaustively covers all 2×2×3×3 = 36 (is_friend, is_own, visibility, post_type)
    /// combinations: every field unpacks to its expected bits, and bits 6-7 (unused) stay zero.
    #[test]
    fn flags_pack_exhaustively_over_all_combinations() {
        let visibilities = [Visibility::Public, Visibility::Friends, Visibility::Private];
        let post_types = [PostType::Camera, PostType::Album, PostType::TextOnly];

        for &is_friend in &[false, true] {
            for &is_own in &[false, true] {
                for (vis_bits, &visibility) in visibilities.iter().enumerate() {
                    for (pt_bits, post_type) in post_types.iter().enumerate() {
                        let post_type = post_type.clone();
                        let f = pack_flags(&row(visibility, post_type.clone(), is_friend, is_own));

                        assert_eq!(f & 0b1, is_friend as u8, "is_friend bit for {visibility:?}/{post_type:?}");
                        assert_eq!((f >> 1) & 0b1, is_own as u8, "is_own bit for {visibility:?}/{post_type:?}");
                        assert_eq!((f >> 2) & 0b11, vis_bits as u8, "visibility bits for {visibility:?}");
                        assert_eq!((f >> 4) & 0b11, pt_bits as u8, "post_type bits for {post_type:?}");
                        assert_eq!((f >> 6) & 0b11, 0, "bits 6-7 must stay zero");
                    }
                }
            }
        }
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

    /// Metric-distance tolerance for round-tripped coordinates: the `i16` offset quantisation
    /// (see `codec::geo`) means decoded lat/lng only recovers the original to within one quantum,
    /// not bit-exact.
    const COORD_EPS_DEG: f64 = 1e-4;

    fn assert_coords_close(actual: (f64, f64), expected: (f64, f64), what: &str) {
        assert!((actual.0 - expected.0).abs() < COORD_EPS_DEG, "{what} lat: {actual:?} vs {expected:?}");
        assert!((actual.1 - expected.1).abs() < COORD_EPS_DEG, "{what} lng: {actual:?} vs {expected:?}");
    }

    /// Verifies the `/map` FullGrid case through the decoder: version-4 header, both sections
    /// present (NEAR_POINTS, FAR_CELLS), and that the FAR_CELLS CSR offsets recover each cell's
    /// exact friend list — including a cell with zero friends.
    #[test]
    fn encode_map_full_grid_round_trips_sections_and_csr_offsets() {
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
            FarCell { cell_id: 200, pulse: 10, patina: 20, friend_ids: vec![] },
            FarCell { cell_id: 100, pulse: 5, patina: 9, friend_ids: vec![friend_1, friend_2] },
        ]);

        let buf = encode_map(base_lat, base_lng, snapshot_at, &mut near, far);
        let decoded = decode_map(&buf);

        assert_eq!(decoded.header.version, 4);
        assert!((decoded.header.base_lat - base_lat).abs() < 1e-15, "base_lat");
        assert!((decoded.header.base_lng - base_lng).abs() < 1e-15, "base_lng");
        assert_eq!(decoded.header.base_time, snapshot_at.timestamp(), "base_time");

        // NEAR_POINTS — id-sorted (a, b), each field recovered.
        assert_eq!(decoded.near.len(), 2);
        assert_eq!(decoded.near[0].id, id_a);
        assert_eq!(decoded.near[0].score, 1);
        assert_eq!(decoded.near[0].is_friend, false);
        assert_eq!(decoded.near[0].is_own, true);
        assert_eq!(decoded.near[0].visibility, Visibility::Public);
        assert!(matches!(decoded.near[0].post_type, PostType::Camera));
        assert_coords_close((decoded.near[0].lat, decoded.near[0].lng), (base_lat, base_lng), "point a");

        assert_eq!(decoded.near[1].id, id_b);
        assert_eq!(decoded.near[1].score, 2);
        assert_eq!(decoded.near[1].is_friend, true);
        assert_eq!(decoded.near[1].is_own, false);
        assert_eq!(decoded.near[1].visibility, Visibility::Friends);
        assert!(matches!(decoded.near[1].post_type, PostType::Album));
        assert_coords_close((decoded.near[1].lat, decoded.near[1].lng), (base_lat, base_lng), "point b");

        // FAR_CELLS — cell-id sorted (100, 200); CSR offsets recover each friend slice exactly,
        // including cell 200's zero-friend edge case.
        let far = decoded.far.expect("far section present");
        assert_eq!(far.len(), 2);
        assert_eq!(far[0], DecodedCell { cell_id: 100, pulse: 5, patina: 9, friend_ids: vec![friend_1, friend_2] });
        assert_eq!(far[1], DecodedCell { cell_id: 200, pulse: 10, patina: 20, friend_ids: vec![] });
    }

    /// The first (movement) `/map/delta` call: all four sections present, each decoding to the
    /// exact rows encoded — including the far CSR offsets with a zero-friend cell.
    #[test]
    fn encode_map_delta_first_call_round_trips_all_sections() {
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
            FarCell { cell_id: 200, pulse: 10, patina: 20, friend_ids: vec![] },
            FarCell { cell_id: 100, pulse: 5, patina: 9, friend_ids: vec![friend_1, friend_2] },
        ]);
        let removed_cells = Some(vec![300u64, 100, 200]);

        let buf = encode_map_delta(base_lat, base_lng, snapshot_at, &mut near, Some(&mut removed_points), far, removed_cells);
        let decoded = decode_delta(&buf);

        assert_eq!(decoded.header.version, 5);
        assert!((decoded.header.base_lat - base_lat).abs() < 1e-15);
        assert!((decoded.header.base_lng - base_lng).abs() < 1e-15);
        assert_eq!(decoded.header.base_time, snapshot_at.timestamp());

        // NEAR_POINTS — id-sorted (a, b).
        assert_eq!(decoded.near.len(), 2);
        assert_eq!(decoded.near[0].id, id_a);
        assert_eq!(decoded.near[1].id, id_b);

        // REMOVED_POINTS — present with the one removed id.
        assert_eq!(decoded.removed_points, Some(vec![id_removed]));

        // FAR_CELLS — cell-id sorted (100, 200), CSR offsets recover each friend slice.
        let far = decoded.far.expect("far section present");
        assert_eq!(far.len(), 2);
        assert_eq!(far[0], DecodedCell { cell_id: 100, pulse: 5, patina: 9, friend_ids: vec![friend_1, friend_2] });
        assert_eq!(far[1], DecodedCell { cell_id: 200, pulse: 10, patina: 20, friend_ids: vec![] });

        // REMOVED_CELLS — sorted ascending.
        assert_eq!(decoded.removed_cells, Some(vec![100, 200, 300]));
    }

    /// A mid-sweep band call carries `NEAR_POINTS` only — no removal or far sections at all.
    #[test]
    fn encode_map_delta_mid_sweep_is_near_only() {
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
        let decoded = decode_delta(&buf);

        assert_eq!(decoded.header.version, 5, "version");
        assert_eq!(decoded.near.len(), 1, "only NEAR_POINTS present");
        assert_eq!(decoded.near[0].id, id_a);
        assert_eq!(decoded.removed_points, None, "no removal section on a mid-sweep call");
        assert_eq!(decoded.far, None, "no far section on a mid-sweep call");
        assert_eq!(decoded.removed_cells, None, "no removed-cells section on a mid-sweep call");
    }

    /// The load-bearing contract: a *present-but-empty* removal section (an anchor call that found
    /// no tombstones) is distinct on the wire from an *absent* one (a mid-sweep call). Both here
    /// pass no far layer; the difference is `Some(&mut [])` vs `None` for `removed_points`.
    #[test]
    fn encode_map_delta_present_empty_removal_differs_from_absent() {
        use chrono::TimeZone;

        let base_lat = 51.5074f64;
        let base_lng = -0.1278f64;
        let snapshot_at = Utc.with_ymd_and_hms(2024, 6, 1, 12, 0, 0).unwrap();

        let mut near: Vec<NearPoint> = vec![];
        let mut empty_removed: Vec<Uuid> = vec![];

        let buf = encode_map_delta(base_lat, base_lng, snapshot_at, &mut near, Some(&mut empty_removed), None, None);
        let decoded = decode_delta(&buf);

        assert_eq!(decoded.header.version, 5, "version");
        assert!(decoded.near.is_empty(), "NEAR_POINTS present but empty");
        assert_eq!(
            decoded.removed_points,
            Some(vec![]),
            "empty removal is present (Some(vec![])), not absent (None)"
        );
        assert_eq!(decoded.far, None);
        assert_eq!(decoded.removed_cells, None);
    }

    /// Property tests for [`encode_map`]/[`encode_map_delta`] against the structured decoder
    /// above: full-map roundtrip fidelity and `/map/delta`'s presence-vs-absence semantics for
    /// its optional sections. The generators and comparison helpers here (`near_point_strategy`,
    /// `far_cell_strategy`, `World`/`world_strategy`, `points_match`, `cells_match`, `snapshot`)
    /// are kept general so a delta-composition property can reuse them.
    mod props {
        use super::*;
        use proptest::prelude::*;
        use std::f64::consts::TAU;

        /// Fixed reference instant used as `snapshot_at` so a generated `published_at` always
        /// resolves to a deterministic `pub_delta` on decode.
        fn snapshot() -> DateTime<Utc> {
            DateTime::from_timestamp(1_700_000_000, 0).unwrap()
        }

        /// How one entity changes across a base → new-world transition. It decides *which lists*
        /// an entity lands in (base / new / upsert / removed) — it never edits the entity's fields.
        #[derive(Debug, Clone, Copy)]
        enum Op {
            Unchanged,
            Edited,
            Added,
            Deleted,
        }

        /// A near point at a random bearing/distance within the readable disc around
        /// `(base_lat, base_lng)`, with `id` left as `Uuid::nil()` — the caller (a world
        /// generator) is responsible for assigning distinct ids.
        fn near_point_strategy(base_lat: f64, base_lng: f64) -> impl Strategy<Value = NearPoint> {
            (
                0.0f64..TAU,
                0.0f64..READABLE_RADIUS_M,
                any::<i32>(),
                any::<bool>(),
                any::<bool>(),
                prop_oneof![
                    Just(Visibility::Public),
                    Just(Visibility::Friends),
                    Just(Visibility::Private),
                ],
                prop_oneof![
                    Just(PostType::Camera),
                    Just(PostType::Album),
                    Just(PostType::TextOnly),
                ],
                0i64..(10 * 365 * 24 * 3600),
            )
                .prop_map(move |(theta, d, score, is_friend, is_own, visibility, post_type, secs)| {
                    let dlat_deg = (d * theta.cos()) / 111_320.0;
                    let dlng_deg = (d * theta.sin()) / (111_320.0 * base_lat.to_radians().cos());
                    NearPoint {
                        id: Uuid::nil(),
                        lat: base_lat + dlat_deg,
                        lng: base_lng + dlng_deg,
                        score,
                        published_at: snapshot() - chrono::Duration::seconds(secs),
                        is_friend,
                        is_own,
                        visibility,
                        post_type,
                    }
                })
        }

        /// One near-point entity across a base→new transition. `point_a` is its state in the base
        /// snapshot, `point_b` after an edit; `op` (drawn here, applied by the world generator)
        /// decides which lists it lands in. `id` is left nil for the world generator to assign.
        #[derive(Debug, Clone)]
        struct NearPointDelta {
            point_a: NearPoint,
            point_b: NearPoint,
            op: Op,
        }

        fn near_point_operation_strategy(base_lat: f64, base_lng: f64) -> impl Strategy<Value = NearPointDelta> {
            (
                0.0f64..TAU,
                0.0f64..READABLE_RADIUS_M,
                any::<i32>(),
                any::<bool>(),
                any::<bool>(),
                prop_oneof![
                    Just(Visibility::Public),
                    Just(Visibility::Friends),
                    Just(Visibility::Private),
                ],
                prop_oneof![
                    Just(Visibility::Public),
                    Just(Visibility::Friends),
                    Just(Visibility::Private),
                ],
                prop_oneof![
                    Just(PostType::Camera),
                    Just(PostType::Album),
                    Just(PostType::TextOnly),
                ],
                0i64..(10 * 365 * 24 * 3600),
                prop_oneof![
                    Just(Op::Unchanged),
                    Just(Op::Edited),
                    Just(Op::Added),
                    Just(Op::Deleted),
                ],
            )
                .prop_map(move |(theta, d, score, is_friend, is_own, visibility_a, visibility_b, post_type, secs, op)| {
                    let dlat_deg = (d * theta.cos()) / 111_320.0;
                    let dlng_deg = (d * theta.sin()) / (111_320.0 * base_lat.to_radians().cos());
                    let point_a = NearPoint {
                        id: Uuid::nil(),
                        lat: base_lat + dlat_deg,
                        lng: base_lng + dlng_deg,
                        score,
                        published_at: snapshot() - chrono::Duration::seconds(secs),
                        is_friend,
                        is_own,
                        visibility: visibility_a,
                        post_type,
                    };
                    // `point_b` differs only in visibility — the one attribute editable after publish,
                    // so it's what a delta upsert revises for a held point. The op, not the fields,
                    // decides the entity's bucket.
                    let point_b = NearPoint { visibility: visibility_b, ..point_a.clone() };
                    NearPointDelta { point_a, point_b, op }
                })
        }

        /// A far cell with random pulse/patina and 0-6 friend ids, `cell_id` left at whatever the
        /// tuple draws — the caller (a world generator) is responsible for assigning distinct ids.
        fn far_cell_strategy() -> impl Strategy<Value = FarCell> {
            (
                any::<u64>(),
                any::<u8>(),
                any::<u8>(),
                proptest::collection::vec(any::<u128>(), 0..=6)
            )
                .prop_map(
                |(cell_id, pulse, patina, friend_seeds)| FarCell {
                    cell_id,
                    pulse,
                    patina,
                    friend_ids: friend_seeds.into_iter().map(Uuid::from_u128).collect(),
                },
            )
        }

        /// One far-cell entity across a base→new transition. `far_cell_a` is its state in the base
        /// snapshot, `far_cell_b` after its patina moved; `op` decides list placement. `cell_id` is
        /// left at 0 for the world generator to assign.
        #[derive(Debug, Clone)]
        struct FarCellDelta {
            far_cell_a: FarCell,
            far_cell_b: FarCell,
            op: Op,
        }

        fn far_cell_operation_strategy() -> impl Strategy<Value = FarCellDelta> {
            (
                any::<u8>(),
                any::<u8>(),
                any::<u8>(),
                proptest::collection::vec(any::<u128>(), 0..=6),
                prop_oneof![
                    Just(Op::Unchanged),
                    Just(Op::Edited),
                    Just(Op::Added),
                    Just(Op::Deleted),
                ],
            )
                .prop_map(|(pulse, patina_a, patina_b, friend_seeds, op)| {
                    let friend_ids: Vec<Uuid> = friend_seeds.into_iter().map(Uuid::from_u128).collect();
                    let far_cell_a = FarCell { cell_id: 0, pulse, patina: patina_a, friend_ids: friend_ids.clone() };
                    // `far_cell_b` differs only in patina — the far value a delta revises when a post
                    // add/delete re-aggregates the cell. The op decides the bucket.
                    let far_cell_b = FarCell { cell_id: 0, pulse, patina: patina_b, friend_ids };
                    FarCellDelta { far_cell_a, far_cell_b, op }
                })
        }

        /// A self-contained `/map` scenario: a disc centre plus near points and far cells, all
        /// with distinct ids/cell_ids so the id-keyed comparisons in [`points_match`]/
        /// [`cells_match`] are well-defined.
        #[derive(Debug, Clone)]
        struct World {
            base_lat: f64,
            base_lng: f64,
            near: Vec<NearPoint>,
            far: Vec<FarCell>,
        }

        fn world_strategy() -> impl Strategy<Value = World> {
            (-80.0f64..80.0, -180.0f64..180.0).prop_flat_map(|(base_lat, base_lng)| {
                (
                    proptest::collection::vec(near_point_strategy(base_lat, base_lng), 0..24),
                    proptest::collection::vec(far_cell_strategy(), 0..24),
                )
                    .prop_map(move |(mut near, mut far)| {
                        for (i, p) in near.iter_mut().enumerate() {
                            p.id = Uuid::from_u128(i as u128 + 1);
                        }
                        for (j, c) in far.iter_mut().enumerate() {
                            c.cell_id = j as u64 + 1;
                        }
                        World { base_lat, base_lng, near, far }
                    })
            })
        }
    
        /// A base→new scenario already resolved into the encoder-ready lists: the base and new
        /// snapshots plus the delta's upsert/removal sections. Everything is encoded at one
        /// position — the merge is what's under test, not movement geometry (that's the server's
        /// geometric query, covered by DB tests).
        #[derive(Debug, Clone)]
        struct WorldDelta {
            base_lat: f64,
            base_lng: f64,
            base_near: Vec<NearPoint>,
            new_near: Vec<NearPoint>,
            upsert_near: Vec<NearPoint>,
            removed_ids: Vec<Uuid>,
            base_far: Vec<FarCell>,
            new_far: Vec<FarCell>,
            upsert_far: Vec<FarCell>,
            removed_cells: Vec<u64>,
        }
        
        fn world_delta_strategy() -> impl Strategy<Value = WorldDelta> {
            (-80.0f64..80.0, -180.0f64..180.0)
                .prop_flat_map(|(base_lat, base_lng)| {
                    (
                        proptest::collection::vec(near_point_operation_strategy(base_lat, base_lng), 0..24),
                        proptest::collection::vec(far_cell_operation_strategy(), 0..24),
                    )
                        .prop_map(move |(mut near_points, mut far_cells)| {
                            // Give each entity one distinct id, shared by both its versions, so the
                            // base/new/upsert/removed lists all refer to the same near point / cell.
                            for (i, np) in near_points.iter_mut().enumerate() {
                                let id = Uuid::from_u128(i as u128 + 1);
                                np.point_a.id = id;
                                np.point_b.id = id;
                            }
                            for (j, fc) in far_cells.iter_mut().enumerate() {
                                let cell_id = j as u64 + 1;
                                fc.far_cell_a.cell_id = cell_id;
                                fc.far_cell_b.cell_id = cell_id;
                            }

                            // The op routes each entity into the four lists — it never edits fields.
                            // Each list is a filter over the same entities, so borrow (`iter`) rather
                            // than consume the source once per list.
                            let base_near = near_points.iter().filter_map(|p| match p.op {
                                Op::Unchanged | Op::Edited | Op::Deleted => Some(p.point_a.clone()),
                                Op::Added => None,
                            }).collect();
                            let new_near = near_points.iter().filter_map(|p| match p.op {
                                Op::Unchanged => Some(p.point_a.clone()),
                                Op::Edited | Op::Added => Some(p.point_b.clone()),
                                Op::Deleted => None,
                            }).collect();
                            let upsert_near = near_points.iter().filter_map(|p| match p.op {
                                Op::Edited | Op::Added => Some(p.point_b.clone()),
                                Op::Unchanged | Op::Deleted => None,
                            }).collect();
                            let removed_ids = near_points.iter().filter_map(|p| match p.op {
                                Op::Deleted => Some(p.point_a.id),
                                _ => None,
                            }).collect();

                            let base_far = far_cells.iter().filter_map(|c| match c.op {
                                Op::Unchanged | Op::Edited | Op::Deleted => Some(c.far_cell_a.clone()),
                                Op::Added => None,
                            }).collect();
                            let new_far = far_cells.iter().filter_map(|c| match c.op {
                                Op::Unchanged => Some(c.far_cell_a.clone()),
                                Op::Edited | Op::Added => Some(c.far_cell_b.clone()),
                                Op::Deleted => None,
                            }).collect();
                            let upsert_far = far_cells.iter().filter_map(|c| match c.op {
                                Op::Edited | Op::Added => Some(c.far_cell_b.clone()),
                                Op::Unchanged | Op::Deleted => None,
                            }).collect();
                            let removed_cells = far_cells.iter().filter_map(|c| match c.op {
                                Op::Deleted => Some(c.far_cell_a.cell_id),
                                _ => None,
                            }).collect();

                            WorldDelta {
                                base_lat, base_lng,
                                base_near, new_near, upsert_near, removed_ids,
                                base_far, new_far, upsert_far, removed_cells,
                            }
                        })
                })
        }

        /// True iff `decoded` is what encoding `expected` and round-tripping through the wire
        /// should produce: every field exact except lat/lng, which are allowed up to
        /// `tol_quanta` quanta of projection error per axis (see `codec::geo`'s quantisation).
        fn points_match(decoded: &DecodedPoint, expected: &NearPoint, header: &DecodedHeader, tol_quanta: f64) -> bool {
            let lat_tol = tol_quanta / header.lat_scale + 1e-9;
            let lng_tol = tol_quanta / header.lng_scale + 1e-9;
            decoded.id == expected.id
                && decoded.score == expected.score
                && decoded.is_friend == expected.is_friend
                && decoded.is_own == expected.is_own
                && decoded.visibility == expected.visibility
                && decoded.post_type == expected.post_type
                && decoded.pub_delta == delta_seconds(snapshot(), expected.published_at)
                && (decoded.lat - expected.lat).abs() <= lat_tol
                && (decoded.lng - expected.lng).abs() <= lng_tol
        }

        /// True iff `decoded` carries the same cell as `expected` — `friend_ids` compared as a
        /// multiset (friends within a cell are unique, but wire order isn't guaranteed).
        fn cells_match(decoded: &DecodedCell, expected: &FarCell) -> bool {
            if decoded.cell_id != expected.cell_id || decoded.pulse != expected.pulse || decoded.patina != expected.patina {
                return false;
            }
            let mut a = decoded.friend_ids.clone();
            let mut b = expected.friend_ids.clone();
            a.sort_unstable();
            b.sort_unstable();
            a == b
        }

        proptest! {
            /// A full `/map` payload round-trips: the header echoes the disc centre and snapshot
            /// verbatim, every near point decodes back to (approximately) what was encoded, and
            /// the far section is present iff `far` was `Some` on encode.
            #[test]
            fn map_round_trips_header_near_and_far(
                world in world_strategy(),
                include_far in any::<bool>(),
            ) {
                let far_arg = if include_far { Some(world.far.clone()) } else { None };
                let buf = encode_map(world.base_lat, world.base_lng, snapshot(), &mut world.near.clone(), far_arg);
                let decoded = decode_map(&buf);

                prop_assert_eq!(decoded.header.version, 4);
                prop_assert_eq!(decoded.header.base_lat, world.base_lat);
                prop_assert_eq!(decoded.header.base_lng, world.base_lng);
                prop_assert_eq!(decoded.header.base_time, snapshot().timestamp());

                prop_assert_eq!(decoded.near.len(), world.near.len());
                let by_id: HashMap<Uuid, &DecodedPoint> = decoded.near.iter().map(|p| (p.id, p)).collect();
                for expected in &world.near {
                    let got = by_id.get(&expected.id).expect("every near point decodes by id");
                    prop_assert!(points_match(got, expected, &decoded.header, 2.0), "near point {} mismatched", expected.id);
                }

                prop_assert_eq!(decoded.far.is_some(), include_far);
                if let Some(far) = &decoded.far {
                    prop_assert_eq!(far.len(), world.far.len());
                    let cell_by_id: HashMap<u64, &DecodedCell> = far.iter().map(|c| (c.cell_id, c)).collect();
                    for expected in &world.far {
                        let got = cell_by_id.get(&expected.cell_id).expect("every far cell decodes by id");
                        prop_assert!(cells_match(got, expected), "far cell {} mismatched", expected.cell_id);
                    }
                }
            }

            /// `/map/delta`'s optional sections mirror their `Option` input exactly: `None` decodes
            /// to `None`, and `Some(v)` decodes to `Some` with the same contents — including
            /// `Some(vec![])`, which must never collapse to `None`. Exercises all three of `None`,
            /// `Some(empty)`, and `Some(nonempty)` for each of `removed_points`, `far`, and
            /// `removed_cells`, independently of each other.
            #[test]
            fn delta_presence_mirrors_input_options(
                (base_lat, base_lng, mut near) in (-80.0f64..80.0, -180.0f64..180.0)
                    .prop_flat_map(|(base_lat, base_lng)| {
                        (Just(base_lat), Just(base_lng), proptest::collection::vec(near_point_strategy(base_lat, base_lng), 0..12))
                    }),
                removed_points in proptest::option::of(proptest::collection::vec(any::<u128>(), 0..8)),
                mut far in proptest::option::of(proptest::collection::vec(far_cell_strategy(), 0..8)),
                removed_cells in proptest::option::of(proptest::collection::vec(any::<u64>(), 0..8)),
            ) {
                // Assign distinct ids/cell_ids within each list so the id-keyed comparisons below
                // are well-defined. The four lists don't need to be mutually disjoint.
                for (i, p) in near.iter_mut().enumerate() {
                    p.id = Uuid::from_u128(i as u128 + 1);
                }
                let mut removed_points_ids: Option<Vec<Uuid>> =
                    removed_points.map(|seeds| seeds.into_iter().enumerate().map(|(i, _)| Uuid::from_u128(i as u128 + 1)).collect());
                if let Some(cells) = &mut far {
                    for (j, c) in cells.iter_mut().enumerate() {
                        c.cell_id = j as u64 + 1;
                    }
                }
                let removed_cells_ids: Option<Vec<u64>> =
                    removed_cells.map(|seeds| seeds.into_iter().enumerate().map(|(j, _)| j as u64 + 1).collect());

                let buf = encode_map_delta(
                    base_lat,
                    base_lng,
                    snapshot(),
                    &mut near,
                    removed_points_ids.as_mut().map(|v| v.as_mut_slice()),
                    far.clone(),
                    removed_cells_ids.clone(),
                );
                let decoded = decode_delta(&buf);

                prop_assert_eq!(decoded.removed_points.is_some(), removed_points_ids.is_some());
                if let (Some(got), Some(expected)) = (&decoded.removed_points, &removed_points_ids) {
                    let mut got_sorted = got.clone();
                    let mut expected_sorted = expected.clone();
                    got_sorted.sort_unstable();
                    expected_sorted.sort_unstable();
                    prop_assert_eq!(got_sorted, expected_sorted);
                }

                prop_assert_eq!(decoded.far.is_some(), far.is_some());
                if let (Some(got), Some(expected)) = (&decoded.far, &far) {
                    prop_assert_eq!(got.len(), expected.len());
                    let by_id: HashMap<u64, &DecodedCell> = got.iter().map(|c| (c.cell_id, c)).collect();
                    for e in expected {
                        let got_cell = by_id.get(&e.cell_id).expect("every far cell decodes by id");
                        prop_assert!(cells_match(got_cell, e), "far cell {} mismatched", e.cell_id);
                    }
                }

                prop_assert_eq!(decoded.removed_cells.is_some(), removed_cells_ids.is_some());
                if let (Some(got), Some(expected)) = (&decoded.removed_cells, &removed_cells_ids) {
                    let mut got_sorted = got.clone();
                    let mut expected_sorted = expected.clone();
                    got_sorted.sort_unstable();
                    expected_sorted.sort_unstable();
                    prop_assert_eq!(got_sorted, expected_sorted);
                }

                prop_assert_eq!(decoded.near.len(), near.len());
                let near_by_id: HashMap<Uuid, &DecodedPoint> = decoded.near.iter().map(|p| (p.id, p)).collect();
                for expected in &near {
                    let got = near_by_id.get(&expected.id).expect("every near upsert decodes by id");
                    prop_assert!(points_match(got, expected, &decoded.header, 2.0), "near point {} mismatched", expected.id);
                }
            }

            /// The headline: base snapshot + delta = fresh snapshot. Seed a client from a full
            /// `/map` of the base world, apply the delta, and assert the client then holds exactly
            /// what a fresh `/map` of the new world would — proving `apply_delta` (the client's merge
            /// spec) is a correct consumer of the encoder across near and far, upserts and removals.
            #[test]
            fn delta_from_base_matches_map(
                world in world_delta_strategy(),
            ) {
                let base_buf = encode_map(
                    world.base_lat, world.base_lng, snapshot(), &mut world.base_near.clone(), Some(world.base_far.clone()),
                );
                let mut client = ClientState::from_map(decode_map(&base_buf));

                // encode_map_delta wants `Option<&mut [Uuid]>`, so the removed ids need a binding.
                let mut removed_ids = world.removed_ids.clone();
                let delta_buf = encode_map_delta(
                    world.base_lat, world.base_lng, snapshot(),
                    &mut world.upsert_near.clone(),
                    Some(removed_ids.as_mut_slice()),
                    Some(world.upsert_far.clone()),
                    Some(world.removed_cells.clone()),
                );
                let delta = decode_delta(&delta_buf);
                client.apply_delta(&delta);

                // Compare the merged client state against the new world by id/cell_id. Coordinates
                // are quantised, so near points go through `points_match`'s tolerance.
                prop_assert_eq!(client.near.len(), world.new_near.len());
                for expected in &world.new_near {
                    let got = client.near.get(&expected.id).expect("new near point present after apply");
                    prop_assert!(points_match(got, expected, &delta.header, 2.0), "near {} mismatched", expected.id);
                }
                prop_assert_eq!(client.far.len(), world.new_far.len());
                for expected in &world.new_far {
                    let got = client.far.get(&expected.cell_id).expect("new far cell present after apply");
                    prop_assert!(cells_match(got, expected), "far {} mismatched", expected.cell_id);
                }
            }
        }
    }
}
