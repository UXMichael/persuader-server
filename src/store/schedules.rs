//! Schedules of workflows. Every server looks for those that are due; whoever moves the next time first makes the run.

use super::{NewJob, Store, all, found, runners::insert_run};
use crate::{
    db::{self, Row},
    error::ApiResult,
    values,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

/// Schedules that one look takes; the next one takes the others.
const DUE: usize = 50;

#[derive(Debug, Clone, Serialize)]
pub struct Schedule {
    pub id: Uuid,
    pub workflow_id: Uuid,
    /// Whose rights its runs have.
    pub user_id: Uuid,
    pub user: String,
    pub task: String,
    /// Days of the week from Monday, 1 to 7.
    pub days: Vec<u8>,
    /// Such as `07:30`, on the clock of the time zone.
    pub time: String,
    pub time_zone: String,
    /// None while it is paused.
    pub next_at: Option<DateTime<Utc>>,
    pub last_at: Option<DateTime<Utc>>,
    /// Why the last time had no run: `rights`, `no_runner`, `busy`, or "".
    pub problem: String,
    /// That it runs, which does not have to be the one in use.
    pub workflow_version: i64,
    #[serde(skip)]
    pub project_id: Uuid,
    #[serde(skip)]
    pub definitions: Value,
}

/// What its user can change.
pub struct ScheduleDraft<'a> {
    pub task: &'a str,
    pub days: &'a [u8],
    pub time: &'a str,
    pub time_zone: &'a str,
    pub next_at: Option<DateTime<Utc>>,
    /// The workflow as it is now, to take it over.
    pub plan: Option<(i64, Value)>,
}

impl Schedule {
    fn read(row: &Row) -> db::Result<Self> {
        let days: String = row.get("weekdays")?;
        Ok(Self {
            id: row.get("id")?,
            workflow_id: row.get("workflow_id")?,
            user_id: row.get("user_id")?,
            user: row.get("user_name")?,
            task: row.get("task")?,
            days: days.split(',').filter_map(|day| day.parse().ok()).collect(),
            time: row.get("clock")?,
            time_zone: row.get("time_zone")?,
            next_at: row.get("next_at")?,
            last_at: row.get("last_at")?,
            problem: row.get("problem")?,
            workflow_version: row.get("workflow_version")?,
            project_id: row.get("project_id")?,
            definitions: row.get("definitions")?,
        })
    }
}

fn joined(days: &[u8]) -> String {
    days.iter().map(u8::to_string).collect::<Vec<_>>().join(",")
}

const SCHEDULE: &str = "SELECT s.*, u.name AS user_name, w.project_id FROM workflow_schedules s
                        JOIN workflows w ON w.id = s.workflow_id JOIN users u ON u.id = s.user_id";

impl Store {
    pub async fn schedules(&self, project: Uuid) -> Result<Vec<Schedule>> {
        let sql = format!("{SCHEDULE} WHERE w.project_id = $1 ORDER BY s.created_at, s.id");
        all(self.db.query(&sql, values![project]).await?, Schedule::read)
    }

    pub async fn schedule(&self, id: Uuid) -> Result<Option<Schedule>> {
        let row = self.db.query_one(&format!("{SCHEDULE} WHERE s.id = $1"), values![id]).await?;
        Ok(row.as_ref().map(Schedule::read).transpose()?)
    }

    pub async fn create_schedule(
        &self,
        workflow: Uuid,
        user: Uuid,
        draft: ScheduleDraft<'_>,
    ) -> ApiResult<Uuid> {
        const SQL: &str =
            "INSERT INTO workflow_schedules (id, workflow_id, user_id, definitions, workflow_version,
                               task, weekdays, clock, time_zone, next_at)
                           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)";
        let ScheduleDraft { task, days, time, time_zone, next_at, plan } = draft;
        let (version, plan) = plan.unwrap_or_default();
        let id = Uuid::new_v4();
        let new = values![id, workflow, user, plan, version, task, joined(days), time, time_zone, next_at];
        self.db.execute(SQL, new).await?;
        self.tell().await;
        Ok(id)
    }

    pub async fn update_schedule(&self, id: Uuid, draft: ScheduleDraft<'_>) -> ApiResult<()> {
        const SQL: &str =
            "UPDATE workflow_schedules SET task = $2, weekdays = $3, clock = $4, time_zone = $5,
                               next_at = $6 WHERE id = $1";
        const TAKE_OVER: &str =
            "UPDATE workflow_schedules SET workflow_version = $2, definitions = $3 WHERE id = $1";
        let ScheduleDraft { task, days, time, time_zone, next_at, plan } = draft;
        let mut transaction = self.db.begin().await?;
        let values = values![id, task, joined(days), time, time_zone, next_at];
        found(transaction.execute(SQL, values).await?)?;
        if let Some((version, plan)) = plan {
            transaction.execute(TAKE_OVER, values![id, version, plan]).await?;
        }
        self.commit(transaction).await?;
        Ok(())
    }

    /// Without a next time it is paused.
    pub async fn set_next(&self, id: Uuid, next_at: Option<DateTime<Utc>>) -> ApiResult<()> {
        const SQL: &str = "UPDATE workflow_schedules SET next_at = $2, problem = NULL WHERE id = $1";
        found(self.db.execute(SQL, values![id, next_at]).await?)?;
        self.tell().await;
        Ok(())
    }

    /// Its runs stay.
    pub async fn delete_schedule(&self, id: Uuid) -> ApiResult<()> {
        found(self.db.execute("DELETE FROM workflow_schedules WHERE id = $1", values![id]).await?)?;
        self.tell().await;
        Ok(())
    }

    pub async fn due_schedules(&self) -> Result<Vec<Schedule>> {
        let sql = format!(
            "{SCHEDULE} WHERE s.next_at <= {{now}} ORDER BY s.next_at, s.id
             OFFSET 0 ROWS FETCH NEXT {DUE} ROWS ONLY"
        );
        all(self.db.query(&sql, vec![]).await?, Schedule::read)
    }

    /// Whether a run of the schedule is not over yet. One that has failed does not count.
    pub async fn is_busy(&self, schedule: Uuid) -> Result<bool> {
        const SQL: &str = "SELECT j.run_id FROM workflow_jobs j JOIN workflow_runs r ON r.id = j.run_id
                           WHERE j.schedule_id = $1 AND r.state IN ('running', 'waiting', 'paused')";
        Ok(!self.db.query(SQL, values![schedule]).await?.is_empty())
    }

    /// Moves on to the next time, with a run or with the reason why there is none. False when another server was faster
    /// or somebody has changed the schedule.
    pub async fn pass_schedule(
        &self,
        due: &Schedule,
        next_at: Option<DateTime<Utc>>,
        problem: Option<&str>,
    ) -> Result<bool> {
        const SQL: &str = "UPDATE workflow_schedules SET next_at = $3, problem = $4, last_at = $5
                           WHERE id = $1 AND next_at = $2";
        let runs = problem.is_none();
        let last_at = if runs { Some(Utc::now()) } else { due.last_at };
        let mut transaction = self.db.begin().await?;
        let values = values![due.id, due.next_at, next_at, problem, last_at];
        if transaction.execute(SQL, values).await? == 0 {
            return Ok(false);
        }
        if runs {
            let new = NewJob {
                user: due.user_id,
                computer: None,
                schedule: Some(due.id),
                project: due.project_id,
                workflow: due.workflow_id,
                version: due.workflow_version,
                task: &due.task,
                plan: due.definitions.clone(),
            };
            insert_run(&mut transaction, new).await?;
        }
        self.commit(transaction).await?;
        Ok(true)
    }
}
