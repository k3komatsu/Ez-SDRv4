//! 8c-2b-1: `Control`'s Replay admission, on a rig with no owner pass and no arm (the selector still refuses `replay`): the refusals, the earliest start, the declared link schedule and the
//! Stop term. Expected numbers come from `ezsdr_radio::replay`, never typed; the observers are the booking on the list, the events, the rejected rows and the value rule.
use std::collections::BTreeMap;
use std::sync::Arc;

use super::super::control::{Control, Start};
use super::super::core::{Clock, Core, lock, stream_key};
use super::super::mode::DescriptionExt;
use super::super::test_support::{rig_on_description, target_of};
use super::super::tx::Held;
use crate::device::{Device, Dir, FakeConfig, FakeDevice};
use crate::profile::DEVICE_LEAD_NS;
use ezsdr_kernel::event::{Action, ActionId, EventCollector};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::module_api::{ActionReceiver, Dispatched};
use ezsdr_kernel::spec::{Ident, Key, Scalar, Value};
use ezsdr_kernel::stream::LatePolicy;
use ezsdr_kernel::time::{AbsoluteDeadline, ManualTimeAuthority, Rational, TimePoint};
use ezsdr_radio::kinds;
use ezsdr_radio::replay::{self, Upload};
use ezsdr_radio::staging::Read;
use ezsdr_radio::timeline::Channels;

/// A repeat limit a test can book up to: over the tiled 8192 samples, under what a test can build.
const MAX: u64 = 20_000;
const TX_FREQUENCY: &str = "radio.tx.c0.frequency_hz";

pub(super) struct NoActions;
impl ActionReceiver for NoActions {
    fn recv(&self) -> Option<Dispatched> {
        None
    }
}

struct Rig {
    core: Arc<Core>,
    control: Control,
    time: Arc<ManualTimeAuthority>,
    events: Arc<EventCollector>,
    device: Arc<FakeDevice>,
    clocks: Vec<Clock>,
    inputs: BTreeMap<ContentHash, Arc<[u8]>>,
    channels: usize,
}

pub(super) fn waveform_bytes(len: usize, channels: usize) -> Vec<u8> {
    (0..len * channels).flat_map(|i| [((i % 97) as f32 / 100.0).to_le_bytes(), ((i % 89) as f32 / -100.0).to_le_bytes()].concat()).collect()
}

/// The Replay description: `streams` transmit streams of `channels` channels each on one device, a repeat limit of [`MAX`] samples.
fn description(streams: usize, channels: usize, replay_on: bool) -> ezsdr_radio::channels::Description {
    let tx: Vec<Scalar> = (0..streams * channels).map(|i| Scalar::from(["0:A:ubx:0", "0:B:ubx:0"][i % 2])).collect();
    let mut selector = BTreeMap::from([(Ident::parse("rx").unwrap(), Value::List(vec![Scalar::from("0:A:ubx:0")])), (Ident::parse("tx").unwrap(), Value::List(tx))]);
    if replay_on {
        selector.insert(Ident::parse("tx_replay").unwrap(), Value::Scalar(Scalar::from(true)));
    }
    let layout = ezsdr_radio::channels::from_selector(&selector).unwrap();
    let mut description = ezsdr_radio::channels::Description::new(&layout, 2_000);
    if replay_on {
        assert!(description.replay.is_some(), "the layout is a Replay radio");
        description.repeat_max_samples = MAX;
    }
    description
}

/// A Replay rig: `streams` transmit streams of one channel each (`channels` = 1) or one stream of `channels` channels, each clock at 1 MS/s with origin `origin`, and the waveforms of `lens`.
fn rig(streams: usize, channels: usize, origin: i64, lens: &[usize]) -> Rig {
    rig_at(streams, channels, 200, origin, lens)
}

