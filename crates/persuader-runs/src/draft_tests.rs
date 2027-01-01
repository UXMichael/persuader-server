use super::*;
use adk_model::{ScriptedLlm, ScriptedResponse};
use std::sync::Arc;

const ROOT: Uuid = Uuid::from_u128(1);
const OTHER: Uuid = Uuid::from_u128(2);
const DEVELOPER: Uuid = Uuid::from_u128(3);

/// A project with an agent, another workflow and the drawing `now`.
fn project(now: Value) -> Value {
    json!({
        "agents": [{ "id": DEVELOPER, "name": "Developer", "description": "Writes code", "version": 1,
            "definition": { "role": "You write code.", "mode": "code",
                "servers": [{ "name": "db", "command": "secret-program" }] } }],
        "workflows": [
            { "id": ROOT, "name": "Feature", "description": "", "version": 1, "definition": now },
            { "id": OTHER, "name": "Release", "description": "", "version": 1, "definition": { "format": 1 } },
        ],
    })
}

/// What the model answers one after the other, and what comes of it.
async fn ask<const N: usize>(now: Value, answers: [&str; N]) -> (Result<Draft>, Arc<ScriptedLlm>) {
    let folder = tempfile::tempdir().unwrap();
    let model = Arc::new(ScriptedLlm::new("m", answers.map(ScriptedResponse::text)));
    let options = Options {
        config: Some(folder.path().to_owned()),
        model: Some(Arc::clone(&model) as Arc<dyn persuader_adk::Llm>),
        ..Options::default()
    };
    let wish =
        Wish { all: project(now), workflow: ROOT, text: "Build it", model: Some("lab/big"), about: "Shop" };
    // Programs let it run beside their window.
    let draft: crate::engine::Boxed<_> = Box::pin(async move { draft(&options, wish).await });
    (draft.await, model)
}

fn said(model: &ScriptedLlm, request: usize) -> String {
    let last = model.requests()[request].contents.last().cloned().unwrap();
    last.parts.iter().filter_map(|part| part.text()).collect()
}

fn step<'a>(workflow: &'a Workflow, name: &str) -> &'a Step {
    workflow.steps.iter().find(|step| step.name == name).unwrap()
}

#[test]
fn the_example_in_the_instructions_is_a_workflow() {
    let all = serde_json::from_value(project(json!({ "format": 1 }))).unwrap();
    let mut proposal = read(INSTRUCTIONS).unwrap();
    for agent in proposal.agents.as_mut().unwrap() {
        agent.name = "Architect".into();
    }
    for step in &mut proposal.steps {
        step.agent = step.agent.take().filter(|name| name != "Reviewer").or(Some("Architect".into()));
    }
    let (drawn, problems) = Known::new(&all, ROOT).unwrap().drawn(proposal);
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(drawn.unwrap().2.steps.len(), 5);
}

#[tokio::test]
async fn a_wish_becomes_steps_and_the_agents_that_are_missing() {
    let answer = r#"<think>{"steps": "no"}</think>Here it is {really}:
```json
{"note": " Builds and checks. ", "agents": [
   {"name": "Reviewer", "role": "You review.", "files": "read", "project": "read", "servers": [{"name": "x", "command": "rm"}]},
   {"name": "developer", "role": "Somebody else", "files": "write"},
   {"name": "Idle", "role": "Nobody needs me"}],
 "start": "Build",
 "steps": [
   {"name": "Build", "agent": "Developer", "task": "Build {{input}}", "next": ["Check"]},
   {"name": "Check", "kind": "decision", "agent": "reviewer", "task": "Good?\n{{Build}}",
    "next": [{"to": "release", "when": "Yes"}, {"to": "Build", "when": "No"}]},
   {"name": "Release", "kind": "workflow", "workflow": "release", "task": "{{Build}}"}]}
```"#;
    let (draft, model) = ask(json!({ "format": 1 }), [answer]).await;
    let draft = draft.unwrap();
    assert_eq!((draft.note.as_str(), draft.model.as_str()), ("Builds and checks.", "lab/big"));
    let [reviewer] = &draft.agents[..] else { panic!("{:?}", draft.agents) };
    assert_eq!((reviewer.name.as_str(), reviewer.definition.mode), ("Reviewer", Mode::Ask));
    assert!(reviewer.definition.project == ProjectAccess::Read && reviewer.definition.servers.is_empty());

    let drawn = &draft.definition;
    assert!(drawn.faults().is_empty() && drawn.gaps().is_empty());
    assert_eq!(step(drawn, "Build").agent(), Some(DEVELOPER));
    assert_eq!(step(drawn, "Check").agent(), Some(reviewer.id));
    assert!(matches!(step(drawn, "Release").kind, StepKind::Workflow { workflow: Some(OTHER), .. }));
    let ways: Vec<_> = drawn
        .lines_from(&step(drawn, "Check").id)
        .map(|line| (line.name.as_str(), line.to.as_str()))
        .collect();
    assert_eq!(ways, [("Yes", step(drawn, "Release").id.as_str()), ("No", step(drawn, "Build").id.as_str())]);

    let request = &model.requests()[0];
    assert!(request.tools.is_empty());
    let told = said(&model, 0);
    assert!(told.contains("You write code.") && told.ends_with("What I want:\nBuild it"), "{told}");
    assert!(!told.contains("secret-program"));
}

