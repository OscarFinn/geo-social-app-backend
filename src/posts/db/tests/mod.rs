mod by_ids;
mod guest;
mod lifecycle;
mod listing;
mod stamps;
mod votes;

/// Fixed test coordinates shared by every `posts::db` test — an arbitrary point (central London)
/// with no significance beyond being a stable centre for distance-based assertions.
pub(super) const LAT: f64 = 51.5074;
pub(super) const LNG: f64 = -0.1278;
