//! Teams, projects, boards and work items.

use super::{State, Store, all, found, name_taken, units, word};
use crate::{
    db::{self, Row, ToValue, Transaction},
    error::{ApiError, ApiResult},
    pm2::{Status, UnitKind},
    values,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TeamRole {
    Member,
    /// Manages the members, the projects of the team and their boards.
    Lead,
}

/// The state of a work item, as in the crate persuader-boards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    Backlog,
    Ready,
    InProgress,
    Review,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Epic,
    UserStory,
    Bug,
    Task,
}

/// How much a work item matters, after MoSCoW.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Must,
    Should,
    Could,
    /// Not this time.
    Wont,
}

#[derive(Debug, Clone, Serialize)]
pub struct Team {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize)]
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
#[derive(Debug, Clone, Serialize)]
pub struct Named {
    pub id: Uuid,
    pub name: String,
}

/// A user to choose. Several can have the same name, so the address is there, too.
#[derive(Debug, Clone, Serialize)]
pub struct Person {
    pub id: Uuid,
    pub name: String,
    pub email: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub version: i64,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Board {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub team_id: Option<Uuid>,
    /// Counts the changes of name and team.
    pub version: i64,
    /// Counts all changes, also those of the work items and their comments.
    pub revision: i64,
}

/// How many work items of a board are in a lane.
#[derive(Debug, Clone)]
pub struct LaneCount {
    pub board_id: Uuid,
    pub lane: Lane,
    pub items: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkItem {
    pub number: i64,
    pub kind: Kind,
    pub title: String,
    pub description: String,
    pub lane: Lane,
    pub assignee_id: Option<Uuid>,
    pub assignee: Option<String>,
    /// The agent that works on it, such as Claude; then it has no assignee.
    pub agent: Option<String>,
    pub priority: Option<Priority>,
    pub milestone_id: Option<Uuid>,
    /// None when the account was deleted.
    pub author: Option<String>,
    pub comments: i64,
    pub attachments: i64,
    pub version: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// What it waits for, and what waits for it. Empty until [`link`] has filled them.
    pub predecessors: Vec<LinkedItem>,
    pub successors: Vec<LinkedItem>,
}

/// Where a work item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemRef {
    pub board_id: Uuid,
    pub number: i64,
}

/// What others show of a work item that they wait for or that waits for them.
#[derive(Debug, Clone, Serialize)]
pub struct LinkedItem {
    pub board_id: Uuid,
    /// The name of the board.
    pub board: String,
    pub number: i64,
    pub title: String,
    pub lane: Lane,
}

/// `after` waits for `before`.
#[derive(Debug, Clone)]
pub struct Link {
    pub after: LinkedItem,
    pub before: LinkedItem,
}

/// What a work item keeps on another board.
#[derive(Debug, Clone, Copy)]
pub struct Kept {
    pub assignee: bool,
    pub milestone: bool,
    pub links: bool,
}

#[derive(Debug, Clone, Serialize)]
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
    /// Without it the item keeps the one it has, as clients before version 0.21 expect.
    #[serde(default, deserialize_with = "given")]
    pub milestone_id: Option<Option<Uuid>>,
    /// Without these two it keeps them, as clients before version 0.23 expect.
    #[serde(default, deserialize_with = "given")]
    pub agent: Option<Option<String>>,
    #[serde(default, deserialize_with = "given")]
    pub priority: Option<Option<Priority>>,
    /// Without these two it keeps its links, as clients before version 0.37 expect.
    #[serde(default)]
    pub predecessors: Option<Vec<ItemRef>>,
    #[serde(default)]
    pub successors: Option<Vec<ItemRef>>,
}

/// An item with the board it is on.
#[derive(Debug, Clone, Serialize)]
pub struct PlacedItem {
    #[serde(skip)]
    pub project_id: Uuid,
    pub board: Named,
    #[serde(flatten)]
    pub item: WorkItem,
}

/// Tells null from a key that is not there.
pub fn given<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    value: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(value).map(Some)
}

word!(TeamRole { Member => "member", Lead => "lead" });
word!(Lane {
    Backlog => "backlog",
    Ready => "ready",
    InProgress => "in_progress",
    Review => "review",
    Done => "done",
});
word!(Priority { Must => "must", Should => "should", Could => "could", Wont => "wont" });
word!(Kind { Epic => "epic", UserStory => "user_story", Bug => "bug", Task => "task" });

impl Team {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            description: row.get("description")?,
            version: row.get("version")?,
        })
    }
}

