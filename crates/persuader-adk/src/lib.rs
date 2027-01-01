//! An agent on ADK-Rust that runs inside of the program that uses it: no other program has to be there or started.
//!
//! It speaks ACP on a stream, like `persuader --acp`, with the same config, rules for approvals, model library and stored
//! chats. So `persuader-agent` is the client of both, and windows and workflows need not know which one works. The loop
//! of model and tools, the models and MCP are those of ADK; `gate.rs` lets no tool run that the user has not allowed.
//!
//! What persuader has beyond that is missing here: search by meaning on the computer, skills, hooks and commands of
//! extensions, subagents, language servers, slash commands, architect mode and commits. The members of a team work one
//! after the other. `initialize` announces none of it.

mod approvals;
mod board;
mod chat;
pub mod documents;
mod extensions;
mod folders;
mod form;
mod gate;
mod mcp;
pub mod memory;
mod model;
mod profiles;
mod prompt;
mod rpc;
mod session;
mod store;
mod talk;
mod team;
mod tools;
mod undo;
mod updates;

pub use adk_core::Llm;
pub use chat::Chat;
pub use persuader_models::usage::Usage;

use anyhow::{Context, Result};
use rpc::{Connection, INVALID_PARAMS, METHOD_NOT_FOUND, RESOURCE_NOT_FOUND, RpcError};
use serde_json::{Value, json};
use session::Session;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use store::Store;
use tokio::io::{AsyncRead, AsyncWrite};

/// What the agent calls itself; `persuader-agent` knows it by this name.
pub const NAME: &str = "persuader-adk";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const PROTOCOL_VERSION: u64 = 1;
const MODES: [(&str, &str, &str); 2] =
    [("code", "Code", "The agent changes files"), ("ask", "Ask", "Answer questions without editing files")];

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the agent can do at all. What is missing is not offered to the model, so nobody can allow it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tools {
    /// Reads, searches and edits the files of its folders.
    pub files: bool,
    pub commands: bool,
    /// Reads web pages.
    pub fetch: bool,
    /// Asks the user with a form, see [`persuader_workflows::Form`]. It reaches nobody but them.
    pub forms: bool,
}

impl Tools {
    pub const ALL: Self = Self { files: true, commands: true, fetch: true, forms: true };
}

impl Options {
    /// For the user of this computer, with their own config and rules. `chats`: they can go on with them later.
    pub fn of_user(chats: bool) -> Self {
        Self {
            state: persuader_config::state_dir(),
            sessions: chats,
            memory: true,
            documents: true,
            extensions: true,
            ..Self::default()
        }
    }
}

/// How an agent works. The default is that of a program on the computer of its user.
#[derive(Clone)]
pub struct Options {
    pub tools: Tools,
    /// The folder with `.persuader.conf.json` and `models.json`, in place of that of the user.
    pub config: Option<PathBuf>,
    /// Whether the config files of the project count. They can only make the rules for approvals stricter.
    pub project_config: bool,
    /// Whether the agent gets `AGENTS.md` and the like of the project.
    pub project_instructions: bool,
    /// Whether the agent knows and writes notes, see [`memory`].
    pub memory: bool,
    /// Whether the agent may search the documents of the project and the user, see [`documents`].
    pub documents: bool,
    /// Searches in documents that are elsewhere, too.
    pub search: Option<documents::Search>,
    /// Whether the extensions that the user has allowed are used.
    pub extensions: bool,
    /// An `approvals` section that replaces those of the config files. Then `yes-always` and `brave` do not count either.
    pub approvals: Option<Value>,
    /// Writes what the models have used to `usage/` of this folder, like persuader.
    pub state: Option<PathBuf>,
    /// Keeps the chats in `sessions/` of `state`, too.
    pub sessions: bool,
    /// The Kanban board of the folder on which the team of the board works, one item for each message `/board next`.
    pub board: Option<String>,
    /// Environment variables that no command and no MCP server gets.
    pub hidden: Vec<String>,
    /// Answers in place of the models of the config, for tests.
    pub model: Option<Arc<dyn Llm>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tools: Tools::ALL,
            config: None,
            project_config: true,
            project_instructions: true,
            memory: false,
            documents: false,
            search: None,
            extensions: false,
            approvals: None,
            state: None,
            sessions: false,
            board: None,
            hidden: Vec::new(),
            model: None,
        }
    }
}

fn internal(error: anyhow::Error) -> RpcError {
    RpcError::internal(format!("{error:#}"))
}

/// Works as an ACP agent until the other side closes the stream.
pub async fn serve(
    options: Options,
    reader: impl AsyncRead + Unpin + Send + 'static,
    writer: impl AsyncWrite + Unpin + Send + 'static,
) -> Result<()> {
    let rpc::Transport { connection, mut requests, writer } = rpc::start(reader, writer);
    let mut server = Server {
        store: options.state.as_ref().filter(|_| options.sessions).map(|state| Store(state.join("sessions"))),
        options,
        connection: Arc::clone(&connection),
        sessions: HashMap::new(),
    };
    while let Some(mut request) = requests.recv().await {
        let cancelled = request.cancelled.take();
        let result = server.answer(&request.method, &request.params, cancelled).await;
        connection.respond(request.id, result);
    }
    for session in server.sessions.values() {
        session.close().await;
    }
    drop(server);
    connection.close();
    writer.await.context("the agent could not say everything")
}

