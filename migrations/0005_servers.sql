-- The servers that run with this database, so that administrators see which of them still need an update.

CREATE TABLE servers (
    id         {uuid} PRIMARY KEY,
    name       {key} NOT NULL,
    version    {key} NOT NULL,
    started_at {time} DEFAULT {now} NOT NULL,
    -- A server that is gone does not say so any more.
    seen_at    {time} DEFAULT {now} NOT NULL
);
