-- Milestones of projects, which the work items on their boards can lead to.

CREATE TABLE milestones (
    id          {uuid} PRIMARY KEY,
    project_id  {uuid} NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    name        {key} NOT NULL,
    description {text},
    -- A day as in 2027-03-31, without a time zone.
    due_on      {key},
    reached_at  {time},
    version     {long} DEFAULT 1 NOT NULL,
    created_at  {time} DEFAULT {now} NOT NULL,
    UNIQUE (project_id, name)
);

-- No reference: a second way from projects to work items is more than SQL Server allows. The store clears it, and an id
-- without a milestone counts as none.
ALTER TABLE work_items ADD milestone_id {uuid};
CREATE INDEX work_items_milestone ON work_items (milestone_id);
