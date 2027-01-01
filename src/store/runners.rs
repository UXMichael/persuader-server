//! Runners, the runs that wait for them, and the questions of agents that they pass on.
//!
//! A runner has a run only for a short time, and extends it. When it vanishes, another one takes the run. Each claim
//! has a new token, so what the one before still sends does not count. Whoever changes a job locks its row first.
//!
//! A computer of a user is a runner, too, with `user_id`. It has no key, because its user signs in, and gets only those
//! runs that the user has given to just this computer: they have it as their runner from the beginning.

use super::{State, Store, User, all, found, name_taken};
use crate::{
    db::{self, Row, Transaction},
    error::{ApiError, ApiResult},
    secret::{hash, random},
    values,
};
use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use persuader_workflows::RunState;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

/// How long a runner has a run without extending it.
pub const LEASE: Duration = Duration::seconds(60);
/// A runner that has not asked for so long is shown as offline.
const OFFLINE: Duration = Duration::seconds(90);
/// Its requests are noted only as often as this.
const SEEN: Duration = Duration::seconds(30);
/// A run that has lost so many runners probably makes them fail.
const MAX_LAPSES: i64 = 3;
/// A computer that its user has not used for so long is not offered any more.
const FORGOTTEN: Duration = Duration::days(30);
/// Runs that one claim tries, when others are faster.
const CANDIDATES: usize = 10;
pub const RUNNER_KEY: &str = "runner_";
pub const RUN_TOKEN: &str = "run_";

/// A runner to choose.
#[derive(Debug, Clone, Serialize)]
pub struct Runner {
    pub id: Uuid,
    pub name: String,
    pub online: bool,
    /// Where it lets agents of this project change files; "" without one, and in lists of all runners.
    pub repository: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunnerInfo {
    #[serde(flatten)]
    pub runner: Runner,
    pub blocked: bool,
    pub version: String,
    pub created_at: DateTime<Utc>,
    pub seen_at: Option<DateTime<Utc>>,
    pub projects: Vec<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Wanted {
    Run,
    Pause,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuestionKind {
    Approval,
    Permission,
    /// Of an agent, see [`persuader_workflows::Form`]. Like a permission it ends with the process of the agent.
    Form,
}

super::word!(Wanted { Run => "run", Pause => "pause", Cancel => "cancel" });
super::word!(QuestionKind { Approval => "approval", Permission => "permission", Form => "form" });

/// What the token of a run opens: one project, with the rights of the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    pub run: Uuid,
    pub project: Uuid,
}

/// Who asks for work.
#[derive(Debug, Clone, Copy)]
pub enum Claimant {
    Runner(Uuid),
    Computer { id: Uuid, user: Uuid },
}

pub struct NewJob<'a> {
    pub user: Uuid,
    /// The computer of the user that shall run it; without one any runner of the project does.
    pub computer: Option<Uuid>,
    /// That starts it in place of the user.
    pub schedule: Option<Uuid>,
    pub project: Uuid,
    pub workflow: Uuid,
    pub version: i64,
    pub task: &'a str,
    pub plan: Value,
}

/// A run that a runner has got.
#[derive(Debug)]
pub struct Claim {
    pub run: Uuid,
    pub project: Uuid,
    pub user: Uuid,
    pub plan: Value,
    pub token: String,
    /// That an earlier runner has pushed.
    pub branch: Option<String>,
}

/// As the runner asks it. The id is its own, so that a repeated request does not ask twice.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewQuestion {
    pub id: Uuid,
    pub kind: QuestionKind,
    pub step: String,
    pub round: u32,
    pub question: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct Question {
    pub id: Uuid,
    pub run_id: Uuid,
    pub workflow_id: Uuid,
    pub workflow: String,
    pub project_id: Uuid,
    pub project: String,
    pub kind: QuestionKind,
    pub step: String,
    pub round: i64,
    pub question: Value,
    pub asked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Answered {
    pub id: Uuid,
    pub kind: QuestionKind,
    pub step: String,
    pub round: i64,
    pub answer: Value,
}

fn is_online(seen_at: Option<DateTime<Utc>>) -> bool {
    seen_at.is_some_and(|seen| seen > Utc::now() - OFFLINE)
}

impl RunnerInfo {
    fn read(row: &Row) -> db::Result<Self> {
        let seen_at = row.get("seen_at")?;
        let blocked: bool = row.get("blocked")?;
        let online = !blocked && is_online(seen_at);
        Ok(Self {
            runner: Runner { id: row.get("id")?, name: row.get("name")?, online, repository: String::new() },
            blocked,
            version: row.get("version")?,
            created_at: row.get("created_at")?,
            seen_at,
            projects: vec![],
        })
    }
}

impl Question {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            run_id: row.get("run_id")?,
            workflow_id: row.get("workflow_id")?,
            workflow: row.get("workflow")?,
            project_id: row.get("project_id")?,
            project: row.get("project")?,
            kind: QuestionKind::read(row, "kind")?,
            step: row.get("step")?,
            round: row.get("step_round")?,
            question: row.get("question")?,
            asked_at: row.get("asked_at")?,
        })
    }
}

