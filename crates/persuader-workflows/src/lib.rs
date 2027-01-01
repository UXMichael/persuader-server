//! Workflows of agents, as people draw them: steps and the lines between them.
//!
//! persuader-server keeps them and the tools run them, so both check them with this crate. The format belongs to
//! persuader and not to the framework that runs a workflow, which can therefore be replaced.
//!
//! There are two checks. [`Workflow::faults`] finds what no program can work with; such a workflow is not saved.
//! [`Workflow::gaps`] finds what is still missing before it can run; people may save it and go on later.

mod agent;
mod form;
mod run;

pub use agent::*;
pub use form::*;
pub use run::*;

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Counts up when older programs cannot read the format any more.
pub const FORMAT: u32 = 1;
/// The place where every workflow starts; lines may only leave it.
pub const START: &str = "start";
/// Stands in a text for what the user entered when starting the run.
pub const INPUT: &str = "input";

pub const MAX_STEPS: usize = 100;
pub const MAX_LINES: usize = 400;
pub const MAX_ROUNDS: u32 = 100;
pub const MAX_NAME: usize = 80;
pub const MAX_TEXT: usize = 20_000;
const MAX_ID: usize = 40;

/// Something that is wrong, for programs that word it in the language of their user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// The id of a step or line, or empty for the whole.
    pub at: String,
    pub code: Code,
    /// What the code is about, such as a name.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub about: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    // Faults
    /// Made by a newer program.
    NewerFormat,
    TooMany,
    BadId,
    BadName,
    /// Two steps with the same name, which texts could not tell apart.
    SameName,
    TooLong,
    BadRounds,
    BadPosition,
    /// A line from or to a step that does not exist.
    LooseLine,
    /// A second line between the same steps.
    DoubleLine,
    /// An MCP server without a program or address, or with a wrong name of a variable.
    BadServer,
    // Gaps
    /// Nothing follows the start.
    NoStart,
    /// No line leads to the step.
    Unreachable,
    NoAgent,
    NoTask,
    NoWorkflow,
    /// A text names a step that does not exist.
    UnknownStep,
    /// A decision needs at least two ways.
    FewWays,
    /// The ways of a decision by an agent need names, each its own.
    UnnamedWay,
    /// One way of a decision by rules has to be without a rule, for everything else.
    NoOtherwise,
    /// A rule that compares with nothing.
    EmptyRule,
    /// Something follows only when the step is sent back.
    NoApproved,
}

impl Code {
    fn at(self, at: &str) -> Problem {
        self.about(at, "")
    }

    fn about(self, at: &str, about: &str) -> Problem {
        Problem { at: at.into(), code: self, about: about.into() }
    }

