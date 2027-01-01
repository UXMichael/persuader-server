//! The computer of a user as a runner for this user alone: it works off the runs that they have started for just this
//! computer, for example in a browser on the way. The workbench does so in the background.
//!
//! The agents work like those of runs that were started here: with the config, models and rules of the user, in the
//! workspace that belongs to the project. In a Git repository each run has a worktree and a branch of its own, which the
//! user reviews; nothing is merged or pushed. Their questions go to the user on the server, wherever they are.

use super::{Claimed, Failure, Place, Work, claim};
use crate::engine::{Boxed, Plan};
use crate::worktrees::{self, Worktree, git_line};
use crate::{Runs, Surroundings, tools};
use anyhow::{Context, Result, ensure};
use persuader_agent::{ClientInfo, Launch};
use persuader_client::Server;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use url::Url;
use uuid::Uuid;

/// Reads the server as it is now: the user may have signed in again.
pub type Connect = Arc<dyn Fn(&Url) -> Result<Server> + std::marker::Send + Sync>;
/// The workspace that belongs to a project of the server.
pub type WorkspaceOf = Arc<dyn Fn(&Url, Uuid) -> Option<PathBuf> + std::marker::Send + Sync>;

pub struct Computer {
    /// The one that gives the runs.
    pub url: Url,
    /// Stays the same as long as the program is installed.
    pub id: Uuid,
    /// How the user finds it in a list.
    pub name: String,
    pub version: &'static str,
    pub connect: Connect,
    pub workspace: WorkspaceOf,
    pub surroundings: Arc<dyn Surroundings>,
    /// Know which MCP servers the user has allowed here.
    pub runs: Runs,
    /// The folder of the program for what it has to remember.
    pub state: PathBuf,
    /// How many runs it works at right now, for whoever wants to close the program.
    pub working: Arc<AtomicUsize>,
}

/// Counts a run as long as it is there.
struct Busy(Arc<AtomicUsize>);

impl Busy {
    fn new(working: &Arc<AtomicUsize>) -> Self {
        working.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(working))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The worktree of a run, which stays until the run is over.
#[derive(Debug, Serialize, Deserialize)]
struct Remembered {
    workspace: PathBuf,
    worktree: PathBuf,
}

impl Computer {
    fn folder(&self) -> PathBuf {
        self.state.join("computer-runs")
    }

    fn open(&self, claimed: &Claimed, server: Server) -> Result<Desk> {
        let home = self.folder().join(claimed.id.to_string());
        fs::create_dir_all(&home).with_context(|| format!("could not create {}", home.display()))?;
        let note = home.join("worktree.json");
        let worktrees = self.state.join("worktrees");
        let workspace = (self.workspace)(&self.url, claimed.project_id).filter(|folder| folder.is_dir());
        let (workspace, worktree) = match workspace {
            // Without one there are no files for the agents, but the project on the server.
            None => {
                ensure!(claimed.branch.is_none(), "the workspace of the project is gone");
                (None, None)
            }
            Some(now) => match fs::read_to_string(&note) {
                Ok(text) => {
                    let Remembered { workspace, worktree } = serde_json::from_str(&text)
                        .with_context(|| format!("{} is damaged", note.display()))?;
                    let found = worktrees::find(&worktrees, &workspace, &worktree);
                    (Some(workspace), Some(found.context("the worktree of the run is gone")?))
                }
                // Not a repository: then the agents work in the folder itself, one after another.
                Err(_) if git_line(&now, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err() => {
                    (Some(now), None)
                }
                Err(_) => {
                    let worktree = worktrees::create(&worktrees, &now, &claimed.workflow_name(), "")?;
                    let remembered = Remembered { workspace: now.clone(), worktree: worktree.path.clone() };
                    fs::write(&note, serde_json::to_string(&remembered)?)
                        .context("could not note the worktree")?;
                    (Some(now), Some(worktree))
                }
            },
        };
        let begin = worktree.as_ref().and_then(|own| git_line(&own.path, &["rev-parse", "HEAD"]).ok());
        let surroundings = Here {
            inner: Arc::clone(&self.surroundings),
            server: Arc::new(server),
            has_files: workspace.is_some(),
        };
        let nowhere = home.join("folder");
        if workspace.is_none() {
            fs::create_dir_all(&nowhere).context("could not create the folder of the run")?;
        }
        let workspace = workspace.unwrap_or(nowhere);
        let is_known = claimed.branch.is_some();
        Ok(Desk {
            home,
            workspace,
            worktree,
            worktrees,
            begin,
            is_known,
            surroundings: Arc::new(surroundings),
            _busy: Busy::new(&self.working),
        })
    }
}

impl Work for Computer {
    fn url(&self) -> &Url {
        &self.url
    }

