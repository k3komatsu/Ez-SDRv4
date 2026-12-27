//! The marks a `mark_artifact` reaction leaves (RS-30).

use super::{ArtifactMark, ArtifactRef};
use crate::event::EventKind;
use crate::time::TimePoint;

/// `mark_artifact` records the kind and time against every artifact open at that
/// moment, and those marks appear in the `ArtifactRef`.
///
/// Rule: RS-30.
pub fn mark_open_artifacts(open: &mut [ArtifactRef], kind: EventKind, time: TimePoint) {
    // Every artifact open at that moment, with no exception: MA-26 makes `partial`
    // the ordinary state of an artifact still open on an abort.
    for a in open.iter_mut() {
        a.marks.push(ArtifactMark { kind: kind.clone(), time, more: false });
    }
}
