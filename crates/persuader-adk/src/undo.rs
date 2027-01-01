//! Writes the edits of the agent and takes them back, as long as the session is open.

use crate::lock;
use anyhow::{Context, Result, anyhow, ensure};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAX_STEPS: usize = 100;

struct Step {
    id: u64,
    path: PathBuf,
    shown: String,
    /// `None`: the file was created.
    before: Option<String>,
    after: String,
}

#[derive(Default)]
pub struct UndoLog(Mutex<(u64, VecDeque<Step>)>);

fn content(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

impl UndoLog {
    /// Writes a file as the user has approved it: not if it has changed since.
    pub fn write(&self, path: &Path, shown: &str, before: Option<&str>, after: &str) -> Result<()> {
        let mut log = lock(&self.0);
        ensure!(
            content(path)?.as_deref() == before,
            "`{shown}` was changed meanwhile and is not written; read it again"
        );
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
        }
        fs::write(path, after).with_context(|| format!("could not write `{shown}`"))?;
        log.0 += 1;
        let id = log.0;
        if log.1.len() == MAX_STEPS {
            log.1.pop_front();
        }
        let (path, shown) = (path.to_path_buf(), shown.to_owned());
        log.1.push_back(Step { id, path, shown, before: before.map(str::to_owned), after: after.to_owned() });
        Ok(())
    }

    /// The change that would be taken back, as `_persuader/undo/next` tells it.
    pub fn next(&self) -> Value {
        lock(&self.0)
            .1
            .back()
            .map_or(Value::Null, |step| json!({ "id": step.id, "files": [step.shown], "commit": null }))
    }

    /// Takes back the change that the user saw. Returns its file.
    pub fn undo(&self, id: u64) -> Result<String> {
        let mut log = lock(&self.0);
        let step = log.1.back().context("there is no change of this session to undo")?;
        ensure!(step.id == id, "this is not the latest change any more");
        ensure!(
            content(&step.path)?.as_ref() == Some(&step.after),
            "{} was changed after this edit; nothing was undone",
            step.shown
        );
        match &step.before {
            Some(before) => fs::write(&step.path, before),
            None => fs::remove_file(&step.path),
        }
        .map_err(|error| anyhow!("could not restore {}: {error}", step.path.display()))?;
        let shown = step.shown.clone();
        log.1.pop_back();
        Ok(shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_are_taken_back_from_the_latest_on_unless_somebody_changed_the_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("new/a.txt");
        let log = UndoLog::default();
        log.write(&path, "new/a.txt", None, "one").unwrap();
        log.write(&path, "new/a.txt", Some("one"), "two").unwrap();
        assert!(log.write(&path, "new/a.txt", Some("one"), "three").is_err());
        assert_eq!(log.next()["id"], 2);
        assert!(log.undo(1).is_err());
        fs::write(&path, "mine").unwrap();
        assert!(log.undo(2).unwrap_err().to_string().contains("changed after"));
        fs::write(&path, "two").unwrap();
        log.undo(2).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "one");
        log.undo(1).unwrap();
        assert!(!path.exists() && log.next().is_null());
    }
}
