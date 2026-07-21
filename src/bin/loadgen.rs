// Run with: cargo run --bin loadgen
// Generates a large realistic dataset for performance benchmarking.
// Does NOT clear data unless --truncate is passed.
//
// NOTE: jitter sigma (SIGMA_M = 300) should stay in the same ballpark as
// READABLE_RADIUS_M in src/posts/db.rs. If the readable radius shrinks, shrink
// sigma here too so 500m queries still return non-empty result sets.

use argon2::{Argon2, PasswordHasher};
use chrono::{DateTime, Duration, Utc};
use rand::prelude::*;
use rand_distr::Normal;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use std::collections::HashSet;
use std::fmt::Write as FmtWrite;
use std::time::Instant;

// ── Spatial jitter ────────────────────────────────────────────────────────────
// σ in metres. Keep this in the ballpark of READABLE_RADIUS_M (src/posts/db.rs).
const SIGMA_M: f64 = 300.0;

// ── London neighbourhood anchors ──────────────────────────────────────────────
// (name, lat, lng). Matches seed.rs locations; extended to ~17 for denser
// coverage. Posts cluster around each user's home anchor.
const ANCHORS: &[(&str, f64, f64)] = &[
    // From seed.rs
    ("Soho", 51.5130, -0.1310),
    ("Covent Garden", 51.5120, -0.1230),
    ("Camden", 51.5410, -0.1430),
    ("Shoreditch", 51.5240, -0.0790),
    ("South Bank", 51.5060, -0.1150),
    ("Canary Wharf", 51.5040, 0.0200),
    ("Westminster", 51.5000, -0.1270),
    ("Hackney", 51.5450, -0.0570),
    ("Brixton", 51.4620, -0.1150),
    ("Greenwich", 51.4810, 0.0070),
    // Extended
    ("Islington", 51.5362, -0.1033),
    ("Notting Hill", 51.5140, -0.2000),
    ("Peckham", 51.4740, -0.0690),
    ("Bethnal Green", 51.5282, -0.0546),
    ("Putney", 51.4614, -0.2161),
    ("Dalston", 51.5466, -0.0757),
    ("Vauxhall", 51.4855, -0.1228),
];

// ── Uniform-density corridor (movement-delta benchmarking) ─────────────────────
// A rectangle of uniformly-distributed public posts so a 500 m near disc anywhere along the
// north–south centre-line sees a roughly constant count — unlike the Gaussian anchor clusters,
// whose density falls off (which is what makes the /map/delta-vs-/map crossover sweep meaningless).
// Placed at (51.80, -0.10): ~27 km north of the anchor cluster, with zero existing posts within
// 7 km, so the fill is the only density here (near and far both clean). Spans the bench's movement
// path — a 0→1000 m northward move plus the 500 m near disc on each end. The bench pins its movement
// leg to (CORRIDOR_LAT, CORRIDOR_LNG); keep these in sync with benchmarks/map-sweep.sh.
const CORRIDOR_LAT: f64 = 51.8000;
const CORRIDOR_LNG: f64 = -0.1000;
const CORRIDOR_SOUTH_M: f64 = 500.0; // south of the start point (the disc at move = 0)
const CORRIDOR_NORTH_M: f64 = 1500.0; // 1000 m move + the 500 m disc at the far end
const CORRIDOR_HALF_WIDTH_M: f64 = 600.0;

// ── Defaults ──────────────────────────────────────────────────────────────────
const DEFAULT_USERS: usize = 5_000;
const DEFAULT_POSTS: usize = 250_000;
const DEFAULT_SEED: u64 = 42;

// ── Config ────────────────────────────────────────────────────────────────────
struct Config {
    users: usize,
    posts: usize,
    seed: u64,
    truncate: bool,
    around: Option<String>,
    corridor: Option<usize>,
}

impl Config {
    fn from_args() -> Self {
        let mut users = DEFAULT_USERS;
        let mut posts = DEFAULT_POSTS;
        let mut seed = DEFAULT_SEED;
        let mut truncate = false;
        let mut around = None;
        let mut corridor = None;

        let args: Vec<String> = std::env::args().collect();
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--users" => {
                    i += 1;
                    users = args[i].parse().expect("--users must be an integer");
                }
                "--posts" => {
                    i += 1;
                    posts = args[i].parse().expect("--posts must be an integer");
                }
                "--seed" => {
                    i += 1;
                    seed = args[i].parse().expect("--seed must be a u64");
                }
                "--truncate" => truncate = true,
                "--around" => {
                    i += 1;
                    around = Some(args[i].clone());
                }
                "--corridor" => {
                    i += 1;
                    corridor = Some(args[i].parse().expect("--corridor must be an integer"));
                }
                other => eprintln!("unknown arg: {other}"),
            }
            i += 1;
        }

        Config {
            users,
            posts,
            seed,
            truncate,
            around,
            corridor,
        }
    }
}

