//! Asks the sign-in providers whether what was entered is right, and creates a user in Keycloak.

use super::issue;
use crate::{
    auth::ENTRA,
    config::check_tenant,
    error::{ApiError, ApiResult},
};
use reqwest::{Client, StatusCode, header::ACCEPT};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

#[derive(Debug, Clone, Deserialize)]
pub struct Form {
    pub id: String,
    /// The issuer or the address of GitHub; for Entra ID also only the tenant.
    pub url: String,
    pub client_id: String,
    pub client_secret: String,
}

fn invalid<T>(path: &str, message: &str) -> ApiResult<T> {
    Err(ApiError::Invalid(vec![issue(path, message)]))
}

impl Form {
    /// The checked address, without asking the provider.
    pub fn address(&self) -> ApiResult<Url> {
        let mut issues = Vec::new();
        let values =
            [("url", &self.url), ("client_id", &self.client_id), ("client_secret", &self.client_secret)];
        for (path, value) in values {
            if value.trim().is_empty() {
                issues.push(issue(path, "required"));
            }
        }
        if !issues.is_empty() {
            return Err(ApiError::Invalid(issues));
        }
        if !["github", "gitlab", "google", "keycloak", ENTRA].contains(&self.id.as_str()) {
            return invalid("id", "required");
        }
        let text = self.url.trim().trim_end_matches('/');
        let text = if self.id == ENTRA && !text.contains("://") {
            if !text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.')) {
                return invalid("url", "wrong_tenant");
            }
            format!("https://login.microsoftonline.com/{text}/v2.0")
        } else {
            text.to_owned()
        };
        match Url::parse(&text) {
            Ok(url) if matches!(url.scheme(), "http" | "https") && url.has_host() => {
                if self.id == ENTRA && check_tenant(&url).is_err() {
                    return invalid("url", "wrong_tenant");
                }
                Ok(url)
            }
            _ => invalid("url", "wrong_url"),
        }
    }
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    token_endpoint: Url,
}

/// Returns the address to save: Entra ID names a tenant by its id, whatever was entered.
pub async fn check(http: &Client, form: &Form, callback: &str) -> ApiResult<Url> {
    let mut url = form.address()?;
    let token_endpoint = if form.id == "github" {
        let endpoint = format!("{}/login/oauth/access_token", url.as_str().trim_end_matches('/'));
        Url::parse(&endpoint).map_err(anyhow::Error::from)?
    } else {
        let address = format!("{}/.well-known/openid-configuration", url.as_str().trim_end_matches('/'));
        let answer = match http.get(address).send().await {
            Ok(answer) => answer,
            Err(error) => return unreachable(&error),
        };
        let status = answer.status();
        // Entra ID answers 400 for a tenant that does not exist.
        if status.is_client_error() {
            return invalid("url", if form.id == ENTRA { "wrong_tenant" } else { "no_provider" });
        }
        let Ok(found) = answer.json::<Discovery>().await else { return invalid("url", "no_provider") };
        if form.id == ENTRA {
            let issuer = Url::parse(&found.issuer).ok();
            let Some(issuer) = issuer.filter(|issuer| check_tenant(issuer).is_ok()) else {
                return invalid("url", "wrong_tenant");
            };
            url = issuer;
        } else if found.issuer.trim_end_matches('/') != url.as_str().trim_end_matches('/') {
            // The sign-in would fail later, because the tokens name this other address.
            return invalid("url", &format!("The provider calls itself {}", found.issuer));
        }
        found.token_endpoint
    };

    // A code that nobody has given out: the provider looks at id and secret first. Entra ID looks at the code
    // first, so there the server signs in as itself, which every registered application may do.
    let mut request =
        vec![("client_id", form.client_id.trim()), ("client_secret", form.client_secret.trim())];
    if form.id == ENTRA {
        request.push(("grant_type", "client_credentials"));
        request.push(("scope", "https://graph.microsoft.com/.default"));
    } else {
        request.extend([
            ("grant_type", "authorization_code"),
            ("code", "persuader-server-setup"),
            ("redirect_uri", callback),
        ]);
    }
    let answer = http.post(token_endpoint).header(ACCEPT, "application/json").form(&request).send().await;
    let answer = match answer {
        Ok(answer) => answer,
        Err(error) => return unreachable(&error),
    };
    let status = answer.status();
    let body: Value = answer.json().await.unwrap_or_default();
    let error = body["error"].as_str().unwrap_or_default();
    // GitHub does not find an application without the right id.
    let refused = ["invalid_client", "unauthorized_client", "incorrect_client_credentials", "Not Found"];
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::NOT_FOUND || refused.contains(&error) {
        return invalid("client_secret", "wrong_client");
    }
    Ok(url)
}

fn unreachable<T>(error: &reqwest::Error) -> ApiResult<T> {
    tracing::warn!("the sign-in provider cannot be reached: {error:?}");
    invalid("url", "unreachable")
}

#[derive(Deserialize)]
pub struct KeycloakUser {
    /// Address of the realm.
    url: String,
    /// An administrator of Keycloak. Used once and never stored.
    admin: String,
    admin_password: String,
    username: String,
    email: String,
    first_name: String,
    last_name: String,
    password: String,
}

pub async fn create_user(http: &Client, form: &KeycloakUser) -> ApiResult<()> {
    let required = [
        ("admin", &form.admin),
        ("admin_password", &form.admin_password),
        ("username", &form.username),
        ("email", &form.email),
        ("first_name", &form.first_name),
        ("last_name", &form.last_name),
        ("password", &form.password),
    ];
    let issues: Vec<_> = required
        .into_iter()
        .filter(|(_, value)| value.trim().is_empty())
        .map(|(path, _)| issue(path, "required"))
        .collect();
    if !issues.is_empty() {
        return Err(ApiError::Invalid(issues));
    }
    let Some((base, realm)) = form.url.trim().trim_end_matches('/').rsplit_once("/realms/") else {
        return invalid("url", "wrong_url");
    };

    #[derive(Deserialize)]
    struct Token {
        access_token: String,
    }
    let sign_in = [
        ("grant_type", "password"),
        ("client_id", "admin-cli"),
        ("username", form.admin.trim()),
        ("password", &form.admin_password),
    ];
    let address = format!("{base}/realms/master/protocol/openid-connect/token");
    let answer = match http.post(address).form(&sign_in).send().await {
        Ok(answer) if answer.status().is_success() => answer,
        Ok(_) => return invalid("admin_password", "wrong_admin"),
        Err(error) => return unreachable(&error),
    };
    let token: Token = answer.json().await?;

    let user = json!({
        "username": form.username.trim(),
        "email": form.email.trim(),
        "emailVerified": true,
        "firstName": form.first_name.trim(),
        "lastName": form.last_name.trim(),
        "enabled": true,
        "credentials": [{ "type": "password", "value": form.password, "temporary": false }],
    });
    let answer = http
        .post(format!("{base}/admin/realms/{realm}/users"))
        .bearer_auth(token.access_token)
        .json(&user)
        .send()
        .await?;
    match answer.status() {
        status if status.is_success() => Ok(()),
        StatusCode::CONFLICT => invalid("username", "user_exists"),
        StatusCode::FORBIDDEN => invalid("admin", "not_allowed"),
        status => {
            // For example a rule for passwords.
            let body: Value = answer.json().await.unwrap_or_default();
            let reason = body["errorMessage"].as_str().or(body["error_description"].as_str());
            invalid("username", reason.unwrap_or(status.as_str()))
        }
    }
}
