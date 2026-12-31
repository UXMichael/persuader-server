//! Runs `persuader --acp` for the workbench and for workflows and speaks the client side of
//! ACP (newline-delimited JSON-RPC 2.0 on the agent's stdin/stdout).
//!
//! The agent ends when its stdin closes and then shuts down its MCP servers.
//! So stopping means closing stdin; killing is only the fallback. The same
//! happens by itself when this process exits.

#[cfg(any(test, feature = "fake"))]
pub mod fake;

use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::time::timeout;

/// The ACP version spoken here.
const PROTOCOL_VERSION: u64 = 1;
/// The oldest CLI that works; an older one does not know [`EDIT_FORMAT`] and applies
/// edits in a reply without asking, or knows nothing of the other folders of a workspace.
pub const MIN_VERSION: (u64, u64, u64) = (0, 21, 0);
/// The edit format where the user has chosen none: the agent changes files only with its tools,
/// so that the user's rules cover every edit.
const EDIT_FORMAT: (&str, &str) = ("PERSUADER_DEFAULT_EDIT_FORMAT", "tools");
/// Startup may ask the LLM server and download model metadata.
const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(60);
/// Time to shut down MCP servers before the agent is killed.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// Lines of the agent's stderr kept to explain a failure.
const LOG_LINES: usize = 200;
/// The session config option with the model.
const MODEL_OPTION: &str = "model";
/// The one with the agent profile; missing when the config has no profiles.
pub const PROFILE_OPTION: &str = "profile";
const METHOD_NOT_FOUND: i64 = -32601;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The program that starts the agent, as it introduces itself.
#[derive(Debug, Clone, Copy)]
pub struct ClientInfo {
    pub name: &'static str,
    pub version: &'static str,
}

/// What went wrong, with the last lines the agent wrote to stderr.
#[derive(Debug, Clone, Serialize)]
pub struct AgentError {
    pub message: String,
    pub log: Vec<String>,
}

impl AgentError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), log: Vec::new() }
    }

    /// With the end of the log, which usually has the reason.
    pub fn in_words(&self) -> String {
        const LINES: usize = 5;
        let log = &self.log[self.log.len().saturating_sub(LINES)..];
        [std::slice::from_ref(&self.message), log].concat().join("\n")
    }
}

/// A started agent, ready for prompts.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    pub version: String,
    /// The ACP `SessionModeState`: the current and the available chat modes.
    pub modes: Value,
    /// The model of the session; `None` if this version cannot change it.
    pub model: Option<String>,
    /// ACP `configOptions`, with the agent profiles if the config has some.
    pub options: Value,
    /// Whether this version can manage the files in the chat.
    pub files: bool,
    /// Whether this version can take back its edits.
    pub undo: bool,
    /// Whether this version can manage memory notes and documents.
    pub memory: bool,
    pub docs: bool,
    /// Whether this version shows the team.
    pub team: bool,
    /// Whether this version stores its sessions.
    pub sessions: bool,
    pub session_id: String,
}

/// What a started agent reports to the frontend, in order.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
// They are sent one by one, so boxes would save nothing.
#[expect(clippy::large_enum_variant)]
pub enum AgentEvent {
    /// An ACP `session/update`.
    Update { update: Value },
    /// The agent waits for the user's decision, see [`Client::answer`].
    Permission {
        id: u64,
        title: String,
        /// The arguments of the tool call, if it has any.
        input: Value,
        /// The ACP kind of the call: `edit`, `execute`, `fetch`, ...
        kind: Value,
        /// ACP `ToolCallContent`: the change an edit would make.
        content: Value,
        /// The `approvals` section that would answer this question.
        rule: Value,
        /// The team member or subagent that asks; null for the agent of the chat.
        agent: Value,
        /// ACP `PermissionOption`s: `optionId`, `name` and `kind`.
        options: Value,
    },
    /// The answer to a prompt is complete or failed.
    TurnEnded { stop_reason: Option<String>, error: Option<String> },
    /// The agent was ready and ended without being asked to.
    Exited(AgentError),
}

pub type OnEvent = Arc<dyn Fn(AgentEvent) + Send + Sync>;

/// A permission request the user has not decided yet.
struct OpenPermission {
    /// The agent's id of the request.
    request: Value,
    options: Vec<String>,
}

/// Ids of permission requests, unique across agents: a late click can never
/// approve a request of the next agent, whose own ids start again at 0.
static NEXT_PERMISSION: AtomicU64 = AtomicU64::new(0);

