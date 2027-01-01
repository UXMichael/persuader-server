//! What the window hears of a session: ACP `session/update`s and questions to the user.

use crate::lock;
use crate::rpc::Connection;
use crate::store::Recorder;
use crate::tools::todo::Todo;
use persuader_workflows::Form;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Most characters of a result that the window gets.
const MAX_OUTPUT: usize = 10_000;
/// Our own request beside ACP: a form for the user.
pub const FILL: &str = "_persuader/forms/fill";

pub struct Updates {
    connection: Arc<Connection>,
    session: String,
    pub recorder: Recorder,
    next_id: AtomicU64,
    /// What the agent says in this turn, for the history.
    pub said: Mutex<String>,
    /// Tokens of the last request with its answer.
    pub context: Mutex<u64>,
    /// The member of a team that works now, which clients may name.
    pub speaker: Mutex<Option<String>>,
}

impl Updates {
    pub fn new(connection: Arc<Connection>, session: String, recorder: Recorder, next_id: u64) -> Self {
        Self {
            connection,
            session,
            recorder,
            next_id: AtomicU64::new(next_id),
            said: Mutex::default(),
            context: Mutex::default(),
            speaker: Mutex::default(),
        }
    }

    pub fn next_id(&self) -> u64 {
        self.next_id.load(Ordering::Relaxed)
    }

    fn send(&self, update: &Value) {
        self.connection.notify("session/update", json!({ "sessionId": self.session, "update": update }));
    }

    pub fn update(&self, update: Value) {
        self.recorder.record(&update);
        self.send(&update);
    }

    /// Shows a stored conversation again.
    pub fn replay(&self) {
        self.recorder.replay().iter().for_each(|update| self.send(update));
    }

    pub fn text(&self, text: &str) {
        if !text.is_empty() {
            lock(&self.said).push_str(text);
            self.chunk("agent_message_chunk", text);
        }
    }

    /// For the user, not from the model: `take_notices` in `src/acp/mod.rs` of persuader has the same form, by which
    /// workflows leave it out.
    pub fn notice(&self, text: &str) {
        self.chunk("agent_message_chunk", &format!("\n\n> {}\n", text.replace('\n', "\n> ")));
    }

    pub fn thought(&self, text: &str) {
        if !text.is_empty() {
            self.chunk("agent_thought_chunk", text);
        }
    }

    fn chunk(&self, kind: &str, text: &str) {
        self.update(json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } }));
    }

    pub fn todos(&self, todos: &[Todo]) {
        let entries: Vec<Value> = todos
            .iter()
            .map(|Todo { text, status }| json!({ "content": text, "priority": "medium", "status": status }))
            .collect();
        self.update(json!({ "sessionUpdate": "plan", "entries": entries }));
    }

    /// Returns the id of the call.
    pub fn tool_call(&self, title: &str, kind: &str, input: &Value, content: Option<&Value>) -> String {
        let id = format!("tool-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let mut update = json!({
            "sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": kind, "status": "in_progress",
            "rawInput": input,
        });
        if let Some(content) = content {
            update["content"] = json!([content]);
        }
        if let Some(agent) = &*lock(&self.speaker) {
            update["_meta"] = json!({ "persuader": { "agent": agent } });
        }
        self.update(update);
        id
    }

    /// `output`: None leaves the content as it is.
    pub fn tool_done(&self, id: &str, failed: bool, output: Option<&str>) {
        let status = if failed { "failed" } else { "completed" };
        let mut update = json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": status });
        if let Some(text) = output {
            let text = cut(text, MAX_OUTPUT);
            update["content"] = json!([{ "type": "content", "content": { "type": "text", "text": text } }]);
        }
        self.update(update);
    }

    /// Asks the user. `always` names the option that also allows later calls. Returns the id of the option that allows
    /// it; `None` when the user rejects it, or is gone.
    pub async fn ask(&self, tool_call: Value, always: Option<&str>) -> Option<String> {
        let mut options = vec![json!({ "optionId": "allow_once", "name": "Allow", "kind": "allow_once" })];
        if let Some(name) = always {
            options.push(json!({ "optionId": "allow_always", "name": name, "kind": "allow_always" }));
        }
        options.push(json!({ "optionId": "reject_once", "name": "Reject", "kind": "reject_once" }));
        let params = json!({ "sessionId": self.session, "toolCall": tool_call, "options": options });
        let answer = self.connection.request("session/request_permission", params).await.ok()?;
        let outcome = &answer["outcome"];
        let option = outcome["optionId"].as_str().filter(|_| outcome["outcome"] == "selected")?;
        option.starts_with("allow").then(|| option.to_owned())
    }

    /// Lets the user fill in a form that is checked. None when they do not want to, or are gone.
    pub async fn fill(&self, form: &Form) -> Option<Map<String, Value>> {
        let agent = lock(&self.speaker).clone();
        let params = json!({ "sessionId": self.session, "form": form, "agent": agent });
        let answer = self.connection.request(FILL, params).await.ok()?;
        form.accept(&answer["values"]).ok()
    }
}

/// The start of a text that is longer than `most` characters.
pub fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}\n[... output shortened]", &text[..end]),
        None => text.to_owned(),
    }
}
