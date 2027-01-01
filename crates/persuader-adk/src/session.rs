//! A conversation: its model and mode, its team and board, and one turn after the other. `talk.rs` has the turns.

use crate::approvals::Approvals;
use crate::board;
use crate::documents::Documents;
use crate::gate::{Gate, shown};
use crate::mcp;
use crate::memory::Memory;
use crate::model::{Model, Models};
use crate::profiles::{NONE, Profiles};
use crate::rpc::{Connection, METHOD_NOT_FOUND, RpcError};
use crate::store::{ChatFile, Message, Recorder, State, Store, Stored};
use crate::talk::{Actor, Common};
use crate::team::{self, DEFAULT_TEAM, Team, TeamConfig, models_of};
use crate::tools::command::COMMAND_TOOL;
use crate::tools::files::read_text;
use crate::tools::todo::TodoList;
use crate::undo::UndoLog;
use crate::updates::Updates;
use crate::{MODES, Options, extensions, folders, internal, lock};
use adk_core::{Content, Part};
use adk_session::Event;
use adk_tool::SimpleToolContext;
use anyhow::{Context, Result, anyhow};
use persuader_config::{ConfigLayer, config_file_in, default_config_path, load_layers, merge_layers};
use persuader_models::usage::Usage;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

/// Most files that are offered for the chat.
const MAX_FILES: usize = 20_000;

pub struct Open<'a> {
    pub id: &'a str,
    pub folder: PathBuf,
    pub others: Vec<PathBuf>,
    /// ACP `mcpServers`
    pub servers: &'a Value,
    pub store: Option<Store>,
    pub stored: Option<Stored>,
}

pub struct Session {
    common: Arc<Common>,
    models: Models,
    /// That of the config, which a stored session goes on following.
    default_model: String,
    model: Result<Model, String>,
    model_name: String,
    can_edit: bool,
    /// Without a profile.
    default_can_edit: bool,
    /// The rules of the config.
    rules: Approvals,
    profiles: Profiles,
    /// The one in use.
    profile: Option<String>,
    files: Vec<ChatFile>,
    /// What was said, to store it.
    messages: Vec<Message>,
    /// The same for the model, with the tool calls of this session.
    events: Vec<Event>,
    usage: Usage,
    gate: Arc<Gate>,
    /// What the user has to hear with the next answer.
    notices: Vec<String>,
}

/// The config files for a folder, and the folder with that of the user.
pub fn layers(options: &Options, folder: &Path) -> Result<(Vec<ConfigLayer>, PathBuf)> {
    if let Some(own) = &options.config {
        let file = config_file_in(own);
        let layers = if file.is_file() {
            let value = persuader_config::merge_config_files(&[(file.clone(), true)])?;
            vec![ConfigLayer { path: file, value, trusted: true }]
        } else {
            vec![]
        };
        return Ok((layers, own.clone()));
    }
    let root = folder.ancestors().find(|folder| folder.join(".git").exists());
    let mut layers = load_layers(folder, root, None)?;
    layers.retain(|layer| layer.trusted || options.project_config);
    let own = default_config_path()?;
    Ok((layers, own.parent().unwrap_or(folder).to_path_buf()))
}

fn rules(options: &Options, layers: &[ConfigLayer]) -> Result<Approvals> {
    let mut rules = Approvals::default();
    if let Some(section) = &options.approvals {
        rules.add(section, true).context("invalid rules for approvals")?;
        return Ok(rules);
    }
    for layer in layers {
        if let Some(section) = layer.value.get("approvals") {
            // Looser rules of a project are left out.
            rules
                .add(section, layer.trusted)
                .with_context(|| format!("invalid `approvals` in {}", layer.path.display()))?;
        }
    }
    Ok(rules)
}

fn event_of(message: &Message) -> Event {
    let mut event = Event::new("stored");
    let (author, role) = if message.role == "user" { ("user", "user") } else { ("agent", "model") };
    event.author = author.to_owned();
    event.llm_response.content =
        Some(Content { role: role.to_owned(), parts: vec![Part::Text { text: message.content.clone() }] });
    event
}

