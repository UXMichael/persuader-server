//! What `persuader-server setup` leaves for all servers with this database, and the first administrator.

use super::Store;
use crate::{
    db,
    secret::{hash, hex, random},
    settings::Settings,
    values,
};
use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

const SERVER: &str = "server";
const ADMIN_CLAIM: &str = "admin_claim";
/// Another value after every change that clients watch, see `src/live.rs`.
const STAMP: &str = "stamp";
const ADMIN_CLAIM_VALID: Duration = Duration::hours(1);

#[derive(Serialize, Deserialize)]
struct AdminClaim {
    /// SHA-256 of the token as hexadecimal digits.
    hash: String,
    expires_at: DateTime<Utc>,
}

impl Store {
    pub async fn settings(&self) -> Result<Option<Settings>> {
        let Some(content) = self.setting(SERVER).await? else { return Ok(None) };
        serde_json::from_value(content).context("the settings in the database cannot be read").map(Some)
    }

    pub async fn save_settings(&self, settings: &Settings) -> Result<()> {
        Ok(self.save_setting(SERVER, &serde_json::to_value(settings)?).await?)
    }

    /// Something new whenever teams, portfolios, programmes, projects, their boards or their people have changed.
    pub async fn stamp(&self) -> Result<Option<Value>> {
        self.setting(STAMP).await
    }

    /// A random value instead of a counter: it needs no lock and no transaction, whoever writes last.
    pub(super) async fn new_stamp(&self) -> db::Result<()> {
        self.save_setting(STAMP, &Value::String(Uuid::new_v4().to_string())).await
    }

    async fn setting(&self, name: &str) -> Result<Option<Value>> {
        let row = self.db.query_one("SELECT content FROM settings WHERE name = $1", values![name]).await?;
        Ok(row.map(|row| row.get("content")).transpose()?)
    }

    async fn save_setting(&self, name: &str, content: &Value) -> db::Result<()> {
        const UPDATE: &str = "UPDATE settings SET content = $2, updated_at = {now} WHERE name = $1";
        const INSERT: &str = "INSERT INTO settings (name, content) VALUES ($1, $2)";
        if self.db.execute(UPDATE, values![name, content]).await? > 0 {
            return Ok(());
        }
        match self.db.execute(INSERT, values![name, content]).await {
            // Another setup was faster.
            Err(error) if error.is_unique_violation() => {
                self.db.execute(UPDATE, values![name, content]).await.map(drop)
            }
            result => result.map(drop),
        }
    }

    pub async fn has_admin(&self) -> Result<bool> {
        const SQL: &str = "SELECT count(*) AS admins FROM users WHERE role = 'admin' AND state = 'active'";
        let row = self.db.query_one(SQL, vec![]).await?.context("no answer")?;
        Ok(row.get::<i64>("admins")? > 0)
    }

    /// A token that makes whoever signs in with it the first administrator, once. An earlier one ends.
    pub async fn new_admin_claim(&self) -> Result<String> {
        let token = random()?;
        let claim = AdminClaim { hash: hex(&hash(&token)), expires_at: Utc::now() + ADMIN_CLAIM_VALID };
        self.save_setting(ADMIN_CLAIM, &serde_json::to_value(&claim)?).await?;
        Ok(token)
    }

    /// Returns whether the token was right; it is worth nothing afterwards.
    pub async fn claim_admin(&self, user: Uuid, token: &str) -> Result<bool> {
        let Some(content) = self.setting(ADMIN_CLAIM).await? else { return Ok(false) };
        let claim: AdminClaim = serde_json::from_value(content)?;
        if claim.hash != hex(&hash(token)) || claim.expires_at < Utc::now() {
            return Ok(false);
        }
        let mut transaction = self.db.begin().await?;
        // Only one of two requests at the same moment finds the row.
        const TAKE: &str = "DELETE FROM settings WHERE name = $1";
        if transaction.execute(TAKE, values![ADMIN_CLAIM]).await? == 0 {
            return Ok(false);
        }
        const SQL: &str =
            "UPDATE users SET role = 'admin', state = 'active' WHERE id = $1 AND state <> 'blocked'";
        if transaction.execute(SQL, values![user]).await? == 0 {
            return Ok(false);
        }
        transaction.commit().await?;
        Ok(true)
    }
}