impl Answered {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            kind: QuestionKind::read(row, "kind")?,
            step: row.get("step")?,
            round: row.get("step_round")?,
            answer: row.get("answer")?,
        })
    }
}

const QUESTION: &str =
    "SELECT q.id, q.run_id, q.kind, q.step, q.step_round, q.question, q.asked_at, r.workflow_id,
                            w.name AS workflow, p.id AS project_id, p.name AS project
                        FROM workflow_questions q
                        JOIN workflow_runs r ON r.id = q.run_id
                        JOIN workflow_jobs j ON j.run_id = q.run_id
                        JOIN workflows w ON w.id = r.workflow_id
                        JOIN projects p ON p.id = w.project_id
                        WHERE r.user_id = $1 AND q.answered_at IS NULL
                            AND (q.kind = 'approval' OR j.leased_until > {now})";

/// What a job is like once its row is locked.
struct Locked {
    wanted: Wanted,
    leased: bool,
    state: RunState,
}

async fn lock(transaction: &mut Transaction, run: Uuid) -> ApiResult<Locked> {
    const LOCK: &str = "UPDATE workflow_jobs SET run_id = run_id WHERE run_id = $1";
    const READ: &str = "SELECT j.wanted, j.leased_until, r.state
                        FROM workflow_jobs j JOIN workflow_runs r ON r.id = j.run_id WHERE j.run_id = $1";
    transaction.execute(LOCK, values![run]).await?;
    let row = transaction.query_one(READ, values![run]).await?.ok_or(ApiError::NotFound)?;
    let until: Option<DateTime<Utc>> = row.get("leased_until")?;
    Ok(Locked {
        wanted: Wanted::read(&row, "wanted")?,
        leased: until.is_some_and(|until| until > Utc::now()),
        state: super::workflows::run_state(&row)?,
    })
}

/// Only while no runner has the run, which otherwise counts up the revision itself.
async fn set_state(transaction: &mut Transaction, run: Uuid, state: &str) -> db::Result<()> {
    const SQL: &str = "UPDATE workflow_runs SET state = $2, revision = revision + 1, updated_at = {now}
                       WHERE id = $1";
    transaction.execute(SQL, values![run, state]).await?;
    Ok(())
}

async fn drop_questions(transaction: &mut Transaction, run: Uuid) -> db::Result<()> {
    transaction.execute("DELETE FROM workflow_questions WHERE run_id = $1", values![run]).await?;
    Ok(())
}

pub(super) async fn insert_run(transaction: &mut Transaction, new: NewJob<'_>) -> db::Result<Uuid> {
    const RUN: &str = "INSERT INTO workflow_runs
                           (id, user_id, workflow_id, workflow_version, revision, state, records, task, started_at)
                       VALUES ($1, $2, $3, $4, 1, 'running', $5, $6, $7)";
    const JOB: &str =
        "INSERT INTO workflow_jobs (run_id, project_id, wanted, definitions, lapses, runner_id, schedule_id)
                       VALUES ($1, $2, $3, $4, 0, $5, $6)";
    let NewJob { user, computer, schedule, project, workflow, version, task, plan } = new;
    let id = Uuid::new_v4();
    let records = Value::Array(vec![]);
    transaction.execute(RUN, values![id, user, workflow, version, records, task, Utc::now()]).await?;
    transaction.execute(JOB, values![id, project, Wanted::Run, plan, computer, schedule]).await?;
    Ok(id)
}

