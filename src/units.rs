//! PM² for portfolios, programmes and projects: who has which role, steps through statuses and phases, documents.
//! The rules are in [`crate::pm2`]; here they meet the users and the database.
//!
//! The roles count in the unit they are given in and in everything below it. Who may not see a unit does not learn
//! that it exists; only its name appears in what belongs to it.

use crate::{
    App,
    auth::{Active, Caller},
    error::{ApiError, ApiResult, Issue},
    pm2::{Artefact, DocumentState, Phase, Position, Status, Step, UnitKind, UnitRole, artefacts},
    profiles::check_names,
    projects::{Rights, allowed, check_text, created, invalid},
    store::{Decision, DocumentText, Lane, NewDecision, ORGANISATION, RoleHolder, Unit, UnitDocument},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

const MAX_DOCUMENT: usize = 200_000;
const MAX_PRIORITY: i64 = 999;

pub fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/units", get(units).post(create_unit))
        .route("/api/v1/units/{id}", get(unit).put(update_unit).delete(delete_unit))
        .route("/api/v1/units/{id}/roles/{role}/{user}", put(set_role).delete(remove_role))
        .route("/api/v1/units/{id}/steps", post(take_step))
        .route("/api/v1/units/{id}/decisions", get(decisions))
        .route("/api/v1/units/{id}/documents/{artefact}", get(document).put(write_document))
        .route("/api/v1/units/{id}/documents/{artefact}/decision", post(decide_document))
}

/// The unit that another one belongs to.
#[derive(Clone, Serialize)]
pub struct Parent {
    id: Uuid,
    kind: UnitKind,
    name: String,
    /// Whether the caller may open it.
    open: bool,
}

pub fn parent_of(rights: &Rights, unit: &Unit) -> Option<Parent> {
    let parent = rights.unit(unit.parent_id?)?;
    let open = rights.sees_unit(parent);
    Some(Parent { id: parent.id, kind: parent.kind, name: parent.name.clone(), open })
}

#[derive(Serialize)]
struct UnitSummary {
    #[serde(flatten)]
    unit: Unit,
    parent: Option<Parent>,
    /// Work items on the boards of a project.
    open: i64,
    done: i64,
}

#[derive(Serialize)]
struct Overview {
    organisation: Governance,
    create_portfolio: bool,
    /// The portfolios in which the caller may create a programme.
    create_programme_in: Vec<Uuid>,
    /// Also a programme that is in no portfolio.
    create_programme: bool,
    /// The portfolios and programmes in which the caller may create a project without leading a team.
    create_project_in: Vec<Uuid>,
    units: Vec<UnitSummary>,
}

/// Who has which role, and what of that the caller may change.
#[derive(Serialize)]
struct Governance {
    roles: Vec<RoleHolder>,
    /// The roles that the caller gives and takes.
    assign: Vec<UnitRole>,
}

async fn governance(app: &App, rights: &Rights, unit: Option<&Unit>) -> ApiResult<Governance> {
    let id = unit.map_or(ORGANISATION, |unit| unit.id);
    let kind = unit.map_or(UnitKind::Organisation, |unit| unit.kind);
    let mut roles = app.store.role_holders().await?;
    roles.retain(|holder| holder.unit_id == id);
    let assign = kind.roles().iter().copied().filter(|role| rights.assigns(unit, *role)).collect();
    Ok(Governance { roles, assign })
}

async fn units(State(app): State<App>, Active(caller): Active) -> ApiResult<Json<Overview>> {
    let rights = Rights::of(&app, &caller).await?;
    let mut counts: HashMap<Uuid, (i64, i64)> = HashMap::new();
    let projects: HashMap<Uuid, Uuid> =
        app.store.boards().await?.into_iter().map(|board| (board.id, board.project_id)).collect();
    for count in app.store.lane_counts().await? {
        let Some(project) = projects.get(&count.board_id) else { continue };
        let (open, done) = counts.entry(*project).or_default();
        *(if count.lane == Lane::Done { done } else { open }) += count.items;
    }
    let seen: Vec<&Unit> = rights.units().filter(|unit| rights.sees_unit(unit)).collect();
    let create_in = |kind: UnitKind| {
        let parents = seen.iter().filter(|unit| kind.fits_into(unit.kind) && !unit.status.is_over());
        parents.filter(|unit| rights.may_create(kind, Some(unit))).map(|unit| unit.id).collect()
    };
    Ok(Json(Overview {
        organisation: governance(&app, &rights, None).await?,
        create_portfolio: rights.may_create(UnitKind::Portfolio, None),
        create_programme: rights.may_create(UnitKind::Programme, None),
        create_programme_in: create_in(UnitKind::Programme),
        create_project_in: create_in(UnitKind::Project),
        units: seen
            .into_iter()
            .map(|unit| {
                let (open, done) = counts.get(&unit.id).copied().unwrap_or_default();
                UnitSummary { parent: parent_of(&rights, unit), open, done, unit: unit.clone() }
            })
            .collect(),
    }))
}