impl Member {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            team_id: row.get("team_id")?,
            id: row.get("id")?,
            name: row.get("name")?,
            role: TeamRole::read(row, "role")?,
            active: State::read(row, "state")? == State::Active,
        })
    }
}

impl Person {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self { id: row.get("id")?, name: row.get("name")?, email: row.get("email")? })
    }
}

impl Project {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            description: row.get("description")?,
            version: row.get("version")?,
            updated_at: row.get("updated_at")?,
        })
    }
}

impl Board {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            project_id: row.get("project_id")?,
            name: row.get("name")?,
            team_id: row.get("team_id")?,
            version: row.get("version")?,
            revision: row.get("revision")?,
        })
    }
}

impl LaneCount {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self { board_id: row.get("board_id")?, lane: Lane::read(row, "lane")?, items: row.get("items")? })
    }
}

impl WorkItem {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            number: row.get("item_number")?,
            kind: Kind::read(row, "kind")?,
            title: row.get("title")?,
            description: row.get("description")?,
            lane: Lane::read(row, "lane")?,
            assignee_id: row.get("assignee_id")?,
            assignee: row.get("assignee")?,
            agent: row.get("agent")?,
            priority: match row.get::<Option<String>>("priority")? {
                Some(_) => Some(Priority::read(row, "priority")?),
                None => None,
            },
            milestone_id: row.get("milestone_id")?,
            author: row.get("author")?,
            comments: row.get("comments")?,
            attachments: row.get("attachments")?,
            version: row.get("version")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            predecessors: Vec::new(),
            successors: Vec::new(),
        })
    }
}

impl LinkedItem {
    pub fn place(&self) -> ItemRef {
        ItemRef { board_id: self.board_id, number: self.number }
    }

    /// From columns whose names begin with `prefix`.
    fn read(row: &Row, prefix: &str) -> db::Result<Self> {
        let name = |column: &str| format!("{prefix}{column}");
        Ok(Self {
            board_id: row.get(&name("board_id"))?,
            board: row.get(&name("board"))?,
            number: row.get(&name("item_number"))?,
            title: row.get(&name("title"))?,
            lane: Lane::read(row, &name("lane"))?,
        })
    }
}

/// Tells an item on this board what it waits for and what waits for it.
pub fn link(item: &mut WorkItem, board: Uuid, links: &[Link]) {
    let own = ItemRef { board_id: board, number: item.number };
    let of = |link: &&Link| link.after.place() == own;
    item.predecessors = links.iter().filter(of).map(|link| link.before.clone()).collect();
    let of = |link: &&Link| link.before.place() == own;
    item.successors = links.iter().filter(of).map(|link| link.after.clone()).collect();
}

impl Comment {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            author_id: row.get("author_id")?,
            author: row.get("author")?,
            text: row.get("text")?,
            created_at: row.get("created_at")?,
        })
    }
}

const ITEMS: &str =
    "SELECT i.item_number, i.kind, i.title, i.description, i.lane, i.assignee_id, a.name AS assignee,
         i.agent, i.priority, m.id AS milestone_id, w.name AS author, i.version, i.created_at, i.updated_at,
         b.id AS board_id, b.name AS board_name, b.project_id,
         (SELECT count(*) FROM work_item_comments c
          WHERE c.board_id = i.board_id AND c.item_number = i.item_number) AS comments,
         (SELECT count(*) FROM work_item_attachments f
          WHERE f.board_id = i.board_id AND f.item_number = i.item_number) AS attachments
     FROM work_items i JOIN boards b ON b.id = i.board_id LEFT JOIN users a ON a.id = i.assignee_id
         LEFT JOIN users w ON w.id = i.author_id LEFT JOIN milestones m ON m.id = i.milestone_id";

impl Store {
    // Teams

    /// The teams a user is in.
    pub async fn roles(&self, user: Uuid) -> Result<HashMap<Uuid, TeamRole>> {
        const SQL: &str = "SELECT team_id, role FROM team_members WHERE user_id = $1";
        let rows = self.db.query(SQL, values![user]).await?;
        rows.iter().map(|row| Ok((row.get("team_id")?, TeamRole::read(row, "role")?))).collect()
    }

    pub async fn teams(&self) -> Result<Vec<Team>> {
        const SQL: &str = "SELECT id, name, description, version FROM teams ORDER BY lower(name), id";
        all(self.db.query(SQL, vec![]).await?, Team::read)
    }

