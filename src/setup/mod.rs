//! `persuader-server setup`: installs a server in a folder. A page in the browser asks for the database, the sign-in
//! providers and the first administrator.
//!
//! - Only this computer reaches the page, and every request needs the key that is in its address.
//! - Nothing is changed before the last step. Then the shared settings go into the database, the rest into `.env`,
//!   and the server starts as a program of its own, exactly as it will later.
//! - A database that already has an installation makes this a further server of it, which takes over the settings,
//!   or the user names another database for a separate one.

mod database;
mod env_file;
mod provider;
#[cfg(test)]
mod tests;

use crate::{
    config::SetupOptions,
    db::{Db, create, migrate},
    error::{ApiError, ApiResult, Issue},
    secret::{hash, random},
    settings::{ProviderSettings, SecretKey, Settings},
    store::Store,
    web,
};
use anyhow::{Context, Result, anyhow};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderValue, header},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{any, get, post},
};
use database::{Contents, Form as DatabaseForm, Found};
use provider::{Form as ProviderForm, KeycloakUser};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{Mutex, Notify},
};
use tower_http::set_header::SetResponseHeaderLayer;
use url::Url;

const KEY_HEADER: &str = "x-persuader-setup";
const PAGE: &str = "setup.html";
const START_TIMEOUT: Duration = Duration::from_secs(60);

fn issue(path: &str, message: &str) -> Issue {
    Issue { path: path.into(), message: message.into() }
}

/// The running setup.
struct Setup {
    /// Of the page, not of the installation.
    key: String,
    /// Where the setup was started.
    folder: PathBuf,
    http: reqwest::Client,
    /// Also keeps two installations from running at the same time.
    server: Mutex<Option<Child>>,
    /// Off in tests, where the program is the test itself.
    start: bool,
    finished: Notify,
    /// Somebody wants the program to end.
    stopped: AtomicBool,
}

type Shared = Arc<Setup>;

impl Setup {
    fn new(folder: PathBuf, start: bool) -> Result<Self> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .user_agent("persuader-server")
            .build()?;
        Ok(Self {
            key: random()?,
            folder,
            http,
            server: Mutex::default(),
            start,
            finished: Notify::new(),
            stopped: AtomicBool::new(false),
        })
    }

    /// A value in the `.env` file of the folder where the setup was started.
    fn known(&self, name: &str) -> Result<Option<String>> {
        let mut values = env_file::read(&self.folder)?;
        Ok(values.remove(&format!("PERSUADER_SERVER_{name}")).filter(|value| !value.is_empty()))
    }

    fn database(&self, form: &DatabaseForm) -> ApiResult<Url> {
        form.url(self.known("DATABASE_URL")?.as_deref())
    }

    /// The key of the installation: what was entered, or the one of this folder.
    fn secret_key(&self, entered: &str) -> Result<Option<String>> {
        match entered.trim() {
            "" => self.known("SECRET_KEY"),
            entered => Ok(Some(entered.to_owned())),
        }
    }

    fn fitting_key(&self, entered: &str, settings: &Settings) -> ApiResult<String> {
        let key = self.secret_key(entered)?;
        key.filter(|key| SecretKey::parse(key).is_ok_and(|key| settings.fits(&key)))
            .ok_or_else(|| ApiError::Invalid(vec![issue("key", "wrong_key")]))
    }
}

