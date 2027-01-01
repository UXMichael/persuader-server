//! Works off runs that wait on a server. A runner of an administrator does so, and the workbench on the computer of a user
//! ([`computer`]): what each of them has of its own comes through [`Work`] and [`Place`].
//!
//! `requests.rs` speaks with the server, `job.rs` has one run from the claim until it is given back. All of a run is on the
//! server, so somebody else, or the same one later, can go on with it.

pub mod computer;
#[cfg(test)]
mod computer_tests;
mod job;
mod requests;

pub use requests::{Claimed, Failure, claim};

use crate::Surroundings;
use crate::engine::{Boxed, Plan};
use anyhow::Result;
use persuader_client::Server;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use url::Url;
use uuid::Uuid;

/// How often the server is asked for work.
const ASK: Duration = Duration::from_secs(5);
/// After it did not answer, or does not know who asks.
const PATIENCE: Duration = Duration::from_secs(30);

/// Who works off runs.
pub trait Work: std::marker::Send + Sync + 'static {
    fn url(&self) -> &Url;

    /// Asks for the next run.
    fn claim(&self) -> Boxed<Result<Option<Claimed>, Failure>>;

    /// Fails if the plan has something that may not run here, such as an MCP server that nobody has allowed.
    fn check(&self, plan: &Plan) -> Result<()>;

    /// Whether the usual model answers in place of this one.
    fn replaces(&self, model: &str) -> bool;

    /// US dollars at which a run stops.
    fn max_cost(&self) -> Option<f64>;

    /// Gets ready where the agents of a run work. `server` has the token of the run.
    fn prepare(self: Arc<Self>, claimed: &Claimed, server: Server) -> Boxed<Result<Arc<dyn Place>>>;

    /// Removes what [`Self::prepare`] has left behind when it was not finished.
    fn clear(&self, run: Uuid);
}

/// Where the agents of one run work.
pub trait Place: std::marker::Send + Sync + 'static {
    fn surroundings(&self) -> Arc<dyn Surroundings>;
    /// The folder that the user knows.
    fn workspace(&self) -> PathBuf;
    /// Where the steps work, in the workspace or in `worktree`.
    fn folder(&self) -> PathBuf;
    /// Of the run alone, so each step is committed there.
    fn worktree(&self) -> Option<PathBuf>;
    /// For the file of the run.
    fn runs(&self) -> PathBuf;
    /// For steps that work at the same time.
    fn worktrees(&self) -> PathBuf;
    /// Brings new commits to where the user looks for them.
    fn push(&self) -> Boxed<Result<()>>;
    /// The repository and the branch with the commits, once there are some.
    fn branch(&self) -> Option<(String, String)>;
    /// The run is given back; `over`: nobody will go on with it.
    fn leave(&self, over: bool);
}

/// Asks for runs until it shall stop, and then waits until all are given back.
pub async fn serve(work: Arc<dyn Work>, parallel: usize, mut stopping: watch::Receiver<bool>) {
    let free = Arc::new(Semaphore::new(parallel));
    let mut jobs = JoinSet::new();
    let mut was_fine = true;
    loop {
        while jobs.try_join_next().is_some() {}
        let next = async {
            let place = Arc::clone(&free).acquire_owned().await;
            (work.claim().await, place)
        };
        // A claim that is on its way when the runner stops has its run given back by the end of the lease.
        let (claimed, place) = tokio::select! {
            next = next => next,
            _ = stopping.wait_for(|stop| *stop) => break,
        };
        let wait = match claimed {
            Ok(Some(claimed)) => {
                was_fine = true;
                let (work, stopping) = (Arc::clone(&work), stopping.clone());
                jobs.spawn(async move {
                    let _place = place;
                    job::work(work, claimed, stopping).await;
                });
                continue;
            }
            Ok(None) => {
                if !std::mem::replace(&mut was_fine, true) {
                    tracing::info!("{} answers again", work.url());
                }
                ASK
            }
            Err(failure) => {
                if std::mem::take(&mut was_fine) {
                    tracing::warn!("no runs from {}: {failure}", work.url());
                }
                PATIENCE
            }
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            _ = stopping.wait_for(|stop| *stop) => break,
        }
    }
    while jobs.join_next().await.is_some() {}
}

/// One run from the claim to the end, for tests of whoever works off runs.
pub async fn work(work: Arc<dyn Work>, claimed: Claimed, stopping: watch::Receiver<bool>) {
    job::work(work, claimed, stopping).await;
}
