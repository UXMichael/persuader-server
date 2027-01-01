//! Where the agents of one run live: an empty folder or a checkout, a state of their own, and rules that neither a user
//! nor a repository can loosen.
//!
//! Whoever starts a run is not the one who operates the runner. So they must not get at its files, programs or network by
//! allowing it to their agent: what is dangerous here is not asked, but missing. What is left asks the user.

use crate::Runner;
use crate::checkout::{Checkout, Repository};
use anyhow::{Context, Result, ensure};
use persuader_adk::{Options, Tools};
use persuader_agent::{ClientInfo, Launch};
use persuader_client::Server;
use persuader_runs::claims::{Claimed, Place};
use persuader_runs::engine::{Boxed, Plan};
use persuader_runs::{Surroundings, tools};
use persuader_workflows::McpServer;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{env, fs};
use url::Url;

pub const KEY: &str = "PERSUADER_RUNNER_KEY";
const CLIENT: ClientInfo = ClientInfo { name: "persuader-runner", version: env!("CARGO_PKG_VERSION") };

/// The rules of a run, in place of those of the operator, which it follows where they are not looser. What is dangerous on
/// this computer is no matter of rules: [`Home::agent`] does not give it to the agent.
fn rules(operator: &Value, has_files: bool) -> Value {
    let own = operator["approvals"]["tools"].as_object().into_iter().flatten();
    let mut tools: BTreeMap<&str, &str> =
        own.map(|(tool, rule)| (tool.as_str(), if rule == "never" { "never" } else { "ask" })).collect();
    // MCP tools, which have a slash in their names.
    for tool in ["*/*", "fetch_url"] {
        tools.entry(tool).or_insert("ask");
    }
    if has_files {
        // The checkout belongs to the run, and people look at the branch. What steers agents is still asked.
        for tool in ["edit_file", "write_file"] {
            tools.entry(tool).or_insert("always");
        }
    }
    json!({ "approvals": { "tools": tools } })["approvals"].take()
}

/// The MCP servers that the operator lets agents use, from `agent/mcp-servers.json`.
pub fn allowed_servers(file: &Path) -> Result<Vec<McpServer>> {
    match fs::read_to_string(file) {
        Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} is damaged", file.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(error) => Err(error).with_context(|| format!("could not read {}", file.display())),
    }
}

/// Fails if an agent wants an MCP server that is not exactly one of `allowed`.
pub fn check_servers(plan: &Plan, allowed: &[McpServer]) -> Result<()> {
    for (agent, server) in plan.servers() {
        ensure!(
            allowed.contains(server),
            "the runner does not allow the MCP server `{}` of `{agent}`",
            server.name
        );
    }
    Ok(())
}

/// Starts an agent in a folder. Another one for tests.
pub type Agent = Arc<dyn Fn(&Path, Options) -> Launch + Send + Sync>;

/// The folders of a run, which end with it.
pub struct Home {
    root: PathBuf,
    pub checkout: Option<Checkout>,
    /// Those of the runner itself.
    secrets: Vec<String>,
    agent: Agent,
    config: PathBuf,
    /// The `approvals` of its agents.
    rules: Value,
    fetch: bool,
    /// With the token of the run.
    server: Arc<Server>,
}

impl Home {
    /// Also fetches the repository of the project, if there is one.
    pub async fn create(runner: &Runner, claimed: &Claimed, server: Server) -> Result<Self> {
        let options = &runner.options;
        let root = options.runs_dir().join(claimed.id.to_string());
        let tokens = runner.repositories.values().filter_map(Repository::token_variable);
        let mut home = Self {
            root,
            checkout: None,
            secrets: tokens.chain([KEY]).map(str::to_owned).collect(),
            agent: Arc::clone(&runner.agent),
            config: options.agent_dir(),
            rules: Value::Null,
            fetch: options.fetch,
            server: Arc::new(server),
        };
        home.remove();
        fs::create_dir_all(&home.root)
            .with_context(|| format!("could not create {}", home.root.display()))?;
        match runner.repositories.get(&claimed.project_id) {
            Some(repository) => {
                let name = claimed.workflow_name();
                let checkout = Checkout::create(repository, home.folder(), &name, claimed.id).await;
                home.checkout = Some(checkout.context("could not fetch the repository")?);
            }
            None => {
                ensure!(claimed.branch.is_none(), "the runner does not know the repository of the project");
                fs::create_dir(home.folder()).context("could not create the folder of the run")?;
            }
        }
        let own = persuader_config::project_config_file(&home.config);
        let operator = persuader_config::merge_config_files(&[(own, false)])?;
        home.rules = rules(&operator, home.checkout.is_some());
        Ok(home)
    }