/// [`rig`] with `n` root ticks to a sample.
fn rig_at(streams: usize, channels: usize, n: i64, origin: i64, lens: &[usize]) -> Rig {
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: crate::ClockMode::Manual, ..FakeConfig::default() }));
    let inputs: BTreeMap<ContentHash, Arc<[u8]>> = lens.iter().map(|&len| waveform_bytes(len, channels)).map(|bytes| (ContentHash::of_bytes(&bytes), Arc::<[u8]>::from(bytes))).collect();
    let description = description(streams, channels, true);
    let (core, time, events) = rig_on_description(device.clone() as Arc<dyn Device>, Vec::new(), inputs.clone(), description);
    let mut config = core.description.defaults();
    let mut start = Start { t0: 0, rx: vec![None; core.description.stream_count(Dir::Rx)], tx: vec![None; core.description.stream_count(Dir::Tx)] };
    let mut clocks = Vec::new();
    for (k, slot) in start.tx[..streams].iter_mut().enumerate() {
        let clock = core.register_in(Dir::Tx, k, n, origin).unwrap();
        clocks.push(clock);
        for c in 0..channels {
            config.insert(Key::parse(&format!("radio.tx.c{}.stream", k * channels + c)).unwrap(), Value::from(k as i64));
        }
        *slot = Some((clock, Channels::first(channels as u32)));
    }
    let control = Control::new(core.clone(), Arc::new(NoActions), config, vec![false], start);
    Rig { core, control, time, events, device, clocks, inputs, channels }
}

impl Rig {
    #[allow(clippy::too_many_arguments)]
    fn dispatch(&self, id: u64, k: usize, len: usize, start: i64, repeat: bool, policy: LatePolicy, untimed: bool, metadata: BTreeMap<Key, Value>) -> Dispatched {
        let bytes = waveform_bytes(len, self.channels);
        let hash = ContentHash::of_bytes(&bytes);
        assert!(self.inputs.contains_key(&hash), "the rig holds the waveform of {len} samples");
        let waveform = ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let node = self.core.stream_node(Dir::Tx, k);
        let at = AbsoluteDeadline::new(TimePoint::new(self.clocks[k].domain, start));
        let action = Action::TxBurst { target: target_of(&node), waveform: waveform.into(), repeat, at, requested_at: None, late_policy: policy, metadata };
        if untimed { Dispatched::new_untimed(ActionId(id), action, Some(node)) } else { Dispatched::new(ActionId(id), action, Some(node)) }
    }

    /// Books the repeat of `len` samples on stream `k` at sample `start`.
    fn repeat(&mut self, id: u64, k: usize, len: usize, start: i64, policy: LatePolicy) {
        let dispatched = self.dispatch(id, k, len, start, true, policy, false, BTreeMap::new());
        self.control.book(dispatched);
    }

    fn stop(&mut self, id: u64, k: usize) {
        let node = self.core.stream_node(Dir::Tx, k);
        self.control.book(Dispatched::new(ActionId(id), Action::Stop { target: Some(target_of(&node)) }, Some(node)));
    }

    fn update(&mut self, id: u64) {
        let action = Action::UpdateParameter {
            target: target_of(&self.core.id),
            key: Key::parse(TX_FREQUENCY).unwrap(),
            value: Value::num(2.4e9).unwrap(),
            class: ezsdr_kernel::module_api::UpdateClass::Cold,
            at: None,
        };
        self.control.book(Dispatched::new(ActionId(id), action, Some(self.core.id.clone())));
    }

    fn advance(&self, root_ticks: i64) {
        self.time.advance_to(self.core.at(root_ticks)).unwrap();
    }

    /// Every booking left on stream `k`'s list, Stops skipped.
    fn held(&self, k: usize) -> Vec<Held> {
        let mut streams = lock(&self.core.streams);
        std::iter::from_fn(|| streams.stream_mut(stream_key(Dir::Tx, k)).book.list.read()).filter_map(|read| if let Read::Booking(held) = read { Some(held) } else { None }).collect()
    }

