//! What the runs get from a persuader-server and bring to it.

use crate::Surroundings;
use crate::engine::{Named, Plan};
use crate::run::Kept;
use crate::tools::{self, Send};
use anyhow::{Context, Result, bail, ensure};
use persuader_workflows::{Agent, PROJECT_SERVER, ProjectAccess, Workflow};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::HashMap;
use url::Url;
use uuid::Uuid;

/// What an agent may do with the project of a run; None when it has no access.
pub(crate) async fn project_of(
    surroundings: &dyn Surroundings,
    kept: &Kept,
    agent: &Named<Agent>,
    decides: bool,
) -> Result<Option<tools::Project>> {
    let access = agent.definition.project;
    if access == ProjectAccess::None {
        return Ok(None);
    }
    ensure!(
        agent.definition.servers.iter().all(|server| server.name != PROJECT_SERVER),
        "an MCP server of `{}` has the name `{PROJECT_SERVER}`, which is that of the access to the project",
        agent.name
    );
    let id = kept.project.context("the run was started before its agents could work with the project")?;
    let send = surroundings.connect(&kept.server).await?;
    Ok(Some(tools::Project {
        id,
        agent: agent.name.clone(),
        // Who only decides where it goes on changes nothing, as with files.
        writes: access == ProjectAccess::Write && !decides,
        send,
    }))
}

/// Brings the server what it does not know of a run yet.
pub(crate) async fn send(surroundings: &dyn Surroundings, kept: &Kept) -> Result<()> {
    let send = surroundings.connect(&kept.server).await?;
    let path = format!("/api/v1/runs/{}", kept.id);
    let answer = send("PUT", path, Some(kept.draft())).await?;
    match answer.status {
        200..300 => Ok(()),
        // The workflow was deleted, and its runs with it.
        404 if kept.state.is_over() => Ok(()),
        status => bail!("{} answered with {status}", kept.server),
    }
}

async fn get<T: DeserializeOwned>(server: &Url, send: &Send, path: String) -> Result<T> {
    let answer = send("GET", path, None).await?;
    match answer.status {
        200..300 => serde_json::from_value(answer.body)
            .with_context(|| format!("{} answered with something this version does not know", server)),
        401 => bail!("the session at {} has ended; sign in again", server),
        404 => bail!("{} does not have it any more", server),
        status => bail!("{} answered with {status}", server),
    }
}

// What the server says; the pages read more of it.

#[derive(Deserialize)]
struct Id {
    id: Uuid,
}

/// The user of a server.
#[derive(Debug, Clone, Deserialize)]
pub struct Me {
    pub id: Uuid,
    pub name: String,
}

#[derive(Deserialize)]
struct Found {
    project: Id,
    work: bool,
}

#[derive(Deserialize)]
pub(crate) struct Entry<T> {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub definition: T,
    version: i64,
}

#[derive(Deserialize)]
pub(crate) struct InProject {
    pub agents: Vec<Entry<Agent>>,
    pub workflows: Vec<Entry<Workflow>>,
}

/// What the server has of a workflow.
pub struct Fetched {
    /// The workflow with all it uses.
    pub plan: Plan,
    pub version: i64,
    pub project: Uuid,
}

/// Who the user is there.
pub async fn me(server: &Url, send: &Send) -> Result<Me> {
    get(server, send, "/api/v1/me".into()).await
}

pub async fn fetch(server: &Url, send: &Send, workflow: Uuid) -> Result<Fetched> {
    let found: Found = get(server, send, format!("/api/v1/workflows/{workflow}")).await?;
    ensure!(found.work, "you may only look at this workflow");
    let all: InProject =
        get(server, send, format!("/api/v1/projects/{}/workflows", found.project.id)).await?;
    let (plan, version) = plan(all, workflow)?;
    Ok(Fetched { plan, version, project: found.project.id })
}

/// The workflow `root` with all it uses, as the server gives it to a runner: the `agents` and `workflows` of a project.
pub fn plan_of(all: Value, root: Uuid) -> Result<Plan> {
    let all = serde_json::from_value(all).context("the server sent something this version does not know")?;
    Ok(plan(all, root)?.0)
}

pub(crate) fn plan(all: InProject, root: Uuid) -> Result<(Plan, i64)> {
    let mut workflows: HashMap<Uuid, Entry<Workflow>> =
        all.workflows.into_iter().map(|entry| (entry.id, entry)).collect();
    let mut agents: HashMap<Uuid, Entry<Agent>> =
        all.agents.into_iter().map(|entry| (entry.id, entry)).collect();
    let version = workflows.get(&root).context("the workflow does not exist any more")?.version;
    let mut plan = Plan { root, workflows: HashMap::new(), agents: HashMap::new() };
    let mut open = vec![root];
    while let Some(id) = open.pop() {
        let Some(Entry { name, definition, .. }) = workflows.remove(&id) else {
            continue;
        };
        open.extend(definition.workflows());
        for agent in definition.agents() {
            if let Some(Entry { name, definition, .. }) = agents.remove(&agent) {
                plan.agents.insert(agent, Named { name, definition });
            }
        }
        plan.workflows.insert(id, Named { name, definition });
    }
    Ok((plan, version))
}
