//! Knowledge topics of a server: which there are for the user, and searching in those a tool names.

use crate::{Answer, Server, request};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Topic {
    /// Names the topic in [`search`]. It stays when the name changes.
    pub key: String,
    pub name: String,
    pub description: String,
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
        let body = json!({ "key": "tax", "name": "Tax", "description": "", "added": "later" });
        assert_eq!(read::<Topic>(Answer { status: 200, body }).unwrap().key, "tax");
    }
}
