//! What happened in a run. The tool that runs a workflow writes it, others read it on the server.

use crate::{Code, MAX_NAME, Problem};
use serde::{Deserialize, Serialize};

/// Characters of a result that are kept.
pub const MAX_RESULT: usize = 100_000;
const MAX_RECORDS: usize = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    /// Stopped by the user or because the tool was closed; can go on.
    Paused,
    /// A step waits for an approval.
    Waiting,
    /// A step failed; can go on with it.
    Failed,
    Done,
    /// Ended by the user for good.
    Cancelled,
}

impl RunState {
    pub fn is_over(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }
}

/// One time that a step ran.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// The id of the step. Steps of a workflow inside of another have the ids and rounds of those around them in
    /// front, as in `build:1/test`.
    pub step: String,
    /// Which time it was, from 1.
    pub round: u32,
    /// The name when it ran.
    pub name: String,
    pub state: RecordState,
    /// The answer of the agent, or what the step passed on.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result: String,
    /// The ids of the lines along which a decision or approval went on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ways: Option<Vec<String>>,
    /// What went wrong, or the question to a person.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// The model that answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// In US dollars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    /// Seconds since 1970.
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordState {
    Running,
    Waiting,
    Done,
    Failed,
}

/// Why records cannot be saved.
pub fn check_records(records: &[Record]) -> Vec<Problem> {
    if records.len() > MAX_RECORDS {
        return vec![Code::TooMany.at("records")];
    }
    let too_long = |record: &&Record| {
        record.result.chars().count() > MAX_RESULT
            || record.message.chars().count() > MAX_RESULT
            || record.name.chars().count() > MAX_NAME
            || record.step.len() > 1_000
    };
    records.iter().filter(too_long).map(|record| Code::TooLong.at(&record.step)).collect()
}

/// Shortens a text to [`MAX_RESULT`] in the middle: how it starts and how it ends says most.
pub fn shorten(text: String) -> String {
    let count = text.chars().count();
    if count <= MAX_RESULT {
        return text;
    }
    const GAP: &str = "\n\n[…]\n\n";
    let half = (MAX_RESULT - GAP.chars().count()) / 2;
    let start: String = text.chars().take(half).collect();
    let end: String = text.chars().skip(count - half).collect();
    start + GAP + &end
}
