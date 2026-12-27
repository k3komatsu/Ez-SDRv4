//! The Session's log of Actions (RS-15).

use super::{LogEntry, Outcome, SessionAction};
use crate::hash::ContentHash;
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
    /// number.
    pub fn append(&mut self, time: TimePoint, action: SessionAction, waveform: Option<ContentHash>, outcome: Outcome) -> u32 {
        let seq = self.entries.len() as u32;
        self.entries.push(LogEntry { seq, time, action, waveform, outcome });
        seq
    }

    /// Every entry, in order (RS-15).
    pub fn entries(&self) -> &[LogEntry] {
        &self.entries
    }
}
