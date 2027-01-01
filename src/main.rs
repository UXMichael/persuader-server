//! persuader-server: users, sign-in, environment profiles, projects and boards for the persuader tools.
//!
//! The server keeps nothing in memory that another one would need. Everything is in the database, also sessions
//! and sign-ins under way, so any number of servers with the same database can run behind a load balancer.

mod api;
mod attachments;
mod auth;
mod backup;
mod config;
mod db;
mod error;
mod extensions;
mod knowledge;
mod live;
mod milestones;
mod plugins;
mod pm2;
mod profiles;
mod projects;
mod runners;
mod schedules;
mod secret;
mod settings;
mod setup;
mod store;
mod system;
#[cfg(test)]
mod tests;
mod units;
mod update;
mod web;
mod workflows;

use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    http::{HeaderValue, header},
    response::Response,
};
use config::{Command, Options};
use db::{Db, migrate};
use std::{io::IsTerminal, sync::Arc, time::Duration};
use store::Store;
use tower_http::{set_header::SetResponseHeaderLayer, trace::TraceLayer};
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

const CSP: &str = "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; \
                   object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

#[derive(Clone)]
pub struct App {
    pub store: Store,
    pub options: Arc<Options>,
    pub auth: Arc<auth::Auth>,
    pub knowledge: Arc<knowledge::Knowledge>,
    pub live: Arc<live::Live>,
    pub plugins: Arc<plugins::Plugins>,
}

impl App {
    fn new(store: Store, options: Options) -> Result<Self> {
        options.check()?;
        let auth = auth::Auth::new(options.providers()?)?;
        let knowledge = Arc::new(knowledge::Knowledge::new(store.clone(), &options)?);
        let plugins = Arc::new(plugins::Plugins::new(store.clone()));
        Ok(Self {
            store,
            options: Arc::new(options),
            auth: Arc::new(auth),
            knowledge,
            live: Arc::new(live::Live::new()),
            plugins,
        })
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    // The setup reads the `.env` file itself: its values must not win over what the user enters.
    if let (Options { command: Some(Command::Setup(setup)), .. }, _) = Options::read() {
        log();
        return setup::run(&setup).await;
    }
    match dotenvy::dotenv() {
        Err(error) if !error.not_found() => return Err(error).context("could not read the .env file"),
        _ => {}
    }
    log();
    let (mut options, matches) = Options::read();
    let listen = options.listen;
    if let Some(Command::Update(update)) = &options.command
        && update.check
    {
        return update::check(&options.update_url).await;
    }
    ensure!(
        !options.database_url.is_empty(),
        "no server is set up in this folder: run `persuader-server setup`, or set PERSUADER_SERVER_DATABASE_URL"
    );
    let db = Db::connect(&options.database_url).await.context("could not connect to the database")?;
    if let Some(command) = options.command.clone() {
        return run(command, &db, &options).await;
    }
    if options.auto_migrate {
        migrate::run(&db).await.context("could not update the database")?;
    }
    let status = migrate::status(&db).await?;
    ensure!(
        status.pending.is_empty(),
        "the tables of the database are out of date, run `persuader-server migrate`"
    );
    if status.is_newer() {
        tracing::warn!(
            "the database was updated by a newer version of persuader-server, update this one, too"
        );
    }
    let store = Store::new(db);
    if let Some(settings) = store.settings().await? {
        options.complete(&matches, &settings).context("the shared settings in the database")?;
    }
    let id = Uuid::new_v4();
    let app = App::new(store.clone(), options)?;
    app.auth.log_state(&app.options.public_url);
    if app.options.refused_by_tools() {
        tracing::warn!("persuader tools do not connect to {}: they need https", app.options.public_url);
    }
    web::check(app.options.web_dir.as_deref());

    let name = app.options.name.clone().or_else(|| hostname::get().ok()?.into_string().ok());
    let name = name.unwrap_or_else(|| listen.to_string());
    let reports = tokio::spawn(system::report(store.clone(), id, name));
    // Every server cleans up; the others then find nothing.
    let cleaner = store.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(600));
        loop {
            interval.tick().await;
            if let Err(error) = cleaner.delete_expired().await {
                tracing::warn!("could not delete expired sessions: {error:#}");
            }
        }
    });

    let knowledge = app.knowledge.clone();
    tokio::spawn(async move { knowledge.run().await });
    let (live, boards) = (app.live.clone(), store.clone());
    tokio::spawn(async move { live.run(&boards).await });

    tokio::spawn(schedules::run(app.clone()));

    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("could not listen on {listen}"))?;
    tracing::info!("listening on http://{listen}, public address {}", app.options.public_url);
    axum::serve(listener, router(app)).with_graceful_shutdown(shutdown()).await?;
    reports.abort();
    if let Err(error) = store.remove_server(id).await {
        tracing::warn!("could not sign off this server: {error:#}");
    }
    Ok(())
}

