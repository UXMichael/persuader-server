//! The agent of `persuader-adk` as the workbench and workflows use it, with a model that says what the test wants.

use crate::*;
use adk_model::{ScriptedLlm, ScriptedResponse};
use persuader_adk::{Options, Tools};
use std::fs;
use tempfile::TempDir;

const CLIENT: ClientInfo = ClientInfo { name: "test", version: "1.0.0" };

/// A folder to work in, and one with the config and the chats.
struct Place {
    project: TempDir,
    own: TempDir,
}

type Events = mpsc::UnboundedReceiver<AgentEvent>;

fn call(tool: &str, args: Value) -> ScriptedResponse {
    ScriptedResponse::function_call(tool, args)
}

impl Place {
    fn new(config: Value) -> Self {
        let place = Self { project: tempfile::tempdir().unwrap(), own: tempfile::tempdir().unwrap() };
        fs::write(place.own.path().join(".persuader.conf.json"), config.to_string()).unwrap();
        fs::write(place.project.path().join("a.txt"), "one\n").unwrap();
        place
    }

    fn options(&self, model: &Arc<ScriptedLlm>) -> Options {
        Options {
            config: Some(self.own.path().to_path_buf()),
            state: Some(self.own.path().to_path_buf()),
            sessions: true,
            model: Some(Arc::clone(model) as Arc<dyn persuader_adk::Llm>),
            ..Options::default()
        }
    }

    async fn start(&self, slot: &Slot, options: Options, session: Option<&str>) -> (AgentInfo, Events) {
        let (sender, events) = mpsc::unbounded_channel();
        let on_event = Arc::new(move |event| _ = sender.send(event));
        let info = slot.start(options, self.project.path(), &[], session, on_event).await.unwrap();
        (info, events)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.project.path().join(name)).unwrap()
    }
}

fn model<const N: usize>(answers: [ScriptedResponse; N]) -> Arc<ScriptedLlm> {
    Arc::new(ScriptedLlm::new("test", answers))
}

async fn next(events: &mut Events) -> AgentEvent {
    timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("no further event")
        .expect("the agent is gone")
}

/// What the agent says until its turn ends, and how it ends. `answer` decides its questions.
async fn turn(
    agent: &Agent,
    events: &mut Events,
    answer: Option<&str>,
) -> (String, Vec<Value>, Option<String>, Vec<String>) {
    let (mut text, mut updates, mut asked) = (String::new(), Vec::new(), Vec::new());
    loop {
        match next(events).await {
            AgentEvent::Update { update } => {
                if update["sessionUpdate"] == "agent_message_chunk" {
                    text += update["content"]["text"].as_str().unwrap();
                }
                updates.push(update);
            }
            AgentEvent::Permission { id, title, .. } => {
                asked.push(title);
                agent.answer(id, answer).unwrap();
            }
            AgentEvent::Form { .. } => panic!("no form was expected"),
            AgentEvent::TurnEnded { stop_reason, error } => {
                assert_eq!(error, None);
                return (text, updates, stop_reason, asked);
            }
            AgentEvent::Exited(error) => panic!("{error:?}"),
        }
    }
}

