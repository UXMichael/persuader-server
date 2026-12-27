//! The persuader-servers of a user, for every persuader tool: signing in through the browser, the tokens and
//! the requests. A user can have several servers.

pub mod extensions;
pub mod knowledge;
mod login;
mod servers;

pub use login::login;
pub use servers::{Server, Servers};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::Value;
use std::{net::Ipv4Addr, time::Duration};
use url::{Host, Url};

/// The answer of a server, also one that refuses the request.
#[derive(Debug, Serialize)]
pub struct Answer {
    pub status: u16,
    /// Null when there is none.
    pub body: Value,
}

/// Checks and completes the address of a server as a user types it.
pub fn server_url(text: &str) -> Result<Url> {
    let text = text.trim().trim_end_matches('/');
    let text = if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
    let url = Url::parse(&text).context("this is no address")?;
    ensure!(
        url.path() == "/" && url.query().is_none() && url.fragment().is_none(),
        "the address must have no path"
    );
    ensure!(url.username().is_empty() && url.password().is_none(), "the address must have no user name");
    match url.scheme() {
        "https" => Ok(url),
        "http" if is_local(&url) => Ok(url),
        "http" => bail!("use https: your token would travel in plain text"),
        _ => bail!("the address must start with https://"),
    }
}

/// Without encryption only on this computer and in the own network.
fn is_local(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost" || !name.contains('.'),
        Some(Host::Ipv4(address)) => address.is_loopback() || Ipv4Addr::is_private(&address),
        Some(Host::Ipv6(address)) => address.is_loopback() || address.is_unique_local(),
        None => false,
    }
}

fn http() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        // The token goes to this server and nowhere else.
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(20))
        // The server may have to read a long document before it answers.
        .timeout(Duration::from_secs(120))
        .user_agent("persuader-client")
        .build()
        .context("could not set up the HTTP client")
}

/// Sends a request to the interface of a server; `path` starts with `/api/v1/`.
pub async fn request(server: &Server, method: &str, path: &str, body: Option<&Value>) -> Result<Answer> {
    let url = server.url.join(path)?;
    ensure!(
        path.starts_with('/') && url.origin() == server.url.origin() && url.path().starts_with("/api/v1/"),
        "{path} is no address of the interface"
    );
    let method = method.parse().context("this is no HTTP method")?;
    let mut request = http()?.request(method, url);
    if let Some(token) = &server.token {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.with_context(|| format!("could not reach {}", server.url))?;
    let status = response.status().as_u16();
    let text = response.text().await?;
    let body = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).with_context(|| format!("{} is no persuader-server", server.url))?
    };
    Ok(Answer { status, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_completed_and_need_encryption_outside_of_the_own_network() {
        assert_eq!(server_url(" config.example.com/ ").unwrap().as_str(), "https://config.example.com/");
        for local in ["http://localhost:8420", "http://192.168.178.2:8420", "http://nas:8420"] {
            assert!(server_url(local).is_ok(), "{local}");
        }
        for wrong in
            ["http://config.example.com", "ftp://x", "https://a.example/path", "https://u:p@a.example", ""]
        {
            assert!(server_url(wrong).is_err(), "{wrong}");
        }
    }

    #[tokio::test]
    async fn requests_only_go_to_the_interface() {
        let server = Server { url: server_url("http://localhost:1").unwrap(), token: Some("secret".into()) };
        for path in
            ["//evil.example/api/v1/me", "https://evil.example/api/v1/me", "/api/v1/../../auth", "/health"]
        {
            let error = request(&server, "GET", path, None).await.unwrap_err();
            assert!(error.to_string().contains("no address of the interface"), "{path}: {error}");
        }
    }
}
