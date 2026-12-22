//! The receive Replay on the MockRadio (RM-40, MR-46): a segment is recorded as it is received, settled at its cut into a readout, and the readout delivers the recorded codes at the pace the
//! radio declares (`readout_ns`), one readout at a time in the order the segments were booked. The rules are `ezsdr_radio::replay`'s; this file holds the Mock's state and its wakes.

use super::*;
use ezsdr_radio::replay::{self, SegmentEnd};

/// One entry of the readout queue (RM-40): the readout of the segment booked as `order`, of stream `stream`, as the queue places it.
#[derive(Clone, Copy)]
struct Queued {
    order: u64,
    stream: usize,
    start: i64,
    end: i64,
}

impl MockRadio {
    /// Nanoseconds as root ticks, rounded up (MR-7).
    fn ns_ticks(&self, ns: i64) -> Result<i64, ModuleError> {
        time::ns_to_v(self.clocks.as_ref().expect("prepared clocks"), self.root.expect("prepared root"), ns).map_err(|error| self.reject(format!("MR-46: {error}")))
    }

    /// RM-40: `w_r` at `ratio` root ticks a sample: one packet of the Replay's path and the delivery allowance, at most the receive wait's cap.
    fn rx_replay_w(&self, ratio: Rational) -> Result<i64, ModuleError> {
        Ok(replay::rx_window_ticks(self.profile.rx_replay_spp(), ratio, self.ns_ticks(self.profile.delivery_allowance_ns())?, self.ns_ticks(x3xx::RX_WAIT_MAX_NS)?))
    }

    /// RM-40: the root tick of sample `k` of a segment at `origin`.
    fn rx_replay_at(&self, origin: i64, ratio: Rational, k: i64) -> Result<i64, ModuleError> {
        time::v_of(origin, ratio, k).ok_or_else(|| self.reject("MR-12: receive cut overflow"))
    }

    /// MR-46: records the codes of the block `[first, stop)` of stream `k`'s running segment: the same codes a host receive publishes (MR-35), kept for the readout.
    pub(super) fn record_rx(&mut self, k: usize, first: i64, stop: i64, channels: u16) -> Result<(), ModuleError> {
        let codes = self.rx_code(k, first, stop, channels)?;
        let rx = self.rx[k].running.as_mut().expect("a receive stream records");
        for (channel, kept) in rx.code.iter_mut().enumerate() {
            kept.extend((0..codes.len).map(|index| codes.at(channel, index)));
        }
        rx.cuts.push(stop);
        rx.next = stop;
        rx.planned = None;
        Ok(())
    }

    /// MR-46: the recorded codes of `[first, stop)`, channel after channel, of the segment stream `k` is reading out; none on a radio that is not a receive Replay.
    pub(super) fn readout_codes(&self, k: usize, first: i64, stop: i64) -> Option<Codes> {
        // A receive Replay radio publishes only readout blocks, with the readout's segment swapped into `running` (`with_readout`).
        self.profile.rx_replay()?;
        let rx = self.rx[k].running.as_ref()?;
        let received = rx.code.iter().flat_map(|kept| kept[first as usize..stop as usize].iter().copied()).collect();
        Some(Codes { received: Some(received), ramp: false, first, len: (stop - first) as usize })
    }

    /// MR-21, MR-46: the instant of the earliest fault that cuts stream `k`'s record: an overrun that stops it (a fault names no stream; it is the lowest-numbered one still recording) or a device
    /// loss, so what was recorded up to the loss does not depend on the block lengths (MR-20).
    pub(super) fn rx_replay_fault_tick(&self, k: usize) -> Option<i64> {
        let hits = |index: usize| self.faulted_rx_stream(index).ok().flatten() == Some(k);
        self.faults
            .iter()
            .enumerate()
            .filter(|(index, fault)| fault.fires() && (fault.entry.fault == FaultKind::DeviceLost || fault.entry.fault == FaultKind::RxOverflow && hits(*index)))
            .map(|(_, fault)| fault.tick)
            .min()
    }

