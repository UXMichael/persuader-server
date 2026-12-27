//! The method PM² of the European Commission as far as the server applies it: roles, the way of a programme or
//! project through its statuses and phases, documents, and which role may do what. No database here.
//!
//! Sources: PM² Portfolio Management Guide 1.5 (roles: chapter 4, statuses: appendix C), PM² Programme Management
//! Guide 1.0 (chapter 4, appendix C.1), PM² Methodology Guide 3.1 (chapters 3 and 4, appendix E.1) and PM²-Agile
//! Guide 3.0.1 (chapter 6, appendix B.2). Who writes and who approves a document follows their RASCI tables:
//! "responsible" and "supports" write, "accountable" approves. Where a committee is accountable, its chair approves.

use crate::store::word;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// What has roles and documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitKind {
    /// All portfolios together.
    Organisation,
    Portfolio,
    Programme,
    Project,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitRole {
    // Organisation
    /// Portfolio Directing Group, for programmes and projects the Appropriate Governance Body
    Pfdg,
    /// Portfolio Support Office
    Pfso,
    // Portfolio
    /// Portfolio Manager
    Pfm,
    /// Portfolio Steering Committee
    Pfsc,
    // Programme
    /// Programme Owner
    Pgo,
    /// Programme Business Manager
    Pgbm,
    /// Programme Manager
    Pgm,
    /// Further members of the Programme Steering Committee
    Pgsc,
    /// Programme Support Office
    Pgso,
    // Project
    /// Project Owner
    Po,
    /// Solution Provider
    Sp,
    /// Business Manager
    Bm,
    /// Project Manager
    Pm,
    /// Project Management Assistant
    Pma,
    /// Further members of the Project Steering Committee
    Psc,
    /// Business Implementation Group
    Big,
    /// User Representative
    Ur,
    /// Project Core Team
    Pct,
    /// Contractor's Project Manager
    Cpm,
    /// Project Support Team
    Pst,
    /// Project Support Office
    Pso,
    /// Project Quality Assurance
    Pqa,
    // Project, PM²-Agile
    /// Team Coordinator
    Teco,
    /// Product Owner
    Prow,
    /// Architecture Owner
    Arow,
    /// Agile Team Member
    Atem,
}
use UnitRole::*;

/// Where a programme or project is on its way through the portfolio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    // Candidates
    Identified,
    Evaluated,
    Prioritised,
    // Decided
    Approved,
    Running,
    Suspended,
    // Over
    Ended,
    Terminated,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Initiating,
    Planning,
    Executing,
    Closing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Evaluate,
    /// Also changes the priority later on.
    Prioritise,
    Approve,
    Reject,
    Start,
    /// Through the phase gate into the next phase.
    Advance,
    End,
    Suspend,
    Resume,
    Terminate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentState {
    Draft,
    /// Waits for the approval.
    Submitted,
    Approved,
    /// The accountable role has decided that the unit does not need it.
    Waived,
}

word!(UnitKind {
    Organisation => "organisation", Portfolio => "portfolio", Programme => "programme", Project => "project",
});
word!(UnitRole {
    Pfdg => "pfdg", Pfso => "pfso", Pfm => "pfm", Pfsc => "pfsc", Pgo => "pgo", Pgbm => "pgbm", Pgm => "pgm",
    Pgsc => "pgsc", Pgso => "pgso", Po => "po", Sp => "sp", Bm => "bm", Pm => "pm", Pma => "pma", Psc => "psc",
    Big => "big", Ur => "ur", Pct => "pct", Cpm => "cpm", Pst => "pst", Pso => "pso", Pqa => "pqa",
    Teco => "teco", Prow => "prow", Arow => "arow", Atem => "atem",
});
word!(Status {
    Identified => "identified", Evaluated => "evaluated", Prioritised => "prioritised", Approved => "approved",
    Running => "running", Suspended => "suspended", Ended => "ended", Terminated => "terminated",
    Rejected => "rejected",
});
word!(Phase {
    Initiating => "initiating", Planning => "planning", Executing => "executing", Closing => "closing",
});
word!(Step {
    Evaluate => "evaluate", Prioritise => "prioritise", Approve => "approve", Reject => "reject",
    Start => "start", Advance => "advance", End => "end", Suspend => "suspend", Resume => "resume",
    Terminate => "terminate",
});
word!(DocumentState {
    Draft => "draft", Submitted => "submitted", Approved => "approved", Waived => "waived",
});

