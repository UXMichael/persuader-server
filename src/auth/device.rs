//! Signing in a persuader tool (command line, workbench, desktop app) through the user's browser.
//!
//! 1. The tool listens on a free port of 127.0.0.1 and opens
//!    `/connect?name=<tool>&port=<port>&state=<random>&challenge=<S256 of a random verifier>`.
//! 2. The user signs in there and confirms, which creates a grant (`grant`).
//! 3. The page goes to `http://127.0.0.1:<port>/callback?code=<code>&state=<state>`.
//! 4. The tool exchanges the code and its verifier for a token (`token`), sent as `Authorization: Bearer`.
//!
//! Who gets hold of the code alone can do nothing with it.

use super::{Active, clean};
use crate::{
    App,
    error::{ApiError, ApiResult},
    secret,
    store::SessionKind,
};
use axum::{Json, extract::State};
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

pub async fn token(State(app): State<App>, Json(request): Json<TokenRequest>) -> ApiResult<Json<Token>> {
    let (user, name) = app
        .store
        .redeem_grant(&request.code, &secret::challenge(&request.verifier))
        .await?
        .ok_or(ApiError::SignInRequired)?;
    let (token, expires_at) = app.store.create_session(user, SessionKind::Device, &name).await?;
    Ok(Json(Token { token, expires_at }))
}
