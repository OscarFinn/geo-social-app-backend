CREATE TABLE sessions (
    id                 uuid        PRIMARY KEY DEFAULT gen_random_uuid(),
    session_id         uuid        NOT NULL,
    user_id            uuid        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash         bytea       NOT NULL,
    issued_at          timestamptz NOT NULL DEFAULT now(),
    expires_at         timestamptz NOT NULL,
    absolute_expiry_at timestamptz NULL,
    spent_at           timestamptz NULL,
    replaced_by        uuid        NULL REFERENCES sessions(id),
    revoked_at         timestamptz NULL
);

CREATE UNIQUE INDEX idx_sessions_token_hash ON sessions (token_hash);
CREATE INDEX idx_sessions_session_id       ON sessions (session_id);
CREATE INDEX idx_sessions_user_id          ON sessions (user_id);
