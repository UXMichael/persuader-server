//! Where the agents of one run live: an empty folder or a checkout, a state of their own, and rules that neither a user
//! nor a repository can loosen.
//!
//! Whoever starts a run is not the one who operates the runner. So they must not get at its files, programs or network by
//! allowing it to their agent: what is dangerous here is not asked, but missing. What is left asks the user.

use crate::Runner;
use crate::checkout::{Checkout, Repository};
use crate::server::Claimed;
use anyhow::{Context, Result, ensure};
use persuader_agent::ClientInfo;
use persuader_client::Server;
use persuader_runs::engine::{Boxed, Plan};
use persuader_runs::{Surroundings, tools};
use persuader_workflows::McpServer;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{env, fs};
use tokio::process::Command;
use url::Url;

pub const KEY: &str = "PERSUADER_RUNNER_KEY";
const CLIENT: ClientInfo = ClientInfo { name: "persuader-runner", version: env!("CARGO_PKG_VERSION") };

/// Tools of the agent that reach the computer, or what others have left there. Those not named here only look at the
/// conversation. Compare them with `src/tools/builtin` of persuader when `docker/runner/agent.ref` moves.
const NEVER: [&str; 7] =
    ["run_command", "memory_read", "memory_search", "memory_write", "semantic_search", "skill", "lsp_*"];

/// These never leave the folder of the agent, and do not follow links. So they are only missing where it has no checkout.
const FILES: [&str; 5] = ["read_file", "find_files", "search_text", "edit_file", "write_file"];

/// Switches of the agent, which win over the config of the operator.
const SWITCHES: [(&str, &str); 16] = [
    // Edits in an answer could name any file of the computer; the tools for files cannot.
    ("PERSUADER_EDIT_FORMAT", "tools"),
    ("PERSUADER_AGENT_TOOLS", "true"),
    // Without calls it would fall back to edits in answers.
    ("PERSUADER_MAX_TOOL_CALLS", "100"),
    ("PERSUADER_YES_ALWAYS", "false"),
    ("PERSUADER_BRAVE", "false"),
    ("PERSUADER_NO_GIT", "true"),
    ("PERSUADER_LSP", "false"),
    // Notes and documents would go from one user to the next.
    ("PERSUADER_MEMORY", "false"),
    ("PERSUADER_RAG", "false"),
    ("PERSUADER_TEAM", "false"),
    ("PERSUADER_AGENT_PROFILE", ""),
    ("PERSUADER_EXTENSIONS", "false"),
    ("PERSUADER_CLAUDE_SKILLS", "false"),
    ("PERSUADER_CLAUDE_MCP", "false"),
    ("PERSUADER_SUGGEST_SHELL_COMMANDS", "false"),
    ("PERSUADER_STATE_DIR", ""),
];

