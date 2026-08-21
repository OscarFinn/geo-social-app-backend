-- Tombstones an ended friendship direction so a resync caller can be told which of the
-- other party's friends-tier posts must leave their map. Written on unfriend, both
-- directions, only when the delete actually removed a friendship row. No TTL; low-volume.
CREATE TABLE friendship_removals (
    user_id    uuid NOT NULL REFERENCES users(id),
    other_id   uuid NOT NULL REFERENCES users(id),
    removed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, other_id)
);
