-- Workflows of agents. What they contain is the format of the crate persuader-workflows.

CREATE TABLE workflow_agents (
    id          {uuid} PRIMARY KEY,
    project_id  {uuid} NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    name        {key} NOT NULL,
    description {text},
    definition  {json} NOT NULL,
    version     {long} DEFAULT 1 NOT NULL,
    updated_at  {time} DEFAULT {now} NOT NULL,
    UNIQUE (project_id, name)
);

CREATE TABLE workflows (
    id          {uuid} PRIMARY KEY,
    project_id  {uuid} NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    name        {key} NOT NULL,
    description {text},
    -- The one of `workflow_versions` that is in use.
    version     {long} DEFAULT 1 NOT NULL,
    updated_at  {time} DEFAULT {now} NOT NULL,
    UNIQUE (project_id, name)
);

-- Never change: a run stays on the version it began with.
CREATE TABLE workflow_versions (
    workflow_id {uuid} NOT NULL REFERENCES workflows (id) ON DELETE CASCADE,
    version     {long} NOT NULL,
    definition  {json} NOT NULL,
    author_id   {uuid} REFERENCES users (id),
    created_at  {time} DEFAULT {now} NOT NULL,
    PRIMARY KEY (workflow_id, version)
);
CREATE INDEX workflow_versions_author ON workflow_versions (author_id);

-- The tool that runs a workflow has the original and sends it after each change.
CREATE TABLE workflow_runs (
    id               {uuid} PRIMARY KEY,
    workflow_id      {uuid} NOT NULL REFERENCES workflows (id) ON DELETE CASCADE,
    workflow_version {long} NOT NULL,
    user_id          {uuid} REFERENCES users (id),
    -- Counts what the tool has sent, so that nothing older replaces something newer.
    revision         {long} NOT NULL,
    state            {key} NOT NULL,
    -- What the user entered for the run.
    task             {text},
    records          {json} NOT NULL,
    started_at       {time} NOT NULL,
    updated_at       {time} DEFAULT {now} NOT NULL
);
CREATE INDEX workflow_runs_workflow ON workflow_runs (workflow_id, started_at);
CREATE INDEX workflow_runs_user ON workflow_runs (user_id);