impl Session {
    pub async fn open(options: &Options, connection: Arc<Connection>, open: Open<'_>) -> Result<Self> {
        let Open { id, folder, others, servers, store, stored } = open;
        let (layers, own) = layers(options, &folder)?;
        let config = merge_layers(&layers);
        let (others, mut notices) = folders::open(&folder, &others);
        let models = Models::new(&config, &own, options.model.clone())?;
        let added = if options.extensions && config["extensions"] != false {
            extensions::add(&extensions::load(&folder), &folder, options.state.as_deref())
        } else {
            extensions::Added::default()
        };
        notices.extend(added.notices);
        let guarded: serde_json::Map<String, Value> =
            added.guarded.iter().map(|pattern| (pattern.clone(), json!("ask"))).collect();
        let guarded = json!({ "tools": guarded });
        let mut guards = Approvals::default();
        guards.add(&guarded, false)?;
        let mut rules = rules(options, &layers)?;
        // Not trusted: it can only make them stricter.
        rules.add(&guarded, false)?;
        // The rules of a runner replace everything, also those of profiles.
        let usable = if options.approvals.is_none() { layers.as_slice() } else { &[] };
        let mut profiles = Profiles::new(usable).context("the agent profiles cannot be used")?;
        for more in &added.profiles {
            if let Err(error) = profiles.add_foreign(more) {
                notices.push(format!("The agent profiles of an extension cannot be used: {error:#}"));
            }
        }
        let state = stored.as_ref().map(|stored| stored.state.clone()).unwrap_or_default();
        let is_stored = stored.is_some();

        let updates =
            Updates::new(connection, id.to_owned(), Recorder::new(store, stored), state.next_tool_call);
        *lock(&updates.context) = state.context_used;
        let updates = Arc::new(updates);
        let todos = TodoList::default();
        todos.set(state.todos.clone().unwrap_or_default());
        let gate = Arc::new(Gate {
            root: folder.clone(),
            folders: others,
            approvals: Mutex::new(Arc::new(profiles.rules(&rules, None)?)),
            guard_commands: guards.rule(COMMAND_TOOL, COMMAND_TOOL).is_some(),
            yes_always: options.approvals.is_none() && config["yes-always"] == true,
            brave: options.approvals.is_none() && config["brave"] == true,
            offers: options.tools,
            hidden: options.hidden.clone(),
            memory: (options.memory && config["memory"] != false).then(|| Memory::new(&folder, &own)),
            todos,
            undo: UndoLog::default(),
            updates: Arc::clone(&updates),
            allowed: Default::default(),
        });
        let (board, team) = match &options.board {
            Some(id) => {
                let (board, team) = board::open(&config, &folder, options.state.as_deref(), id)?;
                (Some(Arc::new(board)), Some(team))
            }
            // One with a mistake shall not take the chat away.
            None => match TeamConfig::of_chat(&config) {
                Ok(team) => (None, team),
                Err(error) => {
                    notices.push(format!("The team cannot work: {error:#}"));
                    (None, None)
                }
            },
        };
        let (mut wanted, mut problems) = mcp::configs(&config, servers);
        if config["mcp"] != false {
            for (name, server) in added.servers {
                wanted.entry(name).or_insert(server);
            }
        }
        let own_servers = match &team {
            Some(team) if config["mcp"] != false => team.add_servers(&mut wanted, &mut problems)?,
            _ => HashSet::new(),
        };
        notices.extend(problems);
        let (servers, problems) = mcp::connect(wanted, &folder, &options.hidden).await;
        notices.extend(problems);

        let documents = Documents::new(&folder, &own, options.search.clone());
        let documents = Some(documents).filter(|it| options.documents && !it.is_empty());
        let usual = models.default_name(&config);
        let team = team.map(|team| Team::new(team, own_servers, &models, &usual, &config, &own, options));
        let lead = team.as_ref().map(|team| &team.config.lead);
        let default_model = lead.and_then(|lead| lead.model.clone()).unwrap_or(usual);
        let models = match lead {
            Some(lead) => models_of(lead, &config, &own, options)?.unwrap_or(models),
            None => models,
        };
        let model_name = state.model.clone().unwrap_or_else(|| default_model.clone());
        // Without a model the user can still choose another one.
        let model = models.connect(&model_name).map_err(|error| format!("{error:#}"));
        // The plan of the architect ends in questions about each edit here.
        let default_can_edit = config["chat-mode"] != "ask";
        let can_edit = state.mode.as_deref().map_or(default_can_edit, |mode| mode != "ask");
        let mut session = Self {
            default_can_edit,
            rules,
            profile: None,
            profiles,
            common: Arc::new(Common {
                id: id.to_owned(),
                instructions: options.project_instructions,
                config,
                gate: Arc::clone(&gate),
                servers,
                team,
                board,
                documents,
                usage_log: options.state.as_ref().map(|state| state.join("usage")),
                used: Mutex::default(),
            }),
            default_model,
            model_name,
            model,
            models,
            can_edit,
            files: state.files.into_iter().filter(|file| file.path.is_file()).collect(),
            events: state.messages.iter().map(event_of).collect(),
            messages: state.messages,
            usage: state.usage.unwrap_or_default(),
            gate,
            notices,
        };
        let (can_edit, model) = (session.can_edit, session.model_name.clone());
        let begins = session.profiles.start.clone();
        if let Some(name) = state.profile.clone().or(begins)
            && let Err(error) = session.choose(&name, state.profile.is_some())
        {
            session.notices.push(format!("This chat goes on without its agent profile: {error:#}"));
        }
        if is_stored {
            // What the user has chosen after the profile.
            session.can_edit = can_edit;
            if state.model.is_some() {
                session.connect(&model);
            }
            session.gate.updates.replay();
            session.tell_context();
            let todos = session.gate.todos.get();
            if !todos.is_empty() {
                session.gate.updates.todos(&todos);
            }
        }
        Ok(session)
    }

