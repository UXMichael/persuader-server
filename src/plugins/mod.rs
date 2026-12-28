//! Plugins of the server: WebAssembly components that check what users want to save and can refuse it. Only
//! administrators upload them and turn them on, and they reach nothing outside of themselves ([`runtime`]).
//!
//! Which plugins are active is read from the database for each check, so a change counts at once on all servers.
//! Only the translated components stay in memory, by the fingerprint of the component.
//!
//! A plugin that fails refuses: a rule that broke must not be skipped silently. Administrators turn it off.

mod runtime;

use crate::{
    App,
    auth::Admin,
    error::{ApiError, ApiResult},
    store::{Plugin, Store},
};
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{get, put},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use runtime::Module;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{Read, Write},
    sync::{Arc, Mutex, PoisonError},
};
use uuid::Uuid;

/// As for extensions.
const MAX_BYTES: usize = 20 << 20;
const MAX_NAME: usize = 64;
const MAX_VERSION: usize = 40;
const MAX_SUMMARY: usize = 500;
const MAX_SETTINGS: usize = 64 << 10;
/// Of the reason that the user sees, in characters.
const MAX_REASON: usize = 1000;

/// What plugins can check. A new one is also added to `wit/plugin.wit`, the README and the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A work item is created, or its texts, kind or person change.
    SaveItem,
    /// A work item goes to another lane.
    MoveItem,
    /// A profile is created or changed.
    SaveProfile,
}

impl Event {
    const ALL: [Self; 3] = [Self::SaveItem, Self::MoveItem, Self::SaveProfile];

    fn name(self) -> &'static str {
        match self {
            Self::SaveItem => "save-item",
            Self::MoveItem => "move-item",
            Self::SaveProfile => "save-profile",
        }
    }
}

/// How a plugin describes itself. Its author wrote it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct About {
    pub version: String,
    pub summary: String,
    pub events: Vec<String>,
}

/// A plugin that was checked and can be stored.
pub struct Package {
    pub name: String,
    pub about: About,
    pub fingerprint: String,
    /// Compressed.
    pub component: Vec<u8>,
    pub bytes: i64,
}

/// The components that this server has translated.
pub struct Plugins {
    store: Store,
    /// By the id of the plugin, with the fingerprint of the component.
    ready: Mutex<HashMap<Uuid, (String, Arc<Module>)>>,
}

impl Plugins {
    pub fn new(store: Store) -> Self {
        Self { store, ready: Mutex::default() }
    }

    /// Asks all active plugins that want to check `event`, one after the other. `input` is only put together when
    /// there is one.
    pub async fn check<F: Future<Output = ApiResult<Value>>>(
        &self,
        event: Event,
        input: impl FnOnce() -> F,
    ) -> ApiResult<()> {
        let plugins = self.store.plugins().await?;
        self.forget_others(&plugins);
        let mut asked = plugins
            .into_iter()
            .filter(|plugin| plugin.active && plugin.about.events.iter().any(|name| name == event.name()))
            .peekable();
        if asked.peek().is_none() {
            return Ok(());
        }
        let mut input = input().await?;
        for plugin in asked {
            input["settings"] = plugin.settings.clone();
            let answer = async { self.module(&plugin).await?.check(event.name(), &input.to_string()).await };
            match answer.await {
                Ok(None) => {}
                Ok(Some(reason)) => {
                    let reason = shown(&reason, MAX_REASON);
                    return Err(ApiError::Refused { plugin: plugin.name, reason });
                }
                Err(error) => {
                    tracing::error!(
                        "the plugin {} failed: {}",
                        plugin.name,
                        shown(&format!("{error:#}"), 2000)
                    );
                    return Err(ApiError::PluginFailed(plugin.name));
                }
            }
        }
        Ok(())
    }

    async fn module(&self, plugin: &Plugin) -> Result<Arc<Module>> {
        if let Some((fingerprint, module)) = self.known().get(&plugin.id)
            && *fingerprint == plugin.fingerprint
        {
            return Ok(module.clone());
        }
        let packed = self.store.plugin_component(plugin.id, &plugin.fingerprint).await?;
        let packed = packed.context("the plugin was replaced in this moment")?;
        // Two requests may both do this once; the result is the same.
        let module = tokio::task::spawn_blocking(move || Module::new(&unpack(&packed)?)).await??;
        let module = Arc::new(module);
        self.known().insert(plugin.id, (plugin.fingerprint.clone(), module.clone()));
        Ok(module)
    }

    /// Frees the memory of plugins that were deleted or turned off.
    fn forget_others(&self, plugins: &[Plugin]) {
        self.known().retain(|id, _| plugins.iter().any(|plugin| plugin.id == *id && plugin.active));
    }