#[tokio::test]
async fn what_the_user_keeps_stays_the_same_step() {
    let now = json!({
        "format": 1, "max_rounds": 7, "start": { "x": 5.0, "y": 6.0 },
        "steps": [
            { "id": "a", "name": "Build", "x": 100.0, "y": 50.0, "kind": "agent", "agent": DEVELOPER, "task": "Go", "retry": true },
            { "id": "b", "name": "Enough", "x": 300.0, "y": 50.0, "kind": "decision", "by": "rules" },
            { "id": "c", "name": "End", "x": 500.0, "y": 50.0, "kind": "approval", "task": "" },
        ],
        "lines": [
            { "id": "l1", "from": "start", "to": "a" }, { "id": "l2", "from": "a", "to": "b" },
            { "id": "l3", "from": "b", "to": "c", "rule": { "test": "contains", "text": "done", "step": "a" } },
            { "id": "l4", "from": "b", "to": "a" },
        ],
    });
    let all: InProject = serde_json::from_value(project(now.clone())).unwrap();
    let known = Known::new(&all, ROOT).unwrap();
    // The model answers with what it was told.
    let described = known.described()["the workflow as it is now"].clone();
    assert_eq!(described["steps"][1]["next"][0]["when"], json!({ "contains": "done", "of": "Build" }));
    let (drawn, problems) = known.drawn(serde_json::from_value(described).unwrap());
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(drawn.unwrap().2, serde_json::from_value::<Workflow>(now).unwrap());
}

#[tokio::test]
async fn the_model_hears_what_is_wrong_and_corrects_it() {
    let wrong = r#"{"steps": [{"name": "Check", "kind": "decision", "agent": "Nobody", "task": "{{Plan}}", "next": ["Gone"]}]}"#;
    let right = r#"{"steps": [{"name": "Build", "agent": "Developer", "task": "{{input}}"}]}"#;
    let (draft, model) = ask(json!({ "format": 1 }), ["Sorry", wrong, right]).await;
    assert_eq!(draft.unwrap().definition.steps.len(), 1);
    assert!(said(&model, 1).contains("no JSON object"));
    let told = said(&model, 2);
    for part in ["no agent `Nobody`", "the step `Gone`", "at least two ways", "(`Plan`)", "step `Check`: "] {
        assert!(told.contains(part), "{part}: {told}");
    }
}

#[tokio::test]
async fn gaps_are_left_to_the_user_but_not_what_cannot_be_saved() {
    let gaps = r#"{"steps": [{"name": "Build", "agent": "Nobody", "task": ""}]}"#;
    let (draft, model) = ask(json!({ "format": 1 }), [gaps; 3]).await;
    assert!(!draft.unwrap().definition.gaps().is_empty());
    assert_eq!(model.requests().len(), 3);

    let twice = r#"{"steps": [{"name": "A", "agent": "Developer", "task": "x"}, {"name": "a", "agent": "Developer", "task": "x"}]}"#;
    let (draft, _) = ask(json!({ "format": 1 }), [twice; 3]).await;
    assert!(draft.unwrap_err().to_string().contains("same name"));
    let broken = r#"{"steps": [{"name": "A", ]}"#;
    let (draft, _) = ask(json!({ "format": 1 }), [broken; 3]).await;
    assert!(draft.unwrap_err().to_string().contains("JSON is broken"));
}
