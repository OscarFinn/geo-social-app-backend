//! Little-endian column-oriented byte writer for binary response payloads.

/// Serialises typed columns into a growing `Vec<u8>`.
///
/// Each `write_*` method appends one scalar to the internal buffer. `write_column`
/// appends every element of a slice as a single column (all values of one type before
/// moving to the next). Call `finish` to take ownership of the built bytes.
pub struct ColumnWriter {
    buf: Vec<u8>,
}

impl ColumnWriter {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Reserve `capacity` bytes up front to avoid repeated reallocation.
    pub fn with_capacity(capacity: usize) -> Self {
        Self { buf: Vec::with_capacity(capacity) }
    }

    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_i16(&mut self, v: i16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_f64(&mut self, v: f64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Appends a 16-byte UUID (big-endian field order per [`uuid::Uuid::as_bytes`]).
    pub fn write_id(&mut self, bytes: &[u8; 16]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Appends raw bytes verbatim — used to concatenate pre-encoded section bodies into a
    /// tagged-section container (see [`crate::codec::container`]).
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Appends a homogeneous column: calls `f` for every element in `items`.
    pub fn write_column<T, F>(&mut self, items: &[T], mut f: F)
    where
        F: FnMut(&mut Self, &T),
    {
        for item in items {
            f(self, item);
        }
    }

    /// Consumes the writer and returns the assembled byte buffer.
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

// ── Test-only decoder ─────────────────────────────────────────────────────────

/// Cursor over a little-endian byte slice. Only compiled for tests.
#[cfg(test)]
pub struct ColumnReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

#[cfg(test)]
impl<'a> ColumnReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> &[u8] {
        let slice = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        slice
    }

    pub fn read_u8(&mut self) -> u8 {
        self.take(1)[0]
    }

    pub fn read_u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take(4).try_into().unwrap())
    }

    pub fn read_u64(&mut self) -> u64 {
        u64::from_le_bytes(self.take(8).try_into().unwrap())
    }

    pub fn read_i16(&mut self) -> i16 {
        i16::from_le_bytes(self.take(2).try_into().unwrap())
    }

    pub fn read_i32(&mut self) -> i32 {
        i32::from_le_bytes(self.take(4).try_into().unwrap())
    }

    pub fn read_i64(&mut self) -> i64 {
        i64::from_le_bytes(self.take(8).try_into().unwrap())
    }

    pub fn read_f64(&mut self) -> f64 {
        f64::from_le_bytes(self.take(8).try_into().unwrap())
    }

    pub fn read_id(&mut self) -> [u8; 16] {
        self.take(16).try_into().unwrap()
    }

    /// Bytes consumed so far.
    pub fn position(&self) -> usize {
        self.pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalars_round_trip() {
        let mut w = ColumnWriter::new();
        w.write_u8(0xAB);
        w.write_u32(123_456_789);
        w.write_u64(0x0102_0304_0506_0708);
        w.write_i16(-31_000);
        w.write_i32(-99_999);
        w.write_i64(i64::MIN);
        w.write_f64(std::f64::consts::PI);
        let id: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        w.write_id(&id);
        let buf = w.finish();

        let mut r = ColumnReader::new(&buf);
        assert_eq!(r.read_u8(), 0xAB);
        assert_eq!(r.read_u32(), 123_456_789);
        assert_eq!(r.read_u64(), 0x0102_0304_0506_0708);
        assert_eq!(r.read_i16(), -31_000);
        assert_eq!(r.read_i32(), -99_999);
        assert_eq!(r.read_i64(), i64::MIN);
        assert!((r.read_f64() - std::f64::consts::PI).abs() < 1e-15);
        assert_eq!(r.read_id(), id);
        assert_eq!(r.position(), buf.len());
    }

    #[test]
    fn write_column_appends_all_elements() {
        let values: Vec<i32> = vec![-1, 0, 1, i32::MAX];
        let mut w = ColumnWriter::new();
        w.write_column(&values, |w, &v| w.write_i32(v));
        let buf = w.finish();

        let mut r = ColumnReader::new(&buf);
        for &expected in &values {
            assert_eq!(r.read_i32(), expected);
        }
    }
}