    /// The members of all teams, the leads first.
    pub async fn members(&self) -> Result<Vec<Member>> {
        const SQL: &str = "SELECT m.team_id, u.id, u.name, m.role, u.state
                           FROM team_members m JOIN users u ON u.id = m.user_id
                           ORDER BY m.role, lower(u.name), u.id";
        all(self.db.query(SQL, vec![]).await?, Member::read)
    }

    pub async fn active_people(&self) -> Result<Vec<Person>> {
        const SQL: &str = "SELECT id, name, email FROM users WHERE state = 'active' ORDER BY lower(name), id";
        all(self.db.query(SQL, vec![]).await?, Person::read)
    }

    pub async fn create_team(&self, name: &str, description: &str) -> ApiResult<Uuid> {
        const SQL: &str = "INSERT INTO teams (id, name, description) VALUES ($1, $2, $3)";
        let id = Uuid::new_v4();
        self.db.execute(SQL, values![id, name, description]).await.map_err(name_taken)?;
        self.tell().await;
        Ok(id)
    }

    pub async fn update_team(&self, id: Uuid, version: i64, name: &str, description: &str) -> ApiResult<()> {
        const SQL: &str = "UPDATE teams SET name = $3, description = $4, version = version + 1
                           WHERE id = $1 AND version = $2";
        let changed = self.db.execute(SQL, values![id, version, name, description]).await;
        current(changed.map_err(name_taken)?)?;
        self.tell().await;
        Ok(())
    }

    pub async fn delete_team(&self, id: Uuid) -> ApiResult<()> {
        let mut transaction = self.db.begin().await?;
        transaction
            .execute(
                "UPDATE boards SET team_id = NULL, revision = revision + 1 WHERE team_id = $1",
                values![id],
            )
            .await?;
        found(transaction.execute("DELETE FROM teams WHERE id = $1", values![id]).await?)?;
        self.commit(transaction).await?;
        Ok(())
    }

    /// Adds an active user to a team or changes the role.
    pub async fn set_member(&self, team: Uuid, user: Uuid, role: TeamRole) -> ApiResult<()> {
        const UPDATE: &str = "UPDATE team_members SET role = $3 WHERE team_id = $1 AND user_id = $2
                              AND user_id IN (SELECT id FROM users WHERE state = 'active')";
        const INSERT: &str = "INSERT INTO team_members (team_id, user_id, role)
                              SELECT t.id, u.id, $3 FROM teams t CROSS JOIN users u
                              WHERE t.id = $1 AND u.id = $2 AND u.state = 'active'";
        let values = values![team, user, role];
        if self.db.execute(UPDATE, values.clone()).await? == 0 {
            match self.db.execute(INSERT, values.clone()).await {
                // Another request has just added the user, or the user is a member but not active.
                Err(error) if error.is_unique_violation() => found(self.db.execute(UPDATE, values).await?)?,
                added => found(added?)?,
            }
        }
        self.tell().await;
        Ok(())
    }

    pub async fn remove_member(&self, team: Uuid, user: Uuid) -> ApiResult<()> {
        const SQL: &str = "DELETE FROM team_members WHERE team_id = $1 AND user_id = $2";
        found(self.db.execute(SQL, values![team, user]).await?)?;
        self.tell().await;
        Ok(())
    }

    // Projects

    pub async fn projects(&self) -> Result<Vec<Project>> {
        const SQL: &str =
            "SELECT id, name, description, version, updated_at FROM projects ORDER BY lower(name), id";
        all(self.db.query(SQL, vec![]).await?, Project::read)
    }

    pub async fn project(&self, id: Uuid) -> Result<Option<Project>> {
        const SQL: &str = "SELECT id, name, description, version, updated_at FROM projects WHERE id = $1";
        let row = self.db.query_one(SQL, values![id]).await?;
        Ok(row.as_ref().map(Project::read).transpose()?)
    }

    /// The projects and their teams as pairs of ids.
    pub async fn project_teams(&self) -> Result<Vec<(Uuid, Uuid)>> {
        let rows = self.db.query("SELECT project_id, team_id FROM project_teams", vec![]).await?;
        all(rows, |row| Ok((row.get("project_id")?, row.get("team_id")?)))
    }

    /// `parent` is the portfolio or programme it goes into.
    pub async fn create_project(
        &self,
        name: &str,
        description: &str,
        teams: &[Uuid],
        parent: Option<Uuid>,
        status: Status,
    ) -> ApiResult<Uuid> {
        const SQL: &str = "INSERT INTO projects (id, name, description) VALUES ($1, $2, $3)";
        let id = Uuid::new_v4();
        let mut transaction = self.db.begin().await?;
        transaction.execute(SQL, values![id, name, description]).await.map_err(name_taken)?;
        units::insert(&mut transaction, id, UnitKind::Project, parent, status).await?;
        for team in teams {
            add_team(&mut transaction, id, *team).await?;
        }
        self.commit(transaction).await?;
        Ok(id)
    }

