//! Signing in with an account of another provider.
//!
//! - Browsers: `/auth/login/<provider>` goes to the provider, which comes back to `/auth/callback/<provider>`.
//!   The session is a cookie.
//! - persuader tools: they open the page `/connect` in the user's browser. After the user has confirmed there,
//!   the tool gets a one-time code on a local port and exchanges it for a token (`device.rs`). They never see
//!   the provider, and every provider works in them.

mod device;
mod github;
mod oidc;
mod proof;
mod session;

pub use session::{Active, Admin, Caller, authorization, run_user};

use crate::{
    App,
    error::{ApiError, ApiResult},
    secret::{challenge, random},
    store::{Account, Linked, LoginAttempt, SessionKind},
};
use anyhow::{Context, Result};
use axum::{
    Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use session::{LOGIN_COOKIE, SESSION_COOKIE, cookie, set_cookie};
use std::time::Duration;
use url::Url;
use uuid::Uuid;

/// The id of Microsoft Entra ID.
pub const ENTRA: &str = "entra";

/// A place to sign in, as the options describe it.
#[derive(Debug, Clone)]
pub struct Provider {
    pub id: &'static str,
    pub label: &'static str,
    /// The issuer, or the address of GitHub.
    pub url: Url,
    pub client_id: String,
    pub client_secret: String,
}

impl Provider {
    /// Whether the provider knows this server: it is turned on without that, but cannot be used yet.
    pub fn ready(&self) -> bool {
        !self.client_id.is_empty() && !self.client_secret.is_empty()
    }

    pub fn callback(&self, public_url: &Url) -> String {
        format!("{public_url}auth/callback/{}", self.id)
    }

    fn issuer(&self) -> String {
        self.url.as_str().trim_end_matches('/').to_owned()
    }
}

/// What a client shows of a provider.
#[derive(Debug, Serialize)]
pub struct ProviderInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub ready: bool,
}

/// What belongs to one sign-in and comes back from the provider or is needed then.
struct Request<'a> {
    redirect_uri: &'a str,
    state: &'a str,
    nonce: &'a str,
    pkce_verifier: &'a str,
}

pub struct Auth {
    providers: Vec<Provider>,
    http: reqwest::Client,
    discovery: oidc::Discovery,
}

impl Auth {
    pub fn new(providers: Vec<Provider>) -> Result<Self> {
        let http = reqwest::Client::builder()
            // A provider must not send the server elsewhere.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .user_agent("persuader-server")
            .build()
            .context("could not set up the HTTP client")?;
        Ok(Self { providers, http, discovery: Default::default() })
    }

    pub fn log_state(&self, public_url: &Url) {
        for provider in &self.providers {
            let callback = provider.callback(public_url);
            if provider.ready() {
                tracing::info!("sign-in with {}: ready, callback {callback}", provider.label);
            } else {
                tracing::warn!(
                    "sign-in with {}: client id or secret is missing, callback {callback}",
                    provider.label
                );
            }
        }
    }

    pub fn providers(&self) -> &[Provider] {
        &self.providers
    }

    pub fn infos(&self) -> Vec<ProviderInfo> {
        self.providers.iter().map(|p| ProviderInfo { id: p.id, label: p.label, ready: p.ready() }).collect()
    }

    fn provider(&self, id: &str) -> ApiResult<&Provider> {
        let provider = self.providers.iter().find(|provider| provider.id == id).ok_or(ApiError::NotFound)?;
        if provider.ready() { Ok(provider) } else { Err(ApiError::ProviderNotReady) }
    }

    async fn authorize_url(&self, provider: &Provider, request: &Request<'_>) -> Result<Url> {
        let code_challenge = challenge(request.pkce_verifier);
        match provider.id {
            "github" => github::authorize_url(provider, request, &code_challenge),
            _ => oidc::authorize_url(self, provider, request, code_challenge).await,
        }
    }