impl UnitKind {
    /// In the order in which they are shown.
    pub fn roles(self) -> &'static [UnitRole] {
        match self {
            Self::Organisation => &[Pfdg, Pfso],
            Self::Portfolio => &[Pfm, Pfsc],
            Self::Programme => &[Pgo, Pgbm, Pgm, Pgsc, Pgso],
            Self::Project => {
                &[Po, Sp, Bm, Pm, Pma, Psc, Big, Ur, Pct, Cpm, Pst, Pso, Pqa, Teco, Prow, Arow, Atem]
            }
        }
    }

    /// Whether a unit of this kind can belong to one of the kind `parent`.
    pub fn fits_into(self, parent: Self) -> bool {
        matches!(
            (self, parent),
            (Self::Programme, Self::Portfolio) | (Self::Project, Self::Portfolio | Self::Programme)
        )
    }
}

impl UnitRole {
    /// Only one person at a time has it.
    pub fn is_single(self) -> bool {
        matches!(self, Pfm | Pgo | Pgm | Po | Sp | Bm | Pm | Teco | Prow | Arow)
    }
}

impl Status {
    /// Nothing happens to the unit any more.
    pub fn is_over(self) -> bool {
        matches!(self, Self::Ended | Self::Terminated | Self::Rejected)
    }

    pub fn is_candidate(self) -> bool {
        matches!(self, Self::Identified | Self::Evaluated | Self::Prioritised)
    }
}

/// Where a unit is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub status: Status,
    /// Of a suspended unit.
    pub before: Option<Status>,
    pub phase: Phase,
}

impl Step {
    pub const ALL: [Self; 10] = [
        Self::Evaluate,
        Self::Prioritise,
        Self::Approve,
        Self::Start,
        Self::Advance,
        Self::End,
        Self::Resume,
        Self::Suspend,
        Self::Reject,
        Self::Terminate,
    ];

    /// Where the step leads; None when it is not possible now.
    pub fn from(self, now: Progress) -> Option<Progress> {
        use Status::*;
        let to = |status| Some(Progress { status, before: None, ..now });
        match (self, now.status) {
            (Self::Evaluate, Identified) => to(Evaluated),
            (Self::Prioritise, Evaluated) => to(Prioritised),
            (Self::Prioritise, Prioritised | Approved | Running | Suspended) => Some(now),
            (Self::Approve, Prioritised) => to(Approved),
            (Self::Reject, Identified | Evaluated | Prioritised) => to(Rejected),
            (Self::Start, Approved) => to(Running),
            (Self::Advance, Running) => {
                let phase = match now.phase {
                    Phase::Initiating => Phase::Planning,
                    Phase::Planning => Phase::Executing,
                    Phase::Executing => Phase::Closing,
                    Phase::Closing => return None,
                };
                Some(Progress { phase, ..now })
            }
            (Self::End, Running) if now.phase == Phase::Closing => to(Ended),
            (Self::Suspend, Identified | Evaluated | Prioritised | Approved | Running) => {
                Some(Progress { status: Suspended, before: Some(now.status), ..now })
            }
            (Self::Resume, Suspended) => to(now.before.unwrap_or(Running)),
            (Self::Terminate, Approved | Running | Suspended) => to(Terminated),
            _ => None,
        }
    }

