//! Stored sessions, in the folder and the format of persuader (`src/acp/sessions.rs`), so that both can go on with a chat
//! of the other. One file per session with a line for the list, one with the state, and the updates to show again.

use crate::lock;
use crate::tools::todo::Todo;
use anyhow::{Context, Result, ensure};
use persuader_models::usage::Usage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// The oldest sessions beyond this number are deleted.
const MAX_SESSIONS: usize = 100;
/// The oldest updates beyond this size are dropped.
const MAX_BYTES: usize = 4 << 20;
/// An edit with more text is stored without its diff.
const MAX_DIFF: usize = 256 << 10;
const MAX_TITLE: usize = 80;

#[derive(Clone)]
pub struct Store(pub PathBuf);

/// A file in the chat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatFile {
    pub path: PathBuf,
    #[serde(default)]
    pub read_only: bool,
}

/// What was said, without the tool calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// `user` or `assistant`.
    pub role: String,
    pub content: String,
}

/// What a session goes on with.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    pub mode: Option<String>,
    /// Only if it is not that of the config.
    pub model: Option<String>,
    /// The agent profile that the user has chosen, or `none`.
    pub profile: Option<String>,
    pub files: Vec<ChatFile>,
    pub messages: Vec<Message>,
    pub next_tool_call: u64,
    pub usage: Option<Usage>,
    pub context_used: u64,
    pub todos: Option<Vec<Todo>>,
}

pub struct Stored {
    title: Option<String>,
    shortened: bool,
    pub state: State,
    updates: Vec<Value>,
}

impl Store {
    /// Ids come from the window, so they must not lead to other files.
    fn path(&self, id: &str) -> Result<PathBuf> {
        let fine =
            !id.is_empty() && id.len() <= 100 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        ensure!(fine, "invalid session id");
        Ok(self.0.join(format!("{id}.jsonl")))
    }

    /// The newest first.
    fn files(&self) -> Vec<PathBuf> {
        let mut files: Vec<(PathBuf, SystemTime)> = fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "jsonl"))
            .filter_map(|path| Some((path.clone(), path.metadata().ok()?.modified().ok()?)))
            .collect();
        files.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));
        files.into_iter().map(|(path, _)| path).collect()
    }

    /// The ACP `SessionInfo`s of one folder, the newest first.
    pub fn list(&self, folder: Option<&Path>) -> Vec<Value> {
        let info = |path: PathBuf| {
            let mut line = String::new();
            BufReader::new(fs::File::open(path).ok()?).read_line(&mut line).ok()?;
            let info = serde_json::from_str::<Value>(&line).ok()?["info"].take();
            let stored = Path::new(info["cwd"].as_str()?);
            folder.is_none_or(|folder| same(folder, stored)).then_some(info)
        };
        self.files().into_iter().filter_map(info).collect()
    }

    pub fn load(&self, id: &str) -> Result<Stored> {
        let text =
            fs::read_to_string(self.path(id)?).with_context(|| format!("there is no session `{id}`"))?;
        let mut lines =
            text.lines().map(|line| serde_json::from_str::<Value>(line).context("the session is damaged"));
        let mut next = || lines.next().context("the session is incomplete")?;
        let (head, state) = (next()?, next()?);
        Ok(Stored {
            title: head["info"]["title"].as_str().map(str::to_owned),
            shortened: head["shortened"] == true,
            state: serde_json::from_value(state).context("the session is damaged")?,
            updates: lines.collect::<Result<_>>()?,
        })
    }

    /// One that does not exist is no error.
    pub fn delete(&self, id: &str) -> Result<()> {
        match fs::remove_file(self.path(id)?) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(error).context("could not delete the session")
            }
            _ => Ok(()),
        }
    }

    /// Replaces the file at once, so a crash never leaves half a session.
    fn write(&self, id: &str, text: &str) -> Result<()> {
        let path = self.path(id)?;
        fs::create_dir_all(&self.0)?;
        if !path.exists() {
            self.files().iter().skip(MAX_SESSIONS - 1).for_each(|old| _ = fs::remove_file(old));
        }
        let draft = path.with_extension("tmp");
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        // A conversation can quote private files.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&draft)?.write_all(text.as_bytes())?;
        fs::rename(&draft, &path)?;
        Ok(())
    }
}

fn same(one: &Path, other: &Path) -> bool {
    one == other || matches!((one.canonicalize(), other.canonicalize()), (Ok(one), Ok(other)) if one == other)
}

#[derive(Default)]
struct Recorded {
    title: Option<String>,
    shortened: bool,
    updates: Vec<Value>,
}

/// Collects what a session shows.
pub struct Recorder {
    /// `None`: the session is not stored, or not any more.
    store: Mutex<Option<Store>>,
    recorded: Mutex<Recorded>,
}

fn chunk(kind: &str, text: &str) -> Value {
    json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } })
}

impl Recorder {
    pub fn new(store: Option<Store>, stored: Option<Stored>) -> Self {
        let recorded =
            stored.map(|Stored { title, shortened, updates, .. }| Recorded { title, shortened, updates });
        Self { store: Mutex::new(store), recorded: Mutex::new(recorded.unwrap_or_default()) }
    }

    /// What shows the conversation so far.
    pub fn replay(&self) -> Vec<Value> {
        let recorded = lock(&self.recorded);
        let note =
            recorded.shortened.then(|| chunk("agent_message_chunk", "*Earlier messages are not stored.*"));
        note.into_iter().chain(recorded.updates.iter().cloned()).collect()
    }

