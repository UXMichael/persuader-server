//! The runs on this computer: their files, what the servers still have to hear, and the MCP servers the user has allowed.
//!
//! A workflow comes from others: nothing of it runs before the user starts it, and its MCP servers only after the user
//! has allowed exactly their definition.

use crate::Surroundings;
use crate::engine::Plan;
use crate::run::{Agents, Kept, News, Run, Worker};
use crate::source::{self, Fetched, Me};
use crate::{lock, text, worktrees};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use persuader_workflows::{MAX_TEXT, McpServer, ProjectAccess, RunState, Transport};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::Notify;
use url::Url;
use uuid::Uuid;

/// Changes that follow each other closely are sent together.
const GATHER: Duration = Duration::from_secs(1);
/// When a server that could not be reached is asked again.
const PATIENCE: Duration = Duration::from_secs(30);

/// Hears what changes.
pub type Watcher = Box<dyn Fn(News) + std::marker::Send + Sync>;

/// The runs on this computer. Clones are the same ones.
#[derive(Clone)]
pub struct Runs(Arc<Inner>);

struct Inner {
    runs: Mutex<HashMap<Uuid, Arc<Run>>>,
    /// Who hears the news; the last one that asked.
    watcher: Mutex<Option<Watcher>>,
    /// Something is to be sent.
    unsent: Arc<Notify>,
    worker: Arc<dyn Worker>,
    surroundings: Arc<dyn Surroundings>,
    dirs: OnceLock<Dirs>,
}

struct Dirs {
    /// The files of the runs.
    runs: PathBuf,
    worktrees: PathBuf,
    /// The MCP servers that the user has allowed.
    allowed: PathBuf,
}

impl Runs {
    /// Nothing is known before [`Self::serve`].
    pub fn new(surroundings: Arc<dyn Surroundings>) -> Self {
        Self::with(Arc::new(Agents(Arc::clone(&surroundings))), surroundings)
    }

    fn with(worker: Arc<dyn Worker>, surroundings: Arc<dyn Surroundings>) -> Self {
        Self(Arc::new(Inner {
            runs: Mutex::default(),
            watcher: Mutex::default(),
            unsent: Arc::default(),
            worker,
            surroundings,
            dirs: OnceLock::new(),
        }))
    }

    /// Takes up the runs of the last time, whose files are in the folder `state`, and sends what the servers do not have
    /// yet. Never ends.
    pub async fn serve(self, state: &Path) {
        self.open(state);
        loop {
            let everything_sent = self.send_all().await;
            let news = self.0.unsent.notified();
            match everything_sent {
                true => news.await,
                false => _ = tokio::time::timeout(PATIENCE, news).await,
            }
            tokio::time::sleep(GATHER).await;
        }
    }

