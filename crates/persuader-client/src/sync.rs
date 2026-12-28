//! Keeps the documents of a knowledge area, a subfolder of a documents directory, equal to those of a topic.
//!
//! What is new on the server comes by itself. What the user changed goes to the server only when they choose it,
//! document by document, because it is for everybody who reads the topic. Neither side ever loses a change without
//! being asked: what was changed on both is a conflict that the user settles.
//!
//! What the last sync left is remembered in the state directory of the user. Were it in the project, a project from
//! elsewhere could name documents for upload. Memory notes and documents in no connected area are never touched.

use crate::{
    Server,
    knowledge::{self, Topic},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;

const BUSY: &str = "the documents are being synced already";
const PATIENCE: Duration = Duration::from_secs(15);

/// A knowledge area and the topic it is connected to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    /// Name of the folder in the documents directory.
    pub area: String,
    pub server: Url,
    /// Key of the topic.
    pub topic: String,
    /// Another topic can get the same key once this one is deleted.
    topic_id: String,
    /// Name of the topic when it was last seen.
    pub name: String,
    /// When it was last synced, in seconds since 1970.
    pub synced: Option<u64>,
    /// By name, the state in which both sides were equal.
    documents: BTreeMap<String, Known>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Known {
    id: String,
    /// SHA-256 of the content.
    hash: String,
}

/// What the user wants for one document. It counts only for what they were shown: an upload for a change becomes
/// nothing when the document has turned into a conflict in the meantime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Choice {
    /// Bring a local change, also a deletion, to the server.
    Upload,
    /// In a conflict, the local state replaces that of the server.
    Mine,
    /// The state of the server replaces the local one.
    Theirs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Added,
    Changed,
    Deleted,
}

/// A local change that the server does not have.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pending {
    pub name: String,
    pub change: Change,
}

/// A document that was changed on both sides.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Conflict {
    pub name: String,
    /// It is no longer on the server.
    pub deleted: bool,
}

/// A document that could not be synced. The others were.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Failed {
    pub name: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Report {
    /// Whether the user may upload.
    pub can_edit: bool,
    /// Documents of the server that are here now, new or changed.
    pub downloaded: usize,
    /// Documents that are gone here, because they are gone on the server.
    pub removed: usize,
    /// Changes that are on the server now.
    pub uploaded: usize,
    pub pending: Vec<Pending>,
    pub conflicts: Vec<Conflict>,
    pub failed: Vec<Failed>,
}

/// The connections of one documents directory.
pub struct Connections {
    docs: PathBuf,
    file: PathBuf,
}