// ── Weighted pick ─────────────────────────────────────────────────────────────
// weights must sum to 1.0. Returns index of chosen item.
fn weighted<R: Rng>(rng: &mut R, weights: &[f64]) -> usize {
    let r: f64 = rng.r#gen();
    let mut acc = 0.0;
    for (i, w) in weights.iter().enumerate() {
        acc += w;
        if r < acc {
            return i;
        }
    }
    weights.len() - 1
}

// ── Skewed count (exponential-ish via geometric) ───────────────────────────────
// Returns a count with a given mean, clipped to [0, max_voters].
fn skewed_count<R: Rng>(rng: &mut R, mean: f64, cap: usize) -> usize {
    // geometric: P(k) = (1-p)^k * p  →  mean = (1-p)/p  →  p = 1/(mean+1)
    let p = 1.0 / (mean + 1.0);
    let mut n = 0usize;
    while n < cap && rng.r#gen::<f64>() > p {
        n += 1;
    }

    n
}

// ── COPY text helpers ─────────────────────────────────────────────────────────
fn col_str(buf: &mut String, val: &str) {
    // Escape backslash and tab in COPY text format so we never corrupt a row.
    let escaped = val
        .replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n");
    buf.push_str(&escaped);
    buf.push('\t');
}

fn col_null(buf: &mut String) {
    buf.push_str("\\N\t");
}

fn col_opt_str(buf: &mut String, val: Option<&str>) {
    match val {
        Some(v) => col_str(buf, v),
        None => col_null(buf),
    }
}

fn col_ts(buf: &mut String, ts: DateTime<Utc>) {
    write!(buf, "{}\t", ts.format("%Y-%m-%d %H:%M:%S%.6f+00")).unwrap();
}

fn col_opt_ts(buf: &mut String, ts: Option<DateTime<Utc>>) {
    match ts {
        Some(t) => col_ts(buf, t),
        None => col_null(buf),
    }
}

fn end_row(buf: &mut String) {
    // Replace the trailing tab with a newline to terminate the row.
    if buf.ends_with('\t') {
        buf.pop();
    }
    buf.push('\n');
}

// ── In-memory row types ───────────────────────────────────────────────────────

struct User {
    id: Uuid,
    username: String,
    email: String,
    display_name: Option<String>,
    bio: Option<String>,
    avatar_key: Option<String>,
    anchor_idx: usize,
    created_at: DateTime<Utc>,
}

struct Post {
    id: Uuid,
    user_id: Uuid,
    body: String,
    lat: f64,
    lng: f64,
    h3_r9: String,
    image_key: Option<String>,
    post_type: &'static str,  // 'camera' | 'album' | 'text_only'
    visibility: &'static str, // 'public' | 'friends' | 'private'
    pinned_at: DateTime<Utc>,
    published_at: Option<DateTime<Utc>>,
    engagement_at: DateTime<Utc>,
}

struct Vote {
    user_id: Uuid,
    post_id: Uuid,
    direction: &'static str,
    created_at: DateTime<Utc>,
}

struct Comment {
    id: Uuid,
    post_id: Uuid,
    user_id: Uuid,
    body: String,
    created_at: DateTime<Utc>,
}

struct Friendship {
    user_id: Uuid,
    friend_id: Uuid,
    created_at: DateTime<Utc>,
}

struct FriendRequest {
    id: Uuid,
    requester_id: Uuid,
    addressee_id: Uuid,
    created_at: DateTime<Utc>,
}

// ── Generation ────────────────────────────────────────────────────────────────

// Pools for realistic-looking profile fields so /users/{id} and /users/search exercise the
// display_name path, not just usernames.
const FIRST_NAMES: &[&str] = &[
    "Alex", "Sam", "Jordan", "Taylor", "Casey", "Riley", "Morgan", "Jamie", "Avery", "Quinn",
    "Charlie", "Skyler", "Devon", "Reese", "Drew", "Cameron", "Emerson", "Harper", "Rowan", "John", 
    "Sage", "Geoff", "Cool Doug", "Jeremiah", "Bob", "Tarquin", "Oscar", "George", "Terry", "Bobathan", 
    "Mark", "Sarah", "Sophie", "Rosie", "Heather", "Josita", "Gertrude", "Ermentrude", "Mary", "Michael"
];
const LAST_NAMES: &[&str] = &[
    "Smith", "Jones", "Garcia", "Nguyen", "Patel", "Kim", "Muller", "Rossi", "Silva", "Khan",
    "Walker", "Hayes", "Brooks", "Reed", "Foster", "Bennett", "Murphy", "Sullivan", "Ellis",
    "Ward", "Truss", "Burnham", "Sunak", "May", "Clarkson", "Hammond", "Finn", "Baron", "Plummer",
];
const BIOS: &[&str] = &[
    "Local explorer and coffee enthusiast.",
    "Here for the neighbourhood gossip.",
    "Posting whatever I stumble across.",
    "Photographer, sometimes.",
    "Just passing through.",
    "Dog walker. Knows every park bench.",
    "Always looking for the next good spot.",
    "Hyper-local, hyper-curious.",
    "I walk the lonely roads, to find the cool spots for you",
    "I miss vine.",
];

