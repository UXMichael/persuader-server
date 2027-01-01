//! Everything the server keeps in the database. All SQL is here and in `store/`, written for every database that
//! `db` knows.

mod attachments;
mod extensions;
mod knowledge;
mod milestones;
mod plugins;
mod projects;
mod runners;
mod schedules;
mod settings;
mod units;
mod workflows;

pub use attachments::*;
pub use extensions::*;
pub use knowledge::*;
pub use milestones::*;
pub use plugins::*;
use projects::current;
pub use projects::*;
pub use runners::*;
pub use schedules::*;
pub use units::*;
pub use workflows::*;

use crate::{
    db::{self, Db, Row, Transaction},
    error::{ApiError, ApiResult},
    secret::{hash, random},
    values,
};
use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::Notify;
use uuid::Uuid;

const WEB_SESSION: Duration = Duration::days(7);
const DEVICE_SESSION: Duration = Duration::days(90);
const LOGIN_ATTEMPT: Duration = Duration::minutes(10);
const DEVICE_GRANT: Duration = Duration::minutes(2);
/// The use of a session is noted only as often as this.
const SESSION_USE: Duration = Duration::minutes(5);
/// A server reports every minute.
const SERVER_GONE: Duration = Duration::minutes(5);
/// Characters of a column of the type `{key}`.
const MAX_KEY: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Admin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Signed in for the first time; an administrator decides.
    Pending,
    Active,
    Blocked,
}

#[derive(Debug, Clone, Serialize)]
pub struct User {
    pub id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub role: Role,
    pub state: State,
    pub created_at: DateTime<Utc>,
    pub last_login_at: DateTime<Utc>,
}

/// An account at a provider, as a client shows it.
#[derive(Debug, Clone, Serialize)]
pub struct Identity {
    pub provider: String,
    pub login: String,
}

/// Who a provider says has signed in.
#[derive(Debug, Clone)]
pub struct Account {
    pub provider: &'static str,
    pub issuer: String,
    pub subject: String,
    pub login: String,
    pub name: String,
    /// Only an address that the provider or the administrator of its directory has confirmed.
    pub email: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionKind {
    /// A browser.
    Web,
    /// A persuader tool.
    Device,
}

#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub id: Uuid,
    pub kind: SessionKind,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub last_used_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

pub struct LoginAttempt {
    pub provider: String,
    pub nonce: String,
    pub pkce_verifier: String,
    /// Page of the web interface to go to afterwards.
    pub return_to: String,
    /// Connects the account to this signed-in user instead of signing in.
    pub link_user: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Profile {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub description: String,
    pub config: Value,
    pub version: i64,
    pub updated_at: DateTime<Utc>,
}

/// An enum that is a word in the database and in JSON alike.
macro_rules! word {
    ($type:ty { $($variant:ident => $word:literal),* $(,)? }) => {
        impl $type {
            #[allow(dead_code)]
            pub(crate) fn word(self) -> &'static str {
                match self { $(Self::$variant => $word,)* }
            }

            #[allow(dead_code)]
            pub(crate) fn read(row: &$crate::db::Row, column: &str) -> $crate::db::Result<Self> {
                match row.get::<String>(column)?.as_str() {
                    $($word => Ok(Self::$variant),)*
                    _ => Err($crate::db::Error::new(format!("the column {column} has an unknown word"))),
                }
            }
        }
        impl $crate::db::ToValue for $type {
            fn to_value(&self) -> $crate::db::Value {
                self.word().to_value()
            }
        }
    };
}
pub(crate) use word;

word!(Role { User => "user", Admin => "admin" });
word!(State { Pending => "pending", Active => "active", Blocked => "blocked" });
word!(SessionKind { Web => "web", Device => "device" });

impl User {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            email: row.get("email")?,
            role: Role::read(row, "role")?,
            state: State::read(row, "state")?,
            created_at: row.get("created_at")?,
            last_login_at: row.get("last_login_at")?,
        })
    }
}

impl Identity {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self { provider: row.get("provider")?, login: row.get("login")? })
    }
}

impl Session {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            kind: SessionKind::read(row, "kind")?,
            name: row.get("name")?,
            created_at: row.get("created_at")?,
            last_used_at: row.get("last_used_at")?,
            expires_at: row.get("expires_at")?,
        })
    }
}

impl LoginAttempt {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            provider: row.get("provider")?,
            nonce: row.get("nonce")?,
            pkce_verifier: row.get("pkce_verifier")?,
            return_to: row.get("return_to")?,
            link_user: row.get("link_user")?,
        })
    }
}