/// Another process may sync the same directory. Unlocks when it is dropped.
struct Lock(#[expect(dead_code)] File);

impl Connections {
    /// `docs` need not exist yet; `state` is the state directory of the persuader tools.
    pub fn new(docs: &Path, state: &Path) -> Self {
        // The same folder can be reached by several paths. Its parents exist more often than it does.
        let real = docs.ancestors().find_map(|parent| {
            let rest = docs.strip_prefix(parent).ok()?;
            // `join` alone ends with a slash when `rest` is empty.
            Some(parent.canonicalize().ok()?.join(rest).components().collect::<PathBuf>())
        });
        let docs = real.unwrap_or_else(|| docs.to_owned());
        let name = &hash(docs.to_string_lossy().as_bytes())[..32];
        Self { file: state.join("topics").join(format!("{name}.json")), docs }
    }

    /// Without the network. A damaged file is an error, because what it knew decides what is deleted.
    pub fn list(&self) -> Result<Vec<Connection>> {
        let reading = || format!("could not read {}", self.file.display());
        match fs::read(&self.file) {
            Ok(text) => serde_json::from_slice(&text).with_context(reading),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error).with_context(reading),
        }
    }

    /// Connects an area with a topic. Documents that are in it already become changes that can be uploaded. Returns
    /// the name of the area, which can differ from `area` in upper and lower case.
    pub async fn connect(&self, server: &Server, topic: &str, area: &str) -> Result<String> {
        check_name(area)?;
        ensure!(!area.contains('/'), "{area:?} is no knowledge area; name a folder without a path");
        let topics = knowledge::topics(server).await?;
        let topic = topics.into_iter().find(|known| known.key == topic);
        let Topic { id, key, name, .. } = topic.context("there is no such topic, or you may not read it")?;
        let _lock = self.lock().await?;
        let mut connections = self.list()?;
        if let Some(other) = connections.iter().find(|other| same(&other.area, area)) {
            bail!("the area `{}` is already connected to the topic `{}`", other.area, other.name);
        }
        let area = self.folder(area);
        connections.push(Connection {
            area: area.clone(),
            server: server.url.clone(),
            topic: key,
            topic_id: id,
            name,
            synced: None,
            documents: BTreeMap::new(),
        });
        connections.sort_by_key(|connection| connection.area.to_lowercase());
        self.save(&connections)?;
        Ok(area)
    }

    /// The documents stay on both sides.
    pub fn disconnect(&self, area: &str) -> Result<()> {
        let _lock = self.try_lock()?.context(BUSY)?;
        let mut connections = self.list()?;
        let before = connections.len();
        connections.retain(|connection| !same(&connection.area, area));
        ensure!(connections.len() < before, "the area `{area}` is connected to no topic");
        self.save(&connections)
    }

    /// Brings what is new on the server and carries out the `choices`, by name of the document. What else differs is
    /// in the report. `server` is that of the connection.
    pub async fn sync(
        &self,
        server: &Server,
        area: &str,
        choices: &HashMap<String, Choice>,
    ) -> Result<Report> {
        let _lock = self.lock().await?;
        let mut connections = self.list()?;
        let connection = connections.iter_mut().find(|connection| same(&connection.area, area));
        let connection = connection.with_context(|| format!("the area `{area}` is connected to no topic"))?;
        ensure!(connection.server == server.url, "the area belongs to {}", connection.server);
        let topics = knowledge::topics(server).await?;
        let topic = topics.into_iter().find(|topic| topic.id == connection.topic_id);
        // Nothing is deleted here: whether the topic is gone or only hidden from the user, the server does not say.
        let topic = topic.with_context(|| {
            format!("the topic `{}` is gone, or you may no longer read it", connection.name)
        })?;
        connection.name = topic.name;
        connection.topic = topic.key;
        let area = connection.area.clone();
        let theirs = knowledge::documents(server, &connection.topic).await?;
        let folder = self.docs.join(&area);
        self.check_links(&folder)?;
        if !folder.exists() {
            // A project that was cloned anew. As a deletion of all documents it would be a trap.
            connection.documents.clear();
        }
        let mine = files(&folder)?;

        let mut sync = Sync {
            server,
            topic: &connection.topic.clone(),
            can_edit: topic.can_edit,
            folder,
            docs: self,
            report: Report { can_edit: topic.can_edit, ..Report::default() },
        };
        let theirs = sync.usable(theirs, &mine);
        let names: BTreeSet<_> =
            mine.keys().chain(theirs.keys()).chain(connection.documents.keys()).cloned().collect();
        let failed: BTreeSet<_> = sync.report.failed.iter().map(|failed| failed.name.clone()).collect();
        for name in names.difference(&failed) {
            let known = connections
                .iter()
                .find(|connection| connection.area == area)
                .and_then(|connection| connection.documents.get(name))
                .cloned();
            let choice = choices.get(name).copied();
            let id = theirs.get(name);
            let outcome = sync.document(name, mine.get(name), id, known.as_ref(), choice).await;
            let now_known = match outcome {
                Ok(now_known) => now_known,
                Err(error) => {
                    sync.report.failed.push(Failed { name: name.clone(), message: format!("{error:#}") });
                    continue;
                }
            };
            if now_known == known {
                continue;
            }
            // Each at once: the next one may take long or end the program.
            let connection = connections.iter_mut().find(|connection| connection.area == area);
            let documents = &mut connection.context("the connection is gone")?.documents;
            match now_known {
                Some(known) => documents.insert(name.clone(), known),
                None => documents.remove(name),
            };
            self.save(&connections)?;
        }
        let report = sync.report;
        if let Some(connection) = connections.iter_mut().find(|connection| connection.area == area) {
            connection.synced = SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|time| time.as_secs());
        }
        self.save(&connections)?;
        Ok(report)
    }

    /// The folder of an area as it is spelled on the disk.
    fn folder(&self, area: &str) -> String {
        let entries = fs::read_dir(&self.docs).into_iter().flatten().flatten();
        let mut names = entries.filter_map(|entry| entry.file_name().into_string().ok());
        names.find(|name| same(name, area)).unwrap_or_else(|| area.to_owned())
    }

    /// Refuses a path below the documents directory that a link leads elsewhere: projects can contain links.
    fn check_links(&self, path: &Path) -> Result<()> {
        let inside = path.ancestors().take_while(|parent| *parent != self.docs);
        for parent in inside {
            if fs::symlink_metadata(parent).is_ok_and(|metadata| metadata.is_symlink()) {
                bail!("{} is a link", parent.display());
            }
        }
        Ok(())
    }

    /// Waits a moment for another sync, such as the one at the start of a tool.
    async fn lock(&self) -> Result<Lock> {
        let start = Instant::now();
        loop {
            if let Some(lock) = self.try_lock()? {
                return Ok(lock);
            }
            ensure!(start.elapsed() < PATIENCE, BUSY);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// None while another process has it.
    fn try_lock(&self) -> Result<Option<Lock>> {
        let failed = || format!("could not lock {}", self.file.display());
        fs::create_dir_all(self.file.parent().with_context(failed)?).with_context(failed)?;
        // The file itself is replaced when it is saved.
        let path = self.file.with_extension("lock");
        let file =
            File::options().create(true).truncate(false).write(true).open(path).with_context(failed)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Lock(file))),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(error)) => Err(error).with_context(failed),
        }
    }

    fn save(&self, connections: &[Connection]) -> Result<()> {
        replace(&self.file, &serde_json::to_vec_pretty(connections)?)
    }
}

