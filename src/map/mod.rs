pub mod db;
pub mod far_signals;
pub mod models;
pub mod points_codec;
pub mod routes;

/// Per-phase server timings for one `/map`-family response, in milliseconds.
///
/// Handlers attach this to the response extensions; the `server_timing`
/// middleware reads it and emits each phase as a `Server-Timing` metric. The
/// split lets the client bill the far-grid aggregation as a one-time cost and
/// band off the `near` query time that repeats on every expansion call.
///
/// `far_ms` is `None` on band calls (`inner > 0`), which skip the far grid.
#[derive(Clone, Copy)]
pub struct MapPhaseTimings {
    pub friends_ms: f64,
    pub near_ms: f64,
    pub far_ms: Option<f64>,
}
