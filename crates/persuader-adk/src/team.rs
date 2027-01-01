//! Several agents work on one request: the config names a lead and members (`team`, or an entry of `teams`), as for
//! persuader (`src/team/mod.rs`). The user talks to the lead, which gives the members their tasks with the tool `team_ask`.
//!
//! Each agent has a role, and may have a model, a mode and MCP servers of its own. A member keeps its conversation as long
//! as the session is open. All of them share the gate, so each call of a member asks the user like one of the lead. Other
//! than in persuader they work one after the other, and have no documents of their own.

use crate::Options;
use crate::mcp;
use crate::model::{Model, Models};
use adk_session::Event;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet, btree_map::Entry};
use std::path::Path;

/// The tool by which an agent asks another one.
pub const TOOL: &str = "team_ask";
/// How the team of the section `team` is called.
pub const DEFAULT_TEAM: &str = "default";
const DEFAULT_LEAD: &str = "teamlead";
const MAX_DESCRIPTION: usize = 200;

/// An agent of the config.
#[derive(Debug, Clone)]
pub struct Role {
    pub name: String,
    pub prompt: String,
    /// For the others.
    pub description: String,
    pub model: Option<String>,
    pub llm: Value,
    pub can_edit: bool,
    /// As in `mcp_servers` of the config.
    pub servers: Map<String, Value>,
    /// Whether it also has the servers that belong to no agent.
    pub shared_servers: bool,
    pub shared_docs: bool,
    /// The only knowledge areas it finds, if not all.
    pub areas: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct TeamConfig {
    pub name: String,
    pub lead: Role,
    pub members: Vec<Role>,
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn role(name: &str, path: &str, entry: &Value) -> Result<Role> {
    ensure!(is_name(name), "`{path}`: names of agents may only contain letters, digits, `_` and `-`");
    let text = |key: &str| {
        let text = entry[key].as_str().map(str::trim).filter(|text| !text.is_empty());
        text.map(str::to_owned)
    };
    let prompt = text("prompt").with_context(|| format!("`{path}` needs a `prompt`"))?;
    let first = prompt.lines().next().unwrap_or_default();
    let description = text("description").unwrap_or_else(|| first.to_owned());
    let can_edit = match text("mode").as_deref() {
        None | Some("code") => true,
        Some("ask") => false,
        Some(mode) => bail!("`{path}.mode` must be code or ask, not `{mode}`"),
    };
    Ok(Role {
        name: name.to_owned(),
        description: description.chars().take(MAX_DESCRIPTION).collect(),
        model: text("model"),
        llm: entry["llm"].clone(),
        can_edit,
        servers: entry["mcp_servers"].as_object().cloned().unwrap_or_default(),
        shared_servers: entry["shared_mcp_servers"] != false,
        shared_docs: entry["shared_docs"] != false,
        areas: entry["knowledge"]
            .as_array()
            .map(|areas| areas.iter().filter_map(|area| area.as_str().map(str::to_owned)).collect()),
        prompt,
    })
}

impl TeamConfig {
    /// The team `name` of the config.
    pub fn find(config: &Value, name: &str) -> Result<Self> {
        let (path, section) = if name == DEFAULT_TEAM {
            ("team".to_owned(), &config["team"])
        } else {
            (format!("teams.{name}"), &config["teams"][name])
        };
        ensure!(section.is_object(), "the config has no team `{name}`");
        let lead = &section["lead"];
        ensure!(lead.is_object(), "the team `{name}` needs a lead (`{path}.lead`)");
        let lead_name = lead["name"].as_str().map(str::trim).filter(|name| !name.is_empty());
        let lead = role(lead_name.unwrap_or(DEFAULT_LEAD), &format!("{path}.lead"), lead)?;
        let agents = section["agents"].as_object().into_iter().flatten();
        let members = agents.map(|(member, entry)| role(member, &format!("{path}.agents.{member}"), entry));
        let members = members.collect::<Result<Vec<_>>>()?;
        ensure!(!members.is_empty(), "the team `{name}` needs at least one member in `{path}.agents`");
        ensure!(
            members.iter().all(|member| member.name != lead.name),
            "a member of the team `{name}` has the name of its lead"
        );
        let team = Self { name: name.to_owned(), lead, members };
        team.own_servers()?;
        Ok(team)
    }

    /// The team that works in the chat, if the config turns it on.
    pub fn of_chat(config: &Value) -> Result<Option<Self>> {
        (config["team"]["enabled"] == true).then(|| Self::find(config, DEFAULT_TEAM)).transpose()
    }

    /// The names of all teams, also of those with mistakes.
    pub fn names(config: &Value) -> Vec<String> {
        let has_default = config["team"]["lead"].is_object() || config["team"]["agents"].is_object();
        let named = config["teams"].as_object().into_iter().flat_map(Map::keys);
        let named = named.filter(|name| *name != DEFAULT_TEAM).cloned();
        has_default.then(|| DEFAULT_TEAM.to_owned()).into_iter().chain(named).collect()
    }

    fn roles(&self) -> impl Iterator<Item = &Role> {
        std::iter::once(&self.lead).chain(&self.members)
    }

    pub fn role(&self, name: &str) -> Option<&Role> {
        self.roles().find(|role| role.name == name)
    }

    /// The servers that belong to agents. The rules of the user go by the name of a server, so it means the same for all.
    fn own_servers(&self) -> Result<Map<String, Value>> {
        let mut all = Map::new();
        for role in self.roles() {
            for (name, server) in &role.servers {
                let other = all.insert(name.clone(), server.clone());
                ensure!(
                    other.is_none_or(|other| other == *server),
                    "two agents of the team `{}` define the MCP server `{name}` differently",
                    self.name
                );
            }
        }
        Ok(all)
    }

    /// Adds the servers of the agents to those that all share, and returns the names of the added ones.
    pub fn add_servers(
        &self,
        servers: &mut BTreeMap<String, mcp::Config>,
        problems: &mut Vec<String>,
    ) -> Result<HashSet<String>> {
        let own = json!({ "mcp_servers": self.own_servers()? });
        let (own, more) = mcp::configs(&own, &Value::Null);
        problems.extend(more);
        let mut added = HashSet::new();
        for (name, server) in own {
            match servers.entry(name) {
                Entry::Occupied(taken) => problems.push(format!(
                    "The MCP server `{}` of a team agent was not started: one that all agents share has the same name.",
                    taken.key()
                )),
                Entry::Vacant(free) => {
                    added.insert(free.key().clone());
                    free.insert(server);
                }
            }
        }
        Ok(added)
    }

    /// What `name` is told about the team.
    pub fn prompt(&self, name: &str) -> String {
        let text = if name == self.lead.name {
            include_str!("prompts/team_lead.txt")
        } else {
            include_str!("prompts/team_member.txt")
        };
        let prompt = self.role(name).map(|role| role.prompt.as_str());
        text.replace("{name}", name)
            .replace("{lead}", &self.lead.name)
            .replace("{members}", &self.roster(name))
            // Last: what the user wrote is no template.
            .replace("{prompt}", prompt.unwrap_or_default())
    }

    /// The members without `except`.
    pub fn roster(&self, except: &str) -> String {
        let others = self.members.iter().filter(|member| member.name != except);
        let lines: Vec<_> =
            others.map(|Role { name, description, .. }| format!("- {name}: {description}")).collect();
        if lines.is_empty() { "(none)".to_owned() } else { lines.join("\n") }
    }
}

/// A member at work.
pub struct Member {
    pub role: Role,
    /// Or why it has none.
    pub model: Result<Model, String>,
    /// What it was asked, and did.
    pub events: tokio::sync::Mutex<Vec<Event>>,
}

/// The team of a session.
pub struct Team {
    pub config: TeamConfig,
    pub members: Vec<Member>,
    /// The names of the servers that belong to agents.
    pub own_servers: HashSet<String>,
}

/// The models for an agent with provider settings of its own.
pub fn models_of(role: &Role, config: &Value, own: &Path, options: &Options) -> Result<Option<Models>> {
    if role.llm.is_null() {
        return Ok(None);
    }
    let mut config = config.clone();
    config["llm"] = role.llm.clone();
    Models::new(&config, own, options.model.clone()).map(Some)
}

impl Team {
    /// `model` is the usual one.
    pub fn new(
        team: TeamConfig,
        own_servers: HashSet<String>,
        models: &Models,
        model: &str,
        config: &Value,
        own: &Path,
        options: &Options,
    ) -> Self {
        let members = team.members.iter().map(|role| {
            let connected = models_of(role, config, own, options).and_then(|special| {
                special.as_ref().unwrap_or(models).connect(role.model.as_deref().unwrap_or(model))
            });
            Member {
                role: role.clone(),
                model: connected.map_err(|error| format!("{error:#}")),
                events: Default::default(),
            }
        });
        Self { members: members.collect(), config: team, own_servers }
    }

    pub fn sees(&self, agent: &str, server: &str) -> bool {
        self.config.role(agent).is_some_and(|role| {
            if self.own_servers.contains(server) {
                role.servers.contains_key(server)
            } else {
                role.shared_servers
            }
        })
    }

    /// For work that has nothing to do with the last one.
    pub fn forget(&self) {
        for member in &self.members {
            if let Ok(mut events) = member.events.try_lock() {
                events.clear();
            }
        }
    }
}

/// How a client shows a team, as `src/team/overview.rs` of persuader. `connected`: the servers with their tools, if the
/// team works here; `models` names the model of each agent.
pub fn overview(
    team: &TeamConfig,
    connected: Option<(&Team, &BTreeMap<String, Value>)>,
    shared: &BTreeMap<String, Value>,
    model: &str,
    can_edit: bool,
) -> Value {
    let agents = team.roles().map(|role| {
        let is_lead = role.name == team.lead.name;
        let mut servers: Vec<Value> = Vec::new();
        for name in role.servers.keys() {
            let tools = connected.and_then(|(_, servers)| servers.get(name));
            servers.push(json!({
                "name": name, "own": true, "connected": tools.is_some(), "tools": tools.unwrap_or(&json!([])),
            }));
        }
        if role.shared_servers {
            let of_agents = connected.map(|(team, _)| &team.own_servers);
            let all = shared.iter().filter(|(name, _)| {
                of_agents.is_none_or(|own| !own.contains(*name)) && !role.servers.contains_key(*name)
            });
            servers.extend(all.map(
                |(name, tools)| json!({ "name": name, "own": false, "connected": true, "tools": tools }),
            ));
        }
        let id = if team.name == DEFAULT_TEAM {
            role.name.clone()
        } else {
            format!("{}.{}", team.name, role.name)
        };
        json!({
            "id": id,
            "name": role.name,
            "lead": is_lead,
            "description": (!is_lead).then_some(&role.description),
            "prompt": role.prompt,
            "model": role.model.as_deref().unwrap_or(model),
            "mode": if if is_lead { can_edit } else { role.can_edit } { "code" } else { "ask" },
            "mcpServers": servers,
            "sharedMcpServers": role.shared_servers,
            "sharedDocs": role.shared_docs,
            "knowledge": role.areas,
            "documents": null,
        })
    });
    json!({
        "name": team.name,
        "running": connected.is_some(),
        "sharedDocuments": null,
        "areas": null,
        "agents": agents.collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Value {
        json!({
            "team": { "lead": { "prompt": "Lead {name}." }, "agents": {
                "coder": { "prompt": "Code.\nWell.", "mcp_servers": { "git": { "command": "git-mcp" } } },
                "reviewer": { "prompt": "Review.", "description": "Checks", "mode": "ask", "shared_mcp_servers": false },
            } },
            "teams": { "broken": { "lead": { "prompt": "x" } } },
        })
    }

    #[test]
    fn a_team_comes_from_the_config() {
        let config = config();
        assert_eq!(TeamConfig::names(&config), ["default", "broken"]);
        assert!(TeamConfig::of_chat(&config).unwrap().is_none());
        let error = TeamConfig::find(&config, "broken").unwrap_err().to_string();
        assert!(error.contains("at least one member"), "{error}");
        let team = TeamConfig::find(&config, DEFAULT_TEAM).unwrap();
        assert_eq!(team.roster("coder"), "- reviewer: Checks");
        let prompt = team.prompt("teamlead");
        assert!(prompt.contains("You are teamlead") && prompt.ends_with("Lead {name}.\n"), "{prompt}");
        assert!(team.prompt("coder").contains("led by teamlead"));
    }

    #[test]
    fn a_server_of_an_agent_is_only_for_this_one() {
        let team = TeamConfig::find(&config(), DEFAULT_TEAM).unwrap();
        let (mut servers, mut problems) = (BTreeMap::new(), vec![]);
        let own = team.add_servers(&mut servers, &mut problems).unwrap();
        assert!(own.contains("git") && servers.contains_key("git") && problems.is_empty());
        // Somebody else has the name already.
        assert!(team.add_servers(&mut servers, &mut problems).unwrap().is_empty());
        assert_eq!(problems.len(), 1);
        let team = Team { config: team, members: vec![], own_servers: own };
        assert!(team.sees("coder", "git") && team.sees("coder", "web"));
        assert!(!team.sees("teamlead", "git") && team.sees("teamlead", "web"));
        assert!(!team.sees("reviewer", "web"));

        let mut other = config();
        other["team"]["agents"]["reviewer"]["mcp_servers"] = json!({ "git": { "command": "other" } });
        assert!(TeamConfig::find(&other, DEFAULT_TEAM).unwrap_err().to_string().contains("differently"));
    }
}
