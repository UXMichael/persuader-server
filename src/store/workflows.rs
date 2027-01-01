//! Agents, workflows with all their versions, and runs.

use super::{Scope, Store, Wanted, all, current, found, name_taken};
use crate::{
    db::{self, Row, Transaction},
    error::{ApiError, ApiResult},
    secret::hash,
    values,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use persuader_workflows::{Agent, Record, RunState, Workflow};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use uuid::Uuid;

/// So many runs of a workflow are listed.
const RUNS: usize = 100;

#[derive(Debug, Clone, Serialize)]
pub struct WorkflowAgent {
    pub id: Uuid,
    #[serde(skip)]
    pub project_id: Uuid,
    pub name: String,
    pub description: String,
    pub definition: Agent,
    pub version: i64,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SavedWorkflow {
    pub id: Uuid,
    #[serde(skip)]
    pub project_id: Uuid,
    pub name: String,
    pub description: String,
    pub definition: Workflow,
    pub version: i64,
    pub updated_at: DateTime<Utc>,
    /// Who saved this version, None when the user is gone.
    pub author: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkflowVersion {
    pub version: i64,
    pub author: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Without its records.
#[derive(Debug, Clone, Serialize)]
pub struct Run {
    pub id: Uuid,
    pub workflow_id: Uuid,
    pub workflow_version: i64,
    pub user_id: Option<Uuid>,
    pub user: Option<String>,
    pub revision: i64,
    pub state: RunState,
    pub task: String,
    pub started_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// None when a tool of the user has it.
    pub runner: Option<RunnerState>,
}

/// A run that belongs to a runner.
#[derive(Debug, Clone, Serialize)]
pub struct RunnerState {
    /// The one that has it, or had it last.
    pub name: Option<String>,
    /// Whether one has it now; a run that is `running` without one waits for it.
    pub claimed: bool,
    pub wanted: Wanted,
    /// Why it does not go on: `lost` when it has lost too many runners, or what the last one said.
    pub problem: String,
    /// Where the result is; both "" as long as nothing was changed.
    pub repository: String,
    pub branch: String,
    /// Whether a schedule has started it.
    pub scheduled: bool,
}

/// A run as a tool sends it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunDraft {
    pub workflow_id: Uuid,
    pub workflow_version: i64,
    pub revision: i64,
    pub state: RunState,
    #[serde(default)]
    pub task: String,
    pub records: Vec<Record>,
    pub started_at: DateTime<Utc>,
}

/// What the crate persuader-workflows checked before it was saved.
fn parsed<T: DeserializeOwned>(row: &Row, column: &str) -> db::Result<T> {
    let value: Value = row.get(column)?;
    serde_json::from_value(value).map_err(|error| db::Error::new(format!("{column}: {error}")))
}

pub(super) fn run_state(row: &Row) -> db::Result<RunState> {
    let word: String = row.get("state")?;
    serde_json::from_value(Value::String(word)).map_err(|error| db::Error::new(format!("state: {error}")))
}

impl WorkflowAgent {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            project_id: row.get("project_id")?,
            name: row.get("name")?,
            description: row.get("description")?,
            definition: parsed(row, "definition")?,
            version: row.get("version")?,
            updated_at: row.get("updated_at")?,
        })
    }
}

impl SavedWorkflow {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            project_id: row.get("project_id")?,
            name: row.get("name")?,
            description: row.get("description")?,
            definition: parsed(row, "definition")?,
            version: row.get("version")?,
            updated_at: row.get("updated_at")?,
            author: row.get("author")?,
        })
    }
}

impl WorkflowVersion {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            version: row.get("version")?,
            author: row.get("author")?,
            created_at: row.get("created_at")?,
        })
    }
}

impl RunnerState {
    fn read(row: &Row) -> db::Result<Option<Self>> {
        if row.get::<Option<Uuid>>("job_id")?.is_none() {
            return Ok(None);
        }
        let until: Option<DateTime<Utc>> = row.get("leased_until")?;
        Ok(Some(Self {
            name: row.get("runner_name")?,
            claimed: until.is_some_and(|until| until > Utc::now()),
            wanted: Wanted::read(row, "wanted")?,
            problem: row.get("problem")?,
            repository: row.get("repository")?,
            branch: row.get("branch")?,
            scheduled: row.get::<Option<Uuid>>("schedule_id")?.is_some(),
        }))
    }
}

