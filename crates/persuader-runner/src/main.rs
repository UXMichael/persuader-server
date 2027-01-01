//! Works off runs of workflows for a persuader-server, also while the computers of its users are off.
//!
//! `server.rs` speaks with the server, `job.rs` works off one run with the crate persuader-runs, `home.rs` says what its
//! agents can reach, `checkout.rs` brings the files of a project and takes the result to a branch. The runner keeps nothing: the server has all of a run, so another runner can go on with it.

mod checkout;
mod home;
mod job;
mod server;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use checkout::Repositories;
use clap::Parser;
use home::KEY;
use persuader_workflows::McpServer;
use server::Failure;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use url::Url;

/// How often the server is asked for work.
const ASK: Duration = Duration::from_secs(5);
/// After it did not answer, or does not know the key.
const PATIENCE: Duration = Duration::from_secs(30);

/// Works off runs of agent workflows for a persuader-server. An administrator creates the runner there and gets its key,
/// which belongs into the environment variable PERSUADER_RUNNER_KEY or a file `.env`.
#[derive(Debug, Clone, Parser)]
#[command(version)]
pub struct Options {
    /// Address of the server. It must start with https://, except for one on this computer.
    #[arg(long, env = "PERSUADER_RUNNER_SERVER")]
    server: String,

    /// Folder of the runner. What you set up is in `agent/` inside of it: `.persuader.conf.json` and `models.json` with
    /// the model, as for persuader itself, `mcp-servers.json` with the MCP servers that agents may use, and
    /// `repositories.json` with the Git repositories of projects.
    #[arg(long, env = "PERSUADER_RUNNER_DATA_DIR", default_value = "runner-data")]
    data_dir: PathBuf,

    /// The agent [default: `persuader` next to this program, or the one on the PATH].
    #[arg(long, env = "PERSUADER_RUNNER_AGENT")]
    persuader: Option<PathBuf>,

    /// How many runs it works off at the same time. A run that waits for an answer to an agent counts, one that waits
    /// for an approval does not.
    #[arg(long, env = "PERSUADER_RUNNER_PARALLEL", default_value_t = 4)]
    parallel: usize,

    /// Models that agents may choose, separated by commas. All others are replaced by the model of the config.
    #[arg(long, env = "PERSUADER_RUNNER_MODELS", value_delimiter = ',')]
    models: Vec<String>,

    /// Costs in US dollars at which a run stops, as far as the prices are known. Counted after each step.
    #[arg(long, env = "PERSUADER_RUNNER_MAX_COST")]
    max_cost: Option<f64>,

    /// Let agents read web pages, each after the user has allowed it. They then also reach the network of this computer.
    #[arg(long, env = "PERSUADER_RUNNER_FETCH", value_name = "BOOL", default_value_t = false,
          action = clap::ArgAction::Set)]
    fetch: bool,
}

impl Options {
    fn runs_dir(&self) -> PathBuf {
        self.data_dir.join("runs")
    }

    fn agent_dir(&self) -> PathBuf {
        self.data_dir.join("agent")
    }
}

/// What all runs share.
struct Runner {
    options: Options,
    url: Url,
    servers: Vec<McpServer>,
    repositories: Repositories,
    agent: home::Agent,
}

