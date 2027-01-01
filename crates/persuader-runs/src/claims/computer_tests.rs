//! Runs on the computer of a user, with a server that only plays its part and a model that says what the test wants.

use super::computer::Computer;
use super::{Work, serve};
use crate::engine::Boxed;
use crate::worktrees::git;
use crate::{Runs, Surroundings, tools};
use adk_model::{ScriptedLlm, ScriptedResponse};
use anyhow::{Result, bail};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use persuader_agent::{ClientInfo, Launch};
use persuader_client::Server;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::watch;
use url::Url;

const AGENT: &str = "0198a000-0000-7000-8000-000000000001";
const WORKFLOW: &str = "0198a000-0000-7000-8000-000000000002";
const RUN: &str = "0198a000-0000-7000-8000-000000000003";

#[derive(Default)]
struct Said {
    /// What waits for the computer.
    waiting: Vec<Value>,
    requests: Vec<(String, Value)>,
    answers: Vec<Value>,
}

type Shared = Arc<Mutex<Said>>;

/// Allows every tool call at once.
async fn answer(State(said): State<Shared>, method: Method, uri: Uri, body: Bytes) -> Response {
    let mut said = said.lock().unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let what = format!("{method} {}", uri.path().strip_prefix("/api/v1/").unwrap());
    said.requests.push((what.clone(), body.clone()));
    let answer = match what.as_str() {
        "POST runner/run/questions" => {
            let mut question = body;
            question["answer"] = json!({ "option": "allow_once" });
            said.answers.push(question);
            return StatusCode::NO_CONTENT.into_response();
        }
        "POST runner/run/renew" => json!({ "wanted": "run", "answers": said.answers }),
        _ if what.ends_with("/claim") => said.waiting.pop().unwrap_or_default(),
        _ => {
            if let Some(id) = what.strip_prefix("DELETE runner/run/questions/") {
                said.answers.retain(|answer| answer["id"] != id);
            }
            return StatusCode::NO_CONTENT.into_response();
        }
    };
    ([("content-type", "application/json")], answer.to_string()).into_response()
}

struct App {
    config: PathBuf,
    model: Arc<ScriptedLlm>,
}

impl Surroundings for App {
    fn client_info(&self) -> ClientInfo {
        ClientInfo { name: "test", version: "1.0.0" }
    }

    fn agent(&self, _: &Path) -> Launch {
        let options = persuader_adk::Options {
            config: Some(self.config.clone()),
            model: Some(Arc::clone(&self.model) as Arc<dyn persuader_adk::Llm>),
            ..Default::default()
        };
        options.into()
    }

    fn other_folders(&self, _: &Path) -> Result<Vec<PathBuf>, String> {
        Ok(vec![])
    }

    fn variable(&self, _: &str) -> Option<String> {
        None
    }

    fn connect(&self, _: &Url) -> Boxed<Result<tools::Send>> {
        Box::pin(async { bail!("a run has a token of its own") })
    }
}

struct Stage {
    said: Shared,
    home: TempDir,
    computer: Arc<Computer>,
}

fn claimed(servers: Value) -> Value {
    let step = json!({ "id": "a", "name": "Write", "kind": "agent", "agent": AGENT, "task": "Write it", "x": 0, "y": 0 });
    let workflow =
        json!({ "format": 1, "steps": [step], "lines": [{ "id": "1", "from": "start", "to": "a" }] });
    json!({
        "id": RUN, "token": "run_1", "lease_seconds": 60, "project_id": RUN, "workflow_id": WORKFLOW,
        "workflow_version": 1, "user_id": RUN, "user": "Bob", "task": "", "revision": 1, "state": "running",
        "started_at": "2026-12-31T10:00:00Z", "records": [], "answers": [],
        "plan": {
            "agents": [{ "id": AGENT, "name": "Writer", "version": 1, "definition": { "servers": servers } }],
            "workflows": [{ "id": WORKFLOW, "name": "Letter", "version": 1, "definition": workflow }],
        },
    })
}

