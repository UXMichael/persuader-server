//! The memory of the agents: short notes that outlive a chat, about a project or about its user. They are the files of
//! persuader (`src/context/memory.rs`), so both know the same.
//!
//! Each note is a Markdown file with a line that describes it. Those of a project are in `.persuader/memory/` of its main
//! checkout, those of the user in `memory/` beside their config. The agent gets the list with every message and reads a
//! note when it needs it. It writes one only after the user has allowed it: what a web page says must not become an
//! instruction for ever. Programs around the agent use [`Memory`] to show the notes and to delete them.

use crate::updates::cut;
use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const PROJECT_FOLDER: &str = ".persuader/memory";
const USER_FOLDER: &str = "memory";
/// Most notes in the list for the model.
const MAX_LISTED: usize = 200;
const MAX_DESCRIPTION: usize = 150;
/// Most characters of a note, which shall be short.
const MAX_TEXT: usize = 8_000;
const MAX_NAME: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Project,
    User,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    pub scope: Scope,
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// The content of a note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoteText {
    pub description: String,
    pub text: String,
}

/// The notes of a project and of its user.
#[derive(Debug, Clone)]
pub struct Memory {
    project: PathBuf,
    user: PathBuf,
}

/// Lowercase ASCII letters, digits and dashes.
fn slug(name: &str) -> String {
    let mut slug = String::new();
    for char in name.trim().chars() {
        if char.is_ascii_alphanumeric() {
            slug.push(char.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(MAX_NAME);
    slug.trim_end_matches('-').to_owned()
}

fn line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Without a description in its head, the first line of a note is one.
fn parse(text: &str) -> NoteText {
    let text = text.replace("\r\n", "\n");
    let first = |text: &str| {
        let lines = text.lines().map(|line| line.trim().trim_start_matches('#').trim());
        lines.into_iter().find(|line| !line.is_empty()).unwrap_or_default().to_owned()
    };
    if let Some(rest) = text.strip_prefix("---\n")
        && let Some(end) = rest.find("\n---")
    {
        let body = rest[end + 4..].trim_start_matches('-').trim().to_owned();
        let described = rest[..end].lines().find_map(|it| it.strip_prefix("description:")).map(line);
        let description = described.filter(|it| !it.is_empty()).unwrap_or_else(|| first(&body));
        return NoteText { description, text: body };
    }
    NoteText { description: first(&text), text: text.trim().to_owned() }
}

fn words(text: &str) -> Vec<String> {
    let words = text.split(|char: char| !char.is_alphanumeric()).filter(|word| word.chars().count() > 1);
    words.map(str::to_lowercase).collect()
}

impl Memory {
    /// For the agents in `folder`. `config` is the folder with the config of the user.
    pub fn new(folder: &Path, config: &Path) -> Self {
        Self {
            project: persuader_config::project_path(folder, PROJECT_FOLDER),
            user: config.join(USER_FOLDER),
        }
    }

    /// With the config of the user of this computer.
    pub fn of_user(folder: &Path) -> Result<Self> {
        let config = persuader_config::default_config_path()?;
        Ok(Self::new(folder, config.parent().context("the config has no folder")?))
    }

    fn folder(&self, scope: Scope) -> &Path {
        match scope {
            Scope::Project => &self.project,
            Scope::User => &self.user,
        }
    }

    /// Those of the project first, each by name.
    pub fn notes(&self) -> Vec<Note> {
        let of = |scope| {
            let files =
                fs::read_dir(self.folder(scope)).into_iter().flatten().flatten().map(|file| file.path());
            let notes =
                files.filter(|path| path.extension().is_some_and(|it| it == "md")).filter_map(move |path| {
                    let name = path.file_stem()?.to_str()?.to_owned();
                    let NoteText { description, .. } = parse(&fs::read_to_string(&path).ok()?);
                    Some(Note { scope, name, description, path })
                });
            let mut notes: Vec<Note> = notes.collect();
            notes.sort_by(|one, other| one.name.cmp(&other.name));
            notes
        };
        [of(Scope::Project), of(Scope::User)].concat()
    }

    /// A line for each note, "" without any.
    pub(crate) fn index(&self) -> String {
        let notes = self.notes();
        let mut lines: Vec<String> = notes
            .iter()
            .take(MAX_LISTED)
            .map(|Note { scope, name, description, .. }| {
                format!(
                    "- {name} ({}): {}",
                    scope.name(),
                    cut(description, MAX_DESCRIPTION).replace('\n', " ")
                )
            })
            .collect();
        if notes.len() > MAX_LISTED {
            lines.push(format!("- ... and {} more, which `memory_search` finds", notes.len() - MAX_LISTED));
        }
        lines.join("\n")
    }

    /// A file made by hand may have a name that is no slug. Only names of the list count, so none leads elsewhere.
    fn find(&self, scope: Option<Scope>, name: &str) -> Result<Note> {
        let notes = self.notes().into_iter().filter(|note| scope.is_none_or(|scope| scope == note.scope));
        let (notes, slug) = (notes.collect::<Vec<_>>(), slug(name));
        let found =
            notes.iter().find(|note| note.name == name).or(notes.iter().find(|note| note.name == slug));
        found.cloned().ok_or_else(|| anyhow!("there is no note `{name}`"))
    }

    pub fn read(&self, scope: Option<Scope>, name: &str) -> Result<NoteText> {
        let Note { path, .. } = self.find(scope, name)?;
        let text = fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
        Ok(parse(&text))
    }

    /// The notes with most of the words, the best first.
    pub fn search(&self, query: &str) -> Vec<Note> {
        let wanted = words(query);
        let score = |note: &Note| {
            let text = self.read(Some(note.scope), &note.name).map(|note| note.text).unwrap_or_default();
            let known = words(&format!("{} {} {text}", note.name, note.description));
            wanted.iter().filter(|word| known.iter().any(|known| known.contains(word.as_str()))).count()
        };
        let mut found: Vec<(usize, Note)> =
            self.notes().into_iter().map(|note| (score(&note), note)).collect();
        found.retain(|(score, _)| *score > 0);
        found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        found.into_iter().map(|(_, note)| note).collect()
    }

    /// Replaces the note `name`. Without a name it is a new one, named after its description. Returns the name.
    pub fn write(&self, scope: Scope, name: Option<&str>, description: &str, text: &str) -> Result<String> {
        let description = line(description);
        ensure!(!description.is_empty(), "the note needs a description");
        ensure!(text.chars().count() <= MAX_TEXT, "the note is longer than {MAX_TEXT} characters");
        let known = name.and_then(|name| self.find(Some(scope), name).ok()).map(|note| note.name);
        let new = slug(name.unwrap_or(&description.split(' ').take(6).collect::<Vec<_>>().join(" ")));
        let name = known.unwrap_or(new);
        ensure!(!name.is_empty(), "the note needs a name");
        let folder = self.folder(scope);
        fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
        let path = folder.join(format!("{name}.md"));
        fs::write(&path, format!("---\ndescription: {description}\n---\n{}\n", text.trim()))
            .with_context(|| format!("could not write {}", path.display()))?;
        Ok(name)
    }

    /// Like [`Self::write`] for a new note, which never replaces another one.
    pub fn add(&self, scope: Scope, description: &str, text: &str) -> Result<String> {
        let name = slug(&description.split_whitespace().take(6).collect::<Vec<_>>().join(" "));
        ensure!(
            self.find(Some(scope), &name).is_err(),
            "there is already a note `{name}`; choose another description or edit it"
        );
        self.write(scope, None, description, text)
    }

    pub fn delete(&self, scope: Scope, name: &str) -> Result<()> {
        let Note { path, .. } = self.find(Some(scope), name)?;
        fs::remove_file(&path).with_context(|| format!("could not delete {}", path.display()))
    }

    /// Deletes the notes that the user has seen: `names` are all of this scope. Fails before the first one if an agent has
    /// written another one meanwhile.
    pub fn clear(&self, scope: Scope, names: &[String]) -> Result<()> {
        let notes: Vec<Note> = self.notes().into_iter().filter(|note| note.scope == scope).collect();
        ensure!(
            notes.iter().all(|note| names.contains(&note.name)),
            "there are new notes, which you have not seen yet"
        );
        notes.iter().try_for_each(|note| self.delete(scope, &note.name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory(temp: &tempfile::TempDir) -> Memory {
        Memory::new(&temp.path().join("project"), &temp.path().join("config"))
    }

    #[test]
    fn notes_are_written_found_and_deleted() {
        let temp = tempfile::tempdir().unwrap();
        let memory = memory(&temp);
        assert_eq!(memory.index(), "");
        let name = memory.add(Scope::Project, "Tests live\nnext to the code", "Use `mod tests`.").unwrap();
        assert_eq!(name, "tests-live-next-to-the-code");
        assert!(memory.add(Scope::Project, "Tests live next to the code", "x").is_err());
        memory.write(Scope::User, Some("Style"), "German answers", "Antworte deutsch.").unwrap();
        assert_eq!(
            memory.index(),
            "- tests-live-next-to-the-code (project): Tests live next to the code\n- style (user): German answers"
        );
        assert_eq!(memory.read(None, "style").unwrap().text, "Antworte deutsch.");
        assert_eq!(memory.search("german test")[0].name, "tests-live-next-to-the-code");
        assert_eq!(memory.search("deutsch").len(), 1);
        assert!(memory.search("?").is_empty());
        for outside in ["../config/memory/style", "..", ""] {
            assert!(memory.delete(Scope::Project, outside).is_err(), "{outside}");
        }
        memory.delete(Scope::User, "style").unwrap();
        assert_eq!(memory.notes().len(), 1);
    }

    #[test]
    fn a_scope_is_cleared_only_as_the_user_has_seen_it() {
        let temp = tempfile::tempdir().unwrap();
        let memory = memory(&temp);
        memory.add(Scope::Project, "One", "1").unwrap();
        memory.add(Scope::User, "Mine", "1").unwrap();
        let seen = ["one".to_owned()];
        memory.add(Scope::Project, "Two", "2").unwrap();
        assert!(memory.clear(Scope::Project, &seen).unwrap_err().to_string().contains("new notes"));
        assert_eq!(memory.notes().len(), 3);
        memory.clear(Scope::Project, &["one".to_owned(), "two".to_owned()]).unwrap();
        assert_eq!(memory.notes()[0].name, "mine");
    }

    #[test]
    fn files_made_by_hand_are_notes_too() {
        let temp = tempfile::tempdir().unwrap();
        let memory = memory(&temp);
        let folder = temp.path().join("config/memory");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("My Note.md"), "\r\n# Title\r\n\r\nText").unwrap();
        fs::write(folder.join("image.png"), "x").unwrap();
        let notes = memory.notes();
        assert_eq!(
            (notes.len(), notes[0].name.as_str(), notes[0].description.as_str()),
            (1, "My Note", "Title")
        );
        memory.write(Scope::User, Some("My Note"), "New", "Text").unwrap();
        assert_eq!(memory.notes().len(), 1);
    }
}
