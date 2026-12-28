//! What PM² governs: the organisation, portfolios, programmes and projects, with roles, documents and decisions.

use super::{Store, all, found, name_taken, projects::current};
use crate::{
    db::{self, Row, Transaction},
    error::{ApiError, ApiResult},
    pm2::{DocumentState, Phase, Progress, Status, UnitKind, UnitRole},
    values,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The unit that every portfolio belongs to.
pub const ORGANISATION: Uuid = Uuid::nil();

#[derive(Debug, Clone, Serialize)]
pub struct Unit {
    pub id: Uuid,
    pub kind: UnitKind,
    pub name: String,
    pub description: String,
    pub version: i64,
    /// None for the organisation, portfolios, and what is in no portfolio.
    pub parent_id: Option<Uuid>,
    pub status: Status,
    pub status_before: Option<Status>,
    pub phase: Phase,
    pub priority: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoleHolder {
    #[serde(skip)]
    pub unit_id: Uuid,
    pub role: UnitRole,
    /// The id of the user.
    pub id: Uuid,
    pub name: String,
    /// Whether the account can be used.
    pub active: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnitDocument {
    pub artefact: String,
    pub state: DocumentState,
    pub version: i64,
    /// None when the account was deleted.
    pub author: Option<String>,
    pub updated_at: DateTime<Utc>,
    /// None as long as nothing was approved.
    pub approved_version: Option<i64>,
    pub approver: Option<String>,
    pub approved_at: Option<DateTime<Utc>>,
}

/// The text of a document and the one that was approved last.
#[derive(Debug, Clone, Default, Serialize)]
pub struct DocumentText {
    pub content: String,
    pub approved_content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Decision {
    pub id: Uuid,
    pub user: Option<String>,
    pub decision: String,
    pub artefact: Option<String>,
    pub status: Status,
    pub phase: Phase,
    pub note: String,
    pub created_at: DateTime<Utc>,
}

/// What a user is about to decide.
pub struct NewDecision<'a> {
    pub user: Uuid,
    pub decision: &'a str,
    pub note: &'a str,
}

impl Unit {
    /// None for the unit of a project that is gone.
    fn read(row: &Row) -> db::Result<Option<Self>> {
        let kind = UnitKind::read(row, "kind")?;
        let Some(version) = row.get("version")? else { return Ok(None) };
        Ok(Some(Self {
            id: row.get("id")?,
            kind,
            name: row.get("name")?,
            description: row.get("description")?,
            version,
            parent_id: row.get("parent_id")?,
            status: Status::read(row, "status")?,
            status_before: match row.get::<Option<String>>("status_before")? {
                Some(_) => Some(Status::read(row, "status_before")?),
                None => None,
            },
            phase: Phase::read(row, "phase")?,
            priority: row.get("priority")?,
        }))
    }

    pub fn progress(&self) -> Progress {
        Progress { status: self.status, before: self.status_before, phase: self.phase }
    }
}

impl RoleHolder {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            unit_id: row.get("unit_id")?,
            role: UnitRole::read(row, "role")?,
            id: row.get("id")?,
            name: row.get("name")?,
            active: row.get::<String>("state")? == "active",
        })
    }
}

impl UnitDocument {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            artefact: row.get("artefact")?,
            state: DocumentState::read(row, "state")?,
            version: row.get("version")?,
            author: row.get("author")?,
            updated_at: row.get("updated_at")?,
            approved_version: row.get("approved_version")?,
            approver: row.get("approver")?,
            approved_at: row.get("approved_at")?,
        })
    }
}

impl Decision {
    fn read(row: &Row) -> db::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            user: row.get("user_name")?,
            decision: row.get("decision")?,
            artefact: row.get("artefact")?,
            status: Status::read(row, "status")?,
            phase: Phase::read(row, "phase")?,
            note: row.get("note")?,
            created_at: row.get("created_at")?,
        })
    }
}

/// Where name and description of a unit are. Those of projects are changed with the project.
fn table(kind: UnitKind) -> ApiResult<&'static str> {
    match kind {
        UnitKind::Portfolio => Ok("portfolios"),
        UnitKind::Programme => Ok("programmes"),
        _ => Err(ApiError::BadRequest("This is neither a portfolio nor a programme.")),
    }
}

