//! Files at work items. Whoever sees a board reads them, whoever works on it adds and deletes them.
//!
//! Agents read them, too, and a long file would fill their context. So the server also gives the text of a file, also
//! of a PDF, piece by piece, and finds places in it.

use crate::{
    App,
    auth::Active,
    error::{ApiError, ApiResult},
    knowledge::text::plain,
    projects::{Created, created, open_board, work_board},
    store::Attachment,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    routing::get,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const MAX_BYTES: usize = 10 << 20;
/// As Base64 in JSON, like the documents of topics.
const MAX_UPLOAD: usize = MAX_BYTES / 3 * 4 + (64 << 10);
const MAX_NAME: usize = 200;
/// Characters of a text that one answer has.
const PIECE: usize = 8_000;
const MAX_PIECE: usize = 40_000;
/// Places that a search in a file finds, and the characters around each.
const MAX_PLACES: usize = 10;
const AROUND: usize = 200;

pub fn router() -> Router<App> {
    let files = get(list).post(add).layer(DefaultBodyLimit::max(MAX_UPLOAD));
    Router::new()
        .route("/api/v1/boards/{id}/items/{number}/attachments", files)
        .route("/api/v1/boards/{id}/items/{number}/attachments/{file}", get(read).delete(delete))
        .route("/api/v1/boards/{id}/items/{number}/attachments/{file}/text", get(read_text))
}

async fn list(
    State(app): State<App>,
    Active(caller): Active,
    Path((board, number)): Path<(Uuid, i64)>,
) -> ApiResult<Json<Vec<Attachment>>> {
    open_board(&app, &caller, board).await?;
    Ok(Json(app.store.attachments(board, number).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewAttachment {
    name: String,
    /// Base64
    content: String,
}

async fn add(
    State(app): State<App>,
    Active(caller): Active,
    Path((board, number)): Path<(Uuid, i64)>,
    Json(new): Json<NewAttachment>,
) -> ApiResult<(StatusCode, Json<Created>)> {
    work_board(&app, &caller, board).await?;
    let name = new.name.trim();
    // Clients save it under this name.
    let is_wrong = |c: char| c.is_control() || matches!(c, '/' | '\\');
    if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(is_wrong) {
        return Err(ApiError::invalid("name", format!("Must have 1 to {MAX_NAME} characters and no slash.")));
    }
    let content =
        STANDARD.decode(&new.content).map_err(|_| ApiError::invalid("content", "This is no Base64."))?;
    if content.is_empty() || content.len() > MAX_BYTES {
        return Err(ApiError::invalid("content", "The file is empty or larger than 10 MB."));
    }
    Ok(created(app.store.add_attachment(board, number, caller.user.id, name, content).await?))
}

/// As JSON, because the tools send all their requests that way. So no browser ever shows a file as a page.
async fn read(
    State(app): State<App>,
    Active(caller): Active,
    Path((board, number, file)): Path<(Uuid, i64, Uuid)>,
) -> ApiResult<Json<Value>> {
    open_board(&app, &caller, board).await?;
    let (name, content) = app.store.attachment(board, number, file).await?.ok_or(ApiError::NotFound)?;
    Ok(Json(json!({ "name": name, "content": STANDARD.encode(content) })))
}

async fn delete(
    State(app): State<App>,
    Active(caller): Active,
    Path((board, number, file)): Path<(Uuid, i64, Uuid)>,
) -> ApiResult<StatusCode> {
    work_board(&app, &caller, board).await?;
    app.store.delete_attachment(board, number, file).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Part {
    /// The first character, from 0.
    #[serde(default)]
    from: usize,
    length: Option<usize>,
    /// Finds the places with this text instead, in upper or lower case.
    find: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
struct TextPart {
    /// Characters of the whole text.
    total: usize,
    from: usize,
    text: String,
    /// Where the next part begins; None at the end.
    next: Option<usize>,
    /// What `find` has found, instead of `text`.
    places: Vec<Place>,
}

#[derive(Debug, PartialEq, Serialize)]
struct Place {
    /// Where the text around it begins.
    from: usize,
    text: String,
}

async fn read_text(
    State(app): State<App>,
    Active(caller): Active,
    Path((board, number, file)): Path<(Uuid, i64, Uuid)>,
    Query(part): Query<Part>,
) -> ApiResult<Json<TextPart>> {
    open_board(&app, &caller, board).await?;
    let (_, content) = app.store.attachment(board, number, file).await?.ok_or(ApiError::NotFound)?;
    // A long PDF takes a while.
    let found = tokio::task::spawn_blocking(move || Ok::<_, ApiError>(part_of(&plain(&content)?, &part)));
    Ok(Json(found.await??))
}

fn part_of(text: &str, part: &Part) -> TextPart {
    let chars: Vec<char> = text.chars().collect();
    let total = chars.len();
    if let Some(wanted) = part.find.as_deref().map(str::trim).filter(|wanted| !wanted.is_empty()) {
        // One character for one, so that the places are right.
        let small = |c: char| c.to_lowercase().next().unwrap_or(c);
        let wanted: Vec<char> = wanted.chars().map(small).collect();
        let all: Vec<char> = chars.iter().copied().map(small).collect();
        let (mut places, mut at) = (Vec::new(), part.from.min(total));
        while places.len() < MAX_PLACES
            && let Some(found) = all[at..].windows(wanted.len()).position(|part| part == wanted)
        {
            let start = (at + found).saturating_sub(AROUND);
            let end = (at + found + wanted.len() + AROUND).min(total);
            places.push(Place { from: start, text: chars[start..end].iter().collect() });
            // What is shown already is not found again.
            at = end;
        }
        let more = places.len() == MAX_PLACES && at < total;
        return TextPart { total, from: part.from, text: String::new(), next: more.then_some(at), places };
    }
    let from = part.from.min(total);
    let end = (from + part.length.unwrap_or(PIECE).clamp(1, MAX_PIECE)).min(total);
    let text = chars[from..end].iter().collect();
    TextPart { total, from, text, next: (end < total).then_some(end), places: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_read_piece_by_piece() {
        let part = |from, length| Part { from, length: Some(length), find: None };
        let first = part_of("Größe", &part(0, 3));
        assert_eq!((first.text.as_str(), first.total, first.next), ("Grö", 5, Some(3)));
        let last = part_of("Größe", &part(3, 100));
        assert_eq!((last.text.as_str(), last.next), ("ße", None));
        assert_eq!(part_of("Größe", &part(9, 1)).text, "");
    }

    #[test]
    fn places_are_found_with_what_is_around_them() {
        let text = format!("{}ÜBER uns{}über", "a".repeat(300), "b".repeat(500));
        let find = |from| Part { from, length: None, find: Some("über".into()) };
        let found = part_of(&text, &find(0));
        assert_eq!(found.places.iter().map(|place| place.from).collect::<Vec<_>>(), [100, 608]);
        assert!(found.places[0].text.contains("ÜBER uns") && found.next.is_none());
        let many = part_of(&"x".repeat(9_000), &Part { from: 0, length: None, find: Some("x".into()) });
        assert_eq!(many.places.len(), MAX_PLACES);
        assert!(many.next.is_some());
    }
}