type Pending = HashMap<u64, oneshot::Sender<Result<Value, String>>>;

/// The JSON-RPC connection to the agent.
struct Client {
    /// `None` once closed.
    out: Mutex<Option<mpsc::UnboundedSender<Value>>>,
    /// `None` once the agent closed its side, so no request waits forever.
    pending: Mutex<Option<Pending>>,
    next_id: AtomicU64,
    permissions: Mutex<HashMap<u64, OpenPermission>>,
}

impl Client {
    fn start(
        reader: impl AsyncRead + Unpin + Send + 'static,
        mut writer: impl AsyncWrite + Unpin + Send + 'static,
        on_event: OnEvent,
    ) -> Arc<Self> {
        let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
        let client = Arc::new(Self {
            out: Mutex::new(Some(out)),
            pending: Mutex::new(Some(HashMap::new())),
            next_id: AtomicU64::new(0),
            permissions: Mutex::new(HashMap::new()),
        });
        // Ends after `close`, which drops the writer: the agent sees the end
        // of its stdin.
        tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                let line = format!("{message}\n");
                if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                    break;
                }
            }
        });
        let receiving = Arc::clone(&client);
        tokio::spawn(async move {
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                // Anything else on stdout is no protocol message; skip it.
                if let Ok(message) = serde_json::from_str(&line) {
                    receiving.route(&message, &on_event);
                }
            }
            lock(&receiving.pending).take();
        });
        client
    }

    fn send(&self, message: Value) -> bool {
        lock(&self.out).as_ref().is_some_and(|out| out.send(message).is_ok())
    }

    fn close(&self) {
        lock(&self.out).take();
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn route(&self, message: &Value, on_event: &OnEvent) {
        let id = message.get("id").filter(|id| !id.is_null());
        match (message.get("method").and_then(Value::as_str), id) {
            (Some("session/request_permission"), Some(request)) => {
                let params = &message["params"];
                let options = &params["options"];
                let id = NEXT_PERMISSION.fetch_add(1, Ordering::Relaxed);
                let open = OpenPermission {
                    request: request.clone(),
                    options: options
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|option| Some(option["optionId"].as_str()?.to_string()))
                        .collect(),
                };
                lock(&self.permissions).insert(id, open);
                on_event(AgentEvent::Permission {
                    id,
                    title: params["toolCall"]["title"].as_str().unwrap_or("Unnamed tool call").to_string(),
                    input: params["toolCall"]["rawInput"].clone(),
                    kind: params["toolCall"]["kind"].clone(),
                    content: params["toolCall"]["content"].clone(),
                    rule: params["toolCall"]["_meta"]["persuader"]["approvals"].clone(),
                    agent: params["toolCall"]["_meta"]["persuader"]["agent"].clone(),
                    options: options.clone(),
                });
            }
            // The app offers the agent nothing else.
            (Some(method), Some(id)) => {
                self.send(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": METHOD_NOT_FOUND, "message": format!("`{method}` is not supported")},
                }));
            }
            (Some("session/update"), None) => {
                on_event(AgentEvent::Update { update: message["params"]["update"].clone() })
            }
            (None, Some(id)) => {
                let waiting = id.as_u64().and_then(|id| lock(&self.pending).as_mut()?.remove(&id));
                if let Some(sender) = waiting {
                    let result = match message.get("error") {
                        Some(error) => Err(error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown error")
                            .to_string()),
                        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = sender.send(result);
                }
            }
            _ => {}
        }
    }

    /// Answers a permission request once. Without an option it is rejected.
    fn answer(&self, id: u64, option: Option<&str>) -> Result<(), String> {
        let mut permissions = lock(&self.permissions);
        let open = permissions.get(&id).ok_or("the agent no longer waits for this decision")?;
        if let Some(option) = option
            && !open.options.iter().any(|offered| offered == option)
        {
            return Err(format!("the agent did not offer `{option}`"));
        }
        let outcome = match option {
            Some(option) => json!({"outcome": "selected", "optionId": option}),
            None => json!({"outcome": "cancelled"}),
        };
        self.send(json!({"jsonrpc": "2.0", "id": open.request, "result": {"outcome": outcome}}));
        permissions.remove(&id);
        Ok(())
    }

    /// Rejects what the user has not decided.
    fn reject_open_permissions(&self) {
        let open: Vec<u64> = lock(&self.permissions).keys().copied().collect();
        for id in open {
            let _ = self.answer(id, None);
        }
    }

    /// Sends a request right away; the returned future waits for its answer.
    fn request(
        &self,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, String>> + Send + use<> {
        const CLOSED: &str = "the connection to persuader was closed";
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        // On a closed connection the sender is dropped, which ends the wait.
        let open = lock(&self.pending).as_mut().map(|pending| pending.insert(id, sender)).is_some();
        let sent = open && self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        async move {
            if !sent {
                return Err(CLOSED.to_string());
            }
            receiver.await.unwrap_or_else(|_| Err(CLOSED.to_string()))
        }
    }
}

