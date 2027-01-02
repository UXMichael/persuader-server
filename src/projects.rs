//! Projects with their teams and Kanban boards.
//!
//! Administrators may do everything. The members of a team see its projects and work on all their boards.
//! Leads also manage the members of their team, its projects and their boards. The roles of PM² come on top, see
//! [`crate::units`]: whoever has one in a project works on its boards, too, and whoever has one in its programme or
//! portfolio sees them. Who may not see something does not learn that it exists.

use crate::{
    App,
    auth::{Active, Admin, Caller},
    error::{ApiError, ApiResult, Issue},
    plugins::Event,
    pm2::{Phase, Status, UnitKind, UnitRole},
    profiles::check_names,
    store::{
        Board, Comment, ItemDraft, ItemRef, Kept, Lane, LinkedItem, Member, Milestone, Named, ORGANISATION,
        Person, PlacedItem, Project, Role, RoleHolder, Team, TeamRole, Unit, WorkItem, given, link,
    },
    units::{Parent, check_move, check_parent, first_status, parent_of},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet, hash_map::Entry};
use uuid::Uuid;

const MAX_TITLE: usize = 200;
const MAX_AGENT: usize = 40;
/// Predecessors or successors of a work item.
const MAX_LINKS: usize = 50;
/// As in the crate persuader-boards.
const MAX_TEXT: usize = 20_000;

pub fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/directory", get(directory))
        .route("/api/v1/teams", get(teams).post(create_team))
        .route("/api/v1/teams/{id}", put(update_team).delete(delete_team))
        .route("/api/v1/teams/{id}/members/{user}", put(set_member).delete(remove_member))
        .route("/api/v1/projects", get(projects).post(create_project))
        .route("/api/v1/projects/{id}", get(project).put(update_project).delete(delete_project))
        .route("/api/v1/projects/{id}/boards", post(create_board))
        .route("/api/v1/boards/{id}", get(board).put(update_board).delete(delete_board))
        .route("/api/v1/work", get(work_of_agent))
        .route("/api/v1/boards/{id}/items", post(create_item))
        .route("/api/v1/boards/{id}/items/{number}", put(update_item).delete(delete_item))
        .route("/api/v1/boards/{id}/items/{number}/move", post(move_item))
        .route("/api/v1/boards/{id}/items/{number}/transfer", post(transfer_item))
        .route("/api/v1/boards/{id}/items/{number}/comments", get(comments).post(create_comment))
}

/// What a caller may do, by their role, their teams and their roles of PM².
pub struct Rights {
    admin: bool,
    roles: HashMap<Uuid, TeamRole>,
    /// The teams of all projects.
    project_teams: HashMap<Uuid, Vec<Uuid>>,
    units: Vec<Unit>,
    unit_roles: HashMap<Uuid, HashSet<UnitRole>>,
}

impl Rights {
    pub async fn of(app: &App, caller: &Caller) -> ApiResult<Self> {
        Ok(Self {
            admin: caller.user.role == Role::Admin,
            roles: app.store.roles(caller.user.id).await?,
            project_teams: teams_by_project(app).await?,
            units: app.store.units().await?,
            unit_roles: app.store.unit_roles(caller.user.id).await?,
        })
    }

    pub fn is_admin(&self) -> bool {
        self.admin
    }

    pub fn units(&self) -> impl Iterator<Item = &Unit> {
        self.units.iter()
    }

    pub fn unit(&self, id: Uuid) -> Option<&Unit> {
        self.units.iter().find(|unit| unit.id == id)
    }

    /// The roles of PM² in a unit and in everything it belongs to; None is the organisation.
    pub fn held(&self, unit: Option<&Unit>) -> HashSet<UnitRole> {
        let above = std::iter::successors(unit, |unit| self.unit(unit.parent_id?)).map(|unit| unit.id);
        above.chain([ORGANISATION]).filter_map(|id| self.unit_roles.get(&id)).flatten().copied().collect()
    }

    fn teams_of(&self, project: Uuid) -> &[Uuid] {
        self.project_teams.get(&project).map_or(&[], |teams| teams)
    }

    pub fn sees_by_team(&self, project: Uuid) -> bool {
        self.sees(self.teams_of(project))
    }

    pub fn manages_by_team(&self, project: Uuid) -> bool {
        self.manages(self.teams_of(project))
    }

    /// Members of the teams and whoever has a role in the project itself. Those above it only look.
    fn works_on(&self, project: Uuid) -> bool {
        self.sees_by_team(project) || self.unit_roles.contains_key(&project)
    }