    async fn account(&self, provider: &Provider, request: &Request<'_>, code: String) -> Result<Account> {
        let account = match provider.id {
            "github" => github::account(self, provider, request, code).await,
            _ => oidc::account(self, provider, request, code).await,
        };
        account.with_context(|| format!("signing in with {} failed", provider.label))
    }
}

pub fn router() -> Router<App> {
    Router::new()
        .route("/auth/login/{provider}", get(login))
        .route("/auth/callback/{provider}", get(callback))
        .route("/api/v1/me/identities/{provider}", post(link))
        .route("/api/v1/device/grants", post(device::grant))
        .route("/api/v1/device/token", post(device::token))
}

#[derive(Deserialize)]
struct LoginQuery {
    return_to: Option<String>,
}

async fn login(State(app): State<App>, Path(id): Path<String>, Query(query): Query<LoginQuery>) -> Response {
    let return_to = query.return_to.filter(|page| is_own_page(page)).unwrap_or_else(|| "/".into());
    match start(&app, &id, return_to, None).await {
        Ok((url, cookie)) => ([(header::SET_COOKIE, cookie)], Redirect::to(url.as_str())).into_response(),
        Err(error) => failed(error),
    }
}

#[derive(Serialize)]
struct LinkStart {
    url: Url,
}

/// Connects another account to the signed-in user. The browser has to go to the address of the answer.
async fn link(State(app): State<App>, Path(id): Path<String>, Active(caller): Active) -> ApiResult<Response> {
    let (url, cookie) = start(&app, &id, "/account".into(), Some(caller.user.id)).await?;
    Ok(([(header::SET_COOKIE, cookie)], axum::Json(LinkStart { url })).into_response())
}

/// Remembers a new sign-in and returns the page of the provider and the cookie that ties it to this browser.
async fn start(
    app: &App,
    id: &str,
    return_to: String,
    link_user: Option<Uuid>,
) -> ApiResult<(Url, HeaderValue)> {
    let provider = app.auth.provider(id)?;
    let (state, browser) = (random()?, random()?);
    let attempt = LoginAttempt {
        provider: id.to_owned(),
        nonce: random()?,
        pkce_verifier: random()?,
        return_to,
        link_user,
    };
    let redirect_uri = provider.callback(&app.options.public_url);
    let request = Request {
        redirect_uri: &redirect_uri,
        state: &state,
        nonce: &attempt.nonce,
        pkce_verifier: &attempt.pkce_verifier,
    };
    let url = app.auth.authorize_url(provider, &request).await?;
    app.store.start_login(&state, &browser, &attempt).await?;
    Ok((url, set_cookie(LOGIN_COOKIE, &browser, 600, app.options.https())?))
}

#[derive(Deserialize)]
struct CallbackQuery {
    #[serde(default)]
    state: String,
    #[serde(default)]
    code: String,
    error: Option<String>,
}

async fn callback(
    State(app): State<App>,
    Path(id): Path<String>,
    Query(query): Query<CallbackQuery>,
    headers: HeaderMap,
) -> Response {
    finish(&app, &id, query, &headers).await.unwrap_or_else(failed)
}

