//! Why a run failed, in fixed categories (after NVIDIA NOCA's failure
//! triage), so replay labs and task runs can be compared over time. Every
//! failed run gets exactly one category; the list doesn't change between
//! labs, even where a category can't happen yet (Cube has no simulated
//! user in its live runs).
//!
//! Cube labels what only the harness knows (it stopped, the steps ran out,
//! the screen or app broke under it). The rest (whose fault a reported
//! failure was) is left `None` until someone reads the run.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    /// The model chose wrong: a bad target, a misread screen, a wrong plan,
    /// a false "done".
    AgentError,
    /// The run met the goal, or failed for a reason the check didn't
    /// allow, and the lab's check counted it wrong.
    GraderIssue,
    /// The goal allowed what the model did, or left out something only the
    /// user knew.
    TaskAmbiguity,
    /// A scripted answer or message (to `ask`, in a replayed conversation)
    /// misled the model or didn't fit what it asked.
    SimulatedUser,
    /// The world under test broke: capture, input, the app, the OS, the
    /// screen locked, a fixture.
    Environment,
    /// The run used its steps (task: `--steps`; a replay: its call budget)
    /// without finishing.
    StepBudget,
    /// Cube stopped the run itself: unusable model replies in a row, `done`
    /// refused too often, stuck with no one to ask.
    HarnessGaveUp,
}

impl Failure {
    /// In the order tallies list them.
    pub const ALL: [Self; 7] = [
        Self::AgentError,
        Self::GraderIssue,
        Self::TaskAmbiguity,
        Self::SimulatedUser,
        Self::Environment,
        Self::StepBudget,
        Self::HarnessGaveUp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::AgentError => "agent error",
            Self::GraderIssue => "grader issue",
            Self::TaskAmbiguity => "task ambiguity",
            Self::SimulatedUser => "simulated user",
            Self::Environment => "environment",
            Self::StepBudget => "step budget",
            Self::HarnessGaveUp => "harness gave up",
        }
    }
}

/// How a run ended, as Cube saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The model says the goal is met (task: `done` whose evidence passed
    /// the check; always-on: `end`). Whether it is, the lab's check decides.
    Finished,
    /// `None`: needs triage.
    Failed(Option<Failure>),
    /// The user stopped it. Not a failure, and not counted.
    Cancelled,
}

impl Outcome {
    pub fn describe(self) -> String {
        match self {
            Self::Finished => "finished".into(),
            Self::Failed(Some(f)) => format!("failed ({})", f.label()),
            Self::Failed(None) => "failed (not triaged)".into(),
            Self::Cancelled => "cancelled".into(),
        }
    }

    /// For the audit log and a run's `outcome.json`.
    pub fn json(self, why: &str) -> Value {
        let (outcome, failure) = match self {
            Self::Finished => ("finished", None),
            Self::Failed(f) => ("failed", f),
            Self::Cancelled => ("cancelled", None),
        };
        json!({"outcome": outcome, "failure": failure, "why": why})
    }
}

/// A graded run, for `tally`: passed, or failed with its category (`None`:
/// not triaged yet).
#[cfg_attr(not(test), allow(dead_code))] // replay probes are test modules (lab/README)
pub type Graded = Result<(), Option<Failure>>;

/// One line for a lab note, always in the same shape: "7/10 passed · agent
/// error 2 · step budget 1", categories in `Failure::ALL` order, those with
/// none left out, then any not triaged yet.
#[cfg_attr(not(test), allow(dead_code))]
pub fn tally(runs: &[Graded]) -> String {
    let passed = runs.iter().filter(|r| r.is_ok()).count();
    let mut parts = vec![format!("{passed}/{} passed", runs.len())];
    let count = |f: Option<Failure>| runs.iter().filter(|r| **r == Err(f)).count();
    for f in Failure::ALL {
        match count(Some(f)) {
            0 => {}
            n => parts.push(format!("{} {n}", f.label())),
        }
    }
    match count(None) {
        0 => {}
        n => parts.push(format!("not triaged {n}")),
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_are_fixed_and_named_once() {
        let keys: Vec<String> = Failure::ALL.iter().map(|f| serde_json::to_value(f).unwrap().as_str().unwrap().to_string()).collect();
        assert_eq!(keys, ["agent_error", "grader_issue", "task_ambiguity", "simulated_user", "environment", "step_budget", "harness_gave_up"]);
        for f in Failure::ALL {
            assert_eq!(serde_json::from_value::<Failure>(serde_json::to_value(f).unwrap()).unwrap(), f);
            assert_eq!(serde_json::to_value(f).unwrap().as_str().unwrap().replace('_', " "), f.label());
        }
    }

    #[test]
    fn tally_keeps_one_order() {
        use Failure::*;
        let runs = [Ok(()), Err(Some(StepBudget)), Ok(()), Err(Some(AgentError)), Err(None), Err(Some(AgentError))];
        assert_eq!(tally(&runs), "2/6 passed · agent error 2 · step budget 1 · not triaged 1");
        assert_eq!(tally(&[Ok(()), Ok(())]), "2/2 passed");
        assert_eq!(tally(&[]), "0/0 passed");
    }

    #[test]
    fn outcome_json() {
        assert_eq!(Outcome::Failed(Some(Failure::StepBudget)).json("15 steps"), json!({"outcome":"failed","failure":"step_budget","why":"15 steps"}));
        assert_eq!(Outcome::Failed(None).json("x")["failure"], Value::Null);
        assert_eq!(Outcome::Finished.describe(), "finished");
        assert_eq!(Outcome::Failed(Some(Failure::HarnessGaveUp)).describe(), "failed (harness gave up)");
    }
}