/// Brings a run that no runner has to the state that the user wants.
async fn settle(transaction: &mut Transaction, run: Uuid, job: &Locked) -> db::Result<()> {
    match (job.wanted, job.state) {
        (_, RunState::Done | RunState::Cancelled) => {}
        (Wanted::Cancel, _) => {
            set_state(transaction, run, "cancelled").await?;
            drop_questions(transaction, run).await?;
        }
        (Wanted::Pause, RunState::Running | RunState::Waiting) => {
            set_state(transaction, run, "paused").await?;
        }
        _ => {}
    }
    Ok(())
}

impl Store {
    // For administrators

    pub async fn runners(&self) -> Result<Vec<RunnerInfo>> {
        const PROJECTS: &str = "SELECT runner_id, project_id FROM runner_projects ORDER BY project_id";
        let mut projects: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for row in self.db.query(PROJECTS, vec![]).await? {
            projects.entry(row.get("runner_id")?).or_default().push(row.get("project_id")?);
        }
        let rows = self
            .db
            .query("SELECT * FROM runners WHERE user_id IS NULL ORDER BY lower(name), id", vec![])
            .await?;
        let mut runners = all(rows, RunnerInfo::read)?;
        for info in &mut runners {
            info.projects = projects.remove(&info.runner.id).unwrap_or_default();
        }
        Ok(runners)
    }

    /// Returns the key, too, which is stored nowhere.
    pub async fn create_runner(&self, name: &str, projects: &[Uuid]) -> ApiResult<(Uuid, String)> {
        const SQL: &str = "INSERT INTO runners (id, name, token_hash, blocked) VALUES ($1, $2, $3, $4)";
        let (id, key) = (Uuid::new_v4(), format!("{RUNNER_KEY}{}", random()?));
        let mut transaction = self.db.begin().await?;
        transaction.execute(SQL, values![id, name, hash(&key), false]).await.map_err(name_taken)?;
        release_for(&mut transaction, id, projects).await?;
        self.commit(transaction).await?;
        Ok((id, key))
    }

    pub async fn update_runner(
        &self,
        id: Uuid,
        name: &str,
        blocked: bool,
        projects: &[Uuid],
    ) -> ApiResult<()> {
        const SQL: &str = "UPDATE runners SET name = $2, blocked = $3 WHERE id = $1 AND user_id IS NULL";
        let mut transaction = self.db.begin().await?;
        found(transaction.execute(SQL, values![id, name, blocked]).await.map_err(name_taken)?)?;
        transaction.execute("DELETE FROM runner_projects WHERE runner_id = $1", values![id]).await?;
        release_for(&mut transaction, id, projects).await?;
        self.commit(transaction).await?;
        Ok(())
    }

    /// The one before does not count any more.
    pub async fn new_runner_key(&self, id: Uuid) -> ApiResult<String> {
        let key = format!("{RUNNER_KEY}{}", random()?);
        const SQL: &str = "UPDATE runners SET token_hash = $2 WHERE id = $1 AND user_id IS NULL";
        found(self.db.execute(SQL, values![id, hash(&key)]).await?)?;
        Ok(key)
    }

    /// What it was working at goes to another one.
    pub async fn delete_runner(&self, id: Uuid) -> ApiResult<()> {
        const FREE: &str = "UPDATE workflow_jobs SET runner_id = NULL, token_hash = NULL, leased_until = NULL
                            WHERE runner_id = $1";
        const DELETE: &str = "DELETE FROM runners WHERE id = $1 AND user_id IS NULL";
        let mut transaction = self.db.begin().await?;
        transaction.execute(FREE, values![id]).await?;
        found(transaction.execute(DELETE, values![id]).await?)?;
        self.commit(transaction).await?;
        Ok(())
    }

    /// Those that may run the workflows of a project.
    pub async fn project_runners(&self, project: Uuid) -> Result<Vec<Runner>> {
        const SQL: &str = "SELECT r.id, r.name, r.seen_at, p.repository
                           FROM runners r JOIN runner_projects p ON p.runner_id = r.id
                           WHERE p.project_id = $1 AND r.blocked = $2 ORDER BY lower(r.name), r.id";
        all(self.db.query(SQL, values![project, false]).await?, |row| {
            Ok(Runner {
                id: row.get("id")?,
                name: row.get("name")?,
                online: is_online(row.get("seen_at")?),
                repository: row.get("repository")?,
            })
        })
    }

