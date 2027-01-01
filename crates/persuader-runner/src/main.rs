//! Works off runs of workflows for a persuader-server, also while the computers of its users are off.
//!
//! How it speaks with the server and works off a run is in `claims/` of the crate persuader-runs. `home.rs` says what its
//! agents can reach, `checkout.rs` brings the files of a project and takes the result to a branch. The runner keeps nothing: the server has all of a run, so another runner can go on with it.

mod checkout;
mod home;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use checkout::Repositories;
use clap::Parser;
use home::KEY;
use persuader_client::Server;
use persuader_runs::claims::{self, Claimed, Failure, Place, Work};
use persuader_runs::engine::{Boxed, Plan};
use persuader_workflows::McpServer;
use serde_json::json;
use std::collections::HashMap;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;
use url::Url;
use uuid::Uuid;

/// Works off runs of agent workflows for a persuader-server. An administrator creates the runner there and gets its key,
/// which belongs into the environment variable PERSUADER_RUNNER_KEY or a file `.env`.
#[derive(Debug, Clone, Parser)]
#[command(version)]
pub struct Options {
    /// Address of the server. It must start with https://, except for one on this computer.
    #[arg(long, env = "PERSUADER_RUNNER_SERVER")]
    server: String,

    /// Folder of the runner. What you set up is in `agent/` inside of it: `.persuader.conf.json` and `models.json` with
    /// the model, as for persuader, `mcp-servers.json` with the MCP servers that agents may use, and
    /// `repositories.json` with the Git repositories of projects.
    #[arg(long, env = "PERSUADER_RUNNER_DATA_DIR", default_value = "runner-data")]
    data_dir: PathBuf,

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
    /// With the key.
    server: Arc<Server>,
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
    let agent: home::Agent = Arc::new(|_, options| options.into());

    let (stop, stopping) = watch::channel(false);
    tokio::spawn(async move {
        interrupted().await;
        tracing::info!("stopping; the server gives the open runs to another runner");
        let _ = stop.send(true);
    });
    tracing::info!("runner {} for {url}", env!("CARGO_PKG_VERSION"));
    let parallel = options.parallel;
    let server = Arc::new(Server::new(url, Some(key), None));
    claims::serve(Arc::new(Runner { options, server, servers, repositories, agent }), parallel, stopping)
        .await;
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

impl Work for Runner {
    fn url(&self) -> &Url {
        &self.server.url
    }

    fn claim(&self) -> Boxed<Result<Option<Claimed>, Failure>> {
        let names: HashMap<_, _> =
            self.repositories.iter().map(|(project, it)| (project, it.shown())).collect();
        let request = json!({ "version": env!("CARGO_PKG_VERSION"), "repositories": names });
        let server = Arc::clone(&self.server);
        Box::pin(async move { claims::claim(&server, "runner/claim", &request).await })
    }

    fn check(&self, plan: &Plan) -> Result<()> {
        home::check_servers(plan, &self.servers)
    }

    fn replaces(&self, model: &str) -> bool {
        !self.options.models.iter().any(|allowed| allowed == model)
    }

    fn max_cost(&self) -> Option<f64> {
        self.options.max_cost
    }

    fn prepare(self: Arc<Self>, claimed: &Claimed, server: Server) -> Boxed<Result<Arc<dyn Place>>> {
        let claimed = claimed.clone();
        Box::pin(async move {
            let home = home::Home::create(&self, &claimed, server).await?;
            Ok(Arc::new(home::Given(Arc::new(home))) as Arc<dyn Place>)
        })
    }

    fn clear(&self, run: Uuid) {
        home::remove(&self.options.runs_dir().join(run.to_string()));
    }
}