    /// `place` is the portfolio or programme it moves to and its status there.
    pub async fn update_project(
        &self,
        id: Uuid,
        version: i64,
        name: &str,
        description: &str,
        teams: &[Uuid],
        place: Option<(Option<Uuid>, Status)>,
    ) -> ApiResult<()> {
        const SQL: &str =
            "UPDATE projects SET name = $3, description = $4, version = version + 1, updated_at = {now}
             WHERE id = $1 AND version = $2";
        let mut transaction = self.db.begin().await?;
        // First, because it also locks the project for others who change its teams.
        let changed = transaction.execute(SQL, values![id, version, name, description]).await;
        current(changed.map_err(name_taken)?)?;
        let rows =
            transaction.query("SELECT team_id FROM project_teams WHERE project_id = $1", values![id]).await?;
        let before: Vec<Uuid> = all(rows, |row| row.get("team_id"))?;
        for team in before.iter().filter(|team| !teams.contains(team)) {
            for statement in [
                "UPDATE boards SET team_id = NULL WHERE project_id = $1 AND team_id = $2",
                "DELETE FROM project_teams WHERE project_id = $1 AND team_id = $2",
            ] {
                transaction.execute(statement, values![id, team]).await?;
            }
        }
        for team in teams.iter().filter(|team| !before.contains(team)) {
            add_team(&mut transaction, id, *team).await?;
        }
        if let Some((parent, status)) = place {
            units::put_in_place(&mut transaction, id, parent, status).await?;
        }
        // They show the name and the people of the project.
        const SEEN: &str = "UPDATE boards SET revision = revision + 1 WHERE project_id = $1";
        transaction.execute(SEEN, values![id]).await?;
        self.commit(transaction).await?;
        Ok(())
    }

    pub async fn delete_project(&self, id: Uuid) -> ApiResult<()> {
        let mut transaction = self.db.begin().await?;
        found(transaction.execute("DELETE FROM projects WHERE id = $1", values![id]).await?)?;
        transaction.execute("DELETE FROM units WHERE id = $1", values![id]).await?;
        self.commit(transaction).await?;
        Ok(())
    }

    // Boards

    pub async fn boards(&self) -> Result<Vec<Board>> {
        const SQL: &str =
            "SELECT id, project_id, name, team_id, version, revision FROM boards ORDER BY lower(name), id";
        all(self.db.query(SQL, vec![]).await?, Board::read)
    }

    pub async fn lane_counts(&self) -> Result<Vec<LaneCount>> {
        const SQL: &str = "SELECT board_id, lane, count(*) AS items FROM work_items GROUP BY board_id, lane";
        all(self.db.query(SQL, vec![]).await?, LaneCount::read)
    }

    pub async fn board(&self, id: Uuid) -> Result<Option<Board>> {
        const SQL: &str = "SELECT id, project_id, name, team_id, version, revision FROM boards WHERE id = $1";
        let row = self.db.query_one(SQL, values![id]).await?;
        Ok(row.as_ref().map(Board::read).transpose()?)
    }

    pub async fn create_board(&self, project: Uuid, name: &str, team: Option<Uuid>) -> ApiResult<Uuid> {
        const SQL: &str = "INSERT INTO boards (id, project_id, name, team_id) VALUES ($1, $2, $3, $4)";
        let id = Uuid::new_v4();
        self.db.execute(SQL, values![id, project, name, team]).await.map_err(name_taken)?;
        self.tell().await;
        Ok(id)
    }

    pub async fn update_board(
        &self,
        id: Uuid,
        version: i64,
        name: &str,
        team: Option<Uuid>,
    ) -> ApiResult<()> {
        const SQL: &str = "UPDATE boards SET name = $3, team_id = $4, version = version + 1,
                               revision = revision + 1
                           WHERE id = $1 AND version = $2";
        let changed = self.db.execute(SQL, values![id, version, name, team]).await;
        current(changed.map_err(name_taken)?)?;
        self.tell().await;
        Ok(())
    }

