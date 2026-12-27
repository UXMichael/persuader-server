//! Signs in through the user's browser; `src/auth/device.rs` of the server describes the steps.

use crate::{Server, http};
use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{TryRngCore, rngs::OsRng};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use url::Url;

/// Time for the user to sign in.
const PATIENCE: Duration = Duration::from_secs(600);
const PAGE: &str = "<!doctype html><meta charset=utf-8><title>persuader</title>\
    <body style=\"font:16px system-ui;margin:15vh auto;max-width:32em;text-align:center\">\
    <h1>persuader</h1><p>Angemeldet. Du kannst dieses Fenster schlie&szlig;en.\
    <p>Signed in. You can close this window.";

fn random() -> Result<String> {
    let mut bytes = [0u8; 32];
    OsRng.try_fill_bytes(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Signs in to the server at `url`. `name` is the tool in the user's list of devices, `open` opens a page in
/// the browser. Dropping the future gives up.
pub async fn login(url: &Url, name: &str, open: impl FnOnce(&Url) -> Result<()>) -> Result<Server> {
    let listener = TcpListener::bind("127.0.0.1:0").await.context("could not wait for the browser")?;
    let (state, verifier) = (random()?, random()?);
    let mut page = url.join("/connect")?;
    page.query_pairs_mut()
        .append_pair("name", name)
        .append_pair("port", &listener.local_addr()?.port().to_string())
        .append_pair("state", &state)
        .append_pair("challenge", &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())));
    open(&page)?;

    let code = timeout(PATIENCE, wait_for_code(&listener, &state)).await.context("nobody signed in")??;
    #[derive(Deserialize)]
    struct Token {
        token: String,
    }
    let response = http()?
        .post(url.join("/api/v1/device/token")?)
        .json(&json!({ "code": code, "verifier": verifier }))
        .send()
        .await
        .with_context(|| format!("could not reach {url}"))?;
    if !response.status().is_success() {
        bail!("the server refused the sign-in ({})", response.status());
    }
    let Token { token } = response.json().await.context("the server sent no token")?;
    Ok(Server { url: url.clone(), token: Some(token) })
}

/// Other programs and pages can call the port, too: only the right state counts.
async fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        // One silent connection must not keep the browser waiting for long.
        if let Ok(Ok(Some(code))) = timeout(Duration::from_secs(3), answer(&mut stream, state)).await {
            return Ok(code);
        }
    }
}

async fn answer(stream: &mut TcpStream, state: &str) -> Result<Option<String>> {
    let mut request = Vec::new();
    let mut buffer = [0u8; 2048];
    while !request.windows(4).any(|end| end == b"\r\n\r\n") && request.len() < 32 * 1024 {
        match stream.read(&mut buffer).await? {
            0 => break,
            length => request.extend_from_slice(&buffer[..length]),
        }
    }
    let code = code_of(&String::from_utf8_lossy(&request), state);
    let (status, page) = if code.is_some() { ("200 OK", PAGE) } else { ("404 Not Found", "") };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Referrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        page.len()
    );
    // The code is there, even when the browser does not wait for the page.
    let _ = stream.write_all(format!("{head}{page}").as_bytes()).await;
    let _ = stream.shutdown().await;
    Ok(code)
}

fn code_of(request: &str, state: &str) -> Option<String> {
    let path = request.strip_prefix("GET ")?.split(' ').next()?;
    let url = Url::parse("http://127.0.0.1").ok()?.join(path).ok()?;
    let value =
        |name: &str| url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    (url.path() == "/callback" && value("state")? == state).then(|| value("code")).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_state_brings_a_code() {
        let request = |path: &str| format!("GET {path} HTTP/1.1\r\n\r\n");
        assert_eq!(code_of(&request("/callback?code=c&state=s"), "s").as_deref(), Some("c"));
        assert_eq!(code_of(&request("/callback?code=c&state=x"), "s"), None);
        assert_eq!(code_of(&request("/other?code=c&state=s"), "s"), None);
        assert_eq!(code_of("POST /callback?code=c&state=s HTTP/1.1", "s"), None);
    }

    /// A browser that calls the wrong address first, and a server that answers with a token.
    #[tokio::test]
    async fn a_code_becomes_a_token() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", server.local_addr().unwrap())).unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = server.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let _ = stream.read(&mut request).await;
            let body = r#"{"token":"t"}"#;
            let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            stream.write_all(answer.as_bytes()).await.unwrap();
        });
        let result = login(&url, "Test tool", |page| {
            let value = |name: &str| page.query_pairs().find(|(key, _)| key == name).unwrap().1.into_owned();
            assert_eq!(
                (page.path(), value("name"), value("challenge").len()),
                ("/connect", "Test tool".into(), 43)
            );
            let back = format!("http://127.0.0.1:{}/callback?code=c&state=", value("port"));
            let state = value("state");
            tokio::spawn(async move {
                assert_eq!(reqwest::get(format!("{back}wrong")).await.unwrap().status(), 404);
                assert_eq!(reqwest::get(format!("{back}{state}")).await.unwrap().status(), 200);
            });
            Ok(())
        });
        assert_eq!(result.await.unwrap().token.as_deref(), Some("t"));
    }
}