// Low-index users guaranteed a few incoming + outgoing friend requests, so the bench user
// (user0) always has non-empty /me/friend-requests lists.
const GUARANTEED_REQ_USERS: usize = 16;

fn generate_users(
    cfg: &Config,
    rng: &mut StdRng,
    anchors: &[(&str, f64, f64)],
    pinned_anchor: Option<usize>,
    offset: usize,
) -> Vec<User> {
    let now = Utc::now();
    (0..cfg.users)
        .map(|i| {
            let n = offset + i;
            let display_name = (rng.r#gen::<f64>() < 0.70).then(|| {
                format!(
                    "{} {}",
                    FIRST_NAMES[rng.gen_range(0..FIRST_NAMES.len())],
                    LAST_NAMES[rng.gen_range(0..LAST_NAMES.len())]
                )
            });
            let bio =
                (rng.r#gen::<f64>() < 0.40).then(|| BIOS[rng.gen_range(0..BIOS.len())].to_string());
            let avatar_key =
                (rng.r#gen::<f64>() < 0.30).then(|| format!("avatars/{}.webp", Uuid::new_v4()));
            User {
                id: Uuid::now_v7(),
                username: format!("user{n}"),
                email: format!("user{n}@example.com"),
                display_name,
                bio,
                avatar_key,
                anchor_idx: pinned_anchor.unwrap_or_else(|| rng.gen_range(0..anchors.len())),
                // Random created_at within last 3 years (unused field but realistic)
                created_at: now - Duration::seconds(rng.gen_range(0..3 * 365 * 86400)),
            }
        })
        .collect()
}

fn generate_posts(
    cfg: &Config,
    rng: &mut StdRng,
    users: &[User],
    anchors: &[(&str, f64, f64)],
) -> Vec<Post> {
    let now = Utc::now();
    let two_years_secs = 2 * 365 * 86400i64;

    let post_type_weights = [0.50f64, 0.35, 0.15]; // text_only, camera, album
    let visibility_weights = [0.80f64, 0.15, 0.05]; // public, friends, private
    let draft_prob = 0.02f64;

    (0..cfg.posts)
        .map(|i| {
            let user = &users[rng.gen_range(0..users.len())];
            let (_, anchor_lat, anchor_lng) = anchors[user.anchor_idx];

            // Gaussian jitter in metres → degrees
            let sigma_lat = SIGMA_M / 111_320.0;
            let sigma_lng = SIGMA_M / (111_320.0 * anchor_lat.to_radians().cos());
            let norm_lat = Normal::new(0.0, sigma_lat).unwrap();
            let norm_lng = Normal::new(0.0, sigma_lng).unwrap();
            let lat = anchor_lat + norm_lat.sample(rng);
            let lng = anchor_lng + norm_lng.sample(rng);

            let h3_r9 = backend::posts::geo::h3_cells(lat, lng).expect("valid coordinates");

            let pt_idx = weighted(rng, &post_type_weights);
            let post_type = ["text_only", "camera", "album"][pt_idx];
            let image_key = if post_type != "text_only" {
                Some(format!("posts/{}.webp", Uuid::new_v4()))
            } else {
                None
            };

            let vis_idx = weighted(rng, &visibility_weights);
            let visibility = ["public", "friends", "private"][vis_idx];

            // pinned_at: random moment within last 2 years
            let pinned_at = now - Duration::seconds(rng.gen_range(0..two_years_secs));

            // 2% are drafts: published_at = NULL; rest: published_at = pinned_at
            let is_draft = rng.r#gen::<f64>() < draft_prob;
            let published_at = if is_draft { None } else { Some(pinned_at) };
            let engagement_at = published_at.unwrap_or(pinned_at);

            // Simple body — word index keeps it varied; no tabs/newlines/backslashes
            let bodies = [
                "Great spot, worth checking out",
                "Something interesting happening here today",
                "Hidden gem that not many people know about",
                "Busy but the atmosphere makes up for it",
                "Came here on a whim and was not disappointed",
                "Classic London in all the right ways",
                "The view from here is genuinely something",
                "Always a good time at this spot",
                "Not what I expected but pleasantly surprised",
                "Local favourite for good reason",
                "Discovered this by accident and glad I did",
                "Worth making the trip even if you are not nearby",
                "Perfect for a weekday afternoon",
                "Gets crowded at weekends but still worth it",
                "Quiet side street with a lot going on",
                "One of those places that feels like a secret",
                "The kind of spot you tell your friends about",
                "Been coming here for years, still love it",
                "New and already feels like it belongs here",
                "Everything you want from a local spot",
                "[Local Politician] eats big dinners.",
                "Why is there always a plate of bananas here?",
                "I got stung by a bee here :(",
                "Cool spot for a picnic",
                "I saw a cool bird here",
                "A pigeon likes to hang out here. Bring bread!",
                "Used to be cool when it was less well known",
                "This is where I come to read poetry",
                "HI MUM!",
                "HI DAD!",
                    
            ];
            let body = bodies[i % bodies.len()].to_string();

            Post {
                id: Uuid::now_v7(),
                user_id: user.id,
                body,
                lat,
                lng,
                h3_r9,
                image_key,
                post_type,
                visibility,
                pinned_at,
                published_at,
                engagement_at,
            }
        })
        .collect()
}

/// Uniformly-distributed public posts filling the benchmark corridor (see the `CORRIDOR_*` consts).
/// All public + published, so the whole block is readable near-layer density for any caller — a flat
/// disc count along the movement path, which the Gaussian anchor clusters don't give.
fn generate_corridor_posts(count: usize, rng: &mut StdRng, users: &[User]) -> Vec<Post> {
    let now = Utc::now();
    let two_years_secs = 2 * 365 * 86400i64;
    let lat_lo = CORRIDOR_LAT - CORRIDOR_SOUTH_M / 111_320.0;
    let lat_hi = CORRIDOR_LAT + CORRIDOR_NORTH_M / 111_320.0;
    let lng_half = CORRIDOR_HALF_WIDTH_M / (111_320.0 * CORRIDOR_LAT.to_radians().cos());

    (0..count)
        .map(|_| {
            let user = &users[rng.gen_range(0..users.len())];
            let lat = rng.gen_range(lat_lo..lat_hi);
            let lng = rng.gen_range(CORRIDOR_LNG - lng_half..CORRIDOR_LNG + lng_half);
            let h3_r9 = backend::posts::geo::h3_cells(lat, lng).expect("valid coordinates");
            let pinned_at = now - Duration::seconds(rng.gen_range(0..two_years_secs));
            Post {
                id: Uuid::now_v7(),
                user_id: user.id,
                body: "Corridor benchmark post".to_string(),
                lat,
                lng,
                h3_r9,
                image_key: None,
                post_type: "text_only",
                visibility: "public",
                pinned_at,
                published_at: Some(pinned_at),
                engagement_at: pinned_at,
            }
        })
        .collect()
}

fn generate_votes(rng: &mut StdRng, users: &[User], posts: &[Post]) -> Vec<Vote> {
    let now = Utc::now();
    let mut votes = Vec::new();

    for post in posts {
        // Skewed vote count: mean ~3, cap at user count
        let n = skewed_count(rng, 3.0, users.len());
        if n == 0 {
            continue;
        }

        // Pick n distinct voters (reservoir sample into a set)
        let mut seen: HashSet<usize> = HashSet::with_capacity(n);
        let mut attempts = 0usize;
        while seen.len() < n && attempts < n * 10 {
            seen.insert(rng.gen_range(0..users.len()));
            attempts += 1;
        }

        for voter_idx in seen {
            let direction = if rng.r#gen::<f64>() < 0.85 {
                "up"
            } else {
                "down"
            };
            let created_at = post
                .published_at
                .map(|p| p + Duration::seconds(rng.gen_range(0..86400 * 30)))
                .unwrap_or(now);
            votes.push(Vote {
                user_id: users[voter_idx].id,
                post_id: post.id,
                direction,
                created_at: created_at.min(now),
            });
        }
    }

    votes
}

