//! RM-44's judge (plan/maintenance/44-test-plan.md §3), included with `#[path]` by every rig that answers starts. It reads events only; a rig gives each start's facts from its script.

use std::collections::BTreeMap;

use ezsdr_kernel::event::{ActionId, Event, EventKind};
use ezsdr_radio::payloads::StartOutcome;

/// What the script knows of one start.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    /// It asked.
    pub asks: bool,
    /// Refused or dropped by its late policy at receipt.
    pub refused: bool,
    /// A receive start with `radio.rx.samples`, or one nothing reads.
    pub planned: bool,
    /// Nothing to receive: a stream that nothing reads or that has no channel.
    pub empty: bool,
    /// Its first hand-over was taken.
    pub taken: bool,
    /// Its hand-over failed.
    pub failed: bool,
    /// A loss found it booked.
    pub lost: bool,
    /// A `Stop` or the Run's end reached it.
    pub stopped: bool,
    /// Its own late policy dropped it.
    pub dropped: bool,
}

impl Facts {
    /// The answer the facts require: the first that holds.
    pub fn outcome(self) -> StartOutcome {
        match self {
            Facts { refused: true, .. } => StartOutcome::Refused,
            Facts { planned: true, .. } => StartOutcome::Planned,
            Facts { taken: true, .. } => StartOutcome::Started,
            Facts { failed: true, .. } | Facts { lost: true, .. } => StartOutcome::Uncertain,
            _ => StartOutcome::NotStarted,
        }
    }
}

/// One answer as delivered.
#[derive(Clone, Copy, Debug)]
pub struct Answer {
    /// Its index among the events.
    pub index: usize,
    /// What it says.
    pub outcome: StartOutcome,
    /// `at`, in root ticks.
    pub at: Option<i64>,
}

/// The index of the refusal of each Action, at most one.
pub fn refusals(events: &[Event]) -> BTreeMap<ActionId, usize> {
    let mut refusals = BTreeMap::new();
    for (index, event) in events.iter().enumerate().filter(|(_, event)| event.kind.as_str() == ezsdr_radio::kinds::COMMAND_REJECTED) {
        if let Some(action) = event.payload.get("action").and_then(serde_json::Value::as_u64) {
            assert!(refusals.insert(ActionId(action), index).is_none(), "Action {action} is refused twice: {events:#?}");
        }
    }
    refusals
}

/// The answer of each Action, at most one.
pub fn answers(events: &[Event]) -> BTreeMap<ActionId, Answer> {
    let mut answers = BTreeMap::new();
    for (index, event) in events.iter().enumerate().filter(|(_, event)| event.kind.as_str() == ezsdr_radio::kinds::START_RESULT) {
        let payload: ezsdr_radio::payloads::StartResultPayload = serde_json::from_value(event.payload.clone()).expect("RM-44's payload");
        let at = payload.at.map(|at| at.ticks_in(at.domain()).expect("an instant"));
        assert!(answers.insert(payload.action, Answer { index, outcome: payload.outcome, at }).is_none(), "{} is answered twice: {events:#?}", payload.action.0);
    }
    answers
}

/// J1, J2 and J4: every start that asked has its one expected answer, with `at` where one belongs, and no other Action has one; a refusal comes before the answer (only `planned`
/// may be followed by one); the `uncertain` of a loss follows `DEVICE_LOST` and has no refusal; nothing is `refused` or `not_started` without a cause, and a drop without a refusal
/// follows a `TIME_ERROR`. Returns the answers.
pub fn judge(events: &[Event], starts: &BTreeMap<ActionId, Facts>, context: &str) -> BTreeMap<ActionId, Answer> {
    let (refusals, answers) = (refusals(events), answers(events));
    let lost = events.iter().position(|event| event.kind.as_str() == EventKind::DEVICE_LOST);
    for action in answers.keys() {
        assert!(starts.get(action).is_some_and(|facts| facts.asks), "{context}: Action {} did not ask and is answered: {events:#?}", action.0);
    }
    for (action, facts) in starts.iter().filter(|(_, facts)| facts.asks) {
        let Some(answer) = answers.get(action) else { panic!("{context}: Action {} has no answer, {facts:?}: {events:#?}", action.0) };
        assert_eq!(answer.outcome, facts.outcome(), "{context}: Action {}, {facts:?}: {events:#?}", action.0);
        let timed = answer.outcome == StartOutcome::Started || (answer.outcome == StartOutcome::Planned && !facts.empty);
        assert_eq!(answer.at.is_some(), timed, "{context}: Action {}: `at`, {facts:?}: {events:#?}", action.0);
        let named = refusals.contains_key(action);
        if answer.outcome == StartOutcome::Refused {
            assert!(named || facts.dropped, "{context}: Action {} is refused without a refusal or a policy that dropped it: {events:#?}", action.0);
        }
        if answer.outcome == StartOutcome::NotStarted {
            assert!(named || facts.stopped || facts.dropped, "{context}: Action {} is not started and nothing ended it, {facts:?}: {events:#?}", action.0);
        }
        if facts.dropped && !named {
            // A `TIME_ERROR` names no Action: there are at least as many that tell a drop as drops answered so far.
            let told = events[..answer.index]
                .iter()
                .filter(|event| event.kind.as_str() == ezsdr_radio::kinds::TIME_ERROR && matches!(event.payload["outcome"].as_str(), Some("drop" | "plan_violation")))
                .count();
            let dropped = starts.iter().filter(|(by, facts)| facts.dropped && !refusals.contains_key(by) && answers.get(by).is_some_and(|other| other.index <= answer.index)).count();
            assert!(told >= dropped, "{context}: Action {} is dropped and not told late: {events:#?}", action.0);
        }
        if let Some(&refusal) = refusals.get(action) {
            assert!(answer.outcome != StartOutcome::Started, "{context}: Action {} is refused and started: {events:#?}", action.0);
            assert!(refusal < answer.index || answer.outcome == StartOutcome::Planned, "{context}: Action {}: the refusal comes first: {events:#?}", action.0);
        }
        if answer.outcome == StartOutcome::Uncertain && facts.lost {
            assert!(lost.is_some_and(|lost| lost < answer.index), "{context}: Action {}: DEVICE_LOST comes first: {events:#?}", action.0);
            assert!(!named || facts.failed, "{context}: Action {}: a loss refuses nothing it found booked: {events:#?}", action.0);
        }
    }
    answers
}
