//! Topics, their documents and what is needed to search them.

use super::{ORGANISATION, Store, all, current, found, name_taken, word};
use crate::{
    db::{self, Row},
    error::{ApiError, ApiResult},
    knowledge::{Passage, words},
    values,
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// A server that has not finished a document by then is taken for dead.
const CLAIM: Duration = Duration::minutes(5);
const RETRY: Duration = Duration::minutes(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    German,
    English,
    Other,
}

/// A topic as one user sees it.
#[derive(Debug, Clone, Serialize)]
pub struct Topic {
    pub id: Uuid,
    pub key: String,
    pub name: String,
    pub description: String,
    pub language: Language,
    pub everyone: bool,
    pub version: i64,
    pub updated_at: DateTime<Utc>,
    /// Whether the user may add and delete documents.
    pub can_edit: bool,
    pub documents: i64,
    pub passages: i64,
    #[serde(skip)]
    pub words: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TopicDraft {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub everyone: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopicMember {
    pub user_id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub can_edit: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Document {
    pub id: Uuid,
    pub name: String,
    pub bytes: i64,
    pub passages: i64,
    pub created_at: DateTime<Utc>,
    /// Whether the search by meaning can find it.
    pub embedded: bool,
    /// The embedding model refused it or did not answer. It is tried again.
    pub failed: bool,
}

/// Which document of the same name a new one takes the place of.
#[derive(Debug, Clone, Copy)]
pub enum Replaces {
    /// Whichever there is.
    Any,
    /// There must be none.
    Nothing,
    /// It must still be this one.
    Document(Uuid),
}

/// A passage that a search found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub document: Uuid,
    pub number: i32,
    pub score: f32,
}

/// A passage that has a word.
#[derive(Debug, Clone)]
pub struct WordHit {
    pub document_id: Uuid,
    pub number: i32,
    pub count: i32,
    pub total: i32,
}

/// A passage with everything a client shows of it.
#[derive(Debug, Clone, Serialize)]
pub struct FoundPassage {
    /// Key of the topic.
    pub topic: String,
    pub document_id: Uuid,
    pub document: String,
    pub title: String,
    pub line: i64,
    pub text: String,
}

word!(Language { German => "german", English => "english", Other => "other" });

impl Topic {
    fn read(row: &Row) -> db::Result<Self> {
        // The databases give sums different types, so the query makes them floating.
        let sum = |column| row.get::<f64>(column).map(|sum| sum as i64);
        Ok(Self {
            id: row.get("id")?,
            key: row.get("topic_key")?,
            name: row.get("name")?,
            description: row.get("description")?,
            language: Language::read(row, "language")?,
            everyone: row.get("everyone")?,
            version: row.get("version")?,
            updated_at: row.get("updated_at")?,
            can_edit: row.get::<Option<bool>>("can_edit")?.unwrap_or_default(),
            documents: row.get("documents")?,
            passages: sum("passages")?,
            words: sum("words")?,
        })
    }
}

impl TopicMember {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            user_id: row.get("user_id")?,
            name: row.get("name")?,
            email: row.get("email")?,
            can_edit: row.get("can_edit")?,
        })
    }
}

impl Document {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            bytes: row.get("bytes")?,
            passages: row.get("passages")?,
            created_at: row.get("created_at")?,
            embedded: row.get("embedded")?,
            failed: row.get::<Option<bool>>("failed")?.unwrap_or_default(),
        })
    }
}

impl FoundPassage {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            topic: row.get("topic_key")?,
            document_id: row.get("document_id")?,
            document: row.get("name")?,
            title: row.get("title")?,
            line: row.get("first_line")?,
            text: row.get("content")?,
        })
    }
}

