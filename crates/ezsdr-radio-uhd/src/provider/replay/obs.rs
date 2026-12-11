//! What a Replay repeat is observed to have played (UR-28d, 8c-2b-4): the headers the owner feeds the `BurstTracker` and the span they cover. Pure state, no device call. A header is fed only for a
//! span that the report stream vouches for (a clean poll at or after its end, F4), so none runs ahead of observed playback; the last one is cut at the observed end (the confirming UNDERFLOW) or, after
//! a loss, at the end of the last command handed over (Q10).
use std::collections::VecDeque;

/// One command of the stream (the first port given it) whose samples are not in a header yet: its first sample, its samples per channel and the root tick of its end.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Part {
    k: i64,
    len: u64,
    end_tick: i64,
}

/// A block header the owner feeds the tracker: first sample, samples per channel, and whether it opens the burst.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Header {
    pub k: i64,
    pub len: u32,
    pub sob: bool,
}

pub(super) struct Observed {
    parts: VecDeque<Part>,
    /// The first sample of the next command handed over.
    next_k: i64,
    /// The first sample not yet in a header.
    fed_k: i64,
    /// The commands handed over so far on the stream (the most any port has been given).
    count: u64,
    /// A header with `START_OF_BURST` was made: the tracker has a burst open until the owner stops it.
    pub opened: bool,
}

impl Observed {
    pub fn new(at_k: i64) -> Observed {
        Observed { parts: VecDeque::new(), next_k: at_k, fed_k: at_k, count: 0, opened: false }
    }

    /// How many commands of the stream have been handed over: the number a port is given with its own `leases`.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// The next command of the stream (the first handed to any port) of `len` samples per channel was handed over; `end_tick` is the root tick of its end.
    pub fn issued(&mut self, len: u64, end_tick: i64) {
        self.count += 1;
        self.parts.push_back(Part { k: self.next_k, len, end_tick });
        self.next_k = self.next_k.saturating_add(len as i64);
    }

    /// The first sample past everything handed over.
    pub fn handed_to(&self) -> i64 {
        self.next_k
    }

    /// The headers a poll that was clean up to `valid_until` vouches for: every command whose end is at or before it.
    pub fn due(&mut self, valid_until: Option<i64>) -> Vec<Header> {
        let mut out = Vec::new();
        while let (Some(part), Some(valid)) = (self.parts.front().copied(), valid_until) {
            if part.end_tick > valid || part.len == 0 {
                break;
            }
            self.parts.pop_front();
            self.push(&mut out, part.k, part.len);
            self.fed_k = part.k.saturating_add(part.len as i64);
        }
        out
    }

    /// The headers of the rest of the repeat, up to sample `end_k` (never past what was handed over): the commands not yet fed, the last cut at `end_k`; from `start_k` instead of the first
    /// sample not yet fed when nothing was fed (the error sample of a late repeat). Each header is at most one command, so none exceeds `u32`, whatever the repeat's length. Nothing when there is no
    /// sample to count.
    pub fn close(&mut self, start_k: Option<i64>, end_k: i64) -> Vec<Header> {
        let from = if self.opened { self.fed_k } else { start_k.map_or(self.fed_k, |k| k.max(self.fed_k)) };
        let to = end_k.min(self.next_k);
        let mut out = Vec::new();
        for part in std::mem::take(&mut self.parts) {
            let (lo, hi) = (part.k.max(from), part.k.saturating_add(part.len as i64).min(to));
            if hi > lo {
                self.push(&mut out, lo, (hi - lo) as u64);
            }
        }
        self.fed_k = self.fed_k.max(to);
        out
    }

    fn push(&mut self, out: &mut Vec<Header>, mut k: i64, mut len: u64) {
        while len > 0 {
            let part = len.min(u64::from(u32::MAX));
            out.push(Header { k, len: part as u32, sob: !self.opened });
            self.opened = true;
            k += part as i64;
            len -= part;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // rp2b_h03: the pure header rules.
    #[test]
    fn rp2b_h03_headers_follow_the_clean_span() {
        let mut o = Observed::new(1_000);
        o.issued(500, 1_500);
        o.issued(500, 2_000);
        assert!(o.due(None).is_empty(), "no clean poll, no header");
        assert!(o.due(Some(1_499)).is_empty(), "a poll before the command's end vouches for none of it");
        assert_eq!(o.due(Some(1_500)), [Header { k: 1_000, len: 500, sob: true }]);
        assert!(o.due(Some(1_500)).is_empty());
        assert_eq!(o.due(Some(9_999)), [Header { k: 1_500, len: 500, sob: false }]);
        // Closed at the observed end: the tail after the last header.
        o.issued(500, 2_500);
        assert_eq!(o.close(None, 2_300), [Header { k: 2_000, len: 300, sob: false }]);
    }

    #[test]
    fn rp2b_h03_a_repeat_stopped_inside_its_first_command_is_one_header() {
        let mut o = Observed::new(1_000);
        o.issued(500, 1_500);
        assert_eq!(o.close(None, 1_200), [Header { k: 1_000, len: 200, sob: true }]);
        // Past what was handed over nothing is counted; nothing observed counts nothing.
        let mut o = Observed::new(1_000);
        o.issued(500, 1_500);
        assert_eq!(o.close(None, 9_000).iter().map(|h| h.len).sum::<u32>(), 500);
        let mut o = Observed::new(1_000);
        o.issued(500, 1_500);
        assert!(o.close(Some(1_200), 1_200).is_empty(), "a span with no sample");
    }

    #[test]
    fn rp2b_h03_a_late_repeat_starts_at_its_error_sample() {
        let mut o = Observed::new(1_000);
        o.issued(500, 1_500);
        assert_eq!(o.close(Some(1_040), 1_300), [Header { k: 1_040, len: 260, sob: true }]);
    }

    // rp2b_h02: a repeat longer than u32 samples whose watch froze before it played (nothing was fed) is still all counted, one header per command.
    #[test]
    fn rp2b_h02_a_closing_span_over_u32_samples_is_all_counted() {
        let mut o = Observed::new(0);
        let per = 1_000_000_000u64;
        for i in 1..=6 {
            o.issued(per, i * per as i64);
        }
        let headers = o.close(None, 6 * per as i64);
        assert_eq!(headers.len(), 6);
        assert_eq!(headers.iter().map(|h| u64::from(h.len)).sum::<u64>(), 6 * per, "more than u32::MAX samples");
        assert!(headers[0].sob && headers[1..].iter().all(|h| !h.sob));
        assert!(headers.windows(2).all(|w| w[0].k + i64::from(w[0].len) == w[1].k), "contiguous");
        // One command over u32 is split, not lost.
        let mut o = Observed::new(0);
        o.issued(5_000_000_000, 5_000_000_000);
        assert_eq!(o.close(None, 5_000_000_000).iter().map(|h| u64::from(h.len)).sum::<u64>(), 5_000_000_000);
    }
}
