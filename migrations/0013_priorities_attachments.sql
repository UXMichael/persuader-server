-- How much a work item matters, which agent works on it, and files that belong to it.

-- After MoSCoW: must, should, could or wont. Empty when nobody has decided. Not checked here, because a column that is
-- added cannot have the same check in all databases.
ALTER TABLE work_items ADD priority {key};
-- The name of an agent such as Claude, which works with the sign-in of a user. An item has this or an assignee.
ALTER TABLE work_items ADD agent {key};
CREATE INDEX work_items_agent ON work_items (agent);

CREATE TABLE work_item_attachments (
    id          {uuid} PRIMARY KEY,
    board_id    {uuid} NOT NULL,
    item_number {long} NOT NULL,
    author_id   {uuid} REFERENCES users (id),
    name        {key} NOT NULL,
    size_bytes  {long} NOT NULL,
    content     {bytes},
    created_at  {time} DEFAULT {now} NOT NULL,
    UNIQUE (board_id, item_number, name),
    FOREIGN KEY (board_id, item_number) REFERENCES work_items (board_id, item_number) ON DELETE CASCADE
);
CREATE INDEX work_item_attachments_author ON work_item_attachments (author_id);
