//! Workflows of agents: drawn by the people of a project, run by the tools of each of them.
//!
//! Whoever works in a project may see, change and start all of its workflows; those above it only look. The server
//! runs nothing. A tool that does sends what happened, and only the user who started a run writes to it. A run can
//! also belong to a runner, see `runners.rs`.

use crate::{
    App,
    auth::{Active, Caller},
    error::{ApiError, ApiResult, Issue},
    profiles::check_names,
    projects::{Created, OpenProject, allowed, created, invalid, open_project},
    runners,
    schedules::{self, ScheduleView},
    store::{Named, Run, RunDraft, Runner, SavedWorkflow, WorkflowAgent, WorkflowVersion},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{get, post, put},
};
use persuader_workflows::{Agent, MAX_TEXT, Problem, Record, Workflow, check_records, contains_itself};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Results of agents can be long.
pub const MAX_RUN: usize = 16 << 20;

pub fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/projects/{id}/workflows", get(workflows).post(create_workflow))
        .route("/api/v1/projects/{id}/agents", post(create_agent))
        .route("/api/v1/projects/{id}/agents/{agent}", put(update_agent).delete(delete_agent))
        .route("/api/v1/workflows/{id}", get(workflow).put(update_workflow).delete(delete_workflow))
        .route("/api/v1/workflows/{id}/versions", get(versions))
        .route("/api/v1/workflows/{id}/versions/{version}", get(version))
        .route("/api/v1/workflows/{id}/runs", get(runs).post(runners::start))
        .route(
            "/api/v1/runs/{id}",
            get(run).put(save_run).delete(delete_run).layer(DefaultBodyLimit::max(MAX_RUN)),
        )
}

/// A workflow in a project that the caller may see.
pub async fn open_workflow(app: &App, caller: &Caller, id: Uuid) -> ApiResult<(SavedWorkflow, OpenProject)> {
    let workflow = app.store.workflow(id).await?.ok_or(ApiError::NotFound)?;
    let open = open_project(app, caller, workflow.project_id).await?;
    Ok((workflow, open))
}

pub async fn work_workflow(app: &App, caller: &Caller, id: Uuid) -> ApiResult<(SavedWorkflow, OpenProject)> {
    let found = open_workflow(app, caller, id).await?;
    allowed(found.1.work)?;
    Ok(found)
}

async fn work_project(app: &App, caller: &Caller, id: Uuid) -> ApiResult<()> {
    allowed(open_project(app, caller, id).await?.work)
}

#[derive(Serialize)]
struct Workflows {
    project: Named,
    /// Whether the caller may change and run them.
    work: bool,
    /// This server knows [`persuader_workflows::ProjectAccess`]; clients do not offer it without the key.
    project_access: bool,
    /// Those that may run the workflows of the project; clients of older servers find no key.
    runners: Vec<Runner>,
    /// The computers of the caller that work off runs, too; clients of older servers find no key.
    computers: Vec<Runner>,
    agents: Vec<WorkflowAgent>,
    workflows: Vec<SavedWorkflow>,
    /// Clients of older servers find no key.
    schedules: Vec<ScheduleView>,
}