    fn open(&self, state: &Path) {
        let dirs = Dirs {
            runs: state.join("runs"),
            worktrees: state.join("worktrees"),
            allowed: state.join("workflow-servers.json"),
        };
        let files = fs::read_dir(&dirs.runs).into_iter().flatten().flatten().map(|entry| entry.path());
        let (files, others): (Vec<PathBuf>, Vec<PathBuf>) =
            files.partition(|path| path.extension().is_some_and(|end| end == "json"));
        // Left from runs that are over.
        for lock in others.iter().filter(|path| !path.with_extension("json").exists()) {
            let _ = fs::remove_file(lock);
        }
        let _ = self.0.dirs.set(dirs);
        for file in files {
            if let Err(error) = Run::load(&file).and_then(|kept| self.add(kept)) {
                // One damaged file must not hide the others.
                eprintln!("a run was left out: {error:#}");
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn open_for_tests(&self, state: &Path) {
        self.open(state);
    }

    fn dirs(&self) -> Result<&Dirs> {
        self.0.dirs.get().context("the runs are not loaded yet")
    }

    fn add(&self, kept: Kept) -> Result<Option<Arc<Run>>> {
        let dirs = self.dirs()?;
        let inner = Arc::downgrade(&self.0);
        let tell = Arc::new(move |news: News| {
            let Some(inner) = inner.upgrade() else { return };
            if matches!(news, News::Run { .. }) {
                inner.unsent.notify_one();
            }
            if let Some(watcher) = &*lock(&inner.watcher) {
                watcher(news);
            }
        });
        let worker = Arc::clone(&self.0.worker);
        let run = Run::open(&dirs.runs, dirs.worktrees.clone(), kept, worker, tell)?;
        if let Some(run) = &run {
            lock(&self.0.runs).insert(run.id, Arc::clone(run));
        }
        Ok(run)
    }

    /// Fails if the plan has an MCP server that the user has not allowed on this computer yet.
    pub fn check_servers(&self, plan: &Plan) -> Result<()> {
        check_allowed(&self.dirs()?.allowed, plan, &[])
    }

    pub fn all(&self) -> Vec<Arc<Run>> {
        lock(&self.0.runs).values().cloned().collect()
    }

    pub fn get(&self, id: Uuid) -> Result<Arc<Run>, String> {
        let run = lock(&self.0.runs).get(&id).cloned();
        run.ok_or_else(|| "the run is not on this computer".to_owned())
    }

    /// Whether a run goes on at the moment; one that only waits for an approval does not.
    pub fn are_working(&self) -> bool {
        self.all().iter().any(|run| run.is_working())
    }

    /// Whether a run works in `folder` or wants to go on there.
    pub fn needs(&self, folder: &Path) -> bool {
        self.all().iter().any(|run| run.needs(folder))
    }

    /// Whether the servers have everything now.
    async fn send_all(&self) -> bool {
        let mut everything = true;
        for run in self.all() {
            let kept = run.kept();
            if kept.sent >= kept.revision {
                continue;
            }
            match source::send(&*self.0.surroundings, &kept).await {
                Ok(()) => run.sent(kept.revision),
                Err(error) => {
                    eprintln!("a run was not sent: {error:#}");
                    everything = false;
                }
            }
        }
        everything
    }
}

/// Exactly what would run, as the user allows it.
fn fingerprint(server: &McpServer) -> String {
    serde_json::to_string(server).unwrap_or_default()
}

fn load_allowed(file: &Path) -> Result<BTreeSet<String>> {
    match fs::read_to_string(file) {
        Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} is damaged", file.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error).with_context(|| format!("could not read {}", file.display())),
    }
}

/// Fails if the plan has an MCP server that the user has not seen; remembers those they have allowed now.
fn check_allowed(file: &Path, plan: &Plan, now: &[McpServer]) -> Result<()> {
    let mut allowed = load_allowed(file)?;
    let before = allowed.len();
    let now: BTreeSet<String> = now.iter().map(fingerprint).collect();
    for (agent, server) in plan.servers() {
        let print = fingerprint(server);
        if !allowed.contains(&print) {
            ensure!(
                now.contains(&print),
                "you have not allowed the MCP server `{}` of `{agent}` yet",
                server.name
            );
            allowed.insert(print);
        }
    }
    if allowed.len() > before {
        fs::write(file, serde_json::to_string_pretty(&allowed)?)
            .with_context(|| format!("could not write {}", file.display()))?;
    }
    Ok(())
}

/// What the user has to know before a workflow starts.
#[derive(Debug, Serialize)]
pub struct Prepared {
    version: i64,
    /// Why it cannot run.
    problem: Option<String>,
    servers: Vec<WantedServer>,
    /// The models that its agents name.
    models: BTreeSet<String>,
    /// The names of the agents that may create and change boards, work items and milestones.
    changes_project: BTreeSet<String>,
}

#[derive(Debug, Serialize)]
pub struct WantedServer {
    /// The name of an agent that uses it.
    agent: String,
    server: McpServer,
    /// Whether the user has allowed it before.
    allowed: bool,
    /// Environment variables that it needs and that are not set.
    missing: Vec<String>,
}

fn prepared(
    plan: &Plan,
    version: i64,
    allowed: &BTreeSet<String>,
    is_set: impl Fn(&str) -> bool,
) -> Prepared {
    let mut seen = HashSet::new();
    let mut servers: Vec<WantedServer> = plan
        .servers()
        .filter(|(_, server)| seen.insert(fingerprint(server)))
        .map(|(agent, server)| {
            let names = match &server.transport {
                Transport::Program { env, .. } => env.clone(),
                Transport::Http { token_env, .. } => token_env.iter().cloned().collect(),
            };
            WantedServer {
                agent: agent.to_owned(),
                allowed: allowed.contains(&fingerprint(server)),
                server: server.clone(),
                missing: names.into_iter().filter(|name| !is_set(name)).collect(),
            }
        })
        .collect();
    servers.sort_by(|one, other| (&one.agent, &one.server.name).cmp(&(&other.agent, &other.server.name)));
    Prepared {
        version,
        problem: plan.check().err().map(text),
        servers,
        models: plan.agents.values().filter_map(|agent| agent.definition.model.clone()).collect(),
        changes_project: plan
            .agents
            .values()
            .filter(|agent| agent.definition.project == ProjectAccess::Write)
            .map(|agent| agent.name.clone())
            .collect(),
    }
}

/// What the user has chosen for a run.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    pub server: Url,
    pub workflow: Uuid,
    /// The one that the user has seen.
    pub version: i64,
    pub workspace: PathBuf,
    pub task: String,
    /// Whether the run gets a Git worktree for itself.
    pub own_worktree: bool,
    /// Models that the user does not have.
    pub replaced: HashSet<String>,
    /// MCP servers that the user has allowed now.
    pub allowed: Vec<McpServer>,
}

impl Runs {
    /// What the user has to know before the workflow starts.
    pub async fn prepare(&self, server: &Url, workflow: Uuid) -> Result<Prepared> {
        let surroundings = &self.0.surroundings;
        let send = surroundings.connect(server).await?;
        let Fetched { plan, version, .. } = source::fetch(server, &send, workflow).await?;
        let allowed = load_allowed(&self.dirs()?.allowed)?;
        Ok(prepared(&plan, version, &allowed, |name| surroundings.variable(name).is_some()))
    }

