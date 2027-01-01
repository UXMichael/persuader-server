//! The MCP servers of a session: those of the config, and those that the program around the agent gives it.

use crate::tools::parse_servers_env;
use adk_core::{ReadonlyContext, Tool, Toolset};
use adk_tool::McpToolset;
use anyhow::{Context, Result, anyhow, bail};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{RoleClient, ServiceExt, service::RunningService};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

/// Servers may download themselves first.
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq)]
pub enum Config {
    Program { command: String, args: Vec<String>, env: BTreeMap<String, String> },
    Http { url: String, headers: BTreeMap<String, String> },
}

pub struct Server {
    pub name: String,
    toolset: McpToolset,
}

impl Server {
    pub async fn tools(&self, context: Arc<dyn ReadonlyContext>) -> adk_core::Result<Vec<Arc<dyn Tool>>> {
        self.toolset.tools(context).await
    }

    pub async fn close(&self) {
        self.toolset.close().await;
    }
}

fn strings(value: &Value) -> Vec<String> {
    match value {
        Value::String(one) => vec![one.clone()],
        value => {
            value.as_array().into_iter().flatten().filter_map(|it| it.as_str().map(str::to_owned)).collect()
        }
    }
}

/// An entry of `mcp_servers` in the config.
fn of_config(entry: &Value) -> Result<Config> {
    if let Some(command) = entry["command"].as_str() {
        let (command, args, env) =
            (command.to_owned(), strings(&entry["args"]), parse_servers_env(&entry["env"]));
        return Ok(Config::Program { command, args, env });
    }
    let url = entry["url"].as_str().context("it needs `command` or `url`")?.to_owned();
    if !matches!(entry["oauth"], Value::Null | Value::Bool(false)) {
        bail!("the ADK agent cannot sign in with OAuth yet");
    }
    if [&entry["type"], &entry["transport"]].iter().any(|kind| *kind == "sse") {
        bail!("the ADK agent does not speak the old SSE transport");
    }
    Ok(Config::Http { url, headers: parse_servers_env(&entry["headers"]) })
}

/// An entry of the ACP `mcpServers`.
fn of_client(entry: &Value) -> Result<Config> {
    let pairs = |value: &Value| {
        let all = value.as_array().into_iter().flatten();
        all.filter_map(|it| Some((it["name"].as_str()?.to_owned(), it["value"].as_str()?.to_owned())))
            .collect()
    };
    match entry["command"].as_str() {
        Some(command) => Ok(Config::Program {
            command: command.to_owned(),
            args: strings(&entry["args"]),
            env: pairs(&entry["env"]),
        }),
        None => Ok(Config::Http {
            url: entry["url"].as_str().context("it needs `command` or `url`")?.to_owned(),
            headers: pairs(&entry["headers"]),
        }),
    }
}

/// All servers of a session by name; those of the client win. And what is wrong with the others.
pub fn configs(config: &Value, client: &Value) -> (BTreeMap<String, Config>, Vec<String>) {
    let (mut servers, mut problems) = (BTreeMap::new(), Vec::new());
    let mut add = |name: &str, parsed: Result<Config>| match parsed {
        Ok(parsed) => _ = servers.insert(name.to_owned(), parsed),
        Err(error) => problems.push(format!("The MCP server `{name}` is left out: {error:#}")),
    };
    if config["mcp"] != false {
        for (name, entry) in config["mcp_servers"].as_object().into_iter().flatten() {
            add(name, of_config(entry));
        }
    }
    for entry in client.as_array().into_iter().flatten() {
        add(entry["name"].as_str().unwrap_or("server"), of_client(entry));
    }
    (servers, problems)
}