    // For users

    /// The computers of a user that can work off runs, those that do so now first.
    pub async fn computers(&self, user: Uuid) -> Result<Vec<Runner>> {
        const SQL: &str = "SELECT id, label, seen_at FROM runners WHERE user_id = $1 AND seen_at > $2
                           ORDER BY seen_at DESC, id";
        all(self.db.query(SQL, values![user, Utc::now() - FORGOTTEN]).await?, |row| {
            Ok(Runner {
                id: row.get("id")?,
                name: row.get("label")?,
                online: is_online(row.get("seen_at")?),
                repository: String::new(),
            })
        })
    }

    /// Notes a computer of the user, which has chosen its id itself. Fails if the id belongs to somebody else.
    pub async fn note_computer(&self, user: Uuid, id: Uuid, label: &str) -> ApiResult<()> {
        const KNOWN: &str = "SELECT user_id, label FROM runners WHERE id = $1";
        const ADD: &str = "INSERT INTO runners (id, name, token_hash, blocked, user_id, label)
                           VALUES ($1, $2, $3, $4, $5, $6)";
        const NAME: &str = "UPDATE runners SET label = $2 WHERE id = $1";
        match self.db.query_one(KNOWN, values![id]).await? {
            Some(row) if row.get::<Option<Uuid>>("user_id")? != Some(user) => {
                return Err(ApiError::Forbidden);
            }
            Some(row) if row.get::<String>("label")? == label => return Ok(()),
            Some(_) => _ = self.db.execute(NAME, values![id, label]).await?,
            None => {
                // Nobody knows the key, so nobody can sign in with it.
                let key = hash(&random()?);
                let new = values![id, id.to_string(), key, false, user, label];
                self.db.execute(ADD, new).await.map_err(name_taken)?;
            }
        }
        self.tell().await;
        Ok(())
    }

    /// A new run that waits for a runner.
    pub async fn queue_run(&self, new: NewJob<'_>) -> ApiResult<Uuid> {
        let mut transaction = self.db.begin().await?;
        let id = insert_run(&mut transaction, new).await?;
        self.commit(transaction).await?;
        Ok(id)
    }

    /// Whether the run belongs to a runner.
    pub async fn is_job(&self, run: Uuid) -> Result<bool> {
        const SQL: &str = "SELECT run_id FROM workflow_jobs WHERE run_id = $1";
        Ok(self.db.query_one(SQL, values![run]).await?.is_some())
    }

    /// At once if no runner has the run, otherwise the runner hears of it.
    pub async fn want(&self, run: Uuid, wanted: Wanted) -> ApiResult<()> {
        const WANT: &str = "UPDATE workflow_jobs SET wanted = $2 WHERE run_id = $1";
        const QUEUE: &str = "UPDATE workflow_jobs SET queued_at = {now}, lapses = 0, problem = NULL,
                                 leased_until = NULL, token_hash = NULL WHERE run_id = $1";
        let mut transaction = self.db.begin().await?;
        let mut job = lock(&mut transaction, run).await?;
        if job.state.is_over() {
            return Err(ApiError::Outdated);
        }
        let stopped = matches!(job.state, RunState::Paused | RunState::Failed);
        match wanted {
            // The runner is just about to give it back.
            Wanted::Run if stopped && job.leased => return Err(ApiError::Outdated),
            Wanted::Run if stopped => {
                transaction.execute(QUEUE, values![run]).await?;
                set_state(&mut transaction, run, "running").await?;
            }
            _ => {}
        }
        transaction.execute(WANT, values![run, wanted]).await?;
        job.wanted = wanted;
        if !job.leased && wanted != Wanted::Run {
            settle(&mut transaction, run, &job).await?;
        }
        self.commit(transaction).await?;
        Ok(())
    }

    /// What waits for an answer of the user, the oldest first.
    pub async fn questions(&self, user: Uuid) -> Result<Vec<Question>> {
        let sql = format!("{QUESTION} ORDER BY q.asked_at, q.id");
        all(self.db.query(&sql, values![user]).await?, Question::read)
    }

