//! The Run state machine and cleanup —
//! `04-run-and-session.md` RS-1…RS-11 (Vision §50, §53).

mod cleanup;
mod machine;

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::event::{EventKind, EventSource};
use crate::spec::Ident;
use crate::time::TimePoint;

#[cfg(feature = "testing")]
pub use cleanup::{CLEANUP_STEPS, CleanupOps, CleanupOutcome, run_cleanup};
#[cfg(not(feature = "testing"))]
pub(crate) use cleanup::{CleanupOps, run_cleanup};
#[cfg(feature = "testing")]
pub use machine::RunStateMachine;
#[cfg(not(feature = "testing"))]
pub(crate) use machine::RunStateMachine;

/// Whether a stop delivers the declared tail (RS-9).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum CleanupMode {
    /// The Provider delivers its declared tail (RS-9).
    Orderly,
    /// It does not (RS-9).
    Abort,
}

/// Which pipeline stage a Run was in when it failed (RS-3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Schema and semantic validation (SB-38).
    Validate,
    /// Plan construction (SB-39).
    Plan,
    /// Fragment preparation (SB-41).
    Prepare,
    /// Arming (SB-43).
    Arm,
    /// Running.
    Run,
}

/// Why a Run stopped (RS-3, RS-26, KC-36).
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StopCause {
    /// The client asked (RS-3).
    Client {},
    /// The client went away (spec 06 KC-36).
    ClientDisconnect {},
    /// The Policy table reacted to an event (RS-26).
    Policy {
        /// Which event kind triggered it.
        event: EventKind,
    },
    /// Something aborted the Run (RS-9).
    Abort {
        /// Why, uninterpreted.
        message: String,
    },
}

/// How a Run ended. There is no `Failed` **state**: a failure is a termination
/// reached through `Stopping`, because a Run that failed and was not cleaned up is
/// a transmitter nobody turned off.
///
/// Rule: RS-2, RS-3, decision R1.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Termination {
    /// It ran to completion.
    Completed {},
    /// It was stopped (RS-3, KC-36).
    Stopped {
        /// Why.
        cause: StopCause,
    },
    /// A stage failed (RS-3).
    Failed {
        /// Which one.
        stage: Stage,
        /// Why: a string beginning with the rule that refused (KC-7).
        reason: String,
    },
}

impl fmt::Display for StopCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StopCause::Client {} => f.write_str("by the client"),
            StopCause::ClientDisconnect {} => f.write_str("because the client disconnected"),
            StopCause::Policy { event } => write!(f, "by the policy on {event}"),
            StopCause::Abort { message } => write!(f, "by an abort: {message}"),
        }
    }
}

/// The end in words, the reason as written: a user reads it when the Run is gone.
impl fmt::Display for Termination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Termination::Completed {} => f.write_str("completed"),
            Termination::Stopped { cause } => write!(f, "stopped {cause}"),
            Termination::Failed { stage, reason } => write!(f, "failed at {stage:?}: {reason}"),
        }
    }
}

/// The eight states of a Run (RS-2).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunState {
    /// Nothing has happened yet.
    Created {},
    /// `validate()` passed (SB-38).
    Validated {},
    /// `plan()` passed (SB-39).
    Planned {},
    /// Every fragment prepared (SB-41).
    Prepared {},
    /// Everything armed (SB-43).
    Armed {},
    /// Live.
    Running {},
    /// Cleanup is under way (RS-6).
    Stopping {
        /// Whether the tail is delivered (RS-9).
        mode: CleanupMode,
    },
    /// Cleanup finished; a Manifest was written (RS-11).
    CleanedUp {
        /// How it ended (RS-3).
        termination: Termination,
    },
}

impl RunState {
    fn rank(&self) -> u8 {
        match self {
            RunState::Created {} => 0,
            RunState::Validated {} => 1,
            RunState::Planned {} => 2,
            RunState::Prepared {} => 3,
            RunState::Armed {} => 4,
            RunState::Running {} => 5,
            RunState::Stopping { .. } => 6,
            RunState::CleanedUp { .. } => 7,
        }
    }

    /// The legal transitions: forward through the first six, from any of those into
    /// `Stopping`, and from `Stopping` into `CleanedUp` (RS-2).
    pub fn can_move_to(&self, to: &RunState) -> bool {
        match (self, to) {
            (RunState::Stopping { .. }, RunState::CleanedUp { .. }) => true,
            (RunState::Stopping { .. } | RunState::CleanedUp { .. }, _) => false,
            (_, RunState::Stopping { .. }) => true,
            (_, RunState::CleanedUp { .. }) => false,
            (a, b) => b.rank() == a.rank() + 1,
        }
    }
}

