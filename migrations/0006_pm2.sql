-- PM²: portfolios, programmes and projects with their roles, documents and decisions. 0004 and 0005 are left free
-- for work that is under way.
--
-- A unit is what PM² governs. The unit of a project has the id of the project, and the one of the organisation,
-- which every portfolio belongs to, has the id 0. A project that a server without this migration has created gets
-- its unit with the first change.

CREATE TABLE units (
    id            {uuid} PRIMARY KEY,
    kind          {key} NOT NULL CHECK (kind IN ('organisation', 'portfolio', 'programme', 'project')),
    -- The portfolio of a programme; the programme or the portfolio of a project.
    parent_id     {uuid} REFERENCES units (id),
    -- The words of src/pm2.rs. Without a meaning for the organisation and portfolios.
    status        {key} DEFAULT 'running' NOT NULL,
    -- Where a suspended unit goes back to.
    status_before {key},
    phase         {key} DEFAULT 'initiating' NOT NULL,
    -- 1 is the most important one.
    priority      {long}
);
CREATE INDEX units_parent ON units (parent_id);

INSERT INTO units (id, kind) VALUES ('00000000-0000-0000-0000-000000000000', 'organisation');
INSERT INTO units (id, kind) SELECT id, 'project' FROM projects;

CREATE TABLE portfolios (
    id          {uuid} PRIMARY KEY REFERENCES units (id) ON DELETE CASCADE,
    name        {key} NOT NULL UNIQUE,
    description {text},
    version     {long} DEFAULT 1 NOT NULL
);

CREATE TABLE programmes (
    id          {uuid} PRIMARY KEY REFERENCES units (id) ON DELETE CASCADE,
    name        {key} NOT NULL UNIQUE,
    description {text},
    version     {long} DEFAULT 1 NOT NULL
);

CREATE TABLE unit_roles (
    unit_id {uuid} NOT NULL REFERENCES units (id) ON DELETE CASCADE,
    role    {key} NOT NULL,
    user_id {uuid} NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (unit_id, role, user_id)
);
CREATE INDEX unit_roles_user ON unit_roles (user_id);

CREATE TABLE unit_documents (
    unit_id          {uuid} NOT NULL REFERENCES units (id) ON DELETE CASCADE,
    artefact         {key} NOT NULL,
    state            {key} NOT NULL CHECK (state IN ('draft', 'submitted', 'approved', 'waived')),
    content          {text},
    -- Counts the changes of the text.
    version          {long} NOT NULL,
    author_id        {uuid} REFERENCES users (id),
    updated_at       {time} DEFAULT {now} NOT NULL,
    -- The text that was approved last, which stays while a new one is written.
    approved_content {text},
    approved_version {long},
    approver_id      {uuid} REFERENCES users (id),
    approved_at      {time},
    PRIMARY KEY (unit_id, artefact)
);
CREATE INDEX unit_documents_author ON unit_documents (author_id);
CREATE INDEX unit_documents_approver ON unit_documents (approver_id);

-- What was decided about a unit and its documents. Entries are never changed.
CREATE TABLE unit_decisions (
    id         {uuid} PRIMARY KEY,
    unit_id    {uuid} NOT NULL REFERENCES units (id) ON DELETE CASCADE,
    user_id    {uuid} REFERENCES users (id),
    decision   {key} NOT NULL,
    -- For a decision about a document.
    artefact   {key},
    -- The status and the phase that the decision has led to.
    status     {key} NOT NULL,
    phase      {key} NOT NULL,
    note       {text},
    created_at {time} DEFAULT {now} NOT NULL
);
CREATE INDEX unit_decisions_unit ON unit_decisions (unit_id, created_at);
CREATE INDEX unit_decisions_user ON unit_decisions (user_id);
