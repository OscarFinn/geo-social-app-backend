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
        assert_eq!(
            delta_seconds(base, base + chrono::Duration::seconds(120)),
            0
        );
    }

    #[test]
    fn counts_seconds_back_from_base() {
        let base = Utc::now();
        assert_eq!(
            delta_seconds(base, base - chrono::Duration::seconds(3600)),
            3600
        );
    }

    #[test]
    fn gap_beyond_u32_max_clamps() {
        let base = DateTime::from_timestamp(0, 0).unwrap();
        let t = DateTime::from_timestamp(-((u32::MAX as i64) + 1_000), 0).unwrap();
        assert_eq!(delta_seconds(base, t), u32::MAX);
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// `delta_seconds` never panics; it's exactly 0 when `t >= base`, and otherwise the
        /// whole-second gap clamped into `u32`'s range.
        #[test]
        fn never_panics_and_clamps_correctly(
            base_secs in -100_000_000_000i64..100_000_000_000,
            t_secs in -100_000_000_000i64..100_000_000_000,
        ) {
            let base = DateTime::from_timestamp(base_secs, 0).unwrap();
            let t = DateTime::from_timestamp(t_secs, 0).unwrap();

            let result = delta_seconds(base, t);

            if t >= base {
                prop_assert_eq!(result, 0);
            } else {
                let expected = (base - t).num_seconds().clamp(0, u32::MAX as i64) as u32;
                prop_assert_eq!(result, expected);
            }
        }
    }
}