    pub async fn question(&self, user: Uuid, id: Uuid) -> Result<Option<Question>> {
        let row = self.db.query_one(&format!("{QUESTION} AND q.id = $2"), values![user, id]).await?;
        Ok(row.as_ref().map(Question::read).transpose()?)
    }

    /// Only the first answer counts.
    pub async fn answer_question(&self, id: Uuid, answer: &Value) -> ApiResult<()> {
        const SQL: &str = "UPDATE workflow_questions SET answer = $2, answered_at = {now}
                           WHERE id = $1 AND answered_at IS NULL";
        if self.db.execute(SQL, values![id, answer]).await? == 0 {
            return Err(ApiError::Outdated);
        }
        self.tell().await;
        Ok(())
    }

    // For runners

    /// Whose key it is; blocked ones have none.
    pub async fn runner_of(&self, key: &str) -> Result<Option<Uuid>> {
        const SQL: &str = "SELECT id FROM runners WHERE token_hash = $1 AND blocked = $2";
        let row = self.db.query_one(SQL, values![hash(key), false]).await?;
        Ok(row.map(|row| row.get("id")).transpose()?)
    }

    async fn runner_seen(&self, runner: Uuid, version: &str) -> Result<()> {
        const SQL: &str = "UPDATE runners SET seen_at = {now}, version = $2
                           WHERE id = $1 AND (seen_at IS NULL OR seen_at < $3)";
        self.db.execute(SQL, values![runner, version, Utc::now() - SEEN]).await?;
        Ok(())
    }

    /// The repositories that the runner has, by project. It says so with each request, but rarely something new.
    pub async fn runner_has(&self, runner: Uuid, repositories: &HashMap<Uuid, String>) -> Result<()> {
        const KNOWN: &str = "SELECT project_id, repository FROM runner_projects WHERE runner_id = $1";
        const SET: &str =
            "UPDATE runner_projects SET repository = $3 WHERE runner_id = $1 AND project_id = $2";
        let mut is_new = false;
        for row in self.db.query(KNOWN, values![runner]).await? {
            let project: Uuid = row.get("project_id")?;
            let known: Option<String> = row.get("repository")?;
            let has = repositories.get(&project);
            if known.filter(|known| !known.is_empty()).as_ref() != has {
                self.db.execute(SET, values![runner, project, has.map(String::as_str)]).await?;
                is_new = true;
            }
        }
        if is_new {
            self.tell().await;
        }
        Ok(())
    }

    /// Where the result of a run is.
    pub async fn name_branch(&self, run: Uuid, token: &str, repository: &str, branch: &str) -> ApiResult<()> {
        const SQL: &str = "UPDATE workflow_jobs SET repository = $3, branch = $4
                           WHERE run_id = $1 AND token_hash = $2 AND leased_until > {now}";
        if self.db.execute(SQL, values![run, hash(token), repository, branch]).await? == 0 {
            return Err(ApiError::SignInRequired);
        }
        self.tell().await;
        Ok(())
    }

