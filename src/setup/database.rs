//! The form for the database, and what is in it already.

use crate::{
    db::{Db, Kind, create, migrate},
    error::{ApiError, ApiResult},
    settings::Settings,
    store::Store,
};
use anyhow::{Result, anyhow};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use url::Url;

use super::issue;

const ENCODED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'_').remove(b'-').remove(b'.');

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Form {
    /// The scheme of the address: `postgres`, `mariadb`, `mssql` or `oracle`.
    pub kind: String,
    pub host: String,
    pub port: u16,
    /// Of the database, for Oracle of the service.
    pub name: String,
    pub user: String,
    /// Empty for the one that is in the `.env` file already. It is never sent to the page.
    #[serde(default)]
    pub password: String,
    /// Refuse a connection that is not encrypted to a server with a valid certificate.
    pub secure: bool,
}

impl Form {
    fn address(&self) -> ApiResult<Url> {
        let mut issues = Vec::new();
        for (path, value) in [("host", &self.host), ("name", &self.name), ("user", &self.user)] {
            if value.trim().is_empty() {
                issues.push(issue(path, "required"));
            }
        }
        if !issues.is_empty() {
            return Err(ApiError::Invalid(issues));
        }
        let wrong_host = || ApiError::Invalid(vec![issue("host", "wrong_host")]);
        let host = self.host.trim();
        if host.contains(['/', '@', '?', '#', '\\', ' ', '%']) {
            return Err(wrong_host());
        }
        let options = match (self.kind.as_str(), self.secure) {
            ("postgres", true) => "?sslmode=verify-full",
            ("mariadb", true) => "?ssl-mode=VERIFY_IDENTITY",
            ("oracle", true) => "?tls=true",
            // Always encrypted; this only accepts every certificate.
            ("mssql", false) => "?trust-certificate=true",
            ("postgres" | "mariadb" | "oracle" | "mssql", _) => "",
            _ => return Err(ApiError::Invalid(vec![issue("kind", "required")])),
        };
        let encoded = |text: &str| utf8_percent_encode(text, ENCODED).to_string();
        let address = format!(
            "{}://{}:{}@{host}:{}/{}{options}",
            self.kind,
            encoded(self.user.trim()),
            encoded(&self.password),
            self.port,
            encoded(self.name.trim())
        );
        Url::parse(&address).map_err(|_| wrong_host())
    }

    /// Without the password. `None` for an address with options that the form does not have.
    pub fn of(address: &str) -> Option<Self> {
        let url = Url::parse(address).ok()?;
        let (kind, port) = match Kind::of(&url).ok()? {
            Kind::Postgres => ("postgres", 5432),
            Kind::MariaDb => ("mariadb", 3306),
            Kind::Mssql => ("mssql", 1433),
            Kind::Oracle => ("oracle", 1521),
        };
        let decoded = |text: &str| percent_decode_str(text).decode_utf8_lossy().into_owned();
        let query = url.query().unwrap_or_default();
        Some(Self {
            kind: kind.into(),
            host: url.host_str()?.into(),
            port: url.port().unwrap_or(port),
            name: decoded(url.path().trim_start_matches('/')),
            user: decoded(url.username()),
            password: String::new(),
            secure: match kind {
                "mssql" => !query.contains("trust-certificate=true"),
                _ => ["verify-full", "VERIFY_IDENTITY", "tls=true"].iter().any(|word| query.contains(word)),
            },
        })
    }

    /// The address, `known` being the one that is in the `.env` file already.
    pub fn url(&self, known: Option<&str>) -> ApiResult<Url> {
        // Also keeps options that the form does not know, such as `ca`.
        if let Some(known) = known.filter(|known| Self::of(known).as_ref() == Some(self)) {
            return Ok(Url::parse(known).map_err(|error| anyhow!("{error}"))?);
        }
        self.address()
    }
}

