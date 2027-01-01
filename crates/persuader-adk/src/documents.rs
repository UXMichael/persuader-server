//! The documents that belong to the knowledge of an agent: those below `.persuader/docs/` of the project and `docs/` beside
//! the config of the user, where persuader has them, too. A folder in there is a knowledge area.
//!
//! Here they are only searched by words, and only text files. Searching by meaning, and what a PDF says, is the work of a
//! persuader-server: the program around the agent can ask it with [`Search`] about the areas that are topics there.

use crate::tools::files::read_text;
use crate::updates::cut;
use anyhow::Result;
use futures::future::BoxFuture;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const TOOL: &str = "search_documents";
const PROJECT_FOLDER: &str = ".persuader/docs";
const USER_FOLDER: &str = "docs";
const MAX_FILES: usize = 5_000;
/// Most characters of a passage; a longer paragraph is cut.
const PASSAGE: usize = 1_500;
/// Passages in an answer.
const MOST: usize = 8;

/// A part of a document.
#[derive(Debug, Clone, PartialEq)]
pub struct Passage {
    /// Where it is, for the user.
    pub place: String,
    pub text: String,
}

/// What somebody else has found, and the areas for which that is enough.
#[derive(Debug, Default)]
pub struct Found {
    pub passages: Vec<Passage>,
    pub areas: Vec<String>,
    /// Why there may be more.
    pub problem: Option<String>,
}

/// Searches for a text elsewhere: the folder of the agent, the text, and the only areas to search in, if not all.
pub type Search =
    Arc<dyn Fn(PathBuf, String, Option<Vec<String>>) -> BoxFuture<'static, Result<Found>> + Send + Sync>;

pub struct Documents {
    /// Of the agent.
    folder: PathBuf,
    /// With what the user sees in front of a name.
    folders: [(PathBuf, &'static str); 2],
    search: Option<Search>,
}

/// Words without the usual endings of English and German.
fn words(text: &str) -> impl Iterator<Item = String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|word| word.chars().count() > 2).map(|word| {
        let word = word.to_lowercase();
        let short = ["en", "er", "es", "s", "e", "n"].iter().find_map(|end| word.strip_suffix(end));
        short.filter(|short| short.chars().count() > 3).map_or(word.clone(), str::to_owned)
    })
}

/// Paragraphs, those that are short together.
fn passages(text: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for part in text.replace("\r\n", "\n").split("\n\n").filter(|part| !part.trim().is_empty()) {
        match all.last_mut() {
            Some(last) if last.len() + part.len() < PASSAGE && !part.starts_with('#') => {
                last.push_str("\n\n");
                last.push_str(part);
            }
            _ => all.push(part.to_owned()),
        }
    }
    all
}

