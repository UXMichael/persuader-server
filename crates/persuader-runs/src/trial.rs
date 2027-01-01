//! Tries a workflow out without any agent: the user gives the answers and sees which way it takes and what each agent
//! would be told. No model, no tool and no server is asked, and nothing is kept.
//!
//! It walks with the same engine as a real run. An agent without an answer says a stand-in, so that the work goes on;
//! what decides about the way, a decision of an agent or an approval, waits for the user.

use crate::engine::{Answer, Boxed, Host, Job, Plan, walk, ways_of};
use crate::lock;
use anyhow::{Context, Result};
use persuader_workflows::{Record, RecordState, RunState, StepKind};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Workflows inside of others with loops can ask for very many.
const MAX_ANSWERS: usize = 500;
const PATIENCE: Duration = Duration::from_secs(10);

/// What the user says in place of an agent or as themselves.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Given {
    /// As in [`Record::step`].
    pub step: String,
    pub round: u32,
    #[serde(flatten)]
    pub reply: Reply,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reply {
    /// An agent has done its task.
    Answer { text: String },
    /// An agent has decided for the line with this id.
    Way { line: String },
    Approval {
        approved: bool,
        #[serde(default)]
        note: String,
    },
}

/// What an agent would be told.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Told {
    pub step: String,
    pub round: u32,
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trial {
    /// Waiting while the user has to decide about the way.
    pub state: RunState,
    pub records: Vec<Record>,
    pub told: Vec<Told>,
}

/// Goes as far as the replies reach. It always begins anew, so a changed reply changes all that follows from it, and
/// replies to what no longer happens do not count.
pub async fn try_out(plan: Plan, input: String, given: Vec<Given>) -> Result<Trial> {
    plan.check()?;
    let plan = Arc::new(plan);
    let host = Arc::new(Stage { plan: Arc::clone(&plan), given, seen: Mutex::default() });
    let walks = async {
        loop {
            let state = walk(Arc::clone(&host) as Arc<dyn Host>, Arc::clone(&plan), input.clone()).await?;
            if !host.go_on() {
                return anyhow::Ok(state);
            }
        }
    };
    let state = tokio::time::timeout(PATIENCE, walks)
        .await
        .context("the workflow is too large to be tried out")??;
    let mut seen = lock(&host.seen);
    Ok(Trial { state, records: std::mem::take(&mut seen.records), told: std::mem::take(&mut seen.told) })
}

struct Stage {
    plan: Arc<Plan>,
    given: Vec<Given>,
    seen: Mutex<Seen>,
}

#[derive(Default)]
struct Seen {
    records: Vec<Record>,
    told: Vec<Told>,
    /// Decisions that the user has not made yet.
    open: Vec<(String, u32)>,
}

impl Stage {
    fn reply(&self, step: &str, round: u32) -> Option<&Reply> {
        let fits = |given: &&Given| given.step == step && given.round == round;
        self.given.iter().find(fits).map(|given| &given.reply)
    }

    /// The name of the way that the user has chosen, if there still is one.
    fn way(&self, step: &str, round: u32) -> Option<String> {
        let Some(Reply::Way { line }) = self.reply(step, round) else {
            return None;
        };
        let (workflow, at) = self.plan.at(step)?;
        workflow.lines_from(&at.id).find(|way| way.id == *line).map(|way| way.name.clone())
    }

    /// Settles what the last walk has left open. Whether another walk gets further or words its end better.
    fn go_on(&self) -> bool {
        let mut seen = lock(&self.seen);
        let open = std::mem::take(&mut seen.open);
        let mut has_changed = !open.is_empty();
        for record in &mut seen.records {
            if open.iter().any(|(step, round)| *step == record.step && *round == record.round) {
                record.state = RecordState::Waiting;
                record.message.clear();
                record.finished_at = None;
            } else if record.state == RecordState::Waiting
                && let Some(Reply::Approval { approved, note }) = self.reply(&record.step, record.round)
                && let Some((workflow, step)) = self.plan.at(&record.step)
                && matches!(step.kind, StepKind::Approval { .. })
            {
                record.state = RecordState::Done;
                record.ways = Some(ways_of(workflow, &step.id, *approved));
                record.result = note.trim().to_owned();
                record.finished_at = Some(record.started_at);
                has_changed = true;
            }
        }
        has_changed
    }
}

impl Host for Stage {
    fn record(&self, step: &str, round: u32) -> Option<Record> {
        let seen = lock(&self.seen);
        seen.records.iter().find(|record| record.step == step && record.round == round).cloned()
    }

    fn keep(&self, record: Record) {
        let mut seen = lock(&self.seen);
        match seen.records.iter_mut().find(|old| old.step == record.step && old.round == record.round) {
            Some(old) => *old = record,
            None => seen.records.push(record),
        }
    }