async fn workflows(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Workflows>> {
    let open = open_project(&app, &caller, id).await?;
    Ok(Json(Workflows {
        agents: app.store.workflow_agents(id).await?,
        workflows: app.store.workflows(id).await?,
        schedules: schedules::of_project(&app, id).await?,
        runners: app.store.project_runners(id).await?,
        computers: app.store.computers(caller.user.id).await?,
        project: Named { id, name: open.project.name },
        work: open.work,
        project_access: true,
    }))
}

/// In English: clients check with the same rules before they send, so people hardly ever see them.
pub fn issues(problems: Vec<Problem>) -> impl Iterator<Item = Issue> {
    problems.into_iter().map(|Problem { at, code, about }| {
        let about = if about.is_empty() { about } else { format!(" ({about})") };
        Issue { path: format!("definition/{at}"), message: format!("{}{about}", code.message()) }
    })
}

/// Refuses to delete what a workflow still has as a step.
fn unused(workflows: Vec<SavedWorkflow>, uses: impl Fn(&Workflow) -> bool) -> ApiResult<()> {
    let users = workflows.into_iter().filter(|workflow| uses(&workflow.definition));
    invalid(users.map(|workflow| Issue { path: "used_by".into(), message: workflow.name }).collect())
}

// Agents

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewAgent {
    name: String,
    #[serde(default)]
    description: String,
    definition: Agent,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentChange {
    name: String,
    #[serde(default)]
    description: String,
    definition: Agent,
    version: i64,
}

fn check_agent(name: &str, description: &str, definition: &Agent) -> ApiResult<()> {
    let mut found = check_names(name, description);
    found.extend(issues(definition.faults()));
    invalid(found)
}

async fn create_agent(
    State(app): State<App>,
    Active(caller): Active,
    Path(project): Path<Uuid>,
    Json(new): Json<NewAgent>,
) -> ApiResult<(StatusCode, Json<Created>)> {
    work_project(&app, &caller, project).await?;
    let (name, description) = (new.name.trim(), new.description.trim());
    check_agent(name, description, &new.definition)?;
    Ok(created(app.store.create_workflow_agent(project, name, description, &new.definition).await?))
}

async fn update_agent(
    State(app): State<App>,
    Active(caller): Active,
    Path((project, id)): Path<(Uuid, Uuid)>,
    Json(change): Json<AgentChange>,
) -> ApiResult<StatusCode> {
    work_project(&app, &caller, project).await?;
    let (name, description) = (change.name.trim(), change.description.trim());
    check_agent(name, description, &change.definition)?;
    app.store
        .update_workflow_agent(project, id, change.version, name, description, &change.definition)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_agent(
    State(app): State<App>,
    Active(caller): Active,
    Path((project, id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    work_project(&app, &caller, project).await?;
    unused(app.store.workflows(project).await?, |workflow| workflow.agents().contains(&id))?;
    app.store.delete_workflow_agent(project, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// Workflows

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewWorkflow {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    definition: Workflow,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkflowChange {
    name: String,
    #[serde(default)]
    description: String,
    definition: Workflow,
    /// The one that was changed.
    version: i64,
}

/// `id` is None for a new one. What is still missing for a run does not matter here.
async fn check_workflow(
    app: &App,
    project: Uuid,
    id: Option<Uuid>,
    name: &str,
    description: &str,
    definition: &Workflow,
) -> ApiResult<()> {
    let mut found = check_names(name, description);
    found.extend(issues(definition.faults()));
    let issue = |message: &str| Issue { path: "definition/".into(), message: message.into() };

    let agents: HashSet<_> =
        app.store.workflow_agents(project).await?.into_iter().map(|agent| agent.id).collect();
    if !definition.agents().is_subset(&agents) {
        found.push(issue("An agent is not in the project."));
    }
    let others = app.store.workflows(project).await?.into_iter();
    let mut uses: HashMap<_, _> =
        others.map(|workflow| (workflow.id, workflow.definition.workflows())).collect();
    let used = definition.workflows();
    if !used.iter().all(|id| uses.contains_key(id)) {
        found.push(issue("A workflow is not in the project."));
    }
    if let Some(id) = id {
        uses.insert(id, used);
        if contains_itself(id, &uses) {
            found.push(issue("The workflow would run inside of itself."));
        }
    }
    invalid(found)
}

async fn create_workflow(
    State(app): State<App>,
    Active(caller): Active,
    Path(project): Path<Uuid>,
    Json(new): Json<NewWorkflow>,
) -> ApiResult<(StatusCode, Json<Created>)> {
    work_project(&app, &caller, project).await?;
    let (name, description) = (new.name.trim(), new.description.trim());
    check_workflow(&app, project, None, name, description, &new.definition).await?;
    let author = caller.user.id;
    Ok(created(app.store.create_workflow(project, author, name, description, &new.definition).await?))
}

#[derive(Serialize)]
struct WorkflowView {
    #[serde(flatten)]
    workflow: SavedWorkflow,
    project: Named,
    work: bool,
}

async fn workflow(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<WorkflowView>> {
    let (workflow, open) = open_workflow(&app, &caller, id).await?;
    let project = Named { id: open.project.id, name: open.project.name };
    Ok(Json(WorkflowView { workflow, project, work: open.work }))
}

async fn update_workflow(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(change): Json<WorkflowChange>,
) -> ApiResult<StatusCode> {
    let (_, open) = work_workflow(&app, &caller, id).await?;
    let (name, description) = (change.name.trim(), change.description.trim());
    check_workflow(&app, open.project.id, Some(id), name, description, &change.definition).await?;
    let author = caller.user.id;
    app.store.update_workflow(id, change.version, author, name, description, &change.definition).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_workflow(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let (_, open) = work_workflow(&app, &caller, id).await?;
    unused(app.store.workflows(open.project.id).await?, |workflow| workflow.workflows().contains(&id))?;
    app.store.delete_workflow(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn versions(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<WorkflowVersion>>> {
    open_workflow(&app, &caller, id).await?;
    Ok(Json(app.store.workflow_versions(id).await?))
}

async fn version(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, version)): Path<(Uuid, i64)>,
) -> ApiResult<Json<Workflow>> {
    open_workflow(&app, &caller, id).await?;
    Ok(Json(app.store.workflow_version(id, version).await?.ok_or(ApiError::NotFound)?))
}

// Runs

async fn runs(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Run>>> {
    open_workflow(&app, &caller, id).await?;
    Ok(Json(app.store.runs(id).await?))
}

#[derive(Serialize)]
struct RunView {
    #[serde(flatten)]
    run: Run,
    records: Vec<Record>,
}

async fn run(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<RunView>> {
    let run = app.store.run(id).await?.ok_or(ApiError::NotFound)?;
    open_workflow(&app, &caller, run.workflow_id).await?;
    Ok(Json(RunView { records: app.store.run_records(id).await?, run }))
}

/// The whole run each time, so that a tool that was offline only has to send the last state.
async fn save_run(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(draft): Json<RunDraft>,
) -> ApiResult<StatusCode> {
    work_workflow(&app, &caller, draft.workflow_id).await?;
    // Only the runner writes to it.
    allowed(!app.store.is_job(id).await?)?;
    check_run(&app, &draft).await?;
    app.store.save_run(id, caller.user.id, &draft).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn check_run(app: &App, draft: &RunDraft) -> ApiResult<()> {
    let mut found: Vec<_> = issues(check_records(&draft.records)).collect();
    if draft.task.chars().count() > MAX_TEXT {
        found.push(Issue { path: "task".into(), message: "The text is too long.".into() });
    }
    if app.store.workflow_version(draft.workflow_id, draft.workflow_version).await?.is_none() {
        found.push(Issue { path: "workflow_version".into(), message: "There is no such version.".into() });
    }
    invalid(found)
}

/// Whoever started it, or a lead of the project.
async fn delete_run(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let run = app.store.run(id).await?.ok_or(ApiError::NotFound)?;
    let (_, open) = open_workflow(&app, &caller, run.workflow_id).await?;
    allowed(open.manage || open.work && run.user_id == Some(caller.user.id))?;
    app.store.delete_run(id).await?;
    Ok(StatusCode::NO_CONTENT)
}
