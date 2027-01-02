//! What the models have used: the log that all agents on this computer write, summed up.

use anyhow::Result;
pub use persuader_models::usage::{Overview, Period};
use std::path::Path;

/// `state` is the folder in which persuader keeps its files. `project` leaves out the others. It reads files, so call it
/// where that may wait.
pub fn overview(state: &Path, period: Period, project: Option<&str>) -> Result<Overview> {
    persuader_models::usage::overview(&state.join("usage"), period, project, &chrono::Local::now())
}