impl Run {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            workflow_id: row.get("workflow_id")?,
            workflow_version: row.get("workflow_version")?,
            user_id: row.get("user_id")?,
            user: row.get("user_name")?,
            revision: row.get("revision")?,
            state: run_state(row)?,
            task: row.get("task")?,
            started_at: row.get("started_at")?,
            updated_at: row.get("updated_at")?,
            runner: RunnerState::read(row)?,
        })
    }
}

/// The columns of a [`SavedWorkflow`] with the version in use.
const WORKFLOW: &str =
    "SELECT w.id, w.project_id, w.name, w.description, w.version, w.updated_at, v.definition,
                            u.name AS author
                        FROM workflows w
                        JOIN workflow_versions v ON v.workflow_id = w.id AND v.version = w.version
                        LEFT JOIN users u ON u.id = v.author_id";
const RUN: &str =
    "SELECT r.id, r.workflow_id, r.workflow_version, r.user_id, u.name AS user_name, r.revision,
                       r.state, r.task, r.started_at, r.updated_at, j.run_id AS job_id, j.wanted, j.leased_until, j.problem, j.schedule_id,
                       j.repository, j.branch, COALESCE(n.label, n.name) AS runner_name
                   FROM workflow_runs r
                   LEFT JOIN users u ON u.id = r.user_id
                   LEFT JOIN workflow_jobs j ON j.run_id = r.id
                   LEFT JOIN runners n ON n.id = j.runner_id";

impl Store {
    pub async fn workflow_agents(&self, project: Uuid) -> Result<Vec<WorkflowAgent>> {
        const SQL: &str = "SELECT * FROM workflow_agents WHERE project_id = $1 ORDER BY lower(name), id";
        all(self.db.query(SQL, values![project]).await?, WorkflowAgent::read)
    }

    pub async fn create_workflow_agent(
        &self,
        project: Uuid,
        name: &str,
        description: &str,
        definition: &Agent,
    ) -> ApiResult<Uuid> {
        const SQL: &str = "INSERT INTO workflow_agents (id, project_id, name, description, definition)
                           VALUES ($1, $2, $3, $4, $5)";
        let id = Uuid::new_v4();
        let definition = serde_json::to_value(definition)?;
        let values = values![id, project, name, description, definition];
        self.db.execute(SQL, values).await.map_err(name_taken)?;
        self.tell().await;
        Ok(id)
    }

    pub async fn update_workflow_agent(
        &self,
        project: Uuid,
        id: Uuid,
        version: i64,
        name: &str,
        description: &str,
        definition: &Agent,
    ) -> ApiResult<()> {
        const SQL: &str = "UPDATE workflow_agents SET name = $4, description = $5, definition = $6,
                               version = version + 1, updated_at = {now}
                           WHERE id = $1 AND project_id = $2 AND version = $3";
        let definition = serde_json::to_value(definition)?;
        let values = values![id, project, version, name, description, definition];
        current(self.db.execute(SQL, values).await.map_err(name_taken)?)?;
        self.tell().await;
        Ok(())
    }

    pub async fn delete_workflow_agent(&self, project: Uuid, id: Uuid) -> ApiResult<()> {
        const SQL: &str = "DELETE FROM workflow_agents WHERE id = $1 AND project_id = $2";
        found(self.db.execute(SQL, values![id, project]).await?)?;
        self.tell().await;
        Ok(())
    }

    /// Each with the version in use.
    pub async fn workflows(&self, project: Uuid) -> Result<Vec<SavedWorkflow>> {
        let sql = format!("{WORKFLOW} WHERE w.project_id = $1 ORDER BY lower(w.name), w.id");
        all(self.db.query(&sql, values![project]).await?, SavedWorkflow::read)
    }