impl Profile {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            user_id: row.get("user_id")?,
            name: row.get("name")?,
            description: row.get("description")?,
            config: row.get("config")?,
            version: row.get("version")?,
            updated_at: row.get("updated_at")?,
        })
    }
}

fn all<T>(rows: Vec<Row>, read: fn(&Row) -> db::Result<T>) -> Result<Vec<T>> {
    Ok(rows.iter().map(read).collect::<db::Result<_>>()?)
}

/// A server that runs with this database.
#[derive(Debug, Clone, Serialize)]
pub struct Server {
    pub id: Uuid,
    pub name: String,
    pub version: String,
    pub started_at: DateTime<Utc>,
    pub seen_at: DateTime<Utc>,
}

impl Server {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            version: row.get("version")?,
            started_at: row.get("started_at")?,
            seen_at: row.get("seen_at")?,
        })
    }
}

/// The outcome of connecting an account to a user.
#[derive(Debug, PartialEq, Eq)]
pub enum Linked {
    Done,
    /// The account belongs to another user already.
    Taken,
}

#[derive(Clone)]
pub struct Store {
    db: Db,
    /// Wakes `live` after a change that it tells the clients.
    news: Arc<Notify>,
}

impl Store {
    pub fn new(db: Db) -> Self {
        Self { db, news: Arc::default() }
    }

    /// Waits until something that clients watch is changed through this store.
    pub async fn news(&self) {
        self.news.notified().await;
    }

    /// Ends a change of what clients watch, and tells them.
    async fn commit(&self, transaction: Transaction) -> db::Result<()> {
        transaction.commit().await?;
        self.tell().await;
        Ok(())
    }

    /// Lets clients hear of a change that is in the database already: those of this server at once, the others
    /// when their servers look the next time.
    async fn tell(&self) {
        // The change itself has succeeded. Clients that do not hear of it see it a little later.
        if let Err(error) = self.new_stamp().await {
            tracing::warn!("could not tell the clients about a change: {error}");
        }
        self.news.notify_one();
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    pub async fn ping(&self) -> Result<()> {
        self.db.query("SELECT count(*) AS users FROM users WHERE id IS NULL", vec![]).await?;
        Ok(())
    }

    pub async fn delete_expired(&self) -> Result<()> {
        self.db.execute("DELETE FROM sessions WHERE expires_at < {now}", vec![]).await?;
        self.db.execute("DELETE FROM login_attempts WHERE expires_at < {now}", vec![]).await?;
        self.db.execute("DELETE FROM device_grants WHERE expires_at < {now}", vec![]).await?;
        let gone = values![Utc::now() - SERVER_GONE];
        self.db.execute("DELETE FROM servers WHERE seen_at < $1", gone).await?;
        self.settle_lost().await
    }

    // Servers

    pub async fn report_server(&self, id: Uuid, name: &str, version: &str) -> Result<()> {
        let known = self.db.execute("UPDATE servers SET seen_at = {now} WHERE id = $1", values![id]).await?;
        if known == 0 {
            const SQL: &str = "INSERT INTO servers (id, name, version) VALUES ($1, $2, $3)";
            self.db.execute(SQL, values![id, short(name), version]).await?;
        }
        Ok(())
    }

    pub async fn remove_server(&self, id: Uuid) -> Result<()> {
        self.db.execute("DELETE FROM servers WHERE id = $1", values![id]).await?;
        Ok(())
    }

    pub async fn servers(&self) -> Result<Vec<Server>> {
        const SQL: &str = "SELECT * FROM servers WHERE seen_at >= $1 ORDER BY name, started_at, id";
        all(self.db.query(SQL, values![Utc::now() - SERVER_GONE]).await?, Server::read)
    }

    // Users

    pub async fn users(&self) -> Result<Vec<User>> {
        const SQL: &str =
            "SELECT * FROM users ORDER BY CASE WHEN state = 'pending' THEN 0 ELSE 1 END, lower(name), id";
        all(self.db.query(SQL, vec![]).await?, User::read)
    }

    pub async fn user(&self, id: Uuid) -> Result<Option<User>> {
        let row = self.db.query_one("SELECT * FROM users WHERE id = $1", values![id]).await?;
        Ok(row.as_ref().map(User::read).transpose()?)
    }

    pub async fn identities(&self, user: Uuid) -> Result<Vec<Identity>> {
        const SQL: &str = "SELECT provider, login FROM identities WHERE user_id = $1 ORDER BY created_at";
        all(self.db.query(SQL, values![user]).await?, Identity::read)
    }

    /// The user of an account that has signed in; unknown accounts get a new one. An administrator of the
    /// server options is one from the first sign-in on, everybody else waits for one.
    pub async fn sign_in(&self, account: &Account, admin: bool) -> Result<User> {
        match self.try_sign_in(account, admin).await {
            // Another request has just stored the same new account, so it is known now.
            Err(error) if error.is_unique_violation() => Ok(self.try_sign_in(account, admin).await?),
            result => Ok(result?),
        }
    }

    async fn try_sign_in(&self, account: &Account, admin: bool) -> db::Result<User> {
        let mut transaction = self.db.begin().await?;
        transaction
            .execute(
                "UPDATE identities SET login = $3 WHERE issuer = $1 AND subject = $2",
                values![account.issuer, account.subject, short(&account.login)],
            )
            .await?;
        let email = account.email.clone().filter(|email| email.chars().count() <= MAX_KEY);
        let id = match owner(&mut transaction, account).await? {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4();
                transaction
                    .execute(
                        "INSERT INTO users (id, name, email, role, state) VALUES ($1, $2, $3, 'user', 'pending')",
                        values![id, short(&account.name), email],
                    )
                    .await?;
                insert_identity(&mut transaction, account, id).await?;
                id
            }
        };
        transaction
            .execute(
                "UPDATE users SET last_login_at = {now}, email = coalesce(email, $2) WHERE id = $1",
                values![id, email],
            )
            .await?;
        if admin {
            transaction
                .execute("UPDATE users SET role = 'admin', state = 'active' WHERE id = $1", values![id])
                .await?;
        }
        let user =
            read_user(&mut transaction, id).await?.ok_or_else(|| db::Error::new("the user is gone"))?;
        transaction.commit().await?;
        Ok(user)
    }

