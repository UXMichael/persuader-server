-- Runs that change files: the runner brings a repository, and the result is a branch in it.

-- The repository that the runner has for the project, as it reports it. NULL without one.
ALTER TABLE runner_projects ADD repository {text};

-- Where the result of the run is, once a runner has pushed something.
ALTER TABLE workflow_jobs ADD repository {text};
ALTER TABLE workflow_jobs ADD branch {text};