    /// MR-21, MR-22, MR-46: an overrun or a sequence error at `f` on receive Replay stream `k`, which is recording. An overrun stops the record at `k_f` for good, and the row's `lost` is what the
    /// segment's limit less the guaranteed end it leaves (RM-40); a record has no sequence, so the other fault is applied to nothing.
    pub(super) fn apply_replay_fault(&mut self, k: usize, index: usize) -> Result<(), ModuleError> {
        if self.faults[index].entry.fault != FaultKind::RxOverflow {
            self.record_fault(index, 0);
            return Ok(());
        }
        let align = self.profile.rx_replay().expect("a receive Replay radio").record_align_samples;
        let (f, rx) = (self.faults[index].tick, self.rx[k].running.as_mut().expect("a recording stream"));
        let (origin, ratio, next, limit) = (rx.origin, rx.ratio, rx.next, rx.limit);
        let kf = time::k_at_or_after(origin, ratio, f).unwrap_or(next).max(next).min(limit);
        rx.recorded_to = Some(kf);
        rx.planned = None;
        let lost = limit - replay::guaranteed_end(0, replay::overrun_words(0, kf as u64, align), limit as u64, true, align) as i64;
        self.faults[index].applied = true;
        self.record_fault(index, lost as u64);
        Ok(())
    }

    /// MR-46, RM-40: the segment of stream `k` whose cut has taken effect at `cut` is settled: its row is written, and unless the device is lost its words, its guaranteed end and the intervals
    /// of the cut make its readout, which waits `2 · w_r` for the radio to go quiet and its place in the queue.
    pub(super) fn rx_replay_settle(&mut self, k: usize, cut: i64) -> Result<(), ModuleError> {
        let terms = self.profile.rx_replay().expect("a receive Replay radio");
        self.count_rx_stop();
        let root = self.root.expect("prepared root");
        let (origin, ratio, channels, by, row) = self.rx[k].running.as_ref().map(|rx| (rx.origin, rx.ratio, rx.channels, rx.by, rx.row)).expect("a receive stream");
        let at = self.rx_replay_at(origin, ratio, cut)?;
        let pending_row = self.rx[k].running.as_mut().and_then(|rx| rx.pending_row.take());
        if let Some(mut row) = pending_row {
            row["ended_at"] = serde_json::to_value(TimePoint::new(root, at)).expect("segment end time");
            let kept = self.push_segment_row(Direction::Rx, k, row);
            if let Some(rx) = self.rx[k].running.as_mut() {
                rx.row = kept;
            }
        } else {
            self.end_layout_segment(Direction::Rx, k, origin, by, at, row);
        }
        let rx = self.rx[k].running.as_mut().expect("a receive stream");
        rx.ended = true;
        let (limit, align) = (rx.limit as u64, terms.record_align_samples);
        // An overrun stopped the record at `k_f`; a record that stopped short of its cut for another reason (a stage failed, MR-44) is a Stop at what it recorded.
        let (c_tail, words, overrun) = match rx.recorded_to {
            Some(kf) => (cut, replay::overrun_words(0, kf as u64, align), true),
            // shortcut: a record a stage failure stopped short of its cut (MR-44) reports neither the unrecorded `[next, c)` as unread nor as overflow (S32), upgrade if the owner wants that tail counted.
            None => (rx.next.min(cut), replay::stop_words(0, rx.next.min(cut) as u64, limit, align), false),
        };
        let g = replay::guaranteed_end(0, words, limit, overrun, align) as i64;
        let ports = channels.count() as usize;
        let intervals = replay::intervals(&vec![0; ports], &vec![g; ports], c_tail, 0);
        let (a, b) = (intervals.a, intervals.b);
        let common = a.max(b);
        let (mut blocks, mut first) = (Vec::new(), 0);
        for &end in &rx.cuts {
            let (from, to) = (first.max(a), end.min(b));
            if to > from {
                blocks.push((from, to));
            }
            first = end;
        }
        (rx.next, rx.undelivered, rx.planned, rx.flags, rx.lost, rx.cuts) = (a, a, None, BlockFlags::NONE, None, Vec::new());
        self.add_stat("rx_record_samples", (common - a) as u64);
        if self.losing {
            // MR-20: a lost device delivers nothing more.
            return Ok(());
        }
        // The readout takes the segment: the stream's next one begins in `running` whatever this one still owes.
        let rx = self.rx[k].running.take().expect("a receive stream");
        let w = self.rx_replay_w(ratio)?;
        let dur = self.ns_ticks(replay::readout_ns(&terms, (common - a) as u64 * u64::from(channels.count()) * 4))?;
        let ready = at.saturating_add(w.saturating_mul(2));
        self.rx[k].readouts.push_back(Readout { rx: Some(rx), g, ports, a, c: cut, c_tail, ready, dur, blocks, sent: 0 });
        // The readouts of a stream queue in the order the segments were booked, and only the first is delivered.
        debug_assert!(self.rx[k].readouts.iter().map(|readout| readout.rx.as_ref().map(|rx| rx.by)).is_sorted(), "a stream's readouts are in booking order");
        Ok(())
    }

