//! Whole runs with a server and an agent that only play their parts.

use crate::{Options, Runner, checkout};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use clap::Parser;
use persuader_agent::fake;
use persuader_client::Server;
use persuader_runs::claims::{self, Claimed};
use persuader_runs::worktrees::git;
use persuader_workflows::McpServer;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::watch;

const AGENT: &str = "0198a000-0000-7000-8000-000000000001";
const WORKFLOW: &str = "0198a000-0000-7000-8000-000000000002";
const OTHER: &str = "0198a000-0000-7000-8000-000000000003";

/// The agent in the tests below: this program again, see [`fake`].
#[test]
fn fake_agent() {
    fake::run();
}

#[derive(Default)]
struct Said {
    requests: Vec<(String, Value)>,
    answers: Vec<Value>,
    wanted: Option<&'static str>,
    /// What the user answers at once.
    reply: Option<Value>,
    lost: bool,
    /// The server does not know forms.
    old: bool,
}

type Shared = Arc<Mutex<Said>>;

async fn answer(State(said): State<Shared>, method: Method, uri: Uri, body: Bytes) -> Response {
    let mut said = said.lock().unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let what = format!("{method} {}", uri.path().strip_prefix("/api/v1/runner/run").unwrap());
    said.requests.push((what.clone(), body.clone()));
    if said.lost {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match what.as_str() {
        "POST /questions" if said.old && body["kind"] == "form" => {
            return StatusCode::UNPROCESSABLE_ENTITY.into_response();
        }
        "POST /questions" => {
            if let Some(reply) = said.reply.take() {
                let mut question = body;
                question["answer"] = reply;
                said.answers.push(question);
            }
        }
        "POST /renew" => {
            let wanted = said.wanted.unwrap_or("run");
            let body = json!({ "wanted": wanted, "answers": said.answers }).to_string();
            return ([("content-type", "application/json")], body).into_response();
        }
        _ => {
            if let Some(id) = what.strip_prefix("DELETE /questions/") {
                said.answers.retain(|answer| answer["id"] != id);
            }
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

struct Stage {
    runner: Arc<Runner>,
    said: Shared,
    /// What the agents were started with.
    options: Arc<Mutex<Vec<persuader_adk::Options>>>,
    _data: TempDir,
}

async fn stage(behavior: &'static str, options: &[&str]) -> Stage {
    let said = Shared::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(answer).with_state(Arc::clone(&said));
    tokio::spawn(async move { axum::serve(listener, app).await });
    let data = tempfile::tempdir().unwrap();
    let folder = data.path().to_str().unwrap();
    let options = [&["runner", "--server", &url, "--data-dir", folder], options].concat();
    let started = Arc::<Mutex<Vec<_>>>::default();
    let keep = Arc::clone(&started);
    let agent = move |folder: &Path, options| {
        keep.lock().unwrap().push(options);
        let mut command = fake::command("tests::fake_agent", behavior);
        // What follows is no option of the test program.
        command.current_dir(folder).arg("--");
        command.into()
    };
    let runner = Runner {
        options: Options::parse_from(options),
        server: Arc::new(Server::new(url.parse().unwrap(), Some("runner_1".into()), None)),
        servers: vec![],
        repositories: Default::default(),
        agent: Arc::new(agent),
    };
    Stage { runner: Arc::new(runner), said, options: started, _data: data }
}

/// A run of an agent, then an approval, then the agent again.
fn claimed(agent: Value, records: Value, answers: Value) -> Claimed {
    let step = |id: &str, name: &str| json!({ "id": id, "name": name, "kind": "agent", "agent": AGENT, "task": name, "x": 0, "y": 0 });
    let line = |id: &str, from: &str, to: &str| json!({ "id": id, "from": from, "to": to });
    let workflow = json!({
        "format": 1,
        "steps": [step("a", "Write"), step("b", "Send"),
            { "id": "ok", "name": "Look", "kind": "approval", "task": "Is it fine?", "x": 0, "y": 0 }],
        "lines": [line("1", "start", "a"), line("2", "a", "ok"), line("3", "ok", "b")],
    });
    serde_json::from_value(json!({
        "id": OTHER, "token": "run_1", "lease_seconds": 60, "project_id": OTHER, "workflow_id": WORKFLOW,
        "workflow_version": 1, "user_id": OTHER, "user": "Bob", "task": "", "revision": 1, "state": "running",
        "started_at": "2026-12-31T10:00:00Z", "records": records, "answers": answers,
        "plan": {
            "agents": [{ "id": AGENT, "name": "Writer", "version": 1, "definition": agent }],
            "workflows": [{ "id": WORKFLOW, "name": "Letter", "version": 1, "definition": workflow }],
        },
    }))
    .unwrap()
}

impl Stage {
    async fn work(&self, claimed: Claimed) {
        let (_stop, stopping) = watch::channel(false);
        let work = claims::work(Arc::clone(&self.runner) as _, claimed, stopping);
        tokio::time::timeout(Duration::from_secs(60), work).await.unwrap();
        // Nothing is left on the computer.
        assert_eq!(std::fs::read_dir(self.runner.options.runs_dir()).unwrap().count(), 0);
    }

    fn sent(&self, what: &str) -> Vec<Value> {
        let said = self.said.lock().unwrap();
        said.requests.iter().filter(|(request, _)| request == what).map(|(_, body)| body.clone()).collect()
    }

    fn last_state(&self) -> Value {
        self.sent("PUT ").last().unwrap()["state"].clone()
    }
}

#[tokio::test]
async fn a_run_waits_for_an_approval_without_the_runner_and_goes_on_with_it() {
    let stage = stage("repeats", &[]).await;
    stage.work(claimed(json!({}), json!([]), json!([]))).await;
    assert_eq!(stage.last_state(), "waiting");
    let asked = stage.sent("POST /questions");
    assert_eq!(asked.len(), 1);
    assert_eq!((&asked[0]["kind"], &asked[0]["step"]), (&json!("approval"), &json!("ok")));
    assert_eq!(asked[0]["question"]["message"], "Is it fine?");
    assert!(!stage.options.lock().unwrap()[0].tools.files);
    assert_eq!(stage.sent("POST /release"), [json!({ "problem": null })]);

    let records = stage.sent("PUT ").last().unwrap()["records"].clone();
    let answer = json!([{ "id": AGENT, "kind": "approval", "step": "ok", "round": 1,
        "answer": { "approved": true, "note": "Go" } }]);
    stage.said.lock().unwrap().requests.clear();
    stage.work(claimed(json!({}), records.clone(), answer)).await;
    assert_eq!(stage.last_state(), "done");
    let after = stage.sent("PUT ").last().unwrap()["records"].clone();
    // The first step did not run again.
    assert_eq!(after[0], records[0]);
    assert_eq!((&after[1]["result"], after.as_array().unwrap().len()), (&json!("Go"), 3));
    assert!(stage.sent("POST /release").is_empty(), "the end of the run has ended the token");
}

#[tokio::test]
async fn a_question_of_an_agent_gets_the_answer_of_the_user() {
    let stage = stage("asks", &[]).await;
    stage.said.lock().unwrap().reply = Some(json!({ "option": "allow_once" }));
    stage.work(claimed(json!({}), json!([]), json!([]))).await;
    let asked = stage.sent("POST /questions");
    assert_eq!(
        (&asked[0]["kind"], &asked[0]["question"]["title"]),
        (&json!("permission"), &json!("Tool call: fs/read"))
    );
    assert_eq!(stage.last_state(), "waiting");
    let records = stage.sent("PUT ").last().unwrap()["records"].clone();
    assert!(records[0]["result"].as_str().unwrap().contains("allow_once"), "{records}");
}

#[tokio::test]
async fn a_form_of_an_agent_is_filled_in_by_the_user_if_the_server_knows_forms() {
    for (old, reply, said) in [
        (false, json!({ "values": { "tag": true } }), r#"{"tag":true}"#),
        (false, json!({ "values": null }), "null"),
        (true, json!({}), "null"),
    ] {
        let stage = stage("forms", &[]).await;
        {
            let mut answers = stage.said.lock().unwrap();
            (answers.old, answers.reply) = (old, Some(reply));
        }
        stage.work(claimed(json!({}), json!([]), json!([]))).await;
        let asked = stage.sent("POST /questions");
        assert_eq!(
            (&asked[0]["kind"], &asked[0]["question"]["form"]["title"]),
            (&json!("form"), &json!("Release"))
        );
        assert_eq!(stage.last_state(), "waiting");
        let records = stage.sent("PUT ").last().unwrap()["records"].clone();
        assert!(records[0]["result"].as_str().unwrap().ends_with(said), "{records}");
    }
}

#[tokio::test]
async fn a_run_stops_when_the_user_wants_it_or_another_runner_has_it() {
    for (wanted, state) in [("pause", "paused"), ("cancel", "cancelled")] {
        let stage = stage("asks", &[]).await;
        stage.said.lock().unwrap().wanted = Some(wanted);
        stage.work(claimed(json!({}), json!([]), json!([]))).await;
        assert_eq!(stage.last_state(), state);
        assert_eq!(stage.sent("POST /release").len(), usize::from(wanted == "pause"));
    }
    let stage = stage("asks", &[]).await;
    stage.said.lock().unwrap().lost = true;
    stage.work(claimed(json!({}), json!([]), json!([]))).await;
    assert_eq!(stage.said.lock().unwrap().requests.len(), 1, "it has no say any more");
}

#[tokio::test]
async fn a_runner_that_stops_leaves_the_run_to_another() {
    let stage = stage("asks", &[]).await;
    let (stop, stopping) = watch::channel(false);
    let end = async {
        while stage.sent("POST /questions").is_empty() && stage.sent("POST /release").is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        stop.send(true).unwrap();
    };
    tokio::join!(
        claims::work(Arc::clone(&stage.runner) as _, claimed(json!({}), json!([]), json!([])), stopping),
        end
    );
    assert_eq!(stage.last_state(), "running");
    assert_eq!(stage.sent("POST /release"), [json!({ "problem": null })]);
}

#[tokio::test]
async fn the_operator_sets_the_limits() {
    let servers = json!([{ "name": "files", "command": "npx", "args": [] }]);
    let mut stage = stage("repeats", &["--max-cost", "1.5"]).await;
    let agent = json!({ "servers": servers });
    stage.work(claimed(agent.clone(), json!([]), json!([]))).await;
    let problem = stage.sent("POST /release")[0]["problem"].as_str().unwrap().to_owned();
    assert!(problem.contains("`files`") && stage.sent("PUT ").is_empty(), "{problem}");

    // Exactly this one, so another program with the same name stays out.
    Arc::get_mut(&mut stage.runner).unwrap().servers =
        serde_json::from_value::<Vec<McpServer>>(servers).unwrap();
    stage.work(claimed(agent, json!([]), json!([]))).await;
    assert_eq!(stage.last_state(), "waiting");

    let spent =
        json!([{ "step": "a", "round": 1, "name": "Write", "state": "done", "cost": 1.6, "started_at": 1 }]);
    stage.said.lock().unwrap().requests.clear();
    stage.work(claimed(json!({}), spent, json!([]))).await;
    assert_eq!(stage.sent("POST /release"), [json!({ "problem": "cost" })]);
}

#[tokio::test]
async fn the_work_of_a_run_is_in_its_branch_before_the_server_hears_of_it() {
    let mut stage = stage("writes", &[]).await;
    let parent = tempfile::tempdir().unwrap();
    let (bare, repository) = checkout::tests::origin(parent.path());
    Arc::get_mut(&mut stage.runner).unwrap().repositories.insert(OTHER.parse().unwrap(), repository);
    stage.work(claimed(json!({}), json!([]), json!([]))).await;
    assert_eq!(stage.last_state(), "waiting");
    let named = stage.sent("PUT /branch");
    let branch = named[0]["branch"].as_str().unwrap();
    assert_eq!((named.len(), branch), (1, "persuader/letter-000000000003"));
    let log = git(&bare, &["log", "--format=%an %s", branch]).unwrap();
    assert!(log.starts_with("persuader Write\n"), "{log}");
    assert!(git(&bare, &["ls-tree", "--name-only", branch]).unwrap().contains("written.txt"));

    // Files only because there is a checkout, and never commands or the secrets of the runner.
    let options = stage.options.lock().unwrap()[0].clone();
    assert!(
        options.tools.files && !options.tools.commands && !options.tools.fetch && !options.project_config
    );
    assert!(options.approvals.is_some() && options.hidden.contains(&crate::home::KEY.to_owned()));

    // Without the repository there is nothing to go on with.
    Arc::get_mut(&mut stage.runner).unwrap().repositories.clear();
    let mut again = claimed(json!({}), json!([]), json!([]));
    again.branch = Some(branch.to_owned());
    stage.work(again).await;
    let problem = stage.sent("POST /release").last().unwrap()["problem"].to_string();
    assert!(problem.contains("does not know the repository"), "{problem}");
}

#[tokio::test]
async fn a_step_whose_result_cannot_be_pushed_is_not_done() {
    let mut stage = stage("writes", &[]).await;
    let parent = tempfile::tempdir().unwrap();
    let (bare, repository) = checkout::tests::origin(parent.path());
    git(&bare, &["config", "receive.maxInputSize", "1"]).unwrap();
    Arc::get_mut(&mut stage.runner).unwrap().repositories.insert(OTHER.parse().unwrap(), repository);
    stage.work(claimed(json!({}), json!([]), json!([]))).await;
    let done =
        |run: &Value| run["records"].as_array().unwrap().iter().any(|record| record["state"] == "done");
    assert!(!stage.sent("PUT ").iter().any(done));
    let problem = stage.sent("POST /release").last().unwrap()["problem"].to_string();
    assert!(problem.contains("could not be pushed"), "{problem}");
}
