//! RS-44d: the keep record, the Kernel's half of `policies.generated_waveforms: keep`. It decides which generated waveforms are kept
//! (dedup by hash, the count and byte caps, the first failure), hands each accepted one to the Assembly's keeper, waits in a stepped Run
//! for the keeper to catch up, and says at the Manifest's assembly which waveforms have a complete file. Its mutex is a leaf: nothing
//! else is locked while it is held, and the keeper's `offer` and the Executor's wait never run under it.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::contract::DataContractId;
use crate::hash::ContentHash;
use crate::manifest::ArtifactRef;
use crate::module_api::{GeneratedWaveform, KeepAnswers, KeptWaveform, WaveformKeeper};
use crate::run::{CleanupFailure, CleanupStep};
use crate::spec::{Ident, Namespace};

#[cfg(feature = "testing")]
use super::start_probe::{KeepReading, KeepWait};
use super::{GENERATED_IN_FLIGHT_BYTES, GENERATED_KEEP_BYTES, GENERATED_KEEP_COUNT, GENERATED_KEEP_UNWRITTEN_BYTES, GENERATED_KEEP_WAIT};

/// An accepted waveform, by its hash: one file per hash (RS-44d).
struct Entry {
    n: u64,
    size: u64,
    /// The admitted bursts that carry it, whether or not it was accepted before the stop.
    bursts: u64,
    file: Option<ArtifactRef>,
}

#[derive(Default)]
struct State {
    entries: BTreeMap<ContentHash, Entry>,
    /// The accepted waveforms' bytes, counted at acceptance (RS-44d).
    accepted_bytes: u64,
    /// The bytes offered to the keeper and not yet answered (D-a): in a device-paced Run charged with the acceptance.
    unwritten: u64,
    /// The waveforms offered and not yet answered.
    outstanding: u64,
    /// The stepped waveforms accepted whose hand-over has not decided yet: waiting, or not yet begun. `seal` counts them as unwritten.
    pending: u64,
    /// The accepted waveforms the hand-over did not offer: an end request, the close or the keeper's silence ended their wait (R-3, OQ1'; after an end request a stepped waveform is released, never offered).
    released: u64,
    /// Keeping has stopped for the rest of the Run: a cap, a failed write or the keeper's silence.
    stopped: bool,
    /// A stepped wait reached its bound: the keeper was silent, and no waveform is offered from then on (RS-44d).
    silent: bool,
    first_failure: Option<(u64, ContentHash, String)>,
    /// The Manifest's assembly has read the record; every later answer is refused (KC-44).
    closed: bool,
    /// An end request was made (RS-6): the stepped wait is over (R-3).
    ending: bool,
}

/// What the Manifest's assembly reads (RS-44c, RS-44d).
pub(super) struct Sealed {
    pub(super) kept: Vec<ArtifactRef>,
    pub(super) not_kept: u64,
    pub(super) failures: Vec<CleanupFailure>,
}

/// What admission accepted, for the hand-over after the admission lock is released.
pub(super) enum Pending {
    /// A device-paced Run: charged at acceptance, offered at once (R-2).
    Charged(KeptWaveform),
    /// A stepped Run: not charged until the offer, which waits for the keeper to catch up (D-a).
    Waiting { waveform: GeneratedWaveform },
}

#[cfg(feature = "testing")]
#[derive(Default)]
struct Hooks {
    hand_over: Option<Arc<dyn Fn() + Send + Sync>>,
    generated_wait: Option<Arc<dyn Fn() + Send + Sync>>,
    keep_wait: Option<Arc<dyn Fn(KeepWait) + Send + Sync>>,
    end_stored: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// The limits of generated waveforms (RS-44b, RS-44d): the Kernel's constants for every Run, and a test's lower values through `Assembly::set_generated_limits` (`testing` feature, which also re-exports this type).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GeneratedLimits {
    /// The in-flight bound, in bytes (RS-44b).
    pub in_flight_bytes: u64,
    /// The unwritten bound of the keeper, in bytes (RS-44d).
    pub keep_unwritten_bytes: u64,
    /// The bytes accepted for keeping (RS-44d).
    pub keep_bytes: u64,
    /// The waveforms accepted for keeping (RS-44d).
    pub keep_count: u64,
    /// The longest one stepped submission waits for the keeper (RS-44d).
    pub keep_wait: std::time::Duration,
}