pub async fn run(options: &SetupOptions) -> Result<()> {
    let folder = std::env::current_dir().context("could not find the current folder")?;
    let setup = Arc::new(Setup::new(folder, true)?);
    web::check(None);
    let local = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = match tokio::net::TcpListener::bind(local(options.port)).await {
        Ok(listener) => listener,
        Err(_) => tokio::net::TcpListener::bind(local(0)).await.context("could not open a port")?,
    };
    let port = listener.local_addr()?.port();
    // Behind `#`, so that it is neither sent nor logged.
    let page = format!("http://127.0.0.1:{port}/{PAGE}#{}", setup.key);
    println!("Install persuader-server in {}", setup.folder.display());
    println!("Go on in the browser: {page}");
    println!(
        "On another computer: ssh -L {port}:127.0.0.1:{port} <this computer>, then open the address there."
    );
    if !options.no_browser {
        open::that_detached(&page).ok();
    }
    let finished = setup.clone();
    axum::serve(listener, router(setup.clone()))
        .with_graceful_shutdown(async move {
            tokio::select! {
                () = finished.finished.notified() => {}
                () = crate::shutdown() => finished.stopped.store(true, Ordering::Relaxed),
            }
        })
        .await?;
    let Some(mut server) = setup.server.lock().await.take() else {
        println!("Nothing was installed.");
        return Ok(());
    };
    println!("The server is running. Ctrl+C ends it.");
    tokio::select! {
        status = server.wait() => println!("the server has ended: {}", status?),
        () = async {
            if !setup.stopped.load(Ordering::Relaxed) {
                crate::shutdown().await;
            }
        } => {
            // Ctrl+C reaches it, too, and it signs off; what a service manager sends does not. After that it is ended.
            #[cfg(unix)]
            if let Some(id) = server.id() {
                Command::new("kill").arg(id.to_string()).status().await.ok();
            }
            tokio::time::timeout(Duration::from_secs(10), server.wait()).await.ok();
        }
    }
    Ok(())
}

fn router(setup: Shared) -> Router {
    let policy = SetResponseHeaderLayer::overriding(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(crate::CSP),
    );
    let referrer =
        SetResponseHeaderLayer::overriding(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    let api = Router::new()
        .route("/api/setup", get(state))
        .route("/api/setup/database", post(look))
        .route("/api/setup/key", post(check_key))
        .route("/api/setup/provider", post(check_provider))
        .route("/api/setup/keycloak-user", post(keycloak_user))
        .route("/api/setup/install", post(install))
        .route("/api/{*path}", any(|| async { ApiError::NotFound }))
        .layer(middleware::from_fn_with_state(setup.clone(), allowed));
    Router::new()
        .route("/", get(|| async { Redirect::to(PAGE) }))
        .merge(api)
        .merge(web::serve(None))
        .layer(policy)
        .layer(referrer)
        .with_state(setup)
}

/// Other pages in the browser and other users of the computer do not know the key.
async fn allowed(State(setup): State<Shared>, request: Request, next: Next) -> Response {
    let sent = request.headers().get(KEY_HEADER).and_then(|key| key.to_str().ok()).unwrap_or_default();
    // Comparing hashes tells nothing through the time it takes.
    if hash(sent) != hash(&setup.key) {
        return ApiError::Forbidden.into_response();
    }
    next.run(request).await
}

#[derive(Serialize)]
struct Start {
    version: &'static str,
    folder: PathBuf,
    /// The server that is set up in this folder already.
    existing: Option<Existing>,
    suggested: Suggested,
}

#[derive(Serialize)]
struct Existing {
    /// `null` when its address cannot be read.
    database: Option<DatabaseForm>,
    listen: Option<String>,
    name: Option<String>,
}

#[derive(Serialize)]
struct Suggested {
    /// A folder without a server.
    folder: PathBuf,
    port: u16,
    name: String,
}

async fn state(State(setup): State<Shared>) -> ApiResult<Json<Start>> {
    let existing = env_file::path(&setup.folder).exists().then(|| -> Result<_> {
        Ok(Existing {
            database: setup.known("DATABASE_URL")?.as_deref().and_then(DatabaseForm::of),
            listen: setup.known("LISTEN")?,
            name: setup.known("NAME")?,
        })
    });
    let existing = existing.transpose()?;
    let folders = std::iter::once(setup.folder.clone())
        .chain((2..100).map(|number| setup.folder.join(format!("instance-{number}"))));
    let folder = folders.into_iter().find(|folder| !env_file::path(folder).exists());
    let free = |port: &u16| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok();
    let port = (8420..8425).chain(8426..8500).find(free).unwrap_or(8420);
    let computer = hostname::get().ok().and_then(|name| name.into_string().ok()).unwrap_or_default();
    // Two servers on one computer need names that can be told apart.
    let name = if port == 8420 { computer } else { format!("{computer}-{port}") };
    Ok(Json(Start {
        version: env!("CARGO_PKG_VERSION"),
        suggested: Suggested { folder: folder.unwrap_or_else(|| setup.folder.clone()), port, name },
        folder: setup.folder.clone(),
        existing,
    }))
}

async fn look(State(setup): State<Shared>, Json(form): Json<DatabaseForm>) -> ApiResult<Json<Found>> {
    let url = setup.database(&form)?;
    Ok(Json(database::look(&url, |settings| setup.fitting_key("", settings).is_ok()).await?))
}

#[derive(Deserialize)]
struct KeyCheck {
    database: DatabaseForm,
    key: String,
}

async fn check_key(State(setup): State<Shared>, Json(form): Json<KeyCheck>) -> ApiResult<Json<()>> {
    let db = Db::connect(setup.database(&form.database)?.as_str()).await?;
    let settings = database::settings(&Store::new(db)).await?.ok_or(ApiError::NotFound)?;
    setup.fitting_key(&form.key, &settings)?;
    Ok(Json(()))
}

#[derive(Deserialize)]
struct ProviderCheck {
    #[serde(flatten)]
    provider: ProviderForm,
    public_url: String,
}

#[derive(Serialize)]
struct Checked {
    url: Url,
}

async fn check_provider(
    State(setup): State<Shared>,
    Json(form): Json<ProviderCheck>,
) -> ApiResult<Json<Checked>> {
    let callback = format!("{}auth/callback/{}", public_url(&form.public_url)?, form.provider.id);
    Ok(Json(Checked { url: provider::check(&setup.http, &form.provider, &callback).await? }))
}

async fn keycloak_user(State(setup): State<Shared>, Json(form): Json<KeycloakUser>) -> ApiResult<Json<()>> {
    provider::create_user(&setup.http, &form).await?;
    Ok(Json(()))
}

fn public_url(text: &str) -> ApiResult<Url> {
    let url = Url::parse(text.trim()).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
    });
    url.ok_or_else(|| ApiError::Invalid(vec![issue("public_url", "wrong_public_url")]))
}

