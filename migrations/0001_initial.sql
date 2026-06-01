CREATE EXTENSION IF NOT EXISTS postgis;

-- Users
CREATE TABLE users (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    username      text NOT NULL UNIQUE,
    email         text NOT NULL UNIQUE,
    password_hash text NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now()
);

-- Posts
-- H3 resolutions stored per post:
--   h3_r9  (~174km²) — discovery zone
--   h3_r10 (~65km²)  — readable zone coarse
--   h3_r11 (~25km²)  — readable zone mid
--   h3_r12 (~10km²)  — readable zone fine
--   h3_r13 (~4km²)   — readable zone finer
--   h3_r14 (~1km²)   — readable zone maximum
CREATE TABLE posts (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id    uuid NOT NULL REFERENCES users(id),
    body       text NOT NULL,
    location   geometry(Point, 4326) NOT NULL,
    h3_r9      text NOT NULL,
    h3_r10     text NOT NULL,
    h3_r11     text NOT NULL,
    h3_r12     text NOT NULL,
    h3_r13     text NOT NULL,
    h3_r14     text NOT NULL,
    upvotes    integer NOT NULL DEFAULT 0,
    downvotes  integer NOT NULL DEFAULT 0,
    created_at  timestamptz NOT NULL DEFAULT now(),
    deleted_at  timestamptz NULL,
    activity_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX idx_posts_h3_r9      ON posts(h3_r9);
CREATE INDEX idx_posts_h3_r10     ON posts(h3_r10);
CREATE INDEX idx_posts_h3_r11     ON posts(h3_r11);
CREATE INDEX idx_posts_h3_r12     ON posts(h3_r12);
CREATE INDEX idx_posts_h3_r13     ON posts(h3_r13);
CREATE INDEX idx_posts_h3_r14     ON posts(h3_r14);
CREATE INDEX idx_posts_created_at ON posts(created_at DESC);
CREATE INDEX idx_posts_deleted_at  ON posts(deleted_at)  WHERE deleted_at IS NOT NULL;
CREATE INDEX idx_posts_activity_at ON posts(activity_at DESC);
CREATE INDEX idx_posts_location  ON posts USING GIST(location);

-- Post media (ordered, multiple images per post)
CREATE TABLE post_media (
    id      uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    post_id uuid NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    url     text NOT NULL,
    "order" integer NOT NULL
);

-- Comments (flat, no threading)
CREATE TABLE comments (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    post_id    uuid NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    user_id    uuid NOT NULL REFERENCES users(id),
    body       text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- Votes (one row per user per post, upserted on change)
CREATE TABLE votes (
    user_id    uuid NOT NULL REFERENCES users(id),
    post_id    uuid NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    direction  text NOT NULL CHECK (direction IN ('up', 'down')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, post_id)
);

CREATE INDEX idx_comments_post_id ON comments(post_id);
CREATE INDEX idx_votes_post_id    ON votes(post_id);