fn generate_comments(rng: &mut StdRng, users: &[User], posts: &[Post]) -> Vec<Comment> {
    let now = Utc::now();
    let comment_bodies = [
        "Agreed, good spot",
        "Went here last week, can confirm",
        "Which part exactly?",
        "Thanks for sharing this",
        "Been meaning to check this out",
        "Saw this too, you are right",
        "Worth the trip from across town",
        "How busy is it on weekends?",
        "Best time to go is early morning",
        "I walk past here all the time",
        "Good to know, will check it out",
        "Classic, never gets old",
        "Is this still on? Going tomorrow",
        "Glad someone posted about this",
        "Underrated spot for sure",
        "Wow! What a find!",
        "Anyone want to hang out here later?",
        "I didn't see the cool bird :(",
    ];

    let mut comments = Vec::new();
    for post in posts {
        let n = skewed_count(rng, 1.5, 20);
        for _ in 0..n {
            let author = &users[rng.gen_range(0..users.len())];
            let body = comment_bodies[rng.gen_range(0..comment_bodies.len())].to_string();
            let base = post.published_at.unwrap_or(post.pinned_at);
            let created_at = (base + Duration::seconds(rng.gen_range(0..86400 * 60))).min(now);
            comments.push(Comment {
                id: Uuid::now_v7(),
                post_id: post.id,
                user_id: author.id,
                body,
                created_at,
            });
        }
    }
    comments
}

