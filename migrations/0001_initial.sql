-- Secrets (session tokens, codes, states) are stored as SHA-256 only, so that a copy of the database
-- lets nobody sign in.

CREATE TABLE users (
    id            uuid PRIMARY KEY,
    name          text NOT NULL,
    email         text,
    role          text NOT NULL CHECK (role IN ('user', 'admin')),
    state         text NOT NULL CHECK (state IN ('pending', 'active', 'blocked')),
    created_at    timestamptz NOT NULL DEFAULT now(),
    last_login_at timestamptz NOT NULL DEFAULT now()
);

-- An account at a sign-in provider. The issuer belongs to the key: after a provider was pointed to
-- another server, the same subject is somebody else.
CREATE TABLE identities (
    issuer     text NOT NULL,
    subject    text NOT NULL,
    provider   text NOT NULL,
    login      text NOT NULL,
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (issuer, subject)
);
CREATE INDEX identities_user ON identities (user_id);

CREATE TABLE sessions (
    token_hash   bytea PRIMARY KEY,
    id           uuid NOT NULL UNIQUE,
    user_id      uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    kind         text NOT NULL CHECK (kind IN ('web', 'device')),
    name         text NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL
);
CREATE INDEX sessions_user ON sessions (user_id);
CREATE INDEX sessions_expiry ON sessions (expires_at);

-- A sign-in that is under way at a provider. It may end on another server than it started on.
CREATE TABLE login_attempts (
    state_hash    bytea PRIMARY KEY,
    browser_hash  bytea NOT NULL,
    provider      text NOT NULL,
    nonce         text NOT NULL,
    pkce_verifier text NOT NULL,
    return_to     text NOT NULL,
    link_user     uuid REFERENCES users ON DELETE CASCADE,
    expires_at    timestamptz NOT NULL
);
CREATE INDEX login_attempts_expiry ON login_attempts (expires_at);

-- One-time codes with which a program on the user's computer gets its token.
CREATE TABLE device_grants (
    code_hash  bytea PRIMARY KEY,
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    name       text NOT NULL,
    challenge  text NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE INDEX device_grants_expiry ON device_grants (expires_at);

CREATE TABLE profiles (
    id          uuid PRIMARY KEY,
    user_id     uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    name        text NOT NULL,
    description text NOT NULL,
    -- json, not jsonb: it keeps the order of the keys.
    config      json NOT NULL,
    -- Counts the changes; whoever saves names the version they started from.
    version     bigint NOT NULL DEFAULT 1,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (user_id, name)
);
