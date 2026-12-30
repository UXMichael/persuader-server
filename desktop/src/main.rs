//! Desktop app to manage a persuader-server: the web interface of `web/` in a window of its own. The window
//! never sees a token; all requests go through this program.

// No console window behind the app in Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use persuader_client::{Answer, LiveConnections, Server, Servers, login, server_url};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Mutex, PoisonError},
};
use tauri::{State, Url, ipc::Channel};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use tokio::sync::Notify;

/// The file is shared with other persuader tools and read anew for every change.
#[derive(Default)]
struct App {
    writing: Mutex<()>,
    /// Ends a sign-in that waits for the browser.
    cancel: Notify,
}

impl App {
    fn change(&self, change: impl FnOnce(&mut Servers)) -> Result<Servers> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let path = servers_file()?;
        let mut servers = Servers::load(&path)?;
        change(&mut servers);
        servers.save(&path)?;
        Ok(servers)
    }
}

fn servers_file() -> Result<PathBuf> {
    Ok(persuader_config::state_dir().context("could not determine the home directory")?.join("servers.json"))
}

type Answered<T> = std::result::Result<T, String>;

fn text(error: anyhow::Error) -> String {
    format!("{error:#}")
}

/// `async`: reading the keychain may wait for the user, and the window must go on meanwhile.
///
/// The addresses of the known servers and whether there is a token for them.
#[tauri::command(async)]
fn servers() -> Answered<Vec<(Url, bool)>> {
    let servers = servers_file().and_then(|path| Servers::load(&path)).map_err(text)?;
    Ok(servers.servers.into_iter().map(|server| (server.url, server.token.is_some())).collect())
}

/// Signs in through the browser and returns the address of the server.
#[tauri::command]
async fn connect(handle: tauri::AppHandle, app: State<'_, App>, url: String) -> Answered<Url> {
    let url = server_url(&url).map_err(text)?;
    let open = |page: &Url| {
        handle.opener().open_url(page.as_str(), None::<&str>).context("could not open the browser")
    };
    let server = tokio::select! {
        server = login(&url, "persuader server (Desktop)", open) => server.map_err(text)?,
        _ = app.cancel.notified() => return Err("cancelled".into()),
    };
    let known = app.change(|servers| servers.set(server)).map_err(text)?;
    if known.find(&url).is_some_and(|server| !server.in_keychain()) {
        eprintln!("persuader server: there is no keychain, so the token is in a file that only you can read");
    }
    Ok(url)
}

#[tauri::command]
fn cancel_connect(app: State<'_, App>) {
    // Only a sign-in that waits right now; the next one starts afresh.
    app.cancel.notify_waiters();
}

/// Forgets the server and its token.
#[tauri::command(async)]
fn forget_server(app: State<'_, App>, url: Url) -> Answered<()> {
    app.change(|servers| servers.remove(&url)).map(drop).map_err(text)
}

/// Opens a page of a known server in the browser, for what needs the sign-in pages of a provider.
#[tauri::command(async)]
fn open_page(handle: tauri::AppHandle, url: Url, page: String) -> Answered<()> {
    let server = known(&url)?;
    let address = server.url.join(&page).map_err(|error| error.to_string())?;
    if address.origin() != server.url.origin() {
        return Err("this is no page of the server".into());
    }
    handle.opener().open_url(address.as_str(), None::<&str>).map_err(|error| error.to_string())
}

/// Opens a link of a document in the browser. Others wrote it, so it must not start another program.
#[tauri::command]
fn open_link(handle: tauri::AppHandle, url: Url) -> Answered<()> {
    if !is_web_page(&url) {
        return Err("this is no web page".into());
    }
    handle.opener().open_url(url.as_str(), None::<&str>).map_err(|error| error.to_string())
}

fn is_web_page(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

#[tauri::command]
async fn request(url: Url, method: String, path: String, body: Option<Value>) -> Answered<Answer> {
    persuader_client::request(&known(&url)?, &method, &path, body.as_ref()).await.map_err(text)
}

/// Lets the user choose where a file from the server goes. `content` is Base64; nothing opens the file.
#[tauri::command(async)]
fn save_file(handle: tauri::AppHandle, name: String, content: String) -> Answered<()> {
    let content = STANDARD.decode(content).map_err(|error| error.to_string())?;
    let Some(place) = handle.dialog().file().set_file_name(name).blocking_save_file() else {
        return Ok(());
    };
    let place = place.into_path().map_err(|error| error.to_string())?;
    std::fs::write(&place, content)
        .with_context(|| format!("could not write {}", place.display()))
        .map_err(text)
}

/// Keeps a connection on which a known server tells what has changed, until it ends or `close_live`. The window
/// gives it a new name.
#[tauri::command]
async fn open_live(
    connections: State<'_, LiveConnections>,
    url: Url,
    name: String,
    texts: Channel<String>,
) -> Answered<()> {
    connections.run(&name, &known(&url)?, |text| texts.send(text).is_ok()).await.map_err(text)
}

#[tauri::command]
fn send_live(connections: State<'_, LiveConnections>, name: String, text: String) {
    connections.send(&name, text);
}

#[tauri::command]
fn close_live(connections: State<'_, LiveConnections>, name: String) {
    connections.close(&name);
}

fn known(url: &Url) -> Answered<Server> {
    let servers = servers_file().and_then(|path| Servers::load(&path)).map_err(text)?;
    servers.find(url).cloned().ok_or_else(|| format!("{url} is no known server"))
}

/// Keeps the window on the app's own pages: no foreign page may load where the commands are available.
fn stay_in_app<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("stay-in-app").on_navigation(|_, url| is_app_url(url)).build()
}

fn is_app_url(url: &Url) -> bool {
    match (url.scheme(), url.host_str()) {
        ("tauri", _) | ("http" | "https", Some("tauri.localhost")) => true,
        // The Vite server of `tauri dev`.
        ("http", Some("localhost")) => cfg!(debug_assertions) && url.port() == Some(5180),
        _ => false,
    }
}

fn main() {
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(stay_in_app())
        .manage(App::default())
        .manage(LiveConnections::default())
        .invoke_handler(tauri::generate_handler![
            cancel_connect,
            close_live,
            connect,
            forget_server,
            open_live,
            open_link,
            open_page,
            request,
            save_file,
            send_live,
            servers
        ])
        .run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("persuader server could not start: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::{is_app_url, is_web_page};

    #[test]
    fn the_window_shows_only_the_app() {
        for (url, expected) in [
            ("tauri://localhost/users", true),
            ("https://tauri.localhost/", true),
            ("https://example.com/", false),
            ("http://localhost:8420/", false),
        ] {
            assert_eq!(is_app_url(&url.parse().unwrap()), expected, "{url}");
        }
    }

    #[test]
    fn links_open_only_web_pages() {
        for (url, expected) in
            [("https://example.com/a", true), ("file:///etc/passwd", false), ("ms-msdt:/id", false)]
        {
            assert_eq!(is_web_page(&url.parse().unwrap()), expected, "{url}");
        }
    }
}