async fn finish(app: &App, id: &str, query: CallbackQuery, headers: &HeaderMap) -> ApiResult<Response> {
    let provider = app.auth.provider(id)?;
    let browser = cookie(headers, LOGIN_COOKIE).unwrap_or_default();
    let attempt = app
        .store
        .finish_login(&query.state, browser)
        .await?
        .filter(|attempt| attempt.provider == id)
        .ok_or(ApiError::BadRequest("login_expired"))?;
    if query.error.is_some() || query.code.is_empty() {
        return Err(ApiError::BadRequest("login_cancelled"));
    }
    let redirect_uri = provider.callback(&app.options.public_url);
    let request = Request {
        redirect_uri: &redirect_uri,
        state: &query.state,
        nonce: &attempt.nonce,
        pkce_verifier: &attempt.pkce_verifier,
    };
    let account = app.auth.account(provider, &request, query.code).await?;

    if let Some(user) = attempt.link_user {
        // Somebody else may have signed in here in the meantime.
        let current = Caller::from_cookie(app, headers).await?;
        if current.is_none_or(|caller| caller.user.id != user) {
            return Err(ApiError::BadRequest("login_expired"));
        }
        return match app.store.link(&account, user).await? {
            Linked::Done => Ok(Redirect::to(&attempt.return_to).into_response()),
            Linked::Taken => Err(ApiError::BadRequest("account_taken")),
        };
    }

    // Microsoft warns against deciding anything by the address in a token of Entra ID.
    let admin = account.provider != ENTRA
        && account.email.as_deref().is_some_and(|email| app.options.is_admin(email));
    let user = app.store.sign_in(&account, admin).await?;
    if user.state == crate::store::State::Blocked {
        return Err(ApiError::BadRequest("blocked"));
    }
    let (token, _) = app.store.create_session(user.id, SessionKind::Web, &browser_name(headers)).await?;
    let secure = app.options.https();
    let mut response = Redirect::to(&attempt.return_to).into_response();
    // The cookie ends with the session in the database at the latest.
    response.headers_mut().append(header::SET_COOKIE, set_cookie(SESSION_COOKIE, &token, 7 * 86400, secure)?);
    response.headers_mut().append(header::SET_COOKIE, set_cookie(LOGIN_COOKIE, "", 0, secure)?);
    Ok(response)
}

/// Back to the sign-in page, which words the reason.
fn failed(error: ApiError) -> Response {
    let reason = match error {
        ApiError::BadRequest(reason) => reason,
        ApiError::ProviderNotReady => "provider_not_ready",
        ApiError::NotFound => "provider_unknown",
        other => {
            tracing::warn!("sign-in failed: {other:?}");
            "login_failed"
        }
    };
    Redirect::to(&format!("/?login_error={reason}")).into_response()
}

/// Only pages of this server, never `//other.example`.
fn is_own_page(page: &str) -> bool {
    let mut characters = page.chars();
    characters.next() == Some('/')
        && !matches!(characters.next(), Some('/' | '\\'))
        && !page.chars().any(|c| c.is_control() || c == '\\')
}

/// The name of a browser session in the list of devices: browser and system.
fn browser_name(headers: &HeaderMap) -> String {
    let agent = headers.get(header::USER_AGENT).and_then(|value| value.to_str().ok()).unwrap_or_default();
    let find = |names: &[(&'static str, &'static str)]| {
        names.iter().find(|(needle, _)| agent.contains(needle)).map(|(_, name)| *name)
    };
    let browser =
        find(&[("Edg/", "Edge"), ("Firefox/", "Firefox"), ("Chrome/", "Chrome"), ("Safari/", "Safari")]);
    let system = find(&[
        ("Windows", "Windows"),
        ("Android", "Android"),
        ("iPhone", "iOS"),
        ("Mac OS X", "macOS"),
        ("Linux", "Linux"),
    ]);
    [browser.unwrap_or("Browser"), system.unwrap_or_default()].join(" ").trim().to_owned()
}

/// Names come from outside: no control characters, not too long.
fn clean(name: &str, max: usize) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(max).collect();
    name.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_own_pages_are_returned_to() {
        assert!(is_own_page("/") && is_own_page("/connect?port=1&state=x"));
        for page in ["", "//evil.example", "/\\evil.example", "https://evil.example", "/a\nb", "account"] {
            assert!(!is_own_page(page), "{page}");
        }
    }

    #[test]
    fn a_browser_session_is_named_after_browser_and_system() {
        let mut headers = HeaderMap::new();
        assert_eq!(browser_name(&headers), "Browser");
        let agent = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/140.0 Safari/537.36 Edg/140.0";
        headers.insert(header::USER_AGENT, HeaderValue::from_static(agent));
        assert_eq!(browser_name(&headers), "Edge Windows");
    }
}
