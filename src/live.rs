//! Tells clients at once when something changes that they show: one WebSocket for each client at `/api/v1/live`.
//!
//! Every change of a board counts up its `revision` in the database, in the same transaction. Each server reads
//! the revisions of the boards that its clients watch: at once after a change of its own, otherwise twice a second.
//! So clients of other servers hear of it, too, with every kind of database. A message only says which board has
//! changed. The client then loads it, which checks the rights, so a lost message does no harm: the next one, or the
//! first one after connecting again, has the newest revision.
//!
//! Everything around the boards is the overview: teams, portfolios, programmes, projects, their people, documents and
//! boards. It has one stamp in the database, which every change replaces, also one on a board, because the overview
//! counts the work items. Whoever is signed in may hear that something has changed there, but not what.
//!
//! The messages are JSON with a `type`; both sides ignore types that they do not know.

use crate::{
    App,
    auth::{Active, Caller},
    error::{ApiError, ApiResult},
    projects::board_revision,
    store::{State as UserState, Store},
};
use anyhow::{Result, ensure};
use axum::{
    Router,
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, header},
    response::Response,
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tokio::{
    sync::watch,
    time::{MissedTickBehavior, interval, interval_at, timeout},
};
use uuid::Uuid;

/// How long a change that was made at another server may stay unnoticed.
const LOOK: Duration = Duration::from_millis(500);
/// The client hears something at least this often, so that both sides notice a dead connection.
const ALIVE: Duration = Duration::from_secs(25);
const SILENCE: Duration = Duration::from_secs(80);
/// How soon a sign-out or a lost right ends the messages.
const CHECK: Duration = Duration::from_secs(60);
/// For a client that does not read any more.
const SEND: Duration = Duration::from_secs(20);
const MAX_MESSAGE: usize = 16 * 1024;
const MAX_BOARDS: usize = 100;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request {
    /// All boards that the client wants to hear of; it replaces the list before.
    Watch {
        boards: HashSet<Uuid>,
        #[serde(default)]
        overview: bool,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum News {
    /// The first message, and one from time to time.
    Alive,
    /// The answer to `watch` and every change.
    Board { id: Uuid, revision: i64 },
    /// The board was deleted, or the user may not see it (any more).
    Gone { id: Uuid },
    /// Like `board`, for the overview.
    Overview,
}

pub fn router() -> Router<App> {
    Router::new().route("/api/v1/live", get(connect))
}

async fn connect(
    State(app): State<App>,
    Active(caller): Active,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
    // Browsers let every page open a WebSocket and add the cookie. Only the origin tells who is asking.
    if !headers.contains_key(header::AUTHORIZATION) {
        let origin = headers.get(header::ORIGIN).and_then(|value| value.to_str().ok());
        if origin != Some(&app.options.public_url.origin().ascii_serialization()) {
            return Err(ApiError::Forbidden);
        }
    }
    let upgrade = upgrade.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE);
    Ok(upgrade.on_upgrade(async move |socket| {
        let watches = Watches::new(app.live.clone());
        let mut connection = Connection { app, caller, socket, watches, overview: None };
        if let Err(error) = connection.serve().await {
            tracing::debug!("a live connection has ended: {error:#}");
        }
    }))
}

struct Connection {
    app: App,
    caller: Caller,
    socket: WebSocket,
    watches: Watches,
    /// Whether the client watches the overview.
    overview: Option<watch::Receiver<Option<Value>>>,
}

impl Connection {
    /// Until the client leaves or must sign in again. Clients connect again after an error.
    async fn serve(&mut self) -> Result<()> {
        let mut alive = interval(ALIVE);
        let mut check = interval_at(tokio::time::Instant::now() + CHECK, CHECK);
        check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut heard = Instant::now();
        loop {
            tokio::select! {
                message = self.socket.recv() => {
                    heard = Instant::now();
                    match message.transpose()? {
                        Some(Message::Text(text)) => self.answer(&text).await?,
                        Some(Message::Close(_)) | None => return Ok(()),
                        Some(_) => {}
                    }
                }
                news = self.watches.news.changed() => {
                    news?;
                    for news in self.watches.changes() {
                        self.send(&news).await?;
                    }
                }
                news = changed(&mut self.overview) => {
                    news?;
                    self.send(&News::Overview).await?;
                }
                _ = alive.tick() => {
                    ensure!(heard.elapsed() < SILENCE, "the client is silent");
                    self.send(&News::Alive).await?;
                    // Browsers answer it by themselves.
                    timeout(SEND, self.socket.send(Message::Ping(Default::default()))).await??;
                }
                _ = check.tick() => {
                    if !self.is_signed_in().await? {
                        return Ok(());
                    }
                    self.watch(self.watches.boards(), false).await?;
                }
            }
        }
    }

    async fn send(&mut self, news: &News) -> Result<()> {
        let text = serde_json::to_string(news)?;
        Ok(timeout(SEND, self.socket.send(Message::Text(text.into()))).await??)
    }

    async fn answer(&mut self, text: &str) -> Result<()> {
        match serde_json::from_str(text)? {
            Request::Watch { boards, overview } => {
                ensure!(boards.len() <= MAX_BOARDS, "too many boards");
                if !overview {
                    self.overview = None;
                } else if self.overview.is_none() {
                    // First, so that nothing is missed between the answer and the next change.
                    self.overview = Some(self.app.live.overview.subscribe());
                    self.send(&News::Overview).await?;
                }
                self.watches.keep(&boards);
                self.watch(boards, true).await
            }
            Request::Unknown => Ok(()),
        }
    }

    /// Checks the rights for these boards. The client hears of those that have changed or are lost, or of `all`.
    async fn watch(&mut self, boards: HashSet<Uuid>, all: bool) -> Result<()> {
        for id in boards {
            let news = match board_revision(&self.app, &self.caller, id).await {
                Ok(revision) => {
                    let (revision, is_new) = self.watches.add(id, revision);
                    (all || is_new).then_some(News::Board { id, revision })
                }
                Err(ApiError::NotFound) => {
                    self.watches.remove(id);
                    Some(News::Gone { id })
                }
                Err(ApiError::Internal(error)) => return Err(error),
                Err(_) => anyhow::bail!("the board cannot be opened"),
            };
            if let Some(news) = news {
                self.send(&news).await?;
            }
        }
        Ok(())
    }

    async fn is_signed_in(&mut self) -> Result<bool> {
        match self.app.store.user_of_session(self.caller.session).await? {
            Some(user) if user.state == UserState::Active => {
                self.caller.user = user;
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

/// Waits forever for a client that does not watch the overview.
async fn changed(overview: &mut Option<watch::Receiver<Option<Value>>>) -> Result<()> {
    match overview {
        Some(overview) => Ok(overview.changed().await?),
        None => std::future::pending().await,
    }
}

struct Watched {
    /// Connections that watch it.
    watchers: usize,
    /// None after it was deleted.
    revision: Option<i64>,
}

/// What the clients of this server watch.
pub struct Live {
    boards: Mutex<HashMap<Uuid, Watched>>,
    /// Wakes the connections when a board has changed.
    news: watch::Sender<()>,
    /// The stamp of the overview. It is read only while somebody watches, so it can be an old one for a new watcher,
    /// who is then told once more than necessary.
    overview: watch::Sender<Option<Value>>,
}

impl Live {
    pub fn new() -> Self {
        Self { boards: Mutex::default(), news: watch::Sender::new(()), overview: watch::Sender::new(None) }
    }

    fn boards(&self) -> MutexGuard<'_, HashMap<Uuid, Watched>> {
        self.boards.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Looks for changes as long as the server runs.
    pub async fn run(&self, store: &Store) {
        let mut look = interval(LOOK);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut has_failed = false;
        loop {
            tokio::select! {
                _ = look.tick() => {}
                _ = store.news() => {}
            }
            let result = self.look(store).await;
            // Not twice a second as long as the database is away.
            if let Err(error) = &result
                && !has_failed
            {
                tracing::warn!("could not look for changes: {error:#}");
            }
            has_failed = result.is_err();
        }
    }

    async fn look(&self, store: &Store) -> Result<()> {
        if self.overview.receiver_count() > 0 {
            let stamp = store.stamp().await?;
            self.overview.send_if_modified(|known| {
                let is_new = *known != stamp;
                *known = stamp;
                is_new
            });
        }
        let ids: Vec<_> = self.boards().keys().copied().collect();
        if ids.is_empty() {
            return Ok(());
        }
        let revisions = store.revisions(&ids).await?;
        let mut has_news = false;
        let mut boards = self.boards();
        for id in ids {
            let Some(board) = boards.get_mut(&id) else { continue };
            // A client may have started to watch it with a newer one in the meantime.
            let revision =
                revisions.get(&id).map(|read| board.revision.map_or(*read, |known| known.max(*read)));
            has_news |= board.revision != revision;
            board.revision = revision;
        }
        drop(boards);
        if has_news {
            self.news.send_replace(());
        }
        Ok(())
    }
}

/// The boards that one client watches, with the revision that it knows.
struct Watches {
    live: Arc<Live>,
    news: watch::Receiver<()>,
    known: HashMap<Uuid, i64>,
}

impl Watches {
    fn new(live: Arc<Live>) -> Self {
        Self { news: live.news.subscribe(), known: HashMap::new(), live }
    }

    fn boards(&self) -> HashSet<Uuid> {
        self.known.keys().copied().collect()
    }

    /// Returns the newest revision and whether the client does not know it yet.
    fn add(&mut self, id: Uuid, revision: i64) -> (i64, bool) {
        let mut boards = self.live.boards();
        let board = boards.entry(id).or_insert(Watched { watchers: 0, revision: None });
        // Older than what the others know when it was read just before a change.
        let revision = board.revision.map_or(revision, |known| known.max(revision));
        board.revision = Some(revision);
        let known = self.known.insert(id, revision);
        if known.is_none() {
            board.watchers += 1;
        }
        (revision, known != Some(revision))
    }

    fn remove(&mut self, id: Uuid) {
        if self.known.remove(&id).is_none() {
            return;
        }
        let mut boards = self.live.boards();
        if let Some(board) = boards.get_mut(&id) {
            board.watchers -= 1;
            if board.watchers == 0 {
                boards.remove(&id);
            }
        }
    }

    fn keep(&mut self, wanted: &HashSet<Uuid>) {
        for id in self.boards().difference(wanted) {
            self.remove(*id);
        }
    }

    /// What has changed since the client was told the last time.
    fn changes(&mut self) -> Vec<News> {
        let mut news = Vec::new();
        {
            let boards = self.live.boards();
            for (id, known) in &mut self.known {
                match boards.get(id).and_then(|board| board.revision) {
                    Some(revision) if revision == *known => {}
                    Some(revision) => {
                        *known = revision;
                        news.push(News::Board { id: *id, revision });
                    }
                    None => news.push(News::Gone { id: *id }),
                }
            }
        }
        for gone in &news {
            if let News::Gone { id } = gone {
                self.remove(*id);
            }
        }
        news
    }
}

impl Drop for Watches {
    fn drop(&mut self) {
        self.keep(&HashSet::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_board_is_forgotten_with_its_last_watcher() {
        let live = Arc::new(Live::new());
        let id = Uuid::new_v4();
        let (mut one, mut other) = (Watches::new(live.clone()), Watches::new(live.clone()));
        assert_eq!(one.add(id, 3), (3, true));
        assert_eq!(one.add(id, 3), (3, false));
        // Read before a change that the server knows already.
        assert_eq!(other.add(id, 2), (3, true));
        drop(one);
        assert_eq!(live.boards()[&id].watchers, 1);
        live.boards().get_mut(&id).unwrap().revision = Some(5);
        assert_eq!(other.changes(), [News::Board { id, revision: 5 }]);
        assert_eq!(other.changes(), []);
        live.boards().get_mut(&id).unwrap().revision = None;
        assert_eq!(other.changes(), [News::Gone { id }]);
        assert!(live.boards().is_empty() && other.known.is_empty());
    }

    #[test]
    fn messages_of_newer_clients_are_ignored() {
        assert!(matches!(serde_json::from_str(r#"{"type":"typing","item":1}"#).unwrap(), Request::Unknown));
    }
}