    /// RM-40: a segment booked or recorded, as a booking of the queue: it is ready `2 · w_r` after its cut and takes the readout of `cut` samples at most.
    fn rx_replay_booking(&self, terms: &x3xx::ReplayRxTerms, origin: i64, ratio: Rational, channels: u32, by: Option<u64>, cut: i64) -> Result<replay::Readout, ModuleError> {
        let at = self.rx_replay_at(origin, ratio, cut)?;
        let ready = at.saturating_add(self.rx_replay_w(ratio)?.saturating_mul(2));
        Ok(replay::Readout { order: by.unwrap_or(0), ready, dur: self.ns_ticks(replay::readout_ns(terms, cut as u64 * u64::from(channels) * 4))? })
    }

    /// RM-40: the radio's readout queue as it stands: each stream's settled readout (a started one at its start), its recording segment at the cut the plan gives it so far, and every segment its plan
    /// has booked and not begun, served one at a time in the order the `start_rx` arrived, after the last readout that finished. A segment is in the queue once, as the most real thing it is.
    fn rx_readout_queue(&self) -> Result<Vec<Queued>, ModuleError> {
        let Some(terms) = self.profile.rx_replay() else { return Ok(Vec::new()) };
        let mut booked: Vec<(replay::Readout, usize)> = Vec::new();
        // RM-40: what had not started when a booking was released does not start before it.
        let floor = self.readout_floor.unwrap_or(i64::MIN);
        // A readout that has started is at its kept start, whatever it is now (settled, recording or booked).
        let floored = |mut booking: replay::Readout| {
            booking.ready = self.readout_starts.get(&booking.order).copied().unwrap_or_else(|| booking.ready.max(floor));
            booking
        };
        for (k, stream) in self.rx.iter().enumerate() {
            for readout in &stream.readouts {
                let order = readout.rx.as_ref().and_then(|rx| rx.by).unwrap_or(0);
                booked.push((replay::Readout { order, ready: self.readout_starts.get(&order).copied().unwrap_or_else(|| readout.ready.max(floor)), dur: readout.dur }, k));
            }
            if let Some(rx) = stream.running.as_ref().filter(|rx| !rx.ended) {
                if let Some(cut) = self.rx_cut(k).filter(|cut| *cut > 0) {
                    booked.push((floored(self.rx_replay_booking(&terms, rx.origin, rx.ratio, rx.channels.count(), rx.by, cut)?), k));
                }
            }
            if let (true, Some(line)) = (stream.linked(), self.lines.line(Self::rx_key(k))) {
                for segment in line.plan.iter().filter(|segment| segment.origin >= stream.from) {
                    if let Some(cut) = segment.cut.filter(|cut| *cut > 0) {
                        booked.push((floored(self.rx_replay_booking(&terms, segment.origin, segment.config.ratio, segment.config.channels.count(), segment.by, cut)?), k));
                    }
                }
            }
        }
        // The schedule serves the bookings sorted by order (stable), so it lines up with them one for one.
        booked.sort_by_key(|(booking, _)| booking.order);
        let inputs: Vec<replay::Readout> = booked.iter().map(|(booking, _)| *booking).collect();
        Ok(replay::readout_schedule(self.readout_free_at, &inputs).into_iter().zip(booked).map(|((order, start, end), (_, stream))| Queued { order, stream, start, end }).collect())
    }

