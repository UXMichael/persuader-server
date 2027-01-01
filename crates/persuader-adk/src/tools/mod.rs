//! The tools of the agent for the project and the web. They are those of persuader (`src/tools/builtin`), with its names,
//! limits and checks, so that the rules of the user mean the same for both. `gate.rs` offers them to ADK and asks the user.

pub mod command;
pub mod edit;
pub mod fetch;
pub mod files;
pub mod memory;
pub mod todo;

use crate::memory::Memory;
use async_trait::async_trait;
use serde_json::Value;
use std::path::{Path, PathBuf};
use todo::TodoList;

/// A program without a window of its own.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A tool as the model sees it.
pub struct ToolSpec {
    pub name: String,
    pub description: Option<String>,
    pub parameters: Value,
}

/// A call of a tool that edits a file.
pub struct ToolCallRequest {
    pub name: String,
    /// JSON
    pub arguments: String,
}

/// What the tools may reach.
pub struct ToolContext<'a> {
    /// The folder that relative paths refer to.
    pub root: &'a Path,
    /// The other folders the user has opened.
    pub folders: &'a [PathBuf],
    pub can_read: bool,
    pub can_edit: bool,
    pub can_run: bool,
    pub can_fetch: bool,
    /// Environment variables that commands do not get.
    pub hidden: &'a [String],
    /// The notes, unless there is no memory.
    pub memory: Option<&'a Memory>,
    /// The steps of the task shown to the user.
    pub todos: Option<&'a TodoList>,
}

/// Whether the user is asked before a call runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    /// Local and read-only.
    NotNeeded,
    /// The text names what is approved; "Always allow" covers later calls with the same text.
    Ask(String),
    /// Also when the user's rules let the tool run without a question: private files.
    AskAnyway(String),
    /// A shell command: always asks, unless a pattern of the user covers it.
    Command(String),
}

#[async_trait]
pub trait BuiltinTool: Send + Sync {
    fn name(&self) -> &'static str;
    fn spec(&self) -> ToolSpec;
    /// Whether the tool is offered to the model.
    fn available(&self, context: &ToolContext<'_>) -> bool;
    /// The call as shown to the user; `args` is null when they are invalid.
    fn title(&self, _args: &Value) -> String {
        self.name().to_string()
    }
    /// Asked before every call. `args` is null when they are invalid.
    fn approval(&self, _context: &ToolContext<'_>, _args: &Value) -> Approval {
        Approval::NotNeeded
    }
    /// Whether results can be so large that they have to be cut.
    fn unbounded_output(&self) -> bool {
        false
    }
    /// Runs the tool; errors are returned as text for the model.
    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String;
}

/// All tools, in the order they are offered to the model.
pub fn all() -> [&'static dyn BuiltinTool; 11] {
    [
        &files::ReadFile,
        &files::FindFiles,
        &files::SearchText,
        &edit::EditFile,
        &edit::WriteFile,
        &command::RunCommand,
        &fetch::FetchUrl,
        &memory::ReadMemory,
        &memory::SearchMemory,
        &memory::WriteMemory,
        &todo::UpdateTodos,
    ]
}

/// A JSON object of strings, such as the variables of an MCP server.
pub fn parse_servers_env(value: &Value) -> std::collections::BTreeMap<String, String> {
    let text = |value: &Value| value.as_str().map_or_else(|| value.to_string(), str::to_owned);
    value.as_object().into_iter().flatten().map(|(name, value)| (name.clone(), text(value))).collect()
}

/// Parses the arguments of a call; the error is the result for the model.
fn parse_args(args_json: &str) -> Result<Value, String> {
    serde_json::from_str(args_json).map_err(|error| format!("Error: invalid arguments: {error}"))
}

fn string<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).filter(|text| !text.trim().is_empty())
}

fn integer(args: &Value, key: &str) -> Option<usize> {
    args.get(key).and_then(Value::as_u64).and_then(|number| usize::try_from(number).ok())
}
