//! One run from the claim until it is given back.
//!
//! The run goes by itself (`crate::run`). Beside it a loop brings the server what is new, renews the lease, and
//! carries questions and answers. Nothing here answers for the user.

use super::requests::{Answered, Claimed, Desk, Failure, Kind, Question, Wanted};
use super::{Place, Work};
use crate::run::{Agents, Kept, News, Run, question_id};
use crate::source::plan_of;
use anyhow::{Context, Result};
use chrono::Utc;
use persuader_agent::AgentEvent;
use persuader_client::Server;
use persuader_workflows::{RecordState, RunState};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::{Notify, watch};
use tokio::time::Instant;
use uuid::Uuid;

/// How often the lease is renewed, which also brings the answers of the user.
const RENEW: Duration = Duration::from_secs(5);
/// Changes that follow each other closely are sent together.
const GATHER: Duration = Duration::from_millis(500);
/// How long an agent waits for the user. Then the run pauses.
const PATIENCE: Duration = Duration::from_secs(24 * 60 * 60);

// Problems that the pages have words for.
const COST: &str = "cost";
const UNANSWERED: &str = "unanswered";

/// A step in a round.
type Key = (String, u32);

/// What the run has told.
#[derive(Default)]
struct Heard {
    /// Questions of the agents that work.
    permissions: Mutex<HashMap<Key, Vec<AgentEvent>>>,
    news: Notify,
}

impl Heard {
    fn hear(&self, news: News) {
        if let News::Activity { step, round, activity, .. } = news {
            let mut permissions = self.permissions.lock().unwrap_or_else(PoisonError::into_inner);
            let now = activity.map(|activity| activity.permissions().to_vec()).unwrap_or_default();
            let before = permissions.get(&(step.clone(), round)).map_or(0, Vec::len);
            // Most of the time an agent just writes on.
            if before == now.len() && now.is_empty() {
                return;
            }
            permissions.insert((step, round), now);
        }
        self.news.notify_one();
    }

    /// It has its answer.
    fn forget(&self, (key, number): &(Key, u64)) {
        let mut permissions = self.permissions.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(events) = permissions.get_mut(key) {
            events.retain(|event| question_id(event) != Some(*number));
        }
    }

    /// By step, round and the number that the agent gave them.
    fn open(&self) -> HashMap<(Key, u64), (Kind, Value)> {
        let permissions = self.permissions.lock().unwrap_or_else(PoisonError::into_inner);
        let all = permissions.iter().flat_map(|(key, events)| events.iter().map(move |event| (key, event)));
        all.filter_map(|(key, event)| {
            let question = match event {
                AgentEvent::Form { form, agent, .. } => (Kind::Form, json!({ "form": form, "agent": agent })),
                _ => (Kind::Permission, permission(event)),
            };
            Some(((key.clone(), question_id(event)?), question))
        })
        .collect()
    }
}

/// The question as the user sees it. "Always" would change the rules of the runner for everybody.
fn permission(event: &AgentEvent) -> Value {
    let mut question = json!(event);
    if let Some(question) = question.as_object_mut() {
        ["type", "id", "rule"].iter().for_each(|key| _ = question.remove(*key));
    }
    if let Some(options) = question["options"].as_array_mut() {
        options.retain(|option| {
            !["kind", "optionId"]
                .iter()
                .any(|key| option[*key].as_str().is_some_and(|it| it.ends_with("_always")))
        });
    }
    question
}

struct Asked {
    id: Uuid,
    /// Another agent may ask something else under the same number. A yes to one thing is none to another.
    question: (Kind, Value),
    since: Instant,
}

/// Why the loop ends.
enum End {
    /// The run came as far as it can, or was stopped.
    Rests,
    /// It goes on somewhere else; this runner has no say any more.
    Lost,
    /// The runner stops.
    Leaves,
    Problem(String),
}

struct Job<'a> {
    run: Arc<Run>,
    desk: Desk,
    heard: Arc<Heard>,
    max_cost: Option<f64>,
    lease: Duration,
    /// The revision that the server has.
    sent: i64,
    permissions: HashMap<(Key, u64), Asked>,
    approvals: HashSet<Key>,
    /// Answers that have arrived; the server can forget them once it has the run with them.
    answered: HashSet<Uuid>,
    /// When the server has answered last.
    reached: Instant,
    renewed: Instant,
    stopping: &'a mut watch::Receiver<bool>,
    place: Arc<dyn Place>,
    /// Whether the server knows the branch with the result.
    named: bool,
}