/// Why a Run operation was refused (RS-18, RS-32, RS-39).
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RunError {
    /// An Action arrived while the Run was not `Running` (RS-18).
    RunNotRunning,
    /// The kind is not registered (RS-27, SB-18).
    UnknownEventKind {
        /// The kind named.
        kind: String,
    },
    /// The kind is already registered, which RS-27 refuses rather than overwriting
    /// a Vocabulary's declaration with another's (RS-27, SB-18).
    EventKindAlreadyRegistered {
        /// The kind named.
        kind: String,
    },
    /// A Module named an event source outside the source root its instance was given
    /// (KC-8, MA-5), or the Kernel's own source or RS-33's fallback from a Module,
    /// which no Module emits (RS-32, RS-33; pre-freeze item 3).
    EventSourceOutsideRoot {
        /// The source root the instance was given (KC-8).
        root: EventSource,
        /// The source that was named.
        source: EventSource,
    },
    /// A hot-path handle was not minted by this sink: another Run's or another view's
    /// handle, refused rather than counted (RS-32, MA-9; pre-freeze item 3).
    ForeignEventHandle,
    /// A Module wrote under another Module's namespace (RS-39).
    SectionNamespaceForbidden {
        /// The namespace it may write under.
        ns: String,
    },
    /// A hot-path payload exceeded [`crate::event::HOT_PAYLOAD_BYTES`] (RS-32).
    PayloadTooLarge,
    /// A transition RS-2 does not allow. Not in `04-run-and-session.md` §4's error
    /// list, which names no error for RS-2's own rule; recorded in
    /// `00-overview.md` §11.
    IllegalTransition {
        /// Where the Run was.
        from: RunState,
        /// Where it was asked to go.
        to: RunState,
    },
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunError::RunNotRunning => f.write_str("the Run is not Running"),
            RunError::UnknownEventKind { kind } => {
                write!(f, "event kind {kind:?} is not registered")
            }
            RunError::EventKindAlreadyRegistered { kind } => {
                write!(f, "event kind {kind:?} is already registered")
            }
            RunError::EventSourceOutsideRoot { root, source } => {
                write!(f, "event source {source} is outside this instance's root {root}")
            }
            RunError::ForeignEventHandle => f.write_str("the event handle was minted by another Run or another event sink"),
            RunError::SectionNamespaceForbidden { ns } => {
                write!(f, "a Module may write only under {ns:?}")
            }
            RunError::PayloadTooLarge => f.write_str("a hot-path payload is over 32 bytes"),
            RunError::IllegalTransition { from, to } => {
                write!(f, "illegal transition from {from:?} to {to:?}")
            }
        }
    }
}

impl std::error::Error for RunError {}

// ---------------------------------------------------------------- the host clock

/// The host's wall clock, injected so that tests can set it.
///
/// Rule: RS-5.
pub trait HostClock: Send + Sync {
    /// The UTC time, in nanoseconds since 1970, which is recorded beside every
    /// transition (RS-5).
    fn utc_nanos(&self) -> i64;
}

/// The real host clock (RS-5).
#[derive(Default)]
pub struct SystemHostClock;

impl SystemHostClock {
    /// The system's clock (RS-5).
    pub fn new() -> SystemHostClock {
        SystemHostClock
    }
}

impl HostClock for SystemHostClock {
    fn utc_nanos(&self) -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(0)
    }
}

// ---------------------------------------------------------------- cleanup

/// The seven ordered steps of RS-6, each named for what it does, not the unordered
/// list of Vision §53.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum CleanupStep {
    /// 1. Freeze dispatch and cancel every pending burst and timer. This precedes
    ///    stopping the Providers: a burst still queued when a transmitter stops will
    ///    reopen it on a device that honours timed commands (RS-7).
    FreezeDispatch,
    /// 2. Stop every Provider, in reverse dependency order (RS-8).
    StopProviders,
    /// 3. Drain the stepped instances under `orderly`, then stop every Executor and
    ///    Sink, in reverse dependency order (RS-8, RS-9).
    DrainAndStopConsumers,
    /// 4. Restore baseline state, in reverse dependency order (RS-8).
    RestoreBaseline,
    /// 5. Wait for the keeper to answer every waveform it was offered (RS-44d);
    ///    the Manifest's assembly records the marks on the artifacts after the
    ///    cut (RS-6, RS-30, KC-42).
    FinaliseArtifacts,
    /// 6. The cut: drain the event path, seal the delivery bound and read the
    ///    counters, then read the links' drop counts (RS-6, RS-34a, RS-35).
    FlushEvents,
    /// 7. Write the Manifest (RS-6, RS-11).
    WriteManifest,
}

impl CleanupStep {
    /// The three steps that run per fragment, in reverse dependency order: the
    /// device that was armed first is released last (RS-8).
    pub fn is_per_fragment(self) -> bool {
        matches!(self, CleanupStep::StopProviders | CleanupStep::DrainAndStopConsumers | CleanupStep::RestoreBaseline)
    }
}

/// A cleanup step that failed or timed out. Every step is attempted even when an
/// earlier one failed; each failure is recorded and the sequence continues (RS-6).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CleanupFailure {
    /// Which step (RS-6).
    pub step: CleanupStep,
    /// Which fragment, for a per-fragment step (RS-8).
    pub fragment: Option<Ident>,
    /// What happened (RS-6).
    pub reason: String,
    /// Whether it was abandoned on its deadline rather than returning an error
    /// (RS-8a).
    pub timed_out: bool,
}

/// The Kernel's default per-step cleanup deadline, used where a Provider declares
/// none (RS-8a).
pub const DEFAULT_CLEANUP_DEADLINE_MS: u64 = 5_000;

// ---------------------------------------------------------------- the state machine

/// One recorded transition, with its runtime instant and the host UTC time (RS-5).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TransitionRecord {
    /// The state entered (RS-2).
    pub state: RunState,
    /// When, in Run time; absent before an Authority exists (RS-5).
    pub at: Option<TimePoint>,
    /// When, in UTC nanoseconds (RS-5).
    pub host_utc_nanos: i64,
}