/// One run for one area.
struct Sync<'a> {
    server: &'a Server,
    topic: &'a str,
    can_edit: bool,
    folder: PathBuf,
    docs: &'a Connections,
    report: Report,
}

impl Sync<'_> {
    /// The documents of the server by name with id and size. Names that do not work here are reported.
    fn usable(
        &mut self,
        documents: Vec<knowledge::Document>,
        mine: &BTreeMap<String, String>,
    ) -> BTreeMap<String, (String, u64)> {
        let mut spelled: HashMap<String, &str> =
            mine.keys().map(|name| (name.to_lowercase(), name.as_str())).collect();
        let mut usable = BTreeMap::new();
        let documents: Vec<_> = documents.into_iter().map(|it| (it.name, it.id, it.bytes)).collect();
        for (name, id, bytes) in &documents {
            let spelling = *spelled.entry(name.to_lowercase()).or_insert(name);
            let checked = check_name(name).and_then(|()| {
                // On Windows and macOS one would overwrite the other.
                ensure!(spelling == name, "it differs from {spelling:?} only in upper and lower case");
                Ok(())
            });
            match checked {
                Ok(()) => drop(usable.insert(name.clone(), (id.clone(), *bytes))),
                Err(error) => {
                    self.report.failed.push(Failed { name: name.clone(), message: format!("{error:#}") });
                }
            }
        }
        usable
    }

    /// Syncs one document and returns the state in which both sides are equal, or were the last time.
    async fn document(
        &mut self,
        name: &str,
        mine: Option<&String>,
        theirs: Option<&(String, u64)>,
        known: Option<&Known>,
        choice: Option<Choice>,
    ) -> Result<Option<Known>> {
        let id = theirs.map(|(id, _)| id);
        let changed_here = mine != known.map(|known| &known.hash);
        let changed_there = id != known.map(|known| &known.id);
        match (changed_here, changed_there) {
            (false, false) => return Ok(known.cloned()),
            (false, true) => return self.take(name, mine, id).await,
            (true, false) => {
                return match choice {
                    Some(Choice::Upload) => self.give(name, mine, id).await,
                    Some(Choice::Theirs) => self.take(name, mine, id).await,
                    _ => {
                        let change = match (mine, id) {
                            (None, _) => Change::Deleted,
                            (_, None) => Change::Added,
                            _ => Change::Changed,
                        };
                        self.report.pending.push(Pending { name: name.to_owned(), change });
                        Ok(known.cloned())
                    }
                };
            }
            (true, true) => {}
        }
        match (mine, theirs) {
            (None, None) => return Ok(None),
            // It was deleted here, but the one of the server is newer.
            (None, Some(_)) => return self.take(name, mine, id).await,
            (Some(hash), Some((id, bytes))) if fs::metadata(self.folder.join(name))?.len() == *bytes => {
                let content = knowledge::download(self.server, self.topic, id).await?;
                if self::hash(&content) == *hash {
                    return Ok(Some(Known { id: id.clone(), hash: hash.clone() }));
                }
            }
            _ => {}
        }
        match choice {
            Some(Choice::Mine) => self.give(name, mine, id).await,
            Some(Choice::Theirs) => self.take(name, mine, id).await,
            _ => {
                self.report.conflicts.push(Conflict { name: name.to_owned(), deleted: id.is_none() });
                Ok(known.cloned())
            }
        }
    }

    /// Makes the local document that of the server.
    async fn take(
        &mut self,
        name: &str,
        mine: Option<&String>,
        id: Option<&String>,
    ) -> Result<Option<Known>> {
        let content = match id {
            Some(id) => Some(knowledge::download(self.server, self.topic, id).await?),
            None => None,
        };
        let path = self.folder.join(name);
        self.docs.check_links(&path)?;
        // The user may have saved it while it was loading.
        ensure!(hash_file(&path)?.as_ref() == mine, "it has just been changed here; sync again");
        let (Some(content), Some(id)) = (content, id) else {
            fs::remove_file(&path).with_context(|| format!("could not delete {}", path.display()))?;
            self.remove_empty_folders(&path);
            self.report.removed += 1;
            return Ok(None);
        };
        replace(&path, &content)?;
        self.report.downloaded += 1;
        Ok(Some(Known { id: id.clone(), hash: hash(&content) }))
    }

    /// Makes the document of the server, which has the `id`, the local one.
    async fn give(
        &mut self,
        name: &str,
        mine: Option<&String>,
        id: Option<&String>,
    ) -> Result<Option<Known>> {
        ensure!(self.can_edit, "you may not change the documents of this topic");
        let now_known = if mine.is_some() {
            check_name(name)?;
            let path = self.folder.join(name);
            let reading = || format!("could not read {}", path.display());
            let size = fs::metadata(&path).with_context(reading)?.len();
            ensure!(size <= knowledge::MAX_DOCUMENT as u64, "it is larger than 20 MB");
            let content = fs::read(&path).with_context(reading)?;
            let added =
                knowledge::upload(self.server, self.topic, name, &content, id.map(String::as_str)).await?;
            // An older server does not tell the id. The next sync finds both equal.
            added.map(|id| Known { id, hash: hash(&content) })
        } else {
            if let Some(id) = id {
                knowledge::delete(self.server, self.topic, id).await?;
            }
            None
        };
        self.report.uploaded += 1;
        Ok(now_known)
    }

    fn remove_empty_folders(&self, path: &Path) {
        let folders = path.ancestors().skip(1).take_while(|folder| *folder != self.folder);
        for folder in folders {
            if fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }
}