impl Store {
    /// All units but the organisation, by name, the projects last.
    pub async fn units(&self) -> Result<Vec<Unit>> {
        let mut units = Vec::new();
        for named in ["portfolios", "programmes", "projects"] {
            let sql = format!(
                "SELECT u.id, u.kind, u.parent_id, u.status, u.status_before, u.phase, u.priority,
                     n.name, n.description, n.version
                 FROM units u JOIN {named} n ON n.id = u.id"
            );
            units.extend(all(self.db.query(&sql, vec![]).await?, Unit::read)?.into_iter().flatten());
        }
        // Those from before there were units.
        const NEW: &str = "SELECT id, name, description, version FROM projects
                           WHERE id NOT IN (SELECT id FROM units)";
        units.extend(all(self.db.query(NEW, vec![]).await?, |row| {
            Ok(Unit {
                id: row.get("id")?,
                kind: UnitKind::Project,
                name: row.get("name")?,
                description: row.get("description")?,
                version: row.get("version")?,
                parent_id: None,
                status: Status::Running,
                status_before: None,
                phase: Phase::Initiating,
                priority: None,
            })
        })?);
        units.sort_by_cached_key(|unit| (unit.kind == UnitKind::Project, unit.name.to_lowercase(), unit.id));
        Ok(units)
    }

    /// The roles of a user by unit.
    pub async fn unit_roles(&self, user: Uuid) -> Result<HashMap<Uuid, HashSet<UnitRole>>> {
        const SQL: &str = "SELECT unit_id, role FROM unit_roles WHERE user_id = $1";
        let mut roles: HashMap<Uuid, HashSet<UnitRole>> = HashMap::new();
        for row in self.db.query(SQL, values![user]).await? {
            roles.entry(row.get("unit_id")?).or_default().insert(UnitRole::read(&row, "role")?);
        }
        Ok(roles)
    }

    /// Who has which role, in all units.
    pub async fn role_holders(&self) -> Result<Vec<RoleHolder>> {
        const SQL: &str = "SELECT r.unit_id, r.role, u.id, u.name, u.state
                           FROM unit_roles r JOIN users u ON u.id = r.user_id ORDER BY lower(u.name), u.id";
        all(self.db.query(SQL, vec![]).await?, RoleHolder::read)
    }

    /// Creates a portfolio or programme.
    pub async fn create_unit(
        &self,
        kind: UnitKind,
        name: &str,
        description: &str,
        parent: Option<Uuid>,
        status: Status,
    ) -> ApiResult<Uuid> {
        let id = Uuid::new_v4();
        let sql = format!("INSERT INTO {} (id, name, description) VALUES ($1, $2, $3)", table(kind)?);
        let mut transaction = self.db.begin().await?;
        insert(&mut transaction, id, kind, parent, status).await?;
        transaction.execute(&sql, values![id, name, description]).await.map_err(name_taken)?;
        self.commit(transaction).await?;
        Ok(id)
    }

    /// Changes a portfolio or programme. `place` is where it goes and its status there.
    pub async fn update_unit(
        &self,
        unit: &Unit,
        version: i64,
        name: &str,
        description: &str,
        place: Option<(Option<Uuid>, Status)>,
    ) -> ApiResult<()> {
        let sql = format!(
            "UPDATE {} SET name = $3, description = $4, version = version + 1 WHERE id = $1 AND version = $2",
            table(unit.kind)?
        );
        let mut transaction = self.db.begin().await?;
        let changed = transaction.execute(&sql, values![unit.id, version, name, description]).await;
        current(changed.map_err(name_taken)?)?;
        if let Some((parent, status)) = place {
            put_in_place(&mut transaction, unit.id, parent, status).await?;
        }
        self.commit(transaction).await?;
        Ok(())
    }

    /// Deletes a portfolio or programme. What was in it stays and belongs to nothing.
    pub async fn delete_unit(&self, id: Uuid, kind: UnitKind) -> ApiResult<()> {
        // Refuses what is no portfolio or programme.
        table(kind)?;
        let mut transaction = self.db.begin().await?;
        transaction.execute("UPDATE units SET parent_id = NULL WHERE parent_id = $1", values![id]).await?;
        found(transaction.execute("DELETE FROM units WHERE id = $1", values![id]).await?)?;
        self.commit(transaction).await?;
        Ok(())
    }