    pub async fn close(&self) {
        for server in &self.common.servers {
            server.close().await;
        }
    }

    pub fn forget(&self) {
        self.gate.updates.recorder.forget();
    }

    fn mode(&self) -> &'static str {
        if self.can_edit { "code" } else { "ask" }
    }

    pub fn modes(&self) -> Value {
        let all: Vec<Value> = MODES
            .iter()
            .map(|(id, name, description)| json!({ "id": id, "name": name, "description": description }))
            .collect();
        json!({ "currentModeId": self.mode(), "availableModes": all })
    }

    pub fn options(&self) -> Value {
        let mut models = vec![self.model_name.clone(), self.default_model.clone()];
        models.extend(self.models.library.models.keys().cloned());
        let mut seen = HashSet::new();
        models.retain(|model| seen.insert(model.clone()));
        let models: Vec<Value> =
            models.iter().map(|model| json!({ "value": model, "name": model })).collect();
        let modes: Vec<Value> = MODES
            .iter()
            .map(|(id, name, description)| json!({ "value": id, "name": name, "description": description }))
            .collect();
        let mut options = json!([
            { "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": self.mode(),
              "options": modes },
            { "id": "model", "name": "Model", "category": "model", "type": "select",
              "currentValue": self.model_name, "options": models },
        ]);
        let profile = self.profiles.option(self.profile.as_deref());
        if let Some(options) = options.as_array_mut() {
            options.extend(profile);
        }
        options
    }

    fn connect(&mut self, model: &str) {
        // Without a model the user can still choose another one.
        self.model = self.models.connect(model).map_err(|error| format!("{error:#}"));
        self.model_name = self.model.as_ref().map_or(model.to_owned(), |model| model.name.clone());
    }

    /// Takes an agent profile, or [`NONE`]. The model and the mode that the last one brought go with it. `chosen`: by the
    /// user, so its looser rules count, too.
    fn choose(&mut self, name: &str, chosen: bool) -> Result<()> {
        let new = (name != NONE).then(|| self.profiles.find(name).cloned()).transpose()?;
        let old = self.profile.as_deref().and_then(|name| self.profiles.find(name).cloned().ok());
        self.gate.set_rules(self.profiles.rules(&self.rules, chosen.then_some(name))?);
        let brought = old.as_ref().and_then(|old| old.model.as_ref()).is_some();
        match new.as_ref().and_then(|new| new.model.clone()) {
            Some(model) => self.connect(&model),
            None if brought => self.connect(&self.default_model.clone()),
            None => {}
        }
        let back = old.and_then(|old| old.can_edit).map(|_| self.default_can_edit);
        self.can_edit = new.and_then(|new| new.can_edit).or(back).unwrap_or(self.can_edit);
        self.profile = Some(name.to_owned()).filter(|name| name != NONE);
        Ok(())
    }

    pub fn set_mode(&mut self, mode: &str) -> Result<(), RpcError> {
        if !MODES.iter().any(|(id, ..)| *id == mode) {
            return Err(RpcError::invalid_params(format!("unknown mode `{mode}`")));
        }
        self.can_edit = mode == "code";
        Ok(())
    }

    pub fn set_option(&mut self, params: &Value) -> Result<(), RpcError> {
        let value = params["value"].as_str().unwrap_or_default().trim();
        match params["configId"].as_str().unwrap_or_default() {
            "mode" => self.set_mode(value),
            "model" if !value.is_empty() => {
                let model = self.models.connect(value).map_err(internal)?;
                self.model_name = model.name.clone();
                self.model = Ok(model);
                Ok(())
            }
            "profile" if !value.is_empty() => {
                self.choose(value, true).map_err(|error| RpcError::invalid_params(format!("{error:#}")))
            }
            id => Err(RpcError::invalid_params(format!("`{value}` cannot be chosen for `{id}`"))),
        }
    }

    /// A failure must not end the conversation.
    pub fn save(&self) {
        let todos = self.gate.todos.get();
        let state = State {
            mode: Some(self.mode().to_owned()),
            model: Some(self.model_name.clone()).filter(|model| *model != self.default_model),
            profile: (self.profile != self.profiles.start)
                .then(|| self.profile.clone().unwrap_or_else(|| NONE.to_owned())),
            files: self.files.clone(),
            messages: self.messages.clone(),
            next_tool_call: self.gate.updates.next_id(),
            usage: Some(self.usage.clone()),
            context_used: *lock(&self.gate.updates.context),
            todos: Some(todos),
        };
        if let Err(error) = self.gate.updates.recorder.save(&self.common.id, &self.gate.root, &state) {
            eprintln!("{error:#}");
        }
    }

    pub async fn prompt(
        &mut self,
        params: &Value,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<Value, RpcError> {
        let parts = params["prompt"].as_array().into_iter().flatten();
        let text: Vec<&str> = parts.filter_map(|part| part["text"].as_str()).collect();
        let text = text.join("\n");
        if text.trim().is_empty() {
            return Err(RpcError::invalid_params("the message is empty"));
        }
        self.gate.updates.recorder.user_message(&text);
        self.gate.todos.clear_completed();
        for notice in std::mem::take(&mut self.notices) {
            self.gate.updates.notice(&notice);
        }
        lock(&self.gate.updates.said).clear();
        *lock(&self.common.used) = Usage::default();
        let board = self.common.board.clone().filter(|_| text.trim() == board::NEXT);
        let answering = async {
            match &board {
                Some(board) => self.work(board).await,
                None => self.turn(&text).await.map(drop),
            }
        };
        let stop = async {
            match cancelled {
                // The sender also goes with the connection.
                Some(cancelled) => _ = cancelled.await,
                None => std::future::pending().await,
            }
        };
        let end = tokio::select! {
            end = answering => Some(end),
            // Dropping the answer ends the request and the tool that runs.
            () = stop => None,
        };
        *lock(&self.gate.updates.speaker) = None;
        let answer = lock(&self.common.used).clone();
        self.usage.add(&answer);
        if answer.requests > 0 {
            self.gate.updates.update(json!({
                "sessionUpdate": "session_info_update",
                "_meta": { "persuader": { "usage": { "answer": answer, "session": self.usage } } },
            }));
            self.tell_context();
        }
        let result = match end {
            Some(Ok(())) => {
                let said = std::mem::take(&mut *lock(&self.gate.updates.said));
                self.messages.push(Message { role: "user".to_owned(), content: text });
                self.messages.push(Message { role: "assistant".to_owned(), content: said });
                Ok(json!({ "stopReason": "end_turn" }))
            }
            None => Ok(json!({ "stopReason": "cancelled" })),
            Some(Err(error)) => Err(internal(error)),
        };
        self.save();
        result
    }

    /// The conversation stays as it was before, unless the turn comes to its end: half of it, such as a tool call
    /// without a result, is something that many models refuse.
    async fn turn(&mut self, text: &str) -> Result<String> {
        let model = self.model.as_ref().map_err(|error| anyhow!("{error}"))?;
        let actor = Actor {
            name: self.common.team.as_ref().map(|team| team.config.lead.name.as_str()),
            model,
            can_edit: self.can_edit,
            files: &self.files,
            profile: self.profile.as_deref().and_then(|name| self.profiles.find(name).ok()),
            askers: vec![],
        };
        let (answer, events) = self.common.answer(&actor, &self.events, text).await?;
        self.events = events;
        Ok(answer)
    }

    /// Lets the team work on the next item of its board.
    async fn work(&mut self, board: &Arc<board::Link>) -> Result<()> {
        let updates = Arc::clone(&self.gate.updates);
        let Some(working) = board.claim()? else {
            updates.text("There is nothing to do on the board.");
            return Ok(());
        };
        // What was said about the last item only distracts from this one.
        self.events.clear();
        self.messages.clear();
        self.can_edit = true;
        if let Some(team) = &self.common.team {
            team.forget();
        }
        updates.notice(&board::heading(&working.item));
        let mut answer = self.turn(&working.request()?).await;
        if answer.is_ok()
            && let Some(request) = working.unfinished()
        {
            answer = self.turn(&request).await;
        }
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                working.failed(&format!("{error:#}"))?;
                return Err(error);
            }
        };
        let lead = self.common.team.as_ref().map_or("agent", |team| team.config.lead.name.as_str());
        if let Some(state) = working.finish(lead, &answer)? {
            updates.notice(&state);
        }
        Ok(())
    }

    fn tell_context(&self) {
        let used = *lock(&self.gate.updates.context);
        let window = self.model.as_ref().ok().and_then(|model| model.window);
        if let Some(size) = window.filter(|_| used > 0) {
            let mut update = json!({ "sessionUpdate": "usage_update", "used": used, "size": size });
            if let Some(cost) = self.usage.cost.filter(|_| self.usage.unpriced == 0) {
                update["cost"] = json!({ "amount": cost, "currency": "USD" });
            }
            self.gate.updates.update(update);
        }
    }

    /// The team `name` of the config, or the one of the chat; also when it does not work here.
    async fn team(&self, name: Option<&str>) -> Result<Value, RpcError> {
        let Common { config, team, servers, .. } = &*self.common;
        let names = TeamConfig::names(config);
        let here = team.as_ref().filter(|team| name.is_none_or(|name| name == team.config.name));
        let usual = match here {
            Some(here) => here.config.clone(),
            None if name.is_none() && !names.iter().any(|name| name == DEFAULT_TEAM) => {
                return Ok(json!({ "team": null, "teams": names }));
            }
            None => TeamConfig::find(config, name.unwrap_or(DEFAULT_TEAM)).map_err(internal)?,
        };
        let mut connected = BTreeMap::new();
        for server in servers {
            let tools = server.tools(Arc::new(SimpleToolContext::new("agent"))).await.unwrap_or_default();
            let tools =
                tools.iter().map(|tool| json!({ "name": tool.name(), "description": tool.description() }));
            connected.insert(server.name.clone(), tools.collect());
        }
        let enabled = here.is_some();
        let here = here.map(|team| (team, &connected));
        let mut shown = team::overview(&usual, here, &connected, &self.model_name, self.can_edit);
        shown["enabled"] = json!(enabled);
        Ok(json!({ "team": shown, "teams": names }))
    }

    /// `_persuader/<method>`, as in `src/acp/files.rs` and `undo.rs` of persuader.
    pub async fn extension(&mut self, method: &str, params: &Value) -> Result<Value, RpcError> {
        let paths = || -> Result<Vec<PathBuf>, RpcError> {
            let all =
                params["paths"].as_array().ok_or_else(|| RpcError::invalid_params("`paths` is missing"))?;
            Ok(all.iter().filter_map(Value::as_str).map(|path| self.gate.root.join(path)).collect())
        };
        match method {
            "files/list" => {}
            "files/add" => {
                let (paths, read_only) = (paths()?, params["readOnly"] == true);
                for path in &paths {
                    // Nothing is added when one of them cannot be used.
                    read_text(path).map_err(|error| {
                        RpcError::invalid_params(format!("{}: {error:#}", path.display()))
                    })?;
                }
                self.files.retain(|file| !paths.contains(&file.path));
                self.files.extend(paths.into_iter().map(|path| ChatFile { path, read_only }));
                self.save();
            }
            "files/drop" => {
                let paths = paths()?;
                self.files.retain(|file| !paths.contains(&file.path));
                self.save();
            }
            "files/project" => return Ok(json!({ "paths": project_files(&self.gate.root) })),
            "undo/next" => return Ok(json!({ "change": self.gate.undo.next() })),
            "undo/run" => {
                let id = params["id"].as_u64().ok_or_else(|| RpcError::invalid_params("`id` is missing"))?;
                let undone = self.gate.undo.undo(id).map_err(internal)?;
                let note = format!(
                    "I have taken back your last change of {undone}. Look at the file before you go on."
                );
                let message = Message { role: "user".to_owned(), content: note };
                self.events.push(event_of(&message));
                self.messages.push(message);
                self.save();
                return Ok(json!({ "change": self.gate.undo.next() }));
            }
            "team/get" => return self.team(params["team"].as_str()).await,
            _ => {
                let message = format!("the ADK agent does not know `{method}`");
                return Err(RpcError::new(METHOD_NOT_FOUND, message));
            }
        }
        let files: Vec<Value> = self
            .files
            .iter()
            .map(|ChatFile { path, read_only }| {
                let tokens = read_text(path).ok().map(|text| text.len().div_ceil(4));
                json!({ "path": shown(&self.gate.root, path), "readOnly": read_only, "tokens": tokens })
            })
            .collect();
        Ok(json!({ "files": files }))
    }
}

/// Files below `root` that Git does not ignore.
fn project_files(root: &Path) -> Vec<String> {
    let walk = ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();
    let files = walk.flatten().filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()));
    let mut files: Vec<String> = files.take(MAX_FILES).map(|entry| shown(root, entry.path())).collect();
    files.sort();
    files
}