fn log() {
    // The driver for SQL Server reports every step of every statement, and errors that the server handles or reports
    // itself. LanceDB reports every file.
    let filter = || EnvFilter::new("info,mssql_tds=off,mssql_rs=warn,lance=warn");
    tracing_subscriber::fmt()
        // The commands answer on the standard output.
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| filter()))
        .init();
}

async fn run(command: Command, db: &Db, options: &Options) -> Result<()> {
    match command {
        Command::Setup(options) => setup::run(&options).await,
        Command::Migrate { check, json } => update_tables(db, check, json).await,
        Command::Backup { file } => {
            let rows = backup::write(db, &file).await?;
            println!("saved {rows} rows to {}", file.display());
            Ok(())
        }
        Command::Restore { file } => {
            let rows = backup::restore(db, &file).await?;
            println!("restored {rows} rows from {}", file.display());
            Ok(())
        }
        Command::Update(update) => update::run(db, options, &update).await,
    }
}

async fn update_tables(db: &Db, check: bool, json: bool) -> Result<()> {
    let before = migrate::status(db).await?;
    if json {
        println!("{}", serde_json::to_string(&before)?);
        return Ok(());
    }
    println!("{}, tables at version {}", db.kind().label(), before.current());
    if before.pending.is_empty() {
        println!("up to date");
    } else if check {
        println!("to do: {}", before.pending.join(", "));
    } else {
        migrate::run(db).await?;
        println!("updated to version {}", migrate::latest());
    }
    Ok(())
}

fn router(app: App) -> Router {
    let header = |name, value| SetResponseHeaderLayer::overriding(name, HeaderValue::from_static(value));
    let dynamic = api::router()
        .merge(projects::router())
        .merge(attachments::router())
        .merge(milestones::router())
        .merge(units::router())
        .merge(workflows::router())
        .merge(runners::router())
        .merge(schedules::router())
        .merge(live::router())
        .merge(knowledge::router())
        .merge(extensions::router())
        .merge(plugins::router())
        .merge(auth::router())
        .layer(header(header::CACHE_CONTROL, "no-store"));
    // From now on browsers come with HTTPS only, also when somebody types http://.
    let transport = app.options.https().then(|| HeaderValue::from_static("max-age=31536000"));
    Router::new()
        .merge(dynamic)
        .merge(web::serve(app.options.web_dir.as_deref()))
        .layer(SetResponseHeaderLayer::overriding(header::STRICT_TRANSPORT_SECURITY, move |_: &Response| {
            transport.clone()
        }))
        .layer(header(header::CONTENT_SECURITY_POLICY, CSP))
        .layer(header(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(header(header::REFERRER_POLICY, "no-referrer"))
        // Without the query: it carries the codes of a sign-in.
        .layer(TraceLayer::new_for_http().make_span_with(|request: &axum::extract::Request| {
            tracing::info_span!("request", method = %request.method(), path = request.uri().path())
        }))
        .with_state(app)
}

/// Ctrl+C, or the end that a service manager or Docker asks for.
async fn shutdown() {
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                terminate.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate => {}
    }
}