    /// Adds the message of the user, the first one as the title.
    pub fn user_message(&self, text: &str) {
        self.record(&chunk("user_message_chunk", text));
        let mut recorded = lock(&self.recorded);
        if let Some(line) = text.lines().map(str::trim).find(|line| !line.is_empty())
            && recorded.title.is_none()
        {
            let mut title: String = line.chars().take(MAX_TITLE).collect();
            if title.len() < line.len() {
                title.push('…');
            }
            recorded.title = Some(title);
        }
    }

    pub fn record(&self, update: &Value) {
        if lock(&self.store).is_none() {
            return;
        }
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let updates = &mut lock(&self.recorded).updates;
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" => {
                let text = update["content"]["text"].as_str().unwrap_or_default();
                if let Some(last) = updates.last_mut()
                    && last["sessionUpdate"] == kind
                    && let Value::String(all) = &mut last["content"]["text"]
                {
                    all.push_str(text);
                } else {
                    updates.push(update.clone());
                }
            }
            "user_message_chunk" | "tool_call_update" => updates.push(update.clone()),
            "session_info_update" if !update["_meta"]["persuader"]["usage"].is_null() => {
                updates.push(update.clone())
            }
            "tool_call" => {
                let size = |key: &str| update["content"][0][key].as_str().map_or(0, str::len);
                let is_large = size("oldText") + size("newText") > MAX_DIFF;
                let mut update = update.clone();
                if is_large {
                    let text = json!({ "type": "text", "text": "The diff was too large to store." });
                    update["content"] = json!([{ "type": "content", "content": text }]);
                }
                updates.push(update);
            }
            // The rest describes the state, not the conversation.
            _ => {}
        }
    }

    /// Stops storing a session that was deleted.
    pub fn forget(&self) {
        *lock(&self.store) = None;
    }

    /// Writes the session if anything was said in it.
    pub fn save(&self, id: &str, folder: &Path, state: &State) -> Result<()> {
        let store = lock(&self.store);
        let mut recorded = lock(&self.recorded);
        let Some(store) = store.as_ref().filter(|_| !recorded.updates.is_empty()) else { return Ok(()) };
        let mut lines: Vec<String> = recorded.updates.iter().map(Value::to_string).collect();
        let mut size: usize = lines.iter().map(String::len).sum();
        let mut dropped = 0;
        while size > MAX_BYTES && dropped < lines.len() {
            size -= lines[dropped].len();
            dropped += 1;
        }
        if dropped > 0 {
            lines.drain(..dropped);
            recorded.updates.drain(..dropped);
            recorded.shortened = true;
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let head = json!({
            "version": 1,
            "shortened": recorded.shortened,
            "info": { "sessionId": id, "cwd": folder.to_string_lossy(), "title": recorded.title, "updatedAt": now },
        });
        let text = format!("{head}\n{}\n{}\n", serde_json::to_string(state)?, lines.join("\n"));
        store.write(id, &text).with_context(|| format!("could not store the chat in {}", store.0.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_listed_loaded_and_deleted() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store(temp.path().join("sessions"));
        let recorder = Recorder::new(Some(store.clone()), None);
        let state = State { mode: Some("ask".into()), ..State::default() };
        recorder.save("a-1", temp.path(), &state).unwrap();
        assert!(store.list(None).is_empty());
        recorder.user_message("\n Fix it\nplease");
        recorder.record(&chunk("agent_message_chunk", "Do"));
        recorder.record(&chunk("agent_message_chunk", "ne"));
        recorder.save("a-1", temp.path(), &state).unwrap();
        assert_eq!(store.list(Some(temp.path()))[0]["title"], "Fix it");
        assert!(store.list(Some(Path::new("/elsewhere"))).is_empty());
        let stored = store.load("a-1").unwrap();
        assert_eq!((stored.updates.len(), stored.state.mode.as_deref()), (2, Some("ask")));
        assert_eq!(stored.updates[1]["content"]["text"], "Done");
        assert!(store.load("../a-1").is_err());
        store.delete("a-1").unwrap();
        store.delete("a-1").unwrap();
        recorder.forget();
        recorder.save("a-1", temp.path(), &state).unwrap();
        assert!(store.load("a-1").is_err());
    }

    /// Written by persuader 0.21, which says more in some places.
    #[test]
    fn a_chat_of_persuader_goes_on() {
        let temp = tempfile::tempdir().unwrap();
        let state = json!({
            "mode": "architect", "profile": null, "model": null, "nextToolCall": 3, "contextUsed": 10, "todos": null,
            "files": [{ "path": "/x/a.rs", "readOnly": true }], "messages": [{ "role": "user", "content": "Hi" }],
            "usage": { "requests": 1, "promptTokens": 5, "completionTokens": 2, "cachedTokens": 0, "cost": null,
                       "unpriced": 1, "estimated": 0 },
        });
        let head = json!({ "version": 1, "shortened": false, "info": { "sessionId": "p", "cwd": "/x", "title": "Hi" } });
        fs::write(
            temp.path().join("p.jsonl"),
            format!("{head}\n{state}\n{}\n", chunk("user_message_chunk", "Hi")),
        )
        .unwrap();
        let stored = Store(temp.path().to_path_buf()).load("p").unwrap();
        assert!(stored.state.files[0].read_only && stored.state.messages[0].content == "Hi");
        assert_eq!(stored.state.usage.unwrap().prompt_tokens, 5);
    }
}
