//! GitHub signs in with plain OAuth 2.0, not with OpenID Connect: the user comes from its API.

use super::{Auth, Provider, Request, clean};
use crate::store::Account;
use anyhow::{Context, Result, bail};
use reqwest::header::ACCEPT;
use serde::{Deserialize, de::DeserializeOwned};
use url::Url;

pub fn authorize_url(provider: &Provider, request: &Request<'_>, code_challenge: &str) -> Result<Url> {
    let mut url = Url::parse(&format!("{}/login/oauth/authorize", provider.issuer()))?;
    url.query_pairs_mut()
        .append_pair("client_id", &provider.client_id)
        .append_pair("redirect_uri", request.redirect_uri)
        .append_pair("scope", "read:user user:email")
        .append_pair("state", request.state)
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "S256");
    Ok(url)
}

/// GitHub answers mistakes with status 200, too.
#[derive(Deserialize)]
struct TokenAnswer {
    access_token: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct GitHubUser {
    id: u64,
    login: String,
    name: Option<String>,
}

#[derive(Deserialize)]
struct Email {
    email: String,
    primary: bool,
    verified: bool,
}

pub async fn account(
    auth: &Auth,
    provider: &Provider,
    request: &Request<'_>,
    code: String,
) -> Result<Account> {
    let answer: TokenAnswer = auth
        .http
        .post(format!("{}/login/oauth/access_token", provider.issuer()))
        .header(ACCEPT, "application/json")
        .form(&[
            ("client_id", provider.client_id.as_str()),
            ("client_secret", &provider.client_secret),
            ("code", &code),
            ("redirect_uri", request.redirect_uri),
            ("code_verifier", request.pkce_verifier),
        ])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
        .context("could not read the token")?;
    let Some(token) = answer.access_token else {
        bail!("GitHub gave no token: {}", answer.error.unwrap_or_default());
    };
    let user: GitHubUser = get(auth, provider, &token, "/user").await?;
    let emails: Vec<Email> = get(auth, provider, &token, "/user/emails").await?;
    let name = user.name.map(|name| clean(&name, 120)).filter(|name| !name.is_empty());
    Ok(Account {
        provider: provider.id,
        issuer: provider.issuer(),
        subject: user.id.to_string(),
        name: name.unwrap_or_else(|| user.login.clone()),
        login: user.login,
        email: emails.into_iter().find(|email| email.primary && email.verified).map(|email| email.email),
    })
}

async fn get<T: DeserializeOwned>(auth: &Auth, provider: &Provider, token: &str, path: &str) -> Result<T> {
    // GitHub Enterprise has its API below its own address.
    let api = match provider.url.host_str() {
        Some("github.com") => "https://api.github.com".to_owned(),
        _ => format!("{}/api/v3", provider.issuer()),
    };
    auth.http
        .get(format!("{api}{path}"))
        .header(ACCEPT, "application/vnd.github+json")
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
        .with_context(|| format!("could not read {path}"))
}
