//! The persuader-servers of a user, for every persuader tool: signing in through the browser, the tokens and
//! the requests. A user can have several servers.
//!
//! Loading and saving `Servers` may wait for the user, whom the keychain asks for permission.

pub mod extensions;
mod key;
mod keychain;
pub mod knowledge;
mod live;
mod login;
mod servers;
pub mod sync;

pub use key::DeviceKey;
pub use live::LiveConnections;
pub use login::login;
pub use servers::{Server, Servers};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{RequestBuilder, Response, header, tls};
use serde::Serialize;
use serde_json::Value;
use std::{
    sync::atomic::{AtomicI64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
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
        "http" if is_this_computer(&url) => Ok(url),
        "http" => bail!("use https: your token would travel in plain text"),
        _ => bail!("the address must start with https://"),
    }
}

/// The only place without encryption: in the own network, too, others can listen.
fn is_this_computer(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

fn http() -> Result<reqwest::Client> {
    // The server may have to read a long document before it answers.
    builder().timeout(Duration::from_secs(120)).build().context("could not set up the HTTP client")
}

/// What applies to every connection.
fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        // The token goes to this server and nowhere else.
        .redirect(reqwest::redirect::Policy::none())
        .min_tls_version(tls::Version::TLS_1_3)
        .connect_timeout(Duration::from_secs(20))
        .user_agent("persuader-client")
}

/// How far the clock of this computer is behind that of the servers, in seconds. Servers accept a proof for a short
/// time only, and the clocks of users are often wrong.
static CLOCK_ERROR: AtomicI64 = AtomicI64::new(0);

fn now() -> i64 {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    time.as_secs() as i64
}

/// Sends a request with a proof of the device key, and once more when only the clock was wrong. `token` is missing
/// while the tool asks for one.
async fn send_with_key(request: RequestBuilder, key: &DeviceKey, token: Option<&str>) -> Result<Response> {
    let send = async || {
        let (client, request) = request.try_clone().context("the request cannot be repeated")?.build_split();
        let mut request = request?;
        let time = now() + CLOCK_ERROR.load(Ordering::Relaxed);
        let proof = key.proof(request.method().as_str(), request.url(), token, time)?;
        request.headers_mut().insert("dpop", proof.parse()?);
        anyhow::Ok(client.execute(request).await?)
    };
    let response = send().await?;
    if response.headers().get("x-persuader-proof").is_none_or(|value| value != "expired") {
        return Ok(response);
    }
    let date = response.headers().get(header::DATE).and_then(|value| value.to_str().ok());
    let Some(date) = date.and_then(|date| httpdate::parse_http_date(date).ok()) else { return Ok(response) };
    let server = date.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    CLOCK_ERROR.store(server - now(), Ordering::Relaxed);
    send().await
}

/// Sends a request with the token of the user.
async fn send(server: &Server, request: RequestBuilder) -> Result<Response> {
    let response = match (&server.token, &server.key) {
        (Some(token), Some(key)) => {
            let request = request.header(header::AUTHORIZATION, format!("DPoP {token}"));
            send_with_key(request, key, Some(token)).await
        }
        (Some(token), None) => request.bearer_auth(token).send().await.map_err(Into::into),
        (None, _) => request.send().await.map_err(Into::into),
    };
    response.with_context(|| format!("could not reach {}", server.url))
}

async fn send_request(server: &Server, method: &str, path: &str, body: Option<&Value>) -> Result<Response> {
    // The address may come from a file that an earlier version has written.
    server_url(server.url.as_str())?;
    let url = server.url.join(path)?;
    ensure!(
        path.starts_with('/') && url.origin() == server.url.origin() && url.path().starts_with("/api/v1/"),
        "{path} is no address of the interface"
    );
    let method = method.parse().context("this is no HTTP method")?;
    let mut request = http()?.request(method, url);
    if let Some(body) = body {
        request = request.json(body);
    }
    send(server, request).await
}

/// Sends a request to the interface of a server; `path` starts with `/api/v1/`.
pub async fn request(server: &Server, method: &str, path: &str, body: Option<&Value>) -> Result<Answer> {
    let response = send_request(server, method, path, body).await?;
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
    fn addresses_are_completed_and_need_encryption_outside_of_this_computer() {
        assert_eq!(server_url(" config.example.com/ ").unwrap().as_str(), "https://config.example.com/");
        for local in ["http://localhost:8420", "http://127.0.0.1:8420", "http://[::1]:8420"] {
            assert!(server_url(local).is_ok(), "{local}");
        }
        for wrong in [
            "http://192.168.178.2:8420",
            "http://nas:8420",
            "http://config.example.com",
            "ftp://x",
            "https://a.example/path",
            "https://u:p@a.example",
            "",
        ] {
            assert!(server_url(wrong).is_err(), "{wrong}");
        }
    }

    #[tokio::test]
    async fn requests_only_go_to_the_interface() {
        let server = Server::new(server_url("http://localhost:1").unwrap(), Some("secret".into()), None);
        for path in
            ["//evil.example/api/v1/me", "https://evil.example/api/v1/me", "/api/v1/../../auth", "/health"]
        {
            let error = request(&server, "GET", path, None).await.unwrap_err();
            assert!(error.to_string().contains("no address of the interface"), "{path}: {error}");
        }
    }

    /// A server whose clock is an hour ahead: it refuses the first proof and accepts the second.
    #[tokio::test]
    async fn a_wrong_clock_is_corrected() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = server_url(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let ahead = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(3600));
        let times = tokio::spawn(async move {
            let mut times = Vec::new();
            for head in
                [format!("401 Unauthorized\r\nX-Persuader-Proof: expired\r\nDate: {ahead}"), "200 OK".into()]
            {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 8192];
                let length = stream.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..length]).into_owned();
                let proof = request.lines().find_map(|line| line.strip_prefix("dpop: ")).unwrap();
                let claims = base64::Engine::decode(
                    &base64::engine::general_purpose::URL_SAFE_NO_PAD,
                    proof.split('.').nth(1).unwrap(),
                );
                let claims: Value = serde_json::from_slice(&claims.unwrap()).unwrap();
                times.push(claims["iat"].as_i64().unwrap());
                let answer = format!("HTTP/1.1 {head}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
            times
        });
        let server = Server::new(url, Some("t".into()), Some(DeviceKey::new().unwrap()));
        assert_eq!(request(&server, "GET", "/api/v1/me", None).await.unwrap().status, 200);
        let times = times.await.unwrap();
        assert!((3595..=3605).contains(&(times[1] - times[0])), "{times:?}");
    }
}