/// What the page shows about the database.
#[derive(Debug, Serialize)]
pub struct Found {
    /// For example `PostgreSQL`.
    label: &'static str,
    state: Contents,
    /// A newer program than this one has updated its tables.
    newer: bool,
    /// Only when it is `installed`.
    installation: Option<Installation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Contents {
    /// There is no such database yet; the installation creates it.
    Missing,
    Empty,
    /// Another persuader-server works with it.
    Installed,
}

#[derive(Debug, Serialize)]
struct Installation {
    users: usize,
    admin: bool,
    /// Names of the servers that are running now.
    servers: Vec<String>,
    /// What all servers share. `null` when each has its sign-in providers in its own `.env` file.
    shared: Option<Shared>,
    /// Whether the key in the `.env` file of this folder is the right one.
    key_known: bool,
}

#[derive(Debug, Serialize)]
struct Shared {
    public_url: Url,
    providers: Vec<SharedProvider>,
}

#[derive(Debug, Serialize)]
struct SharedProvider {
    id: String,
    url: Url,
    client_id: String,
}

impl Found {
    pub fn state(&self) -> Contents {
        self.state
    }
}

/// Changes nothing.
pub async fn look(url: &Url, fits: impl Fn(&Settings) -> bool) -> ApiResult<Found> {
    let label = Kind::of(url)?.label();
    let db = match Db::connect(url.as_str()).await {
        Ok(db) => db,
        Err(_) if create::is_missing(url).await => {
            return Ok(Found { label, state: Contents::Missing, newer: false, installation: None });
        }
        Err(error) => return Err(ApiError::Invalid(vec![issue("database", &error.to_string())])),
    };
    let status = migrate::status(&db).await?;
    if status.applied.is_empty() {
        return Ok(Found { label, state: Contents::Empty, newer: false, installation: None });
    }
    let store = Store::new(db);
    let settings = settings(&store).await?;
    // Tables of before version 0.6.0 know no servers.
    let servers = if status.applied.contains(&5) { store.servers().await? } else { vec![] };
    Ok(Found {
        label,
        state: Contents::Installed,
        newer: status.is_newer(),
        installation: Some(Installation {
            users: store.users().await?.len(),
            admin: store.has_admin().await?,
            servers: servers.into_iter().map(|server| server.name).collect(),
            key_known: settings.as_ref().is_some_and(fits),
            shared: settings.map(|settings| Shared {
                public_url: settings.public_url,
                providers: settings
                    .providers
                    .into_iter()
                    .map(|(id, provider)| SharedProvider {
                        id,
                        url: provider.url,
                        client_id: provider.client_id,
                    })
                    .collect(),
            }),
        }),
    })
}

/// Also of a database whose tables are older than the settings.
pub async fn settings(store: &Store) -> Result<Option<Settings>> {
    const SETTINGS: i64 = 10;
    if !migrate::status(store.db()).await?.applied.contains(&SETTINGS) {
        return Ok(None);
    }
    store.settings().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_becomes_an_address_and_comes_back() {
        for (kind, secure) in [("postgres", true), ("mariadb", false), ("mssql", false), ("oracle", true)] {
            let mut form = Form {
                kind: kind.into(),
                host: "db.example.com".into(),
                port: 1234,
                name: "persuader".into(),
                user: "dom\\anna".into(),
                password: "p@ss/%40#'\"$".into(),
                secure,
            };
            let url = form.address().unwrap();
            let password = percent_decode_str(url.password().unwrap()).decode_utf8().unwrap();
            assert_eq!(password, form.password);
            form.password.clear();
            assert_eq!(Form::of(url.as_str()).unwrap(), form);
            // Without a password the known address counts, but only for the same database.
            assert_eq!(form.url(Some(url.as_str())).unwrap(), url);
            form.name = "other".into();
            assert_eq!(form.url(Some(url.as_str())).unwrap().password().unwrap_or_default(), "");
        }
    }

    #[test]
    fn a_host_cannot_change_the_address() {
        for host in ["evil/x", "a@b", "a?x=1", "a b"] {
            let form = Form {
                kind: "postgres".into(),
                host: host.into(),
                port: 1,
                name: "n".into(),
                user: "u".into(),
                password: String::new(),
                secure: false,
            };
            assert!(form.address().is_err(), "{host}");
        }
    }
}
