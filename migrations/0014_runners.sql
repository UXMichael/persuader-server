-- Runners: programs that run workflows for the server, without the computer of the user.

CREATE TABLE runners (
    id         {uuid} PRIMARY KEY,
    name       {key} NOT NULL UNIQUE,
    -- Of the key with which it signs in.
    token_hash {hash} NOT NULL UNIQUE,
    blocked    {bool} NOT NULL,
    -- Its own, as it reports it.
    version    {key},
    created_at {time} DEFAULT {now} NOT NULL,
    seen_at    {time}
);

-- For which projects an administrator has released it.
CREATE TABLE runner_projects (
    runner_id  {uuid} NOT NULL REFERENCES runners (id) ON DELETE CASCADE,
    project_id {uuid} NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    PRIMARY KEY (runner_id, project_id)
);
CREATE INDEX runner_projects_project ON runner_projects (project_id);

-- Runs that belong to a runner instead of the tool of the user.
CREATE TABLE workflow_jobs (
    run_id       {uuid} PRIMARY KEY REFERENCES workflow_runs (id) ON DELETE CASCADE,
    -- That of the workflow. No foreign key: SQL Server allows only one path of cascades.
    project_id   {uuid} NOT NULL,
    -- What the user wants: run, pause or cancel.
    wanted       {key} NOT NULL,
    -- All workflows and agents as they were at the start.
    definitions  {json} NOT NULL,
    -- The one that has it, or had it last.
    runner_id    {uuid} REFERENCES runners (id),
    -- Of the token of the run. A new one with each claim, so a runner that lost the run cannot write any more.
    token_hash   {hash},
    -- Until then the runner has it. NULL when none has.
    leased_until {time},
    -- How often a runner has vanished with it.
    lapses       {long} NOT NULL,
    -- Why it does not go on.
    problem      {text},
    queued_at    {time} DEFAULT {now} NOT NULL
);
CREATE INDEX workflow_jobs_runner ON workflow_jobs (runner_id);
CREATE INDEX workflow_jobs_token ON workflow_jobs (token_hash);
CREATE INDEX workflow_jobs_project ON workflow_jobs (project_id);

-- What the agents of a run ask the user who has started it.
CREATE TABLE workflow_questions (
    id          {uuid} PRIMARY KEY,
    run_id      {uuid} NOT NULL REFERENCES workflow_runs (id) ON DELETE CASCADE,
    -- approval: a step of the workflow. permission: a tool call, which ends with the process of the agent.
    kind        {key} NOT NULL,
    step        {text},
    step_round  {long} NOT NULL,
    question    {json} NOT NULL,
    answer      {json},
    asked_at    {time} DEFAULT {now} NOT NULL,
    answered_at {time}
);
CREATE INDEX workflow_questions_run ON workflow_questions (run_id);
