//! A team works on a Kanban board of the computer, one work item per message: `/board next`. The boards and their rules are
//! those of `persuader-boards`; this is the part of `src/boards.rs` of persuader.
//!
//! The tools for it change only the board that the user has opened for the team, and need no approval. What the agents do
//! for an item asks as in a chat. Only the user moves an item to Done.

use crate::lock;
use crate::team::TeamConfig;
use anyhow::{Context, Result, bail};
use persuader_boards::{Author, Board, Boards, Draft, Item, Kind, Lane};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// The message that lets the team work on the next item.
pub const NEXT: &str = "/board next";
/// The latest comments of an item, for the team.
const MAX_COMMENTS: usize = 30;
/// Most of an answer that becomes a comment.
const MAX_ANSWER: usize = 4_000;
const UNFINISHED: &str = "The team ended its work without saying that the work item is finished. Check it, then move it to Review or back to Ready.";
const STOPPED: &str =
    "The team was stopped by an error. It goes on with this work item when you start it again.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Report {
    Done,
    Blocked,
}

struct Progress {
    item: u64,
    report: Option<Report>,
}

/// The board of a session.
pub struct Link {
    boards: Boards,
    id: String,
    progress: Mutex<Option<Progress>>,
}

/// An item that the team works on, until this is dropped.
pub struct Working {
    link: Arc<Link>,
    pub item: Item,
    _only_team: persuader_boards::WorkerLock,
}

impl Drop for Working {
    fn drop(&mut self) {
        *lock(&self.link.progress) = None;
    }
}

/// Opens a board and finds its team. `state`: where the boards are, if not at the usual place.
pub fn open(config: &Value, folder: &Path, state: Option<&Path>, id: &str) -> Result<(Link, TeamConfig)> {
    let boards = match state {
        Some(state) => Boards::in_state_dir(state, folder),
        None => Boards::of(folder)?,
    };
    let board = boards.read(id)?;
    let Some(team) = &board.team else { bail!("the board `{}` has no team", board.name) };
    let team = TeamConfig::find(config, team)
        .with_context(|| format!("the team of the board `{}` cannot work", board.name))?;
    Ok((Link { boards, id: id.to_owned(), progress: Mutex::default() }, team))
}

pub fn heading(item: &Item) -> String {
    format!("#{} {}: {}", item.id, item.kind.title(), item.title)
}

fn overview(board: &Board) -> String {
    let mut lines =
        vec![format!("Board: {} (team: {})", board.name, board.team.as_deref().unwrap_or("none"))];
    for lane in Lane::ALL {
        lines.push(format!("\n{}:", lane.title()));
        let before = lines.len();
        for item in board.lane(lane) {
            let part = item.parent.map(|parent| format!(" (part of #{parent})")).unwrap_or_default();
            let note = if item.blocked {
                " [needs the user]"
            } else if lane == Lane::InProgress && board.is_waiting(item.id) {
                " [waits for its parts]"
            } else {
                ""
            };
            lines.push(format!("- {}{part}{note}", heading(item)));
        }
        if lines.len() == before {
            lines.push("(empty)".to_owned());
        }
    }
    lines.join("\n")
}

/// Everything about an item.
fn describe(board: &Board, item: &Item) -> String {
    let list = |except: u64, of: u64| -> Vec<String> {
        let parts = board.parts(of).filter(|part| part.id != except);
        parts.map(|part| format!("- {} ({})", heading(part), part.lane.title())).collect()
    };
    let mut parts = vec![heading(item)];
    if !item.description.is_empty() {
        parts.push(item.description.clone());
    }
    if let Some(parent) = item.parent.and_then(|id| board.item(id).ok()) {
        parts.push(format!("It is a part of {}\n{}", heading(parent), parent.description));
        let others = list(item.id, parent.id);
        if !others.is_empty() {
            parts.push(format!("The other parts:\n{}", others.join("\n")));
        }
    }
    let own = list(item.id, item.id);
    if !own.is_empty() {
        parts.push(format!("Its parts:\n{}", own.join("\n")));
    }
    if !item.comments.is_empty() {
        let skipped = item.comments.len().saturating_sub(MAX_COMMENTS);
        let comments: Vec<String> = item.comments[skipped..]
            .iter()
            .map(|comment| format!("[{}] {}", comment.author.name(), comment.text))
            .collect();
        parts.push(format!("Comments, oldest first:\n{}", comments.join("\n\n")));
    }
    parts.join("\n\n")
}

/// A tool for the board: name, description, properties and the required ones.
pub type Definition = (&'static str, &'static str, Value, &'static [&'static str]);

impl Link {
    /// Takes the next item; `None` when there is nothing to do.
    pub fn claim(self: &Arc<Self>) -> Result<Option<Working>> {
        let only_team = self.boards.work(&self.id)?;
        let Some(item) = self.boards.claim(&self.id)? else { return Ok(None) };
        *lock(&self.progress) = Some(Progress { item: item.id, report: None });
        Ok(Some(Working { link: Arc::clone(self), item, _only_team: only_team }))
    }

    fn current(&self) -> Result<u64> {
        lock(&self.progress).as_ref().map(|it| it.item).context("no work item is in progress")
    }

    fn reported(&self) -> Option<Report> {
        lock(&self.progress).as_ref().and_then(|it| it.report)
    }

    pub fn is_working(&self) -> bool {
        lock(&self.progress).is_some()
    }