    fn work(&self, job: Job) -> Boxed<Result<Answer, String>> {
        let Job { step, round, name, decides, prompt, .. } = job;
        let text = match (decides, self.reply(&step, round)) {
            (true, _) => self.way(&step, round).map(|way| format!("DECISION: {way}")),
            (false, Some(Reply::Answer { text })) => Some(text.clone()),
            (false, _) => Some(format!("[{name} {round}]")),
        };
        let mut seen = lock(&self.seen);
        let result = if seen.told.len() >= MAX_ANSWERS {
            Err(format!("a trial ends after {MAX_ANSWERS} answers"))
        } else {
            // A decision is asked for twice.
            if !seen.told.iter().any(|told| told.step == step && told.round == round) {
                seen.told.push(Told { step: step.clone(), round, prompt });
            }
            text.map(|text| Answer { text, ..Answer::default() }).ok_or_else(|| {
                seen.open.push((step, round));
                String::new()
            })
        };
        Box::pin(async move {
            tokio::task::yield_now().await;
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::plan_of;
    use serde_json::{Value, json};
    use uuid::Uuid;

    const MAIN: Uuid = Uuid::from_u128(10);
    const INNER: Uuid = Uuid::from_u128(11);
    const AGENT: Uuid = Uuid::from_u128(1);

    fn step(id: &str, more: Value) -> Value {
        let mut step = json!({ "id": id, "name": id.to_uppercase(), "x": 0, "y": 0, "task": "Work." });
        step.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        step
    }

    fn agent(id: &str) -> Value {
        step(id, json!({ "kind": "agent", "agent": AGENT }))
    }

    /// As the window sends it: what the server has, with the drawing in place of the saved workflow.
    fn plan(workflows: &[(Uuid, Value, Value)]) -> Plan {
        let workflow = |(id, steps, lines): &(Uuid, Value, Value)| {
            let definition = json!({ "format": 1, "steps": steps, "lines": lines });
            json!({ "id": id, "name": "Test", "definition": definition, "version": 1 })
        };
        let workflows: Vec<Value> = workflows.iter().map(workflow).collect();
        let agents =
            json!([{ "id": AGENT, "name": "Worker", "definition": { "role": "Careful." }, "version": 1 }]);
        plan_of(json!({ "workflows": workflows, "agents": agents }), MAIN).unwrap()
    }

    /// write -> judge (an agent decides) -> end, or back to write.
    fn judged() -> Plan {
        let judge = step("judge", json!({ "kind": "decision", "by": "agent", "agent": AGENT }));
        plan(&[(
            MAIN,
            json!([agent("write"), judge, agent("end")]),
            json!([
                { "id": "1", "from": "start", "to": "write" },
                { "id": "2", "from": "write", "to": "judge" },
                { "id": "good", "from": "judge", "to": "end", "name": "Good" },
                { "id": "bad", "from": "judge", "to": "write", "name": "Bad" },
            ]),
        )])
    }

    fn given(step: &str, round: u32, reply: Value) -> Given {
        let mut given = json!({ "step": step, "round": round });
        given.as_object_mut().unwrap().extend(reply.as_object().unwrap().clone());
        serde_json::from_value(given).unwrap()
    }

    fn states(trial: &Trial) -> Vec<(String, RecordState)> {
        let state = |record: &Record| (format!("{}{}", record.step, record.round), record.state);
        trial.records.iter().map(state).collect()
    }

    #[tokio::test]
    async fn a_decision_waits_for_the_user() {
        let trial = try_out(judged(), "Build it".into(), vec![]).await.unwrap();
        assert_eq!(trial.state, RunState::Waiting);
        use RecordState::{Done, Waiting};
        assert_eq!(states(&trial), [("write1".into(), Done), ("judge1".into(), Waiting)]);
        assert_eq!(trial.records[0].result, "[WRITE 1]");
        assert_eq!(trial.records[1].message, "");
        // What they would be told, each once.
        let steps: Vec<&str> = trial.told.iter().map(|told| told.step.as_str()).collect();
        assert_eq!(steps, ["write", "judge"]);
        assert!(trial.told[0].prompt.starts_with("Careful."), "{}", trial.told[0].prompt);
        assert!(trial.told[0].prompt.contains("Build it"));
        assert!(trial.told[1].prompt.contains("[WRITE 1]"));
    }

    #[tokio::test]
    async fn replies_lead_the_way() {
        let replies = vec![
            given("write", 2, json!({ "kind": "answer", "text": "Better" })),
            given("judge", 1, json!({ "kind": "way", "line": "bad" })),
            given("judge", 2, json!({ "kind": "way", "line": "good" })),
            // Nothing that happens.
            given("end", 7, json!({ "kind": "answer", "text": "?" })),
        ];
        let trial = try_out(judged(), String::new(), replies).await.unwrap();
        assert_eq!(trial.state, RunState::Done);
        let steps: Vec<String> = states(&trial).into_iter().map(|(step, _)| step).collect();
        assert_eq!(steps, ["write1", "judge1", "write2", "judge2", "end1"]);
        assert_eq!(trial.records[1].ways, Some(vec!["bad".to_owned()]));
        assert_eq!(trial.records[2].result, "Better");
    }

    #[tokio::test]
    async fn a_way_that_is_gone_is_open_again() {
        let replies = vec![given("judge", 1, json!({ "kind": "way", "line": "erased" }))];
        let trial = try_out(judged(), String::new(), replies).await.unwrap();
        assert_eq!(trial.state, RunState::Waiting);
    }

    #[tokio::test]
    async fn approvals_and_decisions_inside_of_another_workflow() {
        let sub = step("sub", json!({ "kind": "workflow", "workflow": INNER }));
        let look = step("look", json!({ "kind": "approval", "task": "Is {{A}} fine?" }));
        let judge = step("judge", json!({ "kind": "decision", "by": "agent", "agent": AGENT }));
        let plan = plan(&[
            (
                MAIN,
                json!([sub, agent("z")]),
                json!([{ "id": "1", "from": "start", "to": "sub" }, { "id": "2", "from": "sub", "to": "z" }]),
            ),
            (
                INNER,
                json!([agent("a"), look, judge, agent("x"), agent("y")]),
                json!([
                    { "id": "1", "from": "start", "to": "a" },
                    { "id": "2", "from": "a", "to": "look" },
                    { "id": "3", "from": "look", "to": "judge" },
                    { "id": "4", "from": "judge", "to": "x", "name": "X" },
                    { "id": "5", "from": "judge", "to": "y", "name": "Y" },
                ]),
            ),
        ]);
        let mut replies = vec![];
        let trial = try_out(plan.clone(), String::new(), replies.clone()).await.unwrap();
        assert_eq!(trial.state, RunState::Waiting);
        let look = trial.records.iter().find(|record| record.step == "sub:1/look").unwrap();
        assert_eq!((look.state, look.message.as_str()), (RecordState::Waiting, "Is [A 1] fine?"));

        let approval = json!({ "kind": "approval", "approved": true, "note": "Go" });
        replies.push(given("sub:1/look", 1, approval));
        let trial = try_out(plan.clone(), String::new(), replies.clone()).await.unwrap();
        // The step around it has not failed, it is still at work.
        assert_eq!(trial.state, RunState::Waiting);
        assert_eq!(trial.records[0].state, RecordState::Running);
        assert!(trial.told.last().unwrap().prompt.contains("Go"));

        replies.push(given("sub:1/judge", 1, json!({ "kind": "way", "line": "5" })));
        let trial = try_out(plan, String::new(), replies).await.unwrap();
        assert_eq!(trial.state, RunState::Done);
        assert_eq!(trial.records[0].result, "[Y 1]");
    }

    #[tokio::test]
    async fn a_trial_has_an_end() {
        // Each workflow goes round ten times through the one inside of it.
        let rules = |id: &str| step(id, json!({ "kind": "decision", "by": "rules" }));
        let round = json!({ "test": "round", "at_least": 1000 });
        let lines = json!([
            { "id": "1", "from": "start", "to": "a" },
            { "id": "2", "from": "a", "to": "again" },
            { "id": "3", "from": "again", "to": "a" },
            { "id": "4", "from": "again", "to": "end", "rule": round },
        ]);
        let inner = step("a", json!({ "kind": "workflow", "workflow": INNER }));
        let mut plan = plan(&[
            (MAIN, json!([inner, rules("again"), agent("end")]), lines),
            (
                INNER,
                json!((0..100).map(|at| agent(&format!("s{at}"))).collect::<Vec<_>>()),
                json!(
                    (0..100)
                        .map(|at| json!({ "id": at.to_string(), "from": "start", "to": format!("s{at}") }))
                        .collect::<Vec<_>>()
                ),
            ),
        ]);
        plan.workflows.get_mut(&MAIN).unwrap().definition.max_rounds = 10;
        let trial = try_out(plan, String::new(), vec![]).await.unwrap();
        assert_eq!((trial.state, trial.told.len()), (RunState::Failed, MAX_ANSWERS));
        assert!(trial.records.iter().any(|record| record.message.contains("500")));
    }

    #[tokio::test]
    async fn gaps_are_named() {
        let plan = plan(&[(MAIN, json!([agent("a")]), json!([]))]);
        let error = try_out(plan, String::new(), vec![]).await.unwrap_err().to_string();
        assert!(error.contains("No step follows the start"), "{error}");
    }
}
