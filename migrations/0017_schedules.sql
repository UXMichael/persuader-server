-- Schedules: runs that the server queues for runners by itself, with the rights of whoever has made the schedule.

CREATE TABLE workflow_schedules (
    id               {uuid} PRIMARY KEY,
    workflow_id      {uuid} NOT NULL REFERENCES workflows (id) ON DELETE CASCADE,
    user_id          {uuid} NOT NULL REFERENCES users (id),
    -- All workflows and agents as the user has seen them. Later changes reach the schedule only when they take them over.
    definitions      {json} NOT NULL,
    workflow_version {long} NOT NULL,
    task             {text},
    -- Days of the week from Monday, such as 1,2,3,4,5.
    weekdays         {key} NOT NULL,
    -- On the clock of the time zone, such as 07:30.
    clock            {key} NOT NULL,
    time_zone        {key} NOT NULL,
    -- NULL while it is paused.
    next_at          {time},
    last_at          {time},
    -- Why the last time had no run.
    problem          {text},
    created_at       {time} DEFAULT {now} NOT NULL
);
CREATE INDEX workflow_schedules_workflow ON workflow_schedules (workflow_id);
CREATE INDEX workflow_schedules_user ON workflow_schedules (user_id);
CREATE INDEX workflow_schedules_next ON workflow_schedules (next_at);

-- The schedule that has started the run. No foreign key: SQL Server allows only one path of cascades.
ALTER TABLE workflow_jobs ADD schedule_id {uuid};
