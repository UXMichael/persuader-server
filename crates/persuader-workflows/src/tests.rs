use super::*;
use serde_json::{Value, json};

fn workflow(steps: Value, lines: Value) -> Workflow {
    let mut steps = steps;
    for step in steps.as_array_mut().unwrap() {
        step["x"] = json!(0);
        step["y"] = json!(0);
    }
    let lines = lines.as_array().unwrap().iter().enumerate().map(|(index, line)| {
        let mut line = line.clone();
        line["id"] = json!(format!("l{index}"));
        line
    });
    let lines: Vec<_> = lines.collect();
    serde_json::from_value(json!({ "format": 1, "steps": steps, "lines": lines })).unwrap()
}

fn codes(problems: Vec<Problem>) -> Vec<(String, Code)> {
    problems.into_iter().map(|problem| (problem.at, problem.code)).collect()
}

/// Plan, then code and docs side by side, a review that decides, and an approval.
fn complete() -> Workflow {
    let agent = Uuid::new_v4();
    let step =
        |id: &str, task: &str| json!({ "id": id, "name": id, "kind": "agent", "agent": agent, "task": task });
    workflow(
        json!([
            step("Plan", "Plan {{input}}"),
            step("Code", "Do {{ plan }}"),
            step("Docs", "Describe it"),
            step("Review", "Check {{Code}} and {{Docs}}"),
            { "id": "Good", "name": "Good", "kind": "decision", "by": "rules" },
            { "id": "Ship", "name": "Ship", "kind": "approval", "task": "Ship it?" },
        ]),
        json!([
            { "from": "start", "to": "Plan" },
            { "from": "Plan", "to": "Code" },
            { "from": "Plan", "to": "Docs" },
            { "from": "Code", "to": "Review" },
            { "from": "Docs", "to": "Review" },
            { "from": "Review", "to": "Good" },
            { "from": "Good", "to": "Ship", "rule": { "test": "contains", "text": "fine" } },
            { "from": "Good", "to": "Plan" },
        ]),
    )
}

#[test]
fn a_complete_workflow_has_no_problems_and_survives_json() {
    let workflow = complete();
    assert_eq!((workflow.faults(), workflow.gaps()), (vec![], vec![]));
    let json = serde_json::to_string(&workflow).unwrap();
    assert_eq!(serde_json::from_str::<Workflow>(&json).unwrap(), workflow);
    assert_eq!(workflow.max_rounds, 5);
}

#[test]
fn an_empty_workflow_can_be_saved_but_not_run() {
    let empty = Workflow::default();
    assert_eq!(empty.faults(), []);
    assert_eq!(codes(empty.gaps()), [("start".into(), Code::NoStart)]);
}

#[test]
fn faults_are_found() {
    let mut broken = complete();
    broken.steps[1].name = " plan ".into();
    broken.steps[2].name = "input".into();
    broken.steps[3].name = "a {{b}}".into();
    broken.steps[4].x = f64::NAN;
    broken.lines[1].to = "Nowhere".into();
    broken.lines[2].from = "start".into();
    broken.lines[2].to = "Plan".into();
    broken.lines[3].to = "start".into();
    broken.max_rounds = 0;
    let expected = [
        ("", Code::BadRounds),
        ("Code", Code::SameName),
        ("Docs", Code::SameName),
        ("Review", Code::BadName),
        ("Good", Code::BadPosition),
        ("l1", Code::LooseLine),
        ("l2", Code::DoubleLine),
        ("l3", Code::LooseLine),
    ];
    assert_eq!(codes(broken.faults()), expected.map(|(at, code)| (at.to_owned(), code)));

    let newer = Workflow { format: 2, ..Workflow::default() };
    assert_eq!(codes(newer.faults()), [(String::new(), Code::NewerFormat)]);
    let unknown =
        json!({ "format": 1, "steps": [{ "id": "a", "name": "a", "x": 0, "y": 0, "kind": "magic" }] });
    assert!(serde_json::from_value::<Workflow>(unknown).is_err());
}

#[test]
fn gaps_are_found() {
    let gaps = workflow(
        json!([
            { "id": "a", "name": "A", "kind": "agent", "agent": null, "task": "{{B}} {{Nobody}}" },
            { "id": "b", "name": "B", "kind": "workflow", "workflow": null },
            { "id": "c", "name": "C", "kind": "decision", "by": "agent" },
            { "id": "d", "name": "D", "kind": "decision", "by": "rules" },
            { "id": "e", "name": "E", "kind": "approval" },
        ]),
        json!([
            { "from": "start", "to": "a" },
            { "from": "a", "to": "c" },
            { "from": "c", "to": "a", "name": "again" },
            { "from": "c", "to": "d", "name": "Again" },
            { "from": "d", "to": "e", "rule": { "test": "lacks", "text": " " } },
            { "from": "e", "to": "a", "outcome": "returned" },
        ]),
    );
    assert_eq!(gaps.faults(), []);
    let expected = [
        ("a", Code::UnknownStep),
        ("a", Code::NoAgent),
        ("b", Code::Unreachable),
        ("b", Code::NoWorkflow),
        ("c", Code::NoAgent),
        ("l3", Code::UnnamedWay),
        ("d", Code::FewWays),
        ("d", Code::NoOtherwise),
        ("l4", Code::EmptyRule),
        ("e", Code::NoApproved),
    ];
    assert_eq!(codes(gaps.gaps()), expected.map(|(at, code)| (at.to_owned(), code)));
}