fn generate_friendships(
    rng: &mut StdRng,
    users: &[User],
    anchors: &[(&str, f64, f64)],
) -> Vec<Friendship> {
    let now = Utc::now();
    // Group user indices by anchor for same-anchor bias
    let mut by_anchor: Vec<Vec<usize>> = vec![Vec::new(); anchors.len()];
    for (i, u) in users.iter().enumerate() {
        by_anchor[u.anchor_idx].push(i);
    }

    let mut pairs: HashSet<(usize, usize)> = HashSet::new();
    let mut friendships = Vec::new();

    for (i, user) in users.iter().enumerate() {
        let n = skewed_count(rng, 15.0, 100);
        for _ in 0..n {
            // 70% same-anchor, 30% any user
            let j = if rng.r#gen::<f64>() < 0.70 {
                let bucket = &by_anchor[user.anchor_idx];
                if bucket.len() <= 1 {
                    rng.gen_range(0..users.len())
                } else {
                    bucket[rng.gen_range(0..bucket.len())]
                }
            } else {
                rng.gen_range(0..users.len())
            };

            if j == i {
                continue;
            }
            let pair = if i < j { (i, j) } else { (j, i) };
            if pairs.insert(pair) {
                let created_at = now - Duration::seconds(rng.gen_range(0..365 * 86400));
                // Two directed rows per friendship
                friendships.push(Friendship {
                    user_id: users[i].id,
                    friend_id: users[j].id,
                    created_at,
                });
                friendships.push(Friendship {
                    user_id: users[j].id,
                    friend_id: users[i].id,
                    created_at,
                });
            }
        }
    }

    friendships
}

// Append a pending request i→j, unless they are the same user, already friends (either
// direction), or a request already exists for the pair (either direction — a reverse request
// would auto-accept in the app, so we never emit both).
#[allow(clippy::too_many_arguments)]
fn push_request(
    rng: &mut StdRng,
    now: DateTime<Utc>,
    users: &[User],
    friends: &HashSet<(Uuid, Uuid)>,
    seen: &mut HashSet<(usize, usize)>,
    requests: &mut Vec<FriendRequest>,
    i: usize,
    j: usize,
) {
    if i == j || friends.contains(&(users[i].id, users[j].id)) {
        return;
    }
    let undirected = if i < j { (i, j) } else { (j, i) };
    if !seen.insert(undirected) {
        return;
    }
    requests.push(FriendRequest {
        id: Uuid::now_v7(),
        requester_id: users[i].id,
        addressee_id: users[j].id,
        created_at: now - Duration::seconds(rng.gen_range(0..30 * 86400)),
    });
}

fn generate_friend_requests(
    rng: &mut StdRng,
    users: &[User],
    friendships: &[Friendship],
) -> Vec<FriendRequest> {
    let now = Utc::now();

    // Directed friendship edges (both directions are already present in `friendships`).
    let friends: HashSet<(Uuid, Uuid)> = friendships
        .iter()
        .map(|f| (f.user_id, f.friend_id))
        .collect();

    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    let mut requests = Vec::new();

    // Guarantee coverage for the low-index bench users: a few outgoing + incoming each.
    let guaranteed = GUARANTEED_REQ_USERS.min(users.len());
    for i in 0..guaranteed {
        for _ in 0..3 {
            let out = rng.gen_range(0..users.len());
            push_request(rng, now, users, &friends, &mut seen, &mut requests, i, out);
            let incoming = rng.gen_range(0..users.len());
            push_request(
                rng,
                now,
                users,
                &friends,
                &mut seen,
                &mut requests,
                incoming,
                i,
            );
        }
    }

    // General population: each user has a skewed-small number of outstanding requests.
    for i in 0..users.len() {
        let n = skewed_count(rng, 1.5, 8);
        for _ in 0..n {
            let j = rng.gen_range(0..users.len());
            push_request(rng, now, users, &friends, &mut seen, &mut requests, i, j);
        }
    }

    requests
}

// ── COPY serialisers ─────────────────────────────────────────────────────────

