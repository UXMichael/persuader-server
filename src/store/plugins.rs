//! Plugins of the server. Their components are in the database, so that every server has them.

use super::{Store, all, current, found, name_taken};
use crate::{
    db::{self, Row},
    error::ApiResult,
    plugins::{About, Package},
    values,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct Plugin {
    #[serde(skip)]
    pub id: Uuid,
    pub name: String,
    pub about: About,
    pub fingerprint: String,
    pub bytes: i64,
    pub settings: Value,
    pub active: bool,
    /// Counts the changes. The version that its author gave it is in `about`.
    pub version: i64,
    pub updated_at: DateTime<Utc>,
}

impl Plugin {
    fn read(row: &Row) -> db::Result<(Self, Value)> {
        let plugin = Self {
            id: row.get("id")?,
            name: row.get("name")?,
            about: About::default(),
            fingerprint: row.get("fingerprint")?,
            bytes: row.get("bytes")?,
            settings: row.get("settings")?,
            active: row.get("active")?,
            version: row.get("version")?,
            updated_at: row.get("updated_at")?,
        };
        Ok((plugin, row.get("about")?))
    }
}

impl Store {
    pub async fn plugins(&self) -> Result<Vec<Plugin>> {
        const SQL: &str = "SELECT id, name, about, fingerprint, bytes, settings, active, version, updated_at
                           FROM plugins ORDER BY name";
        let rows = all(self.db.query(SQL, vec![]).await?, Plugin::read)?;
        rows.into_iter()
            .map(|(plugin, about)| Ok(Plugin { about: serde_json::from_value(about)?, ..plugin }))
            .collect()
    }

    /// The compressed component, unless there is another one by now.
    pub async fn plugin_component(&self, id: Uuid, fingerprint: &str) -> Result<Option<Vec<u8>>> {
        const SQL: &str = "SELECT component FROM plugins WHERE id = $1 AND fingerprint = $2";
        let row = self.db.query_one(SQL, values![id, fingerprint]).await?;
        Ok(row.map(|row| row.get("component")).transpose()?)
    }

    /// A new plugin does nothing until somebody turns it on.
    pub async fn create_plugin(&self, package: Package) -> ApiResult<()> {
        const SQL: &str =
            "INSERT INTO plugins (id, name, about, fingerprint, component, bytes, settings, active)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)";
        let Package { name, about, fingerprint, component, bytes } = package;
        let about = serde_json::to_value(about)?;
        let values = values![Uuid::new_v4(), name, about, fingerprint, component, bytes, json!({}), false];
        self.db.execute(SQL, values).await.map_err(name_taken)?;
        Ok(())
    }

    /// Replaces the component over `version` only; whether it is active and its settings stay.
    pub async fn replace_plugin(&self, id: Uuid, version: i64, package: Package) -> ApiResult<()> {
        const SQL: &str = "UPDATE plugins SET about = $3, fingerprint = $4, component = $5, bytes = $6,
                               version = version + 1, updated_at = {now}
                           WHERE id = $1 AND version = $2";
        let Package { about, fingerprint, component, bytes, .. } = package;
        let about = serde_json::to_value(about)?;
        current(self.db.execute(SQL, values![id, version, about, fingerprint, component, bytes]).await?)
    }

    pub async fn update_plugin(
        &self,
        id: Uuid,
        version: i64,
        active: bool,
        settings: &Value,
    ) -> ApiResult<()> {
        const SQL: &str = "UPDATE plugins SET active = $3, settings = $4, version = version + 1
                           WHERE id = $1 AND version = $2";
        current(self.db.execute(SQL, values![id, version, active, settings.clone()]).await?)
    }

    pub async fn delete_plugin(&self, id: Uuid) -> ApiResult<()> {
        found(self.db.execute("DELETE FROM plugins WHERE id = $1", values![id]).await?)
    }
}
