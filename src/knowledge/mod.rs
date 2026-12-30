//! Knowledge for the persuader tools: documents in topics that are searched one by one or together.
//!
//! A search ranks by keywords and, with an embedding model, also by meaning. Keywords find names and numbers
//! at once; a new document is found by its meaning as soon as one of the servers has computed its vectors and
//! each server has copied them into its vector database, which takes some seconds.

mod api;
mod embeddings;
mod index;
pub mod text;
pub mod words;

pub use api::router;
pub use text::Passage;

use crate::{
    config::Options,
    store::{FoundPassage, Hit, Store, Topic},
};
use anyhow::Result;
use embeddings::{Embedder, Purpose};
use index::Index;
use serde::Serialize;
use std::{collections::HashMap, time::Duration};
use tokio::sync::Notify;
use uuid::Uuid;

/// How often a server looks for what others have changed.
const INTERVAL: Duration = Duration::from_secs(10);
/// Texts sent to the embedding model at once.
const BATCH: usize = 32;
/// Without a graphics card a batch can take long. Shorter than the claim of a document.
const BATCH_PATIENCE: Duration = Duration::from_secs(240);
/// Then the search goes on with keywords alone.
const QUERY_PATIENCE: Duration = Duration::from_secs(10);

pub struct Knowledge {
    store: Store,
    /// Without an embedding model there are only keywords.
    semantic: Option<(Embedder, Index)>,
    changed: Notify,
}

#[derive(Debug, Serialize)]
pub struct Found {
    /// Whether the search was also by meaning.
    pub semantic: bool,
    /// Best first.
    pub passages: Vec<Match>,
}

#[derive(Debug, Serialize)]
pub struct Match {
    #[serde(flatten)]
    pub passage: FoundPassage,
    /// How close the meaning is, at most 1. Null when only keywords found it.
    pub similarity: Option<f32>,
}

impl Knowledge {
    pub fn new(store: Store, options: &Options) -> Result<Self> {
        let semantic = match &options.embedding_url {
            Some(url) => {
                let embedder = Embedder::new(url, &options.embedding_model, &options.embedding_api_key)?;
                let index = Index::new(&options.data_dir, &embedder.model);
                Some((embedder, index))
            }
            None => None,
        };
        Ok(Self { store, semantic, changed: Notify::new() })
    }

    /// The embedding model, empty without one.
    fn model(&self) -> &str {
        self.semantic.as_ref().map_or("", |(embedder, _)| &embedder.model)
    }

    /// Computes missing vectors and keeps the vector database up to date, for as long as the server runs.
    pub async fn run(&self) {
        if self.semantic.is_none() {
            tracing::info!("no embedding model: knowledge is searched by keywords only");
            return;
        }
        loop {
            if let Err(error) = self.update().await {
                tracing::warn!("could not update the vectors: {error:#}");
            }
            let _ = tokio::time::timeout(INTERVAL, self.changed.notified()).await;
        }
    }

    pub async fn update(&self) -> Result<()> {
        let Some((embedder, index)) = &self.semantic else { return Ok(()) };
        loop {
            index.sync(&self.store).await?;
            let Some(document) = self.store.claim_document(&embedder.model).await? else { return Ok(()) };
            if let Err(error) = self.embed(embedder, document).await {
                self.store.give_up_claim(document, &embedder.model).await?;
                return Err(error);
            }
        }
    }

    async fn embed(&self, embedder: &Embedder, document: Uuid) -> Result<()> {
        let texts = self.store.passage_texts(document).await?;
        let texts: Vec<_> = texts.into_iter().map(|(title, text)| format!("{title}\n{text}")).collect();
        let mut vectors = Vec::with_capacity(texts.len());
        for batch in texts.chunks(BATCH) {
            self.store.renew_claim(document, &embedder.model).await?;
            vectors.extend(embedder.embed(batch, Purpose::Document, BATCH_PATIENCE).await?);
        }
        self.store.save_vectors(document, &embedder.model, &vectors).await
    }

    /// Searches topics that the caller may read.
    pub async fn search(&self, topics: &[Topic], query: &str, limit: usize) -> Result<Found> {
        // More than needed, because the two rankings are joined.
        let candidates = limit * 3;
        let mut by_words = Vec::new();
        for topic in topics {
            let mut hits = Vec::new();
            for word in words::count(&words::words(query, topic.language)).into_keys() {
                hits.push(self.store.passages_with(topic.id, word).await?);
            }
            by_words.extend(words::rank(&hits, topic.passages, topic.words, candidates));
        }
        by_words.sort_by(|a, b| b.score.total_cmp(&a.score));
        by_words.truncate(candidates);

        let by_meaning = match &self.semantic {
            Some((embedder, index)) => {
                let search = async {
                    let query = [query.to_owned()];
                    let mut vectors = embedder.embed(&query, Purpose::Query, QUERY_PATIENCE).await?;
                    let topics: Vec<_> = topics.iter().map(|topic| topic.id).collect();
                    index.search(&topics, vectors.remove(0), candidates).await
                };
                search.await.inspect_err(|error| tracing::warn!("searching by keywords only: {error:#}")).ok()
            }
            None => None,
        };
        let semantic = by_meaning.is_some();
        let by_meaning = by_meaning.unwrap_or_default();
        let similarity: HashMap<_, _> =
            by_meaning.iter().map(|hit| ((hit.document, hit.number), hit.score)).collect();

        let mut passages = Vec::new();
        for (document, number) in join([&by_words, &by_meaning]) {
            if passages.len() == limit {
                break;
            }
            // The vector database may still have what was deleted.
            if let Some(passage) = self.store.passage(document, number).await? {
                passages.push(Match { passage, similarity: similarity.get(&(document, number)).copied() });
            }
        }
        Ok(Found { semantic, passages })
    }
}

/// Joins rankings whose scores cannot be compared by the places in them (reciprocal rank fusion).
fn join(rankings: [&[Hit]; 2]) -> Vec<(Uuid, i32)> {
    let mut scores: HashMap<(Uuid, i32), f32> = HashMap::new();
    for ranking in rankings {
        for (place, hit) in ranking.iter().enumerate() {
            *scores.entry((hit.document, hit.number)).or_default() += 1.0 / (60.0 + place as f32);
        }
    }
    let mut joined: Vec<_> = scores.into_iter().collect();
    joined.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    joined.into_iter().map(|(passage, _)| passage).collect()
}

/// What clients call a topic: `Tax rules in Europe` becomes `tax-rules-in-europe`.
pub fn topic_key(name: &str) -> String {
    let name = name.to_lowercase();
    let name = name.replace('ä', "ae").replace('ö', "oe").replace('ü', "ue").replace('ß', "ss");
    let words: Vec<_> =
        name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect();
    words.join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_can_be_written_in_an_address() {
        assert_eq!(topic_key("Tax rules in Europe"), "tax-rules-in-europe");
        assert_eq!(topic_key(" Größe & Maße (2026) "), "groesse-masse-2026");
        assert_eq!(topic_key("tax-rules-in-europe"), "tax-rules-in-europe");
        assert_eq!(topic_key("…"), "");
    }

    #[test]
    fn what_both_rankings_have_comes_first() {
        let hit = |number| Hit { document: Uuid::nil(), number, score: 1.0 };
        let joined = join([&[hit(1), hit(2)], &[hit(3), hit(2)]]);
        assert_eq!(joined.iter().map(|(_, number)| *number).collect::<Vec<_>>(), [2, 1, 3]);
    }
}