impl Documents {
    /// `own` is the folder with the config of the user.
    pub fn new(folder: &Path, own: &Path, search: Option<Search>) -> Self {
        let main = persuader_config::main_checkout(folder);
        let root = main.as_deref().or_else(|| folder.ancestors().find(|it| it.join(".git").exists()));
        let project = persuader_config::project_path(root.unwrap_or(folder), PROJECT_FOLDER);
        Self {
            folder: folder.to_path_buf(),
            folders: [(project, PROJECT_FOLDER), (own.join(USER_FOLDER), USER_FOLDER)],
            search,
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.folders.iter().any(|(folder, _)| folder.is_dir())
    }

    /// The best passages for the model. `areas`: the only ones to search in.
    pub async fn search(&self, query: &str, areas: Option<Vec<String>>) -> String {
        let mut found = match &self.search {
            Some(search) => search(self.folder.clone(), query.to_owned(), areas.clone())
                .await
                .unwrap_or_else(|error| Found { problem: Some(format!("{error:#}")), ..Found::default() }),
            None => Found::default(),
        };
        let (folders, done, text) =
            (self.folders.clone(), std::mem::take(&mut found.areas), query.to_owned());
        let here = tokio::task::spawn_blocking(move || search_here(&folders, &text, areas.as_deref(), &done));
        found.passages.extend(here.await.unwrap_or_default());
        let mut parts: Vec<String> = found
            .passages
            .iter()
            .take(MOST)
            .map(|Passage { place, text }| format!("## {place}\n\n{}", cut(text, PASSAGE)))
            .collect();
        if parts.is_empty() {
            parts.push("Nothing was found. Try other words.".to_owned());
        }
        if let Some(problem) = found.problem {
            parts.push(format!("Not everything could be searched: {problem}"));
        }
        parts.join("\n\n")
    }
}

/// By how rare the words of the query are among the passages, and how often they occur.
fn search_here(
    folders: &[(PathBuf, &str)],
    query: &str,
    areas: Option<&[String]>,
    done: &[String],
) -> Vec<Passage> {
    let has = |names: &[String], area: &str| names.iter().any(|name| name.eq_ignore_ascii_case(area));
    let mut all: Vec<(Passage, HashMap<String, usize>)> = Vec::new();
    for (folder, shown) in folders {
        let walk = ignore::WalkBuilder::new(folder).standard_filters(false).follow_links(false).build();
        let files = walk.flatten().filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()));
        for entry in files.take(MAX_FILES) {
            let Ok(name) = entry.path().strip_prefix(folder) else { continue };
            let area = (name.components().count() > 1)
                .then(|| name.iter().next().unwrap_or_default().to_string_lossy().into_owned());
            let is_wanted = match (&area, areas) {
                (Some(area), Some(areas)) => has(areas, area),
                (None, Some(_)) => false,
                (_, None) => true,
            };
            if !is_wanted || area.is_some_and(|area| has(done, &area)) {
                continue;
            }
            let Ok(text) = read_text(entry.path()) else { continue };
            let place = format!("{shown}/{}", crate::tools::files::shown(name));
            for text in passages(&text) {
                let mut counts = HashMap::new();
                // The name says something, too.
                words(&text).chain(words(&place)).for_each(|word| *counts.entry(word).or_default() += 1);
                all.push((Passage { place: place.clone(), text }, counts));
            }
        }
    }
    let query: HashSet<String> = words(query).collect();
    let mut scores = vec![0.0_f64; all.len()];
    for word in &query {
        let hits = all.iter().filter(|(_, counts)| counts.contains_key(word)).count() as f64;
        let rarity = (1.0 + all.len() as f64 / (1.0 + hits)).ln();
        for ((_, counts), score) in all.iter().zip(&mut scores) {
            let count = counts.get(word).copied().unwrap_or_default() as f64;
            *score += rarity * count / (count + 1.0);
        }
    }
    let mut ranked: Vec<(f64, Passage)> =
        scores.into_iter().zip(all.into_iter().map(|(passage, _)| passage)).collect();
    ranked.retain(|(score, _)| *score > 0.0);
    ranked.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    ranked.into_iter().take(MOST).map(|(_, passage)| passage).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn place() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        let docs = temp.path().join("project").join(PROJECT_FOLDER);
        fs::create_dir_all(docs.join("sales")).unwrap();
        fs::create_dir_all(temp.path().join("own/docs")).unwrap();
        fs::write(
            docs.join("sales/orders.md"),
            "# Orders\n\nAn order is shipped twice.\n\n# Invoices\n\nPaid.",
        )
        .unwrap();
        fs::write(docs.join("rules.md"), "Die Bestellungen kommen aus dem Lager.").unwrap();
        fs::write(docs.join("photo.bin"), [0, 159, 146, 150]).unwrap();
        fs::write(temp.path().join("own/docs/me.txt"), "I like short orders.").unwrap();
        temp
    }

    #[tokio::test]
    async fn words_find_passages_of_the_project_and_the_user() {
        let temp = place();
        let documents = Documents::new(&temp.path().join("project"), &temp.path().join("own"), None);
        assert!(!documents.is_empty());
        let found = documents.search("shipped order", None).await;
        assert!(found.starts_with("## .persuader/docs/sales/orders.md\n\n# Orders"), "{found}");
        assert!(found.contains("## docs/me.txt"));
        // Another ending.
        assert!(documents.search("Bestellung", None).await.contains("aus dem Lager"));
        let found = documents.search("orders", Some(vec!["Sales".into()])).await;
        assert!(found.contains("Orders") && !found.contains("me.txt"));
        assert!(documents.search("zebra", None).await.starts_with("Nothing was found"));
    }

    #[tokio::test]
    async fn a_server_answers_for_its_topics_and_the_files_if_it_cannot() {
        let temp = place();
        let documents = |search: Search| {
            Documents::new(&temp.path().join("project"), &temp.path().join("own"), Some(search))
        };
        let passage = Passage { place: "Sales on x".into(), text: "From the server.".into() };
        let answers = Found { passages: vec![passage], areas: vec!["sales".into()], problem: None };
        let answers = Arc::new(std::sync::Mutex::new(Some(answers)));
        let search = documents(Arc::new(move |_, _, _| {
            let answer = answers.lock().unwrap().take().unwrap();
            Box::pin(async move { Ok(answer) })
        }));
        let found = search.search("orders", None).await;
        assert!(found.starts_with("## Sales on x") && found.contains("me.txt"));
        assert!(!found.contains("orders.md"));

        let broken = documents(Arc::new(|_, _, _| Box::pin(async { anyhow::bail!("no network") })));
        let found = broken.search("orders", None).await;
        assert!(found.contains("orders.md") && found.ends_with("searched: no network"));
    }
}