    pub async fn delete_board(&self, id: Uuid) -> ApiResult<()> {
        let mut transaction = self.db.begin().await?;
        found(transaction.execute("DELETE FROM boards WHERE id = $1", values![id]).await?)?;
        // Nothing waits for them any more.
        transaction.execute("DELETE FROM work_item_links WHERE before_board_id = $1", values![id]).await?;
        self.commit(transaction).await?;
        Ok(())
    }

    /// How often each of these boards was changed. Boards that do not exist are missing.
    pub async fn revisions(&self, boards: &[Uuid]) -> Result<HashMap<Uuid, i64>> {
        let mut revisions = HashMap::new();
        // Databases limit the number of parameters.
        for boards in boards.chunks(500) {
            let places: Vec<_> = (1..=boards.len()).map(|place| format!("${place}")).collect();
            let sql = format!("SELECT id, revision FROM boards WHERE id IN ({})", places.join(", "));
            for row in self.db.query(&sql, boards.iter().map(ToValue::to_value).collect()).await? {
                revisions.insert(row.get("id")?, row.get("revision")?);
            }
        }
        Ok(revisions)
    }

    // Work items

    /// In the order of the lanes they are in.
    pub async fn items(&self, board: Uuid) -> Result<Vec<WorkItem>> {
        let sql = format!("{ITEMS} WHERE i.board_id = $1 ORDER BY i.position, i.item_number");
        all(self.db.query(&sql, values![board]).await?, WorkItem::read)
    }

    /// The items on all boards that an agent works on and that are not done.
    pub async fn items_of_agent(&self, agent: &str) -> Result<Vec<PlacedItem>> {
        let sql = format!(
            "{ITEMS} WHERE lower(i.agent) = lower($1) AND i.lane <> 'done'
             ORDER BY lower(b.name), b.id, i.position, i.item_number"
        );
        all(self.db.query(&sql, values![agent]).await?, |row| {
            Ok(PlacedItem {
                project_id: row.get("project_id")?,
                board: Named { id: row.get("board_id")?, name: row.get("board_name")? },
                item: WorkItem::read(row)?,
            })
        })
    }

    /// Which items of a project wait for which.
    pub async fn links(&self, project: Uuid) -> Result<Vec<Link>> {
        const SQL: &str =
            "SELECT a.board_id AS a_board_id, ab.name AS a_board, a.item_number AS a_item_number,
                 a.title AS a_title, a.lane AS a_lane, p.board_id AS p_board_id, pb.name AS p_board,
                 p.item_number AS p_item_number, p.title AS p_title, p.lane AS p_lane
             FROM work_item_links l
                 JOIN work_items a ON a.board_id = l.board_id AND a.item_number = l.item_number
                 JOIN boards ab ON ab.id = a.board_id
                 JOIN work_items p ON p.board_id = l.before_board_id AND p.item_number = l.before_number
                 JOIN boards pb ON pb.id = p.board_id
             WHERE ab.project_id = $1 AND pb.project_id = $1
             ORDER BY lower(pb.name), p.item_number, lower(ab.name), a.item_number";
        all(self.db.query(SQL, values![project]).await?, |row| {
            Ok(Link { after: LinkedItem::read(row, "a_")?, before: LinkedItem::read(row, "p_")? })
        })
    }

    /// All work items of a project in short, by board and number.
    pub async fn project_items(&self, project: Uuid) -> Result<Vec<LinkedItem>> {
        const SQL: &str = "SELECT i.board_id, b.name AS board, i.item_number, i.title, i.lane
                           FROM work_items i JOIN boards b ON b.id = i.board_id
                           WHERE b.project_id = $1 ORDER BY lower(b.name), b.id, i.item_number";
        all(self.db.query(SQL, values![project]).await?, |row| LinkedItem::read(row, ""))
    }

    /// The boards that show something of an item: its own and those of the items it is linked to.
    async fn boards_around(&self, item: ItemRef) -> Result<BTreeSet<Uuid>> {
        const SQL: &str = "SELECT before_board_id AS other FROM work_item_links
                           WHERE board_id = $1 AND item_number = $2
                           UNION SELECT board_id AS other FROM work_item_links
                           WHERE before_board_id = $1 AND before_number = $2";
        let rows = self.db.query(SQL, values![item.board_id, item.number]).await?;
        let others: Vec<Uuid> = all(rows, |row| row.get("other"))?;
        Ok(others.into_iter().chain([item.board_id]).collect())
    }

