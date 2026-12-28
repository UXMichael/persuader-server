//! The interface below /api/v1/knowledge. Clients list the topics and search in those they name.

use super::{Found, text, topic_key};
use crate::{
    App,
    auth::{Active, Admin, Caller},
    error::{ApiError, ApiResult},
    store::{Document, Language, Replaces, Role, Topic, TopicDraft, TopicMember},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const MAX_DOCUMENT: usize = 20 << 20;
/// As Base64 in JSON. The desktop app sends its requests that way.
const MAX_UPLOAD: usize = MAX_DOCUMENT / 3 * 4 + (64 << 10);
const MAX_NAME: usize = 80;
const MAX_DESCRIPTION: usize = 500;
const MAX_DOCUMENT_NAME: usize = 255;
const MAX_QUERY: usize = 2_000;
const MAX_LIMIT: usize = 50;

pub fn router() -> Router<App> {
    let documents = post(add_document).layer(DefaultBodyLimit::max(MAX_UPLOAD)).get(documents);
    Router::new()
        .route("/api/v1/knowledge", get(topics))
        .route("/api/v1/knowledge/topics", post(create_topic))
        .route("/api/v1/knowledge/search", post(search))
        .route("/api/v1/knowledge/topics/{key}", get(topic).put(update_topic).delete(delete_topic))
        .route("/api/v1/knowledge/topics/{key}/members", get(members))
        .route("/api/v1/knowledge/topics/{key}/members/{user}", put(set_member).delete(delete_member))
        .route("/api/v1/projects/{project}/topics/{key}", put(add_to_project).delete(remove_from_project))
        .route("/api/v1/knowledge/topics/{key}/documents", documents)
        .route("/api/v1/knowledge/topics/{key}/documents/{id}", get(download).delete(delete_document))
}

async fn readable(app: &App, caller: &Caller) -> ApiResult<Vec<Topic>> {
    Ok(app.store.topics(caller.user.id, caller.user.role == Role::Admin).await?)
}

/// A topic that the caller may read. Others do not learn that it exists.
async fn open(app: &App, caller: &Caller, key: &str) -> ApiResult<Topic> {
    readable(app, caller).await?.into_iter().find(|topic| topic.key == key).ok_or(ApiError::NotFound)
}

async fn open_to_edit(app: &App, caller: &Caller, key: &str) -> ApiResult<Topic> {
    let topic = open(app, caller, key).await?;
    if topic.can_edit { Ok(topic) } else { Err(ApiError::Forbidden) }
}

#[derive(Serialize)]
struct Topics {
    /// Whether searches are also by meaning.
    semantic: bool,
    topics: Vec<Topic>,
}

async fn topics(State(app): State<App>, Active(caller): Active) -> ApiResult<Json<Topics>> {
    let topics = readable(&app, &caller).await?;
    Ok(Json(Topics { semantic: app.knowledge.semantic.is_some(), topics }))
}

fn check(draft: &mut TopicDraft) -> ApiResult<()> {
    draft.name = draft.name.trim().to_owned();
    draft.description = draft.description.trim().to_owned();
    if draft.name.is_empty() || draft.name.chars().count() > MAX_NAME {
        return Err(ApiError::invalid("name", format!("Must have 1 to {MAX_NAME} characters.")));
    }
    if draft.description.chars().count() > MAX_DESCRIPTION {
        let message = format!("Must have at most {MAX_DESCRIPTION} characters.");
        return Err(ApiError::invalid("description", message));
    }
    Ok(())
}

#[derive(Deserialize)]
struct NewTopic {
    #[serde(flatten)]
    draft: TopicDraft,
    language: Language,
}

async fn create_topic(
    State(app): State<App>,
    Admin(caller): Admin,
    Json(mut new): Json<NewTopic>,
) -> ApiResult<(StatusCode, Json<Topic>)> {
    check(&mut new.draft)?;
    let key = topic_key(&new.draft.name);
    if key.is_empty() {
        return Err(ApiError::invalid("name", "Must contain a letter from a to z or a digit."));
    }
    if key.len() > MAX_NAME {
        return Err(ApiError::invalid("name", "This name is too long."));
    }
    app.store.create_topic(&key, &new.draft, new.language).await?;
    Ok((StatusCode::CREATED, Json(open(&app, &caller, &key).await?)))
}

async fn topic(
    State(app): State<App>,
    Active(caller): Active,
    Path(key): Path<String>,
) -> ApiResult<Json<Topic>> {
    Ok(Json(open(&app, &caller, &key).await?))
}

#[derive(Deserialize)]
struct TopicChange {
    #[serde(flatten)]
    draft: TopicDraft,
    /// The version that was changed.
    version: i64,
}

async fn update_topic(
    State(app): State<App>,
    Admin(caller): Admin,
    Path(key): Path<String>,
    Json(mut change): Json<TopicChange>,
) -> ApiResult<Json<Topic>> {
    let topic = open(&app, &caller, &key).await?;
    check(&mut change.draft)?;
    app.store.update_topic(topic.id, change.version, &change.draft).await?;
    Ok(Json(open(&app, &caller, &key).await?))
}

async fn delete_topic(
    State(app): State<App>,
    Admin(caller): Admin,
    Path(key): Path<String>,
) -> ApiResult<StatusCode> {
    app.store.delete_topic(open(&app, &caller, &key).await?.id).await?;
    app.knowledge.changed.notify_one();
    Ok(StatusCode::NO_CONTENT)
}

async fn members(
    State(app): State<App>,
    Admin(caller): Admin,
    Path(key): Path<String>,
) -> ApiResult<Json<Vec<TopicMember>>> {
    Ok(Json(app.store.topic_members(open(&app, &caller, &key).await?.id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Membership {
    can_edit: bool,
}

async fn set_member(
    State(app): State<App>,
    Admin(caller): Admin,
    Path((key, user)): Path<(String, Uuid)>,
    Json(membership): Json<Membership>,
) -> ApiResult<StatusCode> {
    let topic = open(&app, &caller, &key).await?;
    app.store.user(user).await?.ok_or(ApiError::NotFound)?;
    app.store.set_topic_member(topic.id, user, membership.can_edit).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_member(
    State(app): State<App>,
    Admin(caller): Admin,
    Path((key, user)): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
    app.store.delete_topic_member(open(&app, &caller, &key).await?.id, user).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Only administrators: it lets the teams of the project read the topic.
async fn add_to_project(
    State(app): State<App>,
    Admin(caller): Admin,
    Path((project, key)): Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    let topic = open(&app, &caller, &key).await?;
    app.store.project(project).await?.ok_or(ApiError::NotFound)?;
    app.store.add_project_topic(project, topic.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_from_project(
    State(app): State<App>,
    Admin(caller): Admin,
    Path((project, key)): Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    app.store.delete_project_topic(project, open(&app, &caller, &key).await?.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn documents(
    State(app): State<App>,
    Active(caller): Active,
    Path(key): Path<String>,
) -> ApiResult<Json<Vec<Document>>> {
    let topic = open(&app, &caller, &key).await?;
    Ok(Json(app.store.documents(topic.id, app.knowledge.model()).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewDocument {
    name: String,
    /// Base64.
    content: String,
}

/// What the document takes the place of: `none`, or the id of the one with this name that the client knows. If there is
/// another one by now, the answer is `outdated`. Without it, whatever has the name is replaced. It is in the
/// address, because servers before version 0.15.0 refuse a body with an unknown field.
#[derive(Deserialize)]
struct Upload {
    replaces: Option<String>,
}

async fn add_document(
    State(app): State<App>,
    Active(caller): Active,
    Path(key): Path<String>,
    Query(upload): Query<Upload>,
    Json(new): Json<NewDocument>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let topic = open_to_edit(&app, &caller, &key).await?;
    let replaces = match upload.replaces.as_deref() {
        None => Replaces::Any,
        Some("none") => Replaces::Nothing,
        Some(id) => {
            let id = Uuid::parse_str(id).map_err(|_| ApiError::invalid("replaces", "This is no id."))?;
            Replaces::Document(id)
        }
    };
    let name = new.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > MAX_DOCUMENT_NAME || name.chars().any(char::is_control) {
        return Err(ApiError::invalid("name", format!("Must have 1 to {MAX_DOCUMENT_NAME} characters.")));
    }
    let content =
        STANDARD.decode(&new.content).map_err(|_| ApiError::invalid("content", "This is no Base64."))?;
    if content.len() > MAX_DOCUMENT {
        return Err(ApiError::invalid("content", "The document is larger than 20 MB."));
    }
    let (name, content, passages) = tokio::task::spawn_blocking(move || {
        let passages = text::passages(&name, &content);
        (name, content, passages)
    })
    .await?;
    let id = app.store.add_document(&topic, &name, content, &passages?, replaces).await?;
    app.knowledge.changed.notify_one();
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

/// The original file, only to save: it could be a page that acts for the user.
async fn download(
    State(app): State<App>,
    Active(caller): Active,
    Path((key, id)): Path<(String, Uuid)>,
) -> ApiResult<Response> {
    let topic = open(&app, &caller, &key).await?;
    let (name, content) = app.store.document_content(topic.id, id).await?.ok_or(ApiError::NotFound)?;
    let name: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
    let disposition = format!("attachment; filename*=UTF-8''{}", name.replace('+', "%20"));
    let headers = [
        (header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream")),
        (header::CONTENT_DISPOSITION, HeaderValue::from_str(&disposition)?),
    ];
    Ok((headers, content).into_response())
}

async fn delete_document(
    State(app): State<App>,
    Active(caller): Active,
    Path((key, id)): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
    app.store.delete_document(open_to_edit(&app, &caller, &key).await?.id, id).await?;
    app.knowledge.changed.notify_one();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    query: String,
    /// Keys of the topics, or their names. Nothing else is searched.
    topics: Vec<String>,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    8
}

async fn search(
    State(app): State<App>,
    Active(caller): Active,
    Json(search): Json<Search>,
) -> ApiResult<Json<Found>> {
    let query = search.query.trim();
    if query.is_empty() || query.chars().count() > MAX_QUERY {
        return Err(ApiError::invalid("query", format!("Must have 1 to {MAX_QUERY} characters.")));
    }
    if !(1..=MAX_LIMIT).contains(&search.limit) {
        return Err(ApiError::invalid("limit", format!("Must be 1 to {MAX_LIMIT}.")));
    }
    if search.topics.is_empty() {
        return Err(ApiError::invalid("topics", "Name at least one topic."));
    }
    let mut topics = readable(&app, &caller).await?;
    // A topic that is missing without a word would look like one that knows nothing.
    for wanted in &search.topics {
        if !topics.iter().any(|topic| topic.key == topic_key(wanted)) {
            return Err(ApiError::invalid("topics", format!("There is no topic `{wanted}`.")));
        }
    }
    topics.retain(|topic| search.topics.iter().any(|wanted| topic.key == topic_key(wanted)));
    Ok(Json(app.knowledge.search(&topics, query, search.limit).await?))
}
