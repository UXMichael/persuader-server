//! The JSON interface for the web interface and the persuader tools.

use crate::{
    App,
    auth::{Active, Admin, Caller, ProviderInfo},
    error::{ApiError, ApiResult},
    plugins::Event,
    profiles,
    store::{Identity, Profile, Role, Session, State as AccountState, User},
    system,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{any, delete, get, patch, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

pub fn router() -> Router<App> {
    Router::new()
        .route("/health", get(health))
        .route("/api/v1/info", get(info))
        .route("/api/v1/session", delete(sign_out))
        .route("/api/v1/me", get(me))
        .route("/api/v1/me/admin", post(claim_admin))
        .route("/api/v1/me/sessions", get(sessions))
        .route("/api/v1/me/sessions/{id}", delete(delete_session))
        .route("/api/v1/providers", get(providers))
        .route("/api/v1/users", get(users))
        .route("/api/v1/users/{id}", patch(update_user).delete(delete_user))
        .route("/api/v1/users/{id}/profiles", get(user_profiles).post(create_profile))
        .route("/api/v1/profiles/{id}", get(profile).put(update_profile).delete(delete_profile))
        .route("/api/v1/system", get(system::system))
        .route("/api/v1/system/updates", get(system::updates))
        // Instead of the web interface, which answers everything else.
        .route("/api/{*path}", any(|| async { ApiError::NotFound }))
}

/// For load balancers: a server without the database takes no requests.
async fn health(State(app): State<App>) -> ApiResult<&'static str> {
    app.store.ping().await?;
    Ok("ok")
}

#[derive(Serialize)]
struct Info {
    name: &'static str,
    version: &'static str,
    /// Whether tools have to sign in with a device key.
    device_keys: bool,
    providers: Vec<ProviderInfo>,
}

async fn info(State(app): State<App>) -> Json<Info> {
    Json(Info {
        name: "persuader-server",
        version: env!("CARGO_PKG_VERSION"),
        device_keys: app.options.device_keys,
        providers: app.auth.infos(),
    })
}

#[derive(Serialize)]
struct Me {
    #[serde(flatten)]
    user: User,
    /// The session of this request.
    session: Uuid,
    identities: Vec<Identity>,
}

/// Also for accounts that wait for an administrator, so that a client can say so.
async fn me(State(app): State<App>, caller: Caller) -> ApiResult<Json<Me>> {
    let identities = app.store.identities(caller.user.id).await?;
    Ok(Json(Me { user: caller.user, session: caller.session, identities }))
}

#[derive(Deserialize)]
struct AdminClaim {
    token: String,
}

/// Makes the caller the first administrator, with the link of `persuader-server setup`. The account waits for an
/// administrator until then.
async fn claim_admin(
    State(app): State<App>,
    caller: Caller,
    Json(claim): Json<AdminClaim>,
) -> ApiResult<StatusCode> {
    if app.store.claim_admin(caller.user.id, &claim.token).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::BadRequest("claim_expired"))
    }
}

