//! Runners: programs beside the server that run workflows for its users, see `store/runners.rs`.
//!
//! An administrator creates a runner, gets its key once, and releases it for projects. Whoever works in such a project
//! can give it a run. The runner signs in with its key only to ask for work. For each run it gets a token, which has
//! the rights of the user who started it, in this one project, for a few requests, and ends with the run. What the
//! agents want to know goes to that user; nothing here answers for them.
//!
//! The workbench on a computer of a user is a runner for this user alone. It asks for work with their sign-in, and gets the
//! runs that they have started for just this computer, in any project they work in.

use crate::{
    App,
    auth::{Active, Admin, Caller, authorization, run_user},
    error::{ApiError, ApiResult, Issue},
    profiles::check_names,
    projects::{Created, allowed, created, invalid, open_project},
    store::{
        Answered, Claim, Claimant, LEASE, Named, NewJob, NewQuestion, Question, QuestionKind, RUNNER_KEY,
        RunDraft, RunnerInfo, SavedWorkflow, Scope, State as AccountState, Wanted, WorkflowAgent,
    },
    workflows::{MAX_RUN, check_run, issues, open_workflow, work_workflow},
};
use anyhow::Context;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequestParts, Path, State},
    http::{StatusCode, request::Parts},
    routing::{delete, get, post, put},
};
use chrono::{DateTime, Utc};
use persuader_workflows::{Form, MAX_TEXT, Record, RunState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const MAX_PROBLEM: usize = 2_000;
const MAX_BRANCH: usize = 300;
const MAX_STEP: usize = 1_000;
const MAX_LABEL: usize = 80;

pub fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/runners", get(runners).post(create))
        .route("/api/v1/runners/{id}", put(update).delete(remove))
        .route("/api/v1/runners/{id}/key", post(new_key))
        .route("/api/v1/runs/{id}/pause", post(pause))
        .route("/api/v1/runs/{id}/resume", post(resume))
        .route("/api/v1/runs/{id}/cancel", post(cancel))
        .route("/api/v1/questions", get(questions))
        .route("/api/v1/questions/{id}/answer", post(answer))
        .route("/api/v1/runner/claim", post(claim))
        .route("/api/v1/computers/{id}/claim", post(claim_here))
        .route("/api/v1/runner/run", put(save).layer(DefaultBodyLimit::max(MAX_RUN)))
        .route("/api/v1/runner/run/renew", post(renew))
        .route("/api/v1/runner/run/branch", put(name_branch))
        .route("/api/v1/runner/run/release", post(release))
        .route("/api/v1/runner/run/questions", post(ask))
        .route("/api/v1/runner/run/questions/{id}", delete(drop_question))
}

// Administrators

#[derive(Serialize)]
struct Runners {
    runners: Vec<RunnerInfo>,
    /// All that they can be released for.
    projects: Vec<Named>,
}

