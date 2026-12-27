//! What administrators see of the running system: servers, their versions, the database and available updates.
//! An update is started on the server itself (`persuader-server update`), never from here: otherwise a stolen
//! session could swap the program.

use crate::{
    App,
    auth::Admin,
    db::migrate,
    error::ApiResult,
    store::{Server, Store},
    update::{self, Available},
};
use axum::{Json, extract::State};
use serde::Serialize;
use std::time::Duration;
use uuid::Uuid;

const HEARTBEAT: Duration = Duration::from_secs(60);

#[derive(Serialize)]
pub struct System {
    version: &'static str,
    /// The kind, for example `PostgreSQL`.
    database: &'static str,
    tables: Tables,
    /// Those that have reported in the last minutes, this one included.
    servers: Vec<Server>,
}

#[derive(Serialize)]
struct Tables {
    current: i64,
    pending: Vec<&'static str>,
    /// Updated by a newer program than this one.
    newer: bool,
}

pub async fn system(State(app): State<App>, _: Admin) -> ApiResult<Json<System>> {
    let status = migrate::status(app.store.db()).await?;
    Ok(Json(System {
        version: env!("CARGO_PKG_VERSION"),
        database: app.store.db().kind().label(),
        tables: Tables { current: status.current(), newer: status.is_newer(), pending: status.pending },
        servers: app.store.servers().await?,
    }))
}

#[derive(Serialize)]
pub struct Updates {
    /// `null` when this server has the newest version.
    available: Option<Available>,
}

/// Asks GitHub, so only on request.
pub async fn updates(State(app): State<App>, _: Admin) -> ApiResult<Json<Updates>> {
    let available = update::available(&app.options.update_url).await.map_err(|error| {
        tracing::warn!("{error:#}");
        crate::error::ApiError::UpdatesUnreachable
    })?;
    Ok(Json(Updates { available }))
}

/// Reports this server to the others.
pub async fn report(store: Store, id: Uuid, name: String) {
    let mut interval = tokio::time::interval(HEARTBEAT);
    loop {
        interval.tick().await;
        if let Err(error) = store.report_server(id, &name, env!("CARGO_PKG_VERSION")).await {
            tracing::warn!("could not report this server: {error:#}");
        }
    }
}
