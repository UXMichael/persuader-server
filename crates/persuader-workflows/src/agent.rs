//! Agents that steps of workflows name.

use crate::{Code, MAX_NAME, MAX_TEXT, Problem};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const MAX_SERVERS: usize = 20;
const MAX_ENTRIES: usize = 50;
const MAX_VALUE: usize = 2_000;
/// The MCP server with the tools for the project, which the tool that runs an agent adds.
pub const PROJECT_SERVER: &str = "project";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    /// Who the agent is and how it works; comes before the task of each step.
    #[serde(default)]
    pub role: String,
    /// From the model library of whoever runs it; without it their usual model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: Mode,
    /// Tools older than the key refuse such an agent, so that it never works without what it needs.
    #[serde(default, skip_serializing_if = "ProjectAccess::is_none")]
    pub project: ProjectAccess,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<McpServer>,
}

/// The chat mode of persuader.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Changes files.
    #[default]
    Code,
    /// Only answers.
    Ask,
}

/// What the agent may do with the project that the workflow belongs to: its boards, work items and milestones. It acts
/// with the rights of whoever runs the workflow, and changes nothing without their approval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectAccess {
    #[default]
    None,
    Read,
    /// Also creates boards, work items and milestones, and changes them.
    Write,
}

impl ProjectAccess {
    pub fn is_none(&self) -> bool {
        *self == Self::None
    }
}

/// It never holds a secret, only the names of the environment variables that do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServer {
    pub name: String,
    #[serde(flatten)]
    pub transport: Transport,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Transport {
    Program {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        /// Names of the user's environment variables that the program gets.
        #[serde(default)]
        env: Vec<String>,
    },
    Http {
        url: String,
        /// The name of the variable with the token for `Authorization: Bearer`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_env: Option<String>,
    },
}

fn is_variable(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Agent {
    /// Why it cannot be saved. `at` is `role`, `model` or the name of a server.
    pub fn faults(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        if self.role.chars().count() > MAX_TEXT {
            problems.push(Code::TooLong.at("role"));
        }
        if self.model.as_ref().is_some_and(|model| model.trim().is_empty() || model.len() > 200) {
            problems.push(Code::BadName.at("model"));
        }
        if self.servers.len() > MAX_SERVERS {
            problems.push(Code::TooMany.at("servers"));
        }
        let mut names = HashSet::new();
        for McpServer { name, transport } in &self.servers {
            // It is the beginning of the names of its tools.
            let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
            if name.is_empty() || name.len() > MAX_NAME || !name.chars().all(word) {
                problems.push(Code::BadName.about("servers", name));
            } else if !names.insert(name) || !self.project.is_none() && name == PROJECT_SERVER {
                problems.push(Code::SameName.about("servers", name));
            }
            let fine = match transport {
                Transport::Program { command, args, env } => {
                    !command.trim().is_empty()
                        && args.len() <= MAX_ENTRIES
                        && env.len() <= MAX_ENTRIES
                        && args.iter().chain([command]).all(|text| text.len() <= MAX_VALUE)
                        && env.iter().all(|name| is_variable(name))
                }
                Transport::Http { url, token_env } => {
                    url.len() <= MAX_VALUE
                        && (url.starts_with("https://") || url.starts_with("http://"))
                        && token_env.as_deref().is_none_or(is_variable)
                }
            };
            if !fine {
                problems.push(Code::BadServer.about("servers", name));
            }
        }
        problems
    }
}