    pub async fn workflow(&self, id: Uuid) -> Result<Option<SavedWorkflow>> {
        let row = self.db.query_one(&format!("{WORKFLOW} WHERE w.id = $1"), values![id]).await?;
        Ok(row.as_ref().map(SavedWorkflow::read).transpose()?)
    }

    pub async fn create_workflow(
        &self,
        project: Uuid,
        author: Uuid,
        name: &str,
        description: &str,
        definition: &Workflow,
    ) -> ApiResult<Uuid> {
        const SQL: &str = "INSERT INTO workflows (id, project_id, name, description) VALUES ($1, $2, $3, $4)";
        let id = Uuid::new_v4();
        let mut transaction = self.db.begin().await?;
        transaction.execute(SQL, values![id, project, name, description]).await.map_err(name_taken)?;
        add_version(&mut transaction, id, 1, author, definition).await?;
        self.commit(transaction).await?;
        Ok(id)
    }

    /// Makes a new version, unless `version` is not in use any more.
    pub async fn update_workflow(
        &self,
        id: Uuid,
        version: i64,
        author: Uuid,
        name: &str,
        description: &str,
        definition: &Workflow,
    ) -> ApiResult<()> {
        const SQL: &str = "UPDATE workflows SET name = $3, description = $4, version = version + 1,
                               updated_at = {now}
                           WHERE id = $1 AND version = $2";
        let mut transaction = self.db.begin().await?;
        let changed = transaction.execute(SQL, values![id, version, name, description]).await;
        current(changed.map_err(name_taken)?)?;
        add_version(&mut transaction, id, version + 1, author, definition).await?;
        self.commit(transaction).await?;
        Ok(())
    }

    /// Also deletes its versions and runs.
    pub async fn delete_workflow(&self, id: Uuid) -> ApiResult<()> {
        found(self.db.execute("DELETE FROM workflows WHERE id = $1", values![id]).await?)?;
        self.tell().await;
        Ok(())
    }

    /// The newest first.
    pub async fn workflow_versions(&self, id: Uuid) -> Result<Vec<WorkflowVersion>> {
        const SQL: &str = "SELECT v.version, u.name AS author, v.created_at
                           FROM workflow_versions v LEFT JOIN users u ON u.id = v.author_id
                           WHERE v.workflow_id = $1 ORDER BY v.version DESC";
        all(self.db.query(SQL, values![id]).await?, WorkflowVersion::read)
    }

    pub async fn workflow_version(&self, id: Uuid, version: i64) -> Result<Option<Workflow>> {
        const SQL: &str = "SELECT definition FROM workflow_versions WHERE workflow_id = $1 AND version = $2";
        let row = self.db.query_one(SQL, values![id, version]).await?;
        Ok(row.as_ref().map(|row| parsed(row, "definition")).transpose()?)
    }

    /// The last ones, the newest first.
    pub async fn runs(&self, workflow: Uuid) -> Result<Vec<Run>> {
        let sql = format!(
            "{RUN} WHERE r.workflow_id = $1 ORDER BY r.started_at DESC, r.id
             OFFSET 0 ROWS FETCH NEXT {RUNS} ROWS ONLY"
        );
        all(self.db.query(&sql, values![workflow]).await?, Run::read)
    }

    pub async fn run(&self, id: Uuid) -> Result<Option<Run>> {
        let row = self.db.query_one(&format!("{RUN} WHERE r.id = $1"), values![id]).await?;
        Ok(row.as_ref().map(Run::read).transpose()?)
    }

    pub async fn run_records(&self, id: Uuid) -> Result<Vec<Record>> {
        let row = self.db.query_one("SELECT records FROM workflow_runs WHERE id = $1", values![id]).await?;
        Ok(row.as_ref().map(|row| parsed(row, "records")).transpose()?.unwrap_or_default())
    }

