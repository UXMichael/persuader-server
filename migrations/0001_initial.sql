-- Written for all databases, see src/db/mod.rs for the words in braces.
--
-- Secrets (session tokens, codes, states) are stored as SHA-256 only, so that a copy of the database
-- lets nobody sign in.

CREATE TABLE users (
    id            {uuid} PRIMARY KEY,
    name          {key} NOT NULL,
    email         {key},
    role          {key} NOT NULL CHECK (role IN ('user', 'admin')),
    state         {key} NOT NULL CHECK (state IN ('pending', 'active', 'blocked')),
    created_at    {time} DEFAULT {now} NOT NULL,
    last_login_at {time} DEFAULT {now} NOT NULL
);

-- An account at a sign-in provider. The issuer belongs to the key: after a provider was pointed to
-- another server, the same subject is somebody else.
CREATE TABLE identities (
    issuer     {key} NOT NULL,
    subject    {key} NOT NULL,
    provider   {key} NOT NULL,
    login      {key} NOT NULL,
    user_id    {uuid} NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at {time} DEFAULT {now} NOT NULL,
    PRIMARY KEY {nonclustered} (issuer, subject)
);
CREATE INDEX identities_user ON identities (user_id);

CREATE TABLE sessions (
    token_hash   {hash} PRIMARY KEY,
    id           {uuid} NOT NULL UNIQUE,
    user_id      {uuid} NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    kind         {key} NOT NULL CHECK (kind IN ('web', 'device')),
    name         {key} NOT NULL,
    created_at   {time} DEFAULT {now} NOT NULL,
    last_used_at {time} DEFAULT {now} NOT NULL,
    expires_at   {time} NOT NULL
);
CREATE INDEX sessions_user ON sessions (user_id);
CREATE INDEX sessions_expiry ON sessions (expires_at);

-- A sign-in that is under way at a provider. It may end on another server than it started on.
CREATE TABLE login_attempts (
    state_hash    {hash} PRIMARY KEY,
    browser_hash  {hash} NOT NULL,
    provider      {key} NOT NULL,
    nonce         {key} NOT NULL,
    pkce_verifier {key} NOT NULL,
    return_to     {text},
    link_user     {uuid} REFERENCES users (id) ON DELETE CASCADE,
    expires_at    {time} NOT NULL
);
CREATE INDEX login_attempts_expiry ON login_attempts (expires_at);

-- One-time codes with which a program on the user's computer gets its token.
CREATE TABLE device_grants (
    code_hash  {hash} PRIMARY KEY,
    user_id    {uuid} NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name       {key} NOT NULL,
    challenge  {key} NOT NULL,
    expires_at {time} NOT NULL
);
CREATE INDEX device_grants_expiry ON device_grants (expires_at);

CREATE TABLE profiles (
    id          {uuid} PRIMARY KEY,
    user_id     {uuid} NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name        {key} NOT NULL,
    description {text},
    -- json, not jsonb: it keeps the order of the keys.
    config      {json} NOT NULL,
    -- Counts the changes; whoever saves names the version they started from.
    version     {long} DEFAULT 1 NOT NULL,
    created_at  {time} DEFAULT {now} NOT NULL,
    updated_at  {time} DEFAULT {now} NOT NULL,
    UNIQUE (user_id, name)
);
