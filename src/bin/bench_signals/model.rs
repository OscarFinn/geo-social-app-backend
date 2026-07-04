//! The in-memory row shapes this bench seeds, and the scenario they're grouped into.

use chrono::{DateTime, Utc};
use uuid::Uuid;

/// One seeded user — enough to satisfy `posts.user_id` and give the bench readable usernames in
/// `psql`. Namespaced `bench_sig_user_N` so a run can never collide with `loadgen`'s `userN`.
pub struct SeedUser {
    pub id: Uuid,
    pub username: String,
    pub email: String,
}

/// One seeded post. Every scenario post shares a cell, a body, `text_only`/`public`, and
/// `pinned_at == published_at == engagement_at` — the seed only varies what the signal formulas
/// actually read: author, timing, and vote count.
pub struct SeedPost {
    pub id: Uuid,
    pub user_id: Uuid,
    pub lat: f64,
    pub lng: f64,
    pub h3_r9: String,
    pub upvotes: i64,
    pub published_at: DateTime<Utc>,
}

/// A named, seeded scenario: one r9 cell, its users, and its posts. `cell` is carried alongside
/// `posts` (rather than re-derived) so the read-back and cross-check stages don't need to recompute
/// it from a post's lat/lng.
pub struct Scenario {
    pub name: &'static str,
    pub cell: String,
    pub users: Vec<SeedUser>,
    pub posts: Vec<SeedPost>,
}