    /// In English, for programs that do not know the code.
    pub fn message(self) -> &'static str {
        use Code::*;
        match self {
            NewerFormat => "The workflow was made by a newer version.",
            TooMany => "There are too many entries.",
            BadId => "An id is missing, too long or used twice.",
            BadName => "The name is missing, too long or has characters that are not allowed.",
            SameName => "Another step has the same name.",
            TooLong => "The text is too long.",
            BadRounds => "The number of rounds is not allowed.",
            BadPosition => "The position is not a number.",
            LooseLine => "The line has no step at one of its ends.",
            DoubleLine => "There is already a line between these steps.",
            BadServer => "The MCP server is not complete.",
            NoStart => "No step follows the start.",
            Unreachable => "No line leads to the step.",
            NoAgent => "No agent is chosen.",
            NoTask => "The task is missing.",
            NoWorkflow => "No workflow is chosen.",
            UnknownStep => "The text names a step that does not exist.",
            FewWays => "A decision needs at least two ways.",
            UnnamedWay => "Each way of the decision needs a name of its own.",
            NoOtherwise => "One way has to be without a rule, for everything else.",
            EmptyRule => "The rule compares with nothing.",
            NoApproved => "One way has to be for the approval.",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub format: u32,
    /// Where the start is drawn.
    #[serde(default)]
    pub start: Position,
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub lines: Vec<Line>,
    /// How often a step may run in one run, so that a loop always ends.
    #[serde(default = "default_rounds")]
    pub max_rounds: u32,
}

fn default_rounds() -> u32 {
    5
}

impl Default for Workflow {
    fn default() -> Self {
        Self {
            format: FORMAT,
            start: Position::default(),
            steps: vec![],
            lines: vec![],
            max_rounds: default_rounds(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    /// Never changes, unlike the name.
    pub id: String,
    /// Texts insert the result of the step with `{{name}}`.
    pub name: String,
    pub x: f64,
    pub y: f64,
    #[serde(flatten)]
    pub kind: StepKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepKind {
    Agent {
        agent: Option<Uuid>,
        #[serde(default)]
        task: String,
        /// Whether it runs once more by itself after it failed.
        #[serde(default)]
        retry: bool,
    },
    /// Goes on along exactly one of its lines.
    Decision {
        by: Decider,
        /// Who decides, if not the rules of the lines.
        #[serde(default)]
        agent: Option<Uuid>,
        #[serde(default)]
        task: String,
    },
    /// Waits for a person.
    Approval {
        #[serde(default)]
        task: String,
    },
    /// Another workflow as one step.
    Workflow {
        workflow: Option<Uuid>,
        /// What the other workflow starts with.
        #[serde(default)]
        task: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decider {
    Rules,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub id: String,
    /// The id of a step, or [`START`].
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// After a decision by rules. The first line whose rule fits is taken, and the one without a rule otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<Rule>,
    /// After an approval; without it for approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Approved,
    /// Sent back with a note.
    Returned,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "test", rename_all = "snake_case", deny_unknown_fields)]
pub enum Rule {
    /// What came in, or the result of the step with the id `step`, has this text. Upper and lower case are alike.
    Contains {
        text: String,
        #[serde(default)]
        step: Option<String>,
    },
    Lacks {
        text: String,
        #[serde(default)]
        step: Option<String>,
    },
    /// The decision is made for at least this many times.
    Round { at_least: u32 },
}

impl Rule {
    fn step(&self) -> Option<&str> {
        match self {
            Self::Contains { step, .. } | Self::Lacks { step, .. } => step.as_deref(),
            Self::Round { .. } => None,
        }
    }

    /// `result` gives the last result of a step, `incoming` is what the lines brought.
    pub fn fits<'a>(&self, incoming: &'a str, round: u32, result: impl Fn(&str) -> Option<&'a str>) -> bool {
        let has = |text: &str| {
            let value = match self.step() {
                Some(step) => result(step).unwrap_or_default(),
                None => incoming,
            };
            value.to_lowercase().contains(&text.trim().to_lowercase())
        };
        match self {
            Self::Contains { text, .. } => has(text),
            Self::Lacks { text, .. } => !has(text),
            Self::Round { at_least } => round >= *at_least,
        }
    }
}

impl Step {
    /// The task or question of the step.
    pub fn text(&self) -> &str {
        match &self.kind {
            StepKind::Agent { task, .. }
            | StepKind::Decision { task, .. }
            | StepKind::Approval { task }
            | StepKind::Workflow { task, .. } => task,
        }
    }

    pub fn agent(&self) -> Option<Uuid> {
        match self.kind {
            StepKind::Agent { agent, .. } | StepKind::Decision { by: Decider::Agent, agent, .. } => agent,
            _ => None,
        }
    }
}

fn long(text: &str) -> bool {
    text.chars().count() > MAX_TEXT
}

impl Workflow {
    pub fn step(&self, id: &str) -> Option<&Step> {
        self.steps.iter().find(|step| step.id == id)
    }

    pub fn lines_from<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Line> {
        self.lines.iter().filter(move |line| line.from == id)
    }

    pub fn lines_to<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Line> {
        self.lines.iter().filter(move |line| line.to == id)
    }

    /// The agents that its own steps need.
    pub fn agents(&self) -> HashSet<Uuid> {
        self.steps.iter().filter_map(Step::agent).collect()
    }

    /// The workflows that are steps of this one.
    pub fn workflows(&self) -> HashSet<Uuid> {
        let used = self.steps.iter().filter_map(|step| match step.kind {
            StepKind::Workflow { workflow, .. } => workflow,
            _ => None,
        });
        used.collect()
    }

    /// Why it cannot be saved.
    pub fn faults(&self) -> Vec<Problem> {
        if self.format > FORMAT {
            return vec![Code::NewerFormat.at("")];
        }
        let mut problems = Vec::new();
        if self.steps.len() > MAX_STEPS || self.lines.len() > MAX_LINES {
            return vec![Code::TooMany.at("")];
        }
        if !(1..=MAX_ROUNDS).contains(&self.max_rounds) {
            problems.push(Code::BadRounds.at(""));
        }
        let mut ids = HashSet::from([START]);
        let mut names = HashSet::from([INPUT.to_owned()]);
        for step in &self.steps {
            let id = step.id.as_str();
            if id.is_empty() || id.len() > MAX_ID || !ids.insert(id) {
                problems.push(Code::BadId.at(id));
            }
            let name = step.name.trim();
            if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(['{', '}', '\n']) {
                problems.push(Code::BadName.about(id, &step.name));
            } else if !names.insert(name.to_lowercase()) {
                problems.push(Code::SameName.about(id, name));
            }
            if long(step.text()) {
                problems.push(Code::TooLong.at(id));
            }
        }
        let places = self.steps.iter().map(|step| (step.id.as_str(), step.x, step.y));
        for (id, x, y) in places.chain([(START, self.start.x, self.start.y)]) {
            if !x.is_finite() || !y.is_finite() {
                problems.push(Code::BadPosition.at(id));
            }
        }
        let steps: HashSet<_> = self.steps.iter().map(|step| step.id.as_str()).collect();
        let mut line_ids = HashSet::new();
        let mut pairs = HashSet::new();
        for line in &self.lines {
            let id = line.id.as_str();
            if id.is_empty() || id.len() > MAX_ID || !line_ids.insert(id) {
                problems.push(Code::BadId.at(id));
            }
            if !(line.from == START || steps.contains(line.from.as_str()))
                || !steps.contains(line.to.as_str())
            {
                problems.push(Code::LooseLine.at(id));
            } else if !pairs.insert((&line.from, &line.to)) {
                problems.push(Code::DoubleLine.at(id));
            }
            let text = match &line.rule {
                Some(Rule::Contains { text, .. } | Rule::Lacks { text, .. }) => text,
                _ => "",
            };
            if line.name.chars().count() > MAX_NAME || long(text) {
                problems.push(Code::TooLong.at(id));
            }
        }
        problems
    }

    /// Why it cannot run yet. Only for a workflow without [`Self::faults`].
    pub fn gaps(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        if self.lines_from(START).next().is_none() {
            problems.push(Code::NoStart.at(START));
        }
        let reachable = self.reachable();
        let names: HashSet<_> = self.steps.iter().map(|step| step.name.trim().to_lowercase()).collect();
        for step in &self.steps {
            let id = step.id.as_str();
            if !reachable.contains(id) {
                problems.push(Code::Unreachable.at(id));
            }
            for name in placeholders(step.text()) {
                if name != INPUT && !names.contains(&name.to_lowercase()) {
                    problems.push(Code::UnknownStep.about(id, name));
                }
            }
            match &step.kind {
                StepKind::Agent { agent, task, .. } => {
                    if agent.is_none() {
                        problems.push(Code::NoAgent.at(id));
                    }
                    if task.trim().is_empty() {
                        problems.push(Code::NoTask.at(id));
                    }
                }
                StepKind::Decision { by, agent, .. } => {
                    if *by == Decider::Agent && agent.is_none() {
                        problems.push(Code::NoAgent.at(id));
                    }
                    self.check_ways(id, *by, &mut problems);
                }
                StepKind::Approval { .. } => {
                    let outcomes =
                        |wanted| self.lines_from(id).filter(move |line| line.outcome == Some(wanted)).count();
                    let approved = self.lines_from(id).count() - outcomes(Outcome::Returned);
                    // Without any line the run ends with the approval.
                    if approved == 0 && outcomes(Outcome::Returned) > 0 {
                        problems.push(Code::NoApproved.at(id));
                    }
                }
                StepKind::Workflow { workflow, .. } => {
                    if workflow.is_none() {
                        problems.push(Code::NoWorkflow.at(id));
                    }
                }
            }
        }
        problems
    }

    fn check_ways(&self, id: &str, by: Decider, problems: &mut Vec<Problem>) {
        let ways: Vec<_> = self.lines_from(id).collect();
        if ways.len() < 2 {
            problems.push(Code::FewWays.at(id));
        }
        match by {
            Decider::Agent => {
                let mut names = HashSet::new();
                for way in ways {
                    let name = way.name.trim().to_lowercase();
                    if name.is_empty() || !names.insert(name) {
                        problems.push(Code::UnnamedWay.at(&way.id));
                    }
                }
            }
            Decider::Rules => {
                if ways.iter().filter(|way| way.rule.is_none()).count() != 1 {
                    problems.push(Code::NoOtherwise.at(id));
                }
                for way in ways {
                    match &way.rule {
                        Some(Rule::Contains { text, .. } | Rule::Lacks { text, .. })
                            if text.trim().is_empty() =>
                        {
                            problems.push(Code::EmptyRule.at(&way.id));
                        }
                        Some(rule) if rule.step().is_some_and(|step| self.step(step).is_none()) => {
                            problems.push(Code::UnknownStep.at(&way.id));
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn reachable(&self) -> HashSet<&str> {
        let mut seen = HashSet::new();
        let mut open = vec![START];
        while let Some(id) = open.pop() {
            for line in self.lines.iter().filter(|line| line.from == id) {
                if seen.insert(line.to.as_str()) {
                    open.push(&line.to);
                }
            }
        }
        seen
    }
}

/// Whether the workflow `id` would run inside of itself. `uses` gives the workflows that are steps of one.
pub fn contains_itself(id: Uuid, uses: &HashMap<Uuid, HashSet<Uuid>>) -> bool {
    let mut seen = HashSet::new();
    let mut open = vec![id];
    while let Some(next) = open.pop() {
        for used in uses.get(&next).into_iter().flatten() {
            if *used == id {
                return true;
            }
            if seen.insert(*used) {
                open.push(*used);
            }
        }
    }
    false
}

/// The names between `{{` and `}}`.
pub fn placeholders(text: &str) -> Vec<&str> {
    pieces(text).into_iter().filter_map(|piece| piece.err()).collect()
}

/// Puts the results of steps into a text. `value` gets the name of a step, or [`INPUT`]. What it does not know
/// stays as it is. What is put in is not looked at again: a result cannot insert others.
pub fn fill(text: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let pieces = pieces(text).into_iter().map(|piece| match piece {
        Ok(text) => text.to_owned(),
        Err(name) => value(name).unwrap_or_else(|| format!("{{{{{name}}}}}")),
    });
    pieces.collect()
}

/// Text as `Ok`, names of placeholders as `Err`.
fn pieces(text: &str) -> Vec<Result<&str, &str>> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("{{") {
        let Some((name, after)) = after.split_once("}}") else { break };
        if name.trim().is_empty() || name.contains(['{', '\n']) {
            // No placeholder; the next one can start inside of it.
            let end = before.len() + 1;
            pieces.push(Ok(&rest[..end]));
            rest = &rest[end..];
            continue;
        }
        pieces.push(Ok(before));
        pieces.push(Err(name.trim()));
        rest = after;
    }
    pieces.push(Ok(rest));
    pieces
}

#[cfg(test)]
mod tests;
