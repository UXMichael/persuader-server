//! Options of the server: command line, environment or an `.env` file.

use crate::{
    auth::{ENTRA, Provider},
    settings::{SecretKey, Settings},
};
use anyhow::{Context, Result, bail, ensure};
use clap::{
    ArgAction, ArgMatches, Args, CommandFactory, FromArgMatches, Parser, Subcommand, parser::ValueSource,
};
use std::{net::SocketAddr, path::PathBuf};
use url::{Host, Url};

#[derive(Debug, Clone, Parser)]
#[command(version, about)]
pub struct Options {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Address and port to listen on.
    #[arg(long, env = "PERSUADER_SERVER_LISTEN", default_value = "127.0.0.1:8420")]
    pub listen: SocketAddr,

    /// Address under which browsers reach the server, without a path. The callback addresses of the sign-in
    /// providers start with it.
    #[arg(long, env = "PERSUADER_SERVER_PUBLIC_URL", default_value = "http://localhost:8420")]
    pub public_url: Url,

    /// Database: `postgres://`, `mariadb://`, `mssql://` or `oracle://`, then `user:password@host:port/name`.
    /// Several servers with the same database act as one. `persuader-server setup` asks for it.
    #[arg(long, env = "PERSUADER_SERVER_DATABASE_URL", hide_env_values = true, default_value = "")]
    pub database_url: String,

    /// Bind the token of every persuader tool to a key of its device, so that a copied token is worth nothing.
    /// Tools that are signed in without a key have to sign in again.
    #[arg(long, env = "PERSUADER_SERVER_DEVICE_KEYS", value_name = "BOOL", default_value_t = false,
          action = ArgAction::Set)]
    pub device_keys: bool,

    /// Bring the tables of the database up to date at the start. Without it the server does not start while they
    /// are out of date; `persuader-server migrate` updates them then.
    #[arg(long, env = "PERSUADER_SERVER_AUTO_MIGRATE", value_name = "BOOL", default_value_t = true,
          action = ArgAction::Set)]
    pub auto_migrate: bool,

    /// Directory with the built web interface [default: the one in the program, or web/dist in development].
    #[arg(long, env = "PERSUADER_SERVER_WEB_DIR")]
    pub web_dir: Option<PathBuf>,

    /// Name of this server on the page "System" [default: the name of the computer].
    #[arg(long, env = "PERSUADER_SERVER_NAME")]
    pub name: Option<String>,

    /// List of the releases, in the format of GitHub. Another address is for a copy in your own network.
    #[arg(
        long,
        env = "PERSUADER_SERVER_UPDATE_URL",
        default_value = "https://api.github.com/repos/UXMichael/persuader-server/releases"
    )]
    pub update_url: Url,

    /// Email addresses, separated by commas, whose owners are administrators as soon as they sign in. The
    /// provider must have confirmed the address.
    #[arg(long, env = "PERSUADER_SERVER_ADMINS", value_delimiter = ',')]
    pub admins: Vec<String>,

    /// Directory for the vector database of this server. It is built again when it is missing.
    #[arg(long, env = "PERSUADER_SERVER_DATA_DIR", default_value = "data")]
    pub data_dir: PathBuf,

    /// Address of an OpenAI-compatible interface with an embedding model, such as http://localhost:1234/v1.
    /// Without it knowledge is searched by keywords only.
    #[arg(long, env = "PERSUADER_SERVER_EMBEDDING_URL")]
    pub embedding_url: Option<Url>,

    /// The embedding model. All servers must use the same.
    #[arg(long, env = "PERSUADER_SERVER_EMBEDDING_MODEL", default_value = "")]
    pub embedding_model: String,

    /// From the environment only, as the client secrets below.
    #[arg(skip = secret("PERSUADER_SERVER_EMBEDDING_API_KEY"))]
    pub embedding_api_key: String,

    /// Opens the client secrets that `persuader-server setup` has saved in the database.
    #[arg(skip = secret("PERSUADER_SERVER_SECRET_KEY"))]
    pub secret_key: String,

    #[command(flatten)]
    pub github: GitHub,
    #[command(flatten)]
    pub gitlab: GitLab,
    #[command(flatten)]
    pub google: Google,
    #[command(flatten)]
    pub keycloak: Keycloak,
    #[command(flatten)]
    pub entra: Entra,
}

