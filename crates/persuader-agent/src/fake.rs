//! A process that stands in for the agent in tests, also in those of other crates (feature `fake`). A test binary starts itself
//! again: it needs a test that only calls [`run`], and [`command`] gets the path of that test.

use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::time::Duration;
use tokio::process::Command;

const FAKE: &str = "PERSUADER_FAKE_AGENT";

/// Is the agent if the process was started by [`command`], and then never returns. Otherwise does nothing.
pub fn run() {
    let Ok(behavior) = std::env::var(FAKE) else {
        return;
    };
    // The test harness has written to this line already.
    println!();
    let mut prompt = Value::Null;
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let say = |text: &str| {
            let update = json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text},
            });
            let params = json!({"sessionId": "1", "update": update});
            println!("{}", json!({"jsonrpc": "2.0", "method": "session/update", "params": params}));
        };
        let result = match request["method"].as_str().unwrap_or("answer") {
            // Asks for permission or waits for the cancel.
            "session/prompt" => {
                let text = request["params"]["prompt"][0]["text"].as_str().unwrap();
                if behavior == "writes" {
                    std::fs::write("written.txt", text).unwrap();
                }
                if ["repeats", "writes"].contains(&behavior.as_str()) && text != "ask" {
                    say(text);
                    let result = json!({"stopReason": "end_turn"});
                    println!("{}", json!({"jsonrpc": "2.0", "id": request["id"], "result": result}));
                    continue;
                }
                say("Hello");
                if behavior == "forms" {
                    let part = json!({"component": "CheckBox", "id": "tag", "label": "Set a tag"});
                    let params = json!({"form": {"title": "Release", "parts": [part]}, "agent": null});
                    println!(
                        "{}",
                        json!({"jsonrpc": "2.0", "id": 0, "method": "_persuader/forms/fill", "params": params})
                    );
                }
                if text == "ask" || behavior == "asks" {
                    let params = json!({
                        "toolCall": {"title": "Tool call: fs/read", "rawInput": {"path": "x"}},
                        "options": [{"optionId": "allow_once"}, {"optionId": "reject_once"}],
                    });
                    println!(
                        "{}",
                        json!({"jsonrpc": "2.0", "id": 0, "method": "session/request_permission", "params": params})
                    );
                }
                prompt = request["id"].clone();
                continue;
            }
            "answer" if behavior == "forms" => {
                say(&request["result"]["values"].to_string());
                let result = json!({"stopReason": "end_turn"});
                println!("{}", json!({"jsonrpc": "2.0", "id": prompt, "result": result}));
                continue;
            }
            method @ ("answer" | "session/cancel") => {
                let outcome = &request["result"]["outcome"];
                if method == "answer" {
                    let option = outcome["optionId"].as_str();
                    say(option.unwrap_or("cancelled"));
                    if option.is_none() {
                        continue;
                    }
                }
                let reason = if method == "answer" { "end_turn" } else { "cancelled" };
                let result = json!({"stopReason": reason});
                println!("{}", json!({"jsonrpc": "2.0", "id": prompt, "result": result}));
                continue;
            }
            "session/set_config_option" => {
                let (id, value) = (&request["params"]["configId"], &request["params"]["value"]);
                json!({"configOptions": [{"id": "mode", "currentValue": "code"},
                    {"id": id, "currentValue": value}]})
            }
            "session/set_mode" if request["params"]["modeId"] != "ask" => {
                println!(
                    "{}",
                    json!({"jsonrpc": "2.0", "id": request["id"], "error": {"code": 1, "message": "unknown mode"}})
                );
                continue;
            }
            "initialize" if behavior == "broken" => {
                eprintln!("Error: invalid config");
                std::process::exit(3);
            }
            "initialize" => json!({
                "protocolVersion": 1,
                "agentInfo": {"name": "fake", "version": "9.0.0"},
                "agentCapabilities": {
                    "loadSession": behavior == "stored" || behavior == "folders",
                    "sessionCapabilities": {"list": {}, "delete": {}},
                    "_meta": {"persuader": {"files": true}},
                },
            }),
            "_persuader/files/add" => json!({"files": request["params"]}),
            "session/load" => {
                say(request["params"]["sessionId"].as_str().unwrap());
                if behavior == "folders" {
                    say(&request["params"]["additionalDirectories"].to_string());
                }
                json!({"modes": {"currentModeId": "ask"}})
            }
            // Never answers, and does not notice the end of stdin either.
            "session/new" if behavior == "hang" => {
                std::thread::sleep(Duration::from_secs(60));
                return;
            }
            _ => json!({"sessionId": "1", "modes": {"currentModeId": "code"}}),
        };
        println!("{}", json!({"jsonrpc": "2.0", "id": request["id"], "result": result}));
        std::io::stdout().flush().unwrap();
        if behavior == "crash" && request["method"] == "session/new" {
            std::thread::sleep(Duration::from_millis(200));
            eprintln!("thread panicked");
            std::process::exit(101);
        }
    }
    std::process::exit(0);
}

/// `test` is the path of the test that calls [`run`], as in `tests::fake_agent`.
pub fn command(test: &str, behavior: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", test, "--nocapture"]).env(FAKE, behavior);
    command
}
