//! Vectors of texts from an embedding model behind an OpenAI-compatible interface, such as LM Studio, Lemonade,
//! Ollama or a cloud provider.

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use url::Url;

#[derive(Clone, Copy)]
pub enum Purpose {
    /// Text that is to be found.
    Document,
    /// Text to find others with.
    Query,
}

pub struct Embedder {
    client: reqwest::Client,
    endpoint: String,
    pub model: String,
    api_key: String,
}

impl Embedder {
    pub fn new(url: &Url, model: &str, api_key: &str) -> Result<Self> {
        let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(5)).build()?;
        let endpoint = format!("{}/embeddings", url.as_str().trim_end_matches('/'));
        Ok(Self { client, endpoint, model: model.into(), api_key: api_key.into() })
    }

    /// One vector for each text, all of the same length.
    pub async fn embed(
        &self,
        texts: &[String],
        purpose: Purpose,
        patience: Duration,
    ) -> Result<Vec<Vec<f32>>> {
        #[derive(Deserialize)]
        struct Item {
            index: usize,
            embedding: Vec<f32>,
        }
        #[derive(Deserialize)]
        struct Answer {
            data: Vec<Item>,
        }
        let prefix = prefix(&self.model, purpose);
        let input: Vec<_> = texts.iter().map(|text| format!("{prefix}{text}")).collect();
        let mut request = self
            .client
            .post(&self.endpoint)
            .timeout(patience)
            .json(&json!({ "model": self.model, "input": input, "encoding_format": "float" }));
        if !self.api_key.is_empty() {
            request = request.bearer_auth(&self.api_key);
        }
        let answer = request.send().await.context("could not reach the embedding model")?;
        let answer = answer.error_for_status().context("the embedding model refused the texts")?;
        let mut data = answer.json::<Answer>().await.context("this is no answer of an embedding model")?.data;
        data.sort_by_key(|item| item.index);
        let size = data.first().map_or(0, |item| item.embedding.len());
        ensure!(
            size > 0
                && data.len() == texts.len()
                && data.iter().all(|item| {
                    item.embedding.len() == size && item.embedding.iter().all(|value| value.is_finite())
                }),
            "the embedding model returned unusable vectors"
        );
        Ok(data.into_iter().map(|item| item.embedding).collect())
    }
}

/// Some models were trained with a word in front of the text that says what it is for.
fn prefix(model: &str, purpose: Purpose) -> &'static str {
    let model = model.to_lowercase();
    match purpose {
        Purpose::Document if model.contains("nomic-embed-text") => "search_document: ",
        Purpose::Query if model.contains("nomic-embed-text") => "search_query: ",
        Purpose::Document if model.contains("multilingual-e5") => "passage: ",
        Purpose::Query if model.contains("multilingual-e5") => "query: ",
        _ => "",
    }
}
