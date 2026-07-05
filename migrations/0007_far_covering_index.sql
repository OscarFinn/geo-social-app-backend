-- no-transaction
-- CREATE INDEX CONCURRENTLY cannot run inside a transaction block.

-- Partial covering index for the two get_map_far scans (cell-stats + author-marks).
-- Both scan the same predicate (visibility='public', not deleted, published) filtered by
-- h3_r9 = ANY($cells). Including user_id and published_at makes them index-only — the
-- planner never touches the heap for those columns.
--
-- upvotes is deliberately excluded (option 2b): the author-marks SUM(upvotes) keeps its
-- heap fetch, but vote writes on posts remain HOT-eligible. The cell-stats scan (the
-- ~159 ms path) is fully covered; the author-marks scan (the ~55 ms path) is covered
-- for all columns except upvotes.
--
-- The existing idx_posts_h3_r9 (plain B-tree) and idx_posts_discovery_public
-- ((h3_r9, pinned_at) partial) are not touched — they serve different queries.
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_posts_far_public
    ON posts (h3_r9)
    INCLUDE (user_id, published_at)
    WHERE visibility = 'public'
      AND deleted_at IS NULL
      AND published_at IS NOT NULL;