    /// Puts a new item at the end of a lane and returns its number.
    pub async fn create_item(
        &self,
        board: Uuid,
        author: Uuid,
        lane: Lane,
        draft: &ItemDraft,
    ) -> ApiResult<i64> {
        let mut transaction = self.db.begin().await?;
        let mut boards = linked_boards(draft);
        boards.insert(board);
        touch_all(&mut transaction, &boards).await?;
        let number = next_number(&mut transaction, board).await?;
        let position = end_of(&mut transaction, board, lane).await?;
        let ItemDraft { kind, title, description, assignee_id, milestone_id, agent, priority, .. } = draft;
        let (milestone_id, priority) = (milestone_id.flatten(), priority.flatten().map(Priority::word));
        let agent = agent.clone().flatten();
        transaction
            .execute(
                "INSERT INTO work_items
                     (board_id, item_number, kind, title, description, lane, position, assignee_id, author_id,
                      milestone_id, agent, priority)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
                values![
                    board,
                    number,
                    kind,
                    title,
                    description,
                    lane,
                    position,
                    assignee_id,
                    author,
                    milestone_id,
                    agent,
                    priority
                ],
            )
            .await?;
        write_links(&mut transaction, ItemRef { board_id: board, number }, draft).await?;
        self.commit(transaction).await?;
        Ok(number)
    }

    pub async fn update_item(
        &self,
        board: Uuid,
        number: i64,
        version: i64,
        draft: &ItemDraft,
    ) -> ApiResult<()> {
        const SQL: &str = "UPDATE work_items SET kind = $4, title = $5, description = $6, assignee_id = $7,
                               milestone_id = $8, agent = $9, priority = $10, version = version + 1, updated_at = {now}
                           WHERE board_id = $1 AND item_number = $2 AND version = $3";
        let ItemDraft { kind, title, description, assignee_id, milestone_id, agent, priority, .. } = draft;
        let (milestone_id, priority) = (milestone_id.flatten(), priority.flatten().map(Priority::word));
        let agent = agent.clone().flatten();
        let values = values![
            board,
            number,
            version,
            kind,
            title,
            description,
            assignee_id,
            milestone_id,
            agent,
            priority
        ];
        let own = ItemRef { board_id: board, number };
        let mut boards = self.boards_around(own).await?;
        boards.append(&mut linked_boards(draft));
        let mut transaction = self.db.begin().await?;
        touch_all(&mut transaction, &boards).await?;
        current(transaction.execute(SQL, values).await?)?;
        write_links(&mut transaction, own, draft).await?;
        self.commit(transaction).await?;
        Ok(())
    }

    /// Moves an item in front of `before`. When that has left the lane meanwhile, or without it, the item
    /// goes to the end.
    pub async fn move_item(
        &self,
        board: Uuid,
        number: i64,
        lane: Lane,
        before: Option<i64>,
    ) -> ApiResult<()> {
        if before == Some(number) {
            return Ok(());
        }
        // Those of its successors show whether they still wait.
        let boards = self.boards_around(ItemRef { board_id: board, number }).await?;
        let mut transaction = self.db.begin().await?;
        // It also locks the board: places are given one after the other.
        touch_all(&mut transaction, &boards).await?;
        let place: Option<i64> = match before {
            Some(before) => {
                const SQL: &str =
                    "SELECT position FROM work_items WHERE board_id = $1 AND item_number = $2 AND lane = $3";
                let row = transaction.query_one(SQL, values![board, before, lane]).await?;
                row.map(|row| row.get("position")).transpose()?
            }
            None => None,
        };
        let position = match place {
            Some(place) => {
                const SQL: &str = "UPDATE work_items SET position = position + 1
                                   WHERE board_id = $1 AND lane = $2 AND position >= $3";
                transaction.execute(SQL, values![board, lane, place]).await?;
                place
            }
            None => end_of(&mut transaction, board, lane).await?,
        };
        // The lane last: MariaDB sees the new value in what follows it.
        const SQL: &str =
            "UPDATE work_items SET position = $4, updated_at = CASE WHEN lane = $3 THEN updated_at ELSE {now} END,
                 lane = $3
             WHERE board_id = $1 AND item_number = $2";
        found(transaction.execute(SQL, values![board, number, lane, position]).await?)?;
        self.commit(transaction).await?;
        Ok(())
    }

    pub async fn delete_item(&self, board: Uuid, number: i64) -> ApiResult<()> {
        let boards = self.boards_around(ItemRef { board_id: board, number }).await?;
        let mut transaction = self.db.begin().await?;
        touch_all(&mut transaction, &boards).await?;
        found(transaction.execute(DELETE_ITEM, values![board, number]).await?)?;
        transaction.execute(DELETE_SUCCESSORS, values![board, number]).await?;
        self.commit(transaction).await?;
        Ok(())
    }

