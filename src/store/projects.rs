//! Teams, projects, boards and work items.

use super::{Store, found, name_taken};
use crate::error::{ApiError, ApiResult};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, Type};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum TeamRole {
    Member,
    /// Manages the members, the projects of the team and their boards.
    Lead,
}

/// The state of a work item, as in the crate persuader-boards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Lane {
    Backlog,
    Ready,
    InProgress,
    Review,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Kind {
    Epic,
    UserStory,
    Bug,
    Task,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Team {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Member {
    #[serde(skip)]
    pub team_id: Uuid,
    /// The id of the user.
    pub id: Uuid,
    pub name: String,
    pub role: TeamRole,
    /// Whether the account can be used.
    pub active: bool,
}

/// Something to choose by its name.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Named {
    pub id: Uuid,
    pub name: String,
}

/// A user to choose. Several can have the same name, so the address is there, too.
#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Person {
    pub id: Uuid,
    pub name: String,
    pub email: Option<String>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub version: i64,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Board {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub team_id: Option<Uuid>,
    pub version: i64,
}

/// How many work items of a board are in a lane.
#[derive(Debug, Clone, FromRow)]
pub struct LaneCount {
    pub board_id: Uuid,
    pub lane: Lane,
    pub items: i64,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct WorkItem {
    // `number` is a word of SQL in some databases.
    #[sqlx(rename = "item_number")]
    pub number: i32,
    pub kind: Kind,
    pub title: String,
    pub description: String,
    pub lane: Lane,
    pub assignee_id: Option<Uuid>,
    pub assignee: Option<String>,
    /// None when the account was deleted.
    pub author: Option<String>,
    pub comments: i64,
    pub version: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
pub struct Comment {
    pub id: Uuid,
    pub author_id: Option<Uuid>,
    pub author: Option<String>,
    pub text: String,
    pub created_at: DateTime<Utc>,
}

/// What users write into a work item.
#[derive(Debug, Clone, Deserialize)]
pub struct ItemDraft {
    pub kind: Kind,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub assignee_id: Option<Uuid>,
}

impl Store {
    // Teams

    /// The teams a user is in.
    pub async fn roles(&self, user: Uuid) -> Result<HashMap<Uuid, TeamRole>> {
        let rows: Vec<(Uuid, TeamRole)> =
            sqlx::query_as("SELECT team_id, role FROM team_members WHERE user_id = $1")
                .bind(user)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().collect())
    }

    pub async fn teams(&self) -> Result<Vec<Team>> {
        Ok(sqlx::query_as("SELECT id, name, description, version FROM teams ORDER BY lower(name), id")
            .fetch_all(&self.pool)
            .await?)
    }

    /// The members of all teams, the leads first.
    pub async fn members(&self) -> Result<Vec<Member>> {
        Ok(sqlx::query_as(
            "SELECT m.team_id, u.id, u.name, m.role, u.state = 'active' AS active
             FROM team_members m JOIN users u ON u.id = m.user_id
             ORDER BY m.role, lower(u.name), u.id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn active_people(&self) -> Result<Vec<Person>> {
        Ok(sqlx::query_as(
            "SELECT id, name, email FROM users WHERE state = 'active' ORDER BY lower(name), id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn create_team(&self, name: &str, description: &str) -> ApiResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO teams (id, name, description) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(name)
            .bind(description)
            .execute(&self.pool)
            .await
            .map_err(name_taken)?;
        Ok(id)
    }

    pub async fn update_team(&self, id: Uuid, version: i64, name: &str, description: &str) -> ApiResult<()> {
        let result = sqlx::query(
            "UPDATE teams SET name = $3, description = $4, version = version + 1 WHERE id = $1 AND version = $2",
        )
        .bind(id)
        .bind(version)
        .bind(name)
        .bind(description)
        .execute(&self.pool)
        .await
        .map_err(name_taken)?;
        current(result.rows_affected())
    }

    pub async fn delete_team(&self, id: Uuid) -> ApiResult<()> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("UPDATE boards SET team_id = NULL WHERE team_id = $1")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        let result =
            sqlx::query("DELETE FROM teams WHERE id = $1").bind(id).execute(&mut *transaction).await?;
        found(result.rows_affected())?;
        transaction.commit().await?;
        Ok(())
    }

    /// Adds an active user to a team or changes the role.
    pub async fn set_member(&self, team: Uuid, user: Uuid, role: TeamRole) -> ApiResult<()> {
        let result = sqlx::query(
            "INSERT INTO team_members (team_id, user_id, role)
             SELECT t.id, u.id, $3 FROM teams t CROSS JOIN users u
             WHERE t.id = $1 AND u.id = $2 AND u.state = 'active'
             ON CONFLICT (team_id, user_id) DO UPDATE SET role = excluded.role",
        )
        .bind(team)
        .bind(user)
        .bind(role)
        .execute(&self.pool)
        .await?;
        found(result.rows_affected())
    }

    pub async fn remove_member(&self, team: Uuid, user: Uuid) -> ApiResult<()> {
        let result = sqlx::query("DELETE FROM team_members WHERE team_id = $1 AND user_id = $2")
            .bind(team)
            .bind(user)
            .execute(&self.pool)
            .await?;
        found(result.rows_affected())
    }

    // Projects

    pub async fn projects(&self) -> Result<Vec<Project>> {
        Ok(sqlx::query_as(
            "SELECT id, name, description, version, updated_at FROM projects ORDER BY lower(name), id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn project(&self, id: Uuid) -> Result<Option<Project>> {
        Ok(sqlx::query_as("SELECT id, name, description, version, updated_at FROM projects WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// The projects and their teams as pairs of ids.
    pub async fn project_teams(&self) -> Result<Vec<(Uuid, Uuid)>> {
        Ok(sqlx::query_as("SELECT project_id, team_id FROM project_teams").fetch_all(&self.pool).await?)
    }

    pub async fn create_project(&self, name: &str, description: &str, teams: &[Uuid]) -> ApiResult<Uuid> {
        let id = Uuid::new_v4();
        let mut transaction = self.pool.begin().await?;
        sqlx::query("INSERT INTO projects (id, name, description) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(name)
            .bind(description)
            .execute(&mut *transaction)
            .await
            .map_err(name_taken)?;
        for team in teams {
            add_team(&mut transaction, id, *team).await?;
        }
        transaction.commit().await?;
        Ok(id)
    }

    pub async fn update_project(
        &self,
        id: Uuid,
        version: i64,
        name: &str,
        description: &str,
        teams: &[Uuid],
    ) -> ApiResult<()> {
        let mut transaction = self.pool.begin().await?;
        // First, because it also locks the project for others who change its teams.
        let result = sqlx::query(
            "UPDATE projects SET name = $3, description = $4, version = version + 1, updated_at = now()
             WHERE id = $1 AND version = $2",
        )
        .bind(id)
        .bind(version)
        .bind(name)
        .bind(description)
        .execute(&mut *transaction)
        .await
        .map_err(name_taken)?;
        current(result.rows_affected())?;
        let before: Vec<Uuid> = sqlx::query_scalar("SELECT team_id FROM project_teams WHERE project_id = $1")
            .bind(id)
            .fetch_all(&mut *transaction)
            .await?;
        for team in before.iter().filter(|team| !teams.contains(team)) {
            for statement in [
                "UPDATE boards SET team_id = NULL WHERE project_id = $1 AND team_id = $2",
                "DELETE FROM project_teams WHERE project_id = $1 AND team_id = $2",
            ] {
                sqlx::query(statement).bind(id).bind(team).execute(&mut *transaction).await?;
            }
        }
        for team in teams.iter().filter(|team| !before.contains(team)) {
            add_team(&mut transaction, id, *team).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn delete_project(&self, id: Uuid) -> ApiResult<()> {
        let result = sqlx::query("DELETE FROM projects WHERE id = $1").bind(id).execute(&self.pool).await?;
        found(result.rows_affected())
    }

    // Boards

    pub async fn boards(&self) -> Result<Vec<Board>> {
        Ok(sqlx::query_as(
            "SELECT id, project_id, name, team_id, version FROM boards ORDER BY lower(name), id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn lane_counts(&self) -> Result<Vec<LaneCount>> {
        Ok(sqlx::query_as("SELECT board_id, lane, count(*) AS items FROM work_items GROUP BY board_id, lane")
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn board(&self, id: Uuid) -> Result<Option<Board>> {
        Ok(sqlx::query_as("SELECT id, project_id, name, team_id, version FROM boards WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn create_board(&self, project: Uuid, name: &str, team: Option<Uuid>) -> ApiResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO boards (id, project_id, name, team_id) VALUES ($1, $2, $3, $4)")
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(team)
            .execute(&self.pool)
            .await
            .map_err(name_taken)?;
        Ok(id)
    }

    pub async fn update_board(
        &self,
        id: Uuid,
        version: i64,
        name: &str,
        team: Option<Uuid>,
    ) -> ApiResult<()> {
        let result = sqlx::query(
            "UPDATE boards SET name = $3, team_id = $4, version = version + 1 WHERE id = $1 AND version = $2",
        )
        .bind(id)
        .bind(version)
        .bind(name)
        .bind(team)
        .execute(&self.pool)
        .await
        .map_err(name_taken)?;
        current(result.rows_affected())
    }

    pub async fn delete_board(&self, id: Uuid) -> ApiResult<()> {
        let result = sqlx::query("DELETE FROM boards WHERE id = $1").bind(id).execute(&self.pool).await?;
        found(result.rows_affected())
    }

    // Work items

    /// In the order of the lanes they are in.
    pub async fn items(&self, board: Uuid) -> Result<Vec<WorkItem>> {
        Ok(sqlx::query_as(
            "SELECT i.item_number, i.kind, i.title, i.description, i.lane, i.assignee_id, a.name AS assignee,
                 w.name AS author, i.version, i.created_at, i.updated_at,
                 (SELECT count(*) FROM work_item_comments c
                  WHERE c.board_id = i.board_id AND c.item_number = i.item_number) AS comments
             FROM work_items i LEFT JOIN users a ON a.id = i.assignee_id LEFT JOIN users w ON w.id = i.author_id
             WHERE i.board_id = $1 ORDER BY i.position, i.item_number",
        )
        .bind(board)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Puts a new item at the end of a lane and returns its number.
    pub async fn create_item(
        &self,
        board: Uuid,
        author: Uuid,
        lane: Lane,
        draft: &ItemDraft,
    ) -> ApiResult<i32> {
        let mut transaction = self.pool.begin().await?;
        // It locks the board, so that two new items get different numbers and places.
        let number: i32 = sqlx::query_scalar(
            "UPDATE boards SET last_item = last_item + 1 WHERE id = $1 RETURNING last_item",
        )
        .bind(board)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
        let position = end_of(&mut transaction, board, lane).await?;
        sqlx::query(
            "INSERT INTO work_items (board_id, item_number, kind, title, description, lane, position, assignee_id, author_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(board)
        .bind(number)
        .bind(draft.kind)
        .bind(&draft.title)
        .bind(&draft.description)
        .bind(lane)
        .bind(position)
        .bind(draft.assignee_id)
        .bind(author)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(number)
    }

    pub async fn update_item(
        &self,
        board: Uuid,
        number: i32,
        version: i64,
        draft: &ItemDraft,
    ) -> ApiResult<()> {
        let result = sqlx::query(
            "UPDATE work_items SET kind = $4, title = $5, description = $6, assignee_id = $7,
                 version = version + 1, updated_at = now()
             WHERE board_id = $1 AND item_number = $2 AND version = $3",
        )
        .bind(board)
        .bind(number)
        .bind(version)
        .bind(draft.kind)
        .bind(&draft.title)
        .bind(&draft.description)
        .bind(draft.assignee_id)
        .execute(&self.pool)
        .await?;
        current(result.rows_affected())
    }

    /// Moves an item in front of `before`. When that has left the lane meanwhile, or without it, the item
    /// goes to the end.
    pub async fn move_item(
        &self,
        board: Uuid,
        number: i32,
        lane: Lane,
        before: Option<i32>,
    ) -> ApiResult<()> {
        if before == Some(number) {
            return Ok(());
        }
        let mut transaction = self.pool.begin().await?;
        // Changes nothing, but locks the board: places are given one after the other.
        sqlx::query("UPDATE boards SET last_item = last_item WHERE id = $1")
            .bind(board)
            .execute(&mut *transaction)
            .await?;
        let place: Option<i32> = match before {
            Some(before) => {
                sqlx::query_scalar(
                    "SELECT position FROM work_items WHERE board_id = $1 AND item_number = $2 AND lane = $3",
                )
                .bind(board)
                .bind(before)
                .bind(lane)
                .fetch_optional(&mut *transaction)
                .await?
            }
            None => None,
        };
        let position = match place {
            Some(place) => {
                sqlx::query(
                    "UPDATE work_items SET position = position + 1
                     WHERE board_id = $1 AND lane = $2 AND position >= $3",
                )
                .bind(board)
                .bind(lane)
                .bind(place)
                .execute(&mut *transaction)
                .await?;
                place
            }
            None => end_of(&mut transaction, board, lane).await?,
        };
        let result = sqlx::query(
            "UPDATE work_items SET position = $4, updated_at = CASE WHEN lane = $3 THEN updated_at ELSE now() END,
                 lane = $3
             WHERE board_id = $1 AND item_number = $2",
        )
        .bind(board)
        .bind(number)
        .bind(lane)
        .bind(position)
        .execute(&mut *transaction)
        .await?;
        found(result.rows_affected())?;
        transaction.commit().await?;
        Ok(())
    }

    pub async fn delete_item(&self, board: Uuid, number: i32) -> ApiResult<()> {
        let result = sqlx::query("DELETE FROM work_items WHERE board_id = $1 AND item_number = $2")
            .bind(board)
            .bind(number)
            .execute(&self.pool)
            .await?;
        found(result.rows_affected())
    }

    pub async fn comments(&self, board: Uuid, number: i32) -> Result<Vec<Comment>> {
        Ok(sqlx::query_as(
            "SELECT c.id, c.author_id, u.name AS author, c.text, c.created_at
             FROM work_item_comments c LEFT JOIN users u ON u.id = c.author_id
             WHERE c.board_id = $1 AND c.item_number = $2 ORDER BY c.created_at, c.id",
        )
        .bind(board)
        .bind(number)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn create_comment(&self, board: Uuid, number: i32, author: Uuid, text: &str) -> ApiResult<()> {
        let result = sqlx::query(
            "INSERT INTO work_item_comments (id, board_id, item_number, author_id, text)
             SELECT $1, board_id, item_number, $4, $5 FROM work_items WHERE board_id = $2 AND item_number = $3",
        )
        .bind(Uuid::new_v4())
        .bind(board)
        .bind(number)
        .bind(author)
        .bind(text)
        .execute(&self.pool)
        .await?;
        found(result.rows_affected())
    }
}

/// What a deleted user wrote stays, without the name.
pub(super) async fn forget_user(connection: &mut PgConnection, user: Uuid) -> Result<()> {
    for statement in [
        "UPDATE work_items SET assignee_id = NULL WHERE assignee_id = $1",
        "UPDATE work_items SET author_id = NULL WHERE author_id = $1",
        "UPDATE work_item_comments SET author_id = NULL WHERE author_id = $1",
    ] {
        sqlx::query(statement).bind(user).execute(&mut *connection).await?;
    }
    Ok(())
}

async fn add_team(connection: &mut PgConnection, project: Uuid, team: Uuid) -> Result<()> {
    // A team that was deleted meanwhile is left out.
    sqlx::query("INSERT INTO project_teams (project_id, team_id) SELECT $1, id FROM teams WHERE id = $2")
        .bind(project)
        .bind(team)
        .execute(connection)
        .await?;
    Ok(())
}

async fn end_of(connection: &mut PgConnection, board: Uuid, lane: Lane) -> Result<i32> {
    let last: Option<i32> =
        sqlx::query_scalar("SELECT max(position) FROM work_items WHERE board_id = $1 AND lane = $2")
            .bind(board)
            .bind(lane)
            .fetch_one(connection)
            .await?;
    Ok(last.map_or(0, |last| last + 1))
}

/// For changes that name the version they started from.
fn current(rows: u64) -> ApiResult<()> {
    if rows == 0 { Err(ApiError::Outdated) } else { Ok(()) }
}