async fn sign_out(State(app): State<App>, caller: Caller) -> ApiResult<StatusCode> {
    app.store.delete_session(caller.user.id, caller.session).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn sessions(State(app): State<App>, Active(caller): Active) -> ApiResult<Json<Vec<Session>>> {
    Ok(Json(app.store.sessions(caller.user.id).await?))
}

async fn delete_session(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    app.store.delete_session(caller.user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct ProviderSetup {
    #[serde(flatten)]
    info: ProviderInfo,
    url: String,
    /// The address to enter at the provider.
    callback: String,
}

async fn providers(State(app): State<App>, _: Admin) -> Json<Vec<ProviderSetup>> {
    let setups = app.auth.providers().iter().zip(app.auth.infos()).map(|(provider, info)| ProviderSetup {
        info,
        url: provider.url.to_string(),
        callback: provider.callback(&app.options.public_url),
    });
    Json(setups.collect())
}

async fn users(State(app): State<App>, _: Admin) -> ApiResult<Json<Vec<User>>> {
    Ok(Json(app.store.users().await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UserChange {
    role: Option<Role>,
    state: Option<AccountState>,
}

async fn update_user(
    State(app): State<App>,
    Admin(caller): Admin,
    Path(id): Path<Uuid>,
    Json(change): Json<UserChange>,
) -> ApiResult<Json<User>> {
    not_yourself(&caller, id)?;
    Ok(Json(app.store.update_user(id, change.role, change.state).await?))
}

async fn delete_user(
    State(app): State<App>,
    Admin(caller): Admin,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    not_yourself(&caller, id)?;
    app.store.delete_user(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Administrators cannot lock themselves out.
fn not_yourself(caller: &Caller, id: Uuid) -> ApiResult<()> {
    if caller.user.id == id {
        return Err(ApiError::BadRequest("You cannot change your own account here."));
    }
    Ok(())
}

/// The user of an address, `me` or an id: administrators may open everybody's profiles.
async fn profile_owner(app: &App, caller: &Caller, id: &str) -> ApiResult<Uuid> {
    if id == "me" {
        return Ok(caller.user.id);
    }
    let id = Uuid::parse_str(id).map_err(|_| ApiError::NotFound)?;
    if id == caller.user.id {
        return Ok(id);
    }
    if caller.user.role != Role::Admin {
        return Err(ApiError::Forbidden);
    }
    Ok(app.store.user(id).await?.ok_or(ApiError::NotFound)?.id)
}

/// A profile that the caller may open. Others do not learn that it exists.
async fn open_profile(app: &App, caller: &Caller, id: Uuid) -> ApiResult<Profile> {
    let profile = app.store.profile(id).await?.ok_or(ApiError::NotFound)?;
    if profile.user_id != caller.user.id && caller.user.role != Role::Admin {
        return Err(ApiError::NotFound);
    }
    Ok(profile)
}

async fn ask_plugins(
    app: &App,
    caller: &Caller,
    name: &str,
    description: &str,
    config: &Value,
) -> ApiResult<()> {
    let input = async || {
        Ok(json!({
            "user": { "name": caller.user.name, "admin": caller.user.role == Role::Admin },
            "profile": { "name": name, "description": description, "config": config },
        }))
    };
    app.plugins.check(Event::SaveProfile, input).await
}

async fn user_profiles(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<Profile>>> {
    let owner = profile_owner(&app, &caller, &id).await?;
    Ok(Json(app.store.profiles(owner).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewProfile {
    name: String,
    #[serde(default)]
    description: String,
    config: Value,
}

async fn create_profile(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<String>,
    Json(new): Json<NewProfile>,
) -> ApiResult<(StatusCode, Json<Profile>)> {
    let owner = profile_owner(&app, &caller, &id).await?;
    let (name, description) = (new.name.trim(), new.description.trim());
    profiles::check(name, description, &new.config)?;
    ask_plugins(&app, &caller, name, description, &new.config).await?;
    let profile = app.store.create_profile(owner, name, description, &new.config).await?;
    Ok((StatusCode::CREATED, Json(profile)))
}

async fn profile(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Profile>> {
    Ok(Json(open_profile(&app, &caller, id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileChange {
    name: String,
    #[serde(default)]
    description: String,
    config: Value,
    /// The version that was changed.
    version: i64,
}

async fn update_profile(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(change): Json<ProfileChange>,
) -> ApiResult<Json<Profile>> {
    open_profile(&app, &caller, id).await?;
    let (name, description) = (change.name.trim(), change.description.trim());
    profiles::check(name, description, &change.config)?;
    ask_plugins(&app, &caller, name, description, &change.config).await?;
    Ok(Json(app.store.update_profile(id, change.version, name, description, &change.config).await?))
}

async fn delete_profile(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    open_profile(&app, &caller, id).await?;
    app.store.delete_profile(id).await?;
    Ok(StatusCode::NO_CONTENT)
}
