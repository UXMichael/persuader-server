//! Who sends a request: the cookie of a browser or the token of a persuader tool.

use crate::{
    App,
    error::ApiError,
    store::{Role, SessionKind, State, User},
};
use anyhow::Result;
use axum::{
    extract::FromRequestParts,
    http::{HeaderMap, HeaderValue, header, request::Parts},
};
use uuid::Uuid;

pub const SESSION_COOKIE: &str = "persuader_session";
pub const LOGIN_COOKIE: &str = "persuader_login";
/// The web interface sends it with every request. Pages of other sites cannot: the browser would ask this
/// server first, which allows it to nobody. So they cannot act with the cookie of the user.
pub const REQUEST_HEADER: &str = "x-persuader-request";

/// Somebody who is signed in, whether active or not.
pub struct Caller {
    pub user: User,
    pub session: Uuid,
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
        Ok(found.map(|(session, user)| Self { user, session }))
    }
}

impl FromRequestParts<App> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self, ApiError> {
        if let Some(value) = parts.headers.get(header::AUTHORIZATION) {
            let token = value.to_str().ok().and_then(|value| value.strip_prefix("Bearer "));
            return match token {
                Some(token) => {
                    Self::find(app, token, SessionKind::Device).await?.ok_or(ApiError::SignInRequired)
                }
                None => Err(ApiError::SignInRequired),
            };
        }
        let caller = Self::from_cookie(app, &parts.headers).await?.ok_or(ApiError::SignInRequired)?;
        if !parts.method.is_safe() && !parts.headers.contains_key(REQUEST_HEADER) {
            return Err(ApiError::BadRequest("The header x-persuader-request is missing."));
        }
        Ok(caller)
    }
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