/// A step that is possible now, and the documents it still waits for.
#[derive(Serialize)]
struct NextStep {
    step: Step,
    missing: Vec<&'static str>,
}

#[derive(Serialize)]
struct DocumentView {
    #[serde(flatten)]
    artefact: &'static Artefact,
    /// Whether a phase or the approval needs it.
    required: bool,
    /// None when nobody has started it.
    document: Option<UnitDocument>,
}

#[derive(Serialize)]
struct UnitView {
    #[serde(flatten)]
    unit: Unit,
    parent: Option<Parent>,
    #[serde(flatten)]
    governance: Governance,
    /// Whether the caller may change name, description and place.
    manage: bool,
    can_delete: bool,
    steps: Vec<NextStep>,
    documents: Vec<DocumentView>,
}

/// A unit that the caller may see.
async fn open_unit(app: &App, caller: &Caller, id: Uuid) -> ApiResult<(Rights, Unit)> {
    let rights = Rights::of(app, caller).await?;
    let unit = rights.unit(id).filter(|unit| rights.sees_unit(unit)).cloned().ok_or(ApiError::NotFound)?;
    Ok((rights, unit))
}

async fn unit(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<UnitView>> {
    let (rights, unit) = open_unit(&app, &caller, id).await?;
    let documents = app.store.unit_documents(id).await?;
    let steps = Step::ALL.into_iter().filter(|step| may_step(&rights, &unit, *step));
    let steps = steps.map(|step| NextStep { step, missing: missing(&unit, step, &documents) }).collect();
    let mut documents: HashMap<_, _> =
        documents.into_iter().map(|document| (document.artefact.clone(), document)).collect();
    Ok(Json(UnitView {
        parent: parent_of(&rights, &unit),
        governance: governance(&app, &rights, Some(&unit)).await?,
        manage: rights.manages_unit(&unit),
        can_delete: rights.may_delete(&unit),
        steps,
        documents: artefacts(unit.kind)
            .map(|artefact| DocumentView {
                artefact,
                required: is_required(unit.kind, artefact.id),
                document: documents.remove(artefact.id),
            })
            .collect(),
        unit,
    }))
}

fn may_step(rights: &Rights, unit: &Unit, step: Step) -> bool {
    unit.kind != UnitKind::Portfolio
        && step.from(unit.progress()).is_some()
        && rights.position(Some(unit), |position| position.may(step))
}

fn missing(unit: &Unit, step: Step, documents: &[UnitDocument]) -> Vec<&'static str> {
    let settled = |id: &str| {
        documents.iter().any(|document| {
            document.artefact == id
                && matches!(document.state, DocumentState::Approved | DocumentState::Waived)
        })
    };
    step.requires(unit.kind, unit.phase).iter().copied().filter(|id| !settled(id)).collect()
}

