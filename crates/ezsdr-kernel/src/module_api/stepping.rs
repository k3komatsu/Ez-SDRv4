//! The stepping loop (MA-30).

use super::{Executor, ModuleError, ModuleErrorKind, Provider, Role, STEP_ROUND_CAP, Sink, StepOutcome};
use crate::event::{EventSink, EventSource};
use crate::spec::Ident;
use crate::time::TimePoint;

/// One instance the coordinator steps, dispatched per role rather than through a
/// shared supertrait (MA-2, MA-30).
pub enum SteppedRef<'a> {
    /// A stepped Provider (MA-15).
    Provider(&'a mut dyn Provider),
    /// An Executor (MA-20).
    Executor(&'a mut dyn Executor),
    /// A Sink (MA-25).
    Sink(&'a mut dyn Sink),
}

impl SteppedRef<'_> {
    fn role(&self) -> Role {
        match self {
            SteppedRef::Provider(_) => Role::Provider,
            SteppedRef::Executor(_) => Role::Executor,
            SteppedRef::Sink(_) => Role::Sink,
        }
    }

    fn step(&mut self, until: TimePoint) -> Result<StepOutcome, ModuleError> {
        match self {
            SteppedRef::Provider(p) => p.step(until),
            SteppedRef::Executor(e) => e.step(until),
            SteppedRef::Sink(s) => s.step(until),
        }
    }
}

/// One entry of the coordinator's stepping table (MA-30).
pub struct SteppedInstance<'a> {
    /// The instance's name, which breaks ties within a role (MA-30).
    pub id: Ident,
    /// The instance itself (MA-30).
    pub inner: SteppedRef<'a>,
}

/// Steps every instance in a fixed order — role rank Provider before Executor
/// before Sink, then instance id — until no instance reports `progressed`.
///
/// The order is fixed by rule and not by registration, so determinism does not
/// depend on the order in which a runtime happened to assemble its Modules
/// (Vision §58 #3). Exceeding [`STEP_ROUND_CAP`] is `STEP_LIVELOCK`, which the
/// Policy table turns into an abort rather than a hang.
///
/// A step that fails takes its instance out of the rest of the round, and the
/// others go on to quiescence before the first error is returned: returning at
/// once would leave whatever sorts after the failed instance unstepped, so a
/// fragment's name would decide what a peer published before the failure
/// (Phase 4, KD-1).
///
/// Rule: MA-30.
pub fn step_until_quiescent(instances: &mut [SteppedInstance<'_>], until: TimePoint, events: &dyn EventSink) -> Result<usize, ModuleError> {
    instances.sort_by(|a, b| (a.inner.role().step_rank(), a.id.as_str()).cmp(&(b.inner.role().step_rank(), b.id.as_str())));
    let mut failed = vec![false; instances.len()];
    let mut first_error = None;
    for round in 1..=STEP_ROUND_CAP {
        let mut progressed = false;
        for (inst, failed) in instances.iter_mut().zip(failed.iter_mut()) {
            if *failed {
                continue;
            }
            match inst.inner.step(until) {
                Ok(outcome) => progressed |= outcome.progressed,
                Err(error) => {
                    *failed = true;
                    first_error.get_or_insert(error);
                }
            }
        }
        if !progressed {
            return match first_error {
                Some(error) => Err(error),
                None => Ok(round),
            };
        }
    }
    // The failure ends the Run: reporting the cap instead would record the Kernel's
    // own STEP_LIVELOCK as the cause and drop the Module's error, which returning at
    // once — before KD-1 — never did (Phase 4 Review, P1-1).
    if let Some(error) = first_error {
        return Err(error);
    }
    // RS-27 registers STEP_LIVELOCK as a kind the Kernel emits from "its own
    // stepping loop", and RS-28 gives it `abort` at `fatal`. Emitting it is what
    // puts it through RS-33's counters, and it is reacted to when drained (KC-31);
    // the returned error is what stops this loop.
    let kind = crate::event::EventKind::parse(crate::event::EventKind::STEP_LIVELOCK).expect("a Kernel kind is well formed");
    let _ = events.emit_control(crate::event::Event {
        source: EventSource::Kernel {},
        time: until,
        severity: crate::event::Severity::Fatal,
        kind,
        payload: serde_json::json!({ "rounds": STEP_ROUND_CAP }),
    });
    Err(ModuleError {
        kind: ModuleErrorKind::Internal,
        message: format!("MA-30: {} stepping rounds at one instant", STEP_ROUND_CAP),
        detail: serde_json::json!({ "event_kind": crate::event::EventKind::STEP_LIVELOCK }),
    })
}
