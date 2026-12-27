//! Extensions that are offered to the tools, and who may get them.

use super::{Store, all, current, found, name_taken};
use crate::{
    db::{self, Row},
    error::ApiResult,
    extensions::Package,
    values,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct Extension {
    #[serde(skip)]
    pub id: Uuid,
    pub name: String,
    /// What it consists of, as the tools show it before the user allows it.
    pub contents: Value,
    pub fingerprint: String,
    pub bytes: i64,
    pub everyone: bool,
    /// The ids, only for administrators.
    pub teams: Vec<Uuid>,
    /// Counts the changes. The version that its author gave it is in `contents`.
    pub version: i64,
    pub updated_at: DateTime<Utc>,
}

/// Who may get an extension.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Audience {
    pub everyone: bool,
    #[serde(default)]
    pub teams: Vec<Uuid>,
}

impl Extension {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            contents: row.get("contents")?,
            fingerprint: row.get("fingerprint")?,
            bytes: row.get("bytes")?,
            everyone: row.get("everyone")?,
            teams: Vec::new(),
            version: row.get("version")?,
            updated_at: row.get("updated_at")?,
        })
    }
}

impl Store {
    /// The extensions a user may get. This is the only place that decides it.
    pub async fn extensions(&self, user: Uuid, admin: bool) -> Result<Vec<Extension>> {
        const OFFERED: &str = "WHERE e.everyone = $2 OR EXISTS (
                 SELECT 1 FROM extension_teams et JOIN team_members tm ON tm.team_id = et.team_id
                 WHERE et.extension_id = e.id AND tm.user_id = $1)";
        const TEAMS: &str = "SELECT et.extension_id, et.team_id FROM extension_teams et
                             JOIN teams t ON t.id = et.team_id ORDER BY lower(t.name), t.id";
        let (condition, values) = if admin { ("", vec![]) } else { (OFFERED, values![user, true]) };
        let sql = format!(
            "SELECT e.id, e.name, e.contents, e.fingerprint, e.bytes, e.everyone, e.version, e.updated_at
             FROM extensions e {condition} ORDER BY e.name"
        );
        let mut extensions = all(self.db.query(&sql, values).await?, Extension::read)?;
        if admin {
            let read = |row: &Row| Ok((row.get::<Uuid>("extension_id")?, row.get::<Uuid>("team_id")?));
            let teams = all(self.db.query(TEAMS, vec![]).await?, read)?;
            for extension in &mut extensions {
                let own = teams.iter().filter(|(id, _)| *id == extension.id);
                extension.teams = own.map(|(_, team)| *team).collect();
            }
        }
        Ok(extensions)
    }

    /// The compressed files.
    pub async fn extension_files(&self, id: Uuid) -> Result<Option<(String, Vec<u8>)>> {
        const SQL: &str = "SELECT fingerprint, files FROM extensions WHERE id = $1";
        let rows = self.db.query(SQL, values![id]).await?;
        Ok(all(rows, |row| Ok((row.get("fingerprint")?, row.get("files")?)))?.pop())
    }

    pub async fn create_extension(&self, package: Package) -> ApiResult<()> {
        const SQL: &str = "INSERT INTO extensions (id, name, contents, fingerprint, files, bytes, everyone)
                           VALUES ($1, $2, $3, $4, $5, $6, $7)";
        let Package { name, contents, fingerprint, files, bytes } = package;
        let values = values![Uuid::new_v4(), name, contents, fingerprint, files, bytes, false];
        self.db.execute(SQL, values).await.map_err(name_taken)?;
        Ok(())
    }

    /// Replaces the files over `version` only, as for profiles.
    pub async fn replace_extension(&self, id: Uuid, version: i64, package: Package) -> ApiResult<()> {
        const SQL: &str = "UPDATE extensions SET contents = $3, fingerprint = $4, files = $5, bytes = $6,
                               version = version + 1, updated_at = {now}
                           WHERE id = $1 AND version = $2";
        let Package { contents, fingerprint, files, bytes, .. } = package;
        current(self.db.execute(SQL, values![id, version, contents, fingerprint, files, bytes]).await?)
    }

    pub async fn offer_extension(&self, id: Uuid, version: i64, audience: &Audience) -> ApiResult<()> {
        const SQL: &str =
            "UPDATE extensions SET everyone = $3, version = version + 1 WHERE id = $1 AND version = $2";
        const TEAM: &str = "INSERT INTO extension_teams (extension_id, team_id) VALUES ($1, $2)";
        let mut transaction = self.db.begin().await?;
        current(transaction.execute(SQL, values![id, version, audience.everyone]).await?)?;
        transaction.execute("DELETE FROM extension_teams WHERE extension_id = $1", values![id]).await?;
        for team in &audience.teams {
            transaction.execute(TEAM, values![id, team]).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn delete_extension(&self, id: Uuid) -> ApiResult<()> {
        found(self.db.execute("DELETE FROM extensions WHERE id = $1", values![id]).await?)
    }
}