    /// The tools of an agent while the team works on an item. Only the lead plans and reports.
    pub fn tools(&self, is_lead: bool) -> Vec<Definition> {
        let mut tools: Vec<Definition> = vec![
            (
                "board_read",
                "Show the Kanban board you work on: all work items by lane, or one with its description and comments.",
                json!({ "item": { "type": "integer", "description": "Number of a work item; without it the whole board" } }),
                &[],
            ),
            (
                "board_comment",
                "Add a comment to the work item in progress, so that the user sees what was done, decided or found out.",
                json!({ "text": { "type": "string", "description": "The comment, in Markdown" } }),
                &["text"],
            ),
        ];
        if is_lead {
            tools.push((
                "board_create_item",
                "Split the work item in progress: add one of the work items it consists of. Your team gets them one after the other in the order you create them.",
                json!({
                    "type": { "type": "string", "enum": Kind::ALL.map(Kind::id) },
                    "title": { "type": "string", "description": "What is to be done, in a few words" },
                    "description": { "type": "string", "description": "All that is needed to do it without this conversation, and when it is finished" },
                }),
                &["type", "title", "description"],
            ));
            tools.push((
                "board_report",
                "Say that the work item in progress is finished, or that you cannot go on without the user. Call it last.",
                json!({
                    "status": { "type": "string", "enum": ["done", "blocked"] },
                    "comment": { "type": "string", "description": "done: what changed and how to check it. blocked: what you need from the user. In Markdown" },
                }),
                &["status", "comment"],
            ));
        }
        tools
    }

    /// Runs one of [`Self::tools`] for `agent`.
    pub fn call(&self, tool: &str, agent: &str, args: &Value) -> Result<String> {
        let text = |key: &str| args[key].as_str().with_context(|| format!("missing `{key}`"));
        let comment = |text: &str| {
            let item = self.current()?;
            let author = Author::Agent { name: agent.to_owned() };
            self.boards.update(&self.id, |board| board.comment(item, author, text))
        };
        match tool {
            "board_read" => {
                let board = self.boards.read(&self.id)?;
                match args["item"].as_u64() {
                    Some(item) => Ok(describe(&board, board.item(item)?)),
                    None => Ok(overview(&board)),
                }
            }
            "board_comment" => {
                comment(text("text")?)?;
                Ok("The comment is on the work item.".to_owned())
            }
            "board_create_item" => {
                let kind = serde_json::from_value::<Kind>(args["type"].clone()).with_context(|| {
                    format!("`type` must be one of {}", Kind::ALL.map(Kind::id).join(", "))
                })?;
                let description = args["description"].as_str().unwrap_or_default().to_owned();
                let draft = Draft { kind, title: text("title")?.to_owned(), description };
                let item = self.current()?;
                let id = self.boards.update(&self.id, |board| board.plan(item, draft, agent))?;
                Ok(format!("Created #{id} in the lane Ready."))
            }
            "board_report" => {
                let (report, result) = match text("status")? {
                    "done" => (Report::Done, "The work item goes to the review when your answer ends."),
                    "blocked" => (Report::Blocked, "The user is asked. End your answer now."),
                    _ => bail!("`status` must be done or blocked"),
                };
                comment(text("comment")?)?;
                if let Some(progress) = lock(&self.progress).as_mut() {
                    progress.report = Some(report);
                }
                Ok(result.to_owned())
            }
            _ => bail!("unknown tool `{tool}`"),
        }
    }
}

impl Working {
    /// What the lead is asked to do.
    pub fn request(&self) -> Result<String> {
        let board = self.link.boards.read(&self.link.id)?;
        Ok(include_str!("prompts/board_item.txt")
            .trim_end()
            .replace("{board}", &board.name)
            // Last: the text of the user is no template.
            .replace("{item}", &describe(&board, &self.item)))
    }

    /// The lead has ended its answer without a word about the item. Then it is asked once more.
    pub fn unfinished(&self) -> Option<String> {
        let waits = self.link.boards.read(&self.link.id).is_ok_and(|board| board.is_waiting(self.item.id));
        (self.link.reported().is_none() && !waits).then(|| {
            include_str!("prompts/board_unfinished.txt").trim_end().replace("{id}", &self.item.id.to_string())
        })
    }

    /// Stops the board, or the team would fail with each item.
    pub fn failed(&self, problem: &str) -> Result<()> {
        self.link.boards.update(&self.link.id, |board| {
            if board.item(self.item.id).is_ok() {
                // Too long to be a comment, it is still in the chat.
                let _ = board.comment(self.item.id, Author::System, &format!("{STOPPED}\n\n{problem}"));
            }
            board.stop(problem);
            Ok(())
        })
    }

    /// Moves the item on after the answer of the lead, and says where it is now.
    pub fn finish(&self, lead: &str, answer: &str) -> Result<Option<String>> {
        let (id, report) = (self.item.id, self.link.reported());
        self.link.boards.update(&self.link.id, |board| {
            // The user may have deleted it.
            if board.item(id).is_err() {
                return Ok(None);
            }
            match report {
                Some(Report::Done) => _ = board.finish(id)?,
                Some(Report::Blocked) => board.block(id)?,
                None if board.is_waiting(id) => {}
                None => {
                    let answer: String = answer.chars().take(MAX_ANSWER).collect();
                    if !answer.trim().is_empty() {
                        board.comment(id, Author::Agent { name: lead.to_owned() }, &answer)?;
                    }
                    board.comment(id, Author::System, UNFINISHED)?;
                    board.block(id)?;
                }
            }
            let item = board.item(id)?;
            let state = if item.blocked { ", needs you" } else { "" };
            Ok(Some(format!("#{id}: {}{state}", item.lane.title())))
        })
    }
}