#[test]
fn results_are_filled_in_once() {
    let value = |name: &str| match name {
        "Plan" => Some("use {{input}}".to_owned()),
        "input" => Some("a shop".to_owned()),
        _ => None,
    };
    assert_eq!(fill("{{input}}: {{ Plan }}!", value), "a shop: use {{input}}!");
    assert_eq!(fill("{{Gone}} {{}} {{a\nb}} { {{", value), "{{Gone}} {{}} {{a\nb}} { {{");
    assert_eq!(fill("{{{Plan}}", value), "{use {{input}}");
    assert_eq!(placeholders("{{a}} and {{ b c }}"), ["a", "b c"]);
}

#[test]
fn rules_compare_results_and_rounds() {
    let result = |step: &str| (step == "tests").then_some("3 FAILED");
    let rule = |rule: Value| serde_json::from_value::<Rule>(rule).unwrap();
    let failed = rule(json!({ "test": "contains", "text": "failed", "step": "tests" }));
    assert!(failed.fits("", 1, result));
    assert!(!rule(json!({ "test": "contains", "text": "failed" })).fits("fine", 1, result));
    assert!(rule(json!({ "test": "lacks", "text": "failed", "step": "gone" })).fits("", 1, result));
    let third = rule(json!({ "test": "round", "at_least": 3 }));
    assert!(!third.fits("", 2, result) && third.fits("", 3, result));
}

#[test]
fn a_workflow_inside_of_itself_is_found() {
    let [a, b, c] = [(); 3].map(|_| Uuid::new_v4());
    let mut uses = HashMap::from([(a, HashSet::from([b, c])), (b, HashSet::from([c]))]);
    assert!(!contains_itself(a, &uses));
    uses.insert(c, HashSet::from([a]));
    assert!(contains_itself(a, &uses) && contains_itself(c, &uses));
    assert!(contains_itself(b, &HashMap::from([(b, HashSet::from([b]))])));
}

#[test]
fn an_agent_has_no_place_for_secrets() {
    let agent =
        |servers: Value| serde_json::from_value::<Agent>(json!({ "role": "Tester", "servers": servers }));
    let fine = agent(json!([
        { "name": "git", "command": "uvx", "args": ["mcp-server-git"], "env": ["GITHUB_TOKEN"] },
        { "name": "docs", "url": "https://example.com/mcp", "token_env": "DOCS_TOKEN" },
    ]));
    let fine = fine.unwrap();
    assert_eq!(fine.faults(), []);
    let json = serde_json::to_value(&fine).unwrap();
    assert_eq!(serde_json::from_value::<Agent>(json).unwrap(), fine);
    assert!(agent(json!([{ "name": "git", "command": "x", "env": { "TOKEN": "secret" } }])).is_err());
    // Agents that nobody gave the project look as before to older tools.
    assert!(serde_json::to_value(&fine).unwrap().get("project").is_none());
    let mut planner = Agent { project: ProjectAccess::Write, ..fine };
    assert_eq!(serde_json::to_value(&planner).unwrap()["project"], "write");
    assert_eq!(planner.faults(), []);
    planner.servers[0].name = PROJECT_SERVER.into();
    assert_eq!(planner.faults(), [Code::SameName.about("servers", PROJECT_SERVER)]);
    assert!(serde_json::from_value::<Agent>(json!({ "api_key": "x" })).is_err());
    let wrong = agent(json!([
        { "name": "a b", "command": "x" },
        { "name": "c", "command": "x", "env": ["TOKEN=secret"] },
        { "name": "c", "url": "file:///etc" },
    ]));
    let codes: Vec<_> = wrong.unwrap().faults().into_iter().map(|problem| problem.code).collect();
    assert_eq!(codes, [Code::BadName, Code::BadServer, Code::SameName, Code::BadServer]);
}

#[test]
fn long_results_keep_both_ends() {
    let text = shorten(format!("begin{}end", "ä".repeat(MAX_RESULT)));
    assert!(text.starts_with("begin") && text.ends_with("end") && text.chars().count() <= MAX_RESULT);
    assert_eq!(shorten("short".into()), "short");
}
