//! The Run's state and its transitions (RS-1…RS-5).

#[cfg(feature = "testing")]
use super::{CleanupMode, Termination};
use super::{HostClock, RunError, RunState, TransitionRecord};
use crate::time::TimePoint;

/// The Run's state and its recorded transitions. Every execution is a Run,
/// including an interactive Session (RS-1, Vision §50).
pub struct RunStateMachine {
    state: RunState,
    transitions: Vec<TransitionRecord>,
}

impl RunStateMachine {
    /// A Run in `Created`, with that transition recorded (RS-2, RS-5).
    pub fn new(clock: &dyn HostClock) -> RunStateMachine {
        RunStateMachine { state: RunState::Created {}, transitions: vec![TransitionRecord { state: RunState::Created {}, at: None, host_utc_nanos: clock.utc_nanos() }] }
    }

    /// Where the Run is (RS-2).
    pub fn state(&self) -> &RunState {
        &self.state
    }

    /// Every transition, in order; the sequence appears in the Manifest (RS-5).
    pub fn transitions(&self) -> &[TransitionRecord] {
        &self.transitions
    }

    /// Moves to `to`, recording it. An illegal transition is refused (RS-2, RS-5).
    #[cfg(feature = "testing")]
    pub fn move_to(&mut self, to: RunState, at: Option<TimePoint>, clock: &dyn HostClock) -> Result<(), RunError> {
        self.check_move(&to)?;
        self.record(to, at, clock.utc_nanos());
        Ok(())
    }

    /// `move_to` with the host UTC time already read, so that a caller holding a lock can take the clock first (KC-24a).
    pub(crate) fn move_to_at(&mut self, to: RunState, at: Option<TimePoint>, host_utc_nanos: i64) -> Result<(), RunError> {
        self.check_move(&to)?;
        self.record(to, at, host_utc_nanos);
        Ok(())
    }

    fn check_move(&self, to: &RunState) -> Result<(), RunError> {
        if !self.state.can_move_to(to) {
            return Err(RunError::IllegalTransition { from: self.state.clone(), to: to.clone() });
        }
        Ok(())
    }

    fn record(&mut self, to: RunState, at: Option<TimePoint>, host_utc_nanos: i64) {
        self.transitions.push(TransitionRecord { state: to.clone(), at, host_utc_nanos });
        self.state = to;
    }

    /// A failure at any stage moves the Run to `Stopping { abort }` with
    /// `Failed { stage, reason }`; a cancellation before `Running` moves it to
    /// `Stopping { orderly }` (RS-3).
    #[cfg(feature = "testing")]
    pub fn begin_stopping(&mut self, mode: CleanupMode, at: Option<TimePoint>, clock: &dyn HostClock) -> Result<(), RunError> {
        self.move_to(RunState::Stopping { mode }, at, clock)
    }

    /// Ends the Run. A Manifest is written for every Run that reaches `CleanedUp`,
    /// including one that failed at `validate` (RS-11).
    #[cfg(feature = "testing")]
    pub fn finish(&mut self, termination: Termination, at: Option<TimePoint>, clock: &dyn HostClock) -> Result<(), RunError> {
        self.move_to(RunState::CleanedUp { termination }, at, clock)
    }

    /// Refuses a structural change while the Run is `Running` (RS-4).
    #[cfg(feature = "testing")]
    pub fn check_structural_mutation(&self) -> Result<(), RunError> {
        if matches!(self.state, RunState::Running {}) {
            return Err(RunError::StructuralMutationForbidden);
        }
        Ok(())
    }

    /// Whether the Run has entered its ending: `Stopping` or `CleanedUp` (RS-2, RS-6).
    pub fn is_ending(&self) -> bool {
        matches!(self.state, RunState::Stopping { .. } | RunState::CleanedUp { .. })
    }

    /// Refuses an Action while the Run is not `Running` (RS-18).
    pub fn check_running(&self) -> Result<(), RunError> {
        if matches!(self.state, RunState::Running {}) { Ok(()) } else { Err(RunError::RunNotRunning) }
    }
}