fn users_copy_row(buf: &mut String, u: &User, password_hash: &str) {
    col_str(buf, &u.id.to_string());
    col_str(buf, &u.username);
    col_str(buf, &u.email);
    col_str(buf, password_hash);
    col_opt_str(buf, u.display_name.as_deref());
    col_opt_str(buf, u.bio.as_deref());
    col_opt_str(buf, u.avatar_key.as_deref());
    col_ts(buf, u.created_at);
    end_row(buf);
}

fn posts_stage_copy_row(buf: &mut String, p: &Post) {
    col_str(buf, &p.id.to_string());
    col_str(buf, &p.user_id.to_string());
    col_str(buf, &p.body);
    write!(buf, "{}\t{}\t", p.lat, p.lng).unwrap();
    col_str(buf, &p.h3_r9);
    col_opt_str(buf, p.image_key.as_deref());
    col_str(buf, p.post_type);
    col_str(buf, p.visibility);
    col_ts(buf, p.pinned_at);
    col_opt_ts(buf, p.published_at);
    col_ts(buf, p.engagement_at);
    end_row(buf);
}

fn votes_copy_row(buf: &mut String, v: &Vote) {
    col_str(buf, &v.user_id.to_string());
    col_str(buf, &v.post_id.to_string());
    col_str(buf, v.direction);
    col_ts(buf, v.created_at);
    end_row(buf);
}

fn comments_copy_row(buf: &mut String, c: &Comment) {
    col_str(buf, &c.id.to_string());
    col_str(buf, &c.post_id.to_string());
    col_str(buf, &c.user_id.to_string());
    col_str(buf, &c.body);
    col_ts(buf, c.created_at);
    end_row(buf);
}

fn friendships_copy_row(buf: &mut String, f: &Friendship) {
    col_str(buf, &f.user_id.to_string());
    col_str(buf, &f.friend_id.to_string());
    col_ts(buf, f.created_at);
    end_row(buf);
}

fn friend_requests_copy_row(buf: &mut String, r: &FriendRequest) {
    col_str(buf, &r.id.to_string());
    col_str(buf, &r.requester_id.to_string());
    col_str(buf, &r.addressee_id.to_string());
    col_ts(buf, r.created_at);
    end_row(buf);
}

// ── COPY sender ──────────────────────────────────────────────────────────────
// Serialises rows into a text buffer, flushing every CHUNK_ROWS rows.
const CHUNK_ROWS: usize = 10_000;

async fn copy_table<T, F>(
    conn: &mut sqlx::PgConnection,
    stmt: &str,
    rows: &[T],
    row_fn: F,
) -> anyhow::Result<()>
where
    F: Fn(&mut String, &T),
{
    let mut copy = conn.copy_in_raw(stmt).await?;

    let mut buf = String::with_capacity(CHUNK_ROWS * 128);
    for (i, row) in rows.iter().enumerate() {
        row_fn(&mut buf, row);
        if (i + 1) % CHUNK_ROWS == 0 {
            copy.send(buf.as_bytes()).await?;
            buf.clear();
        }
    }
    if !buf.is_empty() {
        copy.send(buf.as_bytes()).await?;
    }
    copy.finish().await?;
    Ok(())
}