/// Files and folders with a dot in front are not searched, so they are not synced either.
fn check_name(name: &str) -> Result<()> {
    persuader_package::check_path(name)?;
    ensure!(!name.split('/').any(|part| part.starts_with('.')), "names must not begin with a dot");
    Ok(())
}

/// Folders are the same regardless of case on Windows and macOS.
fn same(first: &str, second: &str) -> bool {
    first.to_lowercase() == second.to_lowercase()
}

fn hash(content: &[u8]) -> String {
    Sha256::digest(content).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hash_file(path: &Path) -> Result<Option<String>> {
    match fs::read(path) {
        Ok(content) => Ok(Some(hash(&content))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
    }
}

/// The hashes of the files in `folder` by path with `/`. A folder that cannot be read is an error: its documents
/// would look deleted.
fn files(folder: &Path) -> Result<BTreeMap<String, String>> {
    let mut found = BTreeMap::new();
    let mut open = vec![(folder.to_owned(), String::new())];
    while let Some((folder, prefix)) = open.pop() {
        let reading = || format!("could not read {}", folder.display());
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(reading),
        };
        for entry in entries {
            let entry = entry.with_context(reading)?;
            // The server could not name it either.
            let Ok(name) = entry.file_name().into_string() else { continue };
            if name.starts_with('.') {
                continue;
            }
            let (kind, name) = (entry.file_type().with_context(reading)?, format!("{prefix}{name}"));
            if kind.is_dir() {
                open.push((entry.path(), format!("{name}/")));
            } else if kind.is_file()
                && let Some(hash) = hash_file(&entry.path())?
            {
                found.insert(name, hash);
            }
        }
    }
    Ok(found)
}

/// Writes the file at once: nobody reads half of it.
fn replace(path: &Path, content: &[u8]) -> Result<()> {
    let writing = || format!("could not write {}", path.display());
    let folder = path.parent().with_context(writing)?;
    fs::create_dir_all(folder).with_context(writing)?;
    // With a dot in front, so that nothing takes it for a document.
    let mut file = tempfile::Builder::new().prefix(".sync-").tempfile_in(folder).with_context(writing)?;
    file.write_all(content).with_context(writing)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Temporary files are private, documents of a project are not.
        file.as_file().set_permissions(fs::Permissions::from_mode(0o644)).with_context(writing)?;
    }
    file.persist(path).with_context(writing)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stay_in_the_area_and_are_visible() {
        for name in ["a.md", "Tax/VAT 2026.pdf", "ä.txt"] {
            check_name(name).unwrap();
        }
        for name in ["../a.md", "/a.md", "a/../../b", ".a.md", ".git/config", "a\\b", "nul", "C:/a", ""] {
            assert!(check_name(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn a_damaged_state_is_no_empty_one() {
        let temp = tempfile::tempdir().unwrap();
        let connections = Connections::new(&temp.path().join("docs"), temp.path());
        assert_eq!(connections.list().unwrap(), []);
        replace(&connections.file, b"[{").unwrap();
        assert!(connections.list().is_err());
    }

    #[tokio::test]
    async fn only_one_process_syncs_a_directory_and_others_wait() {
        let temp = tempfile::tempdir().unwrap();
        let connections = Connections::new(&temp.path().join("docs"), temp.path());
        let lock = connections.lock().await.unwrap();
        assert!(connections.try_lock().unwrap().is_none());
        let free = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            drop(lock);
        };
        let (next, ()) = tokio::join!(connections.lock(), free);
        next.unwrap();
    }
}