    /// Where the agents work.
    pub fn folder(&self) -> PathBuf {
        self.root.join("folder")
    }

    /// For the file of the run.
    pub fn runs(&self) -> PathBuf {
        self.root.join("run")
    }

    pub fn worktrees(&self) -> PathBuf {
        self.root.join("worktrees")
    }

    pub fn remove(&self) {
        remove(&self.root);
    }
}

/// Removes the folders of a run.
pub fn remove(root: &Path) {
    match fs::remove_dir_all(root) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!("could not remove {}: {error}", root.display());
        }
        _ => {}
    }
}

/// The home of a run as the work at it needs it.
pub struct Given(pub Arc<Home>);

impl Place for Given {
    fn surroundings(&self) -> Arc<dyn Surroundings> {
        Arc::clone(&self.0) as Arc<dyn Surroundings>
    }

    fn workspace(&self) -> PathBuf {
        self.0.folder()
    }

    fn folder(&self) -> PathBuf {
        self.0.folder()
    }

    fn worktree(&self) -> Option<PathBuf> {
        self.0.checkout.as_ref().map(|_| self.0.folder())
    }

    fn runs(&self) -> PathBuf {
        self.0.runs()
    }

    fn worktrees(&self) -> PathBuf {
        self.0.worktrees()
    }

    fn push(&self) -> Boxed<Result<()>> {
        let home = Arc::clone(&self.0);
        Box::pin(async move {
            match &home.checkout {
                Some(checkout) => checkout.push().await,
                None => Ok(()),
            }
        })
    }

    fn branch(&self) -> Option<(String, String)> {
        let checkout = self.0.checkout.as_ref().filter(|checkout| checkout.is_there())?;
        Some((checkout.repository(), checkout.branch.clone()))
    }

    /// Another runner begins with what the server and the repository have.
    fn leave(&self, _over: bool) {
        self.0.remove();
    }
}

impl Surroundings for Home {
    fn client_info(&self) -> ClientInfo {
        CLIENT
    }

    /// What reaches this computer is missing: commands, notes and everything else that a yes of the user could open. The
    /// tools for files never leave the folder of the run, so they are only missing where it has no checkout.
    fn agent(&self, folder: &Path) -> Launch {
        let has_files = self.checkout.is_some();
        let options = Options {
            tools: Tools { files: has_files, commands: false, fetch: self.fetch, forms: true },
            config: Some(self.config.clone()),
            // A repository could have put its own there.
            project_config: false,
            // Text for the agent, as good as what it reads in the other files.
            project_instructions: has_files,
            approvals: Some(self.rules.clone()),
            hidden: self.secrets.clone(),
            ..Options::default()
        };
        (self.agent)(folder, options)
    }

    fn other_folders(&self, _: &Path) -> Result<Vec<PathBuf>, String> {
        Ok(vec![])
    }

    /// Only servers that the operator allowed name any.
    fn variable(&self, name: &str) -> Option<String> {
        (name != KEY).then(|| env::var(name).ok()).flatten()
    }

    fn connect(&self, _: &Url) -> Boxed<Result<tools::Send>> {
        let send = tools::send_to(Arc::clone(&self.server));
        Box::pin(async move { Ok(send) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_only_as_loose_as_needed() {
        let operator = json!({ "approvals": { "tools": {
            "sap/*": "never", "docs/*": "always", "fetch_url docs.rs": "always", "edit_file": "always",
        } } });
        let none = rules(&operator, false)["tools"].clone();
        assert_eq!(
            (&none["sap/*"], &none["*/*"], &none["docs/*"]),
            (&json!("never"), &json!("ask"), &json!("ask"))
        );
        assert_eq!((&none["fetch_url"], &none["fetch_url docs.rs"]), (&json!("ask"), &json!("ask")));
        assert!(none["write_file"].is_null());
        let files = rules(&operator, true)["tools"].clone();
        // The operator has a rule, which is no looser than a question.
        assert_eq!((&files["write_file"], &files["edit_file"]), (&json!("always"), &json!("ask")));
    }
}