/// A running agent process.
pub struct Agent {
    client: Arc<Client>,
    log: Arc<Mutex<VecDeque<String>>>,
    /// How the process ended, `None` while it runs.
    exited: watch::Receiver<Option<String>>,
    kill: Arc<Notify>,
    /// Whether an exit is news: the agent was ready and nobody stopped it.
    watched: Arc<AtomicBool>,
    on_event: OnEvent,
    /// The ACP session, set once the agent is ready.
    session: OnceLock<String>,
    /// Whether a prompt is being answered.
    busy: Arc<AtomicBool>,
    /// The folder it works in.
    project: PathBuf,
    client_info: ClientInfo,
}

impl Agent {
    fn spawn(
        mut command: Command,
        client_info: ClientInfo,
        project: &Path,
        on_event: OnEvent,
    ) -> std::io::Result<Self> {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let missing = || std::io::Error::other("the process has no standard streams");
        let stdin = child.stdin.take().ok_or_else(missing)?;
        let stdout = child.stdout.take().ok_or_else(missing)?;
        let stderr = child.stderr.take().ok_or_else(missing)?;

        let log = Arc::new(Mutex::new(VecDeque::new()));
        let written = Arc::clone(&log);
        let logger = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut log = lock(&written);
                if log.len() == LOG_LINES {
                    log.pop_front();
                }
                log.push_back(line);
            }
        });

        let (ended, exited) = watch::channel(None);
        let kill = Arc::new(Notify::new());
        let watched = Arc::new(AtomicBool::new(false));
        let agent = Self {
            client: Client::start(stdout, stdin, Arc::clone(&on_event)),
            log: Arc::clone(&log),
            exited,
            kill: Arc::clone(&kill),
            watched: Arc::clone(&watched),
            on_event: Arc::clone(&on_event),
            session: OnceLock::new(),
            busy: Arc::new(AtomicBool::new(false)),
            project: project.to_path_buf(),
            client_info,
        };
        tokio::spawn(async move {
            let status = tokio::select! {
                status = child.wait() => status,
                () = kill.notified() => {
                    let _ = child.start_kill();
                    child.wait().await
                }
            };
            // The last lines usually hold the reason. An MCP server that
            // outlives the agent may keep the pipe open, so do not wait long.
            let _ = timeout(Duration::from_millis(500), logger).await;
            let message = match status {
                Ok(status) => format!("persuader ended unexpectedly ({status})"),
                Err(error) => format!("persuader ended unexpectedly: {error}"),
            };
            ended.send_replace(Some(message.clone()));
            if watched.load(Ordering::SeqCst) {
                on_event(AgentEvent::Exited(AgentError {
                    message,
                    log: lock(&log).iter().cloned().collect(),
                }));
            }
        });
        Ok(agent)
    }

    /// Like [`Self::spawn`], with an error for the user.
    pub fn launch(
        command: Command,
        client_info: ClientInfo,
        project: &Path,
        on_event: OnEvent,
    ) -> Result<Self, AgentError> {
        let program = command.as_std().get_program().to_os_string();
        Self::spawn(command, client_info, project, on_event).map_err(|error| {
            let program = program.to_string_lossy();
            AgentError::new(match error.kind() {
                std::io::ErrorKind::NotFound => {
                    format!("`{program}` was not found; install persuader or put it on the PATH")
                }
                _ => format!("could not start `{program}`: {error}"),
            })
        })
    }

    /// Checks that this is a suitable persuader and opens a session in
    /// `project`: a new one, or the `stored` one, whose conversation then
    /// arrives as events.
    /// `folders` are those the user has opened besides `project`, `servers` are ACP `mcpServers`, which
    /// the agent gets besides those of its config.
    pub async fn handshake(
        &self,
        project: &Path,
        folders: &[PathBuf],
        stored: Option<&str>,
        servers: &Value,
    ) -> Result<AgentInfo, String> {
        let initialize = self.client.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}},
                "clientInfo": {"name": self.client_info.name, "version": self.client_info.version},
            }),
        );
        let result = timeout(INITIALIZE_TIMEOUT, initialize)
            .await
            .map_err(|_| "persuader did not answer in time".to_string())??;
        let version = check_agent(&result)?;
        let capabilities = &result["agentCapabilities"];
        let sessions = capabilities["loadSession"] == true
            && capabilities["sessionCapabilities"]["list"].is_object()
            && capabilities["sessionCapabilities"]["delete"].is_object();
        let mut params = json!({"cwd": project.to_string_lossy(), "mcpServers": servers});
        // A stored session gets them again: they may have changed since.
        if !folders.is_empty() {
            params["additionalDirectories"] = json!(folders);
        }
        let method = match stored {
            Some(_) if !sessions => {
                return Err(format!("persuader {version} cannot continue a chat"));
            }
            Some(id) => {
                params["sessionId"] = json!(id);
                "session/load"
            }
            None => "session/new",
        };
        // Not limited: connecting MCP servers may download them first.
        let session = self.client.request(method, params).await?;
        let id = stored.or(session["sessionId"].as_str()).ok_or("persuader opened no session")?;
        let _ = self.session.set(id.to_string());
        let extensions = &result["agentCapabilities"]["_meta"]["persuader"];
        Ok(AgentInfo {
            version,
            modes: session["modes"].clone(),
            model: chosen_model(&session["configOptions"]),
            options: options_of(&session),
            files: extensions["files"] == true,
            undo: extensions["undo"] == true,
            memory: extensions["memory"] == true,
            docs: extensions["docs"] == true,
            team: extensions["team"] == true,
            sessions,
            session_id: id.to_string(),
        })
    }

    fn session(&self) -> Result<&str, String> {
        self.session.get().map(String::as_str).ok_or_else(|| "the agent is still starting".to_string())
    }

    /// Answers a [`AgentEvent::Permission`]; without an option it is rejected.
    pub fn answer(&self, id: u64, option: Option<&str>) -> Result<(), String> {
        self.client.answer(id, option)
    }

    /// Sends a prompt. The answer arrives as events, so its end cannot
    /// overtake the last piece of text.
    pub fn prompt(&self, text: &str) -> Result<(), String> {
        let params = json!({
            "sessionId": self.session()?,
            "prompt": [{"type": "text", "text": text}],
        });
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err("the agent is still working on the last message".to_string());
        }
        // Sent before returning, so a cancel cannot overtake it.
        let answer = self.client.request("session/prompt", params);
        let client = Arc::clone(&self.client);
        let busy = Arc::clone(&self.busy);
        let on_event = Arc::clone(&self.on_event);
        tokio::spawn(async move {
            let (stop_reason, error) = match answer.await {
                Ok(result) => (result["stopReason"].as_str().map(str::to_string), None),
                Err(error) => (None, Some(error)),
            };
            client.reject_open_permissions();
            busy.store(false, Ordering::SeqCst);
            on_event(AgentEvent::TurnEnded { stop_reason, error });
        });
        Ok(())
    }

    /// Ends the running turn; its `TurnEnded` follows.
    pub fn cancel(&self) {
        // ACP requires an answer to open permission requests.
        self.client.reject_open_permissions();
        if let Some(session) = self.session.get() {
            self.client.notify("session/cancel", json!({"sessionId": session}));
        }
    }

    pub async fn set_mode(&self, mode: &str) -> Result<(), String> {
        let params = json!({"sessionId": self.session()?, "modeId": mode});
        self.client.request("session/set_mode", params).await?;
        Ok(())
    }

    /// Changes the model of the session and returns the one then in use.
    pub async fn set_model(&self, model: &str) -> Result<String, String> {
        let options = self.set_option(MODEL_OPTION, model).await?;
        chosen_model(&options).ok_or_else(|| "persuader did not name the model".to_string())
    }

    /// Changes a config option of the session and returns all of them, because
    /// one can change others: a profile brings its mode and model.
    pub async fn set_option(&self, id: &str, value: &str) -> Result<Value, String> {
        let params = json!({"sessionId": self.session()?, "configId": id, "value": value});
        let result = self.call("session/set_config_option", params).await?;
        Ok(options_of(&result))
    }

    /// Calls one of persuader's extensions of ACP, `_persuader/<method>`.
    pub async fn extension(&self, method: &str, mut params: Value) -> Result<Value, String> {
        params["sessionId"] = json!(self.session()?);
        self.call(&format!("_persuader/{method}"), params).await
    }

    /// A request that is only possible between two answers.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        // The agent would answer only after the turn.
        if self.busy.load(Ordering::SeqCst) {
            return Err("the agent is still working on the last message".to_string());
        }
        self.client.request(method, params).await
    }

    /// Explains a failed handshake: when the process died, that is the reason.
    async fn explain(&self, message: String) -> AgentError {
        let mut exited = self.exited.clone();
        let ended = timeout(Duration::from_secs(1), exited.wait_for(Option::is_some)).await;
        let message = match ended {
            Ok(Ok(reason)) => reason.clone().unwrap_or(message),
            _ => message,
        };
        AgentError { message, log: lock(&self.log).iter().cloned().collect() }
    }

    pub async fn stop(&self) {
        self.watched.store(false, Ordering::SeqCst);
        // Older agents finish a turn before they notice the closed stdin.
        self.cancel();
        self.client.close();
        let mut exited = self.exited.clone();
        if timeout(STOP_TIMEOUT, exited.wait_for(Option::is_some)).await.is_err() {
            self.kill.notify_one();
            let _ = exited.wait_for(Option::is_some).await;
        }
    }
}

