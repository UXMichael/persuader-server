//! persuader-server: users, sign-in, environment profiles, projects and boards for the persuader tools.
//!
//! The server keeps nothing in memory that another one would need. Everything is in the database, also sessions
//! and sign-ins under way, so any number of servers with the same database can run behind a load balancer.

mod api;
mod auth;
mod config;
mod db;
mod error;
mod profiles;
mod projects;
mod secret;
mod store;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    http::{HeaderValue, header},
    response::Response,
};
use clap::Parser;
use config::{Command, Options};
use db::{Db, migrate};
use std::{sync::Arc, time::Duration};
use store::Store;
use tower_http::{
    services::{ServeDir, ServeFile},
    set_header::SetResponseHeaderLayer,
    trace::TraceLayer,
};
use tracing_subscriber::EnvFilter;

const CSP: &str = "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; \
                   object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

#[derive(Clone)]
pub struct App {
    pub store: Store,
    pub options: Arc<Options>,
    pub auth: Arc<auth::Auth>,
}

impl App {
    fn new(store: Store, options: Options) -> Result<Self> {
        options.check()?;
        let auth = auth::Auth::new(options.providers()?)?;
        Ok(Self { store, options: Arc::new(options), auth: Arc::new(auth) })
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    match dotenvy::dotenv() {
        Err(error) if !error.not_found() => return Err(error).context("could not read the .env file"),
        _ => {}
    }
    // The driver for SQL Server reports every step of every statement as information.
    let filter = || EnvFilter::new("info,mssql_tds=warn,mssql_rs=warn");
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| filter()))
        .init();

    let options = Options::parse();
    let listen = options.listen;
    let db = Db::connect(&options.database_url).await.context("could not connect to the database")?;
    if let Some(Command::Migrate { check }) = options.command {
        return update_tables(&db, check).await;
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
    let app = App::new(store.clone(), options)?;
    app.auth.log_state(&app.options.public_url);
    if app.options.refused_by_tools() {
        tracing::warn!("persuader tools do not connect to {}: they need https", app.options.public_url);
    }
    if !app.options.web_dir.join("index.html").is_file() {
        tracing::warn!(
            "no web interface in {}: build it with `pnpm --dir web build`",
            app.options.web_dir.display()
        );
    }

    // Every server cleans up; the others then find nothing.
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(600));
        loop {
            interval.tick().await;
            if let Err(error) = store.delete_expired().await {
                tracing::warn!("could not delete expired sessions: {error:#}");
            }
        }
    });

    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("could not listen on {listen}"))?;
    tracing::info!("listening on http://{listen}, public address {}", app.options.public_url);
    axum::serve(listener, router(app)).with_graceful_shutdown(shutdown()).await?;
    Ok(())
}

async fn update_tables(db: &Db, check: bool) -> Result<()> {
    let before = migrate::status(db).await?;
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
    let web = ServeDir::new(&app.options.web_dir)
        // The pages of the interface have addresses of their own.
        .fallback(ServeFile::new(app.options.web_dir.join("index.html")));
    let header = |name, value| SetResponseHeaderLayer::overriding(name, HeaderValue::from_static(value));
    let dynamic = api::router()
        .merge(projects::router())
        .merge(auth::router())
        .layer(header(header::CACHE_CONTROL, "no-store"));
    // From now on browsers come with HTTPS only, also when somebody types http://.
    let transport = app.options.https().then(|| HeaderValue::from_static("max-age=31536000"));
    Router::new()
        .merge(dynamic)
        .fallback_service(web)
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