    pub async fn link(&self, account: &Account, user: Uuid) -> Result<Linked> {
        let mut transaction = self.db.begin().await?;
        let owner = match owner(&mut transaction, account).await? {
            Some(owner) => owner,
            None => match insert_identity(&mut transaction, account, user).await {
                Ok(()) => user,
                Err(error) if error.is_unique_violation() => {
                    drop(transaction);
                    transaction = self.db.begin().await?;
                    owner(&mut transaction, account).await?.context("the account is gone")?
                }
                Err(error) => return Err(error.into()),
            },
        };
        transaction.commit().await?;
        Ok(if owner == user { Linked::Done } else { Linked::Taken })
    }

    pub async fn update_user(&self, id: Uuid, role: Option<Role>, state: Option<State>) -> ApiResult<User> {
        let mut transaction = self.db.begin().await?;
        if let Some(role) = role {
            transaction.execute("UPDATE users SET role = $2 WHERE id = $1", values![id, role]).await?;
        }
        if let Some(state) = state {
            transaction.execute("UPDATE users SET state = $2 WHERE id = $1", values![id, state]).await?;
        }
        let user = read_user(&mut transaction, id).await?.ok_or(ApiError::NotFound)?;
        if user.state == State::Blocked {
            transaction.execute("DELETE FROM sessions WHERE user_id = $1", values![id]).await?;
            transaction.execute("DELETE FROM device_grants WHERE user_id = $1", values![id]).await?;
        }
        self.commit(transaction).await?;
        Ok(user)
    }

    pub async fn delete_user(&self, id: Uuid) -> ApiResult<()> {
        let mut transaction = self.db.begin().await?;
        projects::forget_user(&mut transaction, id).await?;
        workflows::forget_user(&mut transaction, id).await?;
        // Its runs stay without a user, so nobody can go on with them.
        const FREE: &str = "UPDATE workflow_jobs SET runner_id = NULL, token_hash = NULL, leased_until = NULL
                            WHERE runner_id IN (SELECT id FROM runners WHERE user_id = $1)";
        transaction.execute(FREE, values![id]).await?;
        transaction.execute("DELETE FROM runners WHERE user_id = $1", values![id]).await?;
        found(transaction.execute("DELETE FROM users WHERE id = $1", values![id]).await?)?;
        self.commit(transaction).await?;
        Ok(())
    }

    // Sessions

    /// Returns the token, which is stored nowhere.
    pub async fn create_session(
        &self,
        user: Uuid,
        kind: SessionKind,
        name: &str,
    ) -> Result<(String, DateTime<Utc>)> {
        self.store_session(user, kind, name, random()?).await
    }