async fn runners(State(app): State<App>, _: Admin) -> ApiResult<Json<Runners>> {
    let projects = app.store.projects().await?.into_iter();
    Ok(Json(Runners {
        runners: app.store.runners().await?,
        projects: projects.map(|project| Named { id: project.id, name: project.name }).collect(),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRunner {
    name: String,
    #[serde(default)]
    projects: HashSet<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunnerChange {
    name: String,
    blocked: bool,
    projects: HashSet<Uuid>,
}

#[derive(Serialize)]
struct NewKey {
    id: Uuid,
    /// Shown only this once.
    key: String,
}

async fn check_runner(app: &App, name: &str, projects: HashSet<Uuid>) -> ApiResult<Vec<Uuid>> {
    let mut found = check_names(name, "");
    let known: HashSet<Uuid> = app.store.projects().await?.into_iter().map(|project| project.id).collect();
    if !projects.is_subset(&known) {
        found.push(Issue { path: "projects".into(), message: "There is no such project.".into() });
    }
    invalid(found)?;
    Ok(projects.into_iter().collect())
}

async fn create(
    State(app): State<App>,
    _: Admin,
    Json(new): Json<NewRunner>,
) -> ApiResult<(StatusCode, Json<NewKey>)> {
    let name = new.name.trim();
    let projects = check_runner(&app, name, new.projects).await?;
    let (id, key) = app.store.create_runner(name, &projects).await?;
    Ok((StatusCode::CREATED, Json(NewKey { id, key })))
}

async fn update(
    State(app): State<App>,
    _: Admin,
    Path(id): Path<Uuid>,
    Json(change): Json<RunnerChange>,
) -> ApiResult<StatusCode> {
    let name = change.name.trim();
    let projects = check_runner(&app, name, change.projects).await?;
    app.store.update_runner(id, name, change.blocked, &projects).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(State(app): State<App>, _: Admin, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    app.store.delete_runner(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn new_key(State(app): State<App>, _: Admin, Path(id): Path<Uuid>) -> ApiResult<Json<NewKey>> {
    Ok(Json(NewKey { id, key: app.store.new_runner_key(id).await? }))
}

// Users

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    /// The one that the user has seen.
    version: i64,
    #[serde(default)]
    task: String,
    /// The computer of the user that shall run it, in place of a runner.
    #[serde(default)]
    computer: Option<Uuid>,
}

/// The workflow with all that it uses, so that later changes do not reach the run.
#[derive(Serialize)]
pub struct Plan {
    agents: Vec<WorkflowAgent>,
    workflows: Vec<SavedWorkflow>,
}

pub fn gather(workflows: &[SavedWorkflow], agents: &[WorkflowAgent], root: Uuid) -> Plan {
    let mut known: HashMap<_, _> = workflows.iter().map(|workflow| (workflow.id, workflow)).collect();
    let (mut used, mut workers, mut open) = (vec![], HashSet::new(), vec![root]);
    while let Some(id) = open.pop() {
        let Some(workflow) = known.remove(&id) else { continue };
        open.extend(workflow.definition.workflows());
        workers.extend(workflow.definition.agents());
        used.push(workflow.clone());
    }
    Plan {
        agents: agents.iter().filter(|agent| workers.contains(&agent.id)).cloned().collect(),
        workflows: used,
    }
}

pub fn check_task(task: &str) -> ApiResult<()> {
    let is_long = task.chars().count() > MAX_TEXT;
    let issue = Issue { path: "task".into(), message: "The text is too long.".into() };
    invalid(is_long.then_some(issue).into_iter().collect())
}

/// The plan of a workflow that can run.
pub async fn ready_plan(app: &App, project: Uuid, workflow: Uuid) -> ApiResult<Value> {
    let workflows = app.store.workflows(project).await?;
    let agents = app.store.workflow_agents(project).await?;
    let plan = gather(&workflows, &agents, workflow);
    let gaps = plan.workflows.iter().flat_map(|workflow| {
        let problems = [workflow.definition.faults(), workflow.definition.gaps()].concat();
        issues(problems)
    });
    invalid(gaps.collect())?;
    Ok(serde_json::to_value(plan)?)
}

pub async fn start(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(start): Json<Start>,
) -> ApiResult<(StatusCode, Json<Created>)> {
    let (workflow, open) = work_workflow(&app, &caller, id).await?;
    let project = open.project.id;
    if workflow.version != start.version {
        return Err(ApiError::Outdated);
    }
    let task = start.task.trim();
    check_task(task)?;
    match start.computer {
        Some(id) => {
            let computers = app.store.computers(caller.user.id).await?;
            if !computers.iter().any(|computer| computer.id == id) {
                return Err(ApiError::BadRequest("This is no computer of yours."));
            }
        }
        None if app.store.project_runners(project).await?.is_empty() => {
            return Err(ApiError::BadRequest("No runner is released for the project."));
        }
        None => {}
    }
    let new = NewJob {
        user: caller.user.id,
        computer: start.computer,
        schedule: None,
        project,
        workflow: id,
        version: workflow.version,
        task,
        plan: ready_plan(&app, project, id).await?,
    };
    Ok(created(app.store.queue_run(new).await?))
}

async fn control(app: &App, caller: &Caller, id: Uuid, wanted: Wanted) -> ApiResult<StatusCode> {
    let run = app.store.run(id).await?.ok_or(ApiError::NotFound)?;
    let (_, open) = open_workflow(app, caller, run.workflow_id).await?;
    // It goes on with the rights of whoever started it, so only they decide that. Leads can stop it.
    let own = open.work && run.user_id == Some(caller.user.id);
    allowed(own || wanted != Wanted::Run && open.manage)?;
    app.store.want(id, wanted).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pause(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    control(&app, &caller, id, Wanted::Pause).await
}

async fn resume(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    control(&app, &caller, id, Wanted::Run).await
}

async fn cancel(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    control(&app, &caller, id, Wanted::Cancel).await
}

/// Those that wait for the caller, in all projects.
async fn questions(State(app): State<App>, Active(caller): Active) -> ApiResult<Json<Vec<Question>>> {
    Ok(Json(app.store.questions(caller.user.id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    approved: bool,
    #[serde(default)]
    note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permission {
    /// One of the options of the question; null rejects.
    option: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filled {
    /// By the ids of the parts; null when the user does not want to fill it in.
    values: Option<Value>,
}

fn check_answer(question: &Question, answer: Value) -> ApiResult<Value> {
    const WRONG: ApiError = ApiError::BadRequest("The answer does not fit the question.");
    match question.kind {
        QuestionKind::Approval => {
            let Approval { approved, note } = serde_json::from_value(answer).map_err(|_| WRONG)?;
            let note = note.trim();
            if note.chars().count() > MAX_TEXT {
                return Err(ApiError::BadRequest("The note is too long."));
            }
            Ok(json!({ "approved": approved, "note": note }))
        }
        QuestionKind::Permission => {
            let Permission { option } = serde_json::from_value(answer).map_err(|_| WRONG)?;
            let offered = question.question["options"].as_array().into_iter().flatten();
            let mut offered = offered.filter_map(|option| option["optionId"].as_str());
            if option.as_deref().is_some_and(|option| !offered.any(|offered| offered == option)) {
                return Err(WRONG);
            }
            Ok(json!({ "option": option }))
        }
        QuestionKind::Form => {
            let Filled { values } = serde_json::from_value(answer).map_err(|_| WRONG)?;
            let form: Form = serde_json::from_value(question.question["form"].clone())
                .context("the form of a question is damaged")?;
            let values = values.map(|values| form.accept(&values)).transpose().map_err(|_| WRONG)?;
            Ok(json!({ "values": values }))
        }
    }
}

/// Only whoever has started the run, and only as long as they work in the project.
async fn answer(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(answer): Json<Value>,
) -> ApiResult<StatusCode> {
    let question = app.store.question(caller.user.id, id).await?.ok_or(ApiError::NotFound)?;
    allowed(open_project(&app, &caller, question.project_id).await?.work)?;
    app.store.answer_question(id, &check_answer(&question, answer)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

// Runners

/// A runner that asks for work.
struct Runner(Uuid);

impl FromRequestParts<App> for Runner {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        match authorization(&parts.headers) {
            Some(("Bearer", key)) if key.starts_with(RUNNER_KEY) => {
                app.store.runner_of(key).await?.map(Self).ok_or(ApiError::SignInRequired)
            }
            _ => Err(ApiError::SignInRequired),
        }
    }
}

/// A runner that has a run.
struct Running {
    caller: Caller,
    scope: Scope,
    token: String,
}

impl FromRequestParts<App> for Running {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        let (scheme, token) = authorization(&parts.headers).ok_or(ApiError::SignInRequired)?;
        let (user, scope) = run_user(app, scheme, token).await?;
        let caller = Caller { user, session: scope.run, scope: Some(scope) };
        Ok(Self { caller, scope, token: token.to_owned() })
    }
}

#[derive(Deserialize)]
struct ClaimRequest {
    /// Of the runner.
    version: String,
    /// Their names by project, such as `github.com/shop/app`.
    #[serde(default)]
    repositories: HashMap<Uuid, String>,
}

#[derive(Serialize)]
struct ClaimedRun {
    id: Uuid,
    /// For all requests about the run from now on.
    token: String,
    /// The runner has to renew it within this time.
    lease_seconds: i64,
    project_id: Uuid,
    workflow_id: Uuid,
    workflow_version: i64,
    user_id: Uuid,
    user: String,
    task: String,
    plan: Value,
    revision: i64,
    state: RunState,
    records: Vec<Record>,
    started_at: DateTime<Utc>,
    /// To questions of the runner that had it before.
    answers: Vec<Answered>,
    /// That it has pushed.
    branch: Option<String>,
}

/// Null when there is nothing to do.
async fn claim(
    State(app): State<App>,
    Runner(runner): Runner,
    Json(request): Json<ClaimRequest>,
) -> ApiResult<Json<Option<ClaimedRun>>> {
    let version: String = request.version.chars().take(80).collect();
    let repositories = request.repositories.into_iter().map(|(project, name)| (project, short(&name)));
    let repositories = repositories.filter(|(_, name)| !name.is_empty()).collect();
    app.store.runner_has(runner, &repositories).await?;
    let claim = app.store.claim_run(Claimant::Runner(runner), &version).await?;
    claimed(&app, claim).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ComputerRequest {
    /// How the user finds it again.
    name: String,
    /// Of the workbench.
    version: String,
}

/// The same for the workbench on a computer of the user, which has chosen the id itself.
async fn claim_here(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(request): Json<ComputerRequest>,
) -> ApiResult<Json<Option<ClaimedRun>>> {
    allowed(caller.is_person())?;
    let cut = |text: &str| {
        text.trim().chars().filter(|char| !char.is_control()).take(MAX_LABEL).collect::<String>()
    };
    let (name, version) = (cut(&request.name), cut(&request.version));
    if name.is_empty() {
        return Err(ApiError::BadRequest("The name is missing."));
    }
    let user = caller.user.id;
    app.store.note_computer(user, id, &name).await?;
    let claim = app.store.claim_run(Claimant::Computer { id, user }, &version).await?;
    claimed(&app, claim).await
}

/// What the runner needs to know of its run.
async fn claimed(app: &App, claim: Option<Claim>) -> ApiResult<Json<Option<ClaimedRun>>> {
    let Some(claim) = claim else { return Ok(Json(None)) };
    let id = claim.run;
    let user = app.store.user(claim.user).await?.ok_or(ApiError::NotFound)?;
    let scope = Scope { run: id, project: claim.project };
    let caller = Caller { user, session: id, scope: Some(scope) };
    if !still_works(app, &caller, scope).await? {
        app.store.release_run(id, &claim.token, Some("rights")).await?;
        return Ok(Json(None));
    }
    let run = app.store.run(id).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(Some(ClaimedRun {
        id,
        token: claim.token,
        lease_seconds: LEASE.num_seconds(),
        project_id: claim.project,
        workflow_id: run.workflow_id,
        workflow_version: run.workflow_version,
        user_id: claim.user,
        user: caller.user.name,
        task: run.task,
        plan: claim.plan,
        revision: run.revision,
        state: run.state,
        records: app.store.run_records(id).await?,
        started_at: run.started_at,
        answers: app.store.answers(id).await?,
        branch: claim.branch,
    })))
}

/// Whether the user may still do what the run does in their name.
async fn still_works(app: &App, caller: &Caller, scope: Scope) -> ApiResult<bool> {
    match open_project(app, caller, scope.project).await {
        Ok(open) => Ok(open.work && caller.user.state == AccountState::Active),
        Err(ApiError::NotFound) => Ok(false),
        Err(error) => Err(error),
    }
}

#[derive(Serialize)]
struct Renewed {
    wanted: Wanted,
    /// They stay until the runner deletes the questions.
    answers: Vec<Answered>,
}

async fn renew(State(app): State<App>, running: Running) -> ApiResult<Json<Renewed>> {
    let Running { caller, scope, token } = running;
    if !still_works(&app, &caller, scope).await? {
        app.store.release_run(scope.run, &token, Some("rights")).await?;
        return Err(ApiError::SignInRequired);
    }
    let wanted = app.store.renew_run(scope.run, &token).await?.ok_or(ApiError::SignInRequired)?;
    Ok(Json(Renewed { wanted, answers: app.store.answers(scope.run).await? }))
}

/// The whole run each time, as tools send theirs.
async fn save(
    State(app): State<App>,
    running: Running,
    Json(draft): Json<RunDraft>,
) -> ApiResult<StatusCode> {
    check_run(&app, &draft).await?;
    app.store.save_job(running.scope, &running.token, &draft).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Names of repositories and branches come from the computer of the runner.
fn short(name: &str) -> String {
    name.trim().chars().filter(|char| !char.is_control()).take(MAX_BRANCH).collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Branch {
    repository: String,
    branch: String,
}

async fn name_branch(
    State(app): State<App>,
    running: Running,
    Json(named): Json<Branch>,
) -> ApiResult<StatusCode> {
    let (repository, branch) = (short(&named.repository), short(&named.branch));
    if repository.is_empty() || branch.is_empty() {
        return Err(ApiError::BadRequest("The branch is missing."));
    }
    app.store.name_branch(running.scope.run, &running.token, &repository, &branch).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    /// Why the runner cannot run it; without one, another runner goes on.
    #[serde(default)]
    problem: Option<String>,
}

async fn release(
    State(app): State<App>,
    running: Running,
    Json(release): Json<Release>,
) -> ApiResult<StatusCode> {
    let problem: Option<String> = release.problem.map(|text| text.chars().take(MAX_PROBLEM).collect());
    app.store.release_run(running.scope.run, &running.token, problem.as_deref()).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn ask(
    State(app): State<App>,
    running: Running,
    Json(mut question): Json<NewQuestion>,
) -> ApiResult<StatusCode> {
    if question.step.is_empty() || question.step.len() > MAX_STEP {
        return Err(ApiError::BadRequest("The step is missing."));
    }
    if question.kind == QuestionKind::Form {
        // It comes from an agent, and the pages show it to people.
        let form = serde_json::from_value::<Form>(question.question["form"].clone()).ok();
        let form = form.filter(|form| form.check().is_ok());
        let form = form.ok_or(ApiError::BadRequest("The form is not valid."))?;
        question.question["form"] = json!(form);
    }
    app.store.ask(running.scope.run, &question).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn drop_question(
    State(app): State<App>,
    running: Running,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    app.store.drop_question(running.scope.run, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