impl Store {
    /// The topics a user may read. This is the only place that decides it. The topics of a project are for all who see
    /// it: its teams, and whoever has a role of PM² in it, its programme, its portfolio or the organisation.
    pub async fn topics(&self, user: Uuid, admin: bool) -> Result<Vec<Topic>> {
        const READABLE: &str = "WHERE t.everyone = $2 OR m.user_id IS NOT NULL OR EXISTS (
                 SELECT 1 FROM project_topics pt JOIN project_teams pe ON pe.project_id = pt.project_id
                 JOIN team_members tm ON tm.team_id = pe.team_id
                 WHERE pt.topic_id = t.id AND tm.user_id = $1)
             OR EXISTS (
                 SELECT 1 FROM project_topics pt LEFT JOIN units p ON p.id = pt.project_id
                 LEFT JOIN units a ON a.id = p.parent_id
                 JOIN unit_roles r ON r.unit_id IN (pt.project_id, a.id, a.parent_id, $3)
                 WHERE pt.topic_id = t.id AND r.user_id = $1)";
        let (condition, values) =
            if admin { ("", values![user]) } else { (READABLE, values![user, true, ORGANISATION]) };
        let sql = format!(
            "SELECT t.id, t.topic_key, t.name, t.description, t.language, t.everyone, t.version, t.updated_at,
                 m.can_edit,
                 (SELECT count(*) FROM documents d WHERE d.topic_id = t.id) AS documents,
                 (SELECT CAST(coalesce(sum(d.passages), 0) AS {{double}}) FROM documents d
                  WHERE d.topic_id = t.id) AS passages,
                 (SELECT CAST(coalesce(sum(d.words), 0) AS {{double}}) FROM documents d
                  WHERE d.topic_id = t.id) AS words
             FROM topics t LEFT JOIN topic_members m ON m.topic_id = t.id AND m.user_id = $1
             {condition} ORDER BY lower(t.name), t.id"
        );
        let mut topics = all(self.db.query(&sql, values).await?, Topic::read)?;
        topics.iter_mut().for_each(|topic| topic.can_edit |= admin);
        Ok(topics)
    }

    pub async fn create_topic(&self, key: &str, draft: &TopicDraft, language: Language) -> ApiResult<()> {
        const SQL: &str = "INSERT INTO topics (id, topic_key, name, description, language, everyone)
                           VALUES ($1, $2, $3, $4, $5, $6)";
        let TopicDraft { name, description, everyone } = draft;
        let values = values![Uuid::new_v4(), key, name, description, language, everyone];
        self.db.execute(SQL, values).await.map_err(name_taken)?;
        Ok(())
    }

    /// Saves over `version` only, as for profiles.
    pub async fn update_topic(&self, id: Uuid, version: i64, draft: &TopicDraft) -> ApiResult<()> {
        const SQL: &str =
            "UPDATE topics SET name = $3, description = $4, everyone = $5, version = version + 1,
                               updated_at = {now}
                           WHERE id = $1 AND version = $2";
        let TopicDraft { name, description, everyone } = draft;
        let changed = self.db.execute(SQL, values![id, version, name, description, everyone]).await;
        current(changed.map_err(name_taken)?)
    }

    pub async fn delete_topic(&self, id: Uuid) -> ApiResult<()> {
        found(self.db.execute("DELETE FROM topics WHERE id = $1", values![id]).await?)
    }

    pub async fn topic_members(&self, topic: Uuid) -> Result<Vec<TopicMember>> {
        const SQL: &str = "SELECT m.user_id, u.name, u.email, m.can_edit
                           FROM topic_members m JOIN users u ON u.id = m.user_id
                           WHERE m.topic_id = $1 ORDER BY lower(u.name), u.id";
        all(self.db.query(SQL, values![topic]).await?, TopicMember::read)
    }

    pub async fn set_topic_member(&self, topic: Uuid, user: Uuid, can_edit: bool) -> Result<()> {
        const UPDATE: &str = "UPDATE topic_members SET can_edit = $3 WHERE topic_id = $1 AND user_id = $2";
        const INSERT: &str = "INSERT INTO topic_members (topic_id, user_id, can_edit) VALUES ($1, $2, $3)";
        let values = values![topic, user, can_edit];
        if self.db.execute(UPDATE, values.clone()).await? > 0 {
            return Ok(());
        }
        match self.db.execute(INSERT, values.clone()).await {
            // Another request has just added the user.
            Err(error) if error.is_unique_violation() => self.db.execute(UPDATE, values).await?,
            added => added?,
        };
        Ok(())
    }

    pub async fn delete_topic_member(&self, topic: Uuid, user: Uuid) -> ApiResult<()> {
        const SQL: &str = "DELETE FROM topic_members WHERE topic_id = $1 AND user_id = $2";
        found(self.db.execute(SQL, values![topic, user]).await?)
    }

    /// Project, key and name of all topics that belong to projects.
    pub async fn project_topics(&self) -> Result<Vec<(Uuid, String, String)>> {
        const SQL: &str = "SELECT p.project_id, t.topic_key, t.name
                           FROM project_topics p JOIN topics t ON t.id = p.topic_id
                           ORDER BY lower(t.name), t.id";
        let rows = self.db.query(SQL, vec![]).await?;
        all(rows, |row| Ok((row.get("project_id")?, row.get("topic_key")?, row.get("name")?)))
    }

    pub async fn add_project_topic(&self, project: Uuid, topic: Uuid) -> Result<()> {
        const SQL: &str = "INSERT INTO project_topics (project_id, topic_id) VALUES ($1, $2)";
        match self.db.execute(SQL, values![project, topic]).await {
            Err(error) if !error.is_unique_violation() => Err(error.into()),
            _ => Ok(()),
        }
    }

    pub async fn delete_project_topic(&self, project: Uuid, topic: Uuid) -> ApiResult<()> {
        const SQL: &str = "DELETE FROM project_topics WHERE project_id = $1 AND topic_id = $2";
        found(self.db.execute(SQL, values![project, topic]).await?)
    }

    /// `model` is the embedding model in use.
    pub async fn documents(&self, topic: Uuid, model: &str) -> Result<Vec<Document>> {
        const SQL: &str = "SELECT d.id, d.name, d.bytes, d.passages, d.created_at, e.failed,
                               CASE WHEN e.vectors IS NULL THEN 0 ELSE 1 END AS embedded
                           FROM documents d LEFT JOIN embeddings e ON e.document_id = d.id AND e.model = $2
                           WHERE d.topic_id = $1 ORDER BY lower(d.name), d.id";
        all(self.db.query(SQL, values![topic, model]).await?, Document::read)
    }

    /// Adds a document and returns its id.
    pub async fn add_document(
        &self,
        topic: &Topic,
        name: &str,
        content: Vec<u8>,
        passages: &[Passage],
        replaces: Replaces,
    ) -> ApiResult<Uuid> {
        const DOCUMENT: &str = "INSERT INTO documents (id, topic_id, name, content, bytes, passages, words)
                                VALUES ($1, $2, $3, $4, $5, $6, $7)";
        const PASSAGE: &str = "INSERT INTO passages (document_id, position, title, first_line, content)
                               VALUES ($1, $2, $3, $4, $5)";
        const WORD: &str = "INSERT INTO document_words (word, document_id, places) VALUES ($1, $2, $3)";
        let id = Uuid::new_v4();
        // Also by its title a passage can be found.
        let words_of = |passage: &Passage| {
            [words::words(&passage.title, topic.language), words::words(&passage.text, topic.language)]
                .concat()
        };
        let words: Vec<_> = passages.iter().map(words_of).collect();
        let bytes = i64::try_from(content.len())?;
        let passage_count = i64::try_from(passages.len())?;
        let word_count = i64::try_from(words.iter().map(Vec::len).sum::<usize>())?;
        let mut transaction = self.db.begin().await?;
        const SAME_NAME: &str = "DELETE FROM documents WHERE topic_id = $1 AND name = $2";
        match replaces {
            Replaces::Any => {
                transaction.execute(SAME_NAME, values![topic.id, name]).await?;
            }
            Replaces::Nothing => {}
            Replaces::Document(known) => {
                let sql = format!("{SAME_NAME} AND id = $3");
                current(transaction.execute(&sql, values![topic.id, name, known]).await?)?;
            }
        }
        let added = transaction
            .execute(DOCUMENT, values![id, topic.id, name, content, bytes, passage_count, word_count])
            .await;
        added.map_err(|error| match (name_taken(error), replaces) {
            (ApiError::NameTaken, Replaces::Nothing | Replaces::Document(_)) => ApiError::Outdated,
            (error, _) => error,
        })?;
        for (position, passage) in (0i64..).zip(passages) {
            let line = i64::from(passage.line);
            transaction.execute(PASSAGE, values![id, position, passage.title, line, passage.text]).await?;
        }
        let mut places: HashMap<i64, Vec<u8>> = HashMap::new();
        for (position, words) in (0i32..).zip(&words) {
            let total = i32::try_from(words.len())?;
            for (word, count) in words::count(words) {
                let place = [position, count, total].into_iter().flat_map(i32::to_le_bytes);
                places.entry(word).or_default().extend(place);
            }
        }
        for (word, places) in places {
            transaction.execute(WORD, values![word, id, places]).await?;
        }
        transaction.commit().await?;
        Ok(id)
    }

    /// Name and content.
    pub async fn document_content(&self, topic: Uuid, id: Uuid) -> Result<Option<(String, Vec<u8>)>> {
        const SQL: &str = "SELECT name, content FROM documents WHERE topic_id = $1 AND id = $2";
        let row = self.db.query_one(SQL, values![topic, id]).await?;
        row.map(|row| Ok((row.get("name")?, row.get("content")?))).transpose()
    }

    pub async fn delete_document(&self, topic: Uuid, id: Uuid) -> ApiResult<()> {
        const SQL: &str = "DELETE FROM documents WHERE topic_id = $1 AND id = $2";
        found(self.db.execute(SQL, values![topic, id]).await?)
    }

    // Search

    /// The passages of a topic that have a word.
    pub async fn passages_with(&self, topic: Uuid, word: i64) -> Result<Vec<WordHit>> {
        const SQL: &str = "SELECT w.document_id, w.places
                           FROM document_words w JOIN documents d ON d.id = w.document_id
                           WHERE w.word = $1 AND d.topic_id = $2";
        let mut hits = Vec::new();
        for row in self.db.query(SQL, values![word, topic]).await? {
            let (document_id, places): (Uuid, Vec<u8>) = (row.get("document_id")?, row.get("places")?);
            let (numbers, _) = places.as_chunks::<4>();
            let (places, _) = numbers.as_chunks::<3>();
            hits.extend(places.iter().map(|place| {
                let [number, count, total] = place.map(i32::from_le_bytes);
                WordHit { document_id, number, count, total }
            }));
        }
        Ok(hits)
    }

    /// None when the document was deleted in the meantime.
    pub async fn passage(&self, document: Uuid, number: i32) -> Result<Option<FoundPassage>> {
        const SQL: &str = "SELECT t.topic_key, p.document_id, d.name, p.title, p.first_line, p.content
             FROM passages p JOIN documents d ON d.id = p.document_id JOIN topics t ON t.id = d.topic_id
             WHERE p.document_id = $1 AND p.position = $2";
        let row = self.db.query_one(SQL, values![document, i64::from(number)]).await?;
        Ok(row.as_ref().map(FoundPassage::read).transpose()?)
    }

    // Vectors

    /// A document that has no vectors of `model` yet. No other server gets it while the claim is renewed.
    pub async fn claim_document(&self, model: &str) -> Result<Option<Uuid>> {
        // Those that failed before come last.
        const WAITING: &str =
            "SELECT d.id, e.model FROM documents d LEFT JOIN embeddings e ON e.document_id = d.id AND e.model = $1
             WHERE e.document_id IS NULL OR (e.vectors IS NULL AND e.claimed_until < {now})
             ORDER BY CASE WHEN e.document_id IS NULL THEN 0 ELSE 1 END, e.claimed_until, d.created_at, d.id
             OFFSET 0 ROWS FETCH NEXT 1 ROWS ONLY";
        const AGAIN: &str = "UPDATE embeddings SET claimed_until = $3
                             WHERE document_id = $1 AND model = $2 AND vectors IS NULL AND claimed_until < {now}";
        const FIRST: &str = "INSERT INTO embeddings (document_id, model, claimed_until, failed)
                             SELECT id, $2, $3, $4 FROM documents WHERE id = $1";
        let Some(row) = self.db.query_one(WAITING, values![model]).await? else { return Ok(None) };
        let id: Uuid = row.get("id")?;
        let until = Utc::now() + CLAIM;
        let claimed = if row.get::<Option<String>>("model")?.is_some() {
            self.db.execute(AGAIN, values![id, model, until]).await?
        } else {
            match self.db.execute(FIRST, values![id, model, until, false]).await {
                Err(error) if error.is_unique_violation() => 0,
                inserted => inserted?,
            }
        };
        // Otherwise another server was faster, or the document is gone.
        Ok((claimed > 0).then_some(id))
    }

    pub async fn renew_claim(&self, document: Uuid, model: &str) -> Result<()> {
        self.set_claim(document, model, Utc::now() + CLAIM, false).await
    }

    pub async fn give_up_claim(&self, document: Uuid, model: &str) -> Result<()> {
        self.set_claim(document, model, Utc::now() + RETRY, true).await
    }

    async fn set_claim(&self, document: Uuid, model: &str, until: DateTime<Utc>, failed: bool) -> Result<()> {
        const SQL: &str = "UPDATE embeddings SET claimed_until = $3, failed = $4
                           WHERE document_id = $1 AND model = $2 AND vectors IS NULL";
        self.db.execute(SQL, values![document, model, until, failed]).await?;
        Ok(())
    }

    /// Title and text of all passages.
    pub async fn passage_texts(&self, document: Uuid) -> Result<Vec<(String, String)>> {
        const SQL: &str = "SELECT title, content FROM passages WHERE document_id = $1 ORDER BY position";
        all(self.db.query(SQL, values![document]).await?, |row| Ok((row.get("title")?, row.get("content")?)))
    }

    pub async fn save_vectors(&self, document: Uuid, model: &str, vectors: &[Vec<f32>]) -> Result<()> {
        const SQL: &str =
            "UPDATE embeddings SET vectors = $3, failed = $4 WHERE document_id = $1 AND model = $2";
        let bytes: Vec<u8> = vectors.iter().flatten().flat_map(|value| value.to_le_bytes()).collect();
        self.db.execute(SQL, values![document, model, bytes, false]).await?;
        Ok(())
    }

    /// The vectors of all passages of a document.
    pub async fn vectors(&self, document: Uuid, model: &str) -> Result<Vec<Vec<f32>>> {
        const SQL: &str =
            "SELECT e.vectors, d.passages FROM embeddings e JOIN documents d ON d.id = e.document_id
                           WHERE e.document_id = $1 AND e.model = $2 AND e.vectors IS NOT NULL";
        let row = self.db.query_one(SQL, values![document, model]).await?;
        let row = row.context("the document was deleted in the meantime")?;
        let (bytes, passages): (Vec<u8>, i64) = (row.get("vectors")?, row.get("passages")?);
        let size = bytes.len() / usize::try_from(passages)?.max(1);
        ensure!(size > 0 && size.is_multiple_of(4), "the stored vectors of {document} are damaged");
        let number = |bytes: &[u8; 4]| f32::from_le_bytes(*bytes);
        Ok(bytes.chunks_exact(size).map(|vector| vector.as_chunks().0.iter().map(number).collect()).collect())
    }

    /// All topics with those of their documents that have vectors, in a fixed order.
    pub async fn embedded_documents(&self, model: &str) -> Result<HashMap<Uuid, Vec<Uuid>>> {
        const SQL: &str = "SELECT d.topic_id, d.id FROM documents d JOIN embeddings e ON e.document_id = d.id
                           WHERE e.model = $1 AND e.vectors IS NOT NULL ORDER BY d.created_at, d.id";
        let topics: Vec<Uuid> =
            all(self.db.query("SELECT id FROM topics", vec![]).await?, |row| row.get("id"))?;
        let rows = all(self.db.query(SQL, values![model]).await?, |row| {
            Ok((row.get::<Uuid>("topic_id")?, row.get::<Uuid>("id")?))
        })?;
        let mut documents: HashMap<_, _> = topics.into_iter().map(|topic| (topic, Vec::new())).collect();
        for (topic, document) in rows {
            documents.entry(topic).or_insert_with(Vec::new).push(document);
        }
        Ok(documents)
    }
}
