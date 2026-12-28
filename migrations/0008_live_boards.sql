-- Counts every change of a board and its work items, so that the servers can tell the clients that show it.
ALTER TABLE boards ADD revision {long} DEFAULT 1 NOT NULL;