    /// Saves what the tool of `user` has sent about a run. Something older than what is there changes nothing.
    pub async fn save_run(&self, id: Uuid, user: Uuid, draft: &RunDraft) -> ApiResult<()> {
        const UPDATE: &str =
            "UPDATE workflow_runs SET revision = $4, state = $5, records = $6, updated_at = {now}
                              WHERE id = $1 AND user_id = $2 AND workflow_id = $3 AND revision < $4";
        const INSERT: &str = "INSERT INTO workflow_runs
                                  (id, user_id, workflow_id, revision, state, records, workflow_version, task,
                                   started_at)
                              VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)";
        let RunDraft { workflow_id, workflow_version, revision, task, started_at, .. } = draft;
        let state = serde_json::to_value(draft.state)?;
        let state = state.as_str().unwrap_or_default();
        let records = serde_json::to_value(&draft.records)?;
        let mut values = values![id, user, workflow_id, revision, state, records];
        if self.db.execute(UPDATE, values.clone()).await? == 0 {
            match self.run(id).await? {
                Some(run) if run.user_id == Some(user) && run.workflow_id == *workflow_id => return Ok(()),
                Some(_) => return Err(ApiError::NotFound),
                None => {}
            }
            values.extend(values![workflow_version, task, started_at]);
            self.db.execute(INSERT, values).await.map_err(name_taken)?;
        }
        self.tell().await;
        Ok(())
    }

    /// The same from the runner that has it. The end of the run is the end of its token.
    pub async fn save_job(&self, scope: Scope, token: &str, draft: &RunDraft) -> ApiResult<()> {
        const UPDATE: &str =
            "UPDATE workflow_runs SET revision = $3, state = $4, records = $5, updated_at = {now}
                              WHERE id = $1 AND workflow_id = $2 AND revision < $3 AND EXISTS
                                  (SELECT j.run_id FROM workflow_jobs j
                                   WHERE j.run_id = workflow_runs.id AND j.token_hash = $6)";
        const END: &str = "UPDATE workflow_jobs SET token_hash = NULL, leased_until = NULL WHERE run_id = $1";
        const FORGET: &str = "DELETE FROM workflow_questions WHERE run_id = $1";
        let run = scope.run;
        let state = serde_json::to_value(draft.state)?;
        let state = state.as_str().unwrap_or_default();
        let records = serde_json::to_value(&draft.records)?;
        let values = values![run, draft.workflow_id, draft.revision, state, records, hash(token)];
        let mut transaction = self.db.begin().await?;
        // Something older, or the run was lost at this moment. The next request tells the runner.
        if transaction.execute(UPDATE, values).await? == 0 {
            return Ok(());
        }
        if draft.state.is_over() {
            transaction.execute(END, values![run]).await?;
            transaction.execute(FORGET, values![run]).await?;
        }
        self.commit(transaction).await?;
        Ok(())
    }

    pub async fn delete_run(&self, id: Uuid) -> ApiResult<()> {
        found(self.db.execute("DELETE FROM workflow_runs WHERE id = $1", values![id]).await?)?;
        self.tell().await;
        Ok(())
    }
}

async fn add_version(
    transaction: &mut Transaction,
    workflow: Uuid,
    version: i64,
    author: Uuid,
    definition: &Workflow,
) -> ApiResult<()> {
    const SQL: &str = "INSERT INTO workflow_versions (workflow_id, version, definition, author_id)
                       VALUES ($1, $2, $3, $4)";
    let definition = serde_json::to_value(definition)?;
    transaction.execute(SQL, values![workflow, version, definition, author]).await?;
    Ok(())
}

pub(super) async fn forget_user(transaction: &mut Transaction, user: Uuid) -> db::Result<()> {
    for statement in [
        // Nobody could answer their questions.
        "UPDATE workflow_runs SET state = 'cancelled', revision = revision + 1
         WHERE user_id = $1 AND state NOT IN ('done', 'cancelled') AND id IN (SELECT run_id FROM workflow_jobs)",
        "DELETE FROM workflow_schedules WHERE user_id = $1",
        "UPDATE workflow_versions SET author_id = NULL WHERE author_id = $1",
        "UPDATE workflow_runs SET user_id = NULL WHERE user_id = $1",
    ] {
        transaction.execute(statement, values![user]).await?;
    }
    Ok(())
}
