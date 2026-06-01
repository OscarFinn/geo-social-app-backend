# Geo-Social App — Backend

A location-based social platform where posts are tied to the GPS coordinates they were created
at, and are only **readable** to users physically within a radius of that point. Beyond that
radius, a privacy-preserving **discovery** layer shows that activity *exists* nearby without
revealing exactly where — encouraging people to explore their surroundings to unlock content.

Rust API backend (Axum + PostgreSQL/PostGIS). Also a deliberate exercise in Rust and in
geospatial data modelling.

> **Status:** MVP 1 complete (core posting, geospatial reads, votes, comments, soft-delete).
> MVP 2 (social graph, private posts, profiles, notifications) is in planning.

## The core idea

Two concentric zones are computed from the user's current position:

- **Readable zone (0–500m):** full post content is returned.
- **Discovery zone (500m–~5km):** only aggregate presence per area (a post count), never
  coordinates or content — so you can see "something's happening over there" without it leaking
  precise locations.

A post's location is fixed at creation and immutable. The only way to read a post from outside
the readable zone is to be its author.

## Stack

- **Language/framework:** Rust (edition 2024) + [Axum](https://github.com/tokio-rs/axum)
- **Database:** PostgreSQL + [PostGIS](https://postgis.net/)
- **Spatial indexing:** [H3](https://h3geo.org/) (hexagonal hierarchical index) via `h3o`
- **Auth:** JWT (`jsonwebtoken`) with Argon2 password hashing
- **DB access:** `sqlx` (async, compile-time-checkable)
- **Frontend:** Flutter (separate repository)

## How it works (architecture)

```
Client (GPS position)
      │  lat/lng + H3 cells in viewport
      ▼
Axum handlers ──► AppError → HTTP    (auth via a JWT FromRequestParts extractor)
      │
      ▼
db layer (sqlx + QueryBuilder)
      │
      ▼
PostgreSQL + PostGIS
   • coarse filter: posts.h3_rN = ANY(cells)   ← narrows candidates by hex cell
   • exact filter:  ST_DWithin(location, point, 500m)  ← enforces the true radius
```

Reads use a **two-stage spatial query**: a cheap H3 cell-membership lookup narrows the
candidate set, then `ST_DWithin` on a GIST index enforces the exact distance. Posts store their
H3 cell at several resolutions so the map can cluster at the client's zoom level. The codebase
is organised by domain — `auth`, `posts`, `comments` — each split into `models` / `db` /
`routes`.

## Getting started

### Prerequisites
- A recent stable Rust toolchain (edition 2024, Rust ≥ 1.85)
- PostgreSQL with the PostGIS extension available on the server

### Setup
```bash
# 1. Configure environment
cp .env.example .env
#    then edit .env — at minimum set DATABASE_URL and a real JWT_SECRET

# 2. Create the database (PostGIS is enabled automatically by the first migration)
createdb geosocial

# 3. Run — migrations apply automatically on startup; server binds 0.0.0.0:3000
cargo run
```

Environment variables (see [`.env.example`](.env.example)):

| Var | Purpose | Default |
|-----|---------|---------|
| `DATABASE_URL` | Postgres connection string | — (required) |
| `JWT_SECRET` | Secret for signing JWTs | — (required) |
| `PORT` | HTTP port | `3000` |
| `RUST_LOG` | Log filter | `backend=debug,tower_http=debug` |

### Seed development data
```bash
cargo run --bin seed   # ⚠ truncates all tables, then inserts demo fixtures
```
Demo users all have the password `password123`.

### Tests
```bash
cargo test
```
Tests use `sqlx::test`, which spins up an isolated database per test, so `DATABASE_URL` must
point at a Postgres instance the user can create databases on. Development is test-first (TDD).

## API surface

Bearer-JWT authenticated JSON API. Briefly:

- **Auth** — `POST /auth/register`, `POST /auth/login`
- **Posts** — create, single fetch (radius-gated), map tiles, feed, discovery clusters, a
  lightweight `feed/changed` poll + `stats` for incremental refresh, votes, soft-delete /
  restore / permanent-delete
- **Comments** — list / create / delete (flat, no threading)
- **Me** — own posts, own soft-deleted posts

## Engineering notes / design decisions

The parts of this project with real tradeoffs, for the curious:

- **Privacy-preserving discovery.** The discovery zone deliberately destroys location precision —
  it aggregates posts into spatial cells and returns only counts, so presence is visible but
  position is not.
- **Two-stage spatial reads.** Coarse H3 cell membership narrows candidates before an exact
  `ST_DWithin` refine, rather than running an expensive distance check over the whole table.
- **Spatial-clustering strategy is an explicit, revisited decision.** H3 vs PostGIS density/grid
  clustering vs geohash vs map-tile binning vs client-side — evaluated against *different*
  constraints for the near map (UX) and the far discovery view (privacy).
- **Incremental feed sync.** Clients detect new/changed content without re-fetching the feed,
  using a **server-issued** cursor (no dependence on the client's clock) and separating "new
  posts" from "engagement changed" to avoid redundant fetches.
- **Image metadata as an attack surface.** Photos embed GPS in EXIF; the media pipeline treats
  stripping it as a requirement, since leaking it would defeat the geofence.
- **Immutability with a safety net.** Posts are immutable once created; deletion is soft (30-day
  restore window) before becoming permanent.

## Repository layout

```
src/
  auth/        register/login, JWT, password hashing, auth extractor
  posts/       posting, geospatial reads, votes, soft-delete lifecycle
  comments/    flat comments
  bin/seed.rs  demo data generator
  error.rs     AppError → HTTP mapping
  config.rs    environment configuration
migrations/    SQL schema migrations (applied on startup)
tests/         integration tests
```
