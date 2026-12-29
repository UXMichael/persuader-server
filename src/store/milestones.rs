//! Milestones of projects.

use super::{Lane, Store, all, found, name_taken, projects::current};
use crate::{
    db::{self, Error, Row, Transaction},
    error::ApiResult,
    values,
};
use anyhow::Result;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct Milestone {
    pub id: Uuid,
    #[serde(skip)]
    pub project_id: Uuid,
    pub name: String,
    pub description: String,
    /// The day by which it is to be reached.
    pub due: Option<NaiveDate>,
    pub reached_at: Option<DateTime<Utc>>,
    pub version: i64,
}

/// What users write into a milestone.
#[derive(Debug, Clone, Deserialize)]
pub struct MilestoneDraft {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub due: Option<NaiveDate>,
    #[serde(default)]
    pub reached: bool,
}

impl Milestone {
    fn read(row: &Row) -> db::Result<Self> {
        let due: Option<String> = row.get("due_on")?;
        let due = due.map(|day| day.parse()).transpose();
        Ok(Self {
            id: row.get("id")?,
            project_id: row.get("project_id")?,
            name: row.get("name")?,
            description: row.get("description")?,
            due: due.map_err(|error| Error::new(format!("a milestone has no valid day: {error}")))?,
            reached_at: row.get("reached_at")?,
            version: row.get("version")?,
        })
    }
}

impl MilestoneDraft {
    fn day(&self) -> Option<String> {
        self.due.map(|day| day.to_string())
    }
}

/// The boards of the project show its milestones. First in a transaction, as every change of a board.
async fn touch_boards(transaction: &mut Transaction, project: Uuid) -> db::Result<()> {
    const SQL: &str = "UPDATE boards SET revision = revision + 1 WHERE project_id = $1";
    transaction.execute(SQL, values![project]).await.map(drop)
}

impl Store {
    /// Of a project or of all, in the order in which they are due; those without a day last.
    pub async fn milestones(&self, project: Option<Uuid>) -> Result<Vec<Milestone>> {
        const ORDER: &str = "ORDER BY CASE WHEN due_on IS NULL THEN 1 ELSE 0 END, due_on, created_at, id";
        let rows = match project {
            Some(project) => {
                let sql = format!("SELECT * FROM milestones WHERE project_id = $1 {ORDER}");
                self.db.query(&sql, values![project]).await?
            }
            None => self.db.query(&format!("SELECT * FROM milestones {ORDER}"), vec![]).await?,
        };
        all(rows, Milestone::read)
    }

    pub async fn project_of_milestone(&self, id: Uuid) -> Result<Option<Uuid>> {
        let row = self.db.query_one("SELECT project_id FROM milestones WHERE id = $1", values![id]).await?;
        Ok(row.map(|row| row.get("project_id")).transpose()?)
    }

    /// How many work items lead to each milestone, by their lane.
    pub async fn milestone_counts(&self) -> Result<Vec<(Uuid, Lane, i64)>> {
        const SQL: &str = "SELECT milestone_id, lane, count(*) AS items FROM work_items
                           WHERE milestone_id IS NOT NULL GROUP BY milestone_id, lane";
        let rows = self.db.query(SQL, vec![]).await?;
        all(rows, |row| Ok((row.get("milestone_id")?, Lane::read(row, "lane")?, row.get("items")?)))
    }

    pub async fn create_milestone(&self, project: Uuid, draft: &MilestoneDraft) -> ApiResult<Uuid> {
        const SQL: &str = "INSERT INTO milestones (id, project_id, name, description, due_on, reached_at)
                           VALUES ($1, $2, $3, $4, $5, $6)";
        let id = Uuid::new_v4();
        let reached = draft.reached.then(Utc::now);
        let values = values![id, project, draft.name, draft.description, draft.day(), reached];
        let mut transaction = self.db.begin().await?;
        touch_boards(&mut transaction, project).await?;
        transaction.execute(SQL, values).await.map_err(name_taken)?;
        self.commit(transaction).await?;
        Ok(id)
    }

    pub async fn update_milestone(
        &self,
        project: Uuid,
        id: Uuid,
        version: i64,
        draft: &MilestoneDraft,
    ) -> ApiResult<()> {
        // It keeps the time at which it was reached first.
        const SQL: &str = "UPDATE milestones SET name = $4, description = $5, due_on = $6,
                               reached_at = CASE WHEN $7 = 1 THEN coalesce(reached_at, {now}) END,
                               version = version + 1
                           WHERE id = $1 AND project_id = $2 AND version = $3";
        let reached = i64::from(draft.reached);
        let values = values![id, project, version, draft.name, draft.description, draft.day(), reached];
        let mut transaction = self.db.begin().await?;
        touch_boards(&mut transaction, project).await?;
        current(transaction.execute(SQL, values).await.map_err(name_taken)?)?;
        self.commit(transaction).await?;
        Ok(())
    }

    pub async fn delete_milestone(&self, project: Uuid, id: Uuid) -> ApiResult<()> {
        let mut transaction = self.db.begin().await?;
        touch_boards(&mut transaction, project).await?;
        let cleared = "UPDATE work_items SET milestone_id = NULL WHERE milestone_id = $1";
        transaction.execute(cleared, values![id]).await?;
        found(transaction.execute("DELETE FROM milestones WHERE id = $1", values![id]).await?)?;
        self.commit(transaction).await?;
        Ok(())
    }
}
