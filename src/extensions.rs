//! Extensions for the persuader tools. Administrators upload the files and choose who may get them. The server reads
//! them as the tools do, with the crate persuader-extensions, but never runs anything of them. A tool that gets one
//! asks its user before anything in it works.

use crate::{
    App,
    auth::{Active, Admin, Caller},
    error::{ApiError, ApiResult},
    store::{Audience, Extension, Role},
};
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{get, put},
};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use persuader_extensions::{Extensions, Scope};
use persuader_package::File;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, io::Read};

/// The files as Base64 in JSON, with their paths.
const MAX_UPLOAD: usize = persuader_package::MAX_BYTES / 3 * 4 + (1 << 20);

/// An extension that was checked and can be stored.
pub struct Package {
    pub name: String,
    pub contents: Value,
    pub fingerprint: String,
    /// Compressed.
    pub files: Vec<u8>,
    pub bytes: i64,
}

pub fn router() -> Router<App> {
    let limit = || DefaultBodyLimit::max(MAX_UPLOAD);
    Router::new()
        .route("/api/v1/extensions", get(extensions).post(create).layer(limit()))
        .route("/api/v1/extensions/{name}", put(offer).delete(delete))
        .route("/api/v1/extensions/{name}/files", get(files).put(replace).layer(limit()))
}

/// Reads the files as a tool would after installing them.
fn read(files: &[File]) -> ApiResult<Package> {
    let invalid = |message: String| ApiError::invalid("files", message);
    persuader_package::check(files).map_err(|error| invalid(format!("{error:#}")))?;
    let temp = tempfile::tempdir()?;
    let folder = temp.path().join("extension");
    persuader_package::write(files, &folder)?;
    let mut found = Extensions::read(&[(temp.path().to_owned(), Scope::User)], None);
    let Some(extension) = found.iter().next() else {
        let problem = found.problems.pop().unwrap_or_default();
        // The folder is only one of this server.
        let folder = folder.display().to_string();
        let problem = problem.replace(&format!("{folder}{}", std::path::MAIN_SEPARATOR), "");
        return Err(invalid(problem.replace(&format!("{folder} "), "")));
    };
    let mut contents = serde_json::to_value(extension)?;
    let fields = contents.as_object_mut().context("an extension is an object")?;
    // These only have a meaning where it is installed.
    fields.retain(|key, _| !["name", "scope", "dir", "state", "fingerprint"].contains(&key.as_str()));

    let mut packed = GzEncoder::new(Vec::new(), Compression::default());
    serde_json::to_writer(&mut packed, files)?;
    Ok(Package {
        name: extension.name().to_owned(),
        contents,
        fingerprint: extension.fingerprint.clone(),
        files: packed.finish()?,
        bytes: i64::try_from(persuader_package::bytes(files))?,
    })
}

fn unpack(packed: &[u8]) -> Result<Vec<File>> {
    let mut json = Vec::new();
    GzDecoder::new(packed).read_to_end(&mut json)?;
    serde_json::from_slice(&json).context("the stored files cannot be read")
}

/// An extension that the caller may get. Others do not learn that it exists.
async fn open(app: &App, caller: &Caller, name: &str) -> ApiResult<Extension> {
    let offered = app.store.extensions(caller.user.id, caller.user.role == Role::Admin).await?;
    offered.into_iter().find(|extension| extension.name == name).ok_or(ApiError::NotFound)
}

async fn extensions(State(app): State<App>, Active(caller): Active) -> ApiResult<Json<Vec<Extension>>> {
    Ok(Json(app.store.extensions(caller.user.id, caller.user.role == Role::Admin).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    files: Vec<File>,
}

/// At first nobody but the administrators sees it.
async fn create(
    State(app): State<App>,
    Admin(caller): Admin,
    Json(upload): Json<Upload>,
) -> ApiResult<(StatusCode, Json<Extension>)> {
    let package = tokio::task::spawn_blocking(move || read(&upload.files)).await??;
    let name = package.name.clone();
    app.store.create_extension(package).await?;
    Ok((StatusCode::CREATED, Json(open(&app, &caller, &name).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replacement {
    files: Vec<File>,
    /// The version that was changed.
    version: i64,
}

async fn replace(
    State(app): State<App>,
    Admin(caller): Admin,
    Path(name): Path<String>,
    Json(new): Json<Replacement>,
) -> ApiResult<Json<Extension>> {
    let extension = open(&app, &caller, &name).await?;
    let package = tokio::task::spawn_blocking(move || read(&new.files)).await??;
    if package.name != name {
        let message = format!("This is another extension, `{}`.", package.name);
        return Err(ApiError::invalid("files", message));
    }
    app.store.replace_extension(extension.id, new.version, package).await?;
    Ok(Json(open(&app, &caller, &name).await?))
}

#[derive(Deserialize)]
struct Offer {
    #[serde(flatten)]
    audience: Audience,
    /// The version that was changed.
    version: i64,
}

async fn offer(
    State(app): State<App>,
    Admin(caller): Admin,
    Path(name): Path<String>,
    Json(mut offer): Json<Offer>,
) -> ApiResult<Json<Extension>> {
    let extension = open(&app, &caller, &name).await?;
    let known: HashSet<_> = app.store.teams().await?.into_iter().map(|team| team.id).collect();
    if offer.audience.teams.iter().any(|team| !known.contains(team)) {
        return Err(ApiError::invalid("teams", "There is no such team."));
    }
    offer.audience.teams.sort();
    offer.audience.teams.dedup();
    app.store.offer_extension(extension.id, offer.version, &offer.audience).await?;
    Ok(Json(open(&app, &caller, &name).await?))
}

async fn delete(
    State(app): State<App>,
    Admin(caller): Admin,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    app.store.delete_extension(open(&app, &caller, &name).await?.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct Download {
    name: String,
    fingerprint: String,
    files: Vec<File>,
}

async fn files(
    State(app): State<App>,
    Active(caller): Active,
    Path(name): Path<String>,
) -> ApiResult<Json<Download>> {
    let extension = open(&app, &caller, &name).await?;
    let (fingerprint, packed) = app.store.extension_files(extension.id).await?.ok_or(ApiError::NotFound)?;
    let files = tokio::task::spawn_blocking(move || unpack(&packed)).await??;
    Ok(Json(Download { name, fingerprint, files }))
}