    /// The run that has waited longest among the projects of the runner, or among those for the computer.
    pub async fn claim_run(&self, claimant: Claimant, version: &str) -> Result<Option<Claim>> {
        const TAKE: &str = "UPDATE workflow_jobs SET
                                lapses = lapses + CASE WHEN leased_until IS NULL THEN 0 ELSE 1 END,
                                runner_id = $2, token_hash = $3, leased_until = $4
                            WHERE run_id = $1 AND wanted = 'run'
                                AND (leased_until IS NULL OR leased_until < {now})";
        // Their agents are gone.
        const FORGET: &str = "DELETE FROM workflow_questions WHERE run_id = $1 AND kind <> 'approval'";
        let (runner, mine, values) = match claimant {
            Claimant::Runner(id) => (
                id,
                "JOIN runner_projects p ON p.project_id = j.project_id
                 LEFT JOIN runners n ON n.id = j.runner_id
                 WHERE p.runner_id = $1 AND n.user_id IS NULL AND (j.branch IS NULL OR p.repository IS NOT NULL)",
                values![id],
            ),
            Claimant::Computer { id, user } => (id, "WHERE j.runner_id = $1 AND r.user_id = $2", values![id, user]),
        };
        self.runner_seen(runner, version).await?;
        self.settle_lost().await?;
        let sql = format!(
            "SELECT j.run_id, j.project_id, j.definitions, j.branch, r.user_id
             FROM workflow_jobs j
             JOIN workflow_runs r ON r.id = j.run_id
             JOIN users u ON u.id = r.user_id
             {mine} AND u.state = 'active' AND j.wanted = 'run'
                 AND (j.leased_until IS NULL OR j.leased_until < {{now}})
                 AND (r.state = 'running' OR r.state = 'waiting' AND EXISTS
                     (SELECT q.id FROM workflow_questions q WHERE q.run_id = j.run_id AND q.answered_at IS NOT NULL))
             ORDER BY j.queued_at, j.run_id OFFSET 0 ROWS FETCH NEXT {CANDIDATES} ROWS ONLY"
        );
        for row in self.db.query(&sql, values).await? {
            let run: Uuid = row.get("run_id")?;
            let token = format!("{RUN_TOKEN}{}", random()?);
            let mut transaction = self.db.begin().await?;
            let values = values![run, runner, hash(&token), Utc::now() + LEASE];
            if transaction.execute(TAKE, values).await? == 0 {
                continue;
            }
            transaction.execute(FORGET, values![run]).await?;
            self.commit(transaction).await?;
            return Ok(Some(Claim {
                run,
                project: row.get("project_id")?,
                user: row.get("user_id")?,
                plan: row.get("definitions")?,
                token,
                branch: row.get("branch")?,
            }));
        }
        Ok(None)
    }

    /// Ends the runs of vanished runners that no other one takes: the user wanted to stop them, or they have lost too
    /// many already.
    pub async fn settle_lost(&self) -> Result<()> {
        const LOST: &str = "SELECT j.run_id FROM workflow_jobs j WHERE j.leased_until < {now}
                                AND (j.wanted <> 'run' OR j.lapses >= $1)";
        const FREE: &str = "UPDATE workflow_jobs SET token_hash = NULL, leased_until = NULL, problem = $2
                            WHERE run_id = $1 AND leased_until < {now}";
        for row in self.db.query(LOST, values![MAX_LAPSES - 1]).await? {
            let run: Uuid = row.get("run_id")?;
            let mut transaction = self.db.begin().await?;
            let job = match lock(&mut transaction, run).await {
                Ok(job) => job,
                Err(ApiError::Internal(error)) => return Err(error),
                // Deleted meanwhile.
                Err(_) => continue,
            };
            let gives_up = job.wanted == Wanted::Run;
            let problem = gives_up.then_some("lost");
            // Another server may have done it, or another runner has the run.
            if transaction.execute(FREE, values![run, problem]).await? == 0 {
                continue;
            }
            if gives_up && matches!(job.state, RunState::Running | RunState::Waiting) {
                set_state(&mut transaction, run, "failed").await?;
            }
            settle(&mut transaction, run, &job).await?;
            self.commit(transaction).await?;
        }
        Ok(())
    }

    /// What the token of a run opens, and whose rights it has. None once the runner has lost the run or may not work for
    /// the project any more.
    pub async fn run_of(&self, token: &str) -> Result<Option<(Scope, User)>> {
        const SQL: &str =
            "SELECT j.run_id, j.project_id, u.id, u.name, u.email, u.role, u.state, u.created_at,
                               u.last_login_at
                           FROM workflow_jobs j
                           JOIN workflow_runs r ON r.id = j.run_id
                           JOIN users u ON u.id = r.user_id
                           JOIN runners n ON n.id = j.runner_id
                           LEFT JOIN runner_projects p ON p.runner_id = n.id AND p.project_id = j.project_id
                           WHERE j.token_hash = $1 AND j.leased_until > {now} AND n.blocked = $2
                               AND (p.project_id IS NOT NULL OR n.user_id = r.user_id)";
        let Some(row) = self.db.query_one(SQL, values![hash(token), false]).await? else { return Ok(None) };
        let user = User::read(&row)?;
        let scope = Scope { run: row.get("run_id")?, project: row.get("project_id")? };
        Ok((user.state == State::Active).then_some((scope, user)))
    }