/// Connects all at the same time. One that cannot be reached is named, and the agent works without it.
pub async fn connect(
    servers: BTreeMap<String, Config>,
    folder: &Path,
    hidden: &[String],
) -> (Vec<Server>, Vec<String>) {
    let attempts = servers.into_iter().map(|(name, config)| async move {
        let connected = tokio::time::timeout(TIMEOUT, open(&config, folder, hidden)).await;
        let connected = connected.unwrap_or_else(|_| Err(anyhow!("it did not answer in time")));
        (name, connected)
    });
    let (mut connected, mut problems) = (Vec::new(), Vec::new());
    for (name, result) in futures::future::join_all(attempts).await {
        match result {
            Ok(client) => {
                // A call may take long, and only the user ends it.
                let toolset = McpToolset::new(client).with_name(name.clone());
                connected.push(Server { name, toolset });
            }
            Err(error) => problems.push(format!("The MCP server `{name}` cannot be used: {error:#}")),
        }
    }
    (connected, problems)
}

fn program(command: &str, folder: &Path) -> PathBuf {
    // On Windows `npx` is a script that only is found with its ending.
    which::which_in(command, std::env::var_os("PATH"), folder).unwrap_or_else(|_| command.into())
}

async fn open(config: &Config, folder: &Path, hidden: &[String]) -> Result<RunningService<RoleClient, ()>> {
    match config {
        Config::Program { command, args, env } => {
            let mut process = tokio::process::Command::new(program(command, folder));
            hidden.iter().for_each(|name| _ = process.env_remove(name));
            process.args(args).envs(env).current_dir(folder).kill_on_drop(true);
            #[cfg(windows)]
            process.creation_flags(crate::tools::CREATE_NO_WINDOW);
            let (transport, _) = TokioChildProcess::builder(process)
                .stderr(Stdio::null())
                .spawn()
                .with_context(|| format!("could not start `{command}`"))?;
            ().serve(transport).await.context("it does not speak MCP")
        }
        Config::Http { url, headers } => {
            let mut all = HashMap::new();
            let mut token = None;
            for (name, value) in headers {
                if name.eq_ignore_ascii_case("authorization") {
                    let value =
                        value.strip_prefix("Bearer ").or(value.strip_prefix("bearer ")).unwrap_or(value);
                    token = Some(value.to_owned());
                } else {
                    let name: reqwest::header::HeaderName =
                        name.parse().with_context(|| format!("invalid header `{name}`"))?;
                    all.insert(name, value.parse().context("invalid value of a header")?);
                }
            }
            let mut settings =
                StreamableHttpClientTransportConfig::with_uri(url.as_str()).custom_headers(all);
            if let Some(token) = token {
                settings = settings.auth_header(token);
            }
            let mut client = reqwest::Client::builder();
            if is_here(url) {
                // A proxy of the environment would get the token for a server on this computer.
                client = client.no_proxy();
            }
            let transport = StreamableHttpClientTransport::with_client(client.build()?, settings);
            ().serve(transport).await.context("it does not answer")
        }
    }
}

fn is_here(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn servers_come_from_the_config_and_the_client() {
        let config = json!({ "mcp_servers": {
            "docs": { "command": "npx", "args": ["-y", "docs"], "env": { "A": "1" } },
            "web": { "url": "https://x.example/mcp", "headers": { "X-Key": "k" } },
            "old": { "url": "https://x.example/sse", "type": "sse" },
            "login": { "url": "https://x.example/mcp", "oauth": true },
        } });
        let client = json!([
            { "type": "http", "name": "web", "url": "http://127.0.0.1:1/mcp",
              "headers": [{ "name": "Authorization", "value": "Bearer t" }] },
        ]);
        let (servers, problems) = configs(&config, &client);
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["docs", "web"]);
        let Config::Http { url, headers } = &servers["web"] else { panic!() };
        assert!(url.starts_with("http://127") && headers["Authorization"] == "Bearer t");
        assert!(problems.len() == 2 && problems.iter().any(|it| it.contains("OAuth")));
        assert!(
            configs(&json!({ "mcp": false, "mcp_servers": config["mcp_servers"] }), &json!([])).0.is_empty()
        );
    }
}