    fn events(&self, kind: &str) -> Vec<ezsdr_kernel::event::Event> {
        self.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)).into_iter().filter(|event| event.kind.as_str() == kind).collect()
    }

    fn rejected_reasons(&self) -> Vec<String> {
        self.events(kinds::COMMAND_REJECTED).iter().map(|event| event.payload["reason"].as_str().unwrap().to_owned()).collect()
    }

    fn terms(&self) -> ezsdr_radio::x3xx::ReplayTxTerms {
        self.core.description.replay.unwrap()
    }

    /// RM-40's earliest start for a booking of `len` samples decided at `decided`, from the shared composition.
    fn floor(&self, k: usize, len: usize, decided: i64, stop: Option<i64>, link: Option<i64>) -> replay::BookingFloor {
        let clock = self.clocks[k];
        let (core, terms) = (&self.core, self.terms());
        replay::booking_floor::<()>(
            &terms,
            DEVICE_LEAD_NS,
            len as u64,
            MAX,
            self.channels as u64,
            decided,
            stop,
            link,
            |ns| Ok(core.ticks(ns)),
            |t| clock.try_at_or_after(t).map(|k| k.max(0)),
            |k| clock.try_instant(k),
        )
        .expect("a floor")
    }

    fn issue_lead(&self) -> i64 {
        self.core.ticks(self.terms().tx_issue_lead_ns)
    }

    /// `s + W` and the busy end of a Replay Stop at `now` on stream `k`: `W = T + N / rate` at the stream's rate.
    fn reach(&self, k: usize, now: i64, at: Option<i64>) -> replay::StopReach {
        let clock = self.clocks[k];
        let window = replay::stop_window_ticks(self.core.tx_in_flight(), self.terms().tx_stop_held_samples, Rational::new(clock.n as u64, 1).unwrap());
        replay::stop_reach(now, at, window, |t| clock.try_at_or_after(t), |k| clock.try_instant(k)).unwrap()
    }
}

fn one_second_early() -> LatePolicy {
    LatePolicy::SendAsapAndFlag
}

#[test]
fn rp2b_s03_alignment_and_length() {
    // RM-13, MR-16: the limit is the share (here MAX) and the alignment a word (2 samples): MAX is accepted, MAX + 1 and MAX + 2 are over the limit (`>`, even and odd), an odd length under it is
    // misaligned, and a refusal carries its Action id and calls the device not at all.
    let mut r = rig(1, 1, 0, &[MAX as usize, MAX as usize + 1, MAX as usize + 2, MAX as usize - 1, 4]);
    let calls = r.device.calls().len();
    r.repeat(1, 0, MAX as usize + 1, 100_000, one_second_early());
    r.repeat(2, 0, MAX as usize + 2, 100_000, one_second_early());
    r.repeat(3, 0, MAX as usize - 1, 100_000, one_second_early());
    let refused = r.events(kinds::COMMAND_REJECTED);
    let reasons: Vec<_> = refused.iter().map(|event| (event.payload["action"].clone(), event.payload["reason"].as_str().unwrap().to_owned())).collect();
    assert_eq!(reasons.len(), 3, "{reasons:?}");
    assert!(reasons[0].1.starts_with("UR-21:") && reasons[0].1.contains("over RM-13's limit of 20000 samples"), "{reasons:?}");
    assert!(reasons[1].1.contains("over RM-13's limit"), "{reasons:?}");
    assert!(reasons[2].1.contains("not a multiple of RM-13's alignment of 2 samples"), "{reasons:?}");
    assert_eq!(reasons.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(), [serde_json::json!(1), serde_json::json!(2), serde_json::json!(3)]);
    assert!(r.held(0).is_empty(), "nothing was booked");
    assert_eq!(r.device.calls().len(), calls, "no device call");
    // the limit itself and the smallest aligned length are accepted
    r.repeat(4, 0, MAX as usize, 100_000, one_second_early());
    assert!(r.rejected_reasons().is_empty());
    assert_eq!(r.held(0).len(), 1);
    let mut r = rig(1, 1, 0, &[4]);
    r.repeat(5, 0, 4, 100_000, one_second_early());
    assert!(r.rejected_reasons().is_empty(), "length 4 is a whole word");
}