    /// RM-40: the instant a `start_rx` of stream `k` received at `now` is ready: `now`, or `w_r` after the stream's last readout on the queue (or finished) ends.
    pub(super) fn rx_replay_ready(&self, k: usize, now: i64) -> Result<i64, ModuleError> {
        let Some(line) = self.lines.line(Self::rx_key(k)) else { return Ok(now) };
        let queue = self.rx_readout_queue()?;
        let last_end = queue.iter().filter(|queued| queued.stream == k).max_by_key(|queued| queued.order).map(|queued| queued.end).or(self.rx[k].last_readout_end);
        // shortcut: the sweep after a readout is `w_r` (R5), as after an overrun, where R9 swept twice and `2 · w_r` may be the truth; RX-4's Fake measures it and decides the factor here.
        Ok(replay::rx_ready(now, last_end, self.rx_replay_w(line.stream.config.ratio)?))
    }

    /// MR-46: the next readout block due on the radio: `(its instant, its stream, the readout's start)`. A readout starts where the queue puts it, or where it started; its block `j` is due
    /// `readout_ns` of the bytes through it after that, and an empty readout `C_r` after.
    fn rx_readout_due(&self) -> Result<Option<(i64, usize, i64)>, ModuleError> {
        let Some(terms) = self.profile.rx_replay() else { return Ok(None) };
        // MR-44: after a stage failed no more is published, a readout's block included.
        if self.user_code_failed || self.rx.iter().all(|stream| stream.readouts.is_empty()) {
            return Ok(None);
        }
        let queue = self.rx_readout_queue()?;
        let mut first: Option<(i64, u64, usize, i64)> = None;
        for (k, stream) in self.rx.iter().enumerate() {
            let Some((readout, Some(rx))) = stream.readouts.front().map(|readout| (readout, readout.rx.as_ref())) else { continue };
            let order = rx.by.unwrap_or(0);
            let start = queue.iter().find(|queued| queued.order == order && queued.stream == k).map_or(readout.ready, |queued| queued.start);
            let bytes = readout.blocks.get(readout.sent).map_or(0, |&(_, stop)| (stop - readout.a) as u64 * u64::from(rx.channels.count()) * 4);
            let due = start.saturating_add(self.ns_ticks(replay::readout_ns(&terms, bytes))?);
            if first.is_none_or(|(held, held_order, ..)| (due, order) < (held, held_order)) {
                first = Some((due, order, k, start));
            }
        }
        Ok(first.map(|(due, _, k, start)| (due, k, start)))
    }

    /// MR-46: delivers every readout block due by `u`, in the order they fall due.
    pub(super) fn deliver_readouts(&mut self, u: i64) -> Result<bool, ModuleError> {
        // The Run's end delivers nothing (RM-40): what `stop` finds still owed is unread.
        if self.stopping || !self.started {
            return Ok(false);
        }
        let mut progressed = false;
        while let Some((due, k, start)) = self.rx_readout_due()?.filter(|(due, ..)| *due <= u) {
            let before = (self.rx[k].readouts.len(), self.rx[k].readouts.front().map(|readout| readout.sent));
            self.rx_readout_step(k, due, start)?;
            debug_assert!((self.rx[k].readouts.len(), self.rx[k].readouts.front().map(|readout| readout.sent)) != before, "a readout step did not advance, so this loop would not end");
            progressed = true;
        }
        Ok(progressed)
    }

