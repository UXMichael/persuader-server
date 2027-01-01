//! Every tool call of the agent goes through here: the rules of the user decide, or the user is asked, and the window hears
//! of the call. Nothing else runs a tool, so ADK's own confirmation is not used.

use crate::approvals::{Approvals, CommandRule, Rule, patterns_for};
use crate::lock;
use crate::memory::Memory;
use crate::tools::edit::{Edit, is_edit};
use crate::tools::todo::{TODO_TOOL, TodoList};
use crate::tools::{Approval, BuiltinTool, ToolCallRequest, ToolContext, ToolSpec, command::COMMAND_TOOL};
use crate::undo::UndoLog;
use crate::updates::{Updates, cut};
use adk_core::{Tool, ToolContext as AdkContext};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DECLINED: &str = "User declined the tool call";
/// "Allow all edits" of a session.
const ALL_EDITS: &str = "edit";
const MAX_TITLE: usize = 100;
/// Most characters of a result that the model gets, from tools that do not limit it themselves.
const MAX_RESULT: usize = 60_000;
/// The name of a tool for the model.
const MAX_NAME: usize = 64;

/// What a tool call is measured against, the same for a whole session.
pub struct Gate {
    pub root: PathBuf,
    pub folders: Vec<PathBuf>,
    /// Of the config and of the profile of the chat.
    pub approvals: Mutex<Arc<Approvals>>,
    /// Whether each command needs the user, whatever the rules allow.
    pub guard_commands: bool,
    /// `yes-always` of the config: answers all questions but those about commands and those a rule wants.
    pub yes_always: bool,
    /// `brave` of the config: the same for MCP tools.
    pub brave: bool,
    /// Which tools there are at all.
    pub offers: crate::Tools,
    /// Variables that commands do not get.
    pub hidden: Vec<String>,
    pub memory: Option<Memory>,
    pub todos: TodoList,
    pub undo: UndoLog,
    pub updates: Arc<Updates>,
    /// What the user has allowed for the session.
    pub allowed: Mutex<HashSet<String>>,
}

enum Decision {
    Run,
    /// The result for the model.
    Refused(String),
}

/// What the user is asked about.
struct Question<'a> {
    title: String,
    kind: &'a str,
    /// What "Always allow" covers, and the name of that option.
    always: Option<(&'a str, &'a str)>,
    /// The section of the config that would answer it.
    rule: Option<Value>,
    content: Option<Value>,
    /// Only the user answers it.
    required: bool,
    external: bool,
}

fn refused(what: &str) -> Decision {
    Decision::Refused(format!(
        "Error: the user's rules do not allow `{what}`. Do not try to do the same another way."
    ))
}

/// The kind of a tool, by which the window chooses an icon.
fn kind(name: &str) -> &'static str {
    match name {
        "read_file" => "read",
        "find_files" | "search_text" => "search",
        "edit_file" | "write_file" => "edit",
        "run_command" => "execute",
        "fetch_url" => "fetch",
        _ => "other",
    }
}

fn shorten(title: &str) -> String {
    let line = title.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_TITLE) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

impl Gate {
    fn rules(&self) -> Arc<Approvals> {
        Arc::clone(&lock(&self.approvals))
    }

    /// Whether the user does not want the agent to have the tool.
    pub fn hides(&self, tool: &str) -> bool {
        self.rules().hides(tool)
    }

    /// What the user has allowed for the session was meant for the rules before.
    pub fn set_rules(&self, rules: Approvals) {
        *lock(&self.approvals) = Arc::new(rules);
        lock(&self.allowed).clear();
    }