#[test]
fn rp2b_s03c_mixed_invalid_follows_rm13_order() {
    // MR-16's order: the metadata is judged before the length, so a booking that is both gets the metadata refusal.
    let mut r = rig(1, 1, 0, &[MAX as usize + 2]);
    let metadata = BTreeMap::from([(Key::parse("radio.tx.start").unwrap(), Value::Scalar(Scalar::from("switch")))]);
    // `drop` is not the switch policy, so the mark is plain metadata
    let dispatched = r.dispatch(1, 0, MAX as usize + 2, 100_000, true, LatePolicy::DropAndFlag, false, metadata);
    r.control.book(dispatched);
    let reasons = r.rejected_reasons();
    assert_eq!(reasons.len(), 1);
    assert!(reasons[0].contains("metadata must be empty"), "{reasons:?}");
}

#[test]
fn rp2b_s03d_a_refused_or_dropped_booking_reserves_no_link_time() {
    // A booking refused (over the limit, or overlapping an accepted one) or dropped (late, `drop`) leaves the link as it was: the next booking's floor is the one the accepted uploads alone give.
    let lens = [1000, MAX as usize + 2];
    let mut clean = rig(2, 1, 0, &lens);
    clean.repeat(1, 0, 1000, 5_000_000, one_second_early());
    clean.repeat(2, 1, 1000, 0, one_second_early());
    let expected = clean.held(1)[0].k;
    let mut r = rig(2, 1, 0, &lens);
    r.repeat(1, 0, 1000, 5_000_000, one_second_early());
    r.repeat(2, 0, MAX as usize + 2, 100_000, one_second_early());
    r.repeat(3, 0, 1000, 5_000_100, one_second_early());
    assert_eq!(r.rejected_reasons().len(), 2, "over the limit, and overlapping the accepted repeat");
    r.repeat(4, 1, 1000, 0, LatePolicy::DropAndFlag);
    assert!(r.held(1).is_empty(), "dropped (late)");
    r.repeat(5, 1, 1000, 0, one_second_early());
    assert_eq!(r.held(1)[0].k, expected, "only A's upload is on the link");
    assert!(expected > r.floor(1, 1000, 0, None, None).floor.k, "and A's upload does delay B");
}

#[test]
fn rp2b_s05_send_and_switch_refused() {
    // RM-13: a Replay radio plays a repeat only and does not switch one; the text is the Mock's apart from the prefix. No booking, no device call.
    let mut r = rig(1, 1, 0, &[1000]);
    r.repeat(10, 0, 1000, 100_000, one_second_early());
    assert!(r.rejected_reasons().is_empty(), "a repeat is accepted");
    let calls = r.device.calls().len();
    let send = r.dispatch(1, 0, 1000, 100_000, false, LatePolicy::SendAsapAndFlag, false, BTreeMap::new());
    r.control.book(send);
    let metadata = BTreeMap::from([(Key::parse("radio.tx.start").unwrap(), Value::Scalar(Scalar::from("switch")))]);
    let switch = r.dispatch(2, 0, 1000, 100_000, true, LatePolicy::SendAsapAndFlag, false, metadata);
    r.control.book(switch);
    let reasons = r.rejected_reasons();
    assert_eq!(reasons.len(), 2, "{reasons:?}");
    assert_eq!(reasons[0], "UR-21: a Replay radio transmits a repeat only; book `repeat` and end it with a Stop (RM-13)");
    assert_eq!(reasons[1], "UR-21: a Replay radio does not switch a repeat; stop it and book the next one (RM-13)");
    assert_eq!(r.held(0).len(), 1, "only the first repeat is held: the send and the switch booked nothing");
    assert_eq!(r.device.calls().len(), calls);
}