/// An agent that works at one step of a workflow.
pub struct StepAgent(Agent);

impl StepAgent {
    /// Starts the process; [`Self::open`] has to follow. In between `stop` can already end it.
    pub fn launch(
        command: Command,
        client_info: ClientInfo,
        folder: &Path,
        on_event: impl Fn(AgentEvent) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let agent = Agent::launch(command, client_info, folder, Arc::new(on_event));
        Ok(Self(agent.map_err(|error| error.in_words())?))
    }

    /// Gets it ready and returns the model it answers with.
    /// `folders` are those of the workspace besides its own.
    pub async fn open(
        &self,
        folders: &[PathBuf],
        servers: &Value,
        mode: &str,
        model: Option<&str>,
    ) -> Result<Option<String>, String> {
        let opened = self.0.handshake(&self.0.project, folders, None, servers);
        let info = match opened.await {
            Ok(info) => info,
            Err(message) => return Err(self.0.explain(message).await.in_words()),
        };
        self.0.watched.store(true, Ordering::SeqCst);
        if self.0.exited.borrow().is_some() {
            return Err(self.0.explain(String::new()).await.in_words());
        }
        if info.modes["currentModeId"] != mode {
            self.0.set_mode(mode).await?;
        }
        match model {
            Some(model) => self.0.set_model(model).await.map(Some),
            None => Ok(info.model),
        }
    }

