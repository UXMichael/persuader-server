//! Schedules: workflows that start by themselves on some days of the week, on a runner.
//!
//! The server only queues the run; a runner takes it like any other one, and its questions wait for the user. A run has the
//! rights of whoever made the schedule, and nobody watches when it starts. So a schedule keeps the workflow as this user
//! has seen it, and what others change reaches it only when the user takes it over. Only they change it; leads of the
//! project can stop it.

use crate::{
    App,
    auth::{Active, Caller},
    error::{ApiError, ApiResult, Issue},
    projects::{Created, allowed, created, invalid, open_project},
    runners::{check_task, gather, ready_plan},
    store::{Schedule, ScheduleDraft, State as AccountState},
    workflows::work_workflow,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{post, put},
};
use chrono::{DateTime, Datelike, Days, Duration, LocalResult, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

/// How often each server looks for schedules that are due.
const LOOK: std::time::Duration = std::time::Duration::from_secs(20);
const MAX_SCHEDULES: usize = 100;

pub fn router() -> Router<App> {
    Router::new()
        .route("/api/v1/workflows/{id}/schedules", post(create))
        .route("/api/v1/schedules/{id}", put(update).delete(remove))
        .route("/api/v1/schedules/{id}/pause", post(pause))
        .route("/api/v1/schedules/{id}/resume", post(resume))
}

/// The next time after `now`. Where clocks skip the time it is an hour later, and where they have it twice it is the first.
fn next_time(days: &[u8], time: NaiveTime, zone: Tz, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let today = now.with_timezone(&zone).date_naive();
    (0..=8).find_map(|ahead| {
        let day = today.checked_add_days(Days::new(ahead))?;
        if !days.contains(&u8::try_from(day.weekday().number_from_monday()).ok()?) {
            return None;
        }
        let at = match zone.from_local_datetime(&day.and_time(time)) {
            LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => at,
            LocalResult::None => {
                zone.from_local_datetime(&(day.and_time(time) + Duration::hours(1))).earliest()?
            }
        };
        Some(at.with_timezone(&Utc)).filter(|at| *at > now)
    })
}

fn clock(text: &str) -> Option<NaiveTime> {
    (text.len() == 5).then(|| NaiveTime::parse_from_str(text, "%H:%M").ok())?
}

impl Schedule {
    fn next(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        next_time(&self.days, clock(&self.time)?, self.time_zone.parse().ok()?, now)
    }
}

/// The workflows and agents of a plan with their versions.
fn versions(plan: &Value) -> BTreeSet<(&str, i64)> {
    let of = |kind: &str| plan[kind].as_array().into_iter().flatten();
    let entries = of("agents").chain(of("workflows"));
    entries.filter_map(|entry| Some((entry["id"].as_str()?, entry["version"].as_i64()?))).collect()
}

/// A schedule as clients see it.
#[derive(Serialize)]
pub struct ScheduleView {
    #[serde(flatten)]
    schedule: Schedule,
    /// Whether the workflow or one of its agents was changed since.
    outdated: bool,
}

pub async fn of_project(app: &App, project: Uuid) -> ApiResult<Vec<ScheduleView>> {
    let schedules = app.store.schedules(project).await?;
    if schedules.is_empty() {
        return Ok(vec![]);
    }
    let workflows = app.store.workflows(project).await?;
    let agents = app.store.workflow_agents(project).await?;
    let view = |schedule: Schedule| {
        let now = serde_json::to_value(gather(&workflows, &agents, schedule.workflow_id))?;
        let outdated = versions(&now) != versions(&schedule.definitions);
        Ok(ScheduleView { schedule, outdated })
    };
    schedules.into_iter().map(view).collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    /// The one that the user has seen. Left out in a change, the schedule stays on its own.
    #[serde(default)]
    version: Option<i64>,
    #[serde(default)]
    task: String,
    days: BTreeSet<u8>,
    time: String,
    time_zone: String,
}

struct Checked {
    days: Vec<u8>,
    next_at: DateTime<Utc>,
}

fn check(draft: &Draft) -> ApiResult<Checked> {
    check_task(draft.task.trim())?;
    let issue = |path: &str, message: &str| Issue { path: path.into(), message: message.into() };
    let mut found = vec![];
    if draft.days.is_empty() || !draft.days.iter().all(|day| (1..=7).contains(day)) {
        found.push(issue("days", "Choose days of the week, from 1 (Monday) to 7."));
    }
    let time = clock(&draft.time);
    if time.is_none() {
        found.push(issue("time", "The time has to look like 07:30."));
    }
    let zone = draft.time_zone.parse::<Tz>().ok();
    if zone.is_none() {
        found.push(issue("time_zone", "This time zone is not known."));
    }
    invalid(found)?;
    let days: Vec<u8> = draft.days.iter().copied().collect();
    let next_at = time.zip(zone).and_then(|(time, zone)| next_time(&days, time, zone, Utc::now()));
    let next_at = next_at.ok_or(ApiError::BadRequest("The schedule has no next time."))?;
    Ok(Checked { days, next_at })
}

async fn create(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(draft): Json<Draft>,
) -> ApiResult<(StatusCode, Json<Created>)> {
    allowed(caller.is_person())?;
    let (workflow, open) = work_workflow(&app, &caller, id).await?;
    let project = open.project.id;
    if draft.version != Some(workflow.version) {
        return Err(ApiError::Outdated);
    }
    let Checked { days, next_at } = check(&draft)?;
    if app.store.project_runners(project).await?.is_empty() {
        return Err(ApiError::BadRequest("No runner is released for the project."));
    }
    if app.store.schedules(project).await?.len() >= MAX_SCHEDULES {
        return Err(ApiError::BadRequest("The project has too many schedules."));
    }
    let plan = ready_plan(&app, project, id).await?;
    let new = ScheduleDraft {
        task: draft.task.trim(),
        days: &days,
        time: &draft.time,
        time_zone: &draft.time_zone,
        next_at: Some(next_at),
        plan: Some((workflow.version, plan)),
    };
    Ok(created(app.store.create_schedule(id, caller.user.id, new).await?))
}

/// What the caller may do with a schedule that they see.
struct Rights {
    /// It has their rights.
    own: bool,
    stop: bool,
}

async fn open(app: &App, caller: &Caller, id: Uuid) -> ApiResult<(Schedule, Rights)> {
    let schedule = app.store.schedule(id).await?.ok_or(ApiError::NotFound)?;
    let open = open_project(app, caller, schedule.project_id).await?;
    let own = caller.is_person() && open.work && schedule.user_id == caller.user.id;
    Ok((schedule, Rights { own, stop: own || caller.is_person() && open.manage }))
}

async fn update(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
    Json(draft): Json<Draft>,
) -> ApiResult<StatusCode> {
    let (schedule, rights) = open(&app, &caller, id).await?;
    allowed(rights.own)?;
    let Checked { days, next_at } = check(&draft)?;
    let plan = match draft.version {
        Some(version) => {
            let (workflow, _) = work_workflow(&app, &caller, schedule.workflow_id).await?;
            if workflow.version != version {
                return Err(ApiError::Outdated);
            }
            Some((version, ready_plan(&app, schedule.project_id, schedule.workflow_id).await?))
        }
        None => None,
    };
    let change = ScheduleDraft {
        task: draft.task.trim(),
        days: &days,
        time: &draft.time,
        time_zone: &draft.time_zone,
        // A paused one stays so.
        next_at: schedule.next_at.map(|_| next_at),
        plan,
    };
    app.store.update_schedule(id, change).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pause(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    allowed(open(&app, &caller, id).await?.1.stop)?;
    app.store.set_next(id, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn resume(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let (schedule, rights) = open(&app, &caller, id).await?;
    allowed(rights.own)?;
    app.store.set_next(id, schedule.next(Utc::now())).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Runs that it has started stay.
async fn remove(
    State(app): State<App>,
    Active(caller): Active,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    allowed(open(&app, &caller, id).await?.1.stop)?;
    app.store.delete_schedule(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether the user of the schedule may still do what its runs do in their name.
async fn still_works(app: &App, schedule: &Schedule) -> ApiResult<bool> {
    let Some(user) = app.store.user(schedule.user_id).await? else { return Ok(false) };
    if user.state != AccountState::Active {
        return Ok(false);
    }
    let caller = Caller { user, session: schedule.id, scope: None };
    match open_project(app, &caller, schedule.project_id).await {
        Ok(open) => Ok(open.work),
        Err(ApiError::NotFound) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Queues the runs that are due. However many times were missed while no server was there, it is one run.
pub async fn start_due(app: &App) -> ApiResult<()> {
    for schedule in app.store.due_schedules().await? {
        let next = schedule.next(Utc::now());
        let (next, problem) = if !still_works(app, &schedule).await? {
            (None, Some("rights"))
        } else if app.store.project_runners(schedule.project_id).await?.is_empty() {
            (next, Some("no_runner"))
        } else if app.store.is_busy(schedule.id).await? {
            (next, Some("busy"))
        } else {
            (next, None)
        };
        app.store.pass_schedule(&schedule, next, problem).await?;
    }
    Ok(())
}

pub async fn run(app: App) {
    let mut interval = tokio::time::interval(LOOK);
    loop {
        interval.tick().await;
        if let Err(error) = start_due(&app).await {
            tracing::warn!("could not start the workflows that are due: {error:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(days: &[u8], time: &str, zone: &str, now: &str) -> String {
        let now = now.parse().unwrap();
        next_time(days, clock(time).unwrap(), zone.parse().unwrap(), now).unwrap().to_rfc3339()
    }

    #[test]
    fn the_next_time_follows_the_clock_of_the_time_zone() {
        // A Friday.
        let now = "2027-01-01T06:00:00Z";
        assert_eq!(next(&[5], "07:30", "Europe/Berlin", now), "2027-01-01T06:30:00+00:00");
        assert_eq!(next(&[5], "07:00", "Europe/Berlin", now), "2027-01-08T06:00:00+00:00");
        assert_eq!(next(&[1, 2, 3, 4, 5], "06:59", "Europe/Berlin", now), "2027-01-04T05:59:00+00:00");
        // There it is still Thursday.
        assert_eq!(next(&[4], "23:00", "America/Los_Angeles", now), "2027-01-01T07:00:00+00:00");
        // In summer the clock is an hour ahead.
        assert_eq!(next(&[1], "07:30", "Europe/Berlin", "2027-07-03T00:00:00Z"), "2027-07-05T05:30:00+00:00");
    }

    #[test]
    fn times_that_clocks_skip_or_have_twice_come_once() {
        let skipped = next(&[7], "02:30", "Europe/Berlin", "2027-03-27T12:00:00Z");
        assert_eq!(skipped, "2027-03-28T01:30:00+00:00");
        let twice = next(&[7], "02:30", "Europe/Berlin", "2027-10-30T12:00:00Z");
        assert_eq!(twice, "2027-10-31T00:30:00+00:00");
        assert_eq!(next(&[7], "02:30", "Europe/Berlin", &twice), "2027-11-07T01:30:00+00:00");
    }

    #[test]
    fn a_time_has_two_digits_each() {
        assert!(clock("07:30").is_some());
        for wrong in ["7:30", "24:00", "07:60", "07:30:00", "", "ab:cd"] {
            assert!(clock(wrong).is_none(), "{wrong}");
        }
    }
}