    /// Whether they choose people or teams somewhere.
    fn needs_directory(&self) -> bool {
        use UnitRole::*;
        const CHOOSING: [UnitRole; 8] = [Pfdg, Pfm, Pgo, Pgm, Po, Sp, Pm, Pma];
        self.leads_any() || self.unit_roles.values().flatten().any(|role| CHOOSING.contains(role))
    }

    fn leads(&self, team: Uuid) -> bool {
        self.admin || self.roles.get(&team) == Some(&TeamRole::Lead)
    }

    fn leads_any(&self) -> bool {
        self.admin || self.roles.values().any(|role| *role == TeamRole::Lead)
    }

    fn sees_team(&self, team: Uuid) -> bool {
        self.admin || self.roles.contains_key(&team)
    }

    /// Of a project with these teams.
    fn sees(&self, teams: &[Uuid]) -> bool {
        self.admin || teams.iter().any(|team| self.roles.contains_key(team))
    }

    fn manages(&self, teams: &[Uuid]) -> bool {
        self.admin || teams.iter().any(|team| self.leads(*team))
    }
}

pub fn allowed(yes: bool) -> ApiResult<()> {
    if yes { Ok(()) } else { Err(ApiError::Forbidden) }
}

#[derive(Serialize)]
struct Directory {
    people: Vec<Person>,
    teams: Vec<Named>,
    /// Where projects and programmes can go.
    units: Vec<Choice>,
}

#[derive(Serialize)]
struct Choice {
    id: Uuid,
    kind: UnitKind,
    name: String,
}

/// Whom leads can add to a team or role, which teams to a project, and the portfolios and programmes for it.
async fn directory(State(app): State<App>, Active(caller): Active) -> ApiResult<Json<Directory>> {
    let rights = Rights::of(&app, &caller).await?;
    allowed(rights.needs_directory())?;
    let teams = app.store.teams().await?;
    Ok(Json(Directory {
        people: app.store.active_people().await?,
        teams: teams.into_iter().map(|Team { id, name, .. }| Named { id, name }).collect(),
        units: rights
            .units()
            .filter(|unit| unit.kind != UnitKind::Project && !unit.status.is_over())
            .map(|unit| Choice { id: unit.id, kind: unit.kind, name: unit.name.clone() })
            .collect(),
    }))
}

// Teams

#[derive(Serialize)]
struct TeamView {
    #[serde(flatten)]
    team: Team,
    members: Vec<Member>,
    /// Whether the caller may change it.
    manage: bool,
}

async fn teams(State(app): State<App>, Active(caller): Active) -> ApiResult<Json<Vec<TeamView>>> {
    let rights = Rights::of(&app, &caller).await?;
    let mut members = members_by_team(&app).await?;
    let teams = app.store.teams().await?.into_iter().filter(|team| rights.sees_team(team.id));
    let views = teams.map(|team| TeamView {
        members: members.remove(&team.id).unwrap_or_default(),
        manage: rights.leads(team.id),
        team,
    });
    Ok(Json(views.collect()))
}

async fn members_by_team(app: &App) -> ApiResult<HashMap<Uuid, Vec<Member>>> {
    let mut teams: HashMap<_, Vec<_>> = HashMap::new();
    for member in app.store.members().await? {
        teams.entry(member.team_id).or_default().push(member);
    }
    Ok(teams)
}

#[derive(Serialize)]
pub struct Created {
    id: Uuid,
}