    /// The documents that have to be approved, or waived, before the step.
    pub fn requires(self, kind: UnitKind, phase: Phase) -> &'static [&'static str] {
        use UnitKind::{Programme, Project};
        match (self, kind, phase) {
            (Self::Approve, Project, _) => &["project_initiation_request"],
            (Self::Advance, Project, Phase::Initiating) => &["business_case", "project_charter"],
            (Self::Advance, Project, Phase::Planning) => &["project_handbook", "project_work_plan"],
            (Self::End, Project, _) => &["project_end_report"],
            (Self::Approve, Programme, _) => &["programme_initiation_request"],
            (Self::Advance, Programme, Phase::Initiating) => &["business_case", "programme_charter"],
            (Self::Advance, Programme, Phase::Planning) => &["programme_handbook", "programme_work_plan"],
            (Self::End, Programme, _) => &["programme_end_report"],
            _ => &[],
        }
    }

    /// A reason is needed, because others will ask for it.
    pub fn needs_note(self) -> bool {
        matches!(self, Self::Reject | Self::Suspend | Self::Terminate)
    }
}

/// What somebody is allowed to do with a unit: the roles they have in it and in everything above it. A role
/// exists at one kind of unit only, so it says by itself where it comes from.
#[derive(Debug, Clone, Copy)]
pub struct Position<'a> {
    pub admin: bool,
    pub roles: &'a HashSet<UnitRole>,
    pub kind: UnitKind,
    /// The kind of the unit above it.
    pub parent: Option<UnitKind>,
}

impl Position<'_> {
    fn has(&self, roles: &[UnitRole]) -> bool {
        self.admin || roles.iter().any(|role| self.roles.contains(role))
    }

    /// Decides whether the unit is wanted. In a programme that is its owner.
    fn governs(&self) -> bool {
        match self.parent {
            Some(UnitKind::Programme) => self.has(&[Pgo, Pfdg]),
            _ => self.has(&[Pfdg]),
        }
    }

    /// Manages the programme or portfolio that the unit is in, and so its place there.
    pub fn steers(&self) -> bool {
        self.governs()
            || match self.parent {
                Some(UnitKind::Programme) => self.has(&[Pgm, Pfm]),
                Some(_) => self.has(&[Pfm]),
                None => false,
            }
    }

    /// Changes the name, the description and what the unit belongs to. The leads of the teams may do that with
    /// their projects, too, which is not known here.
    pub fn manages(&self) -> bool {
        match self.kind {
            UnitKind::Organisation => self.admin,
            UnitKind::Portfolio => self.has(&[Pfdg, Pfm]),
            UnitKind::Programme => self.has(&[Pgo, Pgm]) || self.steers(),
            UnitKind::Project => self.has(&[Pm, Pma]),
        }
    }

    pub fn may(&self, step: Step) -> bool {
        // The owner chairs the steering committee, which opens the phase gates.
        let owns = match self.kind {
            UnitKind::Programme => self.has(&[Pgo]),
            _ => self.has(&[Po]),
        };
        match step {
            Step::Evaluate | Step::Prioritise => self.steers() || self.has(&[Pfso]),
            Step::Approve | Step::Reject => self.governs(),
            Step::Start => owns || self.manages() || self.steers(),
            Step::Advance | Step::End => owns || self.governs(),
            // Without a portfolio there may be nobody above the owner.
            Step::Suspend | Step::Resume | Step::Terminate => {
                self.governs() || (owns && self.parent.is_none())
            }
        }
    }

    /// Whether they choose who has the role. `manages` as the caller of a project knows it, with the leads.
    pub fn assigns(&self, role: UnitRole, manages: bool) -> bool {
        match (self.kind, role) {
            (UnitKind::Organisation, _) => self.admin,
            (UnitKind::Portfolio, Pfm) => self.has(&[Pfdg]),
            (UnitKind::Portfolio, _) => self.has(&[Pfdg, Pfm]),
            (UnitKind::Programme, Pgo) => self.steers(),
            (UnitKind::Programme, _) => self.manages(),
            // Whoever is checked at the phase gates does not choose who opens them.
            (UnitKind::Project, Po | Sp) => self.steers() || (self.parent.is_none() && manages),
            (UnitKind::Project, _) => manages || self.steers() || self.has(&[Po, Sp]),
        }
    }

    pub fn writes(&self, artefact: &Artefact, manages: bool) -> bool {
        let assists = [artefact.responsible, artefact.supports].iter().any(|roles| roles.contains(&Pm));
        manages
            || self.has(artefact.responsible)
            || self.has(artefact.supports)
            || (assists && self.has(&[Pma, Pst, Pso]))
    }

    pub fn approves(&self, artefact: &Artefact) -> bool {
        self.has(artefact.accountable)
    }
}

