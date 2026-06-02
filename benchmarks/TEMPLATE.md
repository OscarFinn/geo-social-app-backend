# <hot path> — <experiment name>

- **Date:**
- **Dataset:** <N users / M posts / V votes / C comments> (loadgen --seed <seed>)
- **Postgres:** <version>   **Host:** <machine>
- **Params:** <lat / lng / cell / resolution / ids / post_id used>
- **Cache:** warm | cold
- **Build:** release

## Change made (one variable)

<the single thing changed — e.g. "added index idx_x", "rewrote subquery to LEFT JOIN LATERAL".
For a pure baseline: "none — baseline">

## Plan — EXPLAIN (ANALYZE, BUFFERS)

### Before
```
<paste plan: note scan types, execution time, buffers (shared hit vs read), est vs actual rows>
```

### After
```
<paste plan, or "n/a — baseline">
```

## Latency — oha (<N> reqs, <C> conns)

| metric | before | after |
|--------|--------|-------|
| p50    |        |       |
| p95    |        |       |
| p99    |        |       |
| req/s  |        |       |

## pg_stat_statements

```
<mean_exec_time / calls for the relevant query, before → after>
```

## Takeaway

<what changed and why; what to try next>