    /// The same for a tool whose token is bound to a device key, see `auth/proof.rs`.
    pub async fn create_bound_session(
        &self,
        user: Uuid,
        name: &str,
        key: &str,
    ) -> Result<(String, DateTime<Utc>)> {
        self.store_session(user, SessionKind::Device, name, format!("{}.{key}", random()?)).await
    }

    async fn store_session(
        &self,
        user: Uuid,
        kind: SessionKind,
        name: &str,
        token: String,
    ) -> Result<(String, DateTime<Utc>)> {
        let lifetime = match kind {
            SessionKind::Web => WEB_SESSION,
            SessionKind::Device => DEVICE_SESSION,
        };
        let expires_at = Utc::now() + lifetime;
        self.db
            .execute(
                "INSERT INTO sessions (token_hash, id, user_id, kind, name, expires_at)
                 VALUES ($1, $2, $3, $4, $5, $6)",
                values![hash(&token), Uuid::new_v4(), user, kind, name, expires_at],
            )
            .await?;
        Ok((token, expires_at))
    }

    pub async fn session_user(&self, token: &str, kind: SessionKind) -> Result<Option<(Uuid, User)>> {
        let row = self
            .db
            .query_one(
                "SELECT s.id AS session_id, s.last_used_at, u.id, u.name, u.email, u.role, u.state, u.created_at,
                        u.last_login_at
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = $1 AND s.kind = $2 AND s.expires_at > {now}",
                values![hash(token), kind],
            )
            .await?;
        let Some(row) = row else { return Ok(None) };
        let session: Uuid = row.get("session_id")?;
        if row.get::<DateTime<Utc>>("last_used_at")? < Utc::now() - SESSION_USE {
            self.db
                .execute("UPDATE sessions SET last_used_at = {now} WHERE id = $1", values![session])
                .await?;
        }
        Ok(Some((session, User::read(&row)?)))
    }

    /// Whose session it is, as long as it has not ended.
    pub async fn user_of_session(&self, session: Uuid) -> Result<Option<User>> {
        const SQL: &str = "SELECT u.id, u.name, u.email, u.role, u.state, u.created_at, u.last_login_at
             FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.id = $1 AND s.expires_at > {now}";
        let row = self.db.query_one(SQL, values![session]).await?;
        Ok(row.as_ref().map(User::read).transpose()?)
    }

    pub async fn sessions(&self, user: Uuid) -> Result<Vec<Session>> {
        const SQL: &str = "SELECT id, kind, name, created_at, last_used_at, expires_at FROM sessions
                           WHERE user_id = $1 AND expires_at > {now} ORDER BY last_used_at DESC, id";
        all(self.db.query(SQL, values![user]).await?, Session::read)
    }

    pub async fn delete_session(&self, user: Uuid, session: Uuid) -> ApiResult<()> {
        const SQL: &str = "DELETE FROM sessions WHERE user_id = $1 AND id = $2";
        found(self.db.execute(SQL, values![user, session]).await?)
    }

    // Sign-ins under way

