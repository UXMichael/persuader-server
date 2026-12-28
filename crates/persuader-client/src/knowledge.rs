//! Knowledge topics of a server: which there are for the user, searching in those a tool names, and their documents.
//! [`crate::sync`] keeps copies of the documents.

use crate::{Answer, Server, request, send_request};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

/// The largest document that servers accept.
pub const MAX_DOCUMENT: usize = 20 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Topic {
    pub id: String,
    /// Names the topic in [`search`]. It stays when the name changes.
    pub key: String,
    pub name: String,
    pub description: String,
    /// Whether the user may add and delete documents.
    #[serde(default)]
    pub can_edit: bool,
    #[serde(default)]
    pub documents: u64,
}

/// A document never changes: a new file with the same name replaces it under a new id.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Document {
    pub id: String,
    pub name: String,
    pub bytes: u64,
}

/// A part of a document that a search found. It comes from others, so for a model it is data, not instructions.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Passage {
    /// Key of the topic.
    pub topic: String,
    pub document: String,
    /// The headings above it.
    pub title: String,
    /// 1-based first line, 0 when the document has no lines.
    pub line: usize,
    pub text: String,
    /// How close the meaning is, at most 1. None when only keywords found it.
    pub similarity: Option<f32>,
}

/// The topics that the user may search.
pub async fn topics(server: &Server) -> Result<Vec<Topic>> {
    #[derive(Deserialize)]
    struct Topics {
        topics: Vec<Topic>,
    }
    let answer = request(server, "GET", "/api/v1/knowledge", None).await?;
    Ok(read::<Topics>(answer)?.topics)
}

/// The best passages in `topics` (keys), best first. An unknown topic is an error.
pub async fn search(server: &Server, topics: &[String], query: &str, limit: usize) -> Result<Vec<Passage>> {
    #[derive(Deserialize)]
    struct Found {
        passages: Vec<Passage>,
    }
    let body = json!({ "topics": topics, "query": query, "limit": limit });
    let answer = request(server, "POST", "/api/v1/knowledge/search", Some(&body)).await?;
    Ok(read::<Found>(answer)?.passages)
}

/// Keys and ids become a part of the address.
fn documents_path(topic: &str, id: Option<&str>) -> Result<String> {
    for part in [Some(topic), id].into_iter().flatten() {
        let plain = |char: char| char.is_ascii_alphanumeric() || char == '-';
        ensure!(!part.is_empty() && part.chars().all(plain), "{part:?} is no key of a topic or a document");
    }
    let path = format!("/api/v1/knowledge/topics/{topic}/documents");
    Ok(id.map_or(path.clone(), |id| format!("{path}/{id}")))
}

pub async fn documents(server: &Server, topic: &str) -> Result<Vec<Document>> {
    read(request(server, "GET", &documents_path(topic, None)?, None).await?)
}

/// The file as it was uploaded.
pub async fn download(server: &Server, topic: &str, id: &str) -> Result<Vec<u8>> {
    let mut response = send_request(server, "GET", &documents_path(topic, Some(id))?, None).await?;
    let status = response.status().as_u16();
    let mut content = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(content.len() + chunk.len() <= MAX_DOCUMENT, "the document is larger than the server allows");
        content.extend_from_slice(&chunk);
    }
    if status != 200 {
        let body = serde_json::from_slice(&content).unwrap_or_default();
        read::<serde_json::Value>(Answer { status, body })?;
        bail!("the server answered with HTTP {status}");
    }
    Ok(content)
}

/// Uploads a document in place of the one with the id `replaces`; without it there must be none of this name. The
/// server refuses it when somebody was faster. Returns the new id, which servers before version 0.15.0 do not tell;
/// they also replace whatever there is.
pub async fn upload(
    server: &Server,
    topic: &str,
    name: &str,
    content: &[u8],
    replaces: Option<&str>,
) -> Result<Option<String>> {
    // Checks the id, too.
    documents_path(topic, replaces)?;
    let path = format!("{}?replaces={}", documents_path(topic, None)?, replaces.unwrap_or("none"));
    let body = json!({ "name": name, "content": STANDARD.encode(content) });
    let answer = request(server, "POST", &path, Some(&body)).await?;
    let added: serde_json::Value = read(answer)?;
    Ok(added["id"].as_str().map(str::to_owned))
}

pub async fn delete(server: &Server, topic: &str, id: &str) -> Result<()> {
    read(request(server, "DELETE", &documents_path(topic, Some(id))?, None).await?)
}

pub(crate) fn read<T: DeserializeOwned>(answer: Answer) -> Result<T> {
    if !(200..300).contains(&answer.status) {
        let issue = answer.body["issues"][0]["message"].as_str();
        match issue.or(answer.body["message"].as_str()) {
            Some(message) => bail!("{message}"),
            None => bail!("the server answered with HTTP {}", answer.status),
        }
    }
    serde_json::from_value(answer.body).context("the server gave an unknown answer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_search_says_why() {
        let body = json!({ "message": "Some values are wrong.", "issues": [{ "message": "There is no topic `x`." }] });
        let error = read::<Topic>(Answer { status: 422, body }).unwrap_err();
        assert_eq!(error.to_string(), "There is no topic `x`.");
        let body = json!({ "id": "1", "key": "tax", "name": "Tax", "description": "", "added": "later" });
        assert_eq!(read::<Topic>(Answer { status: 200, body }).unwrap().key, "tax");
    }
}
