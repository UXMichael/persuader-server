//! What a runner says to the server, see "Runners" in the README.

use crate::checkout::Repositories;
use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Utc};
use persuader_client::{Server, request};
use persuader_workflows::Record;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

/// Shorter than the lease of a run.
const TIMEOUT: Duration = Duration::from_secs(20);

/// Why a request had no success.
#[derive(Debug)]
pub enum Failure {
    /// The key or the token of the run is not valid any more.
    Lost,
    /// Worth another try.
    Unreachable(anyhow::Error),
    /// The server does not want this, and will not want it later.
    Refused(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lost => write!(formatter, "the server does not accept the key"),
            Self::Unreachable(error) => write!(formatter, "{error:#}"),
            Self::Refused(message) => write!(formatter, "{message}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Wanted {
    Run,
    Pause,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Approval,
    Permission,
}

/// An answer of the user.
#[derive(Debug, Clone, Deserialize)]
pub struct Answered {
    pub id: Uuid,
    pub kind: Kind,
    pub step: String,
    pub round: u32,
    pub answer: Value,
}

#[derive(Debug, Deserialize)]
pub struct Claimed {
    pub id: Uuid,
    pub token: String,
    pub lease_seconds: u64,
    pub project_id: Uuid,
    pub workflow_id: Uuid,
    pub workflow_version: i64,
    pub user_id: Uuid,
    pub user: String,
    pub task: String,
    pub plan: Value,
    pub revision: i64,
    pub records: Vec<Record>,
    pub started_at: DateTime<Utc>,
    pub answers: Vec<Answered>,
    /// That an earlier runner has pushed.
    #[serde(default)]
    pub branch: Option<String>,
}

impl Claimed {
    pub fn workflow_name(&self) -> String {
        let id = self.workflow_id.to_string();
        let all = self.plan["workflows"].as_array().into_iter().flatten();
        let name = all.filter(|workflow| workflow["id"] == id.as_str()).find_map(|it| it["name"].as_str());
        name.unwrap_or("run").to_owned()
    }
}

#[derive(Debug, Deserialize)]
pub struct Renewed {
    pub wanted: Wanted,
    pub answers: Vec<Answered>,
}

#[derive(Debug, Serialize)]
pub struct Question {
    pub id: Uuid,
    pub kind: Kind,
    pub step: String,
    pub round: u32,
    pub question: Value,
}

async fn send(server: &Server, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Failure> {
    let path = format!("/api/v1/runner/{path}");
    let sent = tokio::time::timeout(TIMEOUT, request(server, method, &path, body)).await;
    let answer = sent.map_err(|_| Failure::Unreachable(anyhow!("{} does not answer", server.url)))?;
    let answer = answer.map_err(Failure::Unreachable)?;
    match answer.status {
        200..300 => Ok(answer.body),
        401 => Err(Failure::Lost),
        status @ (408 | 429 | 500..) => {
            Err(Failure::Unreachable(anyhow!("{} answered with {status}", server.url)))
        }
        status => {
            let message = answer.body["message"].as_str().unwrap_or_default();
            Err(Failure::Refused(format!("the server answered with {status}: {message}")))
        }
    }
}

fn read<T: DeserializeOwned>(body: Value) -> Result<T, Failure> {
    let parsed = serde_json::from_value(body).context("the server speaks another version; update the runner");
    parsed.map_err(|error| Failure::Refused(format!("{error:#}")))
}

/// The next run; None when there is nothing to do.
pub async fn claim(url: &Url, key: &str, repositories: &Repositories) -> Result<Option<Claimed>, Failure> {
    let server = Server::new(url.clone(), Some(key.to_owned()), None);
    let names: HashMap<_, _> = repositories.iter().map(|(project, it)| (project, it.shown())).collect();
    let request = json!({ "version": env!("CARGO_PKG_VERSION"), "repositories": names });
    read(send(&server, "POST", "claim", Some(&request)).await?)
}

/// The way to the server for one run.
pub struct Desk(pub Server);

impl Desk {
    pub async fn save(&self, draft: &Value) -> Result<(), Failure> {
        send(&self.0, "PUT", "run", Some(draft)).await.map(drop)
    }

    /// Where the result is.
    pub async fn name_branch(&self, repository: &str, branch: &str) -> Result<(), Failure> {
        let body = json!({ "repository": repository, "branch": branch });
        send(&self.0, "PUT", "run/branch", Some(&body)).await.map(drop)
    }

    pub async fn renew(&self) -> Result<Renewed, Failure> {
        read(send(&self.0, "POST", "run/renew", None).await?)
    }

    pub async fn ask(&self, question: &Question) -> Result<(), Failure> {
        let question = json!(question);
        send(&self.0, "POST", "run/questions", Some(&question)).await.map(drop)
    }

    /// Its answer has arrived, or nobody waits for it any more.
    pub async fn drop_question(&self, id: Uuid) -> Result<(), Failure> {
        send(&self.0, "DELETE", &format!("run/questions/{id}"), None).await.map(drop)
    }

    /// Gives the run back; with a problem it does not go on by itself.
    pub async fn release(&self, problem: Option<&str>) -> Result<(), Failure> {
        let body = json!({ "problem": problem });
        send(&self.0, "POST", "run/release", Some(&body)).await.map(drop)
    }
}