#[derive(Deserialize)]
struct Install {
    database: DatabaseForm,
    /// Given when the database has shared settings already.
    existing: Option<Join>,
    folder: PathBuf,
    /// Change the server that is set up in the folder.
    replace: bool,
    listen: String,
    public_url: String,
    name: String,
    /// Empty when the settings are taken over.
    providers: Vec<ProviderForm>,
}

#[derive(Deserialize)]
struct Join {
    /// Empty for the one of this folder.
    key: String,
    /// Set the sign-in up again for all servers, instead of taking it over.
    change: bool,
}

#[derive(Debug, Serialize)]
struct Installed {
    folder: PathBuf,
    program: PathBuf,
    /// Where to go on: the page that makes the first administrator, or the start page.
    url: Url,
    needs_admin: bool,
    /// Where the former `.env` file is.
    former: Option<PathBuf>,
}

async fn install(State(setup): State<Shared>, Json(form): Json<Install>) -> ApiResult<Json<Installed>> {
    let mut server = setup.server.lock().await;
    if server.is_some() {
        return Err(ApiError::BadRequest("The server is installed already."));
    }
    // Everything that can be wrong comes before the first change.
    let listen: SocketAddr = match form.listen.trim().parse() {
        Ok(listen) => listen,
        Err(_) => return Err(ApiError::Invalid(vec![issue("listen", "wrong_listen")])),
    };
    let public_url = public_url(&form.public_url)?;
    if form.folder.as_os_str().is_empty() {
        return Err(ApiError::Invalid(vec![issue("folder", "required")]));
    }
    let folder = std::path::absolute(setup.folder.join(&form.folder))?;
    if env_file::path(&folder).exists() && !(form.replace && folder == setup.folder) {
        return Err(ApiError::Invalid(vec![issue("folder", "folder_in_use")]));
    }
    if let Err(error) = std::net::TcpListener::bind(listen) {
        tracing::warn!("{listen}: {error}");
        return Err(ApiError::Invalid(vec![issue("listen", "port_in_use")]));
    }
    let mut providers = Vec::new();
    for provider in &form.providers {
        providers.push((provider, provider.address()?));
    }

    let database_url = setup.database(&form.database)?;
    let failed =
        |error: &dyn std::fmt::Display| ApiError::Invalid(vec![issue("database", &error.to_string())]);
    let found = database::look(&database_url, |_| false).await?;
    let known = if found.state() == Contents::Missing {
        None
    } else {
        let db = Db::connect(database_url.as_str()).await.map_err(|error| failed(&error))?;
        database::settings(&Store::new(db)).await?
    };
    // `None` stands for settings that are taken over.
    let (key, saved) = match (&known, &form.existing) {
        // Somebody has installed a server since the page has asked.
        (Some(_), None) => return Err(ApiError::Outdated),
        (Some(known), Some(join)) => (setup.fitting_key(&join.key, known)?, join.change),
        (None, _) => (SecretKey::generate()?, true),
    };
    let settings = if saved {
        if providers.is_empty() {
            return Err(ApiError::Invalid(vec![issue("providers", "required")]));
        }
        let cipher = SecretKey::parse(&key)?;
        let sealed = providers.into_iter().map(|(provider, url)| {
            let client_secret = cipher.seal(&provider.id, provider.client_secret.trim())?;
            let client_id = provider.client_id.trim().to_owned();
            Ok((provider.id.clone(), ProviderSettings { url, client_id, client_secret }))
        });
        Some(Settings { public_url: public_url.clone(), providers: sealed.collect::<Result<_>>()? })
    } else {
        None
    };
    std::fs::create_dir_all(&folder).with_context(|| format!("could not create {}", folder.display()))?;

    if found.state() == Contents::Missing {
        create::create(&database_url).await.map_err(|error| failed(&error))?;
    }
    let db = Db::connect(database_url.as_str()).await.map_err(|error| failed(&error))?;
    migrate::run(&db).await.map_err(|error| failed(&format!("{error:#}")))?;
    let store = Store::new(db);
    if let Some(settings) = &settings {
        store.save_settings(settings).await?;
    }
    let shared_url = settings.or(known).map(|settings| settings.public_url);

    let mut values =
        vec![("DATABASE_URL", database_url.to_string()), ("SECRET_KEY", key), ("LISTEN", listen.to_string())];
    if !form.name.trim().is_empty() {
        values.push(("NAME", form.name.trim().to_owned()));
    }
    if shared_url.as_ref() != Some(&public_url) {
        values.push(("PUBLIC_URL", public_url.to_string()));
    }
    // In development the web interface is not in the program, and found only from the folder of the repository.
    if cfg!(not(feature = "bundled-web")) && folder != setup.folder {
        let web = setup.folder.join("web").join("dist");
        values.push(("WEB_DIR", web.display().to_string()));
    }
    let former = env_file::write(&folder, &values)?;

    if setup.start {
        *server = Some(start(&setup.http, &folder, listen).await?);
    }
    let program = std::env::current_exe().context("could not find the program")?;
    let needs_admin = !store.has_admin().await?;
    let mut url = public_url;
    if needs_admin {
        url.set_path("/claim-admin");
        url.set_fragment(Some(&store.new_admin_claim().await?));
    }
    let finished = setup.clone();
    // Not before the page has the answer.
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        finished.finished.notify_one();
    });
    Ok(Json(Installed { folder, program, url, needs_admin, former }))
}