/// What to do instead of running the server.
#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Install a server in this folder: a page in the browser asks for database, sign-in and administrator.
    Setup(SetupOptions),
    /// Bring the tables of the database up to date.
    Migrate {
        /// Only say what would be done.
        #[arg(long)]
        check: bool,
        /// Answer with JSON, for scripts.
        #[arg(long, requires = "check")]
        json: bool,
    },
    /// Save the database to a file. It contains everything, so keep it as safe as the database.
    Backup { file: PathBuf },
    /// Fill an empty database from a backup. It may be of another kind than the one that was saved.
    Restore { file: PathBuf },
    /// Install a new version: load it, save the database, update the tables and swap the program.
    Update(UpdateOptions),
}

#[derive(Debug, Clone, Args)]
pub struct SetupOptions {
    /// Port of the page, which only this computer can reach. Another free one is taken when it is in use.
    #[arg(long, default_value_t = 8425)]
    pub port: u16,
    /// Only print the address of the page.
    #[arg(long)]
    pub no_browser: bool,
}

#[derive(Debug, Clone, Args)]
pub struct UpdateOptions {
    /// Only say whether there is a new version.
    #[arg(long)]
    pub check: bool,
    /// This version instead of the newest one, for example an older one or a beta.
    #[arg(long, value_name = "VERSION")]
    pub version: Option<semver::Version>,
    /// An archive that you have loaded yourself, for servers without access to the internet. Its checksum is not
    /// checked.
    #[arg(long, value_name = "ARCHIVE", conflicts_with_all = ["version", "check"])]
    pub file: Option<PathBuf>,
    /// Directory for the backup, which is made when the tables of the database change.
    #[arg(long, env = "PERSUADER_SERVER_BACKUP_DIR", default_value = "backups")]
    pub backup_dir: PathBuf,
    /// Do not save the database, for example because you have just done it with its own tools.
    #[arg(long)]
    pub no_backup: bool,
    /// Command that restarts the server, for example `systemctl restart persuader-server`.
    #[arg(long, env = "PERSUADER_SERVER_RESTART", value_name = "COMMAND")]
    pub restart: Option<String>,
}

/// Declares the options of a provider: they differ only in their names and defaults.
macro_rules! provider_options {
    ($name:ident, $label:literal, $id:literal, $env:literal, $enabled:literal, $url:literal) => {
        #[derive(Debug, Clone, Args)]
        pub struct $name {
            #[arg(id = concat!($id, "-enabled"), long = $id, value_name = "BOOL",
                  env = concat!("PERSUADER_SERVER_", $env), default_value_t = $enabled, action = ArgAction::Set,
                  help = concat!("Offer to sign in with ", $label, "."))]
            pub enabled: bool,
            #[arg(id = concat!($id, "-url"), long = concat!($id, "-url"), value_name = "URL",
                  env = concat!("PERSUADER_SERVER_", $env, "_URL"), default_value = $url,
                  help = concat!("Address of ", $label, "."))]
            pub url: Url,
            #[arg(id = concat!($id, "-client-id"), long = concat!($id, "-client-id"), value_name = "ID",
                  env = concat!("PERSUADER_SERVER_", $env, "_CLIENT_ID"), default_value = "",
                  help = concat!("Client id that ", $label, " gave this server."))]
            pub client_id: String,
            /// From the environment only: the command line is visible to other users of the computer.
            #[arg(skip = secret(concat!("PERSUADER_SERVER_", $env, "_CLIENT_SECRET")))]
            pub client_secret: String,
        }
    };
}

provider_options!(GitHub, "GitHub", "github", "GITHUB", true, "https://github.com");
provider_options!(GitLab, "GitLab", "gitlab", "GITLAB", true, "https://gitlab.com");
provider_options!(Google, "Google", "google", "GOOGLE", true, "https://accounts.google.com");
provider_options!(
    Keycloak,
    "Keycloak",
    "keycloak",
    "KEYCLOAK",
    false,
    "http://localhost:8081/realms/persuader"
);

provider_options!(
    Entra,
    "Microsoft Entra ID",
    "entra",
    "ENTRA",
    false,
    "https://login.microsoftonline.com/common/v2.0"
);

