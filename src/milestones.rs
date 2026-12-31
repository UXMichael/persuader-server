//! Milestones of projects: what is to be reached by when. Work items on the boards of the project can lead to one.
//!
//! Whoever works in a project may change them, as its boards and workflows.

use crate::{
    App,
    auth::{Active, Caller},
    error::{ApiError, ApiResult},
    profiles::check_names,
    projects::{Created, allowed, check_text, created, invalid, open_project},
    store::MilestoneDraft,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{post, put},
};
use serde::Deserialize;
use uuid::Uuid;

pub fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/projects/{id}/milestones", post(create))
        .route("/api/v1/milestones/{id}", put(update).delete(delete))
}

fn checked(draft: MilestoneDraft) -> ApiResult<MilestoneDraft> {
    let (name, description) = (draft.name.trim().to_owned(), draft.description.trim().to_owned());
    let mut issues = check_names(&name, "");
    issues.extend(check_text("description", &description));
    invalid(issues)?;
    Ok(MilestoneDraft { name, description, ..draft })
}

/// The project of a milestone that the caller may change.
async fn project_of(app: &App, caller: &Caller, milestone: Uuid) -> ApiResult<Uuid> {
    let project = app.store.project_of_milestone(milestone).await?.ok_or(ApiError::NotFound)?;
    allowed(open_project(app, caller, project).await?.work)?;
    Ok(project)
}

async fn create(
    State(app): State<App>,
    Active(caller): Active,
    Path(project): Path<Uuid>,
    Json(draft): Json<MilestoneDraft>,
) -> ApiResult<(StatusCode, Json<Created>)> {
    allowed(open_project(&app, &caller, project).await?.work)?;
    allowed(caller.is_person() || !draft.reached)?;
    Ok(created(app.store.create_milestone(project, &checked(draft)?).await?))
}

#[derive(Deserialize)]
struct Change {
    #[serde(flatten)]
    draft: MilestoneDraft,
    version: i64,
}

async fn update(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(change): Json<Change>,
) -> ApiResult<StatusCode> {
    let project = project_of(&app, &caller, id).await?;
    if !caller.is_person() {
        let milestones = app.store.milestones(Some(project)).await?;
        let known = milestones.iter().find(|milestone| milestone.id == id).ok_or(ApiError::NotFound)?;
        allowed(known.reached_at.is_some() == change.draft.reached)?;
    }
    app.store.update_milestone(project, id, change.version, &checked(change.draft)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Its work items stay, without a milestone.
async fn delete(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let project = project_of(&app, &caller, id).await?;
    app.store.delete_milestone(project, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
