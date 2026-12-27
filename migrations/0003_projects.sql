-- Teams, projects and their Kanban boards. 0002 belongs to the knowledge topics.
--
-- Each table is emptied over one way only, and what names a user or a team is cleared by the store: not every
-- database allows several ways to the same table.

CREATE TABLE teams (
    id          {uuid} PRIMARY KEY,
    name        {key} NOT NULL UNIQUE,
    description {text},
    version     {long} DEFAULT 1 NOT NULL
);

CREATE TABLE team_members (
    team_id {uuid} NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    user_id {uuid} NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    role    {key} NOT NULL CHECK (role IN ('member', 'lead')),
    PRIMARY KEY (team_id, user_id)
);
CREATE INDEX team_members_user ON team_members (user_id);

CREATE TABLE projects (
    id          {uuid} PRIMARY KEY,
    name        {key} NOT NULL UNIQUE,
    description {text},
    version     {long} DEFAULT 1 NOT NULL,
    created_at  {time} DEFAULT {now} NOT NULL,
    updated_at  {time} DEFAULT {now} NOT NULL
);

-- Whoever is in one of the teams works in the project.
CREATE TABLE project_teams (
    project_id {uuid} NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    team_id    {uuid} NOT NULL REFERENCES teams (id) ON DELETE CASCADE,
    PRIMARY KEY (project_id, team_id)
);
CREATE INDEX project_teams_team ON project_teams (team_id);

CREATE TABLE boards (
    id         {uuid} PRIMARY KEY,
    project_id {uuid} NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    name       {key} NOT NULL,
    -- The team that works on it, one of the project.
    team_id    {uuid} REFERENCES teams (id),
    -- Counts the changes of name and team.
    version    {long} DEFAULT 1 NOT NULL,
    -- The number of the last work item. Numbers are never used again.
    last_item  {long} DEFAULT 0 NOT NULL,
    UNIQUE (project_id, name)
);
CREATE INDEX boards_team ON boards (team_id);

-- Lanes and kinds are those of the crate persuader-boards.
CREATE TABLE work_items (
    board_id    {uuid} NOT NULL REFERENCES boards (id) ON DELETE CASCADE,
    item_number {long} NOT NULL,
    kind        {key} NOT NULL CHECK (kind IN ('epic', 'user_story', 'bug', 'task')),
    title       {key} NOT NULL,
    description {text},
    lane        {key} NOT NULL CHECK (lane IN ('backlog', 'ready', 'in_progress', 'review', 'done')),
    -- The order in the lane; there can be gaps.
    position    {long} NOT NULL,
    assignee_id {uuid} REFERENCES users (id),
    author_id   {uuid} REFERENCES users (id),
    -- Counts the changes of the text, not the moves.
    version     {long} DEFAULT 1 NOT NULL,
    created_at  {time} DEFAULT {now} NOT NULL,
    updated_at  {time} DEFAULT {now} NOT NULL,
    PRIMARY KEY (board_id, item_number)
);
CREATE INDEX work_items_assignee ON work_items (assignee_id);
CREATE INDEX work_items_author ON work_items (author_id);

CREATE TABLE work_item_comments (
    id          {uuid} PRIMARY KEY,
    board_id    {uuid} NOT NULL,
    item_number {long} NOT NULL,
    author_id   {uuid} REFERENCES users (id),
    text        {text},
    created_at  {time} DEFAULT {now} NOT NULL,
    FOREIGN KEY (board_id, item_number) REFERENCES work_items (board_id, item_number) ON DELETE CASCADE
);
CREATE INDEX work_item_comments_item ON work_item_comments (board_id, item_number);
CREATE INDEX work_item_comments_author ON work_item_comments (author_id);