#[tokio::main]
async fn main() -> Result<()> {
    match dotenvy::dotenv() {
        Err(error) if !error.not_found() => return Err(error).context("could not read the .env file"),
        _ => {}
    }
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,rmcp=warn"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    let mut options = Options::parse();
    let key = std::env::var(KEY).unwrap_or_default().trim().to_owned();
    ensure!(!key.is_empty(), "set {KEY} to the key of the runner, which an administrator gets on the server");
    ensure!(options.parallel > 0, "--parallel must be at least 1");
    let url = persuader_client::server_url(&options.server)?;

    fs::create_dir_all(options.agent_dir())
        .with_context(|| format!("could not create {}", options.agent_dir().display()))?;
    // Agents work in other folders.
    options.data_dir = std::path::absolute(&options.data_dir)?;
    let lock = File::create(options.data_dir.join("runner.lock")).context("could not write runner.lock")?;
    ensure!(lock.try_lock().is_ok(), "another runner works in {}", options.data_dir.display());
    // Left by one that was killed. The server gives these runs to somebody else.
    if options.runs_dir().exists() {
        fs::remove_dir_all(options.runs_dir()).context("could not remove what earlier runs have left")?;
    }
    let servers = home::allowed_servers(&options.agent_dir().join("mcp-servers.json"))?;
    let repositories = checkout::repositories(&options.agent_dir().join("repositories.json"))?;
    let program = match &options.persuader {
        Some(path) => named_agent(path)?,
        None => persuader_agent::program(),
    };
    check_agent(&program).await?;
    let agent: home::Agent = Arc::new(move |folder| persuader_agent::command(&program, folder, None));

    let (stop, stopping) = watch::channel(false);
    tokio::spawn(async move {
        interrupted().await;
        tracing::info!("stopping; the server gives the open runs to another runner");
        let _ = stop.send(true);
    });
    tracing::info!("runner {} for {url}", env!("CARGO_PKG_VERSION"));
    serve(Arc::new(Runner { options, url, servers, repositories, agent }), &key, stopping).await;
    Ok(())
}

/// The agent as `--persuader` names it. A path counts from here, not from the folder of a run. A name alone is one on the PATH.
fn named_agent(path: &Path) -> Result<PathBuf> {
    if path.components().count() == 1 && !path.is_file() {
        return Ok(path.to_owned());
    }
    Ok(std::path::absolute(path)?)
}

async fn check_agent(program: &Path) -> Result<()> {
    let answer = tokio::process::Command::new(program).arg("--version").env_remove(KEY).output().await;
    let answer = answer.with_context(|| {
        format!(
            "could not start the agent {}. It is a program of its own, from https://github.com/UXMichael/persuader: put it \
             next to persuader-runner or on the PATH, or name it with --persuader",
            program.display()
        )
    })?;
    ensure!(answer.status.success(), "{} is no persuader", program.display());
    tracing::info!("agent: {}", String::from_utf8_lossy(&answer.stdout).trim());
    Ok(())
}

/// Ctrl+C, or the end of a service or container.
async fn interrupted() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminated) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminated.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Asks for runs until it shall stop, and then waits until all are given back.
async fn serve(runner: Arc<Runner>, key: &str, mut stopping: watch::Receiver<bool>) {
    let free = Arc::new(Semaphore::new(runner.options.parallel));
    let mut jobs = JoinSet::new();
    let mut was_fine = true;
    loop {
        while jobs.try_join_next().is_some() {}
        let next = async {
            let place = Arc::clone(&free).acquire_owned().await;
            (server::claim(&runner.url, key, &runner.repositories).await, place)
        };
        // A claim that is on its way when the runner stops has its run given back by the end of the lease.
        let (claimed, place) = tokio::select! {
            next = next => next,
            _ = stopping.wait_for(|stop| *stop) => break,
        };
        let wait = match claimed {
            Ok(Some(claimed)) => {
                was_fine = true;
                let (runner, stopping) = (Arc::clone(&runner), stopping.clone());
                jobs.spawn(async move {
                    let _place = place;
                    job::work(&runner, claimed, stopping).await;
                });
                continue;
            }
            Ok(None) => {
                if !std::mem::replace(&mut was_fine, true) {
                    tracing::info!("the server answers again");
                }
                ASK
            }
            Err(failure) => {
                if std::mem::take(&mut was_fine) {
                    match failure {
                        Failure::Lost => {
                            tracing::error!(
                                "the key is not valid, or an administrator has blocked the runner"
                            )
                        }
                        other => tracing::warn!("{other}"),
                    }
                }
                PATIENCE
            }
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            _ = stopping.wait_for(|stop| *stop) => break,
        }
    }
    while jobs.join_next().await.is_some() {}
}
