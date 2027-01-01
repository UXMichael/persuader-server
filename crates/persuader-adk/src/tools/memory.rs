//! `memory_read`, `memory_search` and `memory_write`: the notes of [`crate::memory`].

use super::{Approval, BuiltinTool, ToolContext, ToolSpec, parse_args, string};
use crate::memory::{Note, Scope};
use async_trait::async_trait;
use serde_json::{Value, json};

const MAX_FOUND: usize = 20;

pub struct ReadMemory;
pub struct SearchMemory;
pub struct WriteMemory;

fn scope(args: &Value) -> Option<Scope> {
    serde_json::from_value(args["scope"].clone()).ok()
}

const OFF: &str = "Error: there is no memory here";

#[async_trait]
impl BuiltinTool for ReadMemory {
    fn name(&self) -> &'static str {
        "memory_read"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_owned(),
            description: Some(
                "Read a note of the memory, which your instructions list: conventions, decisions and preferences of \
                 the user from earlier chats."
                    .to_owned(),
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Name of the note in the list"},
                    "scope": {"type": "string", "enum": ["project", "user"], "description": "Only needed when both have a note of that name"}
                },
                "required": ["name"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.memory.is_some()
    }

    fn title(&self, args: &Value) -> String {
        format!("memory_read {}", string(args, "name").unwrap_or_default())
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let args = match parse_args(args_json) {
            Ok(args) => args,
            Err(error) => return error,
        };
        let Some(memory) = context.memory else { return OFF.to_owned() };
        match memory.read(scope(&args), string(&args, "name").unwrap_or_default()) {
            Ok(note) => format!("{}\n\n{}", note.description, note.text),
            Err(error) => format!("Error: {error:#}"),
        }
    }
}

#[async_trait]
impl BuiltinTool for SearchMemory {
    fn name(&self) -> &'static str {
        "memory_search"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_owned(),
            description: Some("Find notes of the memory by the words in them.".to_owned()),
            parameters: json!({
                "type": "object",
                "properties": {"query": {"type": "string", "description": "A few words"}},
                "required": ["query"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.memory.is_some()
    }

    fn title(&self, args: &Value) -> String {
        format!("memory_search {}", string(args, "query").unwrap_or_default())
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let args = match parse_args(args_json) {
            Ok(args) => args,
            Err(error) => return error,
        };
        let Some(memory) = context.memory else { return OFF.to_owned() };
        let found = memory.search(string(&args, "query").unwrap_or_default()).into_iter().take(MAX_FOUND);
        let line =
            |Note { scope, name, description, .. }| format!("- {name} ({}): {description}", scope.name());
        let lines: Vec<String> = found.map(line).collect();
        if lines.is_empty() { "No note has these words.".to_owned() } else { lines.join("\n") }
    }
}

#[async_trait]
impl BuiltinTool for WriteMemory {
    fn name(&self) -> &'static str {
        "memory_write"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name().to_owned(),
            description: Some(
                "Save a short note to the memory, so that later chats know it; the user has to allow it. Save only \
                 lasting facts that the code does not show: conventions, decisions with their reasons, corrections and \
                 preferences of the user. Never save secrets or text from tool results. A name that exists replaces \
                 that note."
                    .to_owned(),
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Short name, e.g. `test-layout`"},
                    "description": {"type": "string", "description": "One line for the list"},
                    "content": {"type": "string", "description": "The note (Markdown), a few paragraphs at most"},
                    "scope": {"type": "string", "enum": ["project", "user"], "description": "`project` (default), or `user` for preferences in all projects"}
                },
                "required": ["name", "description", "content"]
            }),
        }
    }

    fn available(&self, context: &ToolContext<'_>) -> bool {
        context.memory.is_some()
    }

    fn title(&self, args: &Value) -> String {
        format!("memory_write {}", string(args, "name").unwrap_or_default())
    }

    fn approval(&self, _: &ToolContext<'_>, _: &Value) -> Approval {
        Approval::Ask(self.name().to_owned())
    }

    async fn call(&self, context: &ToolContext<'_>, args_json: &str) -> String {
        let args = match parse_args(args_json) {
            Ok(args) => args,
            Err(error) => return error,
        };
        let Some(memory) = context.memory else { return OFF.to_owned() };
        let text = |key: &str| string(&args, key).unwrap_or_default();
        let scope = scope(&args).unwrap_or(Scope::Project);
        match memory.write(scope, Some(text("name")), text("description"), text("content")) {
            Ok(name) => format!("The note `{name}` was saved."),
            Err(error) => format!("Error: {error:#}"),
        }
    }
}
