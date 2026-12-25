//! The Session's log of Actions (RS-15).

use super::{LogEntry, Outcome, SessionAction};
use crate::hash::ContentHash;
#[cfg(feature = "testing")]
use crate::run::RunError;
use crate::time::TimePoint;

/// Every Action, admitted or not, in order (RS-15).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct SessionLog {
    entries: Vec<LogEntry>,
}

impl SessionLog {
    /// An empty log (RS-15).
    pub fn new() -> SessionLog {
        SessionLog::default()
    }

    /// Appends an entry with the next dense sequence number (RS-15).
    ///
    /// RS-15 logs every Action, admitted or not: a **rejected** Action still takes a
    /// number. An `Adopt`'s token is a shared secret, so its entry holds an empty one (RS-24).
    pub fn append(&mut self, time: TimePoint, mut action: SessionAction, waveform: Option<ContentHash>, outcome: Outcome) -> u32 {
        if let SessionAction::Adopt { token } = &mut action {
            token.clear();
        }
        let seq = self.entries.len() as u32;
        self.entries.push(LogEntry { seq, time, action, waveform, outcome });
        seq
    }

    /// Every entry, in order (RS-15).
    pub fn entries(&self) -> &[LogEntry] {
        &self.entries
    }

    /// The entries RS-20 re-applies: those that were admitted (RS-20).
    #[cfg(feature = "testing")]
    pub fn admitted(&self) -> impl Iterator<Item = &LogEntry> {
        self.entries.iter().filter(|e| matches!(e.outcome, Outcome::Admitted { .. }))
    }

    /// Replaying a Session means re-applying its admitted entries against the same
    /// BindingProfile. Re-applying against a profile with a different hash reports
    /// `ReplayDivergence` rather than proceeding (RS-20, Vision §3).
    #[cfg(feature = "testing")]
    pub fn check_replay_target(/* OV-23a: RS-20's session replay, not §6's Replay block */ &self, recorded: &ContentHash, target: &ContentHash) -> Result<(), RunError> {
        if recorded == target { Ok(()) } else { Err(RunError::ReplayDivergence { field: "binding.hash".to_owned() }) }
    }
}
