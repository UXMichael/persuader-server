//! Topics, their documents and what is needed to search them.

use super::{Store, found, name_taken};
use crate::{
    error::{ApiError, ApiResult},
    knowledge::{Passage, words},
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, Type};
use std::collections::HashMap;
use uuid::Uuid;

/// A server that has not finished a document by then is taken for dead.
const CLAIM: Duration = Duration::minutes(5);
const RETRY: Duration = Duration::minutes(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Language {
    German,
    English,
    Other,
}

/// A topic as one user sees it.
#[derive(Debug, Clone, Serialize, FromRow)]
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

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct TopicMember {
    pub user_id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub can_edit: bool,
}

#[derive(Debug, Clone, Serialize, FromRow)]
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
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct FoundPassage {
    /// Key of the topic.
    pub topic: String,
    pub document_id: Uuid,
    pub document: String,
    pub title: String,
    pub line: i32,
    pub text: String,
}

impl Store {
    /// The topics a user may read. This is the only place that decides it.
    pub async fn topics(&self, user: Uuid, admin: bool) -> Result<Vec<Topic>> {
        Ok(sqlx::query_as(
            "SELECT t.id, t.topic_key AS key, t.name, t.description, t.language, t.everyone, t.version, t.updated_at,
                 CASE WHEN $2 THEN true ELSE coalesce(m.can_edit, false) END AS can_edit,
                 (SELECT count(*) FROM documents d WHERE d.topic_id = t.id) AS documents,
                 (SELECT CAST(coalesce(sum(d.passages), 0) AS bigint) FROM documents d WHERE d.topic_id = t.id)
                     AS passages,
                 (SELECT CAST(coalesce(sum(d.words), 0) AS bigint) FROM documents d WHERE d.topic_id = t.id)
                     AS words
             FROM topics t LEFT JOIN topic_members m ON m.topic_id = t.id AND m.user_id = $1
             WHERE $2 OR t.everyone OR m.user_id IS NOT NULL OR EXISTS (
                 SELECT 1 FROM project_topics pt JOIN project_teams pe ON pe.project_id = pt.project_id
                 JOIN team_members tm ON tm.team_id = pe.team_id
                 WHERE pt.topic_id = t.id AND tm.user_id = $1)
             ORDER BY lower(t.name), t.id",
        )
        .bind(user)
        .bind(admin)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn create_topic(&self, key: &str, draft: &TopicDraft, language: Language) -> ApiResult<()> {
        sqlx::query(
            "INSERT INTO topics (id, topic_key, name, description, language, everyone) VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(Uuid::new_v4())
        .bind(key)
        .bind(&draft.name)
        .bind(&draft.description)
        .bind(language)
        .bind(draft.everyone)
        .execute(&self.pool)
        .await
        .map_err(name_taken)?;
        Ok(())
    }

    /// Saves over `version` only, as for profiles.
    pub async fn update_topic(&self, id: Uuid, version: i64, draft: &TopicDraft) -> ApiResult<()> {
        let result = sqlx::query(
            "UPDATE topics SET name = $3, description = $4, everyone = $5, version = version + 1,
                 updated_at = now()
             WHERE id = $1 AND version = $2",
        )
        .bind(id)
        .bind(version)
        .bind(&draft.name)
        .bind(&draft.description)
        .bind(draft.everyone)
        .execute(&self.pool)
        .await
        .map_err(name_taken)?;
        if result.rows_affected() == 0 { Err(ApiError::Outdated) } else { Ok(()) }
    }

    pub async fn delete_topic(&self, id: Uuid) -> ApiResult<()> {
        let result = sqlx::query("DELETE FROM topics WHERE id = $1").bind(id).execute(&self.pool).await?;
        found(result.rows_affected())
    }

    pub async fn topic_members(&self, topic: Uuid) -> Result<Vec<TopicMember>> {
        Ok(sqlx::query_as(
            "SELECT m.user_id, u.name, u.email, m.can_edit FROM topic_members m JOIN users u ON u.id = m.user_id
             WHERE m.topic_id = $1 ORDER BY lower(u.name), u.id",
        )
        .bind(topic)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn set_topic_member(&self, topic: Uuid, user: Uuid, can_edit: bool) -> Result<()> {
        sqlx::query(
            "INSERT INTO topic_members (topic_id, user_id, can_edit) VALUES ($1, $2, $3)
             ON CONFLICT (topic_id, user_id) DO UPDATE SET can_edit = $3",
        )
        .bind(topic)
        .bind(user)
        .bind(can_edit)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn delete_topic_member(&self, topic: Uuid, user: Uuid) -> ApiResult<()> {
        let result = sqlx::query("DELETE FROM topic_members WHERE topic_id = $1 AND user_id = $2")
            .bind(topic)
            .bind(user)
            .execute(&self.pool)
            .await?;
        found(result.rows_affected())
    }

    /// Project, key and name of all topics that belong to projects.
    pub async fn project_topics(&self) -> Result<Vec<(Uuid, String, String)>> {
        Ok(sqlx::query_as(
            "SELECT p.project_id, t.topic_key, t.name FROM project_topics p JOIN topics t ON t.id = p.topic_id
             ORDER BY lower(t.name), t.id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn add_project_topic(&self, project: Uuid, topic: Uuid) -> Result<()> {
        sqlx::query(
            "INSERT INTO project_topics (project_id, topic_id) VALUES ($1, $2)
             ON CONFLICT (project_id, topic_id) DO NOTHING",
        )
        .bind(project)
        .bind(topic)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn delete_project_topic(&self, project: Uuid, topic: Uuid) -> ApiResult<()> {
        let result = sqlx::query("DELETE FROM project_topics WHERE project_id = $1 AND topic_id = $2")
            .bind(project)
            .bind(topic)
            .execute(&self.pool)
            .await?;
        found(result.rows_affected())
    }

    /// `model` is the embedding model in use.
    pub async fn documents(&self, topic: Uuid, model: &str) -> Result<Vec<Document>> {
        Ok(sqlx::query_as(
            "SELECT d.id, d.name, d.bytes, d.passages, d.created_at,
                 CASE WHEN e.vectors IS NULL THEN false ELSE true END AS embedded,
                 coalesce(e.failed, false) AS failed
             FROM documents d LEFT JOIN embeddings e ON e.document_id = d.id AND e.model = $2
             WHERE d.topic_id = $1 ORDER BY lower(d.name), d.id",
        )
        .bind(topic)
        .bind(model)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Adds a document. One with the same name is replaced.
    pub async fn add_document(
        &self,
        topic: &Topic,
        name: &str,
        content: &[u8],
        passages: &[Passage],
    ) -> ApiResult<()> {
        let id = Uuid::new_v4();
        // Also by its title a passage can be found.
        let words_of = |passage: &Passage| {
            [words::words(&passage.title, topic.language), words::words(&passage.text, topic.language)]
                .concat()
        };
        let words: Vec<_> = passages.iter().map(words_of).collect();
        let mut transaction = self.pool.begin().await?;
        sqlx::query("DELETE FROM documents WHERE topic_id = $1 AND name = $2")
            .bind(topic.id)
            .bind(name)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "INSERT INTO documents (id, topic_id, name, content, bytes, passages, words)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(id)
        .bind(topic.id)
        .bind(name)
        .bind(content)
        .bind(i64::try_from(content.len())?)
        .bind(i64::try_from(passages.len())?)
        .bind(i64::try_from(words.iter().map(Vec::len).sum::<usize>())?)
        .execute(&mut *transaction)
        .await
        .map_err(name_taken)?;
        for (position, passage) in (0i32..).zip(passages) {
            sqlx::query(
                "INSERT INTO passages (document_id, position, title, first_line, content)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(id)
            .bind(position)
            .bind(&passage.title)
            .bind(passage.line)
            .bind(&passage.text)
            .execute(&mut *transaction)
            .await?;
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
            sqlx::query("INSERT INTO document_words (word, document_id, places) VALUES ($1, $2, $3)")
                .bind(word)
                .bind(id)
                .bind(places)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Name and content.
    pub async fn document_content(&self, topic: Uuid, id: Uuid) -> Result<Option<(String, Vec<u8>)>> {
        Ok(sqlx::query_as("SELECT name, content FROM documents WHERE topic_id = $1 AND id = $2")
            .bind(topic)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn delete_document(&self, topic: Uuid, id: Uuid) -> ApiResult<()> {
        let result = sqlx::query("DELETE FROM documents WHERE topic_id = $1 AND id = $2")
            .bind(topic)
            .bind(id)
            .execute(&self.pool)
            .await?;
        found(result.rows_affected())
    }

    // Search

    /// The passages of a topic that have a word.
    pub async fn passages_with(&self, topic: Uuid, word: i64) -> Result<Vec<WordHit>> {
        let rows: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(
            "SELECT w.document_id, w.places FROM document_words w JOIN documents d ON d.id = w.document_id
             WHERE w.word = $1 AND d.topic_id = $2",
        )
        .bind(word)
        .bind(topic)
        .fetch_all(&self.pool)
        .await?;
        let mut hits = Vec::new();
        for (document_id, places) in rows {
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
        Ok(sqlx::query_as(
            "SELECT t.topic_key AS topic, d.id AS document_id, d.name AS document, p.title, p.first_line AS line, p.content AS text
             FROM passages p JOIN documents d ON d.id = p.document_id JOIN topics t ON t.id = d.topic_id
             WHERE p.document_id = $1 AND p.position = $2",
        )
        .bind(document)
        .bind(number)
        .fetch_optional(&self.pool)
        .await?)
    }

    // Vectors

    /// A document that has no vectors of `model` yet. No other server gets it while the claim is renewed.
    pub async fn claim_document(&self, model: &str) -> Result<Option<Uuid>> {
        let waiting: Option<Uuid> = sqlx::query_scalar(
            "SELECT d.id FROM documents d LEFT JOIN embeddings e ON e.document_id = d.id AND e.model = $1
             WHERE e.document_id IS NULL OR (e.vectors IS NULL AND e.claimed_until < now())
             ORDER BY CASE WHEN e.document_id IS NULL THEN 0 ELSE 1 END, e.claimed_until, d.created_at LIMIT 1",
        )
        .bind(model)
        .fetch_optional(&self.pool)
        .await?;
        let Some(id) = waiting else { return Ok(None) };
        // Another server may have been faster, or the document is gone. Then nothing is returned.
        Ok(sqlx::query_scalar(
            "INSERT INTO embeddings (document_id, model, claimed_until)
             SELECT id, $2, $3 FROM documents WHERE id = $1
             ON CONFLICT (document_id, model) DO UPDATE SET claimed_until = $3
                 WHERE embeddings.vectors IS NULL AND embeddings.claimed_until < now()
             RETURNING document_id",
        )
        .bind(id)
        .bind(model)
        .bind(Utc::now() + CLAIM)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn renew_claim(&self, document: Uuid, model: &str) -> Result<()> {
        self.set_claim(document, model, Utc::now() + CLAIM, false).await
    }

    pub async fn give_up_claim(&self, document: Uuid, model: &str) -> Result<()> {
        self.set_claim(document, model, Utc::now() + RETRY, true).await
    }

    async fn set_claim(&self, document: Uuid, model: &str, until: DateTime<Utc>, failed: bool) -> Result<()> {
        sqlx::query(
            "UPDATE embeddings SET claimed_until = $3, failed = $4
             WHERE document_id = $1 AND model = $2 AND vectors IS NULL",
        )
        .bind(document)
        .bind(model)
        .bind(until)
        .bind(failed)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Title and text of all passages.
    pub async fn passage_texts(&self, document: Uuid) -> Result<Vec<(String, String)>> {
        Ok(sqlx::query_as("SELECT title, content FROM passages WHERE document_id = $1 ORDER BY position")
            .bind(document)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn save_vectors(&self, document: Uuid, model: &str, vectors: &[Vec<f32>]) -> Result<()> {
        let bytes: Vec<u8> = vectors.iter().flatten().flat_map(|value| value.to_le_bytes()).collect();
        sqlx::query(
            "UPDATE embeddings SET vectors = $3, failed = false WHERE document_id = $1 AND model = $2",
        )
        .bind(document)
        .bind(model)
        .bind(bytes)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The vectors of all passages of a document.
    pub async fn vectors(&self, document: Uuid, model: &str) -> Result<Vec<Vec<f32>>> {
        let (bytes, passages): (Vec<u8>, i64) = sqlx::query_as(
            "SELECT e.vectors, d.passages FROM embeddings e JOIN documents d ON d.id = e.document_id
             WHERE e.document_id = $1 AND e.model = $2 AND e.vectors IS NOT NULL",
        )
        .bind(document)
        .bind(model)
        .fetch_optional(&self.pool)
        .await?
        .context("the document was deleted in the meantime")?;
        let size = bytes.len() / usize::try_from(passages)?.max(1);
        ensure!(size > 0 && size.is_multiple_of(4), "the stored vectors of {document} are damaged");
        let number = |bytes: &[u8; 4]| f32::from_le_bytes(*bytes);
        Ok(bytes.chunks_exact(size).map(|vector| vector.as_chunks().0.iter().map(number).collect()).collect())
    }

    /// All topics with those of their documents that have vectors, in a fixed order.
    pub async fn embedded_documents(&self, model: &str) -> Result<HashMap<Uuid, Vec<Uuid>>> {
        let topics: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM topics").fetch_all(&self.pool).await?;
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT d.topic_id, d.id FROM documents d JOIN embeddings e ON e.document_id = d.id
             WHERE e.model = $1 AND e.vectors IS NOT NULL ORDER BY d.created_at, d.id",
        )
        .bind(model)
        .fetch_all(&self.pool)
        .await?;
        let mut documents: HashMap<_, _> = topics.into_iter().map(|topic| (topic, Vec::new())).collect();
        for (topic, document) in rows {
            documents.entry(topic).or_insert_with(Vec::new).push(document);
        }
        Ok(documents)
    }
}
