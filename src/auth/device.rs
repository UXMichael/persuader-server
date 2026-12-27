//! Signing in a persuader tool (command line, workbench, desktop app) through the user's browser.
//!
//! 1. The tool listens on a free port of 127.0.0.1 and opens
//!    `/connect?name=<tool>&port=<port>&state=<random>&challenge=<S256 of a random verifier>`.
//! 2. The user signs in there and confirms, which creates a grant (`grant`).
//! 3. The page goes to `http://127.0.0.1:<port>/callback?code=<code>&state=<state>`.
//! 4. The tool exchanges the code and its verifier for a token (`token`), sent as `Authorization: Bearer`. With a
//!    device key (`proof.rs`) it is `Authorization: DPoP`, and every request has a signature.
//!
//! Who gets hold of the code alone can do nothing with it.

use super::{
    Active, clean,
    proof::{self, Expected},
};
use crate::{
    App,
    error::{ApiError, ApiResult},
    secret,
    store::SessionKind,
};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, Method, Uri},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub struct GrantRequest {
    name: String,
    challenge: String,
}

#[derive(Serialize)]
pub struct Grant {
    code: String,
}

pub async fn grant(
    State(app): State<App>,
    Active(caller): Active,
    Json(request): Json<GrantRequest>,
) -> ApiResult<Json<Grant>> {
    let name = clean(&request.name, 80);
    if name.is_empty() || request.challenge.len() != 43 {
        return Err(ApiError::BadRequest("The name or the challenge is wrong."));
    }
    let code = app.store.create_grant(caller.user.id, &name, &request.challenge).await?;
    Ok(Json(Grant { code }))
}

#[derive(Deserialize)]
pub struct TokenRequest {
    code: String,
    verifier: String,
}

#[derive(Serialize)]
pub struct Token {
    token: String,
    expires_at: DateTime<Utc>,
}

/// Binds the token to the device key when the tool proves that it has one.
pub async fn token(
    State(app): State<App>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Json(request): Json<TokenRequest>,
) -> ApiResult<Json<Token>> {
    let expected = Expected {
        method: &method,
        public_url: &app.options.public_url,
        path: uri.path(),
        token: None,
        now: Utc::now().timestamp(),
    };
    let key = proof::check(&headers, &expected)?;
    if key.is_none() && app.options.device_keys {
        return Err(ApiError::BadRequest("This server needs a device key. Update the tool."));
    }
    let (user, name) = app
        .store
        .redeem_grant(&request.code, &secret::challenge(&request.verifier))
        .await?
        .ok_or(ApiError::SignInRequired)?;
    let (token, expires_at) = match key {
        Some(key) => app.store.create_bound_session(user, &name, &key).await?,
        None => app.store.create_session(user, SessionKind::Device, &name).await?,
    };
    Ok(Json(Token { token, expires_at }))
}