/// Why something that takes long did not end well.
enum Held {
    Lost,
    Failed(anyhow::Error),
}

/// Keeps the run while `work` takes its time, for example with Git. Answers and wishes of the user are heard later.
async fn hold<T>(desk: &Desk, work: impl Future<Output = Result<T>>) -> Result<T, Held> {
    let mut work = std::pin::pin!(work);
    loop {
        tokio::select! {
            done = &mut work => return done.map_err(Held::Failed),
            () = tokio::time::sleep(RENEW) => {
                if let Err(Failure::Lost) = desk.renew().await {
                    return Err(Held::Lost);
                }
            }
        }
    }
}

pub async fn work(work: Arc<dyn Work>, claimed: Claimed, mut stopping: watch::Receiver<bool>) {
    let id = claimed.id;
    let server = |claimed: &Claimed| Server::new(work.url().clone(), Some(claimed.token.clone()), None);
    let desk = Desk(server(&claimed));
    tracing::info!("run {id}: started for a user of project {}", claimed.project_id);
    let created = tokio::select! {
        created = hold(&desk, Arc::clone(&work).prepare(&claimed, server(&claimed))) => Some(created),
        () = async { _ = stopping.wait_for(|stop| *stop).await } => None,
    };
    let Some(created) = created else {
        work.clear(id);
        return give_back(id, &desk, None).await;
    };
    let place = match created {
        Ok(place) => place,
        Err(Held::Lost) => {
            tracing::warn!("run {id}: lost before it began");
            return work.clear(id);
        }
        Err(Held::Failed(error)) => {
            work.clear(id);
            // Another runner may have more luck, but not this one again and again.
            tracing::error!("run {id}: {error:#}");
            give_back(id, &desk, Some(&format!("{error:#}"))).await;
            return;
        }
    };
    let over = match begin(&*work, &claimed, &*place) {
        Ok((run, heard)) => {
            let job = Job {
                sent: claimed.revision,
                run,
                desk,
                heard,
                max_cost: work.max_cost(),
                lease: Duration::from_secs(claimed.lease_seconds),
                permissions: HashMap::new(),
                approvals: HashSet::new(),
                answered: HashSet::new(),
                reached: Instant::now(),
                renewed: Instant::now(),
                stopping: &mut stopping,
                place: Arc::clone(&place),
                named: claimed.branch.is_some(),
            };
            job.go(claimed.answers).await
        }
        Err(error) => {
            tracing::warn!("run {id}: {error:#}");
            give_back(id, &desk, Some(&format!("{error:#}"))).await;
            false
        }
    };
    place.leave(over);
}

/// The run as the server has it; it does not go yet.
fn begin(work: &dyn Work, claimed: &Claimed, place: &dyn Place) -> Result<(Arc<Run>, Arc<Heard>)> {
    let plan = plan_of(claimed.plan.clone(), claimed.workflow_id)?;
    plan.check()?;
    work.check(&plan)?;
    let models = plan.agents.values().filter_map(|agent| agent.definition.model.clone());
    let kept = Kept {
        id: claimed.id,
        server: work.url().clone(),
        user_id: claimed.user_id,
        user: claimed.user.clone(),
        project: Some(claimed.project_id),
        workflow: claimed.workflow_id,
        version: claimed.workflow_version,
        replaced: models.filter(|model| work.replaces(model)).collect(),
        plan,
        task: claimed.task.clone(),
        workspace: place.workspace(),
        folder: place.folder(),
        // Then each step is committed there.
        worktree: place.worktree(),
        // It rests until the answers are in.
        state: RunState::Paused,
        records: claimed.records.clone(),
        places: HashMap::new(),
        notes: HashMap::new(),
        revision: claimed.revision,
        sent: claimed.revision,
        started_at: claimed.started_at,
        updated_at: Utc::now(),
        problem: None,
    };
    let heard = Arc::new(Heard::default());
    let tell = {
        let heard = Arc::clone(&heard);
        Arc::new(move |news| heard.hear(news))
    };
    let agents = Arc::new(Agents(place.surroundings()));
    let run = Run::open(&place.runs(), place.worktrees(), kept, agents, tell)?;
    Ok((run.context("the run is open twice")?, heard))
}

/// Tries for a moment; otherwise the lease ends by itself.
async fn give_back(id: Uuid, desk: &Desk, problem: Option<&str>) {
    for attempt in 0..3 {
        match desk.release(problem).await {
            Ok(()) | Err(Failure::Lost) => return,
            Err(failure) => tracing::warn!("run {id}: could not be given back: {failure}"),
        }
        tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
    }
}

