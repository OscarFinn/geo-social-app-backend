//! Tagged-section container for multi-layer binary payloads (the `/map` family).
//!
//! A payload is a fixed header (written by the caller) followed by a section count, a section
//! table, and the section bodies. Each section is one self-describing layer — near points, far
//! cells, removals. The table's `byte_len` lets a reader skip a section it doesn't want;
//! the `tag` identifies which layer it is. Section bodies are ordinary column buffers built with a
//! [`ColumnWriter`](super::columns::ColumnWriter), so a single-layer format and a section here share
//! the exact same column encoding.

use super::columns::ColumnWriter;

// Section type tags. Stable on the wire — append new variants, never renumber.
pub const SECTION_NEAR_POINTS: u8 = 1;
pub const SECTION_FAR_CELLS: u8 = 2;
// Tag 3 previously belonged to SECTION_ERODE_CELLS (server-side far-cell erosion, removed);
// reassigned to SECTION_POINT_STATS since nothing on the wire ever shipped with the old meaning.
pub const SECTION_POINT_STATS: u8 = 3;
pub const SECTION_REMOVED_POINTS: u8 = 4;
pub const SECTION_REMOVED_CELLS: u8 = 5;

/// One tagged section: its type tag, entry count, and already-encoded column bytes.
pub struct Section {
    pub tag: u8,
    pub count: u32,
    pub body: Vec<u8>,
}

impl Section {
    pub fn new(tag: u8, count: u32, body: Vec<u8>) -> Self {
        Self { tag, count, body }
    }
}

/// Appends the section count, the section table, then the concatenated bodies to `w`, after the
/// caller's fixed header. Layout:
/// - `section_count u8`
/// - table: `{ tag u8, count u32, byte_len u32 }` per section, in `sections` order
/// - bodies: each section's `body`, concatenated in the same order
///
/// The count is written here from `sections.len()` so it stays in lockstep with the table.
/// Panics if there are more than 255 sections (the `u8` count) — a static invariant, not
/// input-driven.
pub fn write_sections(w: &mut ColumnWriter, sections: &[Section]) {
    assert!(sections.len() <= u8::MAX as usize, "at most 255 sections");
    w.write_u8(sections.len() as u8);
    for s in sections {
        w.write_u8(s.tag);
        w.write_u32(s.count);
        w.write_u32(s.body.len() as u32);
    }
    for s in sections {
        w.write_bytes(&s.body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::columns::{ColumnReader, ColumnWriter};

    #[test]
    fn sections_round_trip_table_and_bodies() {
        let near = Section::new(SECTION_NEAR_POINTS, 2, vec![10, 20, 30]);
        let far = Section::new(SECTION_FAR_CELLS, 1, vec![40, 50, 60, 70]);

        let mut w = ColumnWriter::new();
        w.write_u8(4); // stand-in for a fixed header byte (version)
        write_sections(&mut w, &[near, far]);
        let buf = w.finish();

        let mut r = ColumnReader::new(&buf);
        assert_eq!(r.read_u8(), 4, "header survives ahead of the sections");
        assert_eq!(r.read_u8(), 2, "section count");

        // Table, in order.
        let (t0_tag, t0_count, t0_len) = (r.read_u8(), r.read_u32(), r.read_u32());
        let (t1_tag, t1_count, t1_len) = (r.read_u8(), r.read_u32(), r.read_u32());
        assert_eq!((t0_tag, t0_count, t0_len), (SECTION_NEAR_POINTS, 2, 3));
        assert_eq!((t1_tag, t1_count, t1_len), (SECTION_FAR_CELLS, 1, 4));

        // Bodies follow in order; byte_len walks from one to the next.
        let body0 = r.position();
        assert_eq!([r.read_u8(), r.read_u8(), r.read_u8()], [10, 20, 30]);
        assert_eq!(r.position() - body0, t0_len as usize);
        assert_eq!(
            [r.read_u8(), r.read_u8(), r.read_u8(), r.read_u8()],
            [40, 50, 60, 70]
        );
        assert_eq!(r.position(), buf.len(), "no trailing bytes");
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use crate::codec::columns::{ColumnReader, ColumnWriter};
    use proptest::prelude::*;

    /// Test-side stand-in for a real section: enough to write and to check back against.
    #[derive(Debug, Clone)]
    struct InputSection {
        tag: u8,
        count: u32,
        body: Vec<u8>,
    }

    fn input_section_strategy() -> impl Strategy<Value = InputSection> {
        (
            any::<u8>(),
            any::<u32>(),
            proptest::collection::vec(any::<u8>(), 0..=64),
        )
            .prop_map(|(tag, count, body)| InputSection { tag, count, body })
    }

    proptest! {
        /// A fixed header byte plus an arbitrary section table and bodies round-trip through
        /// `write_sections` and a hand-rolled reader: table contents, body bytes, and body
        /// lengths all recovered exactly, with no trailing bytes left unread.
        #[test]
        fn sections_round_trip(
            header in any::<u8>(),
            inputs in proptest::collection::vec(input_section_strategy(), 0..=255),
        ) {
            let sections: Vec<Section> = inputs
                .iter()
                .map(|s| Section::new(s.tag, s.count, s.body.clone()))
                .collect();

            let mut w = ColumnWriter::new();
            w.write_u8(header);
            write_sections(&mut w, &sections);
            let buf = w.finish();

            let mut r = ColumnReader::new(&buf);
            prop_assert_eq!(r.read_u8(), header);
            prop_assert_eq!(r.read_u8() as usize, inputs.len());

            let mut table = Vec::with_capacity(inputs.len());
            for _ in 0..inputs.len() {
                table.push((r.read_u8(), r.read_u32(), r.read_u32()));
            }
            for (input, &(tag, count, byte_len)) in inputs.iter().zip(table.iter()) {
                prop_assert_eq!(tag, input.tag);
                prop_assert_eq!(count, input.count);
                prop_assert_eq!(byte_len as usize, input.body.len());
            }

            for (input, &(_, _, byte_len)) in inputs.iter().zip(table.iter()) {
                let start = r.position();
                for _ in 0..byte_len {
                    r.read_u8();
                }
                prop_assert_eq!(&buf[start..start + byte_len as usize], input.body.as_slice());
            }

            prop_assert_eq!(r.position(), buf.len());
        }
    }
}
