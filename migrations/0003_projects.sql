-- Teams, projects and their Kanban boards. 0002 belongs to the knowledge topics.
--
-- Each table is emptied over one way only, and what names a user or a team is cleared by the store: not every
-- database allows several ways to the same table.

CREATE TABLE teams (
    id          uuid PRIMARY KEY,
    name        varchar(80) NOT NULL UNIQUE,
    description varchar(500) NOT NULL,
    version     bigint NOT NULL DEFAULT 1
);

CREATE TABLE team_members (
    team_id uuid NOT NULL REFERENCES teams ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    role    text NOT NULL CHECK (role IN ('member', 'lead')),
    PRIMARY KEY (team_id, user_id)
);
CREATE INDEX team_members_user ON team_members (user_id);

CREATE TABLE projects (
    id          uuid PRIMARY KEY,
    name        varchar(80) NOT NULL UNIQUE,
    description varchar(500) NOT NULL,
    version     bigint NOT NULL DEFAULT 1,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);

-- Whoever is in one of the teams works in the project.
CREATE TABLE project_teams (
    project_id uuid NOT NULL REFERENCES projects ON DELETE CASCADE,
    team_id    uuid NOT NULL REFERENCES teams ON DELETE CASCADE,
    PRIMARY KEY (project_id, team_id)
);
CREATE INDEX project_teams_team ON project_teams (team_id);

CREATE TABLE boards (
    id         uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES projects ON DELETE CASCADE,
    name       varchar(80) NOT NULL,
    -- The team that works on it, one of the project.
    team_id    uuid REFERENCES teams,
    -- Counts the changes of name and team.
    version    bigint NOT NULL DEFAULT 1,
    -- The number of the last work item. Numbers are never used again.
    last_item  integer NOT NULL DEFAULT 0,
    UNIQUE (project_id, name)
);
CREATE INDEX boards_team ON boards (team_id);

-- Lanes and kinds are those of the crate persuader-boards.
CREATE TABLE work_items (
    board_id    uuid NOT NULL REFERENCES boards ON DELETE CASCADE,
    item_number integer NOT NULL,
    kind        text NOT NULL CHECK (kind IN ('epic', 'user_story', 'bug', 'task')),
    title       varchar(200) NOT NULL,
    description text NOT NULL,
    lane        text NOT NULL CHECK (lane IN ('backlog', 'ready', 'in_progress', 'review', 'done')),
    -- The order in the lane; there can be gaps.
    position    integer NOT NULL,
    assignee_id uuid REFERENCES users,
    author_id   uuid REFERENCES users,
    -- Counts the changes of the text, not the moves.
    version     bigint NOT NULL DEFAULT 1,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (board_id, item_number)
);
CREATE INDEX work_items_assignee ON work_items (assignee_id);
CREATE INDEX work_items_author ON work_items (author_id);

CREATE TABLE work_item_comments (
    id          uuid PRIMARY KEY,
    board_id    uuid NOT NULL,
    item_number integer NOT NULL,
    author_id   uuid REFERENCES users,
    text        text NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (board_id, item_number) REFERENCES work_items ON DELETE CASCADE
);
CREATE INDEX work_item_comments_item ON work_item_comments (board_id, item_number);
CREATE INDEX work_item_comments_author ON work_item_comments (author_id);
