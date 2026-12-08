# Patina — Backend

Part of **Patina**: [app](https://github.com/OscarFinn/geo-social-app-frontend) · [backend](https://github.com/OscarFinn/geo-social-app-backend) · [map renderer](https://github.com/OscarFinn/map-patina)

A location-based social platform where posts are tied to the GPS coordinates they were created
at, and are only **readable** to users physically within a radius of that point. Beyond that
radius, the **far** zone shows that activity *exists* without revealing exactly where —
encouraging people to explore their surroundings to unlock content.

Rust API backend (Axum + PostgreSQL/PostGIS). Also a deliberate exercise in Rust and in
geospatial data modelling. Query performance was measured with benchmarking.

## The core idea

Two zones are computed from the user's current position:

- **Near (0–500 m):** full post content is returned.
- **Far (beyond 500 m):** map cells carry two signals, never coordinates or content —
  *pulse* (recent activity, rewarding a cell that's picking up against its own history)
  and *patina* (long-term build-up, capped per author so no one person dominates).

A post's location is fixed at creation. The only way to read a post from the far zone is
to be its author.

## Stack

- **Language/framework:** Rust (edition 2024) + [Axum](https://github.com/tokio-rs/axum)
- **Database:** PostgreSQL + [PostGIS](https://postgis.net/)
- **Spatial indexing:** [H3](https://h3geo.org/) (hexagonal hierarchical index) via `h3o`
- **Auth:** JWT (`jsonwebtoken`) with Argon2 password hashing
- **DB access:** `sqlx` (async, compile-time-checkable)
- **Media:** clients upload straight to Cloudflare R2 with presigned URLs; the bucket is
  private and a Cloudflare Worker serves images after checking a signed per-file token
- **Sessions:** short-lived JWTs plus rotating refresh tokens
- **Map payloads:** a compact custom binary format
- **API docs:** OpenAPI generated with utoipa, served at `/api.json`
- **Hosting:** Fly.io, with CI on GitHub Actions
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

- **Auth** — register, login, refresh, logout
- **Map** — `/map` and `/map/delta` (binary: nearby posts + far-cell signals),
  `/map/stats`, `/map/friend` (re-sync after a friendship changes)
- **Posts** — create, drafts and publish, fetch one or by ids, votes, stats,
  soft-delete / restore / permanent delete
- **Comments** — list, create, delete
- **Friends** — send / accept requests, incoming and outgoing lists, friends list, unfriend
- **Users** — profiles, a user's posts, search
- **Media** — presigned upload URLs

## Repository layout

```
src/
  auth/      register/login, JWT, refresh-token sessions
  posts/     posting, drafts, votes, soft-delete lifecycle
  comments/  flat comments
  map/       binary map endpoints, far-cell signals
  codec/     shared binary format primitives
  social/    friend requests and friendships
  users/     profiles and search
  media/     R2 upload URLs and file cleanup
  bin/       seed data, benchmark and load generators
workers/media/  Cloudflare Worker that serves images
benchmarks/     query benchmark scripts
migrations/     SQL migrations (applied on startup)
tests/          integration tests
```

## License

Copyright © 2026 Oscar Finn. All rights reserved.

This code is public for portfolio viewing only. No license is granted to use, copy,
modify, or distribute it.