    /// Extends the time of the runner and says what the user wants; None if it has lost the run.
    pub async fn renew_run(&self, run: Uuid, token: &str) -> Result<Option<Wanted>> {
        const RENEW: &str = "UPDATE workflow_jobs SET leased_until = $3
                             WHERE run_id = $1 AND token_hash = $2 AND leased_until > {now}";
        const READ: &str = "SELECT wanted, runner_id FROM workflow_jobs WHERE run_id = $1";
        const SEEN_NOW: &str = "UPDATE runners SET seen_at = {now} WHERE id = $1 AND seen_at < $2";
        if self.db.execute(RENEW, values![run, hash(token), Utc::now() + LEASE]).await? == 0 {
            return Ok(None);
        }
        let Some(row) = self.db.query_one(READ, values![run]).await? else { return Ok(None) };
        if let Some(runner) = row.get::<Option<Uuid>>("runner_id")? {
            self.db.execute(SEEN_NOW, values![runner, Utc::now() - SEEN]).await?;
        }
        Ok(Some(Wanted::read(&row, "wanted")?))
    }

    /// The runner gives the run back. With a problem it has failed; one that still runs goes to the next runner.
    pub async fn release_run(&self, run: Uuid, token: &str, problem: Option<&str>) -> ApiResult<()> {
        const FREE: &str =
            "UPDATE workflow_jobs SET token_hash = NULL, leased_until = NULL, lapses = 0, problem = $3
                            WHERE run_id = $1 AND token_hash = $2";
        const FORGET: &str = "DELETE FROM workflow_questions WHERE run_id = $1 AND kind <> 'approval'";
        let mut transaction = self.db.begin().await?;
        let job = lock(&mut transaction, run).await?;
        if transaction.execute(FREE, values![run, hash(token), problem]).await? == 0 {
            return Err(ApiError::SignInRequired);
        }
        transaction.execute(FORGET, values![run]).await?;
        if problem.is_some() && matches!(job.state, RunState::Running | RunState::Waiting) {
            set_state(&mut transaction, run, "failed").await?;
        }
        settle(&mut transaction, run, &job).await?;
        self.commit(transaction).await?;
        Ok(())
    }

    /// A step that asks again after the runner was lost keeps its question, or the answer to it.
    pub async fn ask(&self, run: Uuid, new: &NewQuestion) -> ApiResult<()> {
        const KNOWN: &str =
            "SELECT id, step, step_round FROM workflow_questions WHERE run_id = $1 AND kind = $2";
        const ADD: &str = "INSERT INTO workflow_questions (id, run_id, kind, step, step_round, question)
                           VALUES ($1, $2, $3, $4, $5, $6)";
        let NewQuestion { id, kind, step, question, .. } = new;
        let round = i64::from(new.round);
        let mut transaction = self.db.begin().await?;
        lock(&mut transaction, run).await?;
        for row in transaction.query(KNOWN, values![run, kind]).await? {
            let same = row.get::<String>("step")? == *step && row.get::<i64>("step_round")? == round;
            if row.get::<Uuid>("id")? == *id || *kind == QuestionKind::Approval && same {
                return Ok(());
            }
        }
        transaction.execute(ADD, values![id, run, kind, step, round, question]).await?;
        self.commit(transaction).await?;
        Ok(())
    }

    pub async fn answers(&self, run: Uuid) -> Result<Vec<Answered>> {
        const SQL: &str = "SELECT id, kind, step, step_round, answer FROM workflow_questions
                           WHERE run_id = $1 AND answered_at IS NOT NULL ORDER BY answered_at, id";
        all(self.db.query(SQL, values![run]).await?, Answered::read)
    }

    /// Its answer has arrived, or it is not asked any more.
    pub async fn drop_question(&self, run: Uuid, id: Uuid) -> ApiResult<()> {
        const SQL: &str = "DELETE FROM workflow_questions WHERE run_id = $1 AND id = $2";
        self.db.execute(SQL, values![run, id]).await?;
        self.tell().await;
        Ok(())
    }
}

async fn release_for(transaction: &mut Transaction, runner: Uuid, projects: &[Uuid]) -> db::Result<()> {
    const SQL: &str = "INSERT INTO runner_projects (runner_id, project_id) VALUES ($1, $2)";
    for project in projects {
        transaction.execute(SQL, values![runner, project]).await?;
    }
    Ok(())
}
