//! Runs workflows of agents that a persuader-server keeps, for the workbench and other programs. `engine.rs` goes along the
//! lines, `steps.rs` lets agents work, `tools.rs` gives them the boards of the project, `places.rs` keeps those apart that
//! change files, `run.rs` holds a run and its file, `store.rs` all runs on this computer, `source.rs` talks to the server.
//!
//! What a program has of its own comes through [`Surroundings`]. Nothing here answers a question of an agent: that is up
//! to whoever hears the [`run::News`].

pub mod engine;
#[cfg(test)]
mod engine_tests;
mod pictures;
mod places;
pub mod run;
mod source;
mod steps;
mod store;
pub mod tools;
pub mod worktrees;

pub use source::plan_of;
pub use store::{Prepared, Runs, Start, WantedServer, Watcher};

use anyhow::Result;
use engine::Boxed;
use persuader_agent::ClientInfo;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::process::Command;
use url::Url;

/// The program that lets workflows run.
pub trait Surroundings: std::marker::Send + Sync + 'static {
    fn client_info(&self) -> ClientInfo;

    /// Starts an agent that works in `folder`, see [`persuader_agent::command`].
    fn agent(&self, folder: &Path) -> Command;

    /// The folders that belong to `workspace` besides its own, as they are now.
    fn other_folders(&self, workspace: &Path) -> Result<Vec<PathBuf>, String>;

    /// The value of an environment variable that a workflow names for an MCP server.
    fn variable(&self, name: &str) -> Option<String>;

    /// Sends requests to `server` with the rights of the user; fails if they are not signed in there.
    fn connect(&self, server: &Url) -> Boxed<Result<tools::Send>>;
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn text(error: anyhow::Error) -> String {
    format!("{error:#}")
}