    pub async fn start_login(&self, state: &str, browser: &str, attempt: &LoginAttempt) -> Result<()> {
        self.db
            .execute(
                "INSERT INTO login_attempts
                     (state_hash, browser_hash, provider, nonce, pkce_verifier, return_to, link_user, expires_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                values![
                    hash(state),
                    hash(browser),
                    attempt.provider,
                    attempt.nonce,
                    attempt.pkce_verifier,
                    attempt.return_to,
                    attempt.link_user,
                    Utc::now() + LOGIN_ATTEMPT,
                ],
            )
            .await?;
        Ok(())
    }

    /// The sign-in with this state, if it was started in this browser. It is good for one use.
    pub async fn finish_login(&self, state: &str, browser: &str) -> Result<Option<LoginAttempt>> {
        let state = hash(state);
        let row = self
            .db
            .query_one(
                "SELECT * FROM login_attempts
                 WHERE state_hash = $1 AND browser_hash = $2 AND expires_at > {now}",
                values![state, hash(browser)],
            )
            .await?;
        let Some(row) = row else { return Ok(None) };
        // Of two requests with the same state, only one deletes the row.
        let deleted =
            self.db.execute("DELETE FROM login_attempts WHERE state_hash = $1", values![state]).await?;
        Ok(if deleted == 1 { Some(LoginAttempt::read(&row)?) } else { None })
    }

    pub async fn create_grant(&self, user: Uuid, name: &str, challenge: &str) -> Result<String> {
        let code = random()?;
        self.db
            .execute(
                "INSERT INTO device_grants (code_hash, user_id, name, challenge, expires_at)
                 VALUES ($1, $2, $3, $4, $5)",
                values![hash(&code), user, name, challenge, Utc::now() + DEVICE_GRANT],
            )
            .await?;
        Ok(code)
    }

    /// User and device name of a code. It is used up by this, also when the challenge does not match.
    pub async fn redeem_grant(&self, code: &str, challenge: &str) -> Result<Option<(Uuid, String)>> {
        let code = hash(code);
        let row = self
            .db
            .query_one(
                "SELECT user_id, name, challenge FROM device_grants WHERE code_hash = $1 AND expires_at > {now}",
                values![code],
            )
            .await?;
        let Some(row) = row else { return Ok(None) };
        let deleted =
            self.db.execute("DELETE FROM device_grants WHERE code_hash = $1", values![code]).await?;
        if deleted != 1 || row.get::<String>("challenge")? != challenge {
            return Ok(None);
        }
        Ok(Some((row.get("user_id")?, row.get("name")?)))
    }

    // Profiles

    pub async fn profiles(&self, user: Uuid) -> Result<Vec<Profile>> {
        const SQL: &str = "SELECT * FROM profiles WHERE user_id = $1 ORDER BY lower(name), id";
        all(self.db.query(SQL, values![user]).await?, Profile::read)
    }

    pub async fn profile(&self, id: Uuid) -> Result<Option<Profile>> {
        let row = self.db.query_one("SELECT * FROM profiles WHERE id = $1", values![id]).await?;
        Ok(row.as_ref().map(Profile::read).transpose()?)
    }

    pub async fn create_profile(
        &self,
        user: Uuid,
        name: &str,
        description: &str,
        config: &Value,
    ) -> ApiResult<Profile> {
        let id = Uuid::new_v4();
        self.db
            .execute(
                "INSERT INTO profiles (id, user_id, name, description, config) VALUES ($1, $2, $3, $4, $5)",
                values![id, user, name, description, config],
            )
            .await
            .map_err(name_taken)?;
        self.profile(id).await?.ok_or(ApiError::NotFound)
    }

    /// Saves over `version` only, so nobody overwrites a change they have not seen.
    pub async fn update_profile(
        &self,
        id: Uuid,
        version: i64,
        name: &str,
        description: &str,
        config: &Value,
    ) -> ApiResult<Profile> {
        let mut transaction = self.db.begin().await?;
        let updated = transaction
            .execute(
                "UPDATE profiles SET name = $3, description = $4, config = $5, version = version + 1,
                     updated_at = {now}
                 WHERE id = $1 AND version = $2",
                values![id, version, name, description, config],
            )
            .await
            .map_err(name_taken)?;
        if updated == 0 {
            return Err(ApiError::Outdated);
        }
        let row = transaction.query_one("SELECT * FROM profiles WHERE id = $1", values![id]).await?;
        transaction.commit().await?;
        Ok(Profile::read(&row.ok_or(ApiError::NotFound)?)?)
    }

    pub async fn delete_profile(&self, id: Uuid) -> ApiResult<()> {
        found(self.db.execute("DELETE FROM profiles WHERE id = $1", values![id]).await?)
    }
}

/// Texts of a provider may be longer than their columns.
fn short(text: &str) -> String {
    text.chars().take(MAX_KEY).collect()
}

async fn read_user(transaction: &mut Transaction, id: Uuid) -> db::Result<Option<User>> {
    let row = transaction.query_one("SELECT * FROM users WHERE id = $1", values![id]).await?;
    row.as_ref().map(User::read).transpose()
}

/// The user to whom an account belongs.
async fn owner(transaction: &mut Transaction, account: &Account) -> db::Result<Option<Uuid>> {
    let row = transaction
        .query_one(
            "SELECT user_id FROM identities WHERE issuer = $1 AND subject = $2",
            values![account.issuer, account.subject],
        )
        .await?;
    row.map(|row| row.get("user_id")).transpose()
}

async fn insert_identity(transaction: &mut Transaction, account: &Account, user: Uuid) -> db::Result<()> {
    transaction
        .execute(
            "INSERT INTO identities (issuer, subject, provider, login, user_id) VALUES ($1, $2, $3, $4, $5)",
            values![account.issuer, account.subject, account.provider, short(&account.login), user],
        )
        .await?;
    Ok(())
}

fn found(rows: u64) -> ApiResult<()> {
    if rows == 0 { Err(ApiError::NotFound) } else { Ok(()) }
}

fn name_taken(error: db::Error) -> ApiError {
    if error.is_unique_violation() { ApiError::NameTaken } else { error.into() }
}
