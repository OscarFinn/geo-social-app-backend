mod delta;
mod far;
mod friend_resync;
mod guest;
mod near;
mod stats;

/// Fixed test coordinates shared by every `map::db` test — an arbitrary point (central London)
/// with no significance beyond being a stable centre for distance-based assertions.
pub(super) const LAT: f64 = 51.5074;
pub(super) const LNG: f64 = -0.1278;

/// A fixed "clearly in the past" instant, used as a `since` cursor or backdated stamp value by the
/// delta and stats suites so a subsequent write's bump is observable against a known baseline.
pub(super) const PAST: &str = "2020-01-01T00:00:00Z";
