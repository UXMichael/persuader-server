//! Everything the server keeps, in PostgreSQL. All SQL is here and in `store/`.

mod projects;

pub use projects::*;

use crate::{
    error::{ApiError, ApiResult},
    secret::{hash, random},
};
use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgPool, Type, postgres::PgPoolOptions, types::Json};
use uuid::Uuid;

const WEB_SESSION: Duration = Duration::days(7);
const DEVICE_SESSION: Duration = Duration::days(90);
const LOGIN_ATTEMPT: Duration = Duration::minutes(10);
const DEVICE_GRANT: Duration = Duration::minutes(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Role {
    User,
    Admin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum State {
    /// Signed in for the first time; an administrator decides.
    Pending,
    Active,
    Blocked,
}

#[derive(Debug, Clone, Serialize, FromRow)]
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
#[derive(Debug, Clone, Serialize, FromRow)]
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
    /// Only an address that the provider has confirmed.
    pub email: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum SessionKind {
    /// A browser.
    Web,
    /// A persuader tool.
    Device,
}

#[derive(Debug, Clone, Serialize, FromRow)]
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

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Profile {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub description: String,
    #[sqlx(json)]
    pub config: Value,
    pub version: i64,
    pub updated_at: DateTime<Utc>,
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
    pool: PgPool,
}

impl Store {
    pub async fn connect(url: &str) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_secs(10))
            .connect(url)
            .await
            .context("could not connect to the database")?;
        // Takes a lock in the database, so servers may start at the same time.
        sqlx::migrate!().run(&pool).await.context("could not update the database schema")?;
        Ok(Self { pool })
    }

    #[cfg(test)]
    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn ping(&self) -> Result<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    pub async fn delete_expired(&self) -> Result<()> {
        sqlx::query("DELETE FROM sessions WHERE expires_at < now()").execute(&self.pool).await?;
        sqlx::query("DELETE FROM login_attempts WHERE expires_at < now()").execute(&self.pool).await?;
        sqlx::query("DELETE FROM device_grants WHERE expires_at < now()").execute(&self.pool).await?;
        Ok(())
    }

    // Users

    pub async fn users(&self) -> Result<Vec<User>> {
        Ok(sqlx::query_as("SELECT * FROM users ORDER BY state = 'pending' DESC, lower(name), id")
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn user(&self, id: Uuid) -> Result<Option<User>> {
        Ok(sqlx::query_as("SELECT * FROM users WHERE id = $1").bind(id).fetch_optional(&self.pool).await?)
    }

    pub async fn identities(&self, user: Uuid) -> Result<Vec<Identity>> {
        Ok(sqlx::query_as("SELECT provider, login FROM identities WHERE user_id = $1 ORDER BY created_at")
            .bind(user)
            .fetch_all(&self.pool)
            .await?)
    }

    /// The user of an account that has signed in; unknown accounts get a new one. An administrator of the
    /// server options is one from the first sign-in on, everybody else waits for one.
    pub async fn sign_in(&self, account: &Account, admin: bool) -> Result<User> {
        let mut transaction = self.pool.begin().await?;
        // Two servers could see the same new account at the same time.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("{} {}", account.issuer, account.subject))
            .execute(&mut *transaction)
            .await?;
        let known: Option<Uuid> = sqlx::query_scalar(
            "UPDATE identities SET login = $3 WHERE issuer = $1 AND subject = $2 RETURNING user_id",
        )
        .bind(&account.issuer)
        .bind(&account.subject)
        .bind(&account.login)
        .fetch_optional(&mut *transaction)
        .await?;
        let id = match known {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO users (id, name, email, role, state) VALUES ($1, $2, $3, 'user', 'pending')",
                )
                .bind(id)
                .bind(&account.name)
                .bind(&account.email)
                .execute(&mut *transaction)
                .await?;
                insert_identity(&mut transaction, account, id).await?;
                id
            }
        };
        let user = sqlx::query_as(
            "UPDATE users SET last_login_at = now(), email = coalesce(email, $2),
                 role = CASE WHEN $3 THEN 'admin' ELSE role END,
                 state = CASE WHEN $3 THEN 'active' ELSE state END
             WHERE id = $1 RETURNING *",
        )
        .bind(id)
        .bind(&account.email)
        .bind(admin)
        .fetch_one(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(user)
    }

    pub async fn link(&self, account: &Account, user: Uuid) -> Result<Linked> {
        let mut transaction = self.pool.begin().await?;
        insert_identity(&mut transaction, account, user).await?;
        let owner: Uuid =
            sqlx::query_scalar("SELECT user_id FROM identities WHERE issuer = $1 AND subject = $2")
                .bind(&account.issuer)
                .bind(&account.subject)
                .fetch_one(&mut *transaction)
                .await?;
        transaction.commit().await?;
        Ok(if owner == user { Linked::Done } else { Linked::Taken })
    }

    pub async fn update_user(&self, id: Uuid, role: Option<Role>, state: Option<State>) -> ApiResult<User> {
        let mut transaction = self.pool.begin().await?;
        let user: User = sqlx::query_as(
            "UPDATE users SET role = coalesce($2, role), state = coalesce($3, state) WHERE id = $1 RETURNING *",
        )
        .bind(id)
        .bind(role)
        .bind(state)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
        if user.state == State::Blocked {
            sqlx::query("DELETE FROM sessions WHERE user_id = $1")
                .bind(id)
                .execute(&mut *transaction)
                .await?;
            sqlx::query("DELETE FROM device_grants WHERE user_id = $1")
                .bind(id)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(user)
    }

    pub async fn delete_user(&self, id: Uuid) -> ApiResult<()> {
        let mut transaction = self.pool.begin().await?;
        projects::forget_user(&mut transaction, id).await?;
        let result =
            sqlx::query("DELETE FROM users WHERE id = $1").bind(id).execute(&mut *transaction).await?;
        found(result.rows_affected())?;
        transaction.commit().await?;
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
        sqlx::query(
            "INSERT INTO sessions (token_hash, id, user_id, kind, name, expires_at) VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(hash(&token))
        .bind(Uuid::new_v4())
        .bind(user)
        .bind(kind)
        .bind(name)
        .bind(expires_at)
        .execute(&self.pool)
        .await?;
        Ok((token, expires_at))
    }

    pub async fn session_user(&self, token: &str, kind: SessionKind) -> Result<Option<(Uuid, User)>> {
        #[derive(FromRow)]
        struct Row {
            session_id: Uuid,
            unused: bool,
            #[sqlx(flatten)]
            user: User,
        }
        let row: Option<Row> = sqlx::query_as(
            "SELECT s.id AS session_id, s.last_used_at < now() - interval '5 minutes' AS unused, u.*
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1 AND s.kind = $2 AND s.expires_at > now()",
        )
        .bind(hash(token))
        .bind(kind)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else { return Ok(None) };
        if row.unused {
            sqlx::query("UPDATE sessions SET last_used_at = now() WHERE id = $1")
                .bind(row.session_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(Some((row.session_id, row.user)))
    }

    pub async fn sessions(&self, user: Uuid) -> Result<Vec<Session>> {
        Ok(sqlx::query_as(
            "SELECT id, kind, name, created_at, last_used_at, expires_at FROM sessions
             WHERE user_id = $1 AND expires_at > now() ORDER BY last_used_at DESC, id",
        )
        .bind(user)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn delete_session(&self, user: Uuid, session: Uuid) -> ApiResult<()> {
        let result = sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND id = $2")
            .bind(user)
            .bind(session)
            .execute(&self.pool)
            .await?;
        found(result.rows_affected())
    }

    // Sign-ins under way

    pub async fn start_login(&self, state: &str, browser: &str, attempt: &LoginAttempt) -> Result<()> {
        sqlx::query(
            "INSERT INTO login_attempts
                 (state_hash, browser_hash, provider, nonce, pkce_verifier, return_to, link_user, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(hash(state))
        .bind(hash(browser))
        .bind(&attempt.provider)
        .bind(&attempt.nonce)
        .bind(&attempt.pkce_verifier)
        .bind(&attempt.return_to)
        .bind(attempt.link_user)
        .bind(Utc::now() + LOGIN_ATTEMPT)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The sign-in with this state, if it was started in this browser. It is good for one use.
    pub async fn finish_login(&self, state: &str, browser: &str) -> Result<Option<LoginAttempt>> {
        let row: Option<(String, String, String, String, Option<Uuid>)> = sqlx::query_as(
            "DELETE FROM login_attempts WHERE state_hash = $1 AND browser_hash = $2 AND expires_at > now()
             RETURNING provider, nonce, pkce_verifier, return_to, link_user",
        )
        .bind(hash(state))
        .bind(hash(browser))
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(provider, nonce, pkce_verifier, return_to, link_user)| LoginAttempt {
            provider,
            nonce,
            pkce_verifier,
            return_to,
            link_user,
        }))
    }

    pub async fn create_grant(&self, user: Uuid, name: &str, challenge: &str) -> Result<String> {
        let code = random()?;
        sqlx::query(
            "INSERT INTO device_grants (code_hash, user_id, name, challenge, expires_at) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(hash(&code))
        .bind(user)
        .bind(name)
        .bind(challenge)
        .bind(Utc::now() + DEVICE_GRANT)
        .execute(&self.pool)
        .await?;
        Ok(code)
    }

    /// User and device name of a code. It is used up by this, also when the challenge does not match.
    pub async fn redeem_grant(&self, code: &str, challenge: &str) -> Result<Option<(Uuid, String)>> {
        let row: Option<(Uuid, String, String)> = sqlx::query_as(
            "DELETE FROM device_grants WHERE code_hash = $1 AND expires_at > now()
             RETURNING user_id, name, challenge",
        )
        .bind(hash(code))
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.filter(|(_, _, expected)| expected == challenge).map(|(user, name, _)| (user, name)))
    }

    // Profiles

    pub async fn profiles(&self, user: Uuid) -> Result<Vec<Profile>> {
        Ok(sqlx::query_as("SELECT * FROM profiles WHERE user_id = $1 ORDER BY lower(name), id")
            .bind(user)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn profile(&self, id: Uuid) -> Result<Option<Profile>> {
        Ok(sqlx::query_as("SELECT * FROM profiles WHERE id = $1").bind(id).fetch_optional(&self.pool).await?)
    }

    pub async fn create_profile(
        &self,
        user: Uuid,
        name: &str,
        description: &str,
        config: &Value,
    ) -> ApiResult<Profile> {
        sqlx::query_as(
            "INSERT INTO profiles (id, user_id, name, description, config) VALUES ($1, $2, $3, $4, $5) RETURNING *",
        )
        .bind(Uuid::new_v4())
        .bind(user)
        .bind(name)
        .bind(description)
        .bind(Json(config))
        .fetch_one(&self.pool)
        .await
        .map_err(name_taken)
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
        sqlx::query_as(
            "UPDATE profiles SET name = $3, description = $4, config = $5, version = version + 1, updated_at = now()
             WHERE id = $1 AND version = $2 RETURNING *",
        )
        .bind(id)
        .bind(version)
        .bind(name)
        .bind(description)
        .bind(Json(config))
        .fetch_optional(&self.pool)
        .await
        .map_err(name_taken)?
        .ok_or(ApiError::Outdated)
    }

    pub async fn delete_profile(&self, id: Uuid) -> ApiResult<()> {
        let result = sqlx::query("DELETE FROM profiles WHERE id = $1").bind(id).execute(&self.pool).await?;
        found(result.rows_affected())
    }
}

/// Leaves an account alone that is known already.
async fn insert_identity(connection: &mut sqlx::PgConnection, account: &Account, user: Uuid) -> Result<()> {
    sqlx::query(
        "INSERT INTO identities (issuer, subject, provider, login, user_id) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT DO NOTHING",
    )
    .bind(&account.issuer)
    .bind(&account.subject)
    .bind(account.provider)
    .bind(&account.login)
    .bind(user)
    .execute(connection)
    .await?;
    Ok(())
}

fn found(rows: u64) -> ApiResult<()> {
    if rows == 0 { Err(ApiError::NotFound) } else { Ok(()) }
}

fn name_taken(error: sqlx::Error) -> ApiError {
    match error.as_database_error() {
        Some(database) if database.is_unique_violation() => ApiError::NameTaken,
        _ => error.into(),
    }
}