    /// Gives an active user a role, which somebody else loses if only one can have it.
    pub async fn set_role(&self, unit: Uuid, role: UnitRole, user: Uuid) -> ApiResult<()> {
        const INSERT: &str = "INSERT INTO unit_roles (unit_id, role, user_id)
                              SELECT $1, $2, id FROM users WHERE id = $3 AND state = 'active'";
        let mut transaction = self.db.begin().await?;
        lock(&mut transaction, unit).await?;
        if role.is_single() {
            const SQL: &str = "DELETE FROM unit_roles WHERE unit_id = $1 AND role = $2";
            transaction.execute(SQL, values![unit, role]).await?;
        } else {
            const SQL: &str = "DELETE FROM unit_roles WHERE unit_id = $1 AND role = $2 AND user_id = $3";
            transaction.execute(SQL, values![unit, role, user]).await?;
        }
        found(transaction.execute(INSERT, values![unit, role, user]).await?)?;
        self.commit(transaction).await?;
        Ok(())
    }

    pub async fn remove_role(&self, unit: Uuid, role: UnitRole, user: Uuid) -> ApiResult<()> {
        const SQL: &str = "DELETE FROM unit_roles WHERE unit_id = $1 AND role = $2 AND user_id = $3";
        found(self.db.execute(SQL, values![unit, role, user]).await?)?;
        self.tell().await;
        Ok(())
    }

    /// Takes a unit from where the user has seen it to `to`. Fails when it is somewhere else by now.
    pub async fn take_step(
        &self,
        unit: &Unit,
        to: Progress,
        priority: Option<i64>,
        decision: &NewDecision<'_>,
    ) -> ApiResult<()> {
        const SQL: &str = "UPDATE units SET status = $4, status_before = $5, phase = $6, priority = $7
                           WHERE id = $1 AND status = $2 AND phase = $3";
        let mut transaction = self.db.begin().await?;
        lock(&mut transaction, unit.id).await?;
        let before = to.before.map(|status| status.word());
        let priority = priority.or(unit.priority);
        let values = values![unit.id, unit.status, unit.phase, to.status, before, to.phase, priority];
        current(transaction.execute(SQL, values).await?)?;
        note(&mut transaction, unit.id, to, None, decision).await?;
        self.commit(transaction).await?;
        Ok(())
    }

    /// The newest first.
    pub async fn decisions(&self, unit: Uuid) -> Result<Vec<Decision>> {
        const SQL: &str =
            "SELECT d.id, u.name AS user_name, d.decision, d.artefact, d.status, d.phase, d.note, d.created_at
             FROM unit_decisions d LEFT JOIN users u ON u.id = d.user_id
             WHERE d.unit_id = $1 ORDER BY d.created_at DESC, d.id";
        all(self.db.query(SQL, values![unit]).await?, Decision::read)
    }

    /// Without their texts.
    pub async fn unit_documents(&self, unit: Uuid) -> Result<Vec<UnitDocument>> {
        const SQL: &str =
            "SELECT d.artefact, d.state, d.version, w.name AS author, d.updated_at, d.approved_version,
                 a.name AS approver, d.approved_at
             FROM unit_documents d LEFT JOIN users w ON w.id = d.author_id
             LEFT JOIN users a ON a.id = d.approver_id
             WHERE d.unit_id = $1";
        all(self.db.query(SQL, values![unit]).await?, UnitDocument::read)
    }

    pub async fn document_text(&self, unit: Uuid, artefact: &str) -> Result<DocumentText> {
        const SQL: &str =
            "SELECT content, approved_content FROM unit_documents WHERE unit_id = $1 AND artefact = $2";
        Ok(match self.db.query_one(SQL, values![unit, artefact]).await? {
            Some(row) => {
                DocumentText { content: row.get("content")?, approved_content: row.get("approved_content")? }
            }
            None => DocumentText::default(),
        })
    }

    /// Saves a text over `version`, 0 for the first one. It is a draft again, whatever it was before.
    pub async fn write_document(
        &self,
        unit: Uuid,
        artefact: &str,
        version: i64,
        content: &str,
        author: Uuid,
    ) -> ApiResult<()> {
        const INSERT: &str =
            "INSERT INTO unit_documents (unit_id, artefact, state, content, version, author_id)
                              VALUES ($1, $2, 'draft', $3, 1, $4)";
        const UPDATE: &str = "UPDATE unit_documents SET state = 'draft', content = $4, author_id = $5,
                                  version = version + 1, updated_at = {now}
                              WHERE unit_id = $1 AND artefact = $2 AND version = $3";
        let mut transaction = self.db.begin().await?;
        lock(&mut transaction, unit).await?;
        if version == 0 {
            let written = transaction.execute(INSERT, values![unit, artefact, content, author]).await;
            written.map_err(
                |error| {
                    if error.is_unique_violation() { ApiError::Outdated } else { error.into() }
                },
            )?;
        } else {
            let values = values![unit, artefact, version, content, author];
            current(transaction.execute(UPDATE, values).await?)?;
        }
        self.commit(transaction).await?;
        Ok(())
    }

