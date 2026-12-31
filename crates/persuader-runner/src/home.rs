//! Where the agents of one run live: an empty folder, a state of their own, and rules that no user can loosen.
//!
//! Whoever starts a run is not the one who operates the runner. So they must not get at its files, programs or network by
//! allowing it to their agent: what is dangerous here is not asked, but missing. What is left asks the user.

use crate::Runner;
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
use uuid::Uuid;

pub const KEY: &str = "PERSUADER_RUNNER_KEY";
const CLIENT: ClientInfo = ClientInfo { name: "persuader-runner", version: env!("CARGO_PKG_VERSION") };

/// Tools of the agent that reach the computer, or what others have left there. Those not named here only look at the
/// conversation. Compare them with `src/tools/builtin` of persuader when `docker/runner/agent.ref` moves.
const NEVER: [&str; 12] = [
    "read_file",
    "find_files",
    "search_text",
    "edit_file",
    "write_file",
    "run_command",
    "memory_read",
    "memory_search",
    "memory_write",
    "semantic_search",
    "skill",
    "lsp_*",
];

/// Switches of the agent, which win over the config of the operator.
const SWITCHES: [(&str, &str); 14] = [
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
    ("PERSUADER_PROJECT_INSTRUCTIONS", "false"),
    ("PERSUADER_CLAUDE_SKILLS", "false"),
    ("PERSUADER_CLAUDE_MCP", "false"),
    ("PERSUADER_SUGGEST_SHELL_COMMANDS", "false"),
    ("PERSUADER_STATE_DIR", ""),
];

/// The config in the folder of the run. A project config can only make the rules of the operator stricter.
fn rules(fetch: bool) -> Value {
    let mut tools: BTreeMap<&str, &str> = NEVER.iter().map(|tool| (*tool, "never")).collect();
    // MCP tools, which have a slash in their names.
    tools.insert("*/*", "ask");
    tools.insert("fetch_url", if fetch { "ask" } else { "never" });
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
    agent: Agent,
    config: PathBuf,
    fetch: bool,
    /// With the token of the run.
    server: Arc<Server>,
}

impl Home {
    pub fn create(runner: &Runner, run: Uuid, server: Server) -> Result<Self> {
        let options = &runner.options;
        let root = options.runs_dir().join(run.to_string());
        let home = Self {
            root,
            agent: Arc::clone(&runner.agent),
            config: options.agent_dir(),
            fetch: options.fetch,
            server: Arc::new(server),
        };
        home.remove();
        for folder in [home.folder(), home.state()] {
            fs::create_dir_all(&folder).with_context(|| format!("could not create {}", folder.display()))?;
        }
        home.write_rules()?;
        Ok(home)
    }

    fn write_rules(&self) -> Result<()> {
        let file = self.folder().join(".persuader.conf.json");
        let text = serde_json::to_string_pretty(&rules(self.fetch))?;
        fs::write(&file, text).with_context(|| format!("could not write {}", file.display()))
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
        match fs::remove_dir_all(&self.root) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!("could not remove {}: {error}", self.root.display());
            }
            _ => {}
        }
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
        command.env("PERSUADER_STATE_DIR", self.state()).env("PERSUADER_RUST_CONFIG_DIR", &self.config);
        command.env_remove(KEY);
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
    fn dangerous_tools_are_missing_and_the_web_only_on_request() {
        let tools = |fetch| rules(fetch)["approvals"]["tools"].clone();
        for tool in ["run_command", "read_file", "write_file", "memory_write", "fetch_url"] {
            assert_eq!(tools(false)[tool], "never", "{tool}");
        }
        assert_eq!(tools(true)["fetch_url"], "ask");
        assert_eq!(tools(false)["*/*"], "ask");
    }
}