#[tokio::test]
async fn edits_only_what_the_user_allows_and_takes_it_back() {
    let place = Place::new(json!({}));
    let edit = json!({ "path": "a.txt", "old_text": "one", "new_text": "two" });
    let model = model([
        call("read_file", json!({ "path": "a.txt" })),
        call("edit_file", edit.clone()),
        ScriptedResponse::text("Not done."),
        call("edit_file", edit),
        ScriptedResponse::text("Done."),
    ]);
    let slot = Slot::new(CLIENT);
    let (info, mut events) = place.start(&slot, place.options(&model), None).await;
    assert!(info.files && info.undo && info.sessions && !info.memory && info.team);
    assert_eq!(info.modes["currentModeId"], "code");
    let agent = slot.running().await.unwrap();

    agent.prompt("Change it").unwrap();
    let (text, _, end, asked) = turn(&agent, &mut events, None).await;
    assert_eq!((text.as_str(), end.as_deref()), ("Not done.", Some("end_turn")));
    // Reading asks nobody.
    assert_eq!(asked, ["Edit a.txt"]);
    assert_eq!(place.read("a.txt"), "one\n");

    agent.prompt("Yes, do it").unwrap();
    let (text, updates, ..) = turn(&agent, &mut events, Some("allow_once")).await;
    assert_eq!((text.as_str(), place.read("a.txt").as_str()), ("Done.", "two\n"));
    let edit = updates.iter().find(|update| update["sessionUpdate"] == "tool_call").unwrap();
    assert_eq!(
        (&edit["content"][0]["type"], &edit["content"][0]["newText"]),
        (&json!("diff"), &json!("two\n"))
    );

    // The model knows what was said and done before.
    let requests = model.requests();
    let history = serde_json::to_string(&requests.last().unwrap().contents).unwrap();
    for part in ["Change it", "lines 1-1 of 1", "User declined", "Not done.", "was written"] {
        assert!(history.contains(part), "{part} is not in {history}");
    }
    let change = agent.extension("undo/next", json!({})).await.unwrap()["change"].clone();
    assert_eq!(change["files"], json!(["a.txt"]));
    let undone = agent.extension("undo/run", json!({ "id": change["id"] })).await.unwrap();
    assert!(undone["change"].is_null());
    assert_eq!(place.read("a.txt"), "one\n");
    slot.stop().await;
}

#[tokio::test]
async fn commands_ask_unless_a_pattern_of_the_user_covers_them() {
    let config = json!({ "yes-always": true, "approvals": { "allow_commands": ["echo *"], "deny_commands": ["rm *"] } });
    let place = Place::new(config);
    let run = |command: &str| call("run_command", json!({ "command": command }));
    let model =
        model([run("echo hello"), run("rm a.txt"), run("cat a.txt"), ScriptedResponse::text("Done.")]);
    let slot = Slot::new(CLIENT);
    let (_, mut events) = place.start(&slot, place.options(&model), None).await;
    let agent = slot.running().await.unwrap();
    agent.prompt("Run").unwrap();
    let (_, updates, _, asked) = turn(&agent, &mut events, Some("allow_once")).await;
    // Also with `yes-always`.
    assert_eq!(asked, ["Run command: cat a.txt"]);
    let ends = updates.iter().filter(|update| update["sessionUpdate"] == "tool_call_update");
    let ends: Vec<_> = ends
        .map(|it| (it["status"].as_str().unwrap(), it["content"][0]["content"]["text"].as_str().unwrap()))
        .collect();
    assert_eq!(ends[0], ("completed", "Exit code 0\nhello"));
    assert!(ends[1].0 == "failed" && ends[1].1.contains("do not allow"));
    assert_eq!(ends[2], ("completed", "Exit code 0\none"));
    slot.stop().await;
}

#[tokio::test]
async fn what_is_missing_is_not_offered_to_the_model() {
    let place = Place::new(json!({ "approvals": { "tools": { "fetch_url": "never" } } }));
    fs::write(place.project.path().join("AGENTS.md"), "SECRET RULE").unwrap();
    let model = model([call("run_command", json!({ "command": "echo x" })), ScriptedResponse::text("No.")]);
    let options = Options {
        tools: Tools { files: false, commands: false, fetch: true, forms: false },
        project_instructions: false,
        ..place.options(&model)
    };
    let slot = Slot::new(CLIENT);
    let (_, mut events) = place.start(&slot, options, None).await;
    let agent = slot.running().await.unwrap();
    agent.prompt("Go").unwrap();
    let (text, updates, _, asked) = turn(&agent, &mut events, Some("allow_once")).await;
    assert_eq!((text.as_str(), asked.len()), ("No.", 0));
    assert!(!updates.iter().any(|update| update["sessionUpdate"] == "tool_call"));
    let request = &model.requests()[0];
    let names: Vec<_> = request.tools.keys().cloned().collect();
    assert_eq!(names, ["update_todos"]);
    assert!(!serde_json::to_string(request).unwrap().contains("SECRET RULE"));
    slot.stop().await;
}