    /// Its end is a [`AgentEvent::TurnEnded`], or [`AgentEvent::Exited`].
    pub fn prompt(&self, text: &str) -> Result<(), String> {
        self.0.prompt(text)
    }

    pub fn answer(&self, id: u64, option: Option<&str>) -> Result<(), String> {
        self.0.client.answer(id, option)
    }

    /// Ends what it does at the moment and rejects its questions; [`AgentEvent::TurnEnded`] follows.
    pub fn interrupt(&self) {
        self.0.cancel();
    }

    pub async fn stop(&self) {
        self.0.stop().await;
    }
}

/// The `configOptions` of a result; older versions have none.
fn options_of(result: &Value) -> Value {
    let options = &result["configOptions"];
    if options.is_array() { options.clone() } else { json!([]) }
}

/// The current value of the model option among ACP `configOptions`.
fn chosen_model(options: &Value) -> Option<String> {
    let option = options.as_array()?.iter().find(|option| option["id"] == MODEL_OPTION)?;
    option["currentValue"].as_str().map(str::to_string)
}

/// The version from an `initialize` result if it can be worked with.
fn check_agent(result: &Value) -> Result<String, String> {
    let info = |key: &str| result["agentInfo"][key].as_str().unwrap_or_default();
    if info("name") != "persuader" {
        return Err("the program that answered is not persuader".to_string());
    }
    let version = info("version");
    let (major, minor, patch) = MIN_VERSION;
    if parse_version(version).is_none_or(|version| version < MIN_VERSION) {
        return Err(format!("persuader {version} is too old, {major}.{minor}.{patch} or newer is needed"));
    }
    if result["protocolVersion"].as_u64() != Some(PROTOCOL_VERSION) {
        return Err(format!(
            "persuader {version} speaks another protocol version; this program needs an update"
        ));
    }
    Ok(version.to_string())
}