impl Stage {
    async fn new(has_workspace: bool, script: Vec<ScriptedResponse>) -> Self {
        let said = Shared::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url: Url = format!("http://{}", listener.local_addr().unwrap()).parse().unwrap();
        let app = Router::new().fallback(answer).with_state(Arc::clone(&said));
        tokio::spawn(async move { axum::serve(listener, app).await });

        let home = tempfile::tempdir().unwrap();
        let (workspace, state) = (home.path().join("shop"), home.path().join("state"));
        fs::create_dir_all(&workspace).unwrap();
        for args in [
            &["init", "--quiet", "-b", "main"][..],
            &["config", "user.name", "Bob"],
            &["config", "user.email", "bob@example.com"],
            &["config", "commit.gpgsign", "false"],
            &["commit", "--quiet", "--allow-empty", "-m", "Begin"],
        ] {
            git(&workspace, args).unwrap();
        }
        let model = Arc::new(ScriptedLlm::new("test", script));
        let surroundings: Arc<dyn Surroundings> = Arc::new(App { config: home.path().join("config"), model });
        let runs = Runs::new(Arc::clone(&surroundings));
        runs.open_for_tests(&state);
        let computer = Computer {
            url,
            id: RUN.parse().unwrap(),
            name: "Desk".into(),
            version: "1.0.0",
            connect: Arc::new(|url| Ok(Server::new(url.clone(), Some("token".into()), None))),
            workspace: Arc::new(move |_, _| has_workspace.then(|| workspace.clone())),
            surroundings,
            runs,
            state,
            working: Arc::default(),
        };
        Self { said, home, computer: Arc::new(computer) }
    }

    /// Lets the computer work until the run is over or given back.
    async fn work(&self, run: Value) {
        self.said.lock().unwrap().waiting.push(run);
        let (stop, stopping) = watch::channel(false);
        let serving = tokio::spawn(serve(Arc::clone(&self.computer) as Arc<dyn Work>, 2, stopping));
        let end = async {
            loop {
                let is_over = |(what, body): &(String, Value)| {
                    what == "POST runner/run/release" || what == "PUT runner/run" && body["state"] == "done"
                };
                if self.said.lock().unwrap().requests.iter().any(is_over) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), end).await.expect("the run does not end");
        stop.send(true).unwrap();
        serving.await.unwrap();
        assert_eq!(self.computer.working.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    fn sent(&self, what: &str) -> Vec<Value> {
        let said = self.said.lock().unwrap();
        said.requests.iter().filter(|(request, _)| request == what).map(|(_, body)| body.clone()).collect()
    }
}

fn write_file() -> Vec<ScriptedResponse> {
    let file = json!({ "path": "letter.txt", "content": "Dear Ada" });
    vec![ScriptedResponse::function_call("write_file", file), ScriptedResponse::text("Written.")]
}

#[tokio::test]
async fn a_run_works_in_a_branch_of_the_workspace_and_asks_its_user_on_the_server() {
    let stage = Stage::new(true, write_file()).await;
    stage.work(claimed(json!([]))).await;
    let claim = &stage.sent(&format!("POST computers/{RUN}/claim"))[0];
    assert_eq!(claim, &json!({ "name": "Desk", "version": "1.0.0" }));
    assert_eq!(stage.sent("POST runner/run/questions")[0]["question"]["title"], "Edit letter.txt");
    let last = stage.sent("PUT runner/run").pop().unwrap();
    assert_eq!((&last["state"], &last["records"][0]["result"]), (&json!("done"), &json!("Written.")));

    let named = stage.sent("PUT runner/run/branch").pop().unwrap();
    assert_eq!(named["repository"], "shop");
    let workspace = stage.home.path().join("shop");
    let branch = named["branch"].as_str().unwrap();
    assert_eq!(git(&workspace, &["show", &format!("{branch}:letter.txt")]).unwrap(), "Dear Ada");
    // The folder of the user is as it was, and the worktree is gone.
    assert!(!workspace.join("letter.txt").exists());
    assert_eq!(git(&workspace, &["worktree", "list"]).unwrap().lines().count(), 1);
    assert_eq!(fs::read_dir(stage.home.path().join("state/computer-runs")).unwrap().count(), 0);
}

#[tokio::test]
async fn without_a_workspace_the_agents_have_no_files() {
    let stage = Stage::new(false, write_file()).await;
    stage.work(claimed(json!([]))).await;
    assert!(stage.sent("POST runner/run/questions").is_empty());
    assert!(stage.sent("PUT runner/run/branch").is_empty());
    assert_eq!(stage.sent("PUT runner/run").pop().unwrap()["state"], "done");
}

#[tokio::test]
async fn a_program_that_the_user_has_not_allowed_here_does_not_start() {
    let stage = Stage::new(true, vec![]).await;
    stage.work(claimed(json!([{ "name": "files", "command": "touch", "args": ["x"] }]))).await;
    let problem = stage.sent("POST runner/run/release")[0]["problem"].as_str().unwrap().to_owned();
    assert!(problem.contains("start the workflow once") && problem.contains("`files`"), "{problem}");
    assert!(stage.sent("PUT runner/run").is_empty());
}