    fn context(&self, can_edit: bool) -> ToolContext<'_> {
        ToolContext {
            root: &self.root,
            folders: &self.folders,
            can_read: self.offers.files,
            can_edit: self.offers.files && can_edit,
            can_run: self.offers.commands,
            can_fetch: self.offers.fetch,
            hidden: &self.hidden,
            memory: self.memory.as_ref(),
            todos: Some(&self.todos),
        }
    }

    /// The tools for the model. `can_edit`: not when it only answers.
    pub fn tools(self: &Arc<Self>, can_edit: bool) -> Vec<Arc<dyn Tool>> {
        let context = self.context(can_edit);
        let rules = self.rules();
        crate::tools::all()
            .into_iter()
            .filter(|tool| tool.available(&context) && !rules.hides(tool.name()))
            .map(|tool| {
                let tool = Builtin { gate: Arc::clone(self), tool, spec: tool.spec(), can_edit };
                Arc::new(tool) as Arc<dyn Tool>
            })
            .collect()
    }

    /// The tools of an MCP server that the rules do not forbid. `taken` are the names of all tools so far.
    pub fn external(
        self: &Arc<Self>,
        server: &str,
        tools: Vec<Arc<dyn Tool>>,
        taken: &mut HashSet<String>,
    ) -> Vec<Arc<dyn Tool>> {
        let mut offered: Vec<Arc<dyn Tool>> = Vec::new();
        for inner in tools {
            let label = format!("{server}/{}", inner.name());
            if self.rules().hides(&label) {
                continue;
            }
            let name = tool_name(server, inner.name(), taken);
            taken.insert(name.clone());
            offered.push(Arc::new(External { gate: Arc::clone(self), inner, name, label }));
        }
        offered
    }

    async fn ask(&self, id: &str, question: Question<'_>, args: &Value) -> Decision {
        let Question { title, kind, always, rule, content, required, external } = question;
        let is_allowed = always.is_some_and(|(key, _)| lock(&self.allowed).contains(key));
        if is_allowed || !required && (self.yes_always || self.brave && external) {
            return Decision::Run;
        }
        let mut call = json!({ "toolCallId": id, "title": title, "kind": kind, "rawInput": args });
        if let Some(content) = content {
            call["content"] = json!([content]);
        }
        if let Some(rule) = rule {
            call["_meta"] = json!({ "persuader": { "approvals": rule } });
        }
        let answer = self.updates.ask(call, always.map(|(_, name)| name)).await;
        if let (Some("allow_always"), Some((key, _))) = (answer.as_deref(), always) {
            lock(&self.allowed).insert(key.to_owned());
        }
        match answer {
            Some(_) => Decision::Run,
            None => Decision::Refused(DECLINED.to_owned()),
        }
    }

    /// `anyway`: the rule `always` does not cover this call.
    async fn decide(&self, id: &str, name: &str, label: &str, anyway: bool, args: &Value) -> Decision {
        let rule = self.rules().rule(name, label);
        match rule {
            Some(Rule::Never) => return refused(label),
            Some(Rule::Always) if !anyway => return Decision::Run,
            _ => {}
        }
        let required = rule == Some(Rule::Ask);
        let question = Question {
            title: format!("Tool call: {label}"),
            kind: kind(name),
            always: Some((label, "Always allow")),
            rule: (!required).then(|| json!({ "tools": { label: "always" } })),
            content: None,
            required,
            external: name.contains('/'),
        };
        self.ask(id, question, args).await
    }

    async fn decide_command(&self, id: &str, command: &str, args: &Value) -> Decision {
        match self.rules().command(command) {
            CommandRule::Allowed if !self.guard_commands => return Decision::Run,
            CommandRule::Denied(pattern) => {
                return refused(&format!("{command}` (`{COMMAND_TOOL}`: `{pattern}`)"));
            }
            CommandRule::Allowed | CommandRule::Ask => {}
        }
        let patterns = patterns_for(command);
        let question = Question {
            title: format!("Run command: {command}"),
            kind: "execute",
            always: None,
            rule: (!patterns.is_empty()).then(|| json!({ "allow_commands": patterns })),
            content: None,
            required: true,
            external: false,
        };
        self.ask(id, question, args).await
    }

    async fn call(&self, tool: &dyn BuiltinTool, can_edit: bool, args: &Value) -> String {
        let (name, arguments) = (tool.name(), args.to_string());
        let title = shorten(&tool.title(args));
        if is_edit(name) {
            return self.edit(name, &title, args, arguments).await;
        }
        let id = self.updates.tool_call(&title, kind(name), args, None);
        let context = self.context(can_edit);
        let decision = match tool.approval(&context, args) {
            Approval::NotNeeded if self.rules().rule(name, name) == Some(Rule::Ask) => {
                self.decide(&id, name, name, false, args).await
            }
            Approval::NotNeeded => Decision::Run,
            Approval::Ask(label) => self.decide(&id, name, &label, false, args).await,
            Approval::AskAnyway(label) => self.decide(&id, name, &label, true, args).await,
            Approval::Command(command) => self.decide_command(&id, &command, args).await,
        };
        let (text, failed) = match decision {
            Decision::Refused(text) => (text, true),
            Decision::Run => {
                let text = tool.call(&context, &arguments).await;
                let failed = text.starts_with("Error: ");
                (if tool.unbounded_output() { cut(&text, MAX_RESULT) } else { text }, failed)
            }
        };
        self.updates.tool_done(&id, failed, Some(&text));
        if name == TODO_TOOL && !failed {
            self.updates.todos(&self.todos.get());
        }
        text
    }

    async fn edit(&self, name: &str, title: &str, args: &Value, arguments: String) -> String {
        let call = ToolCallRequest { name: name.to_owned(), arguments };
        let edit = match Edit::plan(&self.root, &self.folders, &call) {
            Ok(edit) => edit,
            Err(error) => {
                let text = format!("Error: {error:#}");
                let id = self.updates.tool_call(title, kind(name), args, None);
                self.updates.tool_done(&id, true, Some(&text));
                return text;
            }
        };
        let diff = json!({
            "type": "diff", "path": edit.path.to_string_lossy(), "oldText": edit.old, "newText": edit.new,
        });
        let id = self.updates.tool_call(title, kind(name), args, Some(&diff));
        let label = format!("{name} {}", edit.shown);
        let decision = match self.rules().rule(name, &label) {
            Some(Rule::Never) => refused(&label),
            Some(Rule::Always) if !edit.sensitive => Decision::Run,
            rule => {
                let question = Question {
                    title: format!("Edit {}", edit.shown),
                    kind: "edit",
                    always: (!edit.sensitive).then_some((ALL_EDITS, "Allow all edits")),
                    rule: None,
                    content: Some(diff),
                    required: rule == Some(Rule::Ask),
                    external: false,
                };
                self.ask(&id, question, args).await
            }
        };
        let text = match decision {
            Decision::Refused(text) => text,
            Decision::Run => match self.undo.write(&edit.path, &edit.shown, edit.old.as_deref(), &edit.new) {
                Ok(()) => {
                    self.updates.tool_done(&id, false, None);
                    return format!("{} was written.", edit.shown);
                }
                Err(error) => format!("Error: {error:#}"),
            },
        };
        self.updates.tool_done(&id, true, Some(&text));
        text
    }
}