    /// MR-46: runs `step` with the first readout of stream `k` and its segment swapped into `running` (the stream's own next segment waits aside), so everything that reads a segment from `running`
    /// (the pool, the clock, the delivery state of RM-38) sees the readout's. The readout stays first in its queue; `step` says by returning `true` that it is done and may be dropped.
    fn with_readout(&mut self, k: usize, step: impl FnOnce(&mut Self, &mut Readout) -> Result<bool, ModuleError>) -> Result<(), ModuleError> {
        let mut readout = self.rx[k].readouts.pop_front().expect("a readout is owed");
        let aside = std::mem::replace(&mut self.rx[k].running, readout.rx.take());
        debug_assert!(aside.is_none(), "a readout is delivered while the stream records or holds no other segment");
        let done = step(self, &mut readout);
        readout.rx = std::mem::replace(&mut self.rx[k].running, aside);
        if !done.as_ref().is_ok_and(|done| *done) {
            self.rx[k].readouts.push_front(readout);
        }
        done.map(|_| ())
    }

    /// MR-46: stream `k`'s next readout block goes out at `due`, or its empty readout ends; the last block ends the readout.
    fn rx_readout_step(&mut self, k: usize, due: i64, start: i64) -> Result<(), ModuleError> {
        self.with_readout(k, |this, readout| {
            this.readout_starts.insert(readout.rx.as_ref().and_then(|rx| rx.by).unwrap_or(0), start);
            if let Some(&(first, stop)) = readout.blocks.get(readout.sent) {
                readout.sent += 1;
                let more = readout.sent < readout.blocks.len();
                let (flags, lost, channels) = this.rx[k].running.as_ref().map(|rx| (rx.flags, rx.lost, rx.channels.count() as u16)).expect("a receive stream");
                let full = this.publish_rx(k, first, stop, channels, flags, lost)?;
                this.rx_published(k, first, stop, full, lost)?;
                if more {
                    return Ok(false);
                }
            }
            this.rx_readout_finish(k, readout, due)?;
            Ok(true)
        })
    }

    /// The first sample's instant as a tail names it: in the segment's SampleClock once registered, else in the primary root (RM-11).
    fn rx_replay_time(&self, k: usize, sample: i64) -> Result<TimePoint, ModuleError> {
        let rx = self.rx[k].running.as_ref().expect("a receive stream");
        Ok(match rx.domain {
            Some(domain) => TimePoint::new(domain, sample),
            None => TimePoint::new(self.root.expect("prepared root"), self.rx_replay_at(rx.origin, rx.ratio, sample)?),
        })
    }

    /// MR-46: the clock of a segment that registered one ends at its cut `c`.
    fn rx_replay_end_clock(&mut self, k: usize, c: i64) -> Result<(), ModuleError> {
        let rx = self.rx[k].running.as_ref().expect("a receive stream");
        if let Some(domain) = rx.domain {
            let at = self.rx_replay_at(rx.origin, rx.ratio, c)?;
            self.clocks.as_ref().expect("prepared clocks").end(domain, TimePoint::new(self.root.expect("prepared root"), at)).map_err(|error| ModuleError::rejected(format!("MR-12: {error}")))?;
        }
        Ok(())
    }

    /// The intervals of the cut of stream `k`'s readout as they stand: `P` is the first sample no block has been accepted or dropped for.
    fn rx_replay_intervals(&self, k: usize, readout: &Readout) -> replay::RxIntervals {
        let p = self.rx[k].running.as_ref().map_or(readout.a, |rx| rx.next);
        replay::intervals(&vec![readout.a; readout.ports], &vec![readout.g; readout.ports], readout.c_tail, p)
    }

