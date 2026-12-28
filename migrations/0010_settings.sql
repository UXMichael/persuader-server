-- What all servers with this database have in common, as `persuader-server setup` saves it.

CREATE TABLE settings (
    -- `server`, or `admin_claim` for the link that makes the first administrator.
    name       {key} PRIMARY KEY,
    -- Client secrets in it are encrypted with a key that only the servers have.
    content    {json} NOT NULL,
    updated_at {time} DEFAULT {now} NOT NULL
);
