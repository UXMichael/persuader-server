//! Lets a model propose a workflow, or a change of one, from what the user wishes in words.
//!
//! The model only answers with text: it gets no tool, because the workflows it reads come from others. Nothing is saved
//! here, and a proposal never names an MCP server. Whoever asked looks at it, with the new agents and what they may do.

use crate::source::InProject;
use anyhow::{Context, Result, anyhow, bail, ensure};
use persuader_adk::{Chat, Options};
use persuader_workflows::{
    Agent, Code, Decider, FORMAT, Line, MAX_NAME, MAX_TEXT, Mode, Outcome, ProjectAccess, Rule, START, Step,
    StepKind, Workflow,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

const INSTRUCTIONS: &str = include_str!("draft.txt");
/// How often the model may correct itself.
const TRIES: usize = 3;
/// What the model reads of the role of an agent that exists.
const MAX_ROLE: usize = 500;
/// What the server takes.
const MAX_DESCRIPTION: usize = 500;

/// What the user wants.
pub struct Wish<'a> {
    /// The `agents` and `workflows` of the project, as the server gives them, with the drawing as it is now.
    pub all: Value,
    pub workflow: Uuid,
    pub text: &'a str,
    /// From the model library; without it that of the config.
    pub model: Option<&'a str>,
    /// What the use of the model is listed under, such as the name of the project.
    pub about: &'a str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NewAgent {
    /// Stands in the definition until the agent exists.
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub definition: Agent,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Draft {
    /// What the model says about it. Plain text.
    pub note: String,
    /// Those that the project does not have yet.
    pub agents: Vec<NewAgent>,
    /// Can be saved, but may have gaps. New steps have no place yet.
    pub definition: Workflow,
    pub model: String,
    pub tokens: u64,
    pub cost: Option<f64>,
}

/// To stop it, drop the future.
pub async fn draft(options: &Options, wish: Wish<'_>) -> Result<Draft> {
    let text = wish.text.trim();
    ensure!(
        !text.is_empty() && text.chars().count() <= MAX_TEXT,
        "the wish needs 1 to {MAX_TEXT} characters"
    );
    let all: InProject =
        serde_json::from_value(wish.all).context("the server sent something this version does not know")?;
    let known = Known::new(&all, wish.workflow)?;
    let mut chat = Chat::open(options, wish.about, wish.model, INSTRUCTIONS)?;
    let mut message = format!(
        "What there is in the project:\n```json\n{}\n```\n\nWhat I want:\n{text}",
        serde_json::to_string_pretty(&known.described())?
    );
    for left in (0..TRIES).rev() {
        let answer = chat.ask(&message).await?;
        let (usable, problems) = match read(&answer) {
            Ok(proposal) => known.drawn(proposal),
            Err(error) => (None, vec![format!("{error:#}")]),
        };
        if let Some((note, agents, definition)) = usable
            && (problems.is_empty() || left == 0)
        {
            let used = chat.used();
            return Ok(Draft {
                note,
                agents,
                definition,
                model: chat.model().to_owned(),
                tokens: used.prompt_tokens + used.completion_tokens,
                cost: used.cost.filter(|_| used.unpriced == 0),
            });
        }
        let problems = problems.join("\n- ");
        ensure!(left > 0, "the model proposed no workflow that can be used:\n- {problems}");
        message =
            format!("This does not work yet:\n- {problems}\n\nAnswer with the whole corrected JSON object.");
    }
    bail!("the model was not asked")
}

/// As the model writes it. Small models leave things out, so what is missing counts as empty.
#[derive(Debug, Deserialize)]
struct Proposal {
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    agents: Option<Vec<AgentText>>,
    #[serde(default)]
    start: Option<Names>,
    steps: Vec<StepText>,
    #[serde(default)]
    rounds: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct AgentText {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    files: Option<String>,
    #[serde(default)]
    project: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StepText {
    name: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    workflow: Option<String>,
    #[serde(default)]
    task: Option<String>,
    #[serde(default)]
    next: Option<Vec<Way>>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Names {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Way {
    To(String),
    When {
        to: String,
        #[serde(default)]
        when: Option<When>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum When {
    Name(String),
    Rule {
        #[serde(default)]
        contains: Option<String>,
        #[serde(default)]
        lacks: Option<String>,
        #[serde(default)]
        round: Option<u32>,
        #[serde(default)]
        of: Option<String>,
    },
}

/// Finds the JSON in an answer: models think aloud before it, and put fences around it.
fn read(answer: &str) -> Result<Proposal> {
    let answer = answer.rsplit_once("</think>").map_or(answer, |(_, rest)| rest);
    let mut rest = answer;
    let mut problem = anyhow!("the answer has no JSON object");
    while let Some(start) = rest.find('{') {
        let mut values = serde_json::Deserializer::from_str(&rest[start..]).into_iter::<Value>();
        match values.next() {
            Some(Ok(value)) if value.get("steps").is_some() => {
                return serde_json::from_value(value).context("the JSON object has another form");
            }
            Some(Ok(_)) => {
                problem = anyhow!("the JSON object has no `steps`");
                rest = &rest[start + values.byte_offset()..];
            }
            // Something in braces in the text before, or the object itself is broken.
            Some(Err(error)) => {
                if rest[start..].contains("\"steps\"") {
                    problem = anyhow!("the JSON is broken: {error}");
                }
                rest = &rest[start + 1..];
                // What is inside of a broken object is no workflow.
                match rest.find("\n{") {
                    Some(next) => rest = &rest[next..],
                    None => break,
                }
            }
            None => break,
        }
    }
    Err(problem)
}

fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// What the project has.
struct Known<'a> {
    all: &'a InProject,
    id: Uuid,
    /// The drawing that changes.
    now: &'a Workflow,
}

type Drawn = (String, Vec<NewAgent>, Workflow);

impl<'a> Known<'a> {
    fn new(all: &'a InProject, id: Uuid) -> Result<Self> {
        let now = all.workflows.iter().find(|entry| entry.id == id);
        Ok(Self { all, id, now: &now.context("the workflow does not exist any more")?.definition })
    }

    fn agent_name(&self, id: Option<Uuid>) -> Option<&str> {
        self.all.agents.iter().find(|entry| Some(entry.id) == id).map(|entry| entry.name.as_str())
    }

    fn step_name(&self, id: &str) -> Option<&str> {
        self.now.step(id).map(|step| step.name.as_str())
    }

    /// In the same form as the answer.
    fn described(&self) -> Value {
        let agents: Vec<Value> = self
            .all
            .agents
            .iter()
            .map(|entry| {
                let Agent { role, mode, project, .. } = &entry.definition;
                json!({
                    "name": entry.name,
                    "description": entry.description,
                    "role": role.chars().take(MAX_ROLE).collect::<String>(),
                    "files": if *mode == Mode::Code { "write" } else { "read" },
                    "project": project,
                })
            })
            .collect();
        let others = self.all.workflows.iter().filter(|entry| entry.id != self.id);
        let others: Vec<&str> = others.map(|entry| entry.name.as_str()).collect();
        let steps: Vec<Value> = self.now.steps.iter().map(|step| self.step_described(step)).collect();
        json!({
            "existing agents": agents,
            "other workflows": others,
            "the workflow as it is now": {
                "start": self.now.lines_from(START).filter_map(|line| self.step_name(&line.to)).collect::<Vec<_>>(),
                "steps": steps,
                "rounds": self.now.max_rounds,
            },
        })
    }

    fn step_described(&self, step: &Step) -> Value {
        let ways = self.now.lines_from(&step.id).map(|line| {
            let mut way = json!({ "to": self.step_name(&line.to) });
            let when = match &line.rule {
                Some(Rule::Contains { text, step }) => {
                    json!({ "contains": text, "of": step.as_deref().and_then(|step| self.step_name(step)) })
                }
                Some(Rule::Lacks { text, step }) => {
                    json!({ "lacks": text, "of": step.as_deref().and_then(|step| self.step_name(step)) })
                }
                Some(Rule::Round { at_least }) => json!({ "round": at_least }),
                None if line.outcome == Some(Outcome::Returned) => json!("returned"),
                None if !line.name.is_empty() => json!(line.name),
                None => Value::Null,
            };
            if !when.is_null() {
                way["when"] = when;
            }
            way
        });
        let mut described =
            json!({ "name": step.name, "task": step.text(), "next": ways.collect::<Vec<_>>() });
        let (kind, about) = match &step.kind {
            StepKind::Agent { agent, .. } => ("agent", self.agent_name(*agent).map(|name| ("agent", name))),
            StepKind::Decision { by: Decider::Agent, agent, .. } => {
                ("decision", self.agent_name(*agent).map(|name| ("agent", name)))
            }
            StepKind::Decision { by: Decider::Rules, .. } => ("rules", None),
            StepKind::Approval { .. } => ("approval", None),
            StepKind::Workflow { workflow, .. } => {
                let used = self.all.workflows.iter().find(|entry| Some(entry.id) == *workflow);
                ("workflow", used.map(|entry| ("workflow", entry.name.as_str())))
            }
        };
        described["kind"] = json!(kind);
        if let Some((what, name)) = about {
            described[what] = json!(name);
        }
        described
    }

    /// The proposal as a workflow, if it can be saved, and what is still wrong, in words for the model. Steps that
    /// keep their name stay the same ones, with their place and what the model does not know about.
    fn drawn(&self, proposal: Proposal) -> (Option<Drawn>, Vec<String>) {
        let mut problems = Vec::new();
        let mut agents = self.new_agents(proposal.agents.unwrap_or_default(), &mut problems);
        let agent_ids: HashMap<String, Uuid> = agents
            .iter()
            .map(|agent| (key(&agent.name), agent.id))
            // Nobody else's agents are replaced: who exists wins.
            .chain(self.all.agents.iter().map(|entry| (key(&entry.name), entry.id)))
            .collect();
        let before: HashMap<String, &Step> =
            self.now.steps.iter().map(|step| (key(&step.name), step)).collect();
        let ids: HashMap<String, String> = proposal
            .steps
            .iter()
            .map(|step| {
                let key = key(&step.name);
                let id = before
                    .get(&key)
                    .map_or_else(|| Uuid::new_v4().simple().to_string(), |step| step.id.clone());
                (key, id)
            })
            .collect();

        let mut drawn = Workflow {
            format: FORMAT,
            start: self.now.start,
            steps: vec![],
            lines: vec![],
            max_rounds: proposal.rounds.unwrap_or(self.now.max_rounds),
        };
        let first = proposal.steps.first().map(|step| step.name.clone());
        let start = match proposal.start {
            Some(Names::One(name)) => vec![name],
            Some(Names::Many(names)) if !names.is_empty() => names,
            _ => first.into_iter().collect(),
        };
        for name in start {
            match ids.get(&key(&name)) {
                Some(to) => drawn.lines.push(self.line(START, to)),
                None => problems.push(format!("`start` names the step `{name}`, which does not exist")),
            }
        }
        for step in proposal.steps {
            let id = ids[&key(&step.name)].clone();
            let old = before.get(&key(&step.name)).copied();
            let agent = |problems: &mut Vec<String>| {
                let name = step.agent.as_deref().filter(|name| !name.trim().is_empty())?;
                let found = agent_ids.get(&key(name)).copied();
                if found.is_none() {
                    problems.push(format!("step `{}`: there is no agent `{name}`", step.name));
                }
                found
            };
            let task = step.task.unwrap_or_default();
            let kind = match step.kind.as_deref().map(key).as_deref() {
                None | Some("agent" | "") => StepKind::Agent {
                    agent: agent(&mut problems),
                    task,
                    retry: matches!(old, Some(Step { kind: StepKind::Agent { retry: true, .. }, .. })),
                },
                Some("decision") => {
                    StepKind::Decision { by: Decider::Agent, agent: agent(&mut problems), task }
                }
                Some("rules") => StepKind::Decision { by: Decider::Rules, agent: None, task },
                Some("approval") => StepKind::Approval { task },
                Some("workflow") => {
                    let name = key(step.workflow.as_deref().unwrap_or_default());
                    let mut others = self.all.workflows.iter().filter(|entry| entry.id != self.id);
                    let workflow = others.find(|entry| key(&entry.name) == name).map(|entry| entry.id);
                    StepKind::Workflow { workflow, task }
                }
                Some(kind) => {
                    problems.push(format!("step `{}`: there is no kind `{kind}`", step.name));
                    StepKind::Agent { agent: agent(&mut problems), task, retry: false }
                }
            };
            for way in step.next.unwrap_or_default() {
                let (to, when) = match way {
                    Way::To(to) => (to, None),
                    Way::When { to, when } => (to, when),
                };
                let Some(target) = ids.get(&key(&to)) else {
                    problems.push(format!(
                        "step `{}`: `next` names the step `{to}`, which does not exist",
                        step.name
                    ));
                    continue;
                };
                let mut line = self.line(&id, target);
                match (&kind, when) {
                    (StepKind::Approval { .. }, Some(When::Name(name))) => {
                        if key(&name) == "returned" {
                            line.outcome = Some(Outcome::Returned);
                        }
                    }
                    (StepKind::Decision { by: Decider::Agent, .. }, Some(When::Name(name))) => {
                        line.name = name.trim().to_owned();
                    }
                    (
                        StepKind::Decision { by: Decider::Rules, .. },
                        Some(When::Rule { contains, lacks, round, of }),
                    ) => {
                        // An unknown name stays, so that the check finds it.
                        let of = of.map(|name| ids.get(&key(&name)).cloned().unwrap_or(name));
                        line.rule = match (contains, lacks, round) {
                            (Some(text), ..) => Some(Rule::Contains { text, step: of }),
                            (_, Some(text), _) => Some(Rule::Lacks { text, step: of }),
                            (.., Some(at_least)) => Some(Rule::Round { at_least }),
                            _ => None,
                        };
                    }
                    (StepKind::Decision { .. }, Some(_)) => {
                        problems
                            .push(format!("step `{}`: `when` has the wrong form for its kind", step.name));
                    }
                    _ => {}
                }
                drawn.lines.push(line);
            }
            drawn.steps.push(Step {
                id,
                name: step.name.trim().to_owned(),
                x: old.map_or(0.0, |step| step.x),
                y: old.map_or(0.0, |step| step.y),
                kind,
            });
        }
        if drawn.steps.is_empty() {
            problems.push("there are no steps".into());
        }
        agents.retain(|agent| drawn.agents().contains(&agent.id));

        let faults = drawn.faults();
        let is_usable = faults.is_empty() && !drawn.steps.is_empty();
        let gaps = if is_usable { drawn.gaps() } else { vec![] };
        problems.extend(faults.into_iter().chain(gaps).map(|problem| {
            let about =
                if problem.about.is_empty() { String::new() } else { format!(" (`{}`)", problem.about) };
            format!("{}{}{about}", place(&drawn, &problem.at), wording(problem.code))
        }));
        let note = proposal.note.unwrap_or_default().trim().to_owned();
        (is_usable.then_some((note, agents, drawn)), problems)
    }

    /// The line between two steps, as it was if there is one.
    fn line(&self, from: &str, to: &str) -> Line {
        let old = self.now.lines.iter().find(|line| line.from == from && line.to == to);
        Line {
            id: old.map_or_else(|| Uuid::new_v4().simple().to_string(), |line| line.id.clone()),
            from: from.to_owned(),
            to: to.to_owned(),
            name: String::new(),
            rule: None,
            outcome: None,
        }
    }

    fn new_agents(&self, texts: Vec<AgentText>, problems: &mut Vec<String>) -> Vec<NewAgent> {
        let mut agents: Vec<NewAgent> = Vec::new();
        for AgentText { name, description, role, files, project } in texts {
            let name = name.trim().to_owned();
            let is_known = self.all.agents.iter().any(|entry| key(&entry.name) == key(&name));
            if is_known || agents.iter().any(|agent| key(&agent.name) == key(&name)) {
                continue;
            }
            if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(char::is_control) {
                problems.push(format!("an agent needs a name of 1 to {MAX_NAME} characters"));
                continue;
            }
            let definition = Agent {
                role: role.unwrap_or_default().trim().to_owned(),
                // Only what is asked for clearly gives more.
                mode: if files.as_deref().map(key).as_deref() == Some("write") {
                    Mode::Code
                } else {
                    Mode::Ask
                },
                project: match project.as_deref().map(key).as_deref() {
                    Some("read") => ProjectAccess::Read,
                    Some("write") => ProjectAccess::Write,
                    _ => ProjectAccess::None,
                },
                ..Agent::default()
            };
            if let Some(problem) = definition.faults().first() {
                problems.push(format!("agent `{name}`: {}", problem.code.message()));
                continue;
            }
            let description = description.unwrap_or_default();
            let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
            let description = description.chars().take(MAX_DESCRIPTION).collect();
            agents.push(NewAgent { id: Uuid::new_v4(), name, description, definition });
        }
        agents
    }
}

fn place(workflow: &Workflow, at: &str) -> String {
    let name = |id: &str| workflow.step(id).map_or(id, |step| step.name.as_str()).to_owned();
    if let Some(line) = workflow.lines.iter().find(|line| line.id == at) {
        return format!("the way from `{}` to `{}`: ", name(&line.from), name(&line.to));
    }
    if workflow.step(at).is_some() { format!("step `{}`: ", name(at)) } else { String::new() }
}

/// In words that fit to what the model writes.
fn wording(code: Code) -> &'static str {
    match code {
        Code::BadId | Code::SameName => "another step has the same name",
        Code::DoubleLine => "there can be only one way between the same two steps",
        Code::UnnamedWay => "`when` needs a name that no other way of the step has",
        Code::NoOtherwise => "exactly one way has to be without `when`",
        Code::UnknownStep => "a text names a step that does not exist",
        Code::NoApproved => "one way has to be without `\"when\": \"returned\"`",
        Code::BadRounds => "`rounds` is not allowed",
        other => other.message(),
    }
}

#[cfg(test)]
#[path = "draft_tests.rs"]
mod tests;