/// `1.2.3` or `1.2.3-beta.1` (counted as 1.2.3).
fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split(['-', '+']).next()?.split('.');
    let mut next = || parts.next()?.parse().ok();
    Some((next()?, next()?, next()?))
}

/// The CLI next to this program (bundled, or `target/debug`), else the one on PATH.
pub fn program() -> PathBuf {
    let name = format!("persuader{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|app| Some(app.parent()?.join(&name)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("persuader"))
}

/// `board`: the Kanban board its team works on.
pub fn command(program: &Path, project: &Path, board: Option<&str>) -> Command {
    let mut command = Command::new(program);
    // The project folder decides which project config the agent reads.
    command.arg("--acp").current_dir(project);
    command.env(EDIT_FORMAT.0, EDIT_FORMAT.1);
    if let Some(board) = board {
        // One argument, so that no name can be an option.
        command.arg(format!("--board={board}"));
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// The agent of one task.
pub struct Slot {
    client_info: ClientInfo,
    /// Changed only while held, so starting and stopping do not overlap.
    current: tokio::sync::Mutex<Option<(u64, Arc<Agent>)>>,
    next_id: AtomicU64,
}

impl Slot {
    pub fn new(client_info: ClientInfo) -> Self {
        Self { client_info, current: tokio::sync::Mutex::default(), next_id: AtomicU64::new(0) }
    }

    /// Whether its agent works in `folder` or below it.
    pub async fn works_in(&self, folder: &Path) -> bool {
        let current = self.current.lock().await;
        current.as_ref().is_some_and(|(_, agent)| agent.project.starts_with(folder))
    }

    /// Starts an agent in place of the current one and waits until it is ready.
    pub async fn start(
        &self,
        command: Command,
        project: &Path,
        folders: &[PathBuf],
        session: Option<&str>,
        on_event: OnEvent,
    ) -> Result<AgentInfo, AgentError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let agent = {
            let mut current = self.current.lock().await;
            if let Some((_, old)) = current.take() {
                old.stop().await;
            }
            let agent = Agent::launch(command, self.client_info, project, on_event)?;
            let agent = Arc::new(agent);
            *current = Some((id, Arc::clone(&agent)));
            agent
        };
        // Not locked here, so `stop` can end an agent that hangs at startup.
        match agent.handshake(project, folders, session, &json!([])).await {
            Ok(info) => {
                agent.watched.store(true, Ordering::SeqCst);
                if agent.exited.borrow().is_some() {
                    return Err(agent.explain(String::new()).await);
                }
                Ok(info)
            }
            Err(message) => {
                let error = agent.explain(message).await;
                agent.stop().await;
                let mut current = self.current.lock().await;
                if current.as_ref().is_some_and(|(running, _)| *running == id) {
                    current.take();
                }
                Err(error)
            }
        }
    }

    pub async fn running(&self) -> Result<Arc<Agent>, String> {
        let current = self.current.lock().await;
        let (_, agent) = current.as_ref().ok_or("the agent is not running")?;
        Ok(Arc::clone(agent))
    }

    pub async fn stop(&self) {
        if let Some((_, agent)) = self.current.lock().await.take() {
            agent.stop().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CLIENT: ClientInfo = ClientInfo { name: "test", version: "1.0.0" };

    /// Not a test: the agent process of the tests below.
    #[test]
    fn fake_agent() {
        fake::run();
    }

    fn fake(behavior: &str) -> Command {
        fake::command("tests::fake_agent", behavior)
    }

    type Events = mpsc::UnboundedReceiver<AgentEvent>;

    async fn start(state: &Slot, command: Command) -> (Result<AgentInfo, AgentError>, Events) {
        let (sender, events) = mpsc::unbounded_channel();
        let on_event = Arc::new(move |event| {
            let _ = sender.send(event);
        });
        let session = if command
            .as_std()
            .get_envs()
            .any(|(_, value)| value.is_some_and(|value| value == "stored" || value == "forgetful"))
        {
            Some("old-1")
        } else {
            None
        };
        let result = state.start(command, Path::new("."), &[], session, on_event).await;
        (result, events)
    }

    /// The next events up to one of type `last`, as the frontend gets them.
    async fn until(events: &mut Events, last: &str) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let event = timeout(Duration::from_secs(10), events.recv()).await;
            let event = event.expect("no further event").expect("the agent is gone");
            seen.push(serde_json::to_value(event).unwrap());
            if seen.last().unwrap()["type"] == last {
                return seen;
            }
        }
    }

    #[tokio::test]
    async fn starts_replaces_and_stops_without_reporting_a_crash() {
        let state = Slot::new(CLIENT);
        let (first, mut first_events) = start(&state, fake("ok")).await;
        let first = first.unwrap();
        assert_eq!(first.version, "9.0.0");
        assert_eq!(first.modes["currentModeId"], "code");
        assert!(first.files && !first.undo && !first.memory && !first.docs);
        let old = state.running().await.unwrap();
        let (second, mut second_events) = start(&state, fake("ok")).await;
        second.unwrap();
        // Ended by itself after stdin was closed.
        let ended = old.exited.borrow().clone().unwrap();
        assert!(ended.contains(": 0"), "{ended}");
        drop(old);
        state.stop().await;
        assert!(state.running().await.is_err());
        for events in [&mut first_events, &mut second_events] {
            while let Some(event) = events.recv().await {
                assert!(!matches!(event, AgentEvent::Exited(_)), "{event:?}");
            }
        }
    }

    #[test]
    fn the_agent_edits_with_tools_unless_the_user_chose_a_format() {
        let command = command(Path::new("persuader"), Path::new("."), None);
        let envs: Vec<_> = command.as_std().get_envs().collect();
        let format = Some("tools".as_ref());
        assert_eq!(envs, [("PERSUADER_DEFAULT_EDIT_FORMAT".as_ref(), format)]);
    }

    #[tokio::test]
    async fn an_agent_gets_the_other_folders_of_the_workspace() {
        let state = Slot::new(CLIENT);
        let (sender, mut events) = mpsc::unbounded_channel();
        let on_event = Arc::new(move |event| {
            let _ = sender.send(event);
        });
        let folders = [PathBuf::from("/lib/glut"), PathBuf::from("/lib/icons")];
        // Also for a stored session.
        let result = state.start(fake("folders"), Path::new("."), &folders, Some("1"), on_event).await;
        result.unwrap();
        let mut said = String::new();
        while let Ok(event) = events.try_recv() {
            said += &serde_json::to_string(&event).unwrap();
        }
        assert!(said.contains("/lib/glut") && said.contains("/lib/icons"), "{said}");
        state.stop().await;
    }

    #[tokio::test]
    async fn a_stored_session_is_continued_unless_the_version_cannot() {
        let state = Slot::new(CLIENT);
        let (info, mut events) = start(&state, fake("stored")).await;
        let info = info.unwrap();
        assert_eq!(info.session_id, "old-1");
        // The name the page reads.
        let sent = serde_json::to_value(&info).unwrap();
        assert_eq!(sent["sessionId"], "old-1");
        assert_eq!(info.modes["currentModeId"], "ask");
        let replayed = until(&mut events, "update").await;
        assert_eq!(replayed[0]["update"]["content"]["text"], "old-1");
        let (info, _events) = start(&state, fake("forgetful")).await;
        assert!(info.unwrap_err().message.contains("cannot continue"));
        state.stop().await;
    }

    #[tokio::test]
    async fn prompts_stream_in_order_and_can_be_cancelled() {
        let state = Slot::new(CLIENT);
        let (info, mut events) = start(&state, fake("ok")).await;
        info.unwrap();
        let agent = state.running().await.unwrap();
        agent.prompt("wait").unwrap();
        assert!(agent.prompt("too early").is_err());
        assert!(agent.extension("files/list", json!({})).await.is_err());
        agent.cancel();
        let turn = until(&mut events, "turnEnded").await;
        assert_eq!(turn[0]["update"]["content"]["text"], "Hello");
        assert_eq!(turn.last().unwrap()["stopReason"], "cancelled");

        agent.set_mode("ask").await.unwrap();
        assert_eq!(agent.set_model("work/x").await.unwrap(), "work/x");
        let options = agent.set_option(PROFILE_OPTION, "reviewer").await.unwrap();
        assert_eq!(options[1], json!({"id": "profile", "currentValue": "reviewer"}));
        assert_eq!(agent.set_mode("x").await.unwrap_err(), "unknown mode");
        let added = agent.extension("files/add", json!({"paths": ["a"]})).await.unwrap();
        assert_eq!(added["files"], json!({"paths": ["a"], "sessionId": "1"}));
    }

    #[tokio::test]
    async fn permissions_wait_for_the_user_and_are_answered_once() {
        let state = Slot::new(CLIENT);
        let (info, mut events) = start(&state, fake("ok")).await;
        info.unwrap();
        let agent = state.running().await.unwrap();
        agent.prompt("ask").unwrap();
        let request = until(&mut events, "permission").await.pop().unwrap();
        assert_eq!(request["title"], "Tool call: fs/read");
        assert_eq!(request["input"], json!({"path": "x"}));
        let id = request["id"].as_u64().unwrap();
        assert!(agent.client.answer(id, Some("allow_everything")).is_err());
        agent.client.answer(id, Some("allow_once")).unwrap();
        assert!(agent.client.answer(id, Some("allow_once")).is_err());
        let turn = until(&mut events, "turnEnded").await;
        assert_eq!(turn[0]["update"]["content"]["text"], "allow_once");

        // Stopping the turn rejects the open request.
        agent.prompt("ask").unwrap();
        let request = until(&mut events, "permission").await.pop().unwrap();
        let next = request["id"].as_u64().unwrap();
        assert_ne!(next, id);
        agent.cancel();
        assert!(agent.client.answer(next, Some("allow_once")).is_err());
        let turn = until(&mut events, "turnEnded").await;
        assert_eq!(turn[0]["update"]["content"]["text"], "cancelled");
        assert_eq!(turn.last().unwrap()["stopReason"], "cancelled");
    }

    #[tokio::test]
    async fn startup_errors_name_the_reason() {
        let state = Slot::new(CLIENT);
        let error = start(&state, fake("broken")).await.0.unwrap_err();
        assert!(error.message.contains('3'), "{error:?}");
        assert!(error.log.contains(&"Error: invalid config".to_string()), "{error:?}");

        let error = start(&state, fake("old")).await.0.unwrap_err();
        assert!(error.message.contains("0.7.9 is too old"), "{error:?}");
        assert!(state.current.lock().await.is_none());

        let error = start(&state, Command::new("no-such-persuader")).await.0.unwrap_err();
        assert!(error.message.contains("was not found"), "{error:?}");
    }

    #[tokio::test]
    async fn a_crash_after_startup_is_reported() {
        let state = Slot::new(CLIENT);
        let (info, mut events) = start(&state, fake("crash")).await;
        info.unwrap();
        let Some(AgentEvent::Exited(error)) = events.recv().await else {
            panic!("no exit reported");
        };
        assert!(error.message.contains("101"), "{error:?}");
        assert!(error.log.contains(&"thread panicked".to_string()), "{error:?}");
    }

    #[tokio::test]
    async fn an_agent_that_hangs_at_startup_can_be_stopped() {
        let state = Slot::new(CLIENT);
        let ((result, _), ()) = tokio::join!(start(&state, fake("hang")), async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            state.stop().await;
        });
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn unknown_requests_of_the_agent_are_refused() {
        let (ours, theirs) = tokio::io::duplex(4096);
        let (reader, writer) = tokio::io::split(ours);
        let _client = Client::start(reader, writer, Arc::new(|_| {}));
        let (reader, mut writer) = tokio::io::split(theirs);
        writer.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"fs/read_text_file\"}\n").await.unwrap();
        let answer = BufReader::new(reader).lines().next_line().await.unwrap();
        let answer: Value = serde_json::from_str(&answer.unwrap()).unwrap();
        assert_eq!(answer["id"], 7);
        assert_eq!(answer["error"]["code"], METHOD_NOT_FOUND);
    }

    #[test]
    fn versions_are_compared_by_number() {
        assert_eq!(parse_version("0.10.0"), Some((0, 10, 0)));
        assert_eq!(parse_version("1.2.3-beta.1"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.2"), None);
        let other = json!({"protocolVersion": 1, "agentInfo": {"name": "other", "version": "9.0.0"}});
        assert!(check_agent(&other).is_err());
        let newer = json!({"protocolVersion": 2, "agentInfo": {"name": "persuader", "version": "9.0.0"}});
        assert!(check_agent(&newer).unwrap_err().contains("protocol"));
    }
}