    fn known(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, (String, Arc<Module>)>> {
        self.ready.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One line without hidden characters, not longer than `limit`.
fn shown(text: &str, limit: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Those that hide something or change the direction of the text.
    let hidden = |char: char| {
        char.is_control()
            || matches!(char, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    line.chars().filter(|char| !hidden(*char)).take(limit).collect()
}

fn unpack(packed: &[u8]) -> Result<Vec<u8>> {
    let mut component = Vec::new();
    GzDecoder::new(packed).read_to_end(&mut component)?;
    Ok(component)
}

/// Checks an uploaded component and asks it what it is.
async fn read(component: String) -> ApiResult<Package> {
    let invalid = |message: String| ApiError::invalid("component", message);
    let component = STANDARD.decode(component).map_err(|_| invalid("This is no Base64.".into()))?;
    if component.len() > MAX_BYTES {
        return Err(invalid(format!("Must have at most {} MB.", MAX_BYTES >> 20)));
    }
    let (component, module) = tokio::task::spawn_blocking(move || {
        let module = Module::new(&component);
        (component, module)
    })
    .await?;
    let described = async { module?.describe().await };
    let (name, about) = described.await.map_err(|error| invalid(shown(&format!("{error:#}"), 1000)))?;

    let letter = |char: char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '-';
    if name.is_empty() || name.len() > MAX_NAME || !name.chars().all(letter) {
        let message = "The name of the plugin must have 1 to 64 small letters, digits and hyphens.";
        return Err(invalid(message.into()));
    }
    let unknown = about.events.iter().find(|name| Event::ALL.iter().all(|event| event.name() != *name));
    if let Some(event) = unknown {
        let message =
            format!("This version of the server does not know the event `{}`.", shown(event, MAX_NAME));
        return Err(invalid(message));
    }
    if about.events.is_empty() {
        return Err(invalid("The plugin checks nothing: it names no events.".into()));
    }
    let mut events = about.events;
    events.sort();
    events.dedup();
    let about = About {
        version: shown(&about.version, MAX_VERSION),
        summary: shown(&about.summary, MAX_SUMMARY),
        events,
    };
    let bytes = i64::try_from(component.len())?;
    let fingerprint = Sha256::digest(&component).iter().map(|byte| format!("{byte:02x}")).collect();
    let packed = tokio::task::spawn_blocking(move || {
        let mut packed = GzEncoder::new(Vec::new(), Compression::default());
        packed.write_all(&component)?;
        packed.finish()
    });
    Ok(Package { name, about, fingerprint, component: packed.await??, bytes })
}

pub fn router() -> Router<App> {
    let limit = || DefaultBodyLimit::max(MAX_BYTES / 3 * 4 + (1 << 10));
    Router::new()
        .route("/api/v1/plugins", get(plugins).post(create).layer(limit()))
        .route("/api/v1/plugins/{name}", put(update).delete(delete))
        .route("/api/v1/plugins/{name}/component", put(replace).layer(limit()))
}

async fn open(app: &App, name: &str) -> ApiResult<Plugin> {
    app.store.plugins().await?.into_iter().find(|plugin| plugin.name == name).ok_or(ApiError::NotFound)
}

async fn plugins(State(app): State<App>, _: Admin) -> ApiResult<Json<Vec<Plugin>>> {
    Ok(Json(app.store.plugins().await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    /// Base64.
    component: String,
}

async fn create(
    State(app): State<App>,
    _: Admin,
    Json(upload): Json<Upload>,
) -> ApiResult<(StatusCode, Json<Plugin>)> {
    let package = read(upload.component).await?;
    let name = package.name.clone();
    app.store.create_plugin(package).await?;
    Ok((StatusCode::CREATED, Json(open(&app, &name).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replacement {
    component: String,
    /// The version that was changed.
    version: i64,
}

async fn replace(
    State(app): State<App>,
    _: Admin,
    Path(name): Path<String>,
    Json(new): Json<Replacement>,
) -> ApiResult<Json<Plugin>> {
    let plugin = open(&app, &name).await?;
    let package = read(new.component).await?;
    if package.name != name {
        let message = format!("This is another plugin, `{}`.", package.name);
        return Err(ApiError::invalid("component", message));
    }
    app.store.replace_plugin(plugin.id, new.version, package).await?;
    Ok(Json(open(&app, &name).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    active: bool,
    settings: Value,
    /// The version that was changed.
    version: i64,
}

async fn update(
    State(app): State<App>,
    _: Admin,
    Path(name): Path<String>,
    Json(change): Json<Change>,
) -> ApiResult<Json<Plugin>> {
    let plugin = open(&app, &name).await?;
    if !change.settings.is_object() || change.settings.to_string().len() > MAX_SETTINGS {
        return Err(ApiError::invalid("settings", "Must be a JSON object of at most 64 KB."));
    }
    app.store.update_plugin(plugin.id, change.version, change.active, &change.settings).await?;
    Ok(Json(open(&app, &name).await?))
}

async fn delete(State(app): State<App>, _: Admin, Path(name): Path<String>) -> ApiResult<StatusCode> {
    app.store.delete_plugin(open(&app, &name).await?.id).await?;
    Ok(StatusCode::NO_CONTENT)
}
