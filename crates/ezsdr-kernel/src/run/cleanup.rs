//! The seven cleanup steps run in order (RS-6…RS-10).

use std::sync::Arc;
use std::sync::mpsc;

use serde::{Deserialize, Serialize};

use super::{CleanupFailure, CleanupMode, CleanupStep, DEFAULT_CLEANUP_DEADLINE_MS};
use crate::module_api::ModuleError;
use crate::spec::Ident;

/// The seven steps in order (RS-6).
pub const CLEANUP_STEPS: [CleanupStep; 7] = [
    CleanupStep::FreezeDispatch,
    CleanupStep::StopProviders,
    CleanupStep::DrainAndStopConsumers,
    CleanupStep::RestoreBaseline,
    CleanupStep::FinaliseArtifacts,
    CleanupStep::FlushEvents,
    CleanupStep::WriteManifest,
];

/// What the coordinator asks of the Run's Modules during cleanup.
///
/// `&self` rather than `&mut self` because RS-8a abandons a step that exceeds its
/// deadline, and a wedged step must not hold the coordinator's only handle;
/// implementers use interior mutability.
///
/// Rule: RS-6, RS-8a.
pub trait CleanupOps: Send + Sync {
    /// Performs one step, on one fragment for the three per-fragment steps (RS-6).
    fn perform(&self, step: CleanupStep, fragment: Option<&Ident>, mode: CleanupMode) -> Result<(), ModuleError>;

    /// The deadline for a step, in milliseconds: the Provider's declared one where
    /// it has one and a Kernel default otherwise (RS-8a).
    fn deadline_millis(&self, _step: CleanupStep, _fragment: Option<&Ident>) -> u64 {
        DEFAULT_CLEANUP_DEADLINE_MS
    }
}

/// What cleanup recorded (RS-6, RS-8a, RS-10).
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CleanupOutcome {
    /// Every step and fragment that failed or timed out (RS-6, RS-8a).
    pub failures: Vec<CleanupFailure>,
    /// The mode each step actually ran under; an abort raised mid-cleanup
    /// escalates the remaining steps (RS-10).
    pub modes: Vec<(CleanupStep, CleanupMode)>,
}

/// Runs RS-6's seven steps.
///
/// `reverse_order` is the inverse of SB-39's arm order, and is used for the three
/// per-fragment steps. Every step is attempted even when an earlier one failed.
/// Each step runs under a deadline; one that exceeds it is abandoned, recorded as a
/// timeout, and the sequence continues — without that, a single wedged peripheral
/// stops cleanup before the Manifest step, so no Manifest is written for exactly the failure
/// that most needs recording.
///
/// ponytail: an abandoned step's thread is left running, because an in-process call
/// cannot be cancelled. MA-8's ceiling names the same limit and the upgrade is the
/// same: a worker thread with a join timeout, which is what this is.
///
/// Rule: RS-6, RS-7, RS-8, RS-8a, RS-9, RS-10.
pub fn run_cleanup(ops: Arc<dyn CleanupOps>, reverse_order: &[Ident], mode: CleanupMode, escalate: &dyn Fn() -> Option<CleanupMode>) -> CleanupOutcome {
    let mut out = CleanupOutcome::default();
    let mut mode = mode;
    for step in CLEANUP_STEPS {
        // RS-10: an abort raised while an orderly stop is in progress escalates the
        // remaining steps.
        if let Some(escalated) = escalate() {
            mode = escalated;
        }
        out.modes.push((step, mode));
        let targets: Vec<Option<Ident>> = if step.is_per_fragment() { reverse_order.iter().cloned().map(Some).collect() } else { vec![None] };
        for fragment in targets {
            let deadline = ops.deadline_millis(step, fragment.as_ref());
            match perform_with_deadline(&ops, step, fragment.clone(), mode, deadline) {
                Ok(()) => {}
                Err(Some(e)) => out.failures.push(CleanupFailure { step, fragment, reason: e.message, timed_out: false }),
                Err(None) => out.failures.push(CleanupFailure { step, fragment, reason: format!("RS-8a: abandoned after {deadline} ms"), timed_out: true }),
            }
        }
    }
    out
}

/// `Err(None)` means the step exceeded its deadline and was abandoned (RS-8a).
fn perform_with_deadline(ops: &Arc<dyn CleanupOps>, step: CleanupStep, fragment: Option<Ident>, mode: CleanupMode, deadline_ms: u64) -> Result<(), Option<ModuleError>> {
    let (tx, rx) = mpsc::channel();
    let ops = Arc::clone(ops);
    std::thread::spawn(move || {
        let r = ops.perform(step, fragment.as_ref(), mode);
        // Before the answer: a Run that has ended is then held by nobody here.
        drop(ops);
        let _ = tx.send(r);
    });
    match rx.recv_timeout(std::time::Duration::from_millis(deadline_ms)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(Some(e)),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(None),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(Some(ModuleError::rejected("RS-6: the cleanup step panicked".to_owned()))),
    }
}
