//! OpenID Connect: GitLab, Google, Keycloak and Microsoft Entra ID. The library checks signature, issuer, audience, expiry and
//! nonce of the ID token.

use super::{Auth, ENTRA, Provider, Request, clean};
use crate::store::Account;
use anyhow::{Context, Result, anyhow};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, HttpRequest, HttpResponse, IssuerUrl, Nonce,
    PkceCodeVerifier, RedirectUrl, Scope, TokenResponse,
    core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata},
};
use std::{
    collections::HashMap,
    pin::Pin,
    sync::Mutex,
    time::{Duration, Instant},
};
use url::Url;

/// Providers change their keys now and then.
const FRESH: Duration = Duration::from_secs(600);

/// What the providers say about themselves. It is read with the first sign-in, so the server also starts
/// while a provider cannot be reached.
#[derive(Default)]
pub struct Discovery(Mutex<HashMap<&'static str, (Instant, CoreProviderMetadata)>>);

impl Discovery {
    async fn get(&self, auth: &Auth, provider: &Provider) -> Result<CoreProviderMetadata> {
        let known =
            self.0.lock().map_err(|_| anyhow!("the provider cache is broken"))?.get(provider.id).cloned();
        if let Some((read, metadata)) = known
            && read.elapsed() < FRESH
        {
            return Ok(metadata);
        }
        let metadata =
            CoreProviderMetadata::discover_async(IssuerUrl::new(provider.issuer())?, &sender(&auth.http))
                .await
                .with_context(|| {
                    format!("could not read the OpenID configuration of {}", provider.issuer())
                })?;
        self.0
            .lock()
            .map_err(|_| anyhow!("the provider cache is broken"))?
            .insert(provider.id, (Instant::now(), metadata.clone()));
        Ok(metadata)
    }
}

/// Sends the requests of the library, which knows only an older reqwest by itself.
fn sender(http: &reqwest::Client) -> impl Fn(HttpRequest) -> Answer + use<> {
    let http = http.clone();
    move |request| {
        let http = http.clone();
        Box::pin(async move {
            let mut response = http.execute(request.try_into()?).await?;
            let (status, headers) = (response.status(), std::mem::take(response.headers_mut()));
            let mut answer = HttpResponse::new(response.bytes().await?.into());
            *answer.status_mut() = status;
            *answer.headers_mut() = headers;
            Ok(answer)
        })
    }
}

type Answer = Pin<Box<dyn Future<Output = reqwest::Result<HttpResponse>> + Send>>;

pub async fn authorize_url(
    auth: &Auth,
    provider: &Provider,
    request: &Request<'_>,
    code_challenge: String,
) -> Result<Url> {
    let metadata = auth.discovery.get(auth, provider).await?;
    let client =
        CoreClient::from_provider_metadata(metadata, ClientId::new(provider.client_id.clone()), None)
            .set_redirect_uri(RedirectUrl::new(request.redirect_uri.to_owned())?);
    let (state, nonce) = (request.state.to_owned(), request.nonce.to_owned());
    let (url, _, _) = client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            || CsrfToken::new(state),
            || Nonce::new(nonce),
        )
        .add_scope(Scope::new("email".into()))
        .add_scope(Scope::new("profile".into()))
        .add_extra_param("code_challenge", code_challenge)
        .add_extra_param("code_challenge_method", "S256")
        .url();
    Ok(url)
}

pub async fn account(
    auth: &Auth,
    provider: &Provider,
    request: &Request<'_>,
    code: String,
) -> Result<Account> {
    let metadata = auth.discovery.get(auth, provider).await?;
    let secret = ClientSecret::new(provider.client_secret.clone());
    let client =
        CoreClient::from_provider_metadata(metadata, ClientId::new(provider.client_id.clone()), Some(secret))
            .set_redirect_uri(RedirectUrl::new(request.redirect_uri.to_owned())?);
    let answer = client
        .exchange_code(AuthorizationCode::new(code))?
        .set_pkce_verifier(PkceCodeVerifier::new(request.pkce_verifier.to_owned()))
        .request_async(&sender(&auth.http))
        .await
        .context("the provider refused the code")?;
    let token = answer.id_token().context("the provider sent no ID token")?;
    let claims = token
        .claims(&client.id_token_verifier(), &Nonce::new(request.nonce.to_owned()))
        .context("the ID token is not valid")?;

    let subject = claims.subject().to_string();
    // Entra ID never says whether an address is confirmed. It is that of the one tenant that may sign in, whose
    // administrators manage it, so it is good enough to be shown, but not to make somebody an administrator.
    let confirmed = claims.email_verified() == Some(true) || provider.id == ENTRA;
    let email = claims.email().filter(|_| confirmed).map(|email| email.to_string());
    let login = claims
        .preferred_username()
        .map(|name| clean(name, 120))
        .or_else(|| claims.email().map(|email| clean(email, 120)))
        .filter(|login| !login.is_empty())
        .unwrap_or_else(|| subject.clone());
    let name = claims
        .name()
        .and_then(|names| names.get(None))
        .map(|name| clean(name, 120))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| login.clone());
    Ok(Account { provider: provider.id, issuer: provider.issuer(), subject, login, name, email })
}