/// A document of PM².
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Artefact {
    #[serde(rename = "artefact")]
    pub id: &'static str,
    #[serde(skip)]
    pub kind: UnitKind,
    /// The phase it is written in; None when it accompanies the unit all the time.
    pub phase: Option<Phase>,
    pub responsible: &'static [UnitRole],
    #[serde(skip)]
    pub supports: &'static [UnitRole],
    pub accountable: &'static [UnitRole],
    /// A log, which is kept up and never approved.
    pub log: bool,
}

const fn artefact(
    kind: UnitKind,
    phase: Option<Phase>,
    id: &'static str,
    responsible: &'static [UnitRole],
    supports: &'static [UnitRole],
    accountable: &'static [UnitRole],
) -> Artefact {
    Artefact { id, kind, phase, responsible, supports, accountable, log: false }
}

const fn log(
    kind: UnitKind,
    id: &'static str,
    responsible: &'static [UnitRole],
    supports: &'static [UnitRole],
    accountable: &'static [UnitRole],
) -> Artefact {
    Artefact { id, kind, phase: None, responsible, supports, accountable, log: true }
}

pub const ARTEFACTS: &[Artefact] = {
    use Phase::*;
    use UnitKind::*;
    const PF: UnitKind = Portfolio;
    const PG: UnitKind = Programme;
    const PJ: UnitKind = Project;
    &[
        artefact(PF, None, "portfolio_handbook", &[Pfm], &[Pfso], &[Pfdg]),
        artefact(PF, None, "portfolio_stakeholder_matrix", &[Pfm], &[Pfso], &[Pfsc, Pfdg]),
        artefact(PF, None, "portfolio_communication_plan", &[Pfm], &[Pfso], &[Pfsc, Pfdg]),
        artefact(PF, None, "portfolio_analysis_report", &[Pfm], &[Pfso], &[Pfsc, Pfdg]),
        log(PF, "risk_log", &[Pfm], &[Pfso], &[Pfsc]),
        log(PF, "issue_log", &[Pfm], &[Pfso], &[Pfsc]),
        log(PF, "change_log", &[Pfm], &[Pfso], &[Pfsc]),
        // Programme
        artefact(PG, Some(Initiating), "programme_initiation_request", &[Pgbm], &[Pgo], &[Pgo]),
        artefact(PG, Some(Initiating), "business_case", &[Pgbm], &[Pgm], &[Pgo]),
        artefact(PG, Some(Initiating), "programme_charter", &[Pgm], &[Pgbm], &[Pgo]),
        artefact(PG, Some(Planning), "programme_handbook", &[Pgm], &[Pgbm, Pgso], &[Pgo]),
        artefact(PG, Some(Planning), "programme_work_plan", &[Pgm], &[Pgbm, Pgso], &[Pgo]),
        artefact(PG, Some(Planning), "programme_stakeholder_matrix", &[Pgm], &[Pgbm, Pgso], &[Pgo]),
        artefact(PG, Some(Planning), "programme_communication_plan", &[Pgm], &[Pgbm, Pgso], &[Pgo]),
        artefact(PG, Some(Planning), "business_implementation_plan", &[Pgbm], &[Pgm, Pgso], &[Pgo]),
        artefact(PG, Some(Executing), "programme_status_report", &[Pgm], &[Pgbm, Pgso], &[Pgo]),
        artefact(PG, Some(Closing), "programme_end_report", &[Pgm], &[Pgbm, Pgso], &[Pgo]),
        log(PG, "risk_log", &[Pgm], &[Pgbm, Pgso], &[Pgo]),
        log(PG, "issue_log", &[Pgm], &[Pgbm, Pgso], &[Pgo]),
        log(PG, "change_log", &[Pgm], &[Pgbm, Pgso], &[Pgo]),
        // Project
        artefact(PJ, Some(Initiating), "project_initiation_request", &[Bm], &[Po, Big], &[Po]),
        artefact(PJ, Some(Initiating), "business_case", &[Bm], &[Sp, Pm], &[Po]),
        artefact(PJ, Some(Initiating), "project_charter", &[Pm], &[Bm, Sp], &[Po]),
        artefact(PJ, Some(Planning), "project_handbook", &[Pm], &[Bm], &[Po]),
        artefact(PJ, Some(Planning), "project_work_plan", &[Pm], &[Bm, Pct], &[Po]),
        artefact(PJ, Some(Planning), "project_stakeholder_matrix", &[Pm], &[Bm], &[Po]),
        artefact(PJ, Some(Planning), "outsourcing_plan", &[Pm], &[Sp], &[Pfdg]),
        artefact(PJ, Some(Planning), "deliverables_acceptance_plan", &[Pm], &[Bm], &[Po]),
        artefact(PJ, Some(Planning), "transition_plan", &[Pm], &[], &[Po]),
        artefact(PJ, Some(Planning), "business_implementation_plan", &[Bm], &[Pm], &[Po]),
        artefact(PJ, Some(Planning), "requirements_management_plan", &[Pm], &[Pct], &[Po]),
        artefact(PJ, Some(Planning), "change_management_plan", &[Pm], &[], &[Po]),
        artefact(PJ, Some(Planning), "risk_management_plan", &[Pm], &[], &[Po]),
        artefact(PJ, Some(Planning), "issue_management_plan", &[Pm], &[], &[Po]),
        artefact(PJ, Some(Planning), "quality_management_plan", &[Pm], &[], &[Po]),
        artefact(PJ, Some(Planning), "communications_management_plan", &[Pm], &[Bm], &[Po]),
        artefact(PJ, Some(Executing), "project_report", &[Pm], &[Bm], &[Po]),
        artefact(PJ, Some(Closing), "project_end_report", &[Pm], &[Bm], &[Po]),
        // PM²-Agile
        artefact(PJ, Some(Initiating), "architecture_overview", &[Arow], &[Teco, Atem], &[Pm]),
        artefact(PJ, Some(Initiating), "operational_model", &[Arow], &[Teco, Atem], &[Pm]),
        artefact(PJ, Some(Planning), "development_handbook", &[Teco], &[Prow, Arow, Atem], &[Pm]),
        artefact(PJ, Some(Planning), "development_work_plan", &[Teco], &[Prow, Arow, Atem], &[Pm]),
        artefact(PJ, Some(Planning), "test_plan", &[Atem], &[Teco, Prow, Arow], &[Pm]),
        artefact(PJ, Some(Planning), "deployment_plan", &[Teco], &[Prow, Arow, Atem], &[Pm]),
        artefact(PJ, Some(Executing), "development_status_report", &[Teco], &[Atem], &[Pm]),
        log(PJ, "risk_log", &[Pm], &[Bm, Pct], &[Po]),
        log(PJ, "issue_log", &[Pm], &[Bm, Pct], &[Po]),
        log(PJ, "change_log", &[Pm], &[Bm, Pct], &[Po]),
    ]
};

