//! The vector database of this server: LanceDB files in its own data directory, a directory for each topic.
//!
//! It holds only vectors and where they belong. All of it comes from the database that all servers share, so servers need not know of
//! each other, and a directory can be deleted at any time. What a search finds is looked up there
//! again, so nothing is shown that was deleted there a moment ago.

use crate::store::{Hit, Store};
use anyhow::{Context, Result, anyhow};
use persuader_knowledge::{Collection, Passage, Reader, Source, Stamp};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};
use tokio::{runtime::Handle, task::spawn_blocking};
use uuid::Uuid;

#[derive(Clone)]
pub struct Index {
    dir: PathBuf,
    model: String,
    /// The documents of each topic in the database, as far as this process has seen to it.
    known: Arc<Mutex<HashMap<Uuid, Vec<Uuid>>>>,
}

impl Index {
    pub fn new(data_dir: &Path, model: &str) -> Self {
        Self { dir: data_dir.join("knowledge"), model: model.into(), known: Arc::default() }
    }

    fn collection(&self, topic: Uuid) -> Result<Collection> {
        Collection::new(self.dir.join(topic.to_string()), "documents", &self.model)
    }

    /// Makes the database match the shared database. Only one task may do this at a time.
    pub async fn sync(&self, store: &Store) -> Result<()> {
        let topics = store.embedded_documents(&self.model).await?;
        self.forget_others(&topics)?;
        for (topic, documents) in topics {
            let collection = self.collection(topic)?;
            let current = self.known().get(&topic) == Some(&documents);
            // Without a directory another process of this computer has started afresh.
            if current && (documents.is_empty() || collection.dir().is_dir()) {
                continue;
            }
            let sources: Vec<_> = documents
                .iter()
                // Documents never change, so there is nothing to notice.
                .map(|id| Source { path: id.to_string(), stamp: Stamp::new(None, 1) })
                .collect();
            let mut reader = Vectors {
                store: store.clone(),
                model: self.model.clone(),
                runtime: Handle::current(),
                read: Err(anyhow!("nothing was read")),
                failed: false,
            };
            let dir = collection.dir().to_owned();
            let (result, failed) = spawn_blocking(move || {
                let result = collection.sync(&sources, &mut reader);
                (result, reader.failed)
            })
            .await?;
            if let Err(error) = result {
                if !failed && dir.is_dir() {
                    tracing::warn!("building {} again", dir.display());
                    std::fs::remove_dir_all(&dir).context("could not remove a damaged vector database")?;
                }
                return Err(error);
            }
            self.known().insert(topic, documents);
        }
        Ok(())
    }

    /// Removes the directories of topics that were deleted.
    fn forget_others(&self, topics: &HashMap<Uuid, Vec<Uuid>>) -> Result<()> {
        self.known().retain(|topic, _| topics.contains_key(topic));
        if !self.dir.is_dir() {
            return Ok(());
        }
        let kept: HashSet<_> = topics.keys().collect();
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let topic = entry.file_name().to_str().and_then(|name| Uuid::parse_str(name).ok());
            if topic.is_some_and(|topic| !kept.contains(&topic)) {
                std::fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    /// The passages closest to `vector` in the topics, best first.
    pub async fn search(&self, topics: &[Uuid], vector: Vec<f32>, limit: usize) -> Result<Vec<Hit>> {
        let collections = topics.iter().map(|topic| self.collection(*topic)).collect::<Result<Vec<_>>>()?;
        spawn_blocking(move || {
            let mut hits = Vec::new();
            for collection in collections {
                // Without words: `words.rs` ranks by those, in the shared database.
                for found in collection.search(&vector, &[], limit, None)? {
                    hits.push(Hit {
                        document: Uuid::parse_str(&found.path)?,
                        number: i32::try_from(found.passage.line)?,
                        score: found.similarity,
                    });
                }
            }
            hits.sort_by(|a, b| b.score.total_cmp(&a.score));
            hits.truncate(limit);
            Ok(hits)
        })
        .await?
    }

    fn known(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Vec<Uuid>>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Hands the stored vectors to the database.
struct Vectors {
    store: Store,
    model: String,
    runtime: Handle,
    read: Result<Vec<Vec<f32>>>,
    /// There was no answer, or the document was deleted in this moment. The vector database is not to blame.
    failed: bool,
}

impl Reader for Vectors {
    fn read(&mut self, path: &str) -> Vec<Passage> {
        let vectors = async { self.store.vectors(Uuid::parse_str(path)?, &self.model).await };
        self.read = self.runtime.block_on(vectors);
        self.failed = self.read.is_err();
        let count = self.read.as_ref().map_or(0, Vec::len);
        // The text stays in the shared database; an empty one would be left out of searches.
        (0..count).map(|line| Passage { line, title: String::new(), text: "-".into() }).collect()
    }

    fn embed(&mut self, _path: &str, _passages: &[Passage]) -> Result<Vec<Vec<f32>>> {
        std::mem::replace(&mut self.read, Err(anyhow!("nothing was read")))
    }
}