    /// Changes the state of the document at `version`, which was `from`; None when there is no document yet.
    pub async fn decide_document(
        &self,
        unit: &Unit,
        artefact: &str,
        version: i64,
        from: Option<DocumentState>,
        to: DocumentState,
        decision: &NewDecision<'_>,
    ) -> ApiResult<()> {
        const INSERT: &str = "INSERT INTO unit_documents (unit_id, artefact, state, version, author_id)
                              VALUES ($1, $2, $3, 1, $4)";
        const UPDATE: &str = "UPDATE unit_documents SET state = $5
                              WHERE unit_id = $1 AND artefact = $2 AND version = $3 AND state = $4";
        const APPROVE: &str =
            "UPDATE unit_documents SET approved_content = content, approved_version = version,
                                   approver_id = $3, approved_at = {now}
                               WHERE unit_id = $1 AND artefact = $2";
        let mut transaction = self.db.begin().await?;
        lock(&mut transaction, unit.id).await?;
        match from {
            Some(from) => {
                let values = values![unit.id, artefact, version, from, to];
                current(transaction.execute(UPDATE, values).await?)?;
            }
            None => {
                let written =
                    transaction.execute(INSERT, values![unit.id, artefact, to, decision.user]).await;
                written.map_err(|error| {
                    if error.is_unique_violation() { ApiError::Outdated } else { error.into() }
                })?;
            }
        }
        if to == DocumentState::Approved {
            transaction.execute(APPROVE, values![unit.id, artefact, decision.user]).await?;
        }
        note(&mut transaction, unit.id, unit.progress(), Some(artefact), decision).await?;
        self.commit(transaction).await?;
        Ok(())
    }
}

/// Changes nothing, but lets others who change the unit wait. The organisation and projects from before there were
/// units get theirs.
async fn lock(transaction: &mut Transaction, unit: Uuid) -> ApiResult<()> {
    const LOCK: &str = "UPDATE units SET kind = kind WHERE id = $1";
    const PROJECT: &str = "INSERT INTO units (id, kind) SELECT id, 'project' FROM projects WHERE id = $1";
    const TOP: &str = "INSERT INTO units (id, kind) VALUES ($1, 'organisation')";
    if transaction.execute(LOCK, values![unit]).await? == 0 {
        let sql = if unit == ORGANISATION { TOP } else { PROJECT };
        // Another request may create it at the same moment.
        let created = transaction.execute(sql, values![unit]).await;
        found(
            created.map_err(
                |error| {
                    if error.is_unique_violation() { ApiError::Outdated } else { error.into() }
                },
            )?,
        )?;
    }
    Ok(())
}

pub(super) async fn insert(
    transaction: &mut Transaction,
    id: Uuid,
    kind: UnitKind,
    parent: Option<Uuid>,
    status: Status,
) -> db::Result<()> {
    const SQL: &str = "INSERT INTO units (id, kind, parent_id, status) VALUES ($1, $2, $3, $4)";
    transaction.execute(SQL, values![id, kind, parent, status]).await?;
    Ok(())
}

pub(super) async fn put_in_place(
    transaction: &mut Transaction,
    id: Uuid,
    parent: Option<Uuid>,
    status: Status,
) -> ApiResult<()> {
    lock(transaction, id).await?;
    // A priority is one among the units of the same parent. A suspended unit that stays so knows where it was.
    const SQL: &str = "UPDATE units SET parent_id = $2, priority = NULL,
                           status_before = CASE WHEN status = $3 THEN status_before ELSE NULL END, status = $3
                       WHERE id = $1";
    transaction.execute(SQL, values![id, parent, status]).await?;
    Ok(())
}

async fn note(
    transaction: &mut Transaction,
    unit: Uuid,
    at: Progress,
    artefact: Option<&str>,
    decision: &NewDecision<'_>,
) -> db::Result<()> {
    const SQL: &str =
        "INSERT INTO unit_decisions (id, unit_id, user_id, decision, artefact, status, phase, note)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)";
    let NewDecision { user, decision, note } = decision;
    let values = values![Uuid::new_v4(), unit, user, decision, artefact, at.status, at.phase, note];
    transaction.execute(SQL, values).await?;
    Ok(())
}
