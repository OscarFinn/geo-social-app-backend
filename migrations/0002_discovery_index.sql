-- Partial covering index for the discovery public-count aggregate.
-- (h3_r9, pinned_at) lets the per-cell count run as an index-only, no-sort scan;
-- the partial predicate restricts it to the rows discovery counts (public, active,
-- published) so there's no per-row filtering and the index stays small.
CREATE INDEX IF NOT EXISTS idx_posts_discovery_public
    ON posts (h3_r9, pinned_at)
    WHERE visibility = 'public' AND deleted_at IS NULL AND published_at IS NOT NULL;

-- Author lookup — backs the discovery friend overlay and /me/posts.
CREATE INDEX IF NOT EXISTS idx_posts_user_id ON posts (user_id);
