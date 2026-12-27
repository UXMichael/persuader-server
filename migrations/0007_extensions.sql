-- Extensions that administrators offer to the persuader tools: packages of MCP servers, skills, commands, agent
-- profiles, prompts and hooks. The server never runs anything of them.

CREATE TABLE extensions (
    id          {uuid} PRIMARY KEY,
    -- As in its manifest.
    name        {key} NOT NULL UNIQUE,
    -- What the crate persuader-extensions reads from the files, for those who look at it.
    contents    {json} NOT NULL,
    -- Of all files, as the tools compute it.
    fingerprint {key} NOT NULL,
    -- JSON of the crate persuader-package, compressed with gzip.
    files       {bytes} NOT NULL,
    -- Of the files before they are compressed.
    bytes       {long} NOT NULL,
    -- Whether all active users may get it, or only the teams in `extension_teams`.
    everyone    {bool} NOT NULL,
    version     {long} DEFAULT 1 NOT NULL,
    updated_at  {time} DEFAULT {now} NOT NULL
);

CREATE TABLE extension_teams (
    extension_id {uuid} NOT NULL REFERENCES extensions (id) ON DELETE CASCADE,
    team_id      {uuid} NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    PRIMARY KEY (extension_id, team_id)
);
CREATE INDEX extension_teams_team ON extension_teams (team_id);