#[test]
fn rp2b_s01_s02_the_floor_is_the_earliest_start() {
    // At the floor sample the booking is on time; one sample earlier it moves to the floor with TIME_ERROR{send_asap, late_by = the unrounded shortfall}; with `drop` it is dropped with TIME_ERROR{drop}
    // and a rejected row. The floor is the shared composition with decided = the receipt.
    let r0 = rig(1, 1, 0, &[1000]);
    let f = r0.floor(0, 1000, 0, None, None);
    assert!(f.floor.k > 1000, "a real floor: {f:?}");
    let on_time = |at: i64, policy: LatePolicy| {
        let mut r = rig(1, 1, 0, &[1000]);
        r.repeat(1, 0, 1000, at, policy);
        r
    };
    let r = on_time(f.floor.k, LatePolicy::DropAndFlag);
    assert_eq!(r.held(0)[0].k, f.floor.k);
    assert!(r.events(kinds::TIME_ERROR).is_empty() && r.rejected_reasons().is_empty(), "on time at the floor sample, whatever the policy");
    let r = on_time(f.floor.k - 1, LatePolicy::SendAsapAndFlag);
    let held = r.held(0);
    assert_eq!(held[0].k, f.floor.k, "moved to the floor sample");
    let errors = r.events(kinds::TIME_ERROR);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].payload["outcome"], "send_asap");
    assert_eq!(errors[0].payload["starts_at"]["ticks"], f.floor.k, "the start it was given");
    let shortfall = f.floor.floor - r.clocks[0].instant(f.floor.k - 1);
    assert_eq!(errors[0].payload["late_by_ns"], r.core.ns(shortfall), "late by the unrounded floor less the target's instant");
    let r = on_time(f.floor.k - 1, LatePolicy::DropAndFlag);
    assert!(r.held(0).is_empty());
    let events = r.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0));
    let of = |kind: &str| events.iter().filter(|event| event.kind.as_str() == kind).collect::<Vec<_>>();
    assert_eq!((of(kinds::TIME_ERROR).len(), of(kinds::TIME_ERROR)[0].payload["outcome"].as_str()), (1, Some("drop")));
    let rows: Vec<_> = lock(&r.core.rec).rejected.iter().map(|row| (row["kind"].as_str().map(str::to_owned), row["reason"].as_str().map(str::to_owned))).collect();
    assert_eq!(rows, [(Some("tx_burst".to_owned()), Some("UR-21: the late policy dropped the burst".to_owned()))], "a dropped booking leaves a rejected row");
}

#[test]
fn rp2b_s01b_two_uploads_one_link_declared_schedule() {
    // Two streams of one device share its link: B's floor includes A's declared upload (RM-40), at the declared duration.
    let mut r = rig(2, 1, 0, &[1000]);
    r.repeat(1, 0, 1000, 5_000_000, one_second_early());
    let a = r.floor(0, 1000, 0, None, None);
    let link = replay::link_free_at(&[Upload { order: 0, ready: a.ready, dur: a.upload_ticks, prepare: 0 }]);
    let b = r.floor(1, 1000, 0, None, link);
    assert!(b.floor.k > r.floor(1, 1000, 0, None, None).floor.k, "the link delays B");
    r.repeat(2, 1, 1000, 0, one_second_early());
    assert_eq!(r.held(1)[0].k, b.floor.k, "B starts at the floor of A's declared end");
    assert_eq!(r.held(0).len(), 1);
}

#[test]
fn rp2b_s01c_cancel_with_b_pending() {
    // A and B booked, A cancelled at `now` by a Stop before its issue edge: the time A already spent on the wire is not given back, so C's floor is the one `cancel_upload` leaves.
    let mut r = rig(2, 1, 0, &[1000]);
    r.repeat(1, 0, 1000, 5_000_000, one_second_early());
    r.repeat(2, 1, 1000, 5_000_000, one_second_early());
    let a = r.floor(0, 1000, 0, None, None);
    let mut uploads = vec![Upload { order: 0, ready: a.ready, dur: a.upload_ticks, prepare: 0 }, Upload { order: 1, ready: a.ready, dur: a.upload_ticks, prepare: 0 }];
    let now = a.upload_ticks / 2;
    r.advance(now);
    r.stop(3, 0);
    assert!(replay::cancel_upload(&mut uploads, 0, now, super::chunk_hold(&r.core, &r.core.description.replay.unwrap())));
    let c = r.floor(0, 1000, now, None, replay::link_free_at(&uploads));
    let refunded = r.floor(0, 1000, now, None, Some(a.ready + 2 * a.upload_ticks - a.upload_ticks));
    assert!(c.floor.k > refunded.floor.k, "the wire time already spent is not refunded");
    r.repeat(4, 0, 1000, 0, one_second_early());
    let held = r.held(0);
    assert_eq!(held.last().unwrap().k, c.floor.k, "C at the floor the cancel leaves");
}