fn is_required(kind: UnitKind, artefact: &str) -> bool {
    let phases = [Phase::Initiating, Phase::Planning, Phase::Executing, Phase::Closing];
    let mut needs = Step::ALL.iter().flat_map(|step| phases.map(|phase| step.requires(kind, phase)));
    needs.any(|required| required.contains(&artefact))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewUnit {
    kind: UnitKind,
    name: String,
    #[serde(default)]
    description: String,
    parent_id: Option<Uuid>,
}

async fn create_unit(
    State(app): State<App>,
    Active(caller): Active,
    Json(new): Json<NewUnit>,
) -> ApiResult<(StatusCode, Json<impl Serialize>)> {
    if !matches!(new.kind, UnitKind::Portfolio | UnitKind::Programme) {
        return Err(ApiError::BadRequest("Only portfolios and programmes are created here."));
    }
    let rights = Rights::of(&app, &caller).await?;
    let parent = check_parent(&rights, new.kind, new.parent_id)?;
    allowed(rights.may_create(new.kind, parent))?;
    let (name, description) = (new.name.trim(), new.description.trim());
    invalid(check_names(name, description))?;
    let status = first_status(parent);
    Ok(created(app.store.create_unit(new.kind, name, description, new.parent_id, status).await?))
}

/// What is created in a portfolio or programme is a candidate there. Elsewhere nobody approves it.
pub fn first_status(parent: Option<&Unit>) -> Status {
    if parent.is_some() { Status::Identified } else { Status::Running }
}

/// The unit that one of the kind `kind` shall go into.
pub fn check_parent(rights: &Rights, kind: UnitKind, parent: Option<Uuid>) -> ApiResult<Option<&Unit>> {
    let Some(id) = parent else { return Ok(None) };
    let unit = rights.unit(id).filter(|unit| kind.fits_into(unit.kind) && !unit.status.is_over());
    unit.map(Some).ok_or_else(|| {
        let message = "It cannot belong to this portfolio or programme.".into();
        ApiError::Invalid(vec![Issue { path: "parent_id".into(), message }])
    })
}

/// Checks a move to `parent` and returns it with the status there; None when nothing changes.
pub fn check_move(
    rights: &Rights,
    unit: &Unit,
    parent: Option<Uuid>,
) -> ApiResult<Option<(Option<Uuid>, Status)>> {
    if unit.parent_id == parent {
        return Ok(None);
    }
    let to = check_parent(rights, unit.kind, parent)?;
    // Nobody takes their project away from those who decide about it.
    allowed(unit.parent_id.is_none() || rights.position(Some(unit), |position| position.steers()))?;
    // It is a candidate until somebody there takes it over as it is.
    let keeps = to.is_none_or(|to| rights.steers_into(unit.kind, to));
    let status = if keeps || unit.status.is_over() || unit.status.is_candidate() {
        unit.status
    } else {
        Status::Identified
    };
    Ok(Some((parent, status)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnitChange {
    name: String,
    #[serde(default)]
    description: String,
    parent_id: Option<Uuid>,
    version: i64,
}

async fn update_unit(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(change): Json<UnitChange>,
) -> ApiResult<StatusCode> {
    let (rights, unit) = open_unit(&app, &caller, id).await?;
    allowed(rights.manages_unit(&unit))?;
    let (name, description) = (change.name.trim(), change.description.trim());
    invalid(check_names(name, description))?;
    let place = check_move(&rights, &unit, change.parent_id)?;
    app.store.update_unit(&unit, change.version, name, description, place).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_unit(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let (rights, unit) = open_unit(&app, &caller, id).await?;
    if unit.kind == UnitKind::Project {
        return Err(ApiError::BadRequest("Projects have an address of their own."));
    }
    allowed(rights.may_delete(&unit))?;
    app.store.delete_unit(id, unit.kind).await?;
    Ok(StatusCode::NO_CONTENT)
}

// Roles

async fn assigned(app: &App, caller: &Caller, id: Uuid, role: UnitRole) -> ApiResult<()> {
    if id == ORGANISATION {
        let rights = Rights::of(app, caller).await?;
        allowed(rights.assigns(None, role))?;
        return check_role(UnitKind::Organisation, role);
    }
    let (rights, unit) = open_unit(app, caller, id).await?;
    allowed(rights.assigns(Some(&unit), role))?;
    check_role(unit.kind, role)
}

fn check_role(kind: UnitKind, role: UnitRole) -> ApiResult<()> {
    if kind.roles().contains(&role) {
        return Ok(());
    }
    Err(ApiError::BadRequest("There is no such role here."))
}

async fn set_role(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, role, user)): Path<(Uuid, UnitRole, Uuid)>,
) -> ApiResult<StatusCode> {
    assigned(&app, &caller, id, role).await?;
    app.store.set_role(id, role, user).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_role(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, role, user)): Path<(Uuid, UnitRole, Uuid)>,
) -> ApiResult<StatusCode> {
    assigned(&app, &caller, id, role).await?;
    app.store.remove_role(id, role, user).await?;
    Ok(StatusCode::NO_CONTENT)
}

// Steps

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TakeStep {
    step: Step,
    /// Where the user has seen the unit.
    status: Status,
    phase: Phase,
    #[serde(default)]
    note: String,
    /// Only and always with `prioritise`.
    priority: Option<i64>,
}

async fn take_step(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(request): Json<TakeStep>,
) -> ApiResult<StatusCode> {
    let (rights, unit) = open_unit(&app, &caller, id).await?;
    let TakeStep { step, status, phase, note, priority } = request;
    allowed(rights.position(Some(&unit), |position| position.may(step)))?;
    if (status, phase) != (unit.status, unit.phase) {
        return Err(ApiError::Outdated);
    }
    let next = step.from(unit.progress()).filter(|_| unit.kind != UnitKind::Portfolio);
    let to = next.ok_or(ApiError::BadRequest("This step is not possible now."))?;
    let note = note.trim();
    let mut issues = check_note(note, step.needs_note());
    let ranked = priority.is_some_and(|priority| (1..=MAX_PRIORITY).contains(&priority));
    if (step == Step::Prioritise) != priority.is_some() || (priority.is_some() && !ranked) {
        let message = format!("Must be a number from 1 to {MAX_PRIORITY} when a priority is given.");
        issues.push(Issue { path: "priority".into(), message });
    }
    let documents = app.store.unit_documents(id).await?;
    for artefact in missing(&unit, step, &documents) {
        issues
            .push(Issue { path: artefact.into(), message: "The document has to be approved first.".into() });
    }
    if step == Step::End && rights.units().any(|part| part.parent_id == Some(id) && !part.status.is_over()) {
        issues.push(Issue { path: "projects".into(), message: "Projects of the programme go on.".into() });
    }
    invalid(issues)?;
    let decision = NewDecision { user: caller.user.id, decision: step.word(), note };
    app.store.take_step(&unit, to, priority, &decision).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn check_note(note: &str, needed: bool) -> Vec<Issue> {
    let mut issues: Vec<_> = check_text("note", note).into_iter().collect();
    if needed && note.is_empty() {
        issues.push(Issue { path: "note".into(), message: "A reason is needed.".into() });
    }
    issues
}

async fn decisions(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<Decision>>> {
    open_unit(&app, &caller, id).await?;
    Ok(Json(app.store.decisions(id).await?))
}

// Documents

struct OpenDocument {
    unit: Unit,
    artefact: &'static Artefact,
    /// None when nobody has started it.
    document: Option<UnitDocument>,
    can_write: bool,
    can_approve: bool,
}

impl OpenDocument {
    fn version(&self) -> i64 {
        self.document.as_ref().map_or(0, |document| document.version)
    }
}

async fn open_document(app: &App, caller: &Caller, id: Uuid, artefact: &str) -> ApiResult<OpenDocument> {
    let (rights, unit) = open_unit(app, caller, id).await?;
    let artefact = artefacts(unit.kind).find(|own| own.id == artefact).ok_or(ApiError::NotFound)?;
    let mut documents = app.store.unit_documents(id).await?;
    documents.retain(|document| document.artefact == artefact.id);
    // What is over stays as it is.
    let goes_on = !unit.status.is_over();
    let manages = rights.manages_unit(&unit);
    Ok(OpenDocument {
        can_write: goes_on && rights.position(Some(&unit), |position| position.writes(artefact, manages)),
        can_approve: goes_on
            && !artefact.log
            && rights.position(Some(&unit), |position| position.approves(artefact)),
        document: documents.pop(),
        artefact,
        unit,
    })
}

#[derive(Serialize)]
struct DocumentPage {
    #[serde(flatten)]
    artefact: &'static Artefact,
    required: bool,
    document: Option<UnitDocument>,
    #[serde(flatten)]
    text: DocumentText,
    can_write: bool,
    can_approve: bool,
}

async fn document(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, artefact)): Path<(Uuid, String)>,
) -> ApiResult<Json<DocumentPage>> {
    let open = open_document(&app, &caller, id, &artefact).await?;
    Ok(Json(DocumentPage {
        text: app.store.document_text(id, open.artefact.id).await?,
        required: is_required(open.unit.kind, open.artefact.id),
        artefact: open.artefact,
        document: open.document,
        can_write: open.can_write,
        can_approve: open.can_approve,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewText {
    content: String,
    /// The one the user has changed, 0 for a new document.
    version: i64,
}

async fn write_document(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, artefact)): Path<(Uuid, String)>,
    Json(new): Json<NewText>,
) -> ApiResult<StatusCode> {
    let open = open_document(&app, &caller, id, &artefact).await?;
    allowed(open.can_write)?;
    if new.content.chars().count() > MAX_DOCUMENT {
        let message = format!("Must have at most {MAX_DOCUMENT} characters.");
        return Err(ApiError::Invalid(vec![Issue { path: "content".into(), message }]));
    }
    app.store.write_document(id, open.artefact.id, new.version, &new.content, caller.user.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum DocumentDecision {
    /// Asks for the approval.
    Submit,
    Approve,
    /// Back to those who write it.
    Return,
    /// The unit does not need it.
    Waive,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecideDocument {
    decision: DocumentDecision,
    /// The one the user has read, 0 when there is none.
    version: i64,
    #[serde(default)]
    note: String,
}

async fn decide_document(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, artefact)): Path<(Uuid, String)>,
    Json(request): Json<DecideDocument>,
) -> ApiResult<StatusCode> {
    use DocumentDecision::*;
    use DocumentState::{Approved, Draft, Submitted, Waived};
    let open = open_document(&app, &caller, id, &artefact).await?;
    let DecideDocument { decision, version, note } = request;
    allowed(!open.artefact.log && if decision == Submit { open.can_write } else { open.can_approve })?;
    if version != open.version() {
        return Err(ApiError::Outdated);
    }
    let from = open.document.as_ref().map(|document| document.state);
    let (to, word) = match (decision, from) {
        (Submit, Some(Draft)) => (Submitted, "submit_document"),
        (Approve, Some(Submitted)) => (Approved, "approve_document"),
        (Return, Some(Submitted)) => (Draft, "return_document"),
        (Waive, None | Some(Draft | Submitted)) => (Waived, "waive_document"),
        _ => return Err(ApiError::BadRequest("This is not possible with the document now.")),
    };
    let note = note.trim();
    invalid(check_note(note, matches!(decision, Return | Waive)))?;
    if decision == Submit && app.store.document_text(id, open.artefact.id).await?.content.trim().is_empty() {
        return Err(ApiError::BadRequest("The document is empty."));
    }
    let decision = NewDecision { user: caller.user.id, decision: word, note };
    app.store.decide_document(&open.unit, open.artefact.id, version, from, to, &decision).await?;
    Ok(StatusCode::NO_CONTENT)
}

impl Rights {
    /// Asks the rules of PM² about a unit; None is the organisation.
    pub fn position<T>(&self, unit: Option<&Unit>, ask: impl FnOnce(Position) -> T) -> T {
        let roles = self.held(unit);
        let parent = unit.and_then(|unit| self.unit(unit.parent_id?)).map(|parent| parent.kind);
        let kind = unit.map_or(UnitKind::Organisation, |unit| unit.kind);
        ask(Position { admin: self.is_admin(), roles: &roles, kind, parent })
    }

    /// Whoever has a role in the unit or above it, and the teams of a project.
    pub fn sees_unit(&self, unit: &Unit) -> bool {
        self.is_admin() || !self.held(Some(unit)).is_empty() || self.sees_by_team(unit.id)
    }

    pub fn manages_unit(&self, unit: &Unit) -> bool {
        self.position(Some(unit), |position| position.manages()) || self.manages_by_team(unit.id)
    }

    fn assigns(&self, unit: Option<&Unit>, role: UnitRole) -> bool {
        let manages = unit.is_some_and(|unit| self.manages_unit(unit));
        self.position(unit, |position| position.assigns(role, manages))
    }

    /// Whether the caller manages the unit `parent` and so what is in it.
    pub fn steers_into(&self, kind: UnitKind, parent: &Unit) -> bool {
        let roles = self.held(Some(parent));
        Position { admin: self.is_admin(), roles: &roles, kind, parent: Some(parent.kind) }.steers()
    }

    pub fn may_create(&self, kind: UnitKind, parent: Option<&Unit>) -> bool {
        match parent {
            Some(parent) => self.steers_into(kind, parent),
            None => {
                let roles = self.held(None);
                Position { admin: self.is_admin(), roles: &roles, kind, parent: None }.steers()
            }
        }
    }

    fn may_delete(&self, unit: &Unit) -> bool {
        match unit.kind {
            UnitKind::Project => self.is_admin(),
            _ => self.is_admin() || self.held(None).contains(&UnitRole::Pfdg),
        }
    }
}