/// Starts the server in its folder and waits until it answers.
async fn start(http: &reqwest::Client, folder: &Path, listen: SocketAddr) -> ApiResult<Child> {
    let mut command = Command::new(std::env::current_exe().context("could not find the program")?);
    command.current_dir(folder).stdin(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = command.spawn().context("could not start the server")?;
    let output = child.stderr.take().context("the server has no output")?;
    let last = Arc::new(std::sync::Mutex::new(String::new()));
    let line_of = last.clone();
    // Its log goes on here as long as it runs.
    let log = tokio::spawn(async move {
        let mut lines = BufReader::new(output).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            eprintln!("{line}");
            if let Ok(mut last) = line_of.lock() {
                *last = line;
            }
        }
    });

    let ip = match listen.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    let health = format!("http://{}/health", SocketAddr::new(ip, listen.port()));
    let begun = std::time::Instant::now();
    while begun.elapsed() < START_TIMEOUT {
        if child.try_wait().map_err(anyhow::Error::from)?.is_some() {
            log.await.ok();
            let reason = last.lock().map(|line| line.clone()).unwrap_or_default();
            return Err(ApiError::Invalid(vec![issue("start", &reason)]));
        }
        if http.get(&health).send().await.is_ok_and(|answer| answer.status().is_success()) {
            return Ok(child);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Err(ApiError::Internal(anyhow!("the server does not answer at {health}")))
}