struct Server {
    options: Options,
    store: Option<Store>,
    connection: Arc<Connection>,
    sessions: HashMap<String, Session>,
}

fn id_of(params: &Value) -> Result<&str, RpcError> {
    params["sessionId"].as_str().ok_or_else(|| RpcError::invalid_params("`sessionId` is missing"))
}

impl Server {
    fn session(&mut self, params: &Value) -> Result<&mut Session, RpcError> {
        let id = id_of(params)?;
        self.sessions.get_mut(id).ok_or_else(|| RpcError::invalid_params(format!("unknown session `{id}`")))
    }

    async fn answer(
        &mut self,
        method: &str,
        params: &Value,
        cancelled: Option<tokio::sync::oneshot::Receiver<()>>,
    ) -> Result<Value, RpcError> {
        match (method, self.store.clone()) {
            ("initialize", store) => Ok(initialized(store.is_some())),
            ("authenticate", _) => Ok(json!({})),
            ("session/new", _) => {
                let id = uuid::Uuid::new_v4().to_string();
                self.open(&id, params, None).await?;
                let mut state = self.state(&id)?;
                state["sessionId"] = json!(id);
                Ok(state)
            }
            ("session/load", Some(store)) => {
                let id = id_of(params)?;
                let stored = store
                    .load(id)
                    .map_err(|error| RpcError::new(RESOURCE_NOT_FOUND, format!("{error:#}")))?;
                // Opened again: the old one would go on using its servers.
                if let Some(old) = self.sessions.remove(id) {
                    old.close().await;
                }
                self.open(id, params, Some(stored)).await?;
                self.state(id)
            }
            ("session/list", Some(store)) => {
                Ok(json!({ "sessions": store.list(params["cwd"].as_str().map(Path::new)) }))
            }
            ("session/delete", Some(store)) => {
                let id = id_of(params)?;
                if let Some(open) = self.sessions.get(id) {
                    open.forget();
                }
                store.delete(id).map_err(internal)?;
                Ok(json!({}))
            }
            ("session/prompt", _) => self.session(params)?.prompt(params, cancelled).await,
            ("session/set_mode", _) => {
                let session = self.session(params)?;
                session.set_mode(params["modeId"].as_str().unwrap_or_default())?;
                session.save();
                Ok(json!({}))
            }
            ("session/set_config_option", _) => {
                let session = self.session(params)?;
                session.set_option(params)?;
                session.save();
                Ok(json!({ "configOptions": session.options() }))
            }
            _ => match method.strip_prefix("_persuader/") {
                Some(extension) => self.session(params)?.extension(extension, params).await,
                None => Err(RpcError::new(METHOD_NOT_FOUND, format!("method `{method}` is not supported"))),
            },
        }
    }

    async fn open(
        &mut self,
        id: &str,
        params: &Value,
        stored: Option<store::Stored>,
    ) -> Result<(), RpcError> {
        let folder = params["cwd"].as_str().map(PathBuf::from).filter(|folder| folder.is_absolute());
        let folder = folder.ok_or_else(|| RpcError::new(INVALID_PARAMS, "`cwd` must be an absolute path"))?;
        let opened = session::Open {
            id,
            folder,
            others: params["additionalDirectories"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|folder| folder.as_str().map(PathBuf::from))
                .filter(|folder| folder.is_absolute())
                .collect(),
            servers: &params["mcpServers"],
            store: self.store.clone(),
            stored,
        };
        let session =
            Session::open(&self.options, Arc::clone(&self.connection), opened).await.map_err(internal)?;
        self.sessions.insert(id.to_owned(), session);
        Ok(())
    }

    fn state(&self, id: &str) -> Result<Value, RpcError> {
        let session = self.sessions.get(id).ok_or_else(|| RpcError::internal("the session is gone"))?;
        Ok(json!({ "modes": session.modes(), "configOptions": session.options() }))
    }
}

fn initialized(stores: bool) -> Value {
    let sessions = if stores {
        json!({ "list": {}, "delete": {}, "additionalDirectories": {} })
    } else {
        json!({ "additionalDirectories": {} })
    };
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "agentCapabilities": {
            "loadSession": stores,
            "sessionCapabilities": sessions,
            "promptCapabilities": { "image": false, "audio": false, "embeddedContext": false },
            "mcpCapabilities": { "http": true, "sse": false },
            "_meta": { "persuader": { "files": true, "undo": true, "team": true } },
        },
        "authMethods": [],
        "agentInfo": { "name": NAME, "title": "ADK agent", "version": VERSION },
    })
}