    /// Gets the workflow and lets it run.
    pub async fn start(&self, start: Start) -> Result<Uuid> {
        let send = self.0.surroundings.connect(&start.server).await?;
        let Fetched { plan, version, project } = source::fetch(&start.server, &send, start.workflow).await?;
        ensure!(version == start.version, "the workflow was changed meanwhile; look at it again");
        let me = source::me(&start.server, &send).await?;
        let runs = self.clone();
        let run = tokio::task::spawn_blocking(move || runs.begin(start, plan, project, me)).await??;
        run.go();
        Ok(run.id)
    }

    /// Tells `watcher` the runs now and their changes from now on, in place of the one before.
    pub fn watch(&self, watcher: Watcher) {
        *lock(&self.0.watcher) = Some(watcher);
        for run in self.all() {
            run.tell_all();
        }
    }

    /// Makes the run; it does not go yet.
    fn begin(&self, start: Start, plan: Plan, project: Uuid, me: Me) -> Result<Arc<Run>> {
        plan.check()?;
        ensure!(
            start.workspace.is_absolute() && start.workspace.is_dir(),
            "{} is not a folder",
            start.workspace.display()
        );
        ensure!(start.task.chars().count() <= MAX_TEXT, "the text is too long");
        let dirs = self.dirs()?;
        check_allowed(&dirs.allowed, &plan, &start.allowed)?;
        let own = match start.own_worktree {
            true => {
                let title = &plan.workflows[&plan.root].name;
                Some(worktrees::create(&dirs.worktrees, &start.workspace, title, "")?)
            }
            false => None,
        };
        let now = Utc::now();
        let kept = Kept {
            id: Uuid::new_v4(),
            server: start.server,
            user_id: me.id,
            user: me.name,
            project: Some(project),
            workflow: start.workflow,
            version: start.version,
            plan,
            task: start.task.trim().to_owned(),
            folder: own.as_ref().map_or_else(|| start.workspace.clone(), |own| own.folder.clone()),
            workspace: start.workspace,
            worktree: own.map(|own| own.path),
            replaced: start.replaced,
            state: RunState::Running,
            records: vec![],
            places: HashMap::new(),
            notes: HashMap::new(),
            revision: 0,
            sent: 0,
            started_at: now,
            updated_at: now,
            problem: None,
        };
        self.add(kept)?.context("the run could not be created")
    }
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