    /// MR-46, RM-40: the readout of stream `k` has delivered everything (or is empty) at `end`: the unrecorded tail is its one `RX_OVERFLOW`, its clock ends at its cut, and the queue and the
    /// stream's next ready now stand on `end`.
    fn rx_readout_finish(&mut self, k: usize, readout: &Readout, end: i64) -> Result<(), ModuleError> {
        let tails = replay::rx_tails(self.rx_replay_intervals(k, readout), readout.c_tail, SegmentEnd::Delivered, false);
        if let Some((first, lost, cause)) = tails.overflow {
            let at = self.rx_replay_time(k, first)?;
            self.emit_overflow(k, ezsdr_radio::payloads::RxOverflowPayload { cause, lost }, at)?;
        }
        self.rx_replay_end_clock(k, readout.c)?;
        self.readout_starts.remove(&readout.rx.as_ref().and_then(|rx| rx.by).unwrap_or(0));
        self.rx[k].last_readout_end = Some(end);
        self.readout_free_at = Some(self.readout_free_at.map_or(end, |free| free.max(end)));
        Ok(())
    }

    /// RM-40: a `Stop` Action received at `now` may remove a booking that held the queue (a cut at sample 0). Every readout the queue starts by `now`, settled or not, has started and keeps its start,
    /// and none of the others starts before `now`: a queue rebuilt without the booking never places a readout in the past. A `Stop` that removes nothing changes nothing: what starts by `now` is
    /// kept, and a floor of `now` leaves every other entry where it is (its ready or its predecessor's end is already at or after `now`).
    // shortcut: a single step that spans an overrun, the readouts behind the record it shortens and a `Stop` keeps those readouts behind the longer record; the Kernel steps at every wakeup (KC-20), so no Run does. Upgrade if a driver steps coarsely.
    pub(super) fn rx_replay_release(&mut self, now: i64) -> Result<(), ModuleError> {
        if self.profile.rx_replay().is_none() {
            return Ok(());
        }
        for queued in self.rx_readout_queue()?.into_iter().filter(|queued| queued.start <= now) {
            self.readout_starts.entry(queued.order).or_insert(queued.start);
        }
        self.readout_floor = Some(self.readout_floor.map_or(now, |floor| floor.max(now)));
        Ok(())
    }

    /// MR-46, RM-40, Q5': the Run ends with a readout still owed. An orderly end reports what was recorded and not delivered as `RX_UNREAD` and the unrecorded tail; an abort or a loss reports
    /// nothing. Either way what the readout registered ends at its cut.
    pub(super) fn rx_replay_end(&mut self, orderly: bool) -> Result<(), ModuleError> {
        // Every readout the radio owes, in the order the segments were booked (a stream's own are in that order already).
        let mut owed: Vec<(u64, usize)> =
            self.rx.iter().enumerate().flat_map(|(k, stream)| stream.readouts.iter().map(move |readout| (readout.rx.as_ref().and_then(|rx| rx.by).unwrap_or(0), k))).collect();
        owed.sort_unstable();
        for (_, k) in owed {
            self.with_readout(k, |this, readout| this.rx_replay_run_end(k, readout, orderly).map(|()| true))?;
        }
        Ok(())
    }

    fn rx_replay_run_end(&mut self, k: usize, readout: &Readout, orderly: bool) -> Result<(), ModuleError> {
        if orderly {
            let tails = replay::rx_tails(self.rx_replay_intervals(k, readout), readout.c_tail, SegmentEnd::RunEnd, false);
            if let Some((first, lost)) = tails.unread {
                let at = self.rx_replay_time(k, first)?;
                let path = self.rx[k].path.clone();
                self.emit_event(&path, ezsdr_radio::kinds::RX_UNREAD, Severity::Warning, serde_json::to_value(ezsdr_radio::payloads::RxUnreadPayload { lost }).expect("unread payload"), at)?;
                self.add_stat("rx_unread_samples", lost);
            }
            if let Some((first, lost, cause)) = tails.overflow {
                let at = self.rx_replay_time(k, first)?;
                self.emit_overflow(k, ezsdr_radio::payloads::RxOverflowPayload { cause, lost }, at)?;
            }
        }
        self.rx_replay_end_clock(k, readout.c)
    }

    /// MR-46: the instant the radio next wakes for a readout.
    pub(super) fn rx_readout_wake(&self) -> Result<Option<i64>, ModuleError> {
        Ok(self.rx_readout_due()?.map(|(due, ..)| due))
    }
}
