//! Who sends a request: the cookie of a browser or the token of a persuader tool.

use super::proof::{self, Expected};
use crate::{
    App,
    error::ApiError,
    store::{RUN_TOKEN, Role, Scope, SessionKind, State, User},
};
use anyhow::Result;
use axum::{
    extract::{FromRequestParts, MatchedPath},
    http::{HeaderMap, HeaderValue, Method, header, request::Parts},
};
use chrono::Utc;
use uuid::Uuid;

pub const SESSION_COOKIE: &str = "persuader_session";
pub const LOGIN_COOKIE: &str = "persuader_login";
/// The web interface sends it with every request. Pages of other sites cannot: the browser would ask this
/// server first, which allows it to nobody. So they cannot act with the cookie of the user.
pub const REQUEST_HEADER: &str = "x-persuader-request";

/// What the token of a run may ask for, besides the requests of runners. All of it ends at `open_project`, which knows
/// the scope. Nothing here deletes.
const RUN_REQUESTS: [(Method, &str); 14] = [
    (Method::GET, "/api/v1/projects/{id}"),
    (Method::POST, "/api/v1/projects/{id}/boards"),
    (Method::POST, "/api/v1/projects/{id}/milestones"),
    (Method::PUT, "/api/v1/milestones/{id}"),
    (Method::GET, "/api/v1/boards/{id}"),
    (Method::POST, "/api/v1/boards/{id}/items"),
    (Method::PUT, "/api/v1/boards/{id}/items/{number}"),
    (Method::POST, "/api/v1/boards/{id}/items/{number}/move"),
    (Method::GET, "/api/v1/boards/{id}/items/{number}/comments"),
    (Method::POST, "/api/v1/boards/{id}/items/{number}/comments"),
    (Method::GET, "/api/v1/boards/{id}/items/{number}/attachments"),
    (Method::POST, "/api/v1/boards/{id}/items/{number}/attachments"),
    (Method::GET, "/api/v1/boards/{id}/items/{number}/attachments/{file}"),
    (Method::GET, "/api/v1/boards/{id}/items/{number}/attachments/{file}/text"),
];

/// Somebody who is signed in, whether active or not.
pub struct Caller {
    pub user: User,
    pub session: Uuid,
    /// Set when a runner acts for the user, who then has their rights in one project only.
    pub scope: Option<Scope>,
}

impl Caller {
    pub async fn from_cookie(app: &App, headers: &HeaderMap) -> Result<Option<Self>> {
        match cookie(headers, SESSION_COOKIE) {
            Some(token) => Self::find(app, token, SessionKind::Web).await,
            None => Ok(None),
        }
    }

    async fn find(app: &App, token: &str, kind: SessionKind) -> Result<Option<Self>> {
        let found = app.store.session_user(token, kind).await?;
        Ok(found.map(|(session, user)| Self { user, session, scope: None }))
    }

    /// With the token of a run, which a runner has.
    async fn of_run(app: &App, parts: &Parts, scheme: &str, token: &str) -> Result<Self, ApiError> {
        let (user, scope) = run_user(app, scheme, token).await?;
        let path = parts.extensions.get::<MatchedPath>().map(MatchedPath::as_str);
        if !RUN_REQUESTS.iter().any(|(method, known)| *method == parts.method && Some(*known) == path) {
            return Err(ApiError::Forbidden);
        }
        Ok(Self { user, session: scope.run, scope: Some(scope) })
    }

    /// Whether a person decides, not an agent on a runner.
    pub fn is_person(&self) -> bool {
        self.scope.is_none()
    }
}

pub async fn run_user(app: &App, scheme: &str, token: &str) -> Result<(User, Scope), ApiError> {
    if scheme != "Bearer" {
        return Err(ApiError::SignInRequired);
    }
    let (scope, user) = app.store.run_of(token).await?.ok_or(ApiError::SignInRequired)?;
    Ok((user, scope))
}

/// Scheme and token of a request.
pub fn authorization(headers: &HeaderMap) -> Option<(&str, &str)> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.split_once(' ')
}

impl FromRequestParts<App> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        if parts.headers.contains_key(header::AUTHORIZATION) {
            let (scheme, token) = authorization(&parts.headers).ok_or(ApiError::SignInRequired)?;
            if token.starts_with(RUN_TOKEN) {
                return Self::of_run(app, parts, scheme, token).await;
            }
            check_key(app, parts, scheme, token)?;
            return Self::find(app, token, SessionKind::Device).await?.ok_or(ApiError::SignInRequired);
        }
        let caller = Self::from_cookie(app, &parts.headers).await?.ok_or(ApiError::SignInRequired)?;
        if !parts.method.is_safe() && !parts.headers.contains_key(REQUEST_HEADER) {
            return Err(ApiError::BadRequest("The header x-persuader-request is missing."));
        }
        Ok(caller)
    }
}

/// A token that is bound to a key counts only with a proof of the key, also after the option was turned off. While
/// it is on, others do not count at all, so the tool signs in again.
fn check_key(app: &App, parts: &Parts, scheme: &str, token: &str) -> Result<(), ApiError> {
    let right = match (scheme, proof::key_of(token)) {
        ("Bearer", None) => !app.options.device_keys,
        ("DPoP", Some(key)) => {
            let expected = Expected {
                method: &parts.method,
                public_url: &app.options.public_url,
                path: parts.uri.path(),
                token: Some(token),
                now: Utc::now().timestamp(),
            };
            proof::check(&parts.headers, &expected)?.as_deref() == Some(key)
        }
        _ => false,
    };
    if right { Ok(()) } else { Err(ApiError::SignInRequired) }
}

/// Somebody whose account an administrator has activated.
pub struct Active(pub Caller);

impl FromRequestParts<App> for Active {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        let caller = Caller::from_request_parts(parts, app).await?;
        if caller.user.state == State::Active { Ok(Self(caller)) } else { Err(ApiError::NotActive) }
    }
}

pub struct Admin(pub Caller);

impl FromRequestParts<App> for Admin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        let Active(caller) = Active::from_request_parts(parts, app).await?;
        if caller.user.role == Role::Admin { Ok(Self(caller)) } else { Err(ApiError::Forbidden) }
    }
}

pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, value)| *key == name && !value.is_empty())
        .map(|(_, value)| value)
}

/// `Lax`, not `Strict`: the way back from the provider starts on another site.
pub fn set_cookie(name: &str, value: &str, max_age: i64, secure: bool) -> Result<HeaderValue> {
    let secure = if secure { "; Secure" } else { "" };
    Ok(HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}"
    ))?)
}