    /// Puts an item with its comments and attachments at the end of its lane on another board and returns its number
    /// there.
    pub async fn transfer_item(&self, item: ItemRef, to: Uuid, kept: Kept) -> ApiResult<i64> {
        let ItemRef { board_id: from, number } = item;
        let mut boards = self.boards_around(item).await?;
        boards.insert(to);
        let mut transaction = self.db.begin().await?;
        touch_all(&mut transaction, &boards).await?;
        const LANE: &str = "SELECT lane FROM work_items WHERE board_id = $1 AND item_number = $2";
        let row = transaction.query_one(LANE, values![from, number]).await?.ok_or(ApiError::NotFound)?;
        let position = end_of(&mut transaction, to, Lane::read(&row, "lane")?).await?;
        let new = next_number(&mut transaction, to).await?;
        // Comments and attachments refer to the item, so the new one has to be there before the old one goes.
        const COPY: &str = "INSERT INTO work_items
                 (board_id, item_number, kind, title, description, lane, position, assignee_id, author_id,
                  milestone_id, agent, priority, version, created_at, updated_at)
             SELECT $3, $4, kind, title, description, lane, $5, assignee_id, author_id,
                  milestone_id, agent, priority, version, created_at, {now}
             FROM work_items WHERE board_id = $1 AND item_number = $2";
        found(transaction.execute(COPY, values![from, number, to, new, position]).await?)?;
        for (keeps, statement) in [
            (
                kept.assignee,
                "UPDATE work_items SET assignee_id = NULL WHERE board_id = $1 AND item_number = $2",
            ),
            (
                kept.milestone,
                "UPDATE work_items SET milestone_id = NULL WHERE board_id = $1 AND item_number = $2",
            ),
        ] {
            if !keeps {
                transaction.execute(statement, values![to, new]).await?;
            }
        }
        for statement in [
            "UPDATE work_item_comments SET board_id = $3, item_number = $4 WHERE board_id = $1 AND item_number = $2",
            "UPDATE work_item_attachments SET board_id = $3, item_number = $4
             WHERE board_id = $1 AND item_number = $2",
        ] {
            transaction.execute(statement, values![from, number, to, new]).await?;
        }
        if kept.links {
            for statement in [
                "UPDATE work_item_links SET board_id = $3, item_number = $4 WHERE board_id = $1 AND item_number = $2",
                "UPDATE work_item_links SET before_board_id = $3, before_number = $4
                 WHERE before_board_id = $1 AND before_number = $2",
            ] {
                transaction.execute(statement, values![from, number, to, new]).await?;
            }
        } else {
            transaction.execute(DELETE_SUCCESSORS, values![from, number]).await?;
        }
        found(transaction.execute(DELETE_ITEM, values![from, number]).await?)?;
        self.commit(transaction).await?;
        Ok(new)
    }

    pub async fn comments(&self, board: Uuid, number: i64) -> Result<Vec<Comment>> {
        const SQL: &str = "SELECT c.id, c.author_id, u.name AS author, c.text, c.created_at
                           FROM work_item_comments c LEFT JOIN users u ON u.id = c.author_id
                           WHERE c.board_id = $1 AND c.item_number = $2 ORDER BY c.created_at, c.id";
        all(self.db.query(SQL, values![board, number]).await?, Comment::read)
    }

    pub async fn create_comment(&self, board: Uuid, number: i64, author: Uuid, text: &str) -> ApiResult<()> {
        const SQL: &str =
            "INSERT INTO work_item_comments (id, board_id, item_number, author_id, text)
             SELECT $1, board_id, item_number, $4, $5 FROM work_items WHERE board_id = $2 AND item_number = $3";
        let mut transaction = self.db.begin().await?;
        touch(&mut transaction, board).await?;
        found(transaction.execute(SQL, values![Uuid::new_v4(), board, number, author, text]).await?)?;
        self.commit(transaction).await?;
        Ok(())
    }
}

/// Its comments, attachments and links to predecessors go with it.
const DELETE_ITEM: &str = "DELETE FROM work_items WHERE board_id = $1 AND item_number = $2";
const DELETE_SUCCESSORS: &str =
    "DELETE FROM work_item_links WHERE before_board_id = $1 AND before_number = $2";

/// The boards of the items that a draft names.
fn linked_boards(draft: &ItemDraft) -> BTreeSet<Uuid> {
    [&draft.predecessors, &draft.successors]
        .into_iter()
        .flatten()
        .flatten()
        .map(|item| item.board_id)
        .collect()
}

