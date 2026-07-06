// Run with: cargo run --bin seed
// Clears all existing data and inserts dev fixtures.
// All users get password: password123

use argon2::{Argon2, PasswordHasher};
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

fn hash_pw(pw: &str) -> String {
    Argon2::default()
        .hash_password(pw.as_bytes())
        .unwrap()
        .to_string()
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&url)
        .await?;

    println!("Clearing existing data...");
    sqlx::query("TRUNCATE votes, comments, posts, users CASCADE")
        .execute(&pool)
        .await?;

    // ── Users ─────────────────────────────────────────────────────────────────

    println!("Seeding users (password: password123)...");
    let hash = hash_pw("password123");
    let mut uid: Vec<Uuid> = Vec::new();
    for (name, email) in [
        ("alice", "alice@example.com"),
        ("bob", "bob@example.com"),
        ("carol", "carol@example.com"),
        ("dave", "dave@example.com"),
        ("eve", "eve@example.com"),
    ] {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (username, email, password_hash) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(name)
        .bind(email)
        .bind(&hash)
        .fetch_one(&pool)
        .await?;
        uid.push(id);
        println!("  {name}");
    }
    let (alice, bob, carol, dave, eve) = (uid[0], uid[1], uid[2], uid[3], uid[4]);

    // ── Posts ─────────────────────────────────────────────────────────────────
    // Layout:
    //   Soho          — 6 posts, very tight coords → stacked map tiles
    //   Covent Garden — 5 posts
    //   Camden        — 5 posts
    //   Shoreditch    — 5 posts
    //   South Bank    — 4 posts
    //   Canary Wharf  — 4 posts
    //   Westminster   — 4 posts
    //   Hackney       — 4 posts
    //   Brixton       — 3 posts
    //   Greenwich     — 3 posts

    // (author, lat, lng, body, image_url)
    let posts: &[(Uuid, f64, f64, &str, Option<&str>)] = &[
        // Soho
        (
            alice,
            51.5130,
            -0.1310,
            "Great coffee spot in Soho, always busy on weekends",
            Some("https://picsum.photos/seed/soho1/800/600"),
        ),
        (
            bob,
            51.5131,
            -0.1311,
            "Jazz bar just opened here, incredible atmosphere",
            None,
        ),
        (
            carol,
            51.5129,
            -0.1309,
            "Street food market every Thursday lunchtime",
            Some("https://picsum.photos/seed/soho3/800/600"),
        ),
        (
            alice,
            51.5132,
            -0.1308,
            "Best ramen in London, fight me",
            None,
        ),
        (
            dave,
            51.5128,
            -0.1312,
            "New gallery opening this weekend, free entry before 6pm",
            None,
        ),
        (
            eve,
            51.5130,
            -0.1310,
            "Late night bookshop, open till midnight",
            Some("https://picsum.photos/seed/soho6/800/600"),
        ),
        // Covent Garden
        (
            bob,
            51.5120,
            -0.1230,
            "Street performers outside the market today, incredible skill",
            Some("https://picsum.photos/seed/cg1/800/600"),
        ),
        (
            carol,
            51.5118,
            -0.1228,
            "The market is packed but the vibes are good",
            None,
        ),
        (
            alice,
            51.5122,
            -0.1232,
            "Hidden courtyard bar, ask the bartender about the back room",
            None,
        ),
        (
            dave,
            51.5119,
            -0.1225,
            "Just witnessed an impromptu opera performance here",
            None,
        ),
        (
            eve,
            51.5121,
            -0.1234,
            "Flower stall has some stunning arrangements today",
            Some("https://picsum.photos/seed/cg5/800/600"),
        ),
        // Camden
        (
            carol,
            51.5410,
            -0.1430,
            "Camden Market is heaving today, absolutely worth it",
            Some("https://picsum.photos/seed/cam1/800/600"),
        ),
        (
            alice,
            51.5412,
            -0.1428,
            "New street art appeared overnight on the canal bridge",
            Some("https://picsum.photos/seed/cam2/800/600"),
        ),
        (
            bob,
            51.5408,
            -0.1432,
            "Vinyl record haul from the market, absolute gems",
            None,
        ),
        (
            eve,
            51.5411,
            -0.1425,
            "Canal walk at sunset here is genuinely stunning",
            Some("https://picsum.photos/seed/cam4/800/600"),
        ),
        (
            dave,
            51.5409,
            -0.1435,
            "Found a tiny vintage bookshop nobody knows about",
            None,
        ),
        // Shoreditch
        (
            dave,
            51.5240,
            -0.0790,
            "Banksy spotted near Brick Lane, or at least someone very good",
            Some("https://picsum.photos/seed/sho1/800/600"),
        ),
        (
            alice,
            51.5242,
            -0.0788,
            "Pop-up art installation in the old factory building",
            Some("https://picsum.photos/seed/sho2/800/600"),
        ),
        (
            bob,
            51.5238,
            -0.0792,
            "Bagel shop queue around the block but worth every minute",
            None,
        ),
        (
            carol,
            51.5241,
            -0.0785,
            "Coffee prices here are criminal but the roast is incredible",
            None,
        ),
        (
            eve,
            51.5239,
            -0.0794,
            "Spitalfields Market has good stuff on Thursdays",
            Some("https://picsum.photos/seed/sho5/800/600"),
        ),
        // South Bank
        (
            eve,
            51.5060,
            -0.1150,
            "Watching the Thames from Tate Modern steps, perfect afternoon",
            Some("https://picsum.photos/seed/sb1/800/600"),
        ),
        (
            alice,
            51.5058,
            -0.1148,
            "Skate park under the bridge is always active",
            None,
        ),
        (
            bob,
            51.5062,
            -0.1152,
            "Book market under Waterloo Bridge, actual hidden gem",
            None,
        ),
        (
            carol,
            51.5059,
            -0.1145,
            "Street food festival this weekend, loads of good options",
            Some("https://picsum.photos/seed/sb4/800/600"),
        ),
        // Canary Wharf
        (
            carol,
            51.5040,
            0.0200,
            "Rooftop bar with views over the docks is something else",
            Some("https://picsum.photos/seed/cw1/800/600"),
        ),
        (
            dave,
            51.5038,
            0.0202,
            "The underground shopping labyrinth takes weeks to learn",
            None,
        ),
        (
            alice,
            51.5042,
            0.0198,
            "Lunchtime food trucks decent if you get there early",
            None,
        ),
        (
            bob,
            51.5039,
            0.0205,
            "Winter lights installation is back, worth the trip",
            Some("https://picsum.photos/seed/cw4/800/600"),
        ),
        // Westminster
        (
            dave,
            51.5000,
            -0.1270,
            "Parliament Square at 6am is genuinely peaceful",
            Some("https://picsum.photos/seed/wm1/800/600"),
        ),
        (
            eve,
            51.4998,
            -0.1268,
            "St James Park always underrated, the ducks are elite",
            Some("https://picsum.photos/seed/wm2/800/600"),
        ),
        (
            carol,
            51.5002,
            -0.1272,
            "Guard changing ceremony crowd control is absolute chaos today",
            None,
        ),
        (
            bob,
            51.4999,
            -0.1265,
            "Churchill statue was wearing a traffic cone this morning",
            None,
        ),
        // Hackney
        (
            alice,
            51.5450,
            -0.0570,
            "Victoria Park farmers market, best sourdough in London",
            Some("https://picsum.photos/seed/hk1/800/600"),
        ),
        (
            bob,
            51.5448,
            -0.0568,
            "Clissold Park cafe needs to be talked about more",
            None,
        ),
        (
            carol,
            51.5452,
            -0.0572,
            "Hackney Wick warehouses have some incredible studios open today",
            Some("https://picsum.photos/seed/hk3/800/600"),
        ),
        (
            dave,
            51.5449,
            -0.0565,
            "Broadway Market Saturday morning is worth every crowd",
            None,
        ),
        // Brixton
        (
            eve,
            51.4620,
            -0.1150,
            "Brixton Village for lunch, absolutely packed but worth it",
            Some("https://picsum.photos/seed/bx1/800/600"),
        ),
        (
            alice,
            51.4618,
            -0.1148,
            "The market has the best jerk chicken in London, not up for debate",
            None,
        ),
        (
            bob,
            51.4622,
            -0.1152,
            "Pop Brixton doing good things as always",
            Some("https://picsum.photos/seed/bx3/800/600"),
        ),
        // Greenwich
        (
            carol,
            51.4810,
            0.0070,
            "Greenwich market on a Sunday is everything",
            Some("https://picsum.photos/seed/gr1/800/600"),
        ),
        (
            dave,
            51.4808,
            0.0068,
            "Standing on the meridian line like every tourist ever",
            None,
        ),
        (
            alice,
            51.4812,
            0.0072,
            "Views from the Observatory over London at dusk",
            Some("https://picsum.photos/seed/gr3/800/600"),
        ),
    ];

    println!("Seeding {} posts...", posts.len());
    let mut post_ids: Vec<Uuid> = Vec::new();
    for (user_id, lat, lng, body, image_url) in posts {
        let r9 = backend::posts::geo::h3_cells(*lat, *lng)?;
        let wkt = format!("POINT({lng} {lat})");
        let post_type = if image_url.is_some() {
            "camera"
        } else {
            "text_only"
        };
        let post_id: Uuid = sqlx::query_scalar(
            "INSERT INTO posts (user_id, body, location, h3_r9, image_url, post_type, visibility, published_at)
             VALUES ($1, $2, ST_GeomFromText($3, 4326), $4, $5, $6::post_type, 'public', now())
             RETURNING id",
        )
        .bind(user_id).bind(body).bind(&wkt)
        .bind(&r9)
        .bind(image_url).bind(post_type)
        .fetch_one(&pool)
        .await?;
        post_ids.push(post_id);
    }

    // ── Votes ─────────────────────────────────────────────────────────────────
    // (post_index, voter, direction)
    // Soho posts get the most votes (popular area), others progressively fewer.

    println!("Seeding votes...");
    let votes: &[(usize, Uuid, &str)] = &[
        // Soho — post 0: alice's coffee post, very popular
        (0, bob, "up"),
        (0, carol, "up"),
        (0, dave, "up"),
        (0, eve, "up"),
        // Soho — post 1: jazz bar
        (1, alice, "up"),
        (1, carol, "up"),
        (1, dave, "up"),
        // Soho — post 2: street food
        (2, alice, "up"),
        (2, bob, "up"),
        (2, eve, "up"),
        // Soho — post 3: ramen, polarising
        (3, bob, "up"),
        (3, carol, "up"),
        (3, dave, "down"),
        (3, eve, "down"),
        // Soho — post 4: gallery
        (4, alice, "up"),
        (4, carol, "up"),
        // Soho — post 5: bookshop
        (5, alice, "up"),
        (5, bob, "up"),
        (5, carol, "up"),
        (5, dave, "up"),
        // Covent Garden — post 6: street performers, popular
        (6, alice, "up"),
        (6, carol, "up"),
        (6, dave, "up"),
        (6, eve, "up"),
        // post 7
        (7, alice, "up"),
        (7, bob, "up"),
        // post 8: hidden bar
        (8, bob, "up"),
        (8, carol, "up"),
        (8, dave, "up"),
        (8, eve, "up"),
        // post 9: opera
        (9, alice, "up"),
        (9, bob, "up"),
        (9, carol, "up"),
        // post 10: flowers
        (10, alice, "up"),
        (10, bob, "up"),
        // Camden — post 11: market
        (11, alice, "up"),
        (11, bob, "up"),
        (11, dave, "up"),
        // post 12: street art
        (12, bob, "up"),
        (12, dave, "up"),
        (12, eve, "up"),
        // post 13: vinyl
        (13, alice, "up"),
        (13, carol, "up"),
        (13, dave, "up"),
        (13, eve, "up"),
        // post 14: canal
        (14, alice, "up"),
        (14, bob, "up"),
        (14, carol, "up"),
        // post 15: bookshop
        (15, alice, "up"),
        (15, carol, "up"),
        (15, eve, "up"),
        // Shoreditch — post 16: Banksy
        (16, alice, "up"),
        (16, bob, "up"),
        (16, carol, "up"),
        (16, eve, "up"),
        // post 17: art installation
        (17, bob, "up"),
        (17, carol, "up"),
        (17, dave, "up"),
        // post 18: bagels
        (18, alice, "up"),
        (18, carol, "up"),
        (18, dave, "up"),
        (18, eve, "up"),
        // post 19: coffee prices, slightly controversial
        (19, alice, "up"),
        (19, bob, "up"),
        (19, dave, "down"),
        // post 20: spitalfields
        (20, alice, "up"),
        (20, bob, "up"),
        // South Bank — post 21: Thames
        (21, alice, "up"),
        (21, bob, "up"),
        (21, carol, "up"),
        (21, dave, "up"),
        // post 22: skate park
        (22, bob, "up"),
        (22, carol, "up"),
        // post 23: book market
        (23, alice, "up"),
        (23, carol, "up"),
        (23, dave, "up"),
        (23, eve, "up"),
        // post 24: food festival
        (24, alice, "up"),
        (24, bob, "up"),
        // Canary Wharf — post 25: rooftop bar
        (25, alice, "up"),
        (25, bob, "up"),
        (25, dave, "up"),
        (25, eve, "up"),
        // post 26: shopping
        (26, alice, "up"),
        // post 27: food trucks
        (27, carol, "up"),
        (27, eve, "up"),
        // post 28: lights
        (28, alice, "up"),
        (28, carol, "up"),
        (28, dave, "up"),
        // Westminster — post 29: parliament square
        (29, alice, "up"),
        (29, bob, "up"),
        (29, carol, "up"),
        // post 30: st james park
        (30, alice, "up"),
        (30, bob, "up"),
        (30, carol, "up"),
        (30, dave, "up"),
        // post 31: guard changing
        (31, alice, "up"),
        (31, dave, "down"),
        // post 32: Churchill cone, very popular
        (32, alice, "up"),
        (32, carol, "up"),
        (32, dave, "up"),
        (32, eve, "up"),
        // Hackney — post 33: farmers market
        (33, bob, "up"),
        (33, carol, "up"),
        (33, eve, "up"),
        // post 34: clissold park
        (34, alice, "up"),
        (34, carol, "up"),
        (34, dave, "up"),
        // post 35: hackney wick
        (35, alice, "up"),
        (35, bob, "up"),
        (35, dave, "up"),
        (35, eve, "up"),
        // post 36: broadway market
        (36, alice, "up"),
        (36, carol, "up"),
        // Brixton — post 37: brixton village
        (37, alice, "up"),
        (37, carol, "up"),
        (37, dave, "up"),
        (37, eve, "up"),
        // post 38: jerk chicken, very popular
        (38, bob, "up"),
        (38, carol, "up"),
        (38, dave, "up"),
        (38, eve, "up"),
        // post 39: pop brixton
        (39, alice, "up"),
        (39, carol, "up"),
        // Greenwich — post 40: market
        (40, alice, "up"),
        (40, bob, "up"),
        (40, dave, "up"),
        // post 41: meridian
        (41, alice, "up"),
        (41, bob, "up"),
        (41, carol, "up"),
        (41, eve, "up"),
        // post 42: observatory
        (42, bob, "up"),
        (42, carol, "up"),
        (42, dave, "up"),
        (42, eve, "up"),
    ];

    for (post_idx, voter, direction) in votes {
        let post_id = post_ids[*post_idx];
        sqlx::query(
            "INSERT INTO votes (user_id, post_id, direction) VALUES ($1, $2, $3)
             ON CONFLICT DO NOTHING",
        )
        .bind(voter)
        .bind(post_id)
        .bind(direction)
        .execute(&pool)
        .await?;
    }

    // Recalculate denormalized vote counts
    sqlx::query(
        "UPDATE posts SET
            upvotes   = (SELECT count(*) FROM votes WHERE post_id = posts.id AND direction = 'up'),
            downvotes = (SELECT count(*) FROM votes WHERE post_id = posts.id AND direction = 'down'),
            engagement_at = now()
         WHERE id = ANY($1)",
    )
    .bind(&post_ids)
    .execute(&pool)
    .await?;

    // ── Comments ──────────────────────────────────────────────────────────────
    // (post_index, author, body)

    println!("Seeding comments...");
    let comments: &[(usize, Uuid, &str)] = &[
        // Soho coffee post — very active
        (
            0,
            bob,
            "Which one? There are about six coffee places on this street",
        ),
        (
            0,
            carol,
            "The one with the green door? Agree, they do a great flat white",
        ),
        (
            0,
            dave,
            "Went at 8am on Saturday, queue was out the door. Still worth it",
        ),
        (0, alice, "Try the cardamom latte if they still have it"),
        (0, eve, "Noted, going this weekend"),
        // Jazz bar
        (1, alice, "What's it called? Need to know immediately"),
        (1, carol, "Second this, Soho needs more live music venues"),
        (
            1,
            dave,
            "Went last night, sets start at 9pm, get there early for a table",
        ),
        // Ramen
        (3, alice, "Bold claim but I respect it"),
        (
            3,
            carol,
            "Which ramen place? The new one or the one that's been there forever",
        ),
        (3, eve, "The new one is overhyped imo"),
        (3, bob, "Agree to disagree"),
        // Covent Garden street performers
        (
            6,
            alice,
            "Was there this afternoon! The juggler was unbelievable",
        ),
        (
            6,
            carol,
            "The magician near the South Piazza is also worth finding",
        ),
        (
            6,
            dave,
            "I always forget how good the performers here can be",
        ),
        // Hidden bar
        (8, bob, "Found it! The entrance is through the flower shop"),
        (
            8,
            carol,
            "I've walked past this a hundred times and never noticed",
        ),
        (8, dave, "The negronis here are exceptional"),
        (8, eve, "This is exactly the kind of post this app is for"),
        // Camden vinyl
        (13, alice, "What did you find? Any good jazz or soul?"),
        (
            13,
            carol,
            "The stall in the back corner of the market always has the best stuff",
        ),
        (
            13,
            eve,
            "Jealous, I keep meaning to go on a weekday when it's quieter",
        ),
        // Shoreditch Banksy
        (16, bob, "Photo? Don't leave us hanging"),
        (16, carol, "There was a piece there about two years ago too"),
        (16, eve, "Went past this morning, it's real and it's good"),
        // Bagels
        (18, alice, "Salt beef or smoked salmon?"),
        (18, carol, "The answer is always salt beef"),
        (18, dave, "Salt beef with mustard, no gherkin, don't @ me"),
        (
            18,
            bob,
            "You're wrong about the gherkin but I respect the commitment",
        ),
        // Thames / Tate Modern
        (
            21,
            alice,
            "The steps at sunrise are even better if you can manage it",
        ),
        (
            21,
            bob,
            "That view never gets old no matter how long you've lived here",
        ),
        (
            21,
            carol,
            "Ate a sandwich there yesterday, a seagull stole half of it, 10/10 London experience",
        ),
        // Book market Waterloo
        (
            23,
            alice,
            "Found a first edition Penguin paperback there for 2 quid last month",
        ),
        (
            23,
            carol,
            "This is so underrated, most people just walk past",
        ),
        (23, dave, "Go early before the good stuff goes"),
        // Churchill cone
        (32, alice, "This is a London institution at this point"),
        (
            32,
            carol,
            "The cone appears, gets removed, appears again. Cycle of life",
        ),
        (32, eve, "Someone is very dedicated to this bit"),
        // Jerk chicken
        (
            38,
            bob,
            "The place on the corner or the one inside the market?",
        ),
        (38, carol, "Corner place, no competition"),
        (38, dave, "Went last week, it was exceptional as always"),
        (
            38,
            eve,
            "The rice and peas is also elite, don't sleep on it",
        ),
        // Observatory
        (
            42,
            bob,
            "Did you get there in time for the One O'Clock Gun?",
        ),
        (42, carol, "The view is incredible, especially in autumn"),
        (
            42,
            dave,
            "Worth making a whole afternoon of it with the market",
        ),
    ];

    for (post_idx, author, body) in comments {
        let post_id = post_ids[*post_idx];
        sqlx::query("INSERT INTO comments (post_id, user_id, body) VALUES ($1, $2, $3)")
            .bind(post_id)
            .bind(author)
            .bind(body)
            .execute(&pool)
            .await?;
    }

    // Touch engagement_at on posts that received comments
    let commented_post_ids: Vec<Uuid> = comments
        .iter()
        .map(|(idx, _, _)| post_ids[*idx])
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    sqlx::query("UPDATE posts SET engagement_at = now() WHERE id = ANY($1)")
        .bind(&commented_post_ids)
        .execute(&pool)
        .await?;

    println!("\nDone.");
    println!("  {} users", uid.len());
    println!("  {} posts", post_ids.len());
    println!("  {} votes", votes.len());
    println!("  {} comments", comments.len());
    println!("\nLogin with any username and password: password123");

    Ok(())
}
