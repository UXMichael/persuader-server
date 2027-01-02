-- Which work items wait for others of their project, also on other boards.

CREATE TABLE work_item_links (
    -- The one that waits, the successor.
    board_id        {uuid} NOT NULL,
    item_number     {long} NOT NULL,
    -- What it waits for, the predecessor. No foreign key: SQL Server allows only one path of cascades. Without its
    -- item a link counts as none.
    before_board_id {uuid} NOT NULL,
    before_number   {long} NOT NULL,
    PRIMARY KEY (board_id, item_number, before_board_id, before_number),
    FOREIGN KEY (board_id, item_number) REFERENCES work_items (board_id, item_number) ON DELETE CASCADE
);
CREATE INDEX work_item_links_before ON work_item_links (before_board_id, before_number);