/// A rig with one repeat booked at `start` sample on stream 0, and the issue edge's instant.
fn booked(start: i64) -> (Rig, i64) {
    let mut r = rig(1, 1, 0, &[1000]);
    r.repeat(1, 0, 1000, start, one_second_early());
    assert!(r.rejected_reasons().is_empty() && r.events(kinds::TIME_ERROR).is_empty());
    let due = r.clocks[0].instant(start) - r.issue_lead();
    (r, due)
}

#[test]
fn rp2b_f5_stop_terms() {
    // RM-16, RM-40, UR-26: a Stop strictly before `start - issue lead` cancels (no bound: a value is taken at once); a Stop at the edge radiates: bound `s + W` at the stream's rate, no host window and no
    // `+ 5`; a value is refused until the cut's instant, taken there. The bound is `max(s, at) + W` (2b-4c): a Stop in the issue window counts from the start `at`.
    let start = 100_000;
    let (mut r, due) = booked(start);
    r.advance(due - 1);
    r.stop(2, 0);
    r.update(3);
    assert!(r.rejected_reasons().is_empty(), "a Stop before the edge cancels: no bound");
    let (mut r, due) = booked(start);
    r.advance(due);
    r.stop(2, 0);
    let reach = r.reach(0, due, Some(r.clocks[0].instant(start)));
    let host = r.clocks[0].instant(r.clocks[0].at_or_after(due + r.core.tx_in_flight()) + 5);
    assert!(reach.busy_until > host, "the Replay window is longer than the host's");
    r.advance(reach.busy_until - 1);
    r.update(3);
    assert_eq!(r.rejected_reasons().len(), 1, "one tick before the busy end a value is refused");
    r.advance(reach.busy_until);
    r.update(4);
    assert!(r.rejected_reasons().is_empty(), "at the busy end it is taken");
    // a second Stop between the bound (s + W, unrounded) and the cut's instant keeps the first Stop's busy end (RM-21)
    let (mut r, _) = booked(start);
    let s = r.clocks[0].instant(start) + 1;
    r.advance(s);
    r.stop(2, 0);
    let reach = r.reach(0, s, Some(r.clocks[0].instant(start)));
    assert!(reach.end < reach.busy_until, "an off-lattice bound: {reach:?}");
    r.advance(reach.end + 1);
    r.stop(3, 0);
    r.advance(reach.busy_until - 1);
    r.update(4);
    assert_eq!(r.rejected_reasons().len(), 1, "the first Stop's busy end holds");
    r.advance(reach.busy_until);
    r.update(5);
    assert!(r.rejected_reasons().is_empty());
}

#[test]
fn rp2b_f5d_the_next_booking_waits_for_the_stop_bound() {
    // A Stop that radiated bounds the stream until `s + W` (unrounded): a booking received right after it is placed after that bound, with the upload and the lead.
    let (mut r, due) = booked(100_000);
    r.advance(due);
    r.stop(2, 0);
    let reach = r.reach(0, due, Some(r.clocks[0].instant(100_000)));
    let f = r.floor(0, 1000, due, Some(reach.end), None);
    assert!(f.floor.floor > reach.end);
    r.repeat(3, 0, 1000, 0, one_second_early());
    assert_eq!(r.held(0).last().unwrap().k, f.floor.k);
}

#[test]
fn rp2b_b01_ticks() {
    // An untimed repeat is placed at the floor sample (not at its target); a start before the device's start-up is refused.
    let mut r = rig(1, 1, 0, &[1000]);
    let f = r.floor(0, 1000, 0, None, None);
    let dispatched = r.dispatch(1, 0, 1000, 0, true, LatePolicy::SendAsapAndFlag, true, BTreeMap::new());
    r.control.book(dispatched);
    assert_eq!(r.held(0)[0].k, f.floor.k, "an untimed repeat starts at the floor sample");
    let start = f.floor.k + 10;
    for (up, accepted) in [(r.clocks[0].instant(start), true), (r.clocks[0].instant(start) + 1, false)] {
        let mut r = rig(1, 1, 0, &[1000]);
        r.core.start_up.store(up, std::sync::atomic::Ordering::Release);
        r.repeat(1, 0, 1000, start, one_second_early());
        assert_eq!(r.held(0).len(), usize::from(accepted), "start-up at {up}");
    }
}