/// The documents that a unit can have.
pub fn artefacts(kind: UnitKind) -> impl Iterator<Item = &'static Artefact> {
    ARTEFACTS.iter().filter(move |artefact| artefact.kind == kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Progress = Progress { status: Status::Identified, before: None, phase: Phase::Initiating };

    fn walk(steps: &[Step]) -> Option<Progress> {
        steps.iter().try_fold(START, |now, step| step.from(now))
    }

    #[test]
    fn a_project_goes_from_the_idea_to_its_end() {
        use Step::*;
        let whole = [Evaluate, Prioritise, Approve, Start, Advance, Advance, Advance, End];
        for length in 0..whole.len() {
            assert!(!walk(&whole[..length]).unwrap().status.is_over());
        }
        assert_eq!(walk(&whole).unwrap().status, Status::Ended);
        // Nothing is left out.
        for wrong in [&[Approve][..], &[Evaluate, Approve], &[Start], &[Advance], &whole[1..]] {
            assert_eq!(walk(wrong), None, "{wrong:?}");
        }
        assert_eq!(walk(&[&whole[..5], &[End]].concat()), None);
        for step in Step::ALL {
            assert_eq!(step.from(walk(&whole).unwrap()), None, "{step:?}");
        }
    }

    #[test]
    fn a_suspended_project_goes_on_where_it_was() {
        use Step::*;
        let running = walk(&[Evaluate, Prioritise, Approve, Start, Advance]).unwrap();
        let suspended = Suspend.from(running).unwrap();
        assert_eq!((suspended.status, Advance.from(suspended)), (Status::Suspended, None));
        // A new priority does not wake it up.
        assert_eq!(Resume.from(Prioritise.from(suspended).unwrap()), Some(running));
    }

    #[test]
    fn required_documents_exist_and_are_approved() {
        for kind in [UnitKind::Programme, UnitKind::Project] {
            for step in Step::ALL {
                for phase in [Phase::Initiating, Phase::Planning, Phase::Executing, Phase::Closing] {
                    for id in step.requires(kind, phase) {
                        assert!(artefacts(kind).any(|own| own.id == *id && !own.log), "{id}");
                    }
                }
            }
        }
    }

    #[test]
    fn documents_name_roles_that_are_there() {
        use UnitKind::*;
        for artefact in ARTEFACTS {
            let same = artefacts(artefact.kind).filter(|other| other.id == artefact.id);
            assert_eq!(same.count(), 1, "{}", artefact.id);
            let own = [artefact.responsible, artefact.supports, artefact.accountable].concat();
            for role in own {
                let known = artefact.kind.roles().contains(&role) || Organisation.roles().contains(&role);
                assert!(known, "{}: {role:?}", artefact.id);
            }
        }
    }

    #[test]
    fn whoever_does_the_work_does_not_approve_it() {
        let may = |roles: &[UnitRole], parent, step| {
            let roles = roles.iter().copied().collect();
            Position { admin: false, roles: &roles, kind: UnitKind::Project, parent }.may(step)
        };
        let portfolio = Some(UnitKind::Portfolio);
        let programme = Some(UnitKind::Programme);
        assert!(!may(&[Pm], portfolio, Step::Advance) && may(&[Po], portfolio, Step::Advance));
        assert!(may(&[Pfm], portfolio, Step::Prioritise) && !may(&[Pfm], portfolio, Step::Approve));
        assert!(may(&[Pfdg], portfolio, Step::Approve) && !may(&[Po], portfolio, Step::Approve));
        // Within a programme its owner decides, outside of a portfolio the project owner.
        assert!(may(&[Pgo], programme, Step::Approve) && !may(&[Pgm], programme, Step::Approve));
        assert!(!may(&[Po], portfolio, Step::Terminate) && may(&[Po], None, Step::Terminate));
    }

    #[test]
    fn a_manager_does_not_choose_the_owner_who_checks_them() {
        let assigns = |roles: &[UnitRole], parent, role, manages| {
            let roles = roles.iter().copied().collect();
            Position { admin: false, roles: &roles, kind: UnitKind::Project, parent }.assigns(role, manages)
        };
        let portfolio = Some(UnitKind::Portfolio);
        assert!(!assigns(&[Pm], portfolio, Po, true) && assigns(&[Pm], portfolio, Pct, true));
        assert!(assigns(&[Pfm], portfolio, Po, false) && assigns(&[], None, Po, true));
        assert!(!assigns(&[Pct], portfolio, Pct, false));
    }
}
