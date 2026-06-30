//! Time-delta encoding for binary payloads.

use chrono::{DateTime, Utc};

/// Whole seconds from `t` back to `base`. Returns 0 when `t` is after `base`.
pub fn delta_seconds(base: DateTime<Utc>, t: DateTime<Utc>) -> u32 {
    (base - t).num_seconds().clamp(0, u32::MAX as i64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn future_timestamp_clamps_to_zero() {
        let base = Utc::now();
        assert_eq!(delta_seconds(base, base + chrono::Duration::seconds(120)), 0);
    }

    #[test]
    fn counts_seconds_back_from_base() {
        let base = Utc::now();
        assert_eq!(delta_seconds(base, base - chrono::Duration::seconds(3600)), 3600);
    }
}
