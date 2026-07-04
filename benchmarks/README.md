# Benchmarks

Performance baselines and optimisation experiments for the backend hot paths. Each experiment
is one markdown note (copy `TEMPLATE.md`) recording the plan, latencies, the **single** change
made, and the result.

Hot paths tracked: post reads (**discovery**, **discovery/changed**, **single post**, **stats**,
**comments**, **points**, **points/changed**, **points/stats**, **by-ids**), profile/social reads
(**/me**, **profile**, **user-posts**, **search**, **friends**, **friend-requests**, **drafts**,
**me/posts**, **me/deleted**), and writes (**vote**, **by-ids**).

`bench.sh` runs the whole suite in one shot (fixed request count by default — set `DURATION=…` for
time-bounded mode when chasing a specific path). The discovery concurrency sweep lives separately in
`discovery-sweep.sh`. The manual `oha` recipes below are for one-off `EXPLAIN`/baseline work on a
single path.

---

## One-time setup

**1. `pg_stat_statements`** (per-query call counts + timings):
```sql
-- in psql:
SHOW config_file;        -- prints the postgresql.conf path
```
Add `shared_preload_libraries = 'pg_stat_statements'` to that file, restart the server
(Postgres.app: Stop/Start), then:
```sql
CREATE EXTENSION IF NOT EXISTS pg_stat_statements;
```

**2. Load tool** — `oha`:
```sh
brew install oha
```

**3. Data** — generate the volume dataset (fixed seed = reproducible/comparable):
```sh
cargo run --release --bin loadgen -- --truncate
```
`loadgen` runs `ANALYZE` at the end, so planner stats are fresh.

To add a private location anchor (e.g. your home), add it to `.env` (gitignored) — never committed:
```
LOADGEN_EXTRA_ANCHORS=Home:51.1234:-0.5678
```
Multiple anchors: semicolon-separated (`Home:51.12:-0.56;Office:51.50:-0.13`).

---

## Getting the pieces you need

**A token** (the hot endpoints require auth; loadgen users share password `password123`):
```sh
TOKEN=$(curl -s -X POST 127.0.0.1:3000/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"email":"user0@example.com","password":"password123"}' | jq -r .token)
```

**Representative params** — use *real dense cells* from the loaded data rather than guessing:
```sql
-- densest h3_r9 cells (use the centre lat/lng of one as your test coords):
SELECT h3_r9, count(*) FROM posts WHERE published_at IS NOT NULL
GROUP BY h3_r9 ORDER BY count(*) DESC LIMIT 5;
```
For `lat`/`lng`, use an anchor centre — e.g. Soho `51.5130 / -0.1310` (anchors are listed in
`src/bin/loadgen.rs`). Grab a real post id for the single-post path:
`SELECT id FROM posts WHERE published_at IS NOT NULL LIMIT 1;`

**The actual SQL a query emits** (for `EXPLAIN`) — queries are built dynamically, so capture
what's really sent rather than reconstructing it. Run the server with
sqlx query logging on:
```sh
RUST_LOG=sqlx::query=debug PORT=3000 cargo run --release
```
Hit the endpoint once, copy the logged SQL + bind values, and run it under `EXPLAIN` in psql:
```sql
EXPLAIN (ANALYZE, BUFFERS) <paste the query with bind values substituted>;
```

---

## Capturing a baseline (per hot path)

1. Confirm `ANALYZE` is done (loadgen does it) and **warm the cache** — run the query 2–3×.
2. `EXPLAIN (ANALYZE, BUFFERS)` with representative params → save the plan.
3. Load-test the endpoint → record **p50 / p95 / p99**.
4. Note warm-vs-cold, dataset size, Postgres version.

### oha commands (server on :3000)

```sh
# discovery
oha -n 2000 -c 20 -H "Authorization: Bearer $TOKEN" \
  "http://127.0.0.1:3000/posts/discovery?lat=51.5130&lng=-0.1310"

# single post
oha -n 2000 -c 20 -H "Authorization: Bearer $TOKEN" \
  "http://127.0.0.1:3000/posts/$POST_ID?lat=51.5130&lng=-0.1310"

# stats
oha -n 2000 -c 20 -H "Authorization: Bearer $TOKEN" \
  "http://127.0.0.1:3000/posts/stats?ids=$POST_ID"

# vote write (mutating — see caveat)
oha -n 1000 -c 10 -m POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"direction":"up"}' "http://127.0.0.1:3000/posts/$POST_ID/vote"
```

oha caveats:
- It hammers **one URL**, so it over-warms the cache for that one cell. Run against a couple of
  cells (one dense, one sparse) and report each. For true per-request randomisation, step up to k6.
- **vote write** uses one token = one user, so the upsert just re-updates a single row — it
  measures the upsert + denormalised-count `UPDATE` path, not contention. Note that in the result.
- **Keyset pagination** flatness (page 1 vs deep page) can't be driven by oha; check it manually
  by chaining `next_cursor`, or with k6.

### pg_stat_statements between runs
```sql
SELECT pg_stat_statements_reset();   -- before a run
-- ... run the load ...
SELECT query, calls, mean_exec_time, max_exec_time
FROM pg_stat_statements ORDER BY mean_exec_time DESC LIMIT 20;
```

---

## The optimisation loop — change one variable at a time

Attributable before/after numbers require an identical dataset and a single change:

1. **Baseline exists** for the path (a note in this dir).
2. Make **one** change — an index, a query rewrite, etc.
3. **Code/query/index change only** (no schema change): rebuild + restart, `pg_stat_statements_reset()`,
   warm the cache, re-run the **same** `EXPLAIN` + `oha` commands with the **same** params.
4. **Change needs a schema migration**: re-run `loadgen` with the **same `--seed`** so the dataset
   is identical — a different dataset invalidates the comparison.
5. If you changed the query SQL, update the `EXPLAIN` statement to the new emitted SQL.
6. Record the "after" plan + p50/p95/p99 **beside** the "before" in the same note.

Keep `--release` consistent across before/after (debug vs release skews everything).

> Note on shared query code: `push_visibility_filter` is used by every read path. A change to it
> (e.g. when blocking lands) makes **all** baselines stale — re-run them. Additive new endpoints
> don't affect existing notes; changes to shared helpers or schema do.

---

## Files
- `bench.sh` — one-shot baseline across every endpoint above; writes to `results/<stamp>/`.
- `discovery-sweep.sh` — discovery-only concurrency sweep (c=1/4/20 by default).
- `signals-sweep.sh` — bench_signals (far-cell pulse/patina behaviour + calibration); DB-only, no
  server/token setup.
- `TEMPLATE.md` — copy per experiment.
- `<path>-<name>.md` — one per experiment (e.g. `feed-baseline.md`, `feed-lateral-join.md`).
