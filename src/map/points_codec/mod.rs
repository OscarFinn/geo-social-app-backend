//! Binary encoding for the `/map`, `/map/delta`, and `/map/stats` payloads.
pub mod golden;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::models::PointStats;
use crate::codec::{
    columns::ColumnWriter,
    container::{
        SECTION_FAR_CELLS, SECTION_NEAR_POINTS, SECTION_POINT_STATS, SECTION_REMOVED_CELLS,
        SECTION_REMOVED_POINTS, Section, write_sections,
    },
    geo,
    time::delta_seconds,
};
use crate::posts::db::READABLE_RADIUS_M;
use crate::posts::models::{PostType, Visibility};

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
    w.write_column(rows, |w, r| {
        w.write_u32(delta_seconds(snapshot_at, r.published_at))
    });
    // flags column
    w.write_column(rows, |w, r| w.write_u8(pack_flags(r)));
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
    write_point_columns(
        &mut near_w,
        near,
        base_lat,
        base_lng,
        lat_scale,
        lng_scale,
        snapshot_at,
    );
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
    write_point_columns(
        &mut near_w,
        near_upserts,
        base_lat,
        base_lng,
        lat_scale,
        lng_scale,
        snapshot_at,
    );
    sections.push(Section::new(
        SECTION_NEAR_POINTS,
        near_upserts.len() as u32,
        near_w.finish(),
    ));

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

// ── /map/stats (version 6) ────────────────────────────────────────────────────

/// `POINT_STATS` section body: `id [u8;16]` and `score i32` columns, id-sorted — the same layout
/// the retired `/posts/points/stats` wrote at the top level, now one section among several.
fn encode_point_stats(stats: &mut [PointStats]) -> (u32, Vec<u8>) {
    stats.sort_unstable_by_key(|s| s.id);
    let n = stats.len();
    let mut w = ColumnWriter::with_capacity(n * 20);
    w.write_column(stats, |w, s| w.write_id(s.id.as_bytes()));
    w.write_column(stats, |w, s| w.write_i32(s.score));
    (n as u32, w.finish())
}

/// Encodes the `/map/stats` payload (version 6): near score updates plus far pulse/patina/friend
/// reconciliation since the client's last poll, in a tagged-section container.
///
/// Stats carry no position, so the header is slim — just the version and the snapshot the client
/// echoes back as its next `since` (the same reasoning as the retired points-stats header).
///
/// Every section is **omitted when empty**, and — unlike `/map/delta` — an absent section here
/// means "nothing changed", not "no removal information this call": a stats poll always completes
/// all three reconciliations (near scores, far upserts, far removals) in one response, so there's
/// no partial-sweep ambiguity for the client to guard against.
///
/// Wire format:
/// - Header (9 bytes): `version u8 = 6` | `base_time i64`, then `write_sections`' section table.
/// - `POINT_STATS` (only when non-empty): id-sorted `id [u8;16]` / `score i32` columns.
/// - `FAR_CELLS` (only when non-empty): the CSR cell columns + friend tail (see [`encode_far_cells`]).
/// - `REMOVED_CELLS` (only when non-empty): a sorted `cell_id u64` column.
pub fn encode_map_stats(
    stats: &mut [PointStats],
    far: Vec<FarCell>,
    removed_cells: Vec<u64>,
    snapshot_at: DateTime<Utc>,
) -> Vec<u8> {
    let base_time = snapshot_at.timestamp();

    // Header: 1 + 8 = 9 bytes.
    let mut top = ColumnWriter::with_capacity(9);
    top.write_u8(6); // version — distinct from the other map payload versions
    top.write_i64(base_time);

    let mut sections: Vec<Section> = Vec::with_capacity(3);
    if !stats.is_empty() {
        let (count, body) = encode_point_stats(stats);
        sections.push(Section::new(SECTION_POINT_STATS, count, body));
    }
    if !far.is_empty() {
        let (count, body) = encode_far_cells(far);
        sections.push(Section::new(SECTION_FAR_CELLS, count, body));
    }
    if !removed_cells.is_empty() {
        let (count, body) = encode_removed_cells(removed_cells);
        sections.push(Section::new(SECTION_REMOVED_CELLS, count, body));
    }

    write_sections(&mut top, &sections);
    top.finish()
}

#[cfg(test)]
mod tests;
