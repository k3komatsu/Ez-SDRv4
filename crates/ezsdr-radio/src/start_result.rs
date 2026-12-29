//! RM-44: the question `radio.report_start` and the state of each start that asked it.

use std::collections::BTreeMap;

use ezsdr_kernel::event::ActionId;
use ezsdr_kernel::spec::{Key, Scalar, Value};

use crate::payloads::StartOutcome;

/// The parameter a start asks with (RM-44).
pub const REPORT_START: &str = "radio.report_start";

/// RM-44: whether the params of a verb, or the metadata of a burst, ask what became of the start. The key is taken out, so the checks of the other params and marks do not see it.
pub fn take_report_start(params: &mut BTreeMap<Key, Value>) -> Result<bool, String> {
    match params.remove(&Key::parse(REPORT_START).expect("a declared Radio Model command parameter")) {
        None => Ok(false),
        Some(Value::Scalar(Scalar::Bool(asks))) => Ok(asks),
        Some(_) => Err("RM-44: radio.report_start must be a Bool: write true to be told what became of the start, or false, or leave it out".to_owned()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Received,
    Booked,
    InDoubt,
}

/// The starts that asked and are not answered (RM-44). Only [`AskedStarts::ask`] adds one, so a word about any other Action does nothing. A returned outcome is the Action's one answer, which the caller sends.
#[derive(Debug, Default)]
pub struct AskedStarts(BTreeMap<ActionId, State>);

impl AskedStarts {
    /// No start that asked waits for its answer.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether `action` asked and is not answered.
    pub fn asked(&self, action: ActionId) -> bool {
        self.0.contains_key(&action)
    }

    /// A start that asked was received.
    pub fn ask(&mut self, action: ActionId) {
        self.0.insert(action, State::Received);
    }

    /// A received start was booked.
    pub fn book(&mut self, action: ActionId) {
        if let Some(state @ State::Received) = self.0.get_mut(&action) {
            *state = State::Booked;
        }
    }

    /// From now on nobody knows whether anything of a booked start goes out.
    pub fn doubt(&mut self, action: ActionId) {
        if let Some(state @ State::Booked) = self.0.get_mut(&action) {
            *state = State::InDoubt;
        }
    }

    /// The start ended.
    #[must_use]
    pub fn end(&mut self, action: ActionId) -> Option<StartOutcome> {
        self.0.remove(&action).map(|state| match state {
            State::Received => StartOutcome::Refused,
            State::Booked => StartOutcome::NotStarted,
            State::InDoubt => StartOutcome::Uncertain,
        })
    }

    /// A booked start began; one only received stays.
    #[must_use]
    pub fn begin(&mut self, action: ActionId) -> Option<StartOutcome> {
        if *self.0.get(&action)? == State::Received {
            return None;
        }
        self.0.remove(&action);
        Some(StartOutcome::Started)
    }

    /// A received receive start is only planned, and nothing more follows; a booked one stays.
    #[must_use]
    pub fn plan(&mut self, action: ActionId) -> Option<StartOutcome> {
        if *self.0.get(&action)? != State::Received {
            return None;
        }
        self.0.remove(&action);
        Some(StartOutcome::Planned)
    }

    /// A start nothing booked ends with its receipt; a booked one stays.
    #[must_use]
    pub fn end_received(&mut self, action: ActionId) -> Option<StartOutcome> {
        match self.0.get(&action) {
            Some(State::Received) => self.end(action),
            _ => None,
        }
    }

    /// The booked and in-doubt starts.
    pub fn booked(&self) -> Vec<ActionId> {
        self.0.iter().filter(|(_, state)| **state != State::Received).map(|(action, _)| *action).collect()
    }

    /// The device is lost: takes every booked and in-doubt start, each to be answered `uncertain`. A received one stays with whoever is booking it.
    #[must_use]
    pub fn lose(&mut self) -> Vec<ActionId> {
        let taken = self.booked();
        for action in &taken {
            self.0.remove(action);
        }
        taken
    }
}