impl Job<'_> {
    /// Returns whether nobody will go on with the run.
    async fn go(mut self, answers: Vec<Answered>) -> bool {
        let id = self.run.id;
        self.take(answers);
        let end = match self.over_budget() {
            true => End::Problem(COST.into()),
            false => match self.run.resume() {
                Ok(()) => self.watch().await,
                Err(problem) => End::Problem(problem),
            },
        };
        // Whatever is left of the agents; does nothing to a run that has ended.
        if self.run.is_working() || !matches!(end, End::Rests) {
            let _ = self.run.pause().await;
        }
        let kept = self.run.kept();
        let (draft, problem) = match &end {
            End::Lost => {
                tracing::warn!("run {id}: lost; somebody else goes on with it");
                return false;
            }
            End::Rests => (kept.draft(), kept.problem.clone()),
            End::Problem(problem) => (kept.draft(), Some(problem.clone())),
            End::Leaves => {
                let mut draft = kept.draft();
                if kept.state == RunState::Paused {
                    draft["state"] = json!(RunState::Running);
                }
                (draft, None)
            }
        };
        if kept.revision > self.sent {
            // What the server hears is done has to be in the branch.
            match self.push().await {
                Ok(()) => {}
                Err(Held::Lost) => return false,
                Err(Held::Failed(error)) => {
                    let problem = format!("the result could not be pushed: {error:#}");
                    tracing::warn!("run {id}: {problem}");
                    give_back(id, &self.desk, Some(&problem)).await;
                    return false;
                }
            }
            match self.desk.save(&draft).await {
                Err(Failure::Lost) => return false,
                Err(failure) => tracing::warn!("run {id}: its end could not be saved: {failure}"),
                Ok(()) => {}
            }
        }
        tracing::info!("run {id}: {}", problem.as_deref().unwrap_or(draft["state"].as_str().unwrap_or("")));
        // The end of a run also ends its token.
        if !kept.state.is_over() {
            for answered in &self.answered {
                let _ = self.desk.drop_question(*answered).await;
            }
            give_back(id, &self.desk, problem.as_deref()).await;
        }
        kept.state.is_over()
    }

    fn over_budget(&self) -> bool {
        let spent: f64 = self.run.kept().records.iter().filter_map(|record| record.cost).sum();
        self.max_cost.is_some_and(|most| spent >= most)
    }

    async fn watch(&mut self) -> End {
        loop {
            // Before looking at the run, so that its last change is not missed.
            let rests = !self.run.is_working();
            match self.meet().await {
                Ok(None) if rests => return End::Rests,
                Ok(None) => self.reached = Instant::now(),
                Ok(Some(end)) => return end,
                Err(Failure::Lost) => return End::Lost,
                Err(Failure::Refused(message)) => return End::Problem(message),
                Err(Failure::Unreachable(error)) => {
                    tracing::warn!("run {}: {error:#}", self.run.id);
                    if self.reached.elapsed() > self.lease {
                        return End::Lost;
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            let stop = async {
                let _ = self.stopping.wait_for(|stop| *stop).await;
            };
            tokio::select! {
                () = stop => return End::Leaves,
                () = tokio::time::sleep_until(self.renewed + RENEW) => {}
                () = async {
                    self.heard.news.notified().await;
                    tokio::time::sleep(GATHER).await;
                } => {}
            }
        }
    }

    /// Brings the server what is new and hears what the user wants.
    async fn meet(&mut self) -> Result<Option<End>, Failure> {
        let kept = self.run.kept();
        if kept.revision > self.sent {
            match self.push().await {
                Ok(()) => {}
                Err(Held::Lost) => return Err(Failure::Lost),
                // The last try is at the end.
                Err(Held::Failed(error)) => return Ok(Some(End::Problem(format!("{error:#}")))),
            }
            self.desk.save(&kept.draft()).await?;
            self.sent = kept.revision;
            if kept.state.is_over() {
                return Ok(Some(End::Rests));
            }
        }
        // The server has the run with these answers now.
        for id in self.answered.clone() {
            self.desk.drop_question(id).await?;
            self.answered.remove(&id);
        }
        self.ask(&kept).await?;
        if self.over_budget() && self.run.is_working() {
            return Ok(Some(End::Problem(COST.into())));
        }
        if self.permissions.values().any(|asked| asked.since.elapsed() > PATIENCE) {
            return Ok(Some(End::Problem(UNANSWERED.into())));
        }
        if self.renewed.elapsed() >= RENEW {
            let renewed = self.desk.renew().await?;
            self.renewed = Instant::now();
            match renewed.wanted {
                Wanted::Run => self.take(renewed.answers),
                Wanted::Pause => _ = self.run.pause().await,
                Wanted::Cancel => _ = self.run.cancel().await,
            }
            if renewed.wanted != Wanted::Run {
                return Ok(Some(End::Rests));
            }
        }
        Ok(None)
    }

    /// Brings the commits of the steps to the branch of the run.
    async fn push(&mut self) -> Result<(), Held> {
        let place = &self.place;
        hold(&self.desk, async {
            let mut pushed = place.push().await;
            for wait in [1, 5] {
                if pushed.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(wait)).await;
                pushed = place.push().await;
            }
            pushed
        })
        .await?;
        if !self.named
            && let Some((repository, branch)) = place.branch()
        {
            match self.desk.name_branch(&repository, &branch).await {
                Ok(()) => self.named = true,
                Err(Failure::Lost) => return Err(Held::Lost),
                // The branch is there, so the work is not lost.
                Err(failure) => tracing::warn!("run {}: {failure}", self.run.id),
            }
        }
        Ok(())
    }

    async fn ask(&mut self, kept: &Kept) -> Result<(), Failure> {
        let open = self.heard.open();
        // The agent has ended meanwhile.
        let gone: Vec<_> = self
            .permissions
            .iter()
            .filter(|(key, asked)| open.get(*key) != Some(&asked.question))
            .map(|(key, _)| key.clone())
            .collect();
        for key in gone {
            self.desk.drop_question(self.permissions[&key].id).await?;
            self.permissions.remove(&key);
        }
        for (key, question) in open {
            if self.permissions.contains_key(&key) {
                continue;
            }
            let id = Uuid::new_v4();
            let (step, round) = key.0.clone();
            let (kind, asked) = question.clone();
            match self.desk.ask(&Question { id, kind, step, round, question: asked }).await {
                // A server that does not know forms yet. The agent goes on as if the user had closed it.
                Err(Failure::Refused(problem)) if kind == Kind::Form => {
                    tracing::warn!("run {}: the server does not take forms: {problem}", self.run.id);
                    self.heard.forget(&key);
                    let _ = self.run.fill(&key.0.0, key.0.1, key.1, None);
                    continue;
                }
                asked => asked?,
            }
            self.permissions.insert(key, Asked { id, question, since: Instant::now() });
        }
        for record in kept.records.iter().filter(|record| record.state == RecordState::Waiting) {
            let key = (record.step.clone(), record.round);
            if self.approvals.contains(&key) {
                continue;
            }
            // The server knows by step and round what an earlier runner has asked already.
            let (step, round) = key.clone();
            let question = json!({ "name": record.name, "message": record.message });
            self.desk
                .ask(&Question { id: Uuid::new_v4(), kind: Kind::Approval, step, round, question })
                .await?;
            self.approvals.insert(key);
        }
        Ok(())
    }

    /// Hands the answers of the user on.
    fn take(&mut self, answers: Vec<Answered>) {
        for Answered { id, kind, step, round, answer } in answers {
            if !self.answered.insert(id) {
                continue;
            }
            let given = match kind {
                Kind::Approval => {
                    let note = answer["note"].as_str().unwrap_or_default();
                    // Without a clear yes it is a no.
                    self.run.decide(&step, round, answer["approved"] == true, note)
                }
                Kind::Permission | Kind::Form => {
                    let open = self.heard.open();
                    let fits = |(key, asked): &(&(Key, u64), &Asked)| {
                        asked.id == id && open.get(*key) == Some(&asked.question)
                    };
                    match self.permissions.iter().find(fits).map(|(key, _)| key.clone()) {
                        Some(key) => {
                            self.permissions.remove(&key);
                            self.heard.forget(&key);
                            if kind == Kind::Form {
                                let values = Some(&answer["values"]).filter(|values| !values.is_null());
                                self.run.fill(&step, round, key.1, values)
                            } else {
                                self.run.answer(&step, round, key.1, answer["option"].as_str())
                            }
                        }
                        None => Err("nobody waits for the answer any more".into()),
                    }
                }
            };
            if let Err(problem) = given {
                tracing::warn!("run {}: an answer was left out: {problem}", self.run.id);
            }
        }
    }
}