pub fn created(id: Uuid) -> (StatusCode, Json<Created>) {
    (StatusCode::CREATED, Json(Created { id }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewTeam {
    name: String,
    #[serde(default)]
    description: String,
}

async fn create_team(
    State(app): State<App>,
    _: Admin,
    Json(new): Json<NewTeam>,
) -> ApiResult<(StatusCode, Json<Created>)> {
    let (name, description) = (new.name.trim(), new.description.trim());
    invalid(check_names(name, description))?;
    Ok(created(app.store.create_team(name, description).await?))
}

/// A team that the caller manages.
async fn managed_team(app: &App, caller: &Caller, id: Uuid) -> ApiResult<()> {
    let rights = Rights::of(app, caller).await?;
    if !rights.sees_team(id) {
        return Err(ApiError::NotFound);
    }
    allowed(rights.leads(id))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamChange {
    name: String,
    #[serde(default)]
    description: String,
    version: i64,
}

async fn update_team(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(change): Json<TeamChange>,
) -> ApiResult<StatusCode> {
    managed_team(&app, &caller, id).await?;
    let (name, description) = (change.name.trim(), change.description.trim());
    invalid(check_names(name, description))?;
    app.store.update_team(id, change.version, name, description).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_team(State(app): State<App>, _: Admin, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    app.store.delete_team(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Membership {
    role: TeamRole,
}

async fn set_member(
    State(app): State<App>,
    Active(caller): Active,
    Path((team, user)): Path<(Uuid, Uuid)>,
    Json(membership): Json<Membership>,
) -> ApiResult<StatusCode> {
    managed_team(&app, &caller, team).await?;
    app.store.set_member(team, user, membership.role).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_member(
    State(app): State<App>,
    Active(caller): Active,
    Path((team, user)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    managed_team(&app, &caller, team).await?;
    app.store.remove_member(team, user).await?;
    Ok(StatusCode::NO_CONTENT)
}

// Projects

/// A project that the caller may see.
pub struct OpenProject {
    pub project: Project,
    unit: Unit,
    parent: Option<Parent>,
    teams: Vec<Uuid>,
    pub manage: bool,
    /// Whether the caller works on its boards and workflows, or only sees them.
    pub work: bool,
    admin: bool,
}

impl OpenProject {
    fn new(rights: &Rights, project: Project) -> Option<Self> {
        let unit = rights.unit(project.id).filter(|unit| rights.sees_unit(unit))?.clone();
        Some(Self {
            parent: parent_of(rights, &unit),
            teams: rights.teams_of(project.id).to_vec(),
            manage: rights.manages_unit(&unit),
            work: rights.works_on(project.id),
            admin: rights.admin,
            project,
            unit,
        })
    }
}

pub async fn open_project(app: &App, caller: &Caller, id: Uuid) -> ApiResult<OpenProject> {
    if caller.scope.is_some_and(|scope| scope.project != id) {
        return Err(ApiError::NotFound);
    }
    let project = app.store.project(id).await?.ok_or(ApiError::NotFound)?;
    OpenProject::new(&Rights::of(app, caller).await?, project).ok_or(ApiError::NotFound)
}

async fn teams_by_project(app: &App) -> ApiResult<HashMap<Uuid, Vec<Uuid>>> {
    let mut projects: HashMap<_, Vec<_>> = HashMap::new();
    for (project, team) in app.store.project_teams().await? {
        projects.entry(project).or_default().push(team);
    }
    Ok(projects)
}

#[derive(Serialize)]
struct ProjectTeam {
    id: Uuid,
    name: String,
    members: Vec<Member>,
}

#[derive(Serialize)]
struct BoardSummary {
    #[serde(flatten)]
    board: Board,
    /// Work items that are not done.
    open: i64,
    done: i64,
}

#[derive(Serialize)]
struct MilestoneSummary {
    #[serde(flatten)]
    milestone: Milestone,
    /// Work items on all boards that are not done.
    open: i64,
    done: i64,
}

#[derive(Serialize)]
struct ProjectTopic {
    key: String,
    name: String,
}

#[derive(Serialize)]
struct ProjectView {
    #[serde(flatten)]
    project: Project,
    teams: Vec<ProjectTeam>,
    boards: Vec<BoardSummary>,
    /// Those that come first at the beginning.
    milestones: Vec<MilestoneSummary>,
    /// The programme or portfolio it is in.
    parent: Option<Parent>,
    status: Status,
    phase: Phase,
    priority: Option<i64>,
    /// The knowledge of the project.
    topics: Vec<ProjectTopic>,
    /// Whether the caller may change it and its boards.
    manage: bool,
    /// Whether the caller may change its milestones, workflows and work items.
    work: bool,
    /// Only administrators may delete it.
    can_delete: bool,
}

async fn project_views(app: &App, projects: Vec<OpenProject>) -> ApiResult<Vec<ProjectView>> {
    let members = members_by_team(app).await?;
    let teams = app.store.teams().await?;
    let mut counts: HashMap<Uuid, (i64, i64)> = HashMap::new();
    for count in app.store.lane_counts().await? {
        let (open, done) = counts.entry(count.board_id).or_default();
        *(if count.lane == Lane::Done { done } else { open }) += count.items;
    }
    let mut boards: HashMap<Uuid, Vec<BoardSummary>> = HashMap::new();
    for board in app.store.boards().await? {
        let (open, done) = counts.get(&board.id).copied().unwrap_or_default();
        boards.entry(board.project_id).or_default().push(BoardSummary { board, open, done });
    }
    let mut counts: HashMap<Uuid, (i64, i64)> = HashMap::new();
    for (milestone, lane, items) in app.store.milestone_counts().await? {
        let (open, done) = counts.entry(milestone).or_default();
        *(if lane == Lane::Done { done } else { open }) += items;
    }
    let mut milestones: HashMap<Uuid, Vec<MilestoneSummary>> = HashMap::new();
    for milestone in app.store.milestones(None).await? {
        let (open, done) = counts.get(&milestone.id).copied().unwrap_or_default();
        let summary = MilestoneSummary { milestone, open, done };
        milestones.entry(summary.milestone.project_id).or_default().push(summary);
    }
    let mut topics: HashMap<Uuid, Vec<ProjectTopic>> = HashMap::new();
    for (project, key, name) in app.store.project_topics().await? {
        topics.entry(project).or_default().push(ProjectTopic { key, name });
    }
    let views = projects.into_iter().map(|open| ProjectView {
        teams: teams
            .iter()
            .filter(|team| open.teams.contains(&team.id))
            .map(|team| ProjectTeam {
                id: team.id,
                name: team.name.clone(),
                members: members.get(&team.id).cloned().unwrap_or_default(),
            })
            .collect(),
        boards: boards.remove(&open.project.id).unwrap_or_default(),
        milestones: milestones.remove(&open.project.id).unwrap_or_default(),
        topics: topics.remove(&open.project.id).unwrap_or_default(),
        manage: open.manage,
        work: open.work,
        can_delete: open.admin,
        parent: open.parent,
        status: open.unit.status,
        phase: open.unit.phase,
        priority: open.unit.priority,
        project: open.project,
    });
    Ok(views.collect())
}

async fn projects(State(app): State<App>, Active(caller): Active) -> ApiResult<Json<Vec<ProjectView>>> {
    let rights = Rights::of(&app, &caller).await?;
    let projects = app.store.projects().await?.into_iter();
    let open = projects.filter_map(|project| OpenProject::new(&rights, project)).collect();
    Ok(Json(project_views(&app, open).await?))
}

async fn project(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<ProjectView>> {
    let open = open_project(&app, &caller, id).await?;
    let view = project_views(&app, vec![open]).await?.pop().ok_or(ApiError::NotFound)?;
    Ok(Json(view))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewProject {
    name: String,
    #[serde(default)]
    description: String,
    teams: HashSet<Uuid>,
    /// A portfolio or programme.
    parent_id: Option<Uuid>,
}

/// Leads need a team of their own in the project, or they would lose it. `other` says whether something else than
/// a team lets the caller manage it.
fn check_teams(rights: &Rights, teams: HashSet<Uuid>, other: bool) -> ApiResult<Vec<Uuid>> {
    let teams: Vec<_> = teams.into_iter().collect();
    if other || rights.manages(&teams) {
        return Ok(teams);
    }
    Err(ApiError::Invalid(vec![Issue {
        path: "teams".into(),
        message: "One of the teams must be one that you lead.".into(),
    }]))
}

async fn create_project(
    State(app): State<App>,
    Active(caller): Active,
    Json(new): Json<NewProject>,
) -> ApiResult<(StatusCode, Json<Created>)> {
    let rights = Rights::of(&app, &caller).await?;
    let parent = check_parent(&rights, UnitKind::Project, new.parent_id)?;
    let steers = parent.is_some_and(|parent| rights.steers_into(UnitKind::Project, parent));
    allowed(rights.leads_any() || steers)?;
    let (name, description) = (new.name.trim(), new.description.trim());
    invalid(check_names(name, description))?;
    let teams = check_teams(&rights, new.teams, steers)?;
    let status = first_status(parent);
    Ok(created(app.store.create_project(name, description, &teams, new.parent_id, status).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectChange {
    name: String,
    #[serde(default)]
    description: String,
    teams: HashSet<Uuid>,
    /// Without it the project stays where it is, as clients before version 0.6 expect.
    #[serde(default, deserialize_with = "given")]
    parent_id: Option<Option<Uuid>>,
    version: i64,
}

async fn update_project(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(change): Json<ProjectChange>,
) -> ApiResult<StatusCode> {
    let rights = Rights::of(&app, &caller).await?;
    let unit = rights.unit(id).filter(|unit| rights.sees_unit(unit)).ok_or(ApiError::NotFound)?;
    allowed(rights.manages_unit(unit))?;
    let (name, description) = (change.name.trim(), change.description.trim());
    invalid(check_names(name, description))?;
    let teams =
        check_teams(&rights, change.teams, rights.position(Some(unit), |position| position.manages()))?;
    let place = match change.parent_id {
        Some(parent) => check_move(&rights, unit, parent)?,
        None => None,
    };
    app.store.update_project(id, change.version, name, description, &teams, place).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The project may belong to several teams, so no lead deletes it alone.
async fn delete_project(State(app): State<App>, _: Admin, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    app.store.delete_project(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// Boards

pub async fn open_board(app: &App, caller: &Caller, id: Uuid) -> ApiResult<(Board, OpenProject)> {
    let board = app.store.board(id).await?.ok_or(ApiError::NotFound)?;
    let project = open_project(app, caller, board.project_id).await?;
    Ok((board, project))
}

/// How often a board was changed that the caller may see.
pub async fn board_revision(app: &App, caller: &Caller, id: Uuid) -> ApiResult<i64> {
    Ok(open_board(app, caller, id).await?.0.revision)
}

/// A board whose work items the caller may change.
pub async fn work_board(app: &App, caller: &Caller, id: Uuid) -> ApiResult<(Board, OpenProject)> {
    let (board, open) = open_board(app, caller, id).await?;
    allowed(open.work)?;
    Ok((board, open))
}

#[derive(Serialize)]
struct BoardView {
    #[serde(flatten)]
    board: Board,
    project: Named,
    /// The teams of the project with everybody who can get work.
    teams: Vec<ProjectTeam>,
    /// Those with a role of PM² in the project, who can get work, too.
    roles: Vec<RoleHolder>,
    items: Vec<WorkItem>,
    /// Programs that work items can go to instead of a person: Claude, and those that have some already.
    agents: Vec<String>,
    /// Those of the project.
    milestones: Vec<Milestone>,
    /// Work items on all boards of the project that nobody has begun, which others can be linked to.
    candidates: Vec<LinkedItem>,
    manage: bool,
    /// Whether the caller may change the work items.
    work: bool,
}

async fn holders(app: &App, project: Uuid) -> ApiResult<Vec<RoleHolder>> {
    let mut holders = app.store.role_holders().await?;
    holders.retain(|holder| holder.unit_id == project);
    Ok(holders)
}

async fn board_view(app: &App, board: Board, open: OpenProject) -> ApiResult<Json<BoardView>> {
    let mut members = members_by_team(app).await?;
    let teams = app.store.teams().await?.into_iter().filter(|team| open.teams.contains(&team.id));
    let mut items = app.store.items(board.id).await?;
    let links = app.store.links(open.project.id).await?;
    items.iter_mut().for_each(|item| link(item, board.id, &links));
    let mut candidates = app.store.project_items(open.project.id).await?;
    candidates.retain(|item| matches!(item.lane, Lane::Backlog | Lane::Ready));
    let mut agents = vec!["Claude".to_owned()];
    for agent in items.iter().filter_map(|item| item.agent.as_ref()) {
        if !agents.iter().any(|known| known.eq_ignore_ascii_case(agent)) {
            agents.push(agent.clone());
        }
    }
    Ok(Json(BoardView {
        teams: teams
            .map(|Team { id, name, .. }| ProjectTeam {
                id,
                name,
                members: members.remove(&id).unwrap_or_default(),
            })
            .collect(),
        items,
        agents,
        candidates,
        milestones: app.store.milestones(Some(open.project.id)).await?,
        roles: holders(app, open.project.id).await?,
        project: Named { id: open.project.id, name: open.project.name },
        manage: open.manage,
        work: open.work,
        board,
    }))
}

async fn board(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<BoardView>> {
    let (board, open) = open_board(&app, &caller, id).await?;
    board_view(&app, board, open).await
}

fn check_board(name: &str, team: Option<Uuid>, open: &OpenProject) -> ApiResult<()> {
    allowed(open.manage)?;
    let mut issues = check_names(name, "");
    if team.is_some_and(|team| !open.teams.contains(&team)) {
        issues.push(Issue { path: "team_id".into(), message: "The team is not in the project.".into() });
    }
    invalid(issues)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewBoard {
    name: String,
    team_id: Option<Uuid>,
}

async fn create_board(
    State(app): State<App>,
    Active(caller): Active,
    Path(project): Path<Uuid>,
    Json(new): Json<NewBoard>,
) -> ApiResult<(StatusCode, Json<Created>)> {
    let open = open_project(&app, &caller, project).await?;
    let name = new.name.trim();
    check_board(name, new.team_id, &open)?;
    Ok(created(app.store.create_board(project, name, new.team_id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoardChange {
    name: String,
    team_id: Option<Uuid>,
    version: i64,
}

async fn update_board(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(change): Json<BoardChange>,
) -> ApiResult<StatusCode> {
    let (_, open) = open_board(&app, &caller, id).await?;
    let name = change.name.trim();
    check_board(name, change.team_id, &open)?;
    app.store.update_board(id, change.version, name, change.team_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_board(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let (_, open) = open_board(&app, &caller, id).await?;
    allowed(open.manage)?;
    app.store.delete_board(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// Work items

#[derive(Deserialize)]
struct Of {
    agent: String,
}

#[derive(Serialize)]
struct AgentItem {
    project: Named,
    #[serde(flatten)]
    placed: PlacedItem,
}

/// What an agent is to do on all boards that the caller sees; what is done is left out.
async fn work_of_agent(
    State(app): State<App>,
    Active(caller): Active,
    Query(of): Query<Of>,
) -> ApiResult<Json<Vec<AgentItem>>> {
    let rights = Rights::of(&app, &caller).await?;
    let projects = app.store.projects().await?.into_iter();
    let open: HashMap<_, _> = projects
        .filter_map(|project| OpenProject::new(&rights, project))
        .map(|open| (open.project.id, open.project.name))
        .collect();
    let mut items = Vec::new();
    let mut links = HashMap::new();
    for mut placed in app.store.items_of_agent(of.agent.trim()).await? {
        let id = placed.project_id;
        let Some(name) = open.get(&id).cloned() else { continue };
        if let Entry::Vacant(entry) = links.entry(id) {
            entry.insert(app.store.links(id).await?);
        }
        link(&mut placed.item, placed.board.id, &links[&id]);
        items.push(AgentItem { project: Named { id, name }, placed });
    }
    Ok(Json(items))
}

/// Whether somebody can get work in a project.
async fn can_work(app: &App, open: &OpenProject, user: Uuid) -> ApiResult<bool> {
    if holders(app, open.project.id).await?.iter().any(|holder| holder.id == user && holder.active) {
        return Ok(true);
    }
    let members = members_by_team(app).await?;
    let mut people = open.teams.iter().filter_map(|team| members.get(team)).flatten();
    Ok(people.any(|member| member.id == user && member.active))
}

/// Whether an item waits for itself over others; `links` has who waits for whom.
fn is_circle(start: ItemRef, links: &[(ItemRef, ItemRef)]) -> bool {
    let (mut next, mut seen) = (vec![start], HashSet::new());
    while let Some(item) = next.pop() {
        for (_, before) in links.iter().filter(|(after, _)| *after == item) {
            if *before == start {
                return true;
            }
            if seen.insert(*before) {
                next.push(*before);
            }
        }
    }
    false
}

/// Checks the predecessors and successors of a draft; `number` is None for a new item.
async fn check_links(
    app: &App,
    open: &OpenProject,
    board: &Board,
    number: Option<i64>,
    draft: &ItemDraft,
) -> ApiResult<Vec<Issue>> {
    let (predecessors, successors) = (&draft.predecessors, &draft.successors);
    if predecessors.is_none() && successors.is_none() {
        return Ok(Vec::new());
    }
    // No item has the number 0.
    let own = ItemRef { board_id: board.id, number: number.unwrap_or(0) };
    let items: HashSet<_> =
        app.store.project_items(open.project.id).await?.iter().map(LinkedItem::place).collect();
    let mut issues = Vec::new();
    for (path, list) in [("predecessors", predecessors), ("successors", successors)] {
        let list = list.as_deref().unwrap_or_default();
        if list.len() > MAX_LINKS {
            issues.push(Issue { path: path.into(), message: format!("Must be at most {MAX_LINKS}.") });
        }
        if list.iter().any(|item| *item == own || !items.contains(item)) {
            let message = "The project has no such other work item.".into();
            issues.push(Issue { path: path.into(), message });
        }
    }
    if !issues.is_empty() {
        return Ok(issues);
    }
    let links = app.store.links(open.project.id).await?;
    let mut links: Vec<_> = links.iter().map(|link| (link.after.place(), link.before.place())).collect();
    links.retain(|(after, before)| {
        !(predecessors.is_some() && *after == own || successors.is_some() && *before == own)
    });
    links.extend(predecessors.iter().flatten().map(|before| (own, *before)));
    links.extend(successors.iter().flatten().map(|after| (*after, own)));
    if is_circle(own, &links) {
        let path = if predecessors.is_some() { "predecessors" } else { "successors" };
        let message = "The work items would wait for each other.".into();
        issues.push(Issue { path: path.into(), message });
    }
    Ok(issues)
}

/// Each item once.
fn once(items: Option<Vec<ItemRef>>) -> Option<Vec<ItemRef>> {
    Some(items?.into_iter().collect::<BTreeSet<_>>().into_iter().collect())
}

/// Trims and checks a draft. `before` is the item until now: whoever has it may have left the team since.
async fn check_item(
    app: &App,
    board: &Board,
    open: &OpenProject,
    draft: ItemDraft,
    before: Option<&WorkItem>,
) -> ApiResult<ItemDraft> {
    let draft =
        ItemDraft { predecessors: once(draft.predecessors), successors: once(draft.successors), ..draft };
    let title = draft.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let description = draft.description.trim().to_owned();
    let mut issues = Vec::new();
    if title.is_empty() || title.chars().count() > MAX_TITLE {
        issues
            .push(Issue { path: "title".into(), message: format!("Must have 1 to {MAX_TITLE} characters.") });
    }
    issues.extend(check_text("description", &description));
    if let Some(assignee) = draft.assignee_id
        && draft.assignee_id != before.and_then(|item| item.assignee_id)
        && !can_work(app, open, assignee).await?
    {
        issues.push(Issue {
            path: "assignee_id".into(),
            message: "The user has no team and no role in the project.".into(),
        });
    }
    let kept = before.and_then(|item| item.milestone_id);
    let milestone_id = draft.milestone_id.unwrap_or(kept);
    if let Some(milestone) = milestone_id.filter(|_| milestone_id != kept)
        && !app.store.milestones(Some(open.project.id)).await?.iter().any(|it| it.id == milestone)
    {
        issues.push(Issue {
            path: "milestone_id".into(),
            message: "The project has no such milestone.".into(),
        });
    }
    issues.extend(check_links(app, open, board, before.map(|item| item.number), &draft).await?);
    let agent = match draft.assignee_id {
        // Somebody or an agent works on it, not both.
        Some(_) => None,
        None => draft.agent.unwrap_or_else(|| before.and_then(|item| item.agent.clone())),
    };
    let agent = agent.map(|name| name.trim().to_owned()).filter(|name| !name.is_empty());
    if agent.as_ref().is_some_and(|name| name.chars().count() > MAX_AGENT || name.contains(char::is_control))
    {
        issues.push(Issue {
            path: "agent".into(),
            message: format!("Must have at most {MAX_AGENT} characters."),
        });
    }
    let priority = draft.priority.unwrap_or(before.and_then(|item| item.priority));
    invalid(issues)?;
    Ok(ItemDraft {
        title,
        description,
        milestone_id: Some(milestone_id),
        agent: Some(agent),
        priority: Some(priority),
        ..draft
    })
}

pub fn check_text(path: &str, text: &str) -> Option<Issue> {
    (text.chars().count() > MAX_TEXT)
        .then(|| Issue { path: path.into(), message: format!("Must have at most {MAX_TEXT} characters.") })
}

pub fn invalid(issues: Vec<Issue>) -> ApiResult<()> {
    if issues.is_empty() { Ok(()) } else { Err(ApiError::Invalid(issues)) }
}

/// What a plugin learns about every change of a work item.
fn plugin_input(caller: &Caller, board: &Board, open: &OpenProject, items: &[WorkItem]) -> Value {
    let mut lanes = serde_json::Map::new();
    for item in items {
        let count = lanes.entry(lane_name(item.lane)).or_insert_with(|| json!(0));
        *count = json!(count.as_i64().unwrap_or_default() + 1);
    }
    json!({
        "user": { "name": caller.user.name, "admin": caller.user.role == Role::Admin },
        "project": { "id": open.project.id, "name": open.project.name },
        "board": { "id": board.id, "name": board.name },
        // The work items in each lane before the change; lanes without any are left out.
        "lanes": lanes,
    })
}

fn lane_name(lane: Lane) -> String {
    json!(lane).as_str().unwrap_or_default().to_owned()
}

fn item_input(item: &WorkItem) -> Value {
    json!({
        "number": item.number,
        "kind": item.kind,
        "title": item.title,
        "description": item.description,
        "lane": item.lane,
        "assignee_id": item.assignee_id,
        "milestone_id": item.milestone_id,
        "agent": item.agent,
        "priority": item.priority,
    })
}

/// `number` is None for a new one.
fn draft_input(draft: &ItemDraft, number: Option<i64>, lane: Lane) -> Value {
    json!({
        "number": number,
        "kind": draft.kind,
        "title": draft.title,
        "description": draft.description,
        "lane": lane,
        "assignee_id": draft.assignee_id,
        "milestone_id": draft.milestone_id.flatten(),
        "agent": draft.agent.clone().flatten(),
        "priority": draft.priority.flatten(),
    })
}

#[derive(Deserialize)]
struct NewItem {
    #[serde(flatten)]
    draft: ItemDraft,
    lane: Lane,
}

#[derive(Serialize)]
struct CreatedItem {
    number: i64,
}

async fn create_item(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(new): Json<NewItem>,
) -> ApiResult<(StatusCode, Json<CreatedItem>)> {
    let (board, open) = work_board(&app, &caller, id).await?;
    allowed(caller.is_person() || new.lane != Lane::Done)?;
    let draft = check_item(&app, &board, &open, new.draft, None).await?;
    let input = async || {
        let items = app.store.items(id).await?;
        let mut input = plugin_input(&caller, &board, &open, &items);
        input["item"] = draft_input(&draft, None, new.lane);
        Ok(input)
    };
    app.plugins.check(Event::SaveItem, input).await?;
    let number = app.store.create_item(id, caller.user.id, new.lane, &draft).await?;
    Ok((StatusCode::CREATED, Json(CreatedItem { number })))
}

#[derive(Deserialize)]
struct ItemChange {
    #[serde(flatten)]
    draft: ItemDraft,
    version: i64,
}

async fn update_item(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, number)): Path<(Uuid, i64)>,
    Json(change): Json<ItemChange>,
) -> ApiResult<StatusCode> {
    let (board, open) = work_board(&app, &caller, id).await?;
    let items = app.store.items(id).await?;
    let item = items.iter().find(|item| item.number == number).ok_or(ApiError::NotFound)?;
    let draft = check_item(&app, &board, &open, change.draft, Some(item)).await?;
    let input = async || {
        let mut input = plugin_input(&caller, &board, &open, &items);
        input["item"] = draft_input(&draft, Some(number), item.lane);
        input["before"] = item_input(item);
        Ok(input)
    };
    app.plugins.check(Event::SaveItem, input).await?;
    app.store.update_item(id, number, change.version, &draft).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Move {
    lane: Lane,
    /// The item it goes in front of; without it to the end.
    before: Option<i64>,
}

async fn move_item(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, number)): Path<(Uuid, i64)>,
    Json(to): Json<Move>,
) -> ApiResult<StatusCode> {
    let (board, open) = work_board(&app, &caller, id).await?;
    let items = app.store.items(id).await?;
    let item = items.iter().find(|item| item.number == number).ok_or(ApiError::NotFound)?;
    // Only people say that something is done.
    allowed(caller.is_person() || to.lane != Lane::Done)?;
    // Another place in the same lane is nothing to check.
    if item.lane != to.lane {
        let input = async || {
            let mut input = plugin_input(&caller, &board, &open, &items);
            input["item"] = item_input(item);
            input["to"] = json!(to.lane);
            Ok(input)
        };
        app.plugins.check(Event::MoveItem, input).await?;
    }
    app.store.move_item(id, number, to.lane, to.before).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transfer {
    board_id: Uuid,
}

/// Moves an item to another board, also of another project. There it loses what only its project has: the milestone,
/// the links, and an assignee who does not work in the other one.
async fn transfer_item(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, number)): Path<(Uuid, i64)>,
    Json(to): Json<Transfer>,
) -> ApiResult<Json<CreatedItem>> {
    let (_, from) = work_board(&app, &caller, id).await?;
    let (board, open) = work_board(&app, &caller, to.board_id).await?;
    if board.id == id {
        return Err(ApiError::BadRequest("The work item is on this board already."));
    }
    let items = app.store.items(id).await?;
    let mut item = items.into_iter().find(|item| item.number == number).ok_or(ApiError::NotFound)?;
    allowed(caller.is_person() || item.lane != Lane::Done)?;
    let same_project = from.project.id == open.project.id;
    let assignee = match item.assignee_id {
        Some(assignee) => same_project || can_work(&app, &open, assignee).await?,
        None => true,
    };
    let kept = Kept { assignee, milestone: same_project, links: same_project };
    item.assignee_id = item.assignee_id.filter(|_| kept.assignee);
    item.milestone_id = item.milestone_id.filter(|_| kept.milestone);
    // For the other board it is a new one.
    let input = async || {
        let items = app.store.items(board.id).await?;
        let mut input = plugin_input(&caller, &board, &open, &items);
        input["item"] = item_input(&item);
        input["item"]["number"] = Value::Null;
        Ok(input)
    };
    app.plugins.check(Event::SaveItem, input).await?;
    let number = app.store.transfer_item(ItemRef { board_id: id, number }, board.id, kept).await?;
    Ok(Json(CreatedItem { number }))
}

async fn delete_item(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, number)): Path<(Uuid, i64)>,
) -> ApiResult<StatusCode> {
    work_board(&app, &caller, id).await?;
    app.store.delete_item(id, number).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn comments(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, number)): Path<(Uuid, i64)>,
) -> ApiResult<Json<Vec<Comment>>> {
    open_board(&app, &caller, id).await?;
    Ok(Json(app.store.comments(id, number).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewComment {
    text: String,
}

async fn create_comment(
    State(app): State<App>,
    Active(caller): Active,
    Path((id, number)): Path<(Uuid, i64)>,
    Json(new): Json<NewComment>,
) -> ApiResult<StatusCode> {
    work_board(&app, &caller, id).await?;
    let text = new.text.trim();
    if text.is_empty() {
        return Err(ApiError::BadRequest("The comment is empty."));
    }
    invalid(check_text("text", text).into_iter().collect())?;
    app.store.create_comment(id, number, caller.user.id, text).await?;
    Ok(StatusCode::CREATED)
}