/// The config of a run. The agent gets it by name, so it does not look for one in the folder, where a repository could have
/// put its own. It replaces rules of the operator, so it has these, too, unless they are looser.
fn rules(operator: &Value, fetch: bool, has_files: bool) -> Value {
    let own = operator["approvals"]["tools"].as_object().into_iter().flatten();
    let mut tools: BTreeMap<&str, &str> =
        own.map(|(tool, rule)| (tool.as_str(), if rule == "never" { "never" } else { "ask" })).collect();
    // MCP tools, which have a slash in their names.
    tools.entry("*/*").or_insert("ask");
    if !fetch {
        // Also for single addresses, which are more specific.
        tools.retain(|tool, _| !tool.starts_with("fetch_url"));
        tools.insert("fetch_url*", "never");
    } else {
        tools.entry("fetch_url").or_insert("ask");
    }
    tools.extend(NEVER.map(|tool| (tool, "never")));
    if has_files {
        // The checkout belongs to the run, and people look at the branch. What steers agents is still asked.
        for tool in ["edit_file", "write_file"] {
            tools.entry(tool).or_insert("always");
        }
    } else {
        tools.extend(FILES.map(|tool| (tool, "never")));
    }
    json!({ "approvals": { "tools": tools } })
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

/// Starts the agent in a folder.
pub type Agent = Arc<dyn Fn(&Path) -> Command + Send + Sync>;

/// The folders of a run, which end with it.
pub struct Home {
    root: PathBuf,
    pub checkout: Option<Checkout>,
    /// Those of the runner itself.
    secrets: Vec<String>,
    agent: Agent,
    config: PathBuf,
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
            fetch: options.fetch,
            server: Arc::new(server),
        };
        home.remove();
        fs::create_dir_all(home.state())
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
        home.write_rules()?;
        Ok(home)
    }

    fn write_rules(&self) -> Result<()> {
        let own = persuader_config::project_config_file(&self.config);
        let operator = persuader_config::merge_config_files(&[(own, false)])?;
        let text = serde_json::to_string_pretty(&rules(&operator, self.fetch, self.checkout.is_some()))?;
        fs::write(self.rules_file(), text).context("could not write the rules of the run")
    }

    fn rules_file(&self) -> PathBuf {
        self.root.join("rules.json")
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

    fn state(&self) -> PathBuf {
        self.root.join("state")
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

impl Surroundings for Home {
    fn client_info(&self) -> ClientInfo {
        CLIENT
    }

    fn agent(&self, folder: &Path) -> Command {
        let mut command = (self.agent)(folder);
        command.envs(SWITCHES.iter().filter(|(_, value)| !value.is_empty()).copied());
        for (name, _) in SWITCHES.iter().filter(|(_, value)| value.is_empty()) {
            command.env_remove(name);
        }
        // Text for the agent, as good as what it reads in the other files.
        let has_files = self.checkout.is_some().to_string();
        command.env("PERSUADER_PROJECT_INSTRUCTIONS", has_files).arg("--config").arg(self.rules_file());
        command.env("PERSUADER_STATE_DIR", self.state()).env("PERSUADER_RUST_CONFIG_DIR", &self.config);
        self.secrets.iter().for_each(|name| _ = command.env_remove(name));
        command
    }

    fn other_folders(&self, _: &Path) -> Result<Vec<PathBuf>, String> {
        Ok(vec![])
    }

    /// Only servers that the operator allowed name any.
    fn variable(&self, name: &str) -> Option<String> {
        (name != KEY).then(|| env::var(name).ok()).flatten()
    }

    fn connect(&self, _: &Url) -> Boxed<Result<tools::Send>> {
        let server = Arc::clone(&self.server);
        Box::pin(async move {
            let send: tools::Send = Arc::new(move |method, path, body| {
                let server = Arc::clone(&server);
                Box::pin(
                    async move { persuader_client::request(&server, method, &path, body.as_ref()).await },
                )
            });
            Ok(send)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dangerous_tools_are_missing_and_others_only_as_loose_as_needed() {
        let operator = json!({ "approvals": { "tools": {
            "sap/*": "never", "docs/*": "always", "fetch_url docs.rs": "always", "run_command": "ask", "edit_file": "always",
        } } });
        let tools = |fetch, has_files| rules(&operator, fetch, has_files)["approvals"]["tools"].clone();
        let none = tools(false, false);
        for tool in
            ["run_command", "read_file", "edit_file", "write_file", "memory_write", "fetch_url*", "sap/*"]
        {
            assert_eq!(none[tool], "never", "{tool}");
        }
        assert_eq!((&none["*/*"], &none["docs/*"]), (&json!("ask"), &json!("ask")));
        assert!(none["fetch_url docs.rs"].is_null());
        assert_eq!(tools(true, false)["fetch_url"], "ask");
        let files = tools(false, true);
        assert!(files["read_file"].is_null());
        assert_eq!((&files["write_file"], &files["run_command"]), (&json!("always"), &json!("never")));
        // The operator has a rule, which is no looser than a question.
        assert_eq!(files["edit_file"], "ask");
    }
}
