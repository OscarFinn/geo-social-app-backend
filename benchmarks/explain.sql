-- EXPLAIN (ANALYZE, BUFFERS) for each hot-path query.
--
-- These mirror the SQL emitted by src/posts/db.rs (push_post_select +
-- push_visibility_filter + push_st_dwithin + push_filter_conditions). If the query
-- layer changes, regenerate the matching block from the real SQL via:
--   RUST_LOG=sqlx::query=debug PORT=3000 cargo run --release
-- hit the endpoint, copy the logged statement, and update here.
--
-- Usage:
--   psql "$DATABASE_URL" -f benchmarks/explain.sql
-- after setting the :vars below. Get representative values first:

--   -- densest resolution-12 cell + a post in it + its coords + a caller:
--   SELECT h3_r12 FROM posts WHERE published_at IS NOT NULL
--     GROUP BY h3_r12 ORDER BY count(*) DESC LIMIT 1;     -- → :cell
--   SELECT id, ST_Y(location), ST_X(location) FROM posts
--     WHERE h3_r12 = '<cell>' AND published_at IS NOT NULL LIMIT 1;  -- → :post_id, :lat, :lng
--   SELECT h3_r9 FROM posts WHERE published_at IS NOT NULL
--     GROUP BY h3_r9 ORDER BY count(*) DESC LIMIT 1;      -- → :r9cell
--   SELECT id FROM users LIMIT 1;                          -- → :caller

\set caller '00000000-0000-0000-0000-000000000000'
\set cell   '8c195...'
\set r9cell '891...'
\set post_id '00000000-0000-0000-0000-000000000000'
\set lat 51.5130
\set lng -0.1310

\echo '=== FEED (score sort, first page) ==='
EXPLAIN (ANALYZE, BUFFERS)
SELECT p.id, p.user_id, u.username, p.body,
       ST_X(p.location) AS lng, ST_Y(p.location) AS lat,
       p.image_url, p.post_type, p.visibility,
       p.upvotes, p.downvotes, p.pinned_at, p.published_at,
       (SELECT direction FROM votes WHERE post_id = p.id AND user_id = :'caller') AS user_vote,
       (SELECT COUNT(*) FROM comments WHERE post_id = p.id) AS comment_count
FROM posts p
JOIN users u ON u.id = p.user_id
WHERE p.h3_r12 = :'cell'
  AND p.deleted_at IS NULL AND p.published_at IS NOT NULL
  AND (p.visibility = 'public' OR p.user_id = :'caller'
       OR (p.visibility = 'friends' AND EXISTS (
            SELECT 1 FROM friendships f WHERE f.user_id = :'caller' AND f.friend_id = p.user_id)))
  AND ST_DWithin(p.location::geography,
                 ST_SetSRID(ST_MakePoint(:lng, :lat), 4326)::geography, 500)
ORDER BY p.upvotes - p.downvotes DESC, p.published_at DESC, p.id DESC
LIMIT 50;

\echo '=== MAP (score sort) ==='
EXPLAIN (ANALYZE, BUFFERS)
SELECT DISTINCT ON (p.h3_r12)
       p.h3_r12 AS cell_id, p.id AS top_post_id,
       COUNT(*) OVER (PARTITION BY p.h3_r12) AS post_count,
       p.image_url AS top_post_image
FROM posts p
WHERE p.h3_r12 = ANY(ARRAY[:'cell'])
  AND p.deleted_at IS NULL AND p.published_at IS NOT NULL
  AND (p.visibility = 'public' OR p.user_id = :'caller'
       OR (p.visibility = 'friends' AND EXISTS (
            SELECT 1 FROM friendships f WHERE f.user_id = :'caller' AND f.friend_id = p.user_id)))
  AND ST_DWithin(p.location::geography,
                 ST_SetSRID(ST_MakePoint(:lng, :lat), 4326)::geography, 500)
ORDER BY p.h3_r12, p.upvotes - p.downvotes DESC;

\echo '=== DISCOVERY (single dense r9 cell — real query uses a ~5km grid-disk of r9 cells) ==='
EXPLAIN (ANALYZE, BUFFERS)
SELECT p.h3_r9 AS cell_id,
       COUNT(*) AS post_count,
       COUNT(*) FILTER (WHERE EXISTS (
           SELECT 1 FROM friendships f WHERE f.user_id = :'caller' AND f.friend_id = p.user_id)) AS friend_count
FROM posts p
WHERE p.h3_r9 = ANY(ARRAY[:'r9cell'])
  AND p.deleted_at IS NULL AND p.published_at IS NOT NULL
  AND (p.visibility = 'public' OR p.user_id = :'caller'
       OR (p.visibility = 'friends' AND EXISTS (
            SELECT 1 FROM friendships f WHERE f.user_id = :'caller' AND f.friend_id = p.user_id)))
GROUP BY p.h3_r9
ORDER BY post_count DESC;

\echo '=== SINGLE POST ==='
EXPLAIN (ANALYZE, BUFFERS)
SELECT p.id, p.user_id, u.username, p.body,
       ST_X(p.location) AS lng, ST_Y(p.location) AS lat,
       p.image_url, p.post_type, p.visibility,
       p.upvotes, p.downvotes, p.pinned_at, p.published_at,
       (SELECT direction FROM votes WHERE post_id = p.id AND user_id = :'caller') AS user_vote,
       (SELECT COUNT(*) FROM comments WHERE post_id = p.id) AS comment_count
FROM posts p
JOIN users u ON u.id = p.user_id
WHERE p.id = :'post_id'
  AND p.deleted_at IS NULL AND p.published_at IS NOT NULL
  AND (p.visibility = 'public' OR p.user_id = :'caller'
       OR (p.visibility = 'friends' AND EXISTS (
            SELECT 1 FROM friendships f WHERE f.user_id = :'caller' AND f.friend_id = p.user_id)));

\echo '=== STATS ==='
EXPLAIN (ANALYZE, BUFFERS)
SELECT p.id AS post_id, p.upvotes, p.downvotes,
       (SELECT direction FROM votes WHERE post_id = p.id AND user_id = :'caller') AS user_vote,
       (SELECT COUNT(*) FROM comments WHERE post_id = p.id) AS comment_count
FROM posts p
WHERE p.id = ANY(ARRAY[:'post_id']::uuid[])
  AND p.deleted_at IS NULL AND p.published_at IS NOT NULL
  AND (p.visibility = 'public' OR p.user_id = :'caller'
       OR (p.visibility = 'friends' AND EXISTS (
            SELECT 1 FROM friendships f WHERE f.user_id = :'caller' AND f.friend_id = p.user_id)));

\echo '=== VOTE WRITE (mutating — wrapped in a rolled-back txn so nothing persists) ==='
BEGIN;
EXPLAIN (ANALYZE, BUFFERS)
INSERT INTO votes (user_id, post_id, direction) VALUES (:'caller', :'post_id', 'up')
ON CONFLICT (user_id, post_id) DO UPDATE
    SET direction = EXCLUDED.direction,
        created_at = CASE WHEN votes.direction != EXCLUDED.direction THEN now() ELSE votes.created_at END;
EXPLAIN (ANALYZE, BUFFERS)
UPDATE posts SET
    upvotes   = (SELECT count(*) FROM votes WHERE post_id = :'post_id' AND direction = 'up'),
    downvotes = (SELECT count(*) FROM votes WHERE post_id = :'post_id' AND direction = 'down'),
    activity_at = now()
WHERE id = :'post_id';
ROLLBACK;