// ── Main ──────────────────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    let cfg = Config::from_args();
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");

    // Extra anchors from .env (gitignored): LOADGEN_EXTRA_ANCHORS=Name:lat:lng;Name2:lat2:lng2
    let mut extra_anchors: Vec<(String, f64, f64)> = Vec::new();
    if let Ok(raw) = std::env::var("LOADGEN_EXTRA_ANCHORS") {
        for part in raw.split(';').filter(|s| !s.trim().is_empty()) {
            let fields: Vec<&str> = part.splitn(3, ':').collect();
            match fields.as_slice() {
                [name, lat, lng] => {
                    let lat = lat
                        .trim()
                        .parse::<f64>()
                        .expect("LOADGEN_EXTRA_ANCHORS: invalid lat");
                    let lng = lng
                        .trim()
                        .parse::<f64>()
                        .expect("LOADGEN_EXTRA_ANCHORS: invalid lng");
                    extra_anchors.push((name.trim().to_string(), lat, lng));
                }
                _ => panic!("LOADGEN_EXTRA_ANCHORS: expected Name:lat:lng, got {part:?}"),
            }
        }
    }
    let extra_refs: Vec<(&str, f64, f64)> = extra_anchors
        .iter()
        .map(|(n, lat, lng)| (n.as_str(), *lat, *lng))
        .collect();
    let anchors: Vec<(&str, f64, f64)> = ANCHORS.iter().copied().chain(extra_refs).collect();

    let pinned_anchor = cfg.around.as_deref().map(|name| {
        anchors
            .iter()
            .position(|(n, _, _)| n.eq_ignore_ascii_case(name))
            .unwrap_or_else(|| {
                let names: Vec<&str> = anchors.iter().map(|(n, _, _)| *n).collect();
                panic!(
                    "--around {name:?} not found; available: {}",
                    names.join(", ")
                )
            })
    });

    println!(
        "loadgen: {} users / {} posts / seed {} / truncate={} / anchors={}{}",
        cfg.users,
        cfg.posts,
        cfg.seed,
        cfg.truncate,
        anchors.len(),
        pinned_anchor
            .map(|i| format!(" / around={}", anchors[i].0))
            .unwrap_or_default(),
    );

    let total_start = Instant::now();

    // ── Pool ────────────────────────────────────────────────────────────────
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await?;
    let mut conn = pool.acquire().await?;

    // ── User offset ──────────────────────────────────────────────────────────
    // When not truncating, find the next available userN index so additive runs
    // don't collide with existing usernames.
    let user_offset: usize = if cfg.truncate {
        0
    } else {
        let (max,): (Option<i64>,) = sqlx::query_as(
            "SELECT MAX(SUBSTRING(username FROM 5)::bigint) FROM users WHERE username ~ '^user[0-9]+$'"
        )
        .fetch_one(&mut *conn)
        .await?;
        let offset = max.map(|n| n as usize + 1).unwrap_or(0);
        if offset > 0 {
            println!("→ additive run: users will start at user{offset}");
        }
        offset
    };

    // ── Single Argon2 hash ───────────────────────────────────────────────────
    // One hash shared by all users. Hashing per-user would take minutes.
    // Salt is derived from the seed (via a separate RNG so it doesn't affect
    // the main generation sequence) — same seed → same hash every run.
    print!("Hashing password... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let hash_start = Instant::now();
    let mut salt_bytes = [0u8; 16];
    StdRng::seed_from_u64(cfg.seed).fill_bytes(&mut salt_bytes);
    let password_hash = Argon2::default()
        .hash_password_with_salt(b"password123", &salt_bytes)
        .expect("argon2 hash failed")
        .to_string();
    println!("done ({:.1}s)", hash_start.elapsed().as_secs_f32());

    // ── Generate in memory ───────────────────────────────────────────────────
    let mut rng = StdRng::seed_from_u64(cfg.seed);

    print!("Generating {} users... ", cfg.users);
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let users = generate_users(&cfg, &mut rng, &anchors, pinned_anchor, user_offset);
    println!("done");

    print!("Generating {} posts... ", cfg.posts);
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let mut posts = generate_posts(&cfg, &mut rng, &users, &anchors);
    if let Some(n) = cfg.corridor {
        println!("→ corridor: {n} uniform-density posts at ({CORRIDOR_LAT}, {CORRIDOR_LNG})");
        posts.extend(generate_corridor_posts(n, &mut rng, &users));
    }
    println!("done");

    print!("Generating votes... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let votes = generate_votes(&mut rng, &users, &posts);
    println!("{} done", votes.len());

    print!("Generating comments... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let comments = generate_comments(&mut rng, &users, &posts);
    println!("{} done", comments.len());

    print!("Generating friendships... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let friendships = generate_friendships(&mut rng, &users, &anchors);
    println!(
        "{} rows ({} pairs) done",
        friendships.len(),
        friendships.len() / 2
    );

    print!("Generating friend requests... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let friend_requests = generate_friend_requests(&mut rng, &users, &friendships);
    println!("{} done", friend_requests.len());

    // ── Truncate ─────────────────────────────────────────────────────────────
    if cfg.truncate {
        println!("Truncating tables...");
        sqlx::query("TRUNCATE friend_requests, friendships, votes, comments, posts, users CASCADE")
            .execute(&mut *conn)
            .await?;
    }

    // ── COPY users ───────────────────────────────────────────────────────────
    print!("COPY users... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let t = Instant::now();
    copy_table(
        &mut conn,
        "COPY users (id, username, email, password_hash, display_name, bio, avatar_key, created_at) FROM STDIN WITH (FORMAT text)",
        &users,
        |buf, u| users_copy_row(buf, u, &password_hash),
    )
    .await?;
    println!("done ({:.1}s)", t.elapsed().as_secs_f32());

    // ── COPY posts via staging table ─────────────────────────────────────────
    print!("COPY posts (staging)... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let t = Instant::now();

    sqlx::query(
        "CREATE TEMP TABLE posts_stage (
            id uuid, user_id uuid, body text,
            lat double precision, lng double precision,
            h3_r9 text,
            image_key text, post_type text, visibility text,
            pinned_at timestamptz, published_at timestamptz, engagement_at timestamptz
        )",
    )
    .execute(&mut *conn)
    .await?;

    copy_table(
        &mut conn,
        "COPY posts_stage (id, user_id, body, lat, lng, h3_r9, image_key, post_type, visibility, pinned_at, published_at, engagement_at) FROM STDIN WITH (FORMAT text)",
        &posts,
        posts_stage_copy_row,
    )
    .await?;

    sqlx::query(
        "INSERT INTO posts
             (id, user_id, body, location,
              h3_r9, image_key, post_type, visibility,
              pinned_at, published_at, engagement_at)
         SELECT id, user_id, body,
                ST_SetSRID(ST_MakePoint(lng, lat), 4326),
                h3_r9, image_key, post_type::post_type, visibility::visibility,
                pinned_at, published_at, engagement_at
         FROM posts_stage",
    )
    .execute(&mut *conn)
    .await?;

    println!("done ({:.1}s)", t.elapsed().as_secs_f32());

    // ── COPY votes ───────────────────────────────────────────────────────────
    print!("COPY votes... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let t = Instant::now();
    copy_table(
        &mut conn,
        "COPY votes (user_id, post_id, direction, created_at) FROM STDIN WITH (FORMAT text)",
        &votes,
        votes_copy_row,
    )
    .await?;
    println!("done ({:.1}s)", t.elapsed().as_secs_f32());

    // ── COPY comments ────────────────────────────────────────────────────────
    print!("COPY comments... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let t = Instant::now();
    copy_table(
        &mut conn,
        "COPY comments (id, post_id, user_id, body, created_at) FROM STDIN WITH (FORMAT text)",
        &comments,
        comments_copy_row,
    )
    .await?;
    println!("done ({:.1}s)", t.elapsed().as_secs_f32());

    // ── COPY friendships ─────────────────────────────────────────────────────
    print!("COPY friendships... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let t = Instant::now();
    copy_table(
        &mut conn,
        "COPY friendships (user_id, friend_id, created_at) FROM STDIN WITH (FORMAT text)",
        &friendships,
        friendships_copy_row,
    )
    .await?;
    println!("done ({:.1}s)", t.elapsed().as_secs_f32());

    // ── COPY friend_requests ─────────────────────────────────────────────────
    print!("COPY friend_requests... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let t = Instant::now();
    copy_table(
        &mut conn,
        "COPY friend_requests (id, requester_id, addressee_id, created_at) FROM STDIN WITH (FORMAT text)",
        &friend_requests,
        friend_requests_copy_row,
    )
    .await?;
    println!("done ({:.1}s)", t.elapsed().as_secs_f32());

    // ── Recompute denormalised vote counts ───────────────────────────────────
    print!("Recomputing vote counts... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let t = Instant::now();
    sqlx::query(
        "UPDATE posts p SET
             upvotes   = COALESCE(v.up,   0),
             downvotes = COALESCE(v.down, 0)
         FROM (
             SELECT post_id,
                    count(*) FILTER (WHERE direction = 'up')   AS up,
                    count(*) FILTER (WHERE direction = 'down') AS down
             FROM votes GROUP BY post_id
         ) v
         WHERE p.id = v.post_id",
    )
    .execute(&mut *conn)
    .await?;
    println!("done ({:.1}s)", t.elapsed().as_secs_f32());

    // ── ANALYZE ──────────────────────────────────────────────────────────────
    print!("ANALYZE... ");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let t = Instant::now();
    sqlx::query("ANALYZE users, posts, votes, comments, friendships")
        .execute(&mut *conn)
        .await?;
    println!("done ({:.1}s)", t.elapsed().as_secs_f32());

    // ── Row counts ───────────────────────────────────────────────────────────
    let (n_users,): (i64,) = sqlx::query_as("SELECT count(*) FROM users")
        .fetch_one(&mut *conn)
        .await?;
    let (n_posts,): (i64,) = sqlx::query_as("SELECT count(*) FROM posts")
        .fetch_one(&mut *conn)
        .await?;
    let (n_votes,): (i64,) = sqlx::query_as("SELECT count(*) FROM votes")
        .fetch_one(&mut *conn)
        .await?;
    let (n_comments,): (i64,) = sqlx::query_as("SELECT count(*) FROM comments")
        .fetch_one(&mut *conn)
        .await?;
    let (n_friends,): (i64,) = sqlx::query_as("SELECT count(*) FROM friendships")
        .fetch_one(&mut *conn)
        .await?;

    println!("\nDone in {:.1}s", total_start.elapsed().as_secs_f32());
    println!("  users:       {n_users}");
    println!("  posts:       {n_posts}");
    println!("  votes:       {n_votes}");
    println!("  comments:    {n_comments}");
    println!("  friendships: {n_friends} rows ({} pairs)", n_friends / 2);
    println!("\nAll users: password123");

    Ok(())
}