fn secret(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

impl Options {
    /// Also returns where each value comes from, for [`Self::complete`].
    pub fn read() -> (Self, ArgMatches) {
        let matches = Self::command().get_matches();
        let options = Self::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
        (options, matches)
    }

    /// Takes from the settings in the database what neither the command line nor the environment say.
    pub fn complete(&mut self, matches: &ArgMatches, settings: &Settings) -> Result<()> {
        let open =
            |id: &str| matches.value_source(id).is_none_or(|source| source == ValueSource::DefaultValue);
        if open("public_url") {
            self.public_url = settings.public_url.clone();
        }
        let key = self.secret_key.clone();
        macro_rules! complete {
            ($options:expr, $id:literal) => {{
                let saved = settings.providers.get($id);
                if open(concat!($id, "-enabled")) {
                    $options.enabled = saved.is_some();
                }
                if let Some(saved) = saved.filter(|_| $options.enabled) {
                    if open(concat!($id, "-url")) {
                        $options.url = saved.url.clone();
                    }
                    if $options.client_id.trim().is_empty() {
                        $options.client_id = saved.client_id.clone();
                    }
                    if $options.client_secret.trim().is_empty() {
                        if key.trim().is_empty() {
                            bail!(
                                "PERSUADER_SERVER_SECRET_KEY is missing: take it from the .env file of the \
                                 server that was installed first"
                            );
                        }
                        $options.client_secret = SecretKey::parse(&key)?.open($id, &saved.client_secret)?;
                    }
                }
            }};
        }
        complete!(self.github, "github");
        complete!(self.gitlab, "gitlab");
        complete!(self.google, "google");
        complete!(self.keycloak, "keycloak");
        complete!(self.entra, "entra");
        Ok(())
    }

    /// Without the environment: sqlx reads the developer's `.env` while the tests run.
    #[cfg(test)]
    pub fn for_test(arguments: &[&str]) -> Self {
        Self::matches_for_test(arguments).0
    }

    #[cfg(test)]
    pub fn matches_for_test(arguments: &[&str]) -> (Self, ArgMatches) {
        let command = Self::command().mut_args(|argument| argument.env(None::<&str>));
        let base = ["persuader-server", "--database-url", "unused"];
        let matches = command.get_matches_from(base.iter().chain(arguments));
        let mut options = Self::from_arg_matches(&matches).unwrap();
        options.embedding_api_key.clear();
        options.github.client_secret.clear();
        options.gitlab.client_secret.clear();
        options.google.client_secret.clear();
        options.keycloak.client_secret.clear();
        options.entra.client_secret.clear();
        options.secret_key.clear();
        (options, matches)
    }

    pub fn check(&self) -> Result<()> {
        let url = &self.public_url;
        ensure!(
            matches!(url.scheme(), "http" | "https") && url.path() == "/" && url.query().is_none(),
            "the public URL {url} must be http(s)://host[:port] without a path"
        );
        ensure!(
            self.embedding_url.is_some() != self.embedding_model.is_empty(),
            "the embedding URL and the embedding model must be set together"
        );
        ensure!(self.embedding_model.chars().count() <= 255, "the name of the embedding model is too long");
        if self.entra.enabled {
            check_tenant(&self.entra.url)?;
        }
        Ok(())
    }

    /// Whether browsers use HTTPS. Only then are cookies limited to it.
    pub fn https(&self) -> bool {
        self.public_url.scheme() == "https"
    }

    /// Persuader tools send their token without encryption only to the computer that they run on.
    pub fn refused_by_tools(&self) -> bool {
        let local = match self.public_url.host() {
            Some(Host::Domain(name)) => name == "localhost",
            Some(Host::Ipv4(address)) => address.is_loopback(),
            Some(Host::Ipv6(address)) => address.is_loopback(),
            None => false,
        };
        !self.https() && !local
    }

    pub fn is_admin(&self, email: &str) -> bool {
        self.admins
            .iter()
            .map(|admin| admin.trim())
            .any(|admin| !admin.is_empty() && admin.eq_ignore_ascii_case(email))
    }

    /// The providers that are turned on, in the order of the sign-in page.
    pub fn providers(&self) -> Result<Vec<Provider>> {
        macro_rules! provider {
            ($options:expr, $id:expr, $label:literal) => {
                $options.enabled.then(|| Provider {
                    id: $id,
                    label: $label,
                    url: $options.url.clone(),
                    client_id: $options.client_id.trim().to_owned(),
                    client_secret: $options.client_secret.trim().to_owned(),
                })
            };
        }
        let providers: Vec<_> = [
            provider!(self.github, "github", "GitHub"),
            provider!(self.gitlab, "gitlab", "GitLab"),
            provider!(self.google, "google", "Google"),
            provider!(self.keycloak, "keycloak", "Keycloak"),
            provider!(self.entra, ENTRA, "Microsoft Entra ID"),
        ]
        .into_iter()
        .flatten()
        .collect();
        for provider in &providers {
            provider.url.host_str().with_context(|| format!("the URL of {} has no host", provider.label))?;
        }
        Ok(providers)
    }
}

/// Accounts of every company could sign in at the shared addresses, and their tokens name another issuer.
pub fn check_tenant(url: &Url) -> Result<()> {
    let tenant = url.path_segments().and_then(|mut parts| parts.next()).unwrap_or_default();
    ensure!(
        !["", "common", "organizations", "consumers"].contains(&tenant),
        "the address of Microsoft Entra ID must name the tenant: https://login.microsoftonline.com/<tenant id>/v2.0"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_gitlab_and_google_are_on_by_default() {
        let ids: Vec<_> = Options::for_test(&[]).providers().unwrap().iter().map(|p| p.id).collect();
        assert_eq!(ids, ["github", "gitlab", "google"]);
        let ids: Vec<_> = Options::for_test(&["--google", "false", "--keycloak", "true"])
            .providers()
            .unwrap()
            .iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, ["github", "gitlab", "keycloak"]);
    }

    #[test]
    fn the_command_line_wins_over_the_database() {
        let key = SecretKey::generate().unwrap();
        let saved = |id: &str| crate::settings::ProviderSettings {
            url: format!("https://{id}.example.com/realms/work").parse().unwrap(),
            client_id: "from-database".into(),
            client_secret: SecretKey::parse(&key).unwrap().seal(id, "sealed").unwrap(),
        };
        let settings = Settings {
            public_url: "https://persuader.example.com".parse().unwrap(),
            providers: ["keycloak", "gitlab"].map(|id| (id.to_owned(), saved(id))).into(),
        };
        let (mut options, matches) =
            Options::matches_for_test(&["--keycloak-client-id", "mine", "--gitlab", "false"]);
        assert!(options.clone().complete(&matches, &settings).is_err(), "without the key");
        options.secret_key = key;
        options.complete(&matches, &settings).unwrap();
        assert_eq!(options.public_url, settings.public_url);
        let providers = options.providers().unwrap();
        assert_eq!(providers.len(), 1);
        let keycloak = &providers[0];
        assert_eq!((keycloak.client_id.as_str(), keycloak.client_secret.as_str()), ("mine", "sealed"));
        assert_eq!(keycloak.url, settings.providers["keycloak"].url);
    }

    #[test]
    fn entra_needs_a_tenant() {
        let check = |url| Options::for_test(&["--entra", "true", "--entra-url", url]).check();
        assert!(check("https://login.microsoftonline.com/common/v2.0").is_err());
        assert!(check("https://login.microsoftonline.com/8c5d1b7e-0000-4000-8000-000000000000/v2.0").is_ok());
    }

    #[test]
    fn a_provider_without_credentials_is_not_ready() {
        let options = Options::for_test(&["--github-client-id", "abc"]);
        assert!(!options.providers().unwrap()[0].ready());
    }

    #[test]
    fn admins_are_compared_without_case_and_never_empty() {
        let options = Options::for_test(&["--admins", "Ann@example.com, bob@example.com,"]);
        assert!(options.is_admin("ann@example.com") && options.is_admin("bob@example.com"));
        assert!(!options.is_admin("") && !options.is_admin("eve@example.com"));
    }

    #[test]
    fn tools_need_https_unless_the_server_is_on_their_computer() {
        for (url, refused) in [
            ("http://localhost:8420", false),
            ("http://[::1]:8420", false),
            ("https://nas", false),
            ("http://192.168.178.2:8420", true),
        ] {
            assert_eq!(Options::for_test(&["--public-url", url]).refused_by_tools(), refused, "{url}");
        }
    }

    #[test]
    fn the_public_url_has_no_path() {
        assert!(Options::for_test(&["--public-url", "https://example.com"]).check().is_ok());
        assert!(Options::for_test(&["--public-url", "https://example.com/app"]).check().is_err());
    }
}