/// `server__tool` with the characters that all providers allow.
fn tool_name(server: &str, tool: &str, taken: &HashSet<String>) -> String {
    let clean = |text: &str| -> String {
        let allowed = |c: char| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' };
        text.chars().map(allowed).collect()
    };
    let base: String = format!("{}__{}", clean(server), clean(tool)).chars().take(MAX_NAME).collect();
    let numbered = (2..).map(|number| {
        let end = format!("_{number}");
        base.chars().take(MAX_NAME - end.len()).collect::<String>() + &end
    });
    std::iter::once(base.clone()).chain(numbered).find(|name| !taken.contains(name)).unwrap_or(base)
}

/// A tool of this crate for ADK.
struct Builtin {
    gate: Arc<Gate>,
    tool: &'static dyn BuiltinTool,
    spec: ToolSpec,
    can_edit: bool,
}

#[async_trait]
impl Tool for Builtin {
    fn name(&self) -> &str {
        &self.spec.name
    }

    fn description(&self) -> &str {
        self.spec.description.as_deref().unwrap_or_default()
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(self.spec.parameters.clone())
    }

    /// None: it may wait for the user, and the tools have limits of their own.
    fn timeout_override(&self) -> Option<Option<Duration>> {
        Some(None)
    }

    async fn execute(&self, _: Arc<dyn AdkContext>, args: Value) -> adk_core::Result<Value> {
        Ok(json!({ "result": self.gate.call(self.tool, self.can_edit, &args).await }))
    }
}

/// A tool of an MCP server.
struct External {
    gate: Arc<Gate>,
    inner: Arc<dyn Tool>,
    /// For the model.
    name: String,
    /// `server/tool`, for the user and the rules.
    label: String,
}

#[async_trait]
impl Tool for External {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        self.inner.description()
    }

    fn parameters_schema(&self) -> Option<Value> {
        self.inner.parameters_schema()
    }

    fn timeout_override(&self) -> Option<Option<Duration>> {
        Some(None)
    }

    async fn execute(&self, context: Arc<dyn AdkContext>, args: Value) -> adk_core::Result<Value> {
        let updates = &self.gate.updates;
        let id = updates.tool_call(&self.label, "other", &args, None);
        if let Decision::Refused(text) = self.gate.decide(&id, &self.label, &self.label, false, &args).await {
            updates.tool_done(&id, true, Some(&text));
            return Ok(json!({ "result": text }));
        }
        let result = self.inner.execute(context, args).await;
        match result {
            Ok(value) => {
                updates.tool_done(&id, false, Some(&words(&value)));
                Ok(limited(value))
            }
            Err(error) => {
                let text = format!("Error: {}", error.message);
                updates.tool_done(&id, true, Some(&text));
                Ok(json!({ "result": text }))
            }
        }
    }
}

/// The text of a result, without the JSON around it.
fn words(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(map) if map.len() == 1 => map.values().next().map(words).unwrap_or_default(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

fn limited(value: Value) -> Value {
    if value.to_string().len() <= MAX_RESULT {
        value
    } else {
        json!({ "result": cut(&words(&value), MAX_RESULT) })
    }
}

/// A path of a file for the user.
pub fn shown(root: &Path, path: &Path) -> String {
    crate::tools::files::shown(path.strip_prefix(root).unwrap_or(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_external_tools_are_short_and_different() {
        let mut taken = HashSet::new();
        let first = tool_name("my server", "read.file", &taken);
        assert_eq!(first, "my_server__read_file");
        taken.insert(first);
        assert_eq!(tool_name("my server", "read_file", &taken), "my_server__read_file_2");
        let long = tool_name("s", &"x".repeat(100), &taken);
        assert_eq!(long.len(), MAX_NAME);
        taken.insert(long);
        assert_eq!(tool_name("s", &"x".repeat(100), &taken).len(), MAX_NAME);
    }

    #[test]
    fn results_are_shown_as_text() {
        assert_eq!(words(&json!({ "output": "a" })), "a");
        assert_eq!(words(&json!({ "a": 1, "b": 2 })), "{\n  \"a\": 1,\n  \"b\": 2\n}");
        assert!(
            limited(json!({ "output": "x".repeat(MAX_RESULT + 1) }))["result"]
                .as_str()
                .unwrap()
                .ends_with("shortened]")
        );
    }
}