    fn claim(&self) -> Boxed<Result<Option<Claimed>, Failure>> {
        let (connect, url) = (Arc::clone(&self.connect), self.url.clone());
        let path = format!("computers/{}/claim", self.id);
        let request = json!({ "name": self.name, "version": self.version });
        Box::pin(async move {
            // Reading the keychain may wait for the user.
            let server = tokio::task::spawn_blocking(move || connect(&url)).await;
            let server = server.map_err(anyhow::Error::from).and_then(|server| server);
            let server = server.map_err(Failure::Unreachable)?;
            if server.token.is_none() {
                return Err(Failure::Lost);
            }
            claim(&server, &path, &request).await
        })
    }

    fn check(&self, plan: &Plan) -> Result<()> {
        self.runs
            .check_servers(plan)
            .context("start the workflow once in the workbench on this computer to allow it")
    }

    /// The config of the user has the keys for all of them, or the step says what is missing.
    fn replaces(&self, _: &str) -> bool {
        false
    }

    fn max_cost(&self) -> Option<f64> {
        None
    }

    fn prepare(self: Arc<Self>, claimed: &Claimed, server: Server) -> Boxed<Result<Arc<dyn Place>>> {
        let claimed = claimed.clone();
        Box::pin(async move {
            let desk = tokio::task::spawn_blocking(move || self.open(&claimed, server)).await;
            Ok(Arc::new(desk.context("the work was interrupted")??) as Arc<dyn Place>)
        })
    }

    /// Nothing: a worktree may have been made, and it is noted.
    fn clear(&self, _: Uuid) {}
}

struct Desk {
    /// The files about the run.
    home: PathBuf,
    workspace: PathBuf,
    worktree: Option<Worktree>,
    worktrees: PathBuf,
    /// The commit of the worktree when this part of the run began.
    begin: Option<String>,
    /// The server knows the branch.
    is_known: bool,
    surroundings: Arc<Here>,
    _busy: Busy,
}

impl Place for Desk {
    fn surroundings(&self) -> Arc<dyn Surroundings> {
        Arc::clone(&self.surroundings) as Arc<dyn Surroundings>
    }

    fn workspace(&self) -> PathBuf {
        self.workspace.clone()
    }

    fn folder(&self) -> PathBuf {
        self.worktree.as_ref().map_or_else(|| self.workspace.clone(), |own| own.folder.clone())
    }

    fn worktree(&self) -> Option<PathBuf> {
        self.worktree.as_ref().map(|own| own.path.clone())
    }

    fn runs(&self) -> PathBuf {
        self.home.join("run")
    }

    fn worktrees(&self) -> PathBuf {
        self.worktrees.clone()
    }

    /// The commits are in the repository of the user already.
    fn push(&self) -> Boxed<Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn branch(&self) -> Option<(String, String)> {
        let own = self.worktree.as_ref()?;
        let now = git_line(&own.path, &["rev-parse", "HEAD"]).ok();
        let has_commits = self.is_known || now != self.begin;
        let name = self.workspace.file_name()?.to_string_lossy().into_owned();
        has_commits.then_some((name, own.branch.clone()?))
    }

    fn leave(&self, over: bool) {
        // The server has the run; only the worktree is missing there.
        let _ = fs::remove_dir_all(self.runs());
        if !over {
            return;
        }
        if let Some(own) = &self.worktree {
            // A worktree without uncommitted work can go. Its branch stays if it has commits.
            let state = worktrees::state(&self.workspace, own).ok().filter(|state| state.is_clean());
            if let Some(state) = state {
                let _ = worktrees::remove(&self.workspace, own, state.token());
            }
        }
        let _ = fs::remove_dir_all(&self.home);
    }
}

/// What the program gives its own runs, but with the access to the project that belongs to the run.
struct Here {
    inner: Arc<dyn Surroundings>,
    server: Arc<Server>,
    has_files: bool,
}

impl Surroundings for Here {
    fn client_info(&self) -> ClientInfo {
        self.inner.client_info()
    }

    fn agent(&self, folder: &Path) -> Launch {
        match self.inner.agent(folder) {
            Launch::Here(mut options) if !self.has_files => {
                // There is only an empty folder, and the user is not where a command would run.
                (options.tools.files, options.tools.commands) = (false, false);
                Launch::Here(options)
            }
            launch => launch,
        }
    }

    fn other_folders(&self, workspace: &Path) -> Result<Vec<PathBuf>, String> {
        if self.has_files { self.inner.other_folders(workspace) } else { Ok(vec![]) }
    }

    fn variable(&self, name: &str) -> Option<String> {
        self.inner.variable(name)
    }

    fn connect(&self, _: &Url) -> Boxed<Result<tools::Send>> {
        let send = tools::send_to(Arc::clone(&self.server));
        Box::pin(async move { Ok(send) })
    }
}