/// The next form, whose agent waits for the answer.
async fn form(events: &mut Events) -> (u64, persuader_workflows::Form) {
    loop {
        match next(events).await {
            AgentEvent::Form { id, form, .. } => return (id, form),
            AgentEvent::Update { .. } => {}
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn the_user_fills_in_a_form_whatever_the_rules_allow() {
    // Neither of them answers in place of the user.
    let place = Place::new(json!({ "yes-always": true, "brave": true }));
    let parts = json!([{ "component": "ChoicePicker", "id": "way", "label": "Way", "options": ["Now", "Later"],
        "required": true }]);
    let secret = json!([{ "component": "TextField", "id": "a", "label": "Password" }]);
    let asks = |parts: &Value| call("ask_user", json!({ "title": "Release?", "parts": parts }));
    let model = model([
        asks(&secret),
        asks(&parts),
        ScriptedResponse::text("Now it is."),
        asks(&parts),
        ScriptedResponse::text("Later then."),
        asks(&parts),
    ]);
    let slot = Slot::new(CLIENT);
    let (_, mut events) = place.start(&slot, place.options(&model), None).await;
    let agent = slot.running().await.unwrap();
    let heard = |at: usize| serde_json::to_string(&model.requests()[at]).unwrap();

    agent.prompt("Release").unwrap();
    let (id, shown) = form(&mut events).await;
    assert_eq!(shown.title, "Release?");
    assert!(heard(1).contains("must not ask for passwords"), "the first form never reached the user");
    assert!(agent.answer(id, Some("allow_once")).is_err());
    assert!(agent.fill(id, Some(&json!({ "way": ["Never"] }))).unwrap_err().contains("does not fit"));
    agent.fill(id, Some(&json!({ "way": ["Now"] }))).unwrap();
    assert!(agent.fill(id, None).is_err(), "it is answered already");
    assert_eq!(turn(&agent, &mut events, None).await.0, "Now it is.");
    assert!(heard(2).contains("The user has answered"), "{}", heard(2));

    agent.prompt("Again").unwrap();
    let (id, _) = form(&mut events).await;
    agent.fill(id, None).unwrap();
    assert_eq!(turn(&agent, &mut events, None).await.0, "Later then.");
    assert!(heard(4).contains("closed the form without an answer"));

    // A stopped turn does not wait for the form.
    agent.prompt("Once more").unwrap();
    let (id, _) = form(&mut events).await;
    agent.cancel();
    assert_eq!(turn(&agent, &mut events, None).await.2.as_deref(), Some("cancelled"));
    assert!(agent.fill(id, None).is_err());
    slot.stop().await;
}

#[tokio::test]
async fn a_rule_can_take_forms_away() {
    let place = Place::new(json!({ "approvals": { "tools": { "ask_user": "never" } } }));
    let model = model([ScriptedResponse::text("Hi.")]);
    let slot = Slot::new(CLIENT);
    let (_, mut events) = place.start(&slot, place.options(&model), None).await;
    let agent = slot.running().await.unwrap();
    agent.prompt("Hi").unwrap();
    turn(&agent, &mut events, None).await;
    assert!(!model.requests()[0].tools.contains_key("ask_user"));
    slot.stop().await;
}

#[tokio::test]
async fn a_stopped_turn_ends_its_command_and_leaves_no_trace_in_the_conversation() {
    let place = Place::new(json!({ "approvals": { "allow_commands": ["sleep *"] } }));
    let model = model([call("run_command", json!({ "command": "sleep 30" })), ScriptedResponse::text("Hi.")]);
    let slot = Slot::new(CLIENT);
    let (_, mut events) = place.start(&slot, place.options(&model), None).await;
    let agent = slot.running().await.unwrap();
    agent.prompt("Wait").unwrap();
    while !matches!(next(&mut events).await, AgentEvent::Update { update } if update["sessionUpdate"] == "tool_call")
    {
    }
    agent.cancel();
    let (_, _, end, _) = turn(&agent, &mut events, None).await;
    assert_eq!(end.as_deref(), Some("cancelled"));
    agent.prompt("Hello").unwrap();
    assert_eq!(turn(&agent, &mut events, None).await.0, "Hi.");
    let last = serde_json::to_string(&model.requests().last().unwrap().contents).unwrap();
    assert!(last.contains("Hello") && !last.contains("Wait"), "{last}");
    slot.stop().await;
}

#[tokio::test]
async fn a_stored_chat_goes_on_with_another_agent() {
    let place = Place::new(json!({}));
    let first = model([ScriptedResponse::text("I am here.")]);
    let slot = Slot::new(CLIENT);
    let (info, mut events) = place.start(&slot, place.options(&first), None).await;
    let agent = slot.running().await.unwrap();
    let files = agent.extension("files/add", json!({ "paths": ["a.txt"], "readOnly": true })).await.unwrap();
    assert_eq!(files["files"], json!([{ "path": "a.txt", "readOnly": true, "tokens": 1 }]));
    agent.set_mode("ask").await.unwrap();
    assert!(agent.set_mode("architect").await.is_err());
    agent.prompt("Are you there?").unwrap();
    turn(&agent, &mut events, None).await;
    let listed = agent.call("session/list", json!({ "cwd": place.project.path() })).await.unwrap();
    assert_eq!(listed["sessions"][0]["title"], "Are you there?");

    let second = model([ScriptedResponse::text("Still.")]);
    let (again, mut events) = place.start(&slot, place.options(&second), Some(&info.session_id)).await;
    assert_eq!(again.modes["currentModeId"], "ask");
    let agent = slot.running().await.unwrap();
    agent.prompt("And now?").unwrap();
    // First the conversation so far.
    assert_eq!(turn(&agent, &mut events, None).await.0, "I am here.Still.");
    let request = serde_json::to_string(&second.requests()[0]).unwrap();
    assert!(request.contains("I am here.") && request.contains("do not change it"), "{request}");
    let tools = &second.requests()[0].tools;
    assert!(tools.contains_key("read_file") && !tools.contains_key("edit_file"));
    slot.stop().await;
}

#[tokio::test]
async fn an_error_of_the_model_ends_the_turn_but_not_the_agent() {
    let place = Place::new(json!({ "model": "claude-cli/sonnet" }));
    let slot = Slot::new(CLIENT);
    let options = Options { model: None, ..place.options(&model([])) };
    let (_, mut events) = place.start(&slot, options, None).await;
    let agent = slot.running().await.unwrap();
    agent.prompt("Hi").unwrap();
    let AgentEvent::TurnEnded { error: Some(error), .. } = next(&mut events).await else { panic!() };
    assert!(error.contains("Claude CLI"), "{error}");
    assert_eq!(agent.set_model("ollama/qwen3").await.unwrap(), "ollama/qwen3");
    slot.stop().await;
}

#[tokio::test]
async fn a_note_needs_the_user_and_is_known_in_the_next_chat() {
    let place = Place::new(json!({}));
    let note = json!({ "name": "Layout", "description": "Where tests are", "content": "Next to the code." });
    let first = model([call("memory_write", note), ScriptedResponse::text("Saved.")]);
    let slot = Slot::new(CLIENT);
    let with_memory = |model| Options { memory: true, ..place.options(model) };
    let (_, mut events) = place.start(&slot, with_memory(&first), None).await;
    let agent = slot.running().await.unwrap();
    agent.prompt("Remember").unwrap();
    assert_eq!(turn(&agent, &mut events, Some("allow_once")).await.3, ["Tool call: memory_write"]);

    let second = model([call("memory_read", json!({ "name": "layout" })), ScriptedResponse::text("Known.")]);
    let (_, mut events) = place.start(&slot, with_memory(&second), None).await;
    let agent = slot.running().await.unwrap();
    agent.prompt("Where are tests?").unwrap();
    assert!(turn(&agent, &mut events, None).await.3.is_empty());
    let requests = serde_json::to_string(&second.requests()).unwrap();
    assert!(
        requests.contains("- layout (project): Where tests are") && requests.contains("Next to the code.")
    );
    slot.stop().await;
}

fn team() -> Value {
    json!({
        "lead": { "prompt": "Lead." },
        "agents": {
            "coder": { "prompt": "You write code." },
            "reviewer": { "prompt": "You review.", "mode": "ask" },
        },
    })
}

#[tokio::test]
async fn a_lead_asks_its_team_and_the_members_ask_the_user() {
    let mut config = json!({ "team": team() });
    config["team"]["enabled"] = json!(true);
    let place = Place::new(config);
    let ask = |agent: &str| call("team_ask", json!({ "agent": agent, "message": "Your turn." }));
    let model = model([
        ask("coder"),
        // The coder; the one that waits for it cannot be asked.
        ask("teamlead"),
        call("write_file", json!({ "path": "b.txt", "content": "new" })),
        ScriptedResponse::text("It is written."),
        ask("reviewer"),
        // Has no tool for it.
        ScriptedResponse::text("Looks good."),
        ScriptedResponse::text("All done."),
    ]);
    let slot = Slot::new(CLIENT);
    let (_, mut events) = place.start(&slot, place.options(&model), None).await;
    let agent = slot.running().await.unwrap();
    agent.prompt("Write b").unwrap();
    let (text, updates, _, asked) = turn(&agent, &mut events, Some("allow_once")).await;
    // Only the lead answers the user.
    assert_eq!((text.as_str(), asked), ("All done.", vec!["Edit b.txt".to_owned()]));
    assert_eq!(place.read("b.txt"), "new");
    let calls = updates.iter().filter(|update| update["sessionUpdate"] == "tool_call");
    let who: Vec<_> =
        calls.map(|call| (call["title"].as_str().unwrap(), &call["_meta"]["persuader"]["agent"])).collect();
    let (none, coder) = (&Value::Null, &json!("coder"));
    assert_eq!(
        who,
        [
            ("team_ask coder", none),
            ("team_ask teamlead", coder),
            ("write_file b.txt", coder),
            ("team_ask reviewer", none)
        ]
    );
    let usage = updates.iter().find(|update| update["sessionUpdate"] == "session_info_update");
    assert!(usage.is_none_or(|usage| usage["_meta"]["persuader"]["usage"]["answer"]["requests"] == 7));

    let requests = model.requests();
    let has = |number: usize, tool: &str| requests[number].tools.contains_key(tool);
    assert!(has(1, "write_file") && has(1, "team_ask") && !has(5, "write_file"));
    let history = serde_json::to_string(&requests[2].contents).unwrap();
    assert!(history.contains("unknown team member `teamlead`"), "{history}");
    assert!(serde_json::to_string(&requests[6].contents).unwrap().contains("Looks good."));

    let shown = agent.extension("team/get", json!({})).await.unwrap();
    assert_eq!((&shown["team"]["running"], &shown["teams"]), (&json!(true), &json!(["default"])));
    assert_eq!(shown["team"]["agents"][2]["mode"], "ask");
    slot.stop().await;
}

#[tokio::test]
async fn a_team_works_off_its_board() {
    use persuader_boards::{Boards, Lane};
    let place = Place::new(json!({ "teams": { "web": team() } }));
    let boards = Boards::in_state_dir(place.own.path(), place.project.path());
    let board = boards.create("Shop", Some("web".into()), false).unwrap().id;
    for title in ["Cart", "Export"] {
        let add = json!({ "kind": "add", "lane": "ready", "draft": { "kind": "task", "title": title } });
        boards.update(&board, |board| board.apply(serde_json::from_value(add).unwrap())).unwrap();
    }
    let report = json!({ "status": "done", "comment": "It is there." });
    let model = model([
        call("board_report", report),
        ScriptedResponse::text("Done."),
        ScriptedResponse::text("Which color?"),
        ScriptedResponse::text("I said: which color?"),
    ]);
    let slot = Slot::new(CLIENT);
    let options = Options { board: Some(board.clone()), ..place.options(&model) };
    let (_, mut events) = place.start(&slot, options, None).await;
    let agent = slot.running().await.unwrap();
    for _ in 0..3 {
        agent.prompt("/board next").unwrap();
        let (.., asked) = turn(&agent, &mut events, None).await;
        assert!(asked.is_empty());
    }
    let now = boards.read(&board).unwrap();
    let (cart, export) = (now.item(1).unwrap(), now.item(2).unwrap());
    assert_eq!((cart.lane, cart.comments[0].text.as_str()), (Lane::Review, "It is there."));
    // Nobody has said that it is finished, so the user decides.
    assert!(export.lane == Lane::InProgress && export.blocked);
    assert_eq!(export.comments[0].text, "I said: which color?");
    let requests = model.requests();
    assert_eq!(requests.len(), 4);
    let second = serde_json::to_string(&requests[2].contents).unwrap();
    assert!(second.contains("#2 Task: Export") && !second.contains("It is there."));

    // The model has no answer left: the board stops and keeps the item.
    let add = json!({ "kind": "add", "lane": "ready", "draft": { "kind": "task", "title": "Last" } });
    boards.update(&board, |board| board.apply(serde_json::from_value(add).unwrap())).unwrap();
    agent.prompt("/board next").unwrap();
    while !matches!(next(&mut events).await, AgentEvent::TurnEnded { error: Some(_), .. }) {}
    let now = boards.read(&board).unwrap();
    assert!(!now.active && now.problem.is_some() && !now.item(3).unwrap().blocked);
    slot.stop().await;
}

#[tokio::test]
async fn a_profile_brings_its_mode_rules_and_instructions_and_takes_them_along() {
    let reviewer = json!({
        "prompt": "You only review.", "mode": "ask", "approvals": { "tools": { "read_file": "ask" } },
    });
    let place = Place::new(json!({ "profiles": { "reviewer": reviewer } }));
    let model = model([
        call("read_file", json!({ "path": "a.txt" })),
        ScriptedResponse::text("Fine."),
        ScriptedResponse::text("Hello."),
    ]);
    let slot = Slot::new(CLIENT);
    let (info, mut events) = place.start(&slot, place.options(&model), None).await;
    assert_eq!(info.options[2]["currentValue"], "none");
    let agent = slot.running().await.unwrap();
    assert!(agent.set_option(PROFILE_OPTION, "gone").await.is_err());
    let options = agent.set_option(PROFILE_OPTION, "reviewer").await.unwrap();
    assert_eq!(
        (&options[0]["currentValue"], &options[2]["currentValue"]),
        (&json!("ask"), &json!("reviewer"))
    );
    agent.prompt("Look at a").unwrap();
    let (.., asked) = turn(&agent, &mut events, Some("allow_once")).await;
    assert_eq!(asked, ["Tool call: read_file"]);

    // The stored chat still has it.
    let session = info.session_id.clone();
    slot.stop().await;
    let (info, mut events) = place.start(&slot, place.options(&model), Some(&session)).await;
    assert_eq!(info.options[2]["currentValue"], "reviewer");
    let agent = slot.running().await.unwrap();
    let options = agent.set_option(PROFILE_OPTION, "none").await.unwrap();
    assert_eq!(options[0]["currentValue"], "code");
    agent.prompt("Hi").unwrap();
    turn(&agent, &mut events, None).await;
    let requests = model.requests();
    let text = |number: usize| serde_json::to_string(&requests[number]).unwrap();
    assert!(text(0).contains("You only review.") && !requests[0].tools.contains_key("edit_file"));
    assert!(!text(2).contains("You only review.") && requests[2].tools.contains_key("edit_file"));
    slot.stop().await;
}

/// A model server with the API of OpenAI: the first answer calls a tool, the second one has two parts.
async fn model_server(said: mpsc::UnboundedSender<String>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let chunk = |delta: Value, end: Value| {
            let choice = json!({ "index": 0, "delta": delta, "finish_reason": end });
            let chunk = json!({ "id": "1", "object": "chat.completion.chunk", "created": 1, "model": "m",
                                "choices": [choice] });
            format!("data: {chunk}\n\n")
        };
        let call = json!({ "role": "assistant", "tool_calls": [{ "index": 0, "id": "c1", "type": "function",
            "function": { "name": "read_file", "arguments": "{\"path\":\"a.txt\"}" } }] });
        let usage = json!({ "id": "1", "object": "chat.completion.chunk", "created": 1, "model": "m", "choices": [],
            "usage": { "prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12 } });
        let first = chunk(call, Value::Null) + &chunk(json!({}), json!("tool_calls"));
        let second = chunk(json!({ "role": "assistant", "content": "It says " }), Value::Null)
            + &chunk(json!({ "content": "one." }), Value::Null)
            + &chunk(json!({}), json!("stop"));
        for answer in [first, second] {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let (mut line, mut length) = (String::new(), 0);
            while stream.read_line(&mut line).await.unwrap() > 2 {
                if let Some(count) = line.to_lowercase().strip_prefix("content-length:") {
                    length = count.trim().parse().unwrap();
                }
                line.clear();
            }
            let mut body = vec![0; length];
            tokio::io::AsyncReadExt::read_exact(&mut stream, &mut body).await.unwrap();
            said.send(String::from_utf8(body).unwrap()).unwrap();
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            let text = format!("{head}{answer}data: {usage}\n\ndata: [DONE]\n\n");
            stream.write_all(text.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        }
    });
    address
}

#[tokio::test]
async fn a_model_server_answers_in_parts_and_calls_tools() {
    let (sender, mut said) = mpsc::unbounded_channel();
    let url = model_server(sender).await;
    let place = Place::new(json!({ "model": "openai/m", "llm": { "base_url": url, "load_env": false } }));
    let options = Options { model: None, ..place.options(&model([])) };
    let slot = Slot::new(CLIENT);
    let (_, mut events) = place.start(&slot, options, None).await;
    let agent = slot.running().await.unwrap();
    agent.prompt("What does a say?").unwrap();
    let (text, updates, end, _) = turn(&agent, &mut events, None).await;
    assert_eq!((text.as_str(), end.as_deref()), ("It says one.", Some("end_turn")));
    let parts = updates.iter().filter(|update| update["sessionUpdate"] == "agent_message_chunk").count();
    assert_eq!(parts, 2);
    let first = said.recv().await.unwrap();
    assert!(first.contains("\"stream\":true") && first.contains("What does a say?"), "{first}");
    assert!(said.recv().await.unwrap().contains("lines 1-1 of 1"));
    let usage = updates.iter().find(|update| update["sessionUpdate"] == "session_info_update").unwrap();
    assert_eq!(usage["_meta"]["persuader"]["usage"]["answer"]["promptTokens"], 20);
    slot.stop().await;
}

/// The same through HTTP, as with a server such as LM Studio.
#[tokio::test]
async fn a_model_behind_an_address_uses_tools_and_answers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let call = json!({ "tool_calls": [{ "index": 0, "id": "c1", "function":
            { "name": "read_file", "arguments": r#"{"path":"a.txt"}"# } }] });
        let mut requests = Vec::new();
        for (delta, finish) in [(call, "tool_calls"), (json!({ "content": "It says one." }), "stop")] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            let head = String::from_utf8(head).unwrap().to_lowercase();
            let length = head.lines().find_map(|line| line.strip_prefix("content-length: ")).unwrap();
            let mut body = vec![0; length.parse().unwrap()];
            stream.read_exact(&mut body).await.unwrap();
            requests.push((head, serde_json::from_slice::<Value>(&body).unwrap()));
            let part = |delta: Value, finish: Value| {
                let choice = json!({ "index": 0, "delta": delta, "finish_reason": finish });
                let chunk = json!({ "id": "a", "object": "chat.completion.chunk", "created": 1, "model": "m",
                    "choices": [choice] });
                format!("data: {chunk}\n\n")
            };
            let body = part(delta, Value::Null) + &part(json!({}), json!(finish)) + "data: [DONE]\n\n";
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close";
            let reply = format!("{head}\r\ncontent-length: {}\r\n\r\n{body}", body.len());
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
        requests
    });
    let llm = json!({ "base_url": url, "api_key": "secret", "temperature": 0.5, "max_retries": 0 });
    let place = Place::new(json!({ "model": "openai/m", "llm": llm }));
    let slot = Slot::new(CLIENT);
    let options = Options { model: None, ..place.options(&model([])) };
    let (_, mut events) = place.start(&slot, options, None).await;
    let agent = slot.running().await.unwrap();
    agent.prompt("What is in a.txt?").unwrap();
    let (text, ..) = turn(&agent, &mut events, None).await;
    assert_eq!(text, "It says one.");
    slot.stop().await;

    let requests = server.await.unwrap();
    assert!(requests.iter().all(|(head, _)| head.contains("authorization: bearer secret")));
    let (_, first) = &requests[0];
    assert_eq!((&first["model"], &first["temperature"]), (&json!("m"), &json!(0.5)));
    assert!(first["tools"].to_string().contains("read_file"));
    let result = requests[1].1["messages"].as_array().unwrap().last().unwrap();
    assert_eq!((&result["role"], &result["tool_call_id"]), (&json!("tool"), &json!("c1")));
    assert!(result["content"].to_string().contains("one"), "{result}");
}
