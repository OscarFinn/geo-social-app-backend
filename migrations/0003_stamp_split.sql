ALTER TABLE posts RENAME COLUMN activity_at TO engagement_at;
ALTER INDEX idx_posts_activity_at RENAME TO idx_posts_engagement_at;

ALTER TABLE posts ADD COLUMN access_at timestamptz NOT NULL DEFAULT now();
CREATE INDEX idx_posts_access_at ON posts(access_at DESC);