impl Default for GeneratedLimits {
    fn default() -> GeneratedLimits {
        GeneratedLimits {
            in_flight_bytes: GENERATED_IN_FLIGHT_BYTES,
            keep_unwritten_bytes: GENERATED_KEEP_UNWRITTEN_BYTES,
            keep_bytes: GENERATED_KEEP_BYTES,
            keep_count: GENERATED_KEEP_COUNT,
            keep_wait: GENERATED_KEEP_WAIT,
        }
    }
}

pub(super) struct KeepRecord {
    state: Mutex<State>,
    changed: Condvar,
    pub(super) limits: GeneratedLimits,
    #[cfg(feature = "testing")]
    hooks: Mutex<Hooks>,
}

fn locked(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

impl KeepRecord {
    pub(super) fn new(limits: GeneratedLimits) -> KeepRecord {
        KeepRecord {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            limits,
            #[cfg(feature = "testing")]
            hooks: Mutex::new(Hooks::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        locked(&self.state)
    }

    /// RS-44d's acceptance of one admitted generated burst, called under the admission lock after the burst was dispatched. A waveform whose hash was accepted adds a burst to its entry; a
    /// stopped record accepts nothing; a cap stops it; otherwise the waveform is accepted. In a device-paced Run the acceptance is also the charge (R-2), so no stop test can pass between them.
    pub(super) fn accept(self: &Arc<Self>, device_paced: bool, waveform: &GeneratedWaveform, hash: ContentHash) -> Option<Pending> {
        let size = waveform.len() as u64;
        let mut state = self.lock();
        if let Some(entry) = state.entries.get_mut(&hash) {
            entry.bursts += 1;
            return None;
        }
        if state.stopped {
            return None;
        }
        if state.entries.len() as u64 == self.limits.keep_count
            || state.accepted_bytes + size > self.limits.keep_bytes
            || size > self.limits.keep_unwritten_bytes
            || (device_paced && state.unwritten + size > self.limits.keep_unwritten_bytes)
        {
            state.stopped = true;
            return None;
        }
        let n = state.entries.len() as u64;
        state.entries.insert(hash, Entry { n, size, bursts: 1, file: None });
        state.accepted_bytes += size;
        if !device_paced {
            state.pending += 1;
            return Some(Pending::Waiting { waveform: waveform.clone() });
        }
        state.unwritten += size;
        state.outstanding += 1;
        Some(Pending::Charged(KeptWaveform::new(waveform.clone(), self.clone())))
    }

    /// The hand-over, with no lock of the coordinator held: a device-paced waveform is offered at once. A stepped one is offered as soon as nothing is offered and unanswered or its own bytes fit, unless an
    /// end was requested: then it is released, fits or not, so what a Run keeps after its end never depends on when the writer answers (RS-42); otherwise it waits for the keeper, at most `keep_wait` (R-3, R-4, OQ1').
    pub(super) fn hand_over(self: &Arc<Self>, keeper: &Arc<dyn WaveformKeeper>, pending: Pending) {
        #[cfg(feature = "testing")]
        self.reach_hand_over();
        let kept = match pending {
            Pending::Charged(kept) => kept,
            Pending::Waiting { waveform } => {
                let size = waveform.len() as u64;
                // The wait ends when the waveform may be offered, an end request or the close arrives, or the keeper has been silent; the hook runs holding the mutex, right before each park.
                let (mut state, waited) = self
                    .changed
                    .wait_timeout_while(self.lock(), self.limits.keep_wait, |state| {
                        let waits = !self.may_offer(state, size) && !(state.ending || state.closed || state.silent);
                        #[cfg(feature = "testing")]
                        if waits {
                            self.reach_generated_wait();
                        }
                        waits
                    })
                    .unwrap_or_else(|e| e.into_inner());
                state.pending -= 1;
                if !self.may_offer(&state, size) {
                    state.released += 1;
                    if waited.timed_out() {
                        // The bound: a submission waited the bound for the keeper, so keeping stops for the Run and every other waiter is released (OQ1', as E-Q1 on hardware).
                        state.silent = true;
                        state.stopped = true;
                        self.changed.notify_all();
                    }
                    return;
                }
                state.unwritten += size;
                state.outstanding += 1;
                drop(state);
                KeptWaveform::new(waveform, self.clone())
            }
        };
        // Supplied code, with no lock held: a panic drops `kept`, which is a failed write.
        let _ = super::state::contain_all(|| keeper.offer(kept));
    }

    /// Whether a stepped waveform of `size` bytes may be offered now: no end was requested, the record is open and the keeper has not been silent, and nothing is offered and unanswered or its own bytes fit
    /// within the unwritten bound.
    fn may_offer(&self, state: &State, size: u64) -> bool {
        !state.ending && !state.closed && !state.silent && (state.unwritten == 0 || state.unwritten + size <= self.limits.keep_unwritten_bytes)
    }

    /// An end request was made: the stepped wait is over. Called by every path that sets the Run's end, after the end's lock is released; it takes only this mutex (R-3).
    pub(super) fn note_end(&self) {
        self.lock().ending = true;
        self.changed.notify_all();
    }

    /// RS-6 step 5: waits until the keeper has answered every offered waveform or the assembly closed the record. It has no deadline of its own: RS-8a's applies.
    pub(super) fn wait_answered(&self) {
        let mut state = self.lock();
        #[cfg(feature = "testing")]
        let mut parked = false;
        while state.outstanding > 0 && !state.closed {
            #[cfg(feature = "testing")]
            {
                parked = true;
                self.reach_keep_wait(KeepWait::Parking);
            }
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        drop(state);
        #[cfg(feature = "testing")]
        if parked {
            self.reach_keep_wait(KeepWait::Returned);
        }
    }

    /// The Manifest's assembly (KC-44): closes the record, so a later answer is refused and its file removed, then reads it. `kept` is the entries with a complete file in acceptance order;
    /// `not_kept` is the admitted bursts whose waveform has none (RS-44c).
    pub(super) fn seal(&self, admitted: u64) -> Sealed {
        let mut state = self.lock();
        state.closed = true;
        self.changed.notify_all();
        let mut files: Vec<(u64, u64, ArtifactRef)> = state.entries.values().filter_map(|entry| entry.file.clone().map(|file| (entry.n, entry.bursts, file))).collect();
        files.sort_by_key(|(n, _, _)| *n);
        let kept_bursts: u64 = files.iter().map(|(_, bursts, _)| bursts).sum();
        let mut failures = Vec::new();
        let step = CleanupStep::FinaliseArtifacts;
        if let Some((n, hash, reason)) = &state.first_failure {
            failures.push(CleanupFailure { step, fragment: None, reason: format!("RS-44d: generated_{n} ({hash}) was not written: {reason}"), timed_out: false });
        }
        if state.silent {
            failures.push(CleanupFailure {
                step,
                fragment: None,
                reason: format!("RS-44d: a submission waited {} ms for the keeper; keeping stopped", self.limits.keep_wait.as_millis()),
                timed_out: false,
            });
        }
        let unwritten = state.outstanding + state.released + state.pending;
        if unwritten > 0 {
            failures.push(CleanupFailure { step, fragment: None, reason: format!("RS-44d: {unwritten} kept waveforms were not written when the Manifest was assembled"), timed_out: false });
        }
        Sealed { kept: files.into_iter().map(|(_, _, file)| file).collect(), not_kept: admitted.saturating_sub(kept_bursts), failures }
    }

    /// One answer of the keeper: the waveform's bytes are no longer unwritten, and a waiter learns of it.
    fn answered(&self, state: &mut State, hash: &ContentHash) {
        let size = state.entries[hash].size;
        state.unwritten -= size;
        state.outstanding -= 1;
        self.changed.notify_all();
    }

    #[cfg(feature = "testing")]
    fn reach_hand_over(&self) {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).hand_over.clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    #[cfg(feature = "testing")]
    fn reach_generated_wait(&self) {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).generated_wait.clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    #[cfg(feature = "testing")]
    fn reach_keep_wait(&self, at: KeepWait) {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).keep_wait.clone();
        if let Some(hook) = hook {
            hook(at);
        }
    }

    /// Installs the hook the hand-over calls on its first act, with the admission lock released and no lock held (testing builds only).
    #[cfg(feature = "testing")]
    pub(super) fn set_hand_over_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        self.hooks.lock().unwrap_or_else(|e| e.into_inner()).hand_over = Some(hook);
    }

    /// Installs the hook the stepped wait calls before every park, holding this record's mutex (testing builds only).
    #[cfg(feature = "testing")]
    pub(super) fn set_generated_wait_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        self.hooks.lock().unwrap_or_else(|e| e.into_inner()).generated_wait = Some(hook);
    }

    /// Installs the hook an end's setter calls once the end is stored and before it tells this record (testing builds only).
    #[cfg(feature = "testing")]
    pub(super) fn set_end_stored_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        self.hooks.lock().unwrap_or_else(|e| e.into_inner()).end_stored = Some(hook);
    }

    /// Calls the hook of `set_end_stored_hook` (testing builds only).
    #[cfg(feature = "testing")]
    pub(super) fn reach_end_stored(&self) {
        let hook = self.hooks.lock().unwrap_or_else(|e| e.into_inner()).end_stored.clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Installs the hook step 5's wait calls (testing builds only).
    #[cfg(feature = "testing")]
    pub(super) fn set_keep_wait_hook(&self, hook: Arc<dyn Fn(KeepWait) + Send + Sync>) {
        self.hooks.lock().unwrap_or_else(|e| e.into_inner()).keep_wait = Some(hook);
    }

    /// Whether some thread holds the record's mutex, by a non-blocking `try_lock`; a thread that holds it sees itself (testing builds only).
    #[cfg(feature = "testing")]
    pub(super) fn is_held(&self) -> bool {
        matches!(self.state.try_lock(), Err(std::sync::TryLockError::WouldBlock))
    }

    /// The record's counters, taking its mutex: never from the stepped wait's hook, which holds it (testing builds only).
    #[cfg(feature = "testing")]
    pub(super) fn reading(&self) -> KeepReading {
        let state = self.lock();
        KeepReading { unwritten: state.unwritten, outstanding: state.outstanding, pending: state.pending, released: state.released, stopped: state.stopped, entries: state.entries.len() as u64 }
    }
}

impl KeepAnswers for KeepRecord {
    fn written(&self, hash: &ContentHash, uri: String) -> bool {
        let mut state = self.lock();
        if state.closed {
            return false;
        }
        let Some(entry) = state.entries.get_mut(hash) else {
            return false;
        };
        let id = Ident::parse(&format!("generated_{}", entry.n)).expect("generated_<n> is an identifier");
        let kind = Namespace::parse("ezsdr.generated").expect("a valid namespace");
        entry.file = Some(ArtifactRef {
            id,
            kind,
            uri,
            hash: Some(hash.clone()),
            size_bytes: entry.size,
            partial: false,
            marks: Vec::new(),
            continuity: Vec::new(),
            contract: Some(DataContractId::parse("ezsdr.stream.cf32").expect("a valid contract id")),
        });
        self.answered(&mut state, hash);
        true
    }

    fn failed(&self, hash: &ContentHash, reason: String) {
        let mut state = self.lock();
        if state.closed {
            return;
        }
        if let (None, Some(entry)) = (&state.first_failure, state.entries.get(hash)) {
            state.first_failure = Some((entry.n, hash.clone(), reason));
        }
        state.stopped = true;
        self.answered(&mut state, hash);
    }
}