#[test]
fn rp2b_x01_one_composition_in_the_provider() {
    // Pinning: the floor, the Stop reach and the link schedule are composed only in `provider/replay.rs` (A3, A4); no other file of the Provider calls them.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/provider");
    let mut stack = vec![dir];
    let mut found = Vec::new();
    while let Some(path) = stack.pop() {
        for entry in std::fs::read_dir(&path).unwrap() {
            let entry = entry.unwrap().path();
            if entry.is_dir() {
                stack.push(entry);
                continue;
            }
            let name = entry.to_string_lossy().into_owned();
            if !name.ends_with(".rs") || name.ends_with("/provider/replay.rs") || name.ends_with("_tests.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&entry).unwrap();
            for needle in ["replay::start_floor(", "replay::stop_reach(", "replay::link_free_at(", "replay::upload_ns(", "replay::link_schedule(", "replay::stop_window_ticks("] {
                if text.contains(needle) {
                    found.push(format!("{name}: {needle}"));
                }
            }
            // an import of the composed rules by name (`use ezsdr_radio::replay::{start_floor, ..}`) would hide the qualified call
            for line in text.lines().filter(|line| line.trim_start().starts_with("use ") && line.contains("replay")) {
                if ["start_floor", "stop_reach", "link_free_at", "upload_ns", "link_schedule", "stop_window_ticks"].iter().any(|name| line.contains(name)) {
                    found.push(format!("{name}: {line}"));
                }
            }
        }
    }
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn rp2b_s01d_a_booking_in_the_sample_before_the_clock_s_origin_is_decided_at_its_receipt() {
    // The clock begins at the first lattice instant at or after the arm instant and a booking follows the arm, so its receipt is less than one sample (200 ticks) before the origin. A clock at 1000 and a
    // receipt at 900: the snap gives sample 0 with or without the clamp, so the floor counts from the origin's sample, and the booking is on time at the floor sample and late one before.
    for (at_offset, late) in [(-1i64, true), (0, false)] {
        let mut r = rig(1, 1, 1000, &[1000]);
        r.advance(900);
        let f = r.floor(0, 1000, 900, None, None);
        assert_eq!(f.floor.floor, 1000 + f.prepare_ticks + f.upload_ticks + r.issue_lead(), "from the origin's sample");
        r.repeat(1, 0, 1000, f.floor.k + at_offset, one_second_early());
        assert_eq!(r.events(kinds::TIME_ERROR).len(), usize::from(late), "offset {at_offset}");
        assert!(r.rejected_reasons().is_empty());
    }
}

#[test]
fn rp2b_c01_a_booking_or_a_stop_past_the_transmit_clock_is_refused_by_id() {
    // RM-40, UR-26: a receipt whose floor, or a Stop whose reach, has no sample on the transmit clock is refused with its Action id, nothing booked and the ledger and link untouched; the Replay path
    // never panics on a clock that cannot place an instant.
    // a clock of one root tick to a sample, begun at the earliest origin: a receipt of 2 ticks is 2^63 + 1 samples after it, which is no sample index
    let mut r = rig_at(1, 1, 1, i64::MIN + 1, &[1000]);
    r.advance(2);
    r.repeat(1, 0, 1000, 0, one_second_early());
    r.stop(2, 0);
    let reasons = r.rejected_reasons();
    assert_eq!(reasons, ["UR-21: the repeat's earliest start does not fit the transmit clock", "UR-26: the Stop's bound overflows the transmit clock"]);
    assert!(r.held(0).is_empty());
    let streams = lock(&r.core.streams);
    assert!(streams.replay.link_free_at(0).is_none(), "no upload was reserved");
}

#[test]
fn rp2b_c02_a_stop_before_the_edge_frees_the_ledger_once() {
    // `Admission::stop` frees the cancelled booking from the ledger (a second Stop finds none to cancel). `Control` calls it for every Replay Stop,
    // whether or not the line took it, as the Mock's `stop_tx` does; the line refuses only on an overflow, which the Stop's `fits` check refuses first (rp2b_c01).
    let (r, due) = booked(100_000);
    r.advance(due - 1);
    {
        let mut streams = lock(&r.core.streams);
        let lead = r.issue_lead();
        let radiates = streams.replay.stop(0, due - 1, lead, 0, |start| r.clocks[0].instant(start));
        assert!(!radiates, "a Stop before the edge cancels without radiating");
        assert!(!streams.replay.stop(0, due - 1, lead, 0, |start| r.clocks[0].instant(start)), "the ledger holds no booking now");
    }
}

#[test]
fn rp2b_c04_a_stop_cancels_only_its_own_streams_bookings() {
    // Two streams of one device, each with a repeat at the same start. A Stop of stream 0 before the issue edge cancels its booking; a Stop of stream 1 at the edge still radiates (its booking was
    // issued), so stream 1's next booking waits for `s + W`.
    let mut r = rig(2, 1, 0, &[1000]);
    r.repeat(1, 0, 1000, 100_000, one_second_early());
    r.repeat(2, 1, 1000, 100_000, one_second_early());
    assert!(r.rejected_reasons().is_empty());
    let due = r.clocks[1].instant(100_000) - r.issue_lead();
    r.advance(due - 1);
    r.stop(3, 0);
    r.advance(due);
    r.stop(4, 1);
    let reach = r.reach(1, due, Some(r.clocks[1].instant(100_000)));
    r.repeat(5, 1, 1000, 0, one_second_early());
    let k = r.held(1).last().unwrap().k;
    assert!(r.clocks[1].instant(k) > reach.end, "stream 1's Stop radiated: the next booking starts after s + W (sample {k})");
}

#[test]
fn rp2b_c01b_a_stop_whose_bound_from_the_start_does_not_fit_is_refused() {
    // 2b-4c fix round (Neon m3): the Stop's `fits` check counts the issued repeat's start. The clock ends where `s + W` fits and `at + W` does not, `at` the issued repeat's start (the Stop is at its
    // issue edge): the Stop is refused with its id, no Stop term is written and the booking stays.
    let w = {
        let probe = rig_at(1, 1, 1, 0, &[1000]);
        replay::stop_window_ticks(probe.core.tx_in_flight(), probe.terms().tx_stop_held_samples, Rational::new(1, 1).unwrap())
    };
    let probe = rig_at(1, 1, 1, 0, &[1000]);
    let lead = probe.issue_lead();
    let now = 100_000_000;
    let at = now + lead;
    let last = now + w + lead / 2;
    assert!(at + w > last);
    let mut r = rig_at(1, 1, 1, last - i64::MAX, &[1000]);
    r.repeat(1, 0, 1000, at - (last - i64::MAX), one_second_early());
    assert!(r.rejected_reasons().is_empty(), "the booking fits");
    r.advance(now);
    r.stop(2, 0);
    assert_eq!(r.rejected_reasons(), ["UR-26: the Stop's bound overflows the transmit clock"]);
    assert!(lock(&r.core.streams).stream(stream_key(Dir::Tx, 0)).replay_stop.is_none());
    assert_eq!(r.held(0).len(), 1, "the booking stays");
}

#[test]
fn rp2b_c14_a_cancel_inside_the_preparation_frees_the_link_at_its_end() {
    // #162 (Neon scenario 1): the admission carries the term into the declared schedule, so a Stop inside the preparation frees the link no earlier than `ready`.
    let floor = replay::BookingFloor { floor: replay::StartFloor { floor: 20_000, k: 20 }, ready: 2_000, upload_ticks: 10_000, prepare_ticks: 2_000 };
    let mut admission = super::Admission::default();
    admission.admit(0, 0, 0, 100_000, &floor, 0);
    assert!(!admission.stop(0, 1_000, 5_000, 300, |k| k));
    assert_eq!(admission.freed_at(0, 0), Some(2_000), "the preparation's end, not 1_000 + 300");
}