/// Replaces the links that a draft gives.
async fn write_links(transaction: &mut Transaction, own: ItemRef, draft: &ItemDraft) -> db::Result<()> {
    // An item that was deleted meanwhile is left out.
    const INSERT: &str = "INSERT INTO work_item_links (board_id, item_number, before_board_id, before_number)
                          SELECT a.board_id, a.item_number, p.board_id, p.item_number
                          FROM work_items a CROSS JOIN work_items p
                          WHERE a.board_id = $1 AND a.item_number = $2 AND p.board_id = $3 AND p.item_number = $4";
    if let Some(predecessors) = &draft.predecessors {
        const CLEAR: &str = "DELETE FROM work_item_links WHERE board_id = $1 AND item_number = $2";
        transaction.execute(CLEAR, values![own.board_id, own.number]).await?;
        for before in predecessors {
            let values = values![own.board_id, own.number, before.board_id, before.number];
            transaction.execute(INSERT, values).await?;
        }
    }
    if let Some(successors) = &draft.successors {
        transaction.execute(DELETE_SUCCESSORS, values![own.board_id, own.number]).await?;
        for after in successors {
            let values = values![after.board_id, after.number, own.board_id, own.number];
            transaction.execute(INSERT, values).await?;
        }
    }
    Ok(())
}

/// The number of a new item on a board that [`touch_all`] has locked, so that no two get the same.
async fn next_number(transaction: &mut Transaction, board: Uuid) -> ApiResult<i64> {
    const COUNT: &str = "UPDATE boards SET last_item = last_item + 1 WHERE id = $1";
    found(transaction.execute(COUNT, values![board]).await?)?;
    let row = transaction.query_one("SELECT last_item FROM boards WHERE id = $1", values![board]).await?;
    Ok(row.ok_or(ApiError::NotFound)?.get("last_item")?)
}

/// As [`touch`] for several boards, always in the same order, so that no two requests wait for each other.
async fn touch_all(transaction: &mut Transaction, boards: &BTreeSet<Uuid>) -> db::Result<()> {
    for board in boards {
        touch(transaction, *board).await?;
    }
    Ok(())
}

/// Counts a change of a board. Always first in a transaction: whoever waits for the board then holds nothing that
/// others need.
pub(super) async fn touch(transaction: &mut Transaction, board: Uuid) -> db::Result<()> {
    const SQL: &str = "UPDATE boards SET revision = revision + 1 WHERE id = $1";
    transaction.execute(SQL, values![board]).await.map(drop)
}

/// What a deleted user wrote stays, without the name.
pub(super) async fn forget_user(transaction: &mut Transaction, user: Uuid) -> db::Result<()> {
    for statement in [
        "UPDATE work_items SET assignee_id = NULL WHERE assignee_id = $1",
        "UPDATE work_items SET author_id = NULL WHERE author_id = $1",
        "UPDATE work_item_comments SET author_id = NULL WHERE author_id = $1",
        "UPDATE work_item_attachments SET author_id = NULL WHERE author_id = $1",
        "UPDATE unit_documents SET author_id = NULL WHERE author_id = $1",
        "UPDATE unit_documents SET approver_id = NULL WHERE approver_id = $1",
        "UPDATE unit_decisions SET user_id = NULL WHERE user_id = $1",
    ] {
        transaction.execute(statement, values![user]).await?;
    }
    Ok(())
}

async fn add_team(transaction: &mut Transaction, project: Uuid, team: Uuid) -> db::Result<()> {
    // A team that was deleted meanwhile is left out.
    const SQL: &str =
        "INSERT INTO project_teams (project_id, team_id) SELECT $1, id FROM teams WHERE id = $2";
    transaction.execute(SQL, values![project, team]).await?;
    Ok(())
}

async fn end_of(transaction: &mut Transaction, board: Uuid, lane: Lane) -> db::Result<i64> {
    const SQL: &str = "SELECT max(position) AS place FROM work_items WHERE board_id = $1 AND lane = $2";
    let row = transaction.query_one(SQL, values![board, lane]).await?;
    let last: Option<i64> = row.map(|row| row.get("place")).transpose()?.flatten();
    Ok(last.map_or(0, |last| last + 1))
}

/// For changes that name the version they started from.
pub(super) fn current(rows: u64) -> ApiResult<()> {
    if rows == 0 { Err(ApiError::Outdated) } else { Ok(()) }
}
