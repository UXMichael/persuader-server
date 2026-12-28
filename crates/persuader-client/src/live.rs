//! The WebSocket on which a server tells at once what has changed. What the messages mean and when to connect again
//! is up to the pages that show it; here are only the connections of an application, whose window must not see
//! the token.

use crate::{Server, builder, send, server_url};
use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use reqwest::{StatusCode, header};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{sync::mpsc, time::timeout};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::{client::generate_key, derive_accept_key},
        protocol::{Role, WebSocketConfig},
    },
};

const CONNECT: Duration = Duration::from_secs(30);
/// Messages are short.
const MAX_MESSAGE: usize = 1 << 20;

/// The open connections of an application by the names that its window gives them.
#[derive(Default)]
pub struct LiveConnections(Mutex<HashMap<String, mpsc::UnboundedSender<String>>>);

impl LiveConnections {
    fn open(&self) -> MutexGuard<'_, HashMap<String, mpsc::UnboundedSender<String>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Connects and hands every message to `receive`, until the server or `close` ends it. `receive` returns
    /// whether it wants more. `name` must be new.
    pub async fn run(&self, name: &str, server: &Server, receive: impl FnMut(String) -> bool) -> Result<()> {
        let (sender, texts) = mpsc::unbounded_channel();
        {
            let mut open = self.open();
            ensure!(!open.contains_key(name), "there is already a connection {name}");
            open.insert(name.to_owned(), sender);
        }
        // Also when nobody waits for the result any more.
        let _entry = Entry(self, name);
        run(server, texts, receive).await
    }

    /// Does nothing when the connection has ended.
    pub fn send(&self, name: &str, text: String) {
        if let Some(connection) = self.open().get(name) {
            // The connection is just ending.
            let _ = connection.send(text);
        }
    }

    pub fn close(&self, name: &str) {
        self.open().remove(name);
    }
}

struct Entry<'a>(&'a LiveConnections, &'a str);

impl Drop for Entry<'_> {
    fn drop(&mut self) {
        self.0.close(self.1);
    }
}

async fn run(
    server: &Server,
    mut texts: mpsc::UnboundedReceiver<String>,
    mut receive: impl FnMut(String) -> bool,
) -> Result<()> {
    let mut socket = timeout(CONNECT, connect(server)).await.context("the server does not answer")??;
    loop {
        tokio::select! {
            message = socket.next() => match message.transpose()? {
                Some(Message::Text(text)) => {
                    if !receive(text.as_str().to_owned()) {
                        break;
                    }
                }
                Some(Message::Close(_)) | None => return Ok(()),
                // Pings are answered by the library.
                Some(_) => {}
            },
            text = texts.recv() => match text {
                Some(text) => socket.send(Message::Text(text.into())).await?,
                None => break,
            },
        }
    }
    // The server may be gone already.
    let _ = timeout(Duration::from_secs(5), socket.close(None)).await;
    Ok(())
}

async fn connect(server: &Server) -> Result<WebSocketStream<reqwest::Upgraded>> {
    // The address may come from a file that an earlier version has written.
    server_url(server.url.as_str())?;
    let key = generate_key();
    // No limit for the whole request: the connection stays open. HTTP/2 has no upgrade.
    let client = builder().http1_only().build().context("could not set up the HTTP client")?;
    let request = client
        .get(server.url.join("/api/v1/live")?)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(header::SEC_WEBSOCKET_KEY, &key);
    let response = send(server, request).await?;
    let status = response.status();
    ensure!(status == StatusCode::SWITCHING_PROTOCOLS, "the server refused the connection: {status}");
    let accepted = response.headers().get(header::SEC_WEBSOCKET_ACCEPT);
    ensure!(
        accepted.is_some_and(|value| value.as_bytes() == derive_accept_key(key.as_bytes()).as_bytes()),
        "{} is no persuader-server",
        server.url
    );
    let config =
        WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
    Ok(WebSocketStream::from_raw_socket(response.upgrade().await?, Role::Client, Some(config)).await)
}
