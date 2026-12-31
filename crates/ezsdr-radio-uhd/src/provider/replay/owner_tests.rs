//! 8c-2b-3: the Replay owner, on the rig (the selector still refuses `replay`): the upload and its link queue, the issue edge, the first play, a partial issue and its settlement (3a); the lease, a
//! Stop's settlement and its deadline, the staged values and the end of a repeat on the device's side (3b).
//! A test books through `Control`, advances the manual clocks of the device and the Authority together and calls each owner's `pass` explicitly (`drive` passes only at the instants the production
//! loop would wake, `IDLE` after its last turn). Expected numbers come from `ezsdr_radio::replay`; the observers are the spy's one log (what was submitted), the Fake's log (what the device did),
//! the events and the rejected rows.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration as Wall;

use super::super::control::{Control, Start};
use super::super::core::{Clock, Core, lock, stream_key};
use super::super::mode::DescriptionExt;
use super::super::test_support::{ReplaySpy, clock_guard, target_of};
use super::super::tx::TxCmd;
use super::super::{Prepared, PreparedStream, UhdRadio};
use super::admission_tests::{NoActions, waveform_bytes};
use super::arm_tests::{NoLink, fake_config, replay_config, sources};
use super::closing::{By, close};
use super::tx::{Phase, PortState, ReplayTx};
use crate::Bundle;
use crate::device::fake_replay::ReplayEvent;
use crate::device::{Device, Dir, FakeConfig, FakeDevice, FakeFault, FakeReplayConfig};
use ezsdr_kernel::binding::Binding;
use ezsdr_kernel::event::{Action, ActionId, Event, EventCollector};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::spec::{Ident, Key, Scalar, Value};
use ezsdr_kernel::stream::LatePolicy;
use ezsdr_kernel::time::{AbsoluteDeadline, ManualTimeAuthority, TimePoint};
use ezsdr_radio::kinds;
use ezsdr_radio::replay::{self, plan_dram};
use ezsdr_radio::timeline::Channels;
use serde_json::json;

/// The production loop's idle wait (`ReplayTx::run`): the owner wakes this long after its last turn.
const IDLE_NS: i64 = 200_000;

mod rm44;

struct Own {
    core: Arc<Core>,
    control: Arc<std::sync::Mutex<Control>>,
    owners: Vec<ReplayTx>,
    spy: Arc<ReplaySpy>,
    fake: Arc<FakeDevice>,
    /// Every device of the rig (`fake` and `spy` are the first), with its spy: one per leaf of the Bundle.
    fakes: Vec<Arc<FakeDevice>>,
    spies: Vec<Arc<ReplaySpy>>,
    events: Arc<EventCollector>,
    time: Arc<ManualTimeAuthority>,
    clocks: Vec<Clock>,
    /// Channels of each stream (each stream's global channel numbers are consecutive from `first`).
    chans: Vec<usize>,
    radio: UhdRadio,
    seen: RefCell<Vec<Event>>,
    /// Set while the owners pass: the calls made then are the owners' (`sweep_every_call`).
    in_pass: Arc<std::sync::atomic::AtomicBool>,
    _cmds: Vec<Sender<TxCmd>>,
    /// The test thread holds the device's manual clock: time passes only where the test or an owner's wait moves it.
    _clock: crate::host::Driver,
}

/// A Replay radio on a 16 MiB Fake with `streams` transmit streams (the channels of each given), armed, with the repeats of `lens` samples bookable.
fn own(config: FakeConfig, streams: &[usize], lens: &[usize]) -> Own {
    own_n(config, streams, lens, 200)
}

/// As `own`, the transmit clocks at `n` root ticks per sample (200: 1 MS/s, 1: 200 MS/s).
fn own_n(config: FakeConfig, streams: &[usize], lens: &[usize], n: u64) -> Own {
    own_t(config, streams, lens, n, None)
}

/// As `own_n`, with `radio.timing.tx_in_flight_ns` set (what a Stop leaves in flight: the part of its window that covers the owner's reaction to a report); the default is the x3xx's 10 ms.
fn own_t(config: FakeConfig, streams: &[usize], lens: &[usize], n: u64, in_flight_ns: Option<i64>) -> Own {
    own_md(vec![config], &vec![0; streams.len()], streams, lens, n, in_flight_ns)
}

/// As `own_t` on several devices (R3.1): `configs[d]` is device `d`'s Fake, and stream `k`'s channels (its `streams[k]` of them) are transmit channels of device `device_of[k]`, numbered on the layout in stream
/// order. The first device is the receive device; all share one manual host clock.
fn own_md(configs: Vec<FakeConfig>, device_of: &[usize], streams: &[usize], lens: &[usize], n: u64, in_flight_ns: Option<i64>) -> Own {
    let config = configs[0].clone();
    let tx_total: usize = streams.iter().sum();
    let host = crate::host::HostClock::manual();
    // Held before the devices are made: until then the clock runs with the host's, and a slow host would set the devices' times apart by its own delay. A few ticks apart they are.
    let clock = clock_guard(&host);
    let fakes: Vec<Arc<FakeDevice>> = configs
        .iter()
        .map(|config| {
            host.advance_for_test(Wall::from_nanos(50));
            Arc::new(FakeDevice::on_clock(config.clone(), host.clone()))
        })
        .collect();
    let fake = fakes[0].clone();
    let spies: Vec<Arc<ReplaySpy>> = fakes.iter().map(|fake| Arc::new(ReplaySpy::new(fake.clone()))).collect();
    let spy = spies[0].clone();
    let bundle = Arc::new(Bundle::new(spies.iter().map(|spy| spy.clone() as Arc<dyn Device>).collect()).expect("fakes on one clock form a Bundle"));
    let mut on_device = vec![0usize; configs.len()];
    let mut names: Vec<String> = Vec::new();
    for (k, &nch) in streams.iter().enumerate() {
        for _ in 0..nch {
            let d = device_of[k];
            names.push(format!("{d}:{}:ubx:0", ["A", "B"][on_device[d] % 2]));
            on_device[d] += 1;
        }
    }
    let args: Vec<String> = (0..configs.len()).map(|d| format!("type=fake-rig{d}")).collect();
    let binding: Binding = serde_json::from_value(json!({
        "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
        "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
        "selector": { "args": args, "clock_source": sources(args.len(), "internal"), "time_source": sources(args.len(), "internal"), "rx": ["0:A:ubx:0"], "tx": names }
    }))
    .unwrap();
    let mut radio = UhdRadio::from_binding(&binding, bundle.clone()).unwrap();
    let list = |names: &[&str]| Value::List(names.iter().map(|n| Scalar::from(*n)).collect());
    let selector = BTreeMap::from([
        (Ident::parse("rx").unwrap(), list(&["0:A:ubx:0"])),
        (Ident::parse("tx").unwrap(), list(&names.iter().map(String::as_str).collect::<Vec<_>>())),
        (Ident::parse("tx_replay").unwrap(), Value::Scalar(Scalar::from(true))),
    ]);
    let layout = ezsdr_radio::channels::from_selector_with(&selector, configs.len()).unwrap();
    let mut description = ezsdr_radio::channels::Description::new(&layout, 2_000);
    let registers = config.replay.clone().expect("a Replay Fake");
    let plan = (0..configs.len())
        .filter(|d| on_device[*d] > 0)
        .map(|d| plan_dram(registers.mem_bytes, u64::from(registers.word_bytes), on_device[d] as u64, 0, registers.ports as u64).expect("the fake's plan"))
        .min_by_key(|plan| plan.share_bytes)
        .unwrap();
    description.repeat_max_samples = plan.repeat_max_samples();
    description.repeat_align_samples = plan.repeat_align_samples();
    if let Some(ns) = in_flight_ns {
        description.timing.tx_in_flight_ns = ns;
    }
    radio.description = description.clone();
    let mut inputs: BTreeMap<ContentHash, Arc<[u8]>> = BTreeMap::new();
    for &nch in streams {
        for &len in lens {
            let bytes = waveform_bytes(len, nch);
            inputs.insert(ContentHash::of_bytes(&bytes), Arc::<[u8]>::from(bytes));
        }
    }
    let links: Vec<Vec<Arc<dyn ezsdr_kernel::stream::DataLink>>> = (0..description.stream_count(Dir::Rx)).map(|_| vec![Arc::new(NoLink) as Arc<dyn ezsdr_kernel::stream::DataLink>]).collect();
    let (core, time, events) = super::super::test_support::rig_on_bundle_inputs(bundle, links, inputs, description.clone());
    let mut first = 0u32;
    let mut tx_streams = Vec::new();
    for (k, &nch) in streams.iter().enumerate() {
        let handle = core.clocks.declare_sample_clock(core.stream_node(Dir::Tx, k), core.root, ezsdr_kernel::time::Rational::new(n, 1).unwrap()).unwrap();
        let mut channels = Channels::first(0);
        for c in first..first + nch as u32 {
            channels = channels.with(c);
        }
        first += nch as u32;
        tx_streams.push(PreparedStream { k, handle: Some(handle), channels, clock: None });
    }
    let rx_handle = core.clocks.declare_sample_clock(core.stream_node(Dir::Rx, 0), core.root, ezsdr_kernel::time::Rational::new(200, 1).unwrap()).unwrap();
    let rx = vec![PreparedStream { k: 0, handle: Some(rx_handle), channels: Channels::first(1), clock: None }];
    radio.prepared = Some(Prepared { core: core.clone(), actions: Arc::new(NoActions), config: description.defaults(), rx, tx: tx_streams });
    ezsdr_kernel::module_api::Provider::arm(&mut radio).expect("arm");
    spies.iter().for_each(|spy| spy.forget_sweep());
    let prepared = radio.prepared.as_ref().unwrap();
    let clocks: Vec<Clock> = prepared.tx.iter().map(|stream| stream.clock.expect("the armed clock")).collect();
    let mut settings = description.defaults();
    let mut start = Start { t0: 0, rx: vec![None; description.stream_count(Dir::Rx)], tx: vec![None; description.stream_count(Dir::Tx)] };
    let mut cmds = Vec::new();
    let mut owners = Vec::new();
    let mut c0 = 0usize;
    for (k, &nch) in streams.iter().enumerate() {
        for c in c0..c0 + nch {
            settings.insert(Key::parse(&format!("radio.tx.c{c}.stream")).unwrap(), Value::from(k as i64));
        }
        c0 += nch;
        start.tx[k] = Some((clocks[k], prepared.tx[k].channels));
        let (sender, receiver) = channel();
        cmds.push(sender);
        owners.push(ReplayTx::new(core.clone(), k, receiver, Some(clocks[k]), prepared.tx[k].channels));
    }
    let control = Arc::new(std::sync::Mutex::new(Control::new(core.clone(), Arc::new(NoActions), settings, vec![false], start)));
    let own = Own {
        core,
        control,
        owners,
        spy,
        fake,
        fakes,
        spies,
        events,
        time,
        clocks,
        chans: streams.to_vec(),
        radio,
        seen: RefCell::new(Vec::new()),
        in_pass: Arc::default(),
        _cmds: cmds,
        _clock: clock,
    };
    // The Fake's block plays at the rate its linked channel has (the Run's configure sets it; the rig does not run one).
    for c in (0..tx_total).filter(|_| n != 200) {
        let (device, local) = own.core.tx_place(c);
        own.fakes[device].apply(Dir::Tx, local, &crate::device::Settings { rate: Some(200e6 / n as f64), ..Default::default() }).expect("the rate");
    }
    own.sync();
    // A booking before the device's start-up is refused: the Run begins there.
    let start_up = own.core.start_up.load(std::sync::atomic::Ordering::Acquire);
    if own.dev() < start_up {
        own.advance_to(start_up);
    }
    own
}

fn small(link_bytes_per_s: u64) -> FakeConfig {
    fake_config(Some(FakeReplayConfig { link_bytes_per_s, ..replay_config() }), vec![])
}

impl Own {
    /// The Authority follows the device's own time.
    fn sync(&self) {
        let now = self.fake.time_now().unwrap_or(0).max(self.core.now());
        self.time.advance_to(self.core.at(now)).unwrap();
    }

    fn dev(&self) -> i64 {
        self.fake.time_now().unwrap()
    }

    /// Device time passes by `ns`, the Authority with it.
    fn advance_ns(&self, ns: i64) {
        self.fake.host().advance_for_test(Wall::from_nanos(ns as u64));
        self.sync();
    }

    /// Device time passes to `tick`.
    fn advance_to(&self, tick: i64) {
        let by = self.core.ns(tick - self.dev());
        assert!(by >= 0, "time runs forward");
        self.advance_ns(by);
        assert_eq!(self.dev(), tick, "the device's time is where it was sent");
    }

    fn pass_all(&mut self) -> bool {
        let mut did = false;
        self.in_pass.store(true, std::sync::atomic::Ordering::SeqCst);
        for owner in &mut self.owners {
            did |= owner.pass();
        }
        self.in_pass.store(false, std::sync::atomic::Ordering::SeqCst);
        did
    }

    /// The production wake path: each owner passes, then the clock advances one `IDLE` (a pass that itself waited on the link already moved it), until the device reaches `tick`.
    fn drive(&mut self, tick: i64) {
        while self.dev() < tick {
            self.pass_all();
            let step = self.core.ticks(IDLE_NS).min(tick - self.dev()).max(1);
            self.advance_ns(self.core.ns(step).max(1));
        }
    }

    fn dispatch(&self, id: u64, k: usize, len: usize, start: i64, policy: LatePolicy) -> ezsdr_kernel::module_api::Dispatched {
        let bytes = waveform_bytes(len, self.chans[k]);
        let hash = ContentHash::of_bytes(&bytes);
        let waveform = ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let node = self.core.stream_node(Dir::Tx, k);
        let at = AbsoluteDeadline::new(TimePoint::new(self.clocks[k].domain, start));
        let action = Action::TxBurst { target: target_of(&node), waveform: waveform.into(), repeat: true, at, requested_at: None, late_policy: policy, metadata: BTreeMap::new() };
        ezsdr_kernel::module_api::Dispatched::new(ActionId(id), action, Some(node))
    }

    fn book(&mut self, id: u64, k: usize, len: usize, start: i64, policy: LatePolicy) {
        let dispatched = self.dispatch(id, k, len, start, policy);
        self.control.lock().unwrap().book(dispatched);
    }

    fn stop_action(&self, id: u64, k: usize) -> ezsdr_kernel::module_api::Dispatched {
        let node = self.core.stream_node(Dir::Tx, k);
        ezsdr_kernel::module_api::Dispatched::new(ActionId(id), Action::Stop { target: Some(target_of(&node)) }, Some(node))
    }

    fn stop(&mut self, id: u64, k: usize) {
        let stop = self.stop_action(id, k);
        self.control.lock().unwrap().book(stop);
    }

    /// The booking floor of a repeat of `len` samples on stream `k` decided now, from the Provider's one composition.
    fn floor(&self, k: usize, len: usize) -> replay::BookingFloor {
        let terms = self.core.description.replay.unwrap();
        let streams = lock(&self.core.streams);
        let (stop, link) = (streams.stream(stream_key(Dir::Tx, k)).replay_stop, streams.replay.link_free_at(self.device_of(k)));
        super::floor(&self.core, &terms, self.clocks[k], len as u64, self.chans[k] as u64, self.core.now(), stop, link).expect("a floor")
    }

    /// The device stream `k` lives on (its first channel's).
    fn device_of(&self, k: usize) -> usize {
        self.core.tx_place(self.chans[..k].iter().sum()).0
    }

    fn lead(&self) -> i64 {
        self.core.ticks(self.core.description.replay.unwrap().tx_issue_lead_ns)
    }

    fn events(&self, kind: &str) -> Vec<Event> {
        self.seen.borrow_mut().extend(self.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)));
        self.seen.borrow().iter().filter(|event| event.kind.as_str() == kind).cloned().collect()
    }

    /// The Manifest's `rejected` rows so far.
    fn rejected_rows(&self) -> Vec<serde_json::Value> {
        let rows = lock(&self.core.rec).written().into_iter().find(|(name, _)| *name == "rejected").map(|(_, rows)| rows).unwrap();
        rows.as_array().unwrap().clone()
    }

    fn names(&self) -> Vec<String> {
        self.spy.names()
    }

    /// The spy's log lines of one call name, oldest first.
    fn lines(&self, name: &str) -> Vec<String> {
        self.spy.log().into_iter().filter(|line| line.split(' ').next() == Some(name)).collect()
    }

    fn plays(&self) -> Vec<ReplayEvent> {
        self.fake.replay_log().into_iter().filter(|event| matches!(event, ReplayEvent::Play { .. })).collect()
    }

    /// The Fake's play events that are not arm's zero plays (8192 samples).
    fn lease_plays(&self) -> Vec<ReplayEvent> {
        self.plays().into_iter().filter(|event| !matches!(event, ReplayEvent::Play { num_samps: 8192, no_eob: false, .. })).collect()
    }

    fn phase(&self, k: usize) -> Phase {
        self.owners[k].phase()
    }
}

/// The sample `j` of a booking of period `len` on channel `ch` of `nch`: what `waveform_bytes` holds, quantised as the Provider does.
fn expected(len: usize, nch: usize, ch: usize, j: usize) -> [i16; 2] {
    let i = (j % len) * nch + ch;
    [ezsdr_hostmem::quantize((i % 97) as f32 / 100.0), ezsdr_hostmem::quantize((i % 89) as f32 / -100.0)]
}

const LEN: usize = 4_000;
const MS: i64 = 200_000;

/// The first sample of stream `k` at or after `ms` milliseconds from the device's now.
fn ahead(o: &Own, k: usize, ms: i64) -> i64 {
    o.clocks[k].at_or_after(o.dev() + ms * MS)
}

/// The root tick sample `at` of stream `k` is at, and the instant its repeat is issued (`issue_lead` before it).
fn edge(o: &Own, k: usize, at: i64) -> (i64, i64) {
    let start = o.clocks[k].instant(at);
    (start, start - o.lead())
}

#[test]
fn rp2b_n4_the_play_is_held_until_issue_lead() {
    // RM-40: a booking is uploaded in its own time and handed to the device `issue_lead` before its start, not at receipt: no `replay_play` before `issue_due - 1`, one head play at the first wake after it,
    // carrying `at` exactly. `issue_due` is off the 200 us wake grid, so the first pass after it is the production wake (a latency of at most `IDLE`).
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let plays = o.lines("replay_play").len();
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (start, due) = edge(&o, 0, at);
    o.drive(due - 1);
    o.pass_all();
    assert_eq!(o.lines("replay_play").len(), plays, "no play before the issue edge: {:?}", o.names());
    assert_eq!(o.phase(0), Phase::Held);
    assert!(!o.lines("replay_send").is_empty() && !o.lines("replay_fullness").is_empty(), "the upload ran in its own time: {:?}", o.names());
    // At `issue_due` itself the owner claims.
    o.advance_to(due);
    o.pass_all();
    let heads = o.lines("replay_play");
    assert_eq!(heads.len(), plays + 2, "the head and its first continuation: {heads:?}");
    assert!(heads[plays].contains(&format!("at=Some({start})")) && heads[plays].contains("eob=false"), "the head carries the booking's start: {heads:?}");
    assert!(heads[plays + 1].contains("at=None"), "the continuation is untimed: {heads:?}");
    assert_eq!(o.phase(0), Phase::Issued);
    assert!(o.events(kinds::TIME_ERROR).is_empty(), "on time");
    assert!(o.lease_plays().iter().all(|event| matches!(event, ReplayEvent::Play { time_ignored: false, dropped_first: false, .. })), "the DUC honours `at`");
    stop_and_settle(&mut o, 0);
}

/// A Stop of stream `k` and the passes that settle it, the device's time advanced in 1 ms steps; the Fake is left with no port playing.
fn stop_and_settle(o: &mut Own, k: usize) {
    o.stop(9_000 + k as u64, k);
    let until = o.dev() + 300 * MS;
    while o.dev() < until && o.phase(k) != Phase::Idle {
        o.pass_all();
        o.advance_ns(1_000_000);
    }
    assert_eq!(o.phase(k), Phase::Idle, "settled");
}

#[test]
fn rp2b_n4b_production_wake_is_not_late() {
    // R3.4: a booking at its earliest start (`f.k`, whose lead is the issue lead) is not late at the first production wake after `issue_due`: the claim judges against the declared device lead only.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let f = o.floor(0, LEN);
    o.book(1, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
    let (start, due) = edge(&o, 0, f.floor.k);
    o.drive(due - 1);
    // The first wake after `issue_due`, an odd offset into the wake grid.
    o.advance_ns(o.core.ns(1) + 137_000);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Issued, "{:?} {:?}", o.names(), o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload.clone()).collect::<Vec<_>>());
    assert!(o.events(kinds::TIME_ERROR).is_empty(), "not late");
    let head = &o.lines("replay_play")[1];
    assert!(head.contains(&format!("at=Some({start})")), "{head}");
    stop_and_settle(&mut o, 0);
}

/// The names of the spy's calls from index `from`.
fn since(o: &Own, from: usize) -> Vec<String> {
    o.spy.log().into_iter().skip(from).collect()
}

fn pos_of(lines: &[String], needle: &str) -> usize {
    lines.iter().position(|line| line.contains(needle)).unwrap_or_else(|| panic!("no `{needle}` in {lines:?}"))
}

#[test]
fn rp2b_s13c_uploads_in_booking_order_whatever_owner_runs_first() {
    // RM-40: bookings upload in the order of receipt on the device link, whichever owner runs first: B (order 1) is passed first and often and takes no turn of the link before A (order 0) is through.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    o.book(2, 1, LEN, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    let from = o.spy.log().len();
    for _ in 0..3 {
        o.owners[1].pass();
    }
    assert!(since(&o, from).iter().all(|line| !line.starts_with("replay_record") && !line.starts_with("replay_send")), "B waits behind A: {:?}", since(&o, from));
    for _ in 0..8 {
        o.owners[1].pass();
        o.owners[0].pass();
        o.advance_ns(100_000);
    }
    let log = since(&o, from);
    let (a_end, b_begin) = (pos_of(&log, "replay_fullness port=0"), pos_of(&log, "replay_record port=1"));
    assert!(log.iter().position(|l| l.starts_with("replay_send port=1")).unwrap() > a_end, "{log:?}");
    assert!(b_begin > a_end, "B's record begins after A's upload was checked: {log:?}");
    assert!(log.iter().rposition(|l| l.starts_with("replay_send port=0")).unwrap() < log.iter().position(|l| l.starts_with("replay_send port=1")).unwrap());
    assert_eq!((o.phase(0), o.phase(1)), (Phase::Held, Phase::Held));
}

#[test]
fn rp2b_s13d_an_uploads_started_at_tick_is_its_first_pass_at_the_head_of_the_link() {
    // UR-30: A starts at the first pass the owner makes once its booking is at the head, B (behind A on the link) at its first pass after A's row: not before A finished, and within the step that follows it.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.book(2, 1, LEN, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    let first = o.dev();
    let step = o.core.ticks(100_000);
    for _ in 0..40 {
        o.owners[1].pass();
        o.owners[0].pass();
        o.advance_ns(100_000);
    }
    let up = replay_rows(&o, "upload");
    assert_eq!(up.len(), 2, "{up:?}");
    let [(a_start, a_end), (b_start, b_end)] = [0, 1].map(|i| (up[i]["started_at_tick"].as_i64().unwrap(), up[i]["finished_at_tick"].as_i64().unwrap()));
    assert!(a_start >= first && a_start <= first + step, "A starts at its first pass: {a_start} from {first}");
    assert!(a_end > a_start, "{a_start} {a_end}");
    assert!(b_start >= a_end && b_start <= a_end + step, "B starts behind A, at its first pass after A's row: {b_start} after {a_end}");
    assert!(b_end > b_start, "{b_start} {b_end}");
}

#[test]
fn rp2b_s13b_the_declared_schedule_is_never_written_back() {
    // RM-40, row 19: the schedule `Control` keeps holds the declared durations. A's observed upload (slower or faster than declared, by the link) changes it not at all, and a booking after A has the floor of
    // the declared schedule.
    for (link, name) in [(8_000_000u64, "slower than declared"), (380_000_000, "as declared or faster")] {
        let mut o = own(small(link), &[1, 1], &[100_000, LEN]);
        let at = ahead(&o, 0, 10_000);
        o.book(1, 0, 100_000, at, LatePolicy::DropAndFlag);
        let declared = lock(&o.core.streams).replay.uploads_of(0);
        assert_eq!(declared.len(), 1, "{name}");
        let until = o.dev() + 300 * MS;
        while o.dev() < until && o.phase(0) != Phase::Held {
            o.pass_all();
            o.advance_ns(100_000);
        }
        assert_eq!(o.phase(0), Phase::Held, "{name}: A's upload is through");
        assert_eq!(lock(&o.core.streams).replay.uploads_of(0), declared, "{name}: the observed end is not written back");
        let c = o.floor(1, LEN);
        let expected = replay::link_free_at(&declared).unwrap();
        assert!(c.floor.floor >= expected + o.lead() || c.ready >= expected - declared[0].dur, "{name}: C's floor follows the declared schedule {c:?} {expected}");
        assert_eq!(lock(&o.core.streams).replay.link_free_at(0), Some(expected), "{name}");
    }
}

#[test]
fn rp2b_s14_two_channels_start_aligned_with_their_own_waveforms() {
    // RM-40: one stream of two channels: both heads carry the same `at` and each port plays its own channel's waveform.
    let mut o = own(small(380_000_000), &[2], &[LEN]);
    let plays = o.lines("replay_play").len();
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (start, due) = edge(&o, 0, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    let heads = o.lines("replay_play");
    assert_eq!(heads.len(), plays + 4, "two heads, two continuations: {heads:?}");
    for (port, head) in [(0, &heads[plays]), (1, &heads[plays + 1])] {
        assert!(head.contains(&format!("port={port} ")) && head.contains(&format!("at=Some({start})")), "{head}");
    }
    assert!(heads[plays + 2].contains("port=0") && heads[plays + 3].contains("port=1") && heads[plays + 2].contains("at=None"), "{heads:?}");
    for (port, ch) in [(0usize, 0usize), (1, 1)] {
        for j in [0usize, 5, LEN - 1, LEN + 3] {
            assert_eq!(o.fake.replay_emitted(port, 8_192 + j as u64), Some(expected(LEN, 2, ch, j)), "port {port} sample {j}");
        }
    }
    assert_ne!(expected(LEN, 2, 0, 5), expected(LEN, 2, 1, 5), "the two channels differ");
    let log = o.lease_plays();
    assert!(log[..2].iter().all(|event| matches!(event, ReplayEvent::Play { time_ignored: false, start: s, .. } if *s == start)), "both ports start at `at`: {log:?}");
    stop_and_settle(&mut o, 0);
    let (issue, end) = (replay_rows(&o, "issue"), replay_rows(&o, "end"));
    assert_eq!((issue.len(), end.len()), (2, 2), "a row per port");
    assert!(end.iter().all(|row| row["cause"] == "stop" && row["ports"] == json!([0, 1])), "{end:?}");
    assert_eq!(burst_rows(&o).len(), 1, "one record for the stream");
}

#[test]
fn rp2b_s07a_cancel_during_a_chunk() {
    // RM-16, RM-40: a Stop on A while its chunk is on the link: the chunk returns, the record is restarted, no more sends, no play; B starts only after A's restart; and C, booked after, has the floor the
    // cancel gives (the time already spent on the wire is not given back).
    let mut o = own(small(1_000_000), &[1, 1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.book(2, 1, LEN, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    let mut declared = lock(&o.core.streams).replay.uploads_of(0);
    o.pass_all();
    o.pass_all();
    // The Stop is booked from inside the chunk's call, as another thread's Action would be.
    let (control, stop) = (o.control.clone(), o.stop_action(3, 0));
    let stopped = Arc::new(std::sync::atomic::AtomicI64::new(0));
    let (at_stop, core) = (stopped.clone(), o.core.clone());
    o.spy.on_call("replay_send", move || {
        at_stop.store(core.now(), std::sync::atomic::Ordering::SeqCst);
        control.lock().unwrap().book(stop)
    });
    o.owners[0].pass();
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Idle);
    let log = o.spy.log();
    assert_eq!(log.iter().filter(|l| l.starts_with("replay_send port=0") && l.contains("100ms")).count(), 1, "no send after the Stop: {log:?}");
    assert!(pos_of(&log, "replay_record_restart port=0") > pos_of(&log, "timeout=100ms"), "{log:?}");
    assert!(o.lease_plays().is_empty(), "no play");
    for _ in 0..4 {
        o.owners[1].pass();
        o.advance_ns(100_000);
    }
    let log = o.spy.log();
    assert!(pos_of(&log, "replay_record port=1") > pos_of(&log, "replay_record_restart port=0"), "B starts only after A's restart: {log:?}");
    assert!(o.rejected_rows().iter().any(|row| row["reason"].as_str().is_some_and(|r| r.contains("cancelled by Stop"))), "the cancelled booking is a rejected row: {:?}", o.rejected_rows());
    // C: the schedule after A's cancel at the Stop's instant (the spent time is not given back).
    replay::cancel_upload(&mut declared, 0, stopped.load(std::sync::atomic::Ordering::SeqCst), super::chunk_hold(&o.core, &o.core.description.replay.unwrap()));
    let link = lock(&o.core.streams).replay.link_free_at(0);
    assert_eq!(link, replay::link_free_at(&declared), "C's floor is computed from the cancelled schedule");
}

#[test]
fn rp2b_s07f_a_cancelled_upload_leaves_nothing_on_the_input_for_the_next_waveform() {
    // UR-13d, review of 8c-2b (Sol 1): a restart keeps what is queued on the block's input, so the samples A's last chunk left there must be gone before B's record is programmed on the same region: with 5 ms
    // of A's samples still on the input after `send` returns, B's region holds B's samples from its first sample, not A's followed by B's.
    let replay = FakeReplayConfig { input_tail_ns: 5_000_000, link_bytes_per_s: 380_000_000, ..replay_config() };
    let mut o = own(fake_config(Some(replay), vec![]), &[1], &[1_000, LEN]);
    o.book(1, 0, 1_000, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let sends = o.lines("replay_send").len();
    for _ in 0..40 {
        if o.lines("replay_send").len() == sends {
            o.pass_all();
            o.advance_ns(100_000);
        }
    }
    assert_eq!(o.lines("replay_send").len(), sends + 1, "A's chunk is on the device's input");
    assert_eq!(o.phase(0), Phase::Uploading, "A's memory has not reported full");
    o.stop(2, 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Idle, "A is cancelled");
    o.book(3, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    run_while(&mut o, 0, Phase::Idle, 100_000, 300);
    let until = o.dev() + 300 * MS;
    while o.dev() < until && o.phase(0) != Phase::Held {
        o.pass_all();
        o.advance_ns(100_000);
    }
    assert_eq!(o.phase(0), Phase::Held, "B is uploaded");
    let offset = o.fake.replay_log().iter().rev().find_map(|event| if let ReplayEvent::Record { port: 0, offset, .. } = event { Some(*offset) } else { None }).expect("B's record");
    let region = o.fake.replay_dram(offset, LEN);
    for j in [0usize, 1, 999, 1_000, 1_001, LEN - 1] {
        assert_eq!(region[j], Some(expected(LEN, 1, 0, j)), "sample {j} of B's region");
    }
}

#[test]
fn rp2b_s07g_an_input_that_does_not_land_within_the_bound_makes_the_port_unusable() {
    // UR-13d, UR-39, owner decision 2026-12-11 (Sol 1): the cancelled upload's samples are still on the input after `C` plus one chunk's link time (20 ms against about 10.7 ms): the record is not known to be
    // clean, so it is restarted but the port is unusable, and the next booking of the radio is refused with the upload text (UR-39: one constant, naming the cause). A stall at the bound, not a quiet window: the same upload with 5 ms lands (rp2b_s07f).
    let replay = FakeReplayConfig { input_tail_ns: 20_000_000, link_bytes_per_s: 380_000_000, ..replay_config() };
    let mut o = own(fake_config(Some(replay), vec![]), &[1], &[1_000, LEN]);
    o.book(1, 0, 1_000, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let sends = o.lines("replay_send").len();
    for _ in 0..40 {
        if o.lines("replay_send").len() == sends {
            o.pass_all();
            o.advance_ns(100_000);
        }
    }
    assert_eq!(o.lines("replay_send").len(), sends + 1);
    o.stop(2, 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable);
    assert!(lock(o.core.replay_block(0)).unusable_port().map(|(port, _)| port) == Some(0), "radio-wide");
    o.book(3, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    for _ in 0..8 {
        o.pass_all();
        o.advance_ns(100_000);
    }
    assert!(
        o.rejected_rows().iter().any(|row| row["reason"] == "UR-21: Replay port 0 could not be cleared of an unfinished upload; the radio is not usable until the device is opened again"),
        "{:?}",
        o.rejected_rows()
    );
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s07i_a_device_read_that_fails_during_the_drain_makes_the_port_unusable() {
    // UR-13d, UR-39, review of the Sol fix round (Opus M1, Neon M2): the drain of a cancelled upload cannot prove the input clear when a device read on the way fails (not a loss): the port is unusable
    // as for a stall, with the record restarted, and the next booking of the radio is refused with the upload text.
    for name in ["replay_fullness", "time_now"] {
        let replay = FakeReplayConfig { input_tail_ns: 5_000_000, link_bytes_per_s: 380_000_000, ..replay_config() };
        let mut o = own(fake_config(Some(replay), vec![]), &[1], &[1_000, LEN]);
        o.book(1, 0, 1_000, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
        let sends = o.lines("replay_send").len();
        for _ in 0..40 {
            if o.lines("replay_send").len() == sends {
                o.pass_all();
                o.advance_ns(100_000);
            }
        }
        assert_eq!(o.lines("replay_send").len(), sends + 1, "{name}: A's chunk is on the device's input");
        o.stop(2, 0);
        o.spy.fail_after(name, 0);
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Idle, "{name}");
        assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable, "{name}");
        assert!(o.names().contains(&"replay_record_restart".to_owned()), "{name}: the record is restarted all the same");
        o.book(3, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
        for _ in 0..8 {
            o.pass_all();
            o.advance_ns(100_000);
        }
        assert!(
            o.rejected_rows().iter().any(|row| row["reason"] == "UR-21: Replay port 0 could not be cleared of an unfinished upload; the radio is not usable until the device is opened again"),
            "{name}: {:?}",
            o.rejected_rows()
        );
        let _ = o.fake.take_replay_unconfirmed();
    }
}

#[test]
fn rp2b_s07j_a_failed_send_that_reached_the_device_makes_the_port_unusable_but_a_refusal_before_the_call_does_not() {
    // UR-13d, UR-39, owner decision 2026-12-11 (Opus M1, Neon M3): a send that failed after the call may have handed bytes to the device (their number is unknown), so the input cannot be proven clear and
    // the port is unusable at once, without a drain; a send refused before the call put nothing on the wire: the record is restarted, the port stays usable and the next booking goes through.
    for reached in [true, false] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        if reached {
            o.spy.fail_after("replay_send", 0);
        } else {
            o.spy.fail_unreached_after("replay_send", 0);
        }
        o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
        for _ in 0..8 {
            o.pass_all();
            o.advance_ns(100_000);
        }
        assert_eq!(o.phase(0), Phase::Idle, "reached {reached}");
        assert_eq!(o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload["action"].clone()).collect::<Vec<_>>(), [json!(1)], "reached {reached}");
        assert!(o.names().contains(&"replay_record_restart".to_owned()), "reached {reached}");
        assert_eq!(o.owners[0].ports()[0].state == PortState::Unusable, reached, "reached {reached}");
        o.book(2, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
        let until = o.dev() + 300 * MS;
        while o.dev() < until && o.phase(0) != Phase::Held && o.phase(0) != Phase::Idle {
            o.pass_all();
            o.advance_ns(100_000);
        }
        for _ in 0..40 {
            o.pass_all();
            o.advance_ns(100_000);
        }
        let refused =
            o.rejected_rows().iter().any(|row| row["reason"] == "UR-21: Replay port 0 could not be cleared of an unfinished upload; the radio is not usable until the device is opened again");
        assert_eq!(refused, reached, "reached {reached}: {:?}", o.rejected_rows());
        if !reached {
            assert_eq!(o.phase(0), Phase::Held, "the next booking is uploaded");
        }
        let _ = o.fake.take_replay_unconfirmed();
    }
}

#[test]
fn rp2b_s07h_a_cancel_after_the_upload_started_holds_the_link_for_one_chunk() {
    // RM-40, owner decision 2026-12-11 (Sol 1): A is cancelled by a Stop 1 ms after its upload began, with samples sent: B (behind it on the device link) may not start before `now + chunk link time`
    // (256 KiB at 380 MB/s, no `C`), not at `now`. The link the Provider keeps is the shared rule's, and the hold moves it.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.book(2, 1, LEN, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    let declared = lock(&o.core.streams).replay.uploads_of(0);
    o.owners[0].pass();
    o.advance_ns(1_000_000);
    o.owners[0].pass();
    let now = o.core.now();
    o.stop(3, 0);
    let hold = super::chunk_hold(&o.core, &o.core.description.replay.unwrap());
    let (mut held, mut plain) = (declared.clone(), declared);
    assert!(replay::cancel_upload(&mut held, 0, now, hold) && replay::cancel_upload(&mut plain, 0, now, 0));
    assert_ne!(replay::link_free_at(&held), replay::link_free_at(&plain), "the hold moves the link");
    assert_eq!(lock(&o.core.streams).replay.link_free_at(0), replay::link_free_at(&held));
}

#[test]
fn rp2b_s07k_a_cancel_with_nothing_behind_it_still_holds_the_link_for_one_chunk() {
    // RM-40, review of the Sol fix round (Neon M1): the only upload is cancelled by a Stop 1 ms after it began, with nothing queued behind it: a booking made after the cancel finds the link free at
    // `cancel + chunk link time`, not at once.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.owners[0].pass();
    o.advance_ns(1_000_000);
    o.owners[0].pass();
    let now = o.core.now();
    o.stop(2, 0);
    let hold = super::chunk_hold(&o.core, &o.core.description.replay.unwrap());
    assert!(hold > 0);
    assert_eq!(lock(&o.core.streams).replay.link_free_at(0), Some(now + hold), "the link is free one chunk after the cancel");
}

/// Records, at every `replay_fullness` call from now on, the first device tick at which booking `order` is the head of device 0's link queue.
/// It compares device ticks with `held_until` (the authority's root ticks): equal here because the test authority follows the device.
fn watch_head(spy: &Arc<ReplaySpy>, core: &Arc<Core>, order: u64, seen: &Arc<std::sync::Mutex<Option<i64>>>) {
    let (again, core, seen) = (spy.clone(), core.clone(), seen.clone());
    spy.on_call("replay_fullness", move || {
        let now = super::call::ReplayCall::new(&core, 0).now().unwrap();
        if lock(&core.streams).replay.is_head(0, order, now) {
            lock(&seen).get_or_insert(now);
        }
        watch_head(&again, &core, order, &seen);
    });
}

#[test]
fn rp2b_s07l_the_link_goes_to_the_next_upload_when_the_rule_frees_it_while_the_drain_goes_on() {
    // RM-40, UR-28b, review of the Sol fix round (Opus m2, Neon M3.3): A is cancelled with 8 ms of its samples still on the input. The shared rule frees the link `chunk link time` (0.69 ms) after the
    // cancel, so B, behind it on the device link, is the head from then on, while A's drain (until the 8 ms landed) keeps only A's port: B is not delayed past its declared floor by the drain.
    let replay = FakeReplayConfig { input_tail_ns: 8_000_000, link_bytes_per_s: 380_000_000, ..replay_config() };
    let mut o = own(fake_config(Some(replay), vec![]), &[1, 1], &[1_000, LEN]);
    o.book(1, 0, 1_000, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.book(2, 1, 1_000, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    let sends = o.lines("replay_send").len();
    for _ in 0..40 {
        if o.lines("replay_send").len() == sends {
            o.owners[0].pass();
            o.advance_ns(100_000);
        }
    }
    assert_eq!(o.lines("replay_send").len(), sends + 1, "A's chunk is on the device's input");
    let b = lock(&o.core.streams).replay.uploads_of(0)[1].order;
    assert!(!lock(&o.core.streams).replay.is_head(0, b, o.core.now()), "B waits behind A");
    let seen = Arc::new(std::sync::Mutex::new(None));
    watch_head(&o.spy, &o.core, b, &seen);
    let cancelled = super::call::ReplayCall::new(&o.core, 0).now().unwrap();
    o.stop(3, 0);
    o.owners[0].pass();
    let finished = super::call::ReplayCall::new(&o.core, 0).now().unwrap();
    let hold = super::chunk_hold(&o.core, &o.core.description.replay.unwrap());
    let head = lock(&seen).expect("B was the head while A drained");
    assert!(
        head >= cancelled + hold && head < cancelled + hold + o.core.ticks(1_500_000),
        "B is the head one chunk after the cancel, not at A's end: head {head}, cancel {cancelled}, hold {hold}, A done {finished}"
    );
    assert!(finished > head + o.core.ticks(2_000_000), "A's drain went on after that: {finished}");
}

#[test]
fn rp2b_s07m_the_link_goes_on_at_once_when_the_cancel_left_no_instant_to_wait_for() {
    // RM-40, UR-28b, second re-check (Neon M1, Opus m1): A's tombstone is gone when its owner runs, because B was booked on another stream after the hold ran out (a booking prunes the ended uploads), or because
    // the Stop found A past its issue edge and did not cancel it in the ledger. Either way the instant the rule frees the link has passed, so A's owner passes the link on before its drain, and B (behind A
    // on the device link) is the head while A's long tail (the drain stalls at its bound) still drains.
    for stop_past_the_edge in [false, true] {
        let replay = FakeReplayConfig { input_tail_ns: 40_000_000, link_bytes_per_s: 380_000_000, ..replay_config() };
        let mut o = own(fake_config(Some(replay), vec![]), &[1, 1], &[1_000, LEN]);
        let at = if stop_past_the_edge { o.floor(0, 1_000).floor.k } else { ahead(&o, 0, 10_000) };
        o.book(1, 0, 1_000, at, LatePolicy::DropAndFlag);
        let sends = o.lines("replay_send").len();
        for _ in 0..40 {
            if o.lines("replay_send").len() == sends {
                o.owners[0].pass();
                o.advance_ns(100_000);
            }
        }
        assert_eq!(o.lines("replay_send").len(), sends + 1, "A's chunk is on the device's input");
        let core = o.core.clone();
        let call = super::call::ReplayCall::new(&core, 0);
        if stop_past_the_edge {
            let (_, due) = edge(&o, 0, at);
            o.advance_to(due.max(o.dev()));
        }
        let a = lock(&o.core.streams).replay.uploads_of(0)[0].order;
        o.stop(3, 0);
        if !stop_past_the_edge {
            o.advance_ns(3_000_000);
        }
        o.book(2, 1, 1_000, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
        let b = lock(&o.core.streams).replay.uploads_of(0).last().expect("B's upload").order;
        assert!(lock(&o.core.streams).replay.freed_at(0, a).is_none(), "A's tombstone is gone (stop past the edge {stop_past_the_edge})");
        let seen = Arc::new(std::sync::Mutex::new(None));
        watch_head(&o.spy, &o.core, b, &seen);
        o.owners[0].pass();
        let finished = call.now().unwrap();
        let head = lock(&seen).unwrap_or_else(|| panic!("B was the head while A drained (stop past the edge {stop_past_the_edge})"));
        let _ = o.fake.take_replay_unconfirmed();
        assert!(finished > head + o.core.ticks(1_000_000), "A's drain went on after B became the head: head {head}, A done {finished}");
    }
}

#[test]
fn rp2b_s07n_two_cancels_in_a_row_keep_both_holds_and_the_second_ends_after_the_first_hold() {
    // RM-40, second re-check (Neon minor 1, Opus n1): A and B are cancelled by two Stops 1 ms apart, the second before A's hold has run out, with nothing behind either: the link is free when the later hold
    // ends (`cancel B + hold`, B's own cancel), never earlier than A's.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.book(2, 1, LEN, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    let mut declared = lock(&o.core.streams).replay.uploads_of(0);
    o.owners[0].pass();
    o.advance_ns(1_000_000);
    o.owners[0].pass();
    let hold = super::chunk_hold(&o.core, &o.core.description.replay.unwrap());
    let first = o.core.now();
    o.stop(3, 0);
    o.advance_ns(1_000_000);
    let second = o.core.now();
    assert!(second > first && second - first < hold, "the second cancel is before the first hold ends");
    o.stop(4, 1);
    let (a, b) = (declared[0].order, declared[1].order);
    assert!(replay::cancel_upload(&mut declared, a, first, hold) && replay::cancel_upload(&mut declared, b, second, hold));
    let free = replay::link_free_at(&declared).expect("two tombstones");
    assert_eq!(free, second + hold, "the link is free when the second cancel's own hold ends, independent of the rule's code");
    assert_eq!(lock(&o.core.streams).replay.link_free_at(0), Some(free));
}

#[test]
fn rp2b_s07o_a_port_with_an_unknown_send_is_unusable_before_the_other_ports_drain() {
    // UR-13d, UR-39, second re-check (Neon note): a two-port upload whose second port's send fails after its call, with the first port's chunk still on its input. The radio refuses (the second port is
    // unusable) from the first poll of the first port's drain on, not only after it.
    let replay = FakeReplayConfig { input_tail_ns: 5_000_000, link_bytes_per_s: 380_000_000, ..replay_config() };
    let mut o = own(fake_config(Some(replay), vec![]), &[2], &[LEN]);
    o.spy.fail_after("replay_send", 1);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let (core, flag) = (o.core.clone(), Arc::new(std::sync::Mutex::new(None)));
    let (hook_flag, spy) = (flag.clone(), o.spy.clone());
    fn watch(spy: &Arc<ReplaySpy>, core: &Arc<Core>, flag: &Arc<std::sync::Mutex<Option<bool>>>) {
        let (again, core, flag) = (spy.clone(), core.clone(), flag.clone());
        spy.on_call("replay_fullness", move || {
            lock(&flag).get_or_insert(lock(core.replay_block(0)).unusable_port().is_some());
            watch(&again, &core, &flag);
        });
    }
    watch(&spy, &core, &hook_flag);
    for _ in 0..8 {
        o.pass_all();
        o.advance_ns(100_000);
    }
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!(*lock(&flag), Some(true), "unusable at the first poll of the other port's drain");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s07p_a_port_made_unusable_by_an_upload_refuses_the_radio_at_booking_and_at_a_held_issue_edge() {
    // UR-39, second re-check (Neon minor 2): stream 1's upload could not be cleared (a failed send after its call), so the radio is unusable: stream 0, whose booking is Held, is refused at its issue edge, and a
    // booking made afterwards on stream 0 is refused when its upload would begin, both with the upload text (one text, naming the port of the stream that failed).
    let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let mut guard = 0;
    while o.phase(0) != Phase::Held && guard < 60 {
        o.owners[0].pass();
        o.advance_ns(100_000);
        guard += 1;
    }
    assert_eq!(o.phase(0), Phase::Held, "stream 0's booking is uploaded");
    o.spy.fail_after("replay_send", 0);
    o.book(2, 1, LEN, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    for _ in 0..8 {
        o.owners[1].pass();
        o.advance_ns(100_000);
    }
    assert_eq!(o.owners[1].ports()[0].state, PortState::Unusable);
    let text = "UR-21: Replay port 1 could not be cleared of an unfinished upload; the radio is not usable until the device is opened again";
    let (_, due) = edge(&o, 0, at);
    o.advance_to(due);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Idle, "the Held booking is refused at its issue edge");
    assert!(o.rejected_rows().iter().any(|row| row["reason"] == text), "{:?}", o.rejected_rows());
    let before = o.rejected_rows().len();
    o.book(3, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    for _ in 0..8 {
        o.owners[0].pass();
        o.advance_ns(100_000);
    }
    assert!(o.rejected_rows()[before..].iter().any(|row| row["reason"] == text), "{:?}", o.rejected_rows());
    let _ = o.fake.take_replay_unconfirmed();
}

/// #158: the device tick of stream 1's first `replay_record port=1`, passing only stream 1's owner, the clock 50 us on after each pass (`Own::lines` matches the first word only).
fn s07_b_first_record(o: &mut Own) -> i64 {
    let records = |o: &Own| o.spy.log().iter().filter(|line| line.starts_with("replay_record port=1")).count();
    for _ in 0..200 {
        let before = records(o);
        o.owners[1].pass();
        if records(o) > before {
            return o.dev();
        }
        o.advance_ns(50_000);
    }
    panic!("B never began its record: {:?}", o.spy.log());
}

/// #158: A (stream 0) and B (stream 1) booked, B begun and waiting behind A on the device link; returns A's order.
fn s07_a_then_b(config: FakeConfig) -> (Own, u64) {
    let mut o = own(config, &[1, 1], &[1_000, LEN]);
    o.book(1, 0, 1_000, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.book(2, 1, 1_000, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    o.owners[1].pass();
    assert_eq!(o.phase(1), Phase::Uploading, "B is begun");
    let a = lock(&o.core.streams).replay.uploads_of(0)[0].order;
    (o, a)
}

/// #158: B's first record is at the first 50 us step at or after `freed`, not before it and not a step later.
fn assert_b_at_freed(o: &mut Own, freed: i64, what: &str) {
    let first = s07_b_first_record(o);
    assert!(first >= freed, "{what}: B began at {first}, before the link was freed at {freed}");
    assert!(first < freed + o.core.ticks(50_000), "{what}: B began at {first}, later than one step after {freed}");
}

#[test]
fn rp2b_s07q_a_drain_that_ends_early_still_holds_the_link_until_the_rule_frees_it() {
    // UR-28b, RM-40, #158 (path 1): A's record is cancelled with one chunk on the input and its drain ends at once; A's owner returns before the hold, and B (behind A on the
    // device link) does not begin its record before `freed`, nor later than one test step after it.
    let (mut o, a) = s07_a_then_b(small(380_000_000));
    let sends = o.lines("replay_send").len();
    for _ in 0..40 {
        if o.lines("replay_send").len() == sends {
            o.owners[0].pass();
            o.advance_ns(100_000);
        }
    }
    assert_eq!(o.lines("replay_send").len(), sends + 1, "A's chunk is on the device's input");
    o.stop(3, 0);
    let freed = lock(&o.core.streams).replay.freed_at(0, a).expect("A's tombstone");
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Idle);
    assert!(o.dev() < freed, "A's owner returned before the hold ended");
    assert_b_at_freed(&mut o, freed, "early drain");
}

#[test]
fn rp2b_s07r_a_cancel_before_any_record_holds_the_link_until_the_rule_frees_it() {
    // UR-28b, RM-40, #158 (path 2): A's owner begins its booking but records nothing (only arm's zero region is recorded); a Stop then cancels A, and B waits for `freed`.
    let (mut o, a) = s07_a_then_b(small(380_000_000));
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Uploading);
    assert_eq!(o.spy.log().iter().filter(|line| line.starts_with("replay_record port=0")).count(), 1, "A has not recorded yet: {:?}", o.spy.log());
    o.stop(3, 0);
    let freed = lock(&o.core.streams).replay.freed_at(0, a).expect("A's tombstone");
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Idle);
    assert_b_at_freed(&mut o, freed, "no record");
}

#[test]
fn rp2b_s07s_a_send_that_may_have_reached_the_device_holds_the_link_until_the_rule_frees_it() {
    // UR-28b, RM-40, UR-39, #158 (path 3): A's first send fails after its call may have reached the device, so the port is unusable at once with no drain; B still waits for `freed`.
    let (mut o, a) = s07_a_then_b(small(380_000_000));
    o.spy.fail_after("replay_send", 0);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Uploading, "A is begun");
    for _ in 0..8 {
        o.owners[0].pass();
        if o.phase(0) == Phase::Idle {
            break;
        }
        o.advance_ns(100_000);
    }
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable, "the failed send leaves the port unusable");
    let freed = lock(&o.core.streams).replay.freed_at(0, a).expect("A's tombstone");
    assert!(freed > o.dev(), "the hold is still ahead: freed {freed}, device {}", o.dev());
    assert_b_at_freed(&mut o, freed, "unknown send");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s07t_an_upload_refused_after_it_landed_holds_the_link_until_the_rule_frees_it() {
    // UR-28b, RM-40, #158 (path 4): A's memory reads full but the finish time read fails (rp2b_u06c's shape); the upload is refused with the port usable (plain restart), and B waits for `freed`.
    let (mut o, a) = s07_a_then_b(small(380_000_000));
    o.spy.short_fullness(4);
    for _ in 0..4 {
        o.owners[0].pass();
    }
    let spy = o.spy.clone();
    o.spy.on_call("replay_fullness", move || {
        spy.short_fullness(0);
        spy.fail_after("time_now", 0);
    });
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Idle, "refused, not held");
    assert_eq!(o.owners[0].ports()[0].state, PortState::Idle, "landed: plain restart");
    let freed = lock(&o.core.streams).replay.freed_at(0, a).expect("A's tombstone");
    assert!(freed > o.dev(), "the hold is still ahead: freed {freed}, device {}", o.dev());
    assert_b_at_freed(&mut o, freed, "landed then refused");
}

#[test]
fn rp2b_s07u_a_booking_cancelled_before_its_owner_began_it_holds_the_link_until_the_rule_frees_it() {
    // UR-28b, RM-40, #158 (path 6): A is still in its stream's list (never begun, head of the link queue since admission) when a Stop cancels it; B waits for `freed`.
    let (mut o, a) = s07_a_then_b(small(380_000_000));
    o.owners[1].pass();
    assert!(o.spy.log().iter().all(|line| !line.starts_with("replay_record port=1")), "B waits behind A: {:?}", o.spy.log());
    o.stop(3, 0);
    let freed = lock(&o.core.streams).replay.freed_at(0, a).expect("A's tombstone");
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Idle);
    assert_b_at_freed(&mut o, freed, "cancelled in the list");
}

#[test]
fn rp2b_s07v_a_cancel_of_an_uploaded_booking_does_not_pause_the_next_upload() {
    // UR-28b, RM-40, #158 (S7): A left the link queue at its upload's end (`Held`); a Stop of A later leaves a live tombstone but holds nothing, so B's next chunk goes at once.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN, 200_000]);
    o.book(1, 0, LEN, ahead(&o, 0, 30_000), LatePolicy::DropAndFlag);
    let mut guard = 0;
    while o.phase(0) != Phase::Held && guard < 60 {
        o.owners[0].pass();
        o.advance_ns(100_000);
        guard += 1;
    }
    assert_eq!(o.phase(0), Phase::Held, "A's upload is through");
    let a = lock(&o.core.streams).replay.uploads_of(0)[0].order;
    o.book(2, 1, 200_000, ahead(&o, 1, 30_000), LatePolicy::DropAndFlag);
    let sends = |o: &Own| o.spy.log().iter().filter(|line| line.starts_with("replay_send port=1")).count();
    for _ in 0..20 {
        if sends(&o) == 1 {
            break;
        }
        o.owners[1].pass();
        o.advance_ns(100_000);
    }
    assert_eq!(sends(&o), 1, "B is uploading");
    o.stop(3, 0);
    assert!(lock(&o.core.streams).replay.freed_at(0, a).is_some_and(|at| at > o.core.now()), "A's tombstone is live");
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Idle);
    o.owners[1].pass();
    assert_eq!(sends(&o), 2, "B's next chunk at once");
}

/// Guard (no row kills it): a loss during the hold is not delayed by the hold.
#[test]
fn rp2b_s07w_a_loss_during_the_hold_ends_the_waiting_upload_at_once() {
    // UR-28b, UR-29, #158 (S8): the device is lost while A's cancelled head holds the link; B's owner enters Lost in its next pass, with no device call and no record.
    let (mut o, a) = s07_a_then_b(small(380_000_000));
    o.owners[0].pass();
    o.stop(3, 0);
    let freed = lock(&o.core.streams).replay.freed_at(0, a).expect("A's tombstone");
    o.owners[0].pass();
    lose(&o);
    let before = o.dev();
    o.owners[1].pass();
    assert_eq!(o.phase(1), Phase::Lost);
    assert_eq!(o.dev(), before, "no device-time wait");
    assert!(o.dev() < freed, "the hold had not passed");
    assert!(o.spy.log().iter().all(|line| !line.starts_with("replay_record port=1")), "B began no record: {:?}", o.spy.log());
}

/// Guard: a Provider stop during the hold is not delayed by the hold.
#[test]
fn rp2b_s07x_a_provider_stop_during_the_hold_is_not_delayed() {
    // UR-28b, UR-26, #158 (S9): a Provider::stop cancels stream 1's begun booking during A's hold and shuts its owner down within the hold, with no wait for `freed`.
    let (mut o, a) = s07_a_then_b(small(380_000_000));
    o.owners[0].pass();
    o.stop(3, 0);
    let freed = lock(&o.core.streams).replay.freed_at(0, a).expect("A's tombstone");
    o.owners[0].pass();
    let before = o.dev();
    let hold = super::chunk_hold(&o.core, &o.core.description.replay.unwrap());
    lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 1)).book.list.halt(ezsdr_radio::CancelReason::ProviderStop);
    o.owners.remove(1).shutdown();
    assert!(o.dev() - before < hold, "the shutdown did not wait for the hold");
    assert!(before < freed, "the hold was still ahead");
}

#[test]
fn rp2b_s07y_the_hold_ends_exactly_at_the_tombstone_instant() {
    // UR-28b, RM-40, #158 (boundary): after the cancelled head leaves, the next upload is not the head one tick before its tombstone's instant, and is the head at it.
    let (mut o, a) = s07_a_then_b(small(380_000_000));
    let b = lock(&o.core.streams).replay.uploads_of(0)[1].order;
    o.owners[0].pass();
    o.stop(3, 0);
    let freed = lock(&o.core.streams).replay.freed_at(0, a).expect("A's tombstone");
    o.owners[0].pass();
    let streams = lock(&o.core.streams);
    assert!(!streams.replay.in_link(0, a), "A left the link queue");
    assert!(!streams.replay.is_head(0, b, freed - 1), "B is not the head one tick before freed");
    assert!(streams.replay.is_head(0, b, freed), "B is the head at freed");
}

#[test]
fn rp2b_s07z_an_earlier_tombstone_never_shortens_the_hold() {
    // UR-28b, RM-40, #158 (Neon M1): Stop B at t1, Stop A (the head) at t2 within B's hold, then book C. A leaves first and holds the link to freed(A); B's owner next leaves B (now head) with the
    // earlier freed(B), which must not shorten the hold: C begins no record before freed(A), and begins one at it.
    let mut o = own(small(380_000_000), &[1, 1], &[1_000, LEN]);
    o.book(1, 0, 1_000, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.book(2, 1, 1_000, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Uploading, "A is begun at the head");
    let (a, b) = {
        let streams = lock(&o.core.streams);
        let up = streams.replay.uploads_of(0);
        (up[0].order, up[1].order)
    };
    o.stop(3, 1);
    let freed_b = lock(&o.core.streams).replay.freed_at(0, b).expect("B's tombstone");
    let t1 = o.core.now();
    o.advance_ns(100_000);
    o.stop(4, 0);
    let t2 = o.core.now();
    let freed_a = lock(&o.core.streams).replay.freed_at(0, a).expect("A's tombstone");
    assert!(t1 < t2 && t2 - t1 < freed_b - t1 && freed_b < freed_a, "the two Stops lie within one hold: t1 {t1}, t2 {t2}, freed B {freed_b}, freed A {freed_a}");
    o.book(5, 0, 1_000, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let records = |o: &Own| o.spy.log().iter().filter(|line| line.starts_with("replay_record port=0")).count();
    let before = records(&o);
    o.owners[0].pass();
    assert_eq!(lock(&o.core.streams).replay.freed_at(0, a), Some(freed_a), "A's tombstone survives its owner's pass");
    o.owners[1].pass();
    assert_eq!(lock(&o.core.streams).replay.freed_at(0, b), Some(freed_b), "B's tombstone survives its owner's pass");
    let mid = freed_b + o.core.ticks(50_000);
    assert!(mid < freed_a, "the probe is inside A's hold: mid {mid}, freed A {freed_a}");
    o.advance_to(mid);
    o.owners[0].pass();
    assert_eq!(records(&o), before, "C began its record before A's hold ends at {freed_a}");
    o.advance_to(freed_a);
    o.owners[0].pass();
    assert_eq!(records(&o), before + 1, "C begins its record at A's hold end");
}

#[test]
fn rp2b_s07b_a_chunk_waits_at_most_100_ms_and_a_stop_during_it_ends_the_owner() {
    // INFERRED (Q5): a chunk's call waits at most 100 ms (host time), apart from the whole upload's deadline, so that `Provider::stop` never waits out a slow link: a slow upload takes several calls, each
    // within the bound, and the shutdown with a Stop booked ends within its bound with the record restarted.
    let mut o = own(small(100_000), &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.pass_all();
    o.pass_all();
    let before = o.dev();
    o.pass_all();
    let waited = o.core.ns(o.dev() - before);
    assert!(waited <= 100_000_000 + 1_000, "a chunk call waited {waited} ns");
    assert!(o.lines("replay_send")[1..].iter().all(|line| line.contains("timeout=100ms")), "{:?}", o.lines("replay_send"));
    assert_eq!(o.phase(0), Phase::Uploading);
    o.stop(2, 0);
    let owner = o.owners.remove(0);
    owner.shutdown();
    assert!(o.spy.names().contains(&"replay_record_restart".to_owned()), "{:?}", o.names());
    assert!(!lock(o.core.replay_block(0)).unconfirmed());
}

#[test]
fn rp2b_s07c_short_sends_fullness_and_failed_uploads() {
    // UR-3b, UR-13d: a short send is resumed with the rest; a port that has not landed everything is not held until its memory does; a failed or timed-out upload is refused with its Action id, its record
    // restarted, and a later booking proceeds.
    // (1) a short send lands in full, and a fullness one word short once delays the hold by a pass.
    let config = FakeConfig { faults: vec![FakeFault::ReplaySendShort(1), FakeFault::ReplayUploadShort(0)], ..small(380_000_000) };
    let mut o = own(config, &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let mut passes = 0;
    while o.phase(0) != Phase::Held && passes < 40 {
        o.pass_all();
        o.advance_ns(100_000);
        passes += 1;
    }
    assert_eq!(o.phase(0), Phase::Held);
    assert!(o.lines("replay_send").len() >= 2, "{:?}", o.lines("replay_send"));
    let tile = replay::tile_samples(LEN as u64, o.core.description.repeat_max_samples).unwrap() as usize;
    let dram = o.fake.replay_dram(0, tile);
    assert!(dram.iter().enumerate().all(|(j, s)| *s == Some(expected(LEN, 1, 0, j))), "the whole tiling landed");
    assert!(o.lines("replay_fullness").len() >= 2, "the short fullness was asked again");
    // (2) a port that never reports its memory full: refused at the deadline; the samples it was handed never landed within the bound, so its input is not known to be clean (owner, 2026-12-11): the port is unusable and a later booking is refused.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.spy.short_fullness(8);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let until = o.dev() + 2_000 * MS;
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading);
    while o.dev() < until && o.phase(0) != Phase::Idle {
        o.pass_all();
        o.advance_ns(5_000_000);
    }
    assert_eq!(o.phase(0), Phase::Idle, "refused at the deadline");
    assert!(o.names().contains(&"replay_record_restart".to_owned()));
    assert_eq!(o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload["action"].clone()).collect::<Vec<_>>(), [json!(1)]);
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable);
    o.spy.short_fullness(0);
    o.book(2, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    for _ in 0..8 {
        o.pass_all();
        o.advance_ns(100_000);
    }
    assert_eq!(o.phase(0), Phase::Idle, "a later booking is refused");
    assert!(
        o.rejected_rows().iter().any(|row| row["reason"] == "UR-21: Replay port 0 could not be cleared of an unfinished upload; the radio is not usable until the device is opened again"),
        "{:?}",
        o.rejected_rows()
    );
    let _ = o.fake.take_replay_unconfirmed();
    // (3) a send that failed after it may have reached the device (owner, 2026-12-11): refused with the id, its record restarted, the port unusable (the bytes it handed over are not counted).
    for (config, name) in [(FakeConfig { faults: vec![FakeFault::ReplayUploadFails(1)], ..small(380_000_000) }, "failed")] {
        let mut o = own(config, &[1], &[LEN]);
        o.book(7, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
        for _ in 0..8 {
            o.pass_all();
            o.advance_ns(100_000);
        }
        assert_eq!(o.phase(0), Phase::Idle, "{name}");
        assert_eq!(o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload["action"].clone()).collect::<Vec<_>>(), [json!(7)], "{name}");
        assert!(o.names().contains(&"replay_record_restart".to_owned()), "{name}");
        assert!(!lock(&o.core.streams).replay.holds(0), "{name}: the booking left the ledger");
        assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable, "{name}");
        let _ = o.fake.take_replay_unconfirmed();
    }
    // (4) a loss in an upload: no call after it.
    let mut o = own(FakeConfig { faults: vec![FakeFault::ReplayUploadLost(1)], ..small(380_000_000) }, &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    for _ in 0..4 {
        o.pass_all();
        o.advance_ns(100_000);
    }
    assert_eq!(o.phase(0), Phase::Lost);
    let calls = o.spy.log().len();
    for _ in 0..4 {
        o.pass_all();
        o.advance_ns(1_000_000);
    }
    assert_eq!(o.spy.log().len(), calls, "no call after the loss");
    assert_eq!(lost_events(&o), 1);
}

fn lost_events(o: &Own) -> usize {
    o.events(ezsdr_kernel::event::EventKind::DEVICE_LOST).len()
}

/// Passes (with the clock moved `step_ns` after each) until stream 0's owner leaves `phase`, at most `cap_ms` of device time.
fn run_while(o: &mut Own, k: usize, phase: Phase, step_ns: i64, cap_ms: i64) {
    let until = o.dev() + cap_ms * MS;
    while o.dev() < until && o.phase(k) == phase {
        o.pass_all();
        if o.phase(k) == phase {
            o.advance_ns(step_ns);
        }
    }
}

/// A slow upload (a 100 000-sample repeat at 8 MB/s takes about 50 ms, the declared time about 11 ms) of a booking at its earliest start, held at `Uploading` past its issue edge.
fn slow(policy: LatePolicy, config: FakeConfig) -> (Own, i64, i64) {
    let mut o = own(config, &[1], &[100_000]);
    let f = o.floor(0, 100_000);
    o.book(1, 0, 100_000, f.floor.k, policy);
    let (target, due) = edge(&o, 0, f.floor.k);
    o.pass_all();
    run_while(&mut o, 0, Phase::Uploading, 100_000, 5);
    assert!(o.dev() >= due || o.phase(0) != Phase::Uploading);
    (o, target, due)
}

#[test]
fn rp2b_s13e_the_claim_floor_adds_the_lead_before_rounding() {
    // UR-28b, review of 8c-2b (Sol 3): at 200 MHz / 3 (3 root ticks per sample) the device lead is not a whole number of samples, so a claim at `instant(k) - lead` is exactly on time for sample `k`; rounding
    // the claim's tick to a sample first moved the floor a whole sample past `k` and dropped the repeat.
    let o = own_n(small(380_000_000), &[1], &[LEN], 3);
    let (clock, lead) = (o.clocks[0], o.core.device_lead());
    assert_ne!(lead % 3, 0, "the lead is not a whole number of samples at this rate");
    let k = o.clocks[0].at_or_after(o.dev() + 10 * MS);
    for now in [clock.instant(k) - lead, clock.instant(k) - lead - 1, clock.instant(k) - lead - 2] {
        assert_eq!(super::claim_floor(&o.core, clock, now).unwrap().k, k, "now = instant(k) - lead - {}", clock.instant(k) - lead - now);
    }
    assert_eq!(super::claim_floor(&o.core, clock, clock.instant(k) - lead + 1).unwrap().k, k + 1, "a tick later the sample is missed");
}

#[test]
fn rp2b_s13_slow_upload_is_late_at_the_claim_and_the_policy_decides() {
    // R3.4: the upload is still on the link at `issue_due`: no play. At its end the owner claims with the device's time then: send-asap moves the start to the first sample at or after `now + device lead`
    // (`Play.at` is that sample's instant) with one TIME_ERROR{send_asap, late_by}; drop plays nothing, tells TIME_ERROR{drop} and leaves the ledger (carry-in m1).
    let (mut o, target, due) = slow(LatePolicy::SendAsapAndFlag, small(8_000_000));
    assert!(o.dev() >= due && o.phase(0) == Phase::Uploading, "the upload is incomplete at the edge");
    assert_eq!(o.lines("replay_play").len(), 1, "no play yet (the arm's zero play only)");
    run_while(&mut o, 0, Phase::Uploading, 100_000, 400);
    run_while(&mut o, 0, Phase::Held, 100_000, 5);
    assert_eq!(o.phase(0), Phase::Issued);
    let claimed = o.owners[0].ports()[0].accepted[0].tick_before;
    let floor = super::claim_floor(&o.core, o.clocks[0], claimed).unwrap();
    assert!(floor.k > o.clocks[0].at_or_after(target), "late");
    let head = &o.lines("replay_play")[1];
    assert!(head.contains(&format!("at=Some({})", o.clocks[0].instant(floor.k))), "{head}");
    let errors = o.events(kinds::TIME_ERROR);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].payload["outcome"], json!("send_asap"));
    // RM-11 (#156): timed at the Authority's now on the transmit clock, floored.
    let (clock, now) = (o.clocks[0], o.core.now());
    assert_eq!(errors[0].time, TimePoint::new(clock.domain, (now - clock.origin).div_euclid(clock.n)), "{errors:?}");
    let late = o.core.late_by_in(o.core.root, floor.floor - target).unwrap().ticks_in(ClockDomainId::HOST_MONOTONIC).unwrap();
    assert_eq!(errors[0].payload["late_by_ns"], json!(late));
    assert_eq!(errors[0].payload["starts_at"], json!(TimePoint::new(clock.domain, floor.k)), "the start the claim gave it");
    assert_eq!(lock(&o.core.streams).replay.start_of(0), Some(floor.k), "the ledger follows the moved booking");
    stop_and_settle(&mut o, 0);
    // Drop: nothing is played, and the booking is out of the ledger.
    let (mut o, _, _) = slow(LatePolicy::DropAndFlag, small(8_000_000));
    run_while(&mut o, 0, Phase::Uploading, 100_000, 400);
    run_while(&mut o, 0, Phase::Held, 100_000, 5);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!(o.lines("replay_play").len(), 1, "nothing played");
    assert_eq!(o.events(kinds::TIME_ERROR)[0].payload["outcome"], json!("drop"));
    assert!(!lock(&o.core.streams).replay.holds(0), "the dropped booking left the ledger");
    o.stop(5, 0);
    assert!(lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).replay_stop.is_none(), "a Stop after the drop does not radiate");
}

#[test]
fn rp2b_n4d_the_claim_is_late_by_the_device_lead_to_the_tick() {
    // R3.4 boundary: judged by the shared `start_floor` with the device lead and `late_outcome`: the claim at `instant(at) - lead` is on time, one tick later it is late.
    let o = own(small(380_000_000), &[1], &[LEN]);
    let (clock, lead) = (o.clocks[0], o.core.device_lead());
    let at = clock.at_or_after(o.dev() + 400 * MS);
    let target = clock.instant(at);
    for (now, on_time) in [(target - lead - 1, true), (target - lead, true), (target - lead + 1, false)] {
        let floor = super::claim_floor(&o.core, clock, now).unwrap();
        let outcome = replay::late_outcome(LatePolicy::DropAndFlag, at, floor, target, |behind| o.core.late_by_in(o.core.root, behind)).unwrap();
        assert_eq!(matches!(outcome, ezsdr_kernel::stream::LateOutcome::OnTime {}), on_time, "claim at target - lead {:+}", now - (target - lead));
    }
}

#[test]
fn rp2b_m1_a_refused_upload_frees_the_ledger_and_the_link() {
    // Carry-in m1 (Opus, 2b-1): a booking the owner refuses after admission leaves the ledger and gives back its share of the declared link schedule (as a cancel), so a Stop does not count it as issued and
    // the next floor does not wait for it.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.spy.fail_unreached_after("replay_send", 0);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    assert_eq!(lock(&o.core.streams).replay.uploads_of(0).len(), 1);
    for _ in 0..4 {
        o.pass_all();
        o.advance_ns(100_000);
    }
    assert!(!lock(&o.core.streams).replay.holds(0));
    let left = lock(&o.core.streams).replay.uploads_of(0);
    assert!(left.len() == 1 && left[0].dur == 0, "the link schedule holds only the cancel's tombstone, of no duration: {left:?}");
    o.stop(2, 0);
    assert!(lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).replay_stop.is_none(), "a Stop after the refusal does not radiate");
}

#[test]
fn rp2b_s14b_a_refused_issue_call_settles_every_accepted_port() {
    // R3.3, mech: a call of the issue refused or failed on a two-port stream: every port that accepted a command is STOPped (its own tick), its UNDERFLOW read, zero-played and the matched ACK read before the
    // stream is idle and before the share is reused; a port with nothing accepted gets no STOP and no zero play; no port is left playing and the next repeat's first play honours its `at`. The arm's zero
    // plays are calls 0 and 1: heads are 2 and 3, first continuations 4 and 5.
    #[allow(clippy::type_complexity)]
    let cases: [(&str, Vec<FakeFault>, Option<usize>, Vec<usize>, usize); 5] = [
        ("head p0 error", vec![], Some(2), vec![], 0),
        ("head p1 queue full", vec![FakeFault::ReplayOpFailed(3)], None, vec![0], 1),
        ("head p1 error", vec![], Some(3), vec![0], 1),
        ("continuation p0 error", vec![], Some(4), vec![0, 1], 0),
        ("continuation p1 queue full", vec![FakeFault::ReplayOpFailed(5)], None, vec![0, 1], 1),
    ];
    for (name, faults, spy_fail, accepted, refused_port) in cases {
        let mut o = own(FakeConfig { faults, ..small(380_000_000) }, &[2], &[LEN]);
        if let Some(n) = spy_fail {
            let made = o.spy.seen_counts().get("replay_play").copied().unwrap_or(0);
            o.spy.fail_unreached_after("replay_play", n - made);
        }
        let from = o.spy.log().len();
        let drain0 = lock(o.core.replay_block(0)).drains();
        let at = ahead(&o, 0, 10_000);
        o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
        let (_, due) = edge(&o, 0, at);
        o.drive(due + o.core.ticks(2 * IDLE_NS));
        run_while(&mut o, 0, Phase::Settling, 1_000_000, 300);
        assert_eq!(o.phase(0), Phase::Idle, "{name}");
        let log = since(&o, from);
        for port in 0..2usize {
            let touched = accepted.contains(&port) as usize;
            assert_eq!(log.iter().filter(|l| l.starts_with(&format!("replay_stop port={port}"))).count(), touched, "{name}: STOP of port {port}: {log:?}");
            assert_eq!(
                log.iter().filter(|l| l.starts_with(&format!("replay_play port={port} ")) && l.contains("num=8192") && l.contains("eob=true")).count(),
                touched,
                "{name}: zero play of port {port}"
            );
            assert!(!o.fake.replay_playing(port), "{name}: port {port} left playing");
        }
        assert_eq!(o.fake.take_replay_unconfirmed(), None, "{name}");
        assert_eq!(o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload["action"].clone()).collect::<Vec<_>>(), [json!(1)], "{name}");
        // R7's text names the port that refused: a full queue as such, a device error with the device's message.
        let reasons: Vec<String> = o.rejected_rows().iter().filter_map(|row| row["reason"].as_str().map(str::to_owned)).collect();
        let expected = if spy_fail.is_some() { format!("UR-21: the device refused the repeat on port {refused_port}: ") } else { super::tx::text::issue_queue_full(refused_port) };
        assert!(reasons.iter().any(|r| r.starts_with(&expected)), "{name}: {reasons:?}");
        assert!(!lock(&o.core.streams).replay.holds(0), "{name}");
        // The Manifest: every port's `end` row says whether a command was accepted on it, the cause is `cancelled`, and no burst was counted.
        let end = replay_rows(&o, "end");
        assert_eq!(end.len(), 2, "{name}: {end:?}");
        for row in &end {
            let port = row["port"].as_u64().unwrap() as usize;
            assert_eq!((row["cause"].as_str(), row["radiated"].as_bool()), (Some("cancelled"), Some(accepted.contains(&port))), "{name}: {row:?}");
        }
        assert!(burst_rows(&o).is_empty(), "{name}");
        // The share is reused only after the zero play's acknowledgement: each accepted port's `BurstAck` was drained (a raw row of a later drain than the booking's start) before the stream was idle.
        let rows = lock(&o.core.rec).device_async.to_vec();
        let acks = rows.iter().filter(|row| row["code"] == "BurstAck" && row["drain"].as_u64().unwrap() > drain0 && accepted.contains(&(row["channel"].as_u64().unwrap() as usize))).count();
        assert_eq!(acks, accepted.len(), "{name}: every zero play was acknowledged before the stream was idle");
        let next = ahead(&o, 0, 10_000);
        let mark = o.spy.log().len();
        o.book(2, 0, LEN, next, LatePolicy::DropAndFlag);
        o.drive(o.dev() + 5 * MS);
        let after = since(&o, mark);
        assert!(after.iter().any(|l| l.starts_with("replay_record port=0")), "{name}: the next booking proceeds: {after:?}");
    }
}

#[test]
fn rp2b_s16_a_refused_first_play_starts_nothing() {
    // Q13: a first play refused (queue full, or an error before the call reached the device) on a one-port stream: nothing was accepted, nothing radiates and no port is stopped; the booking is a rejected command with its id and a later one proceeds.
    for (name, faults, spy_fail) in [("op failed", vec![FakeFault::ReplayOpFailed(1)], None), ("error", vec![], Some(1))] {
        let mut o = own(FakeConfig { faults, ..small(380_000_000) }, &[1], &[LEN]);
        if let Some(n) = spy_fail {
            let made = o.spy.seen_counts().get("replay_play").copied().unwrap_or(0);
            o.spy.fail_unreached_after("replay_play", n - made);
        }
        let at = ahead(&o, 0, 10_000);
        o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
        let (_, due) = edge(&o, 0, at);
        o.drive(due + o.core.ticks(2 * IDLE_NS));
        assert_eq!(o.phase(0), Phase::Idle, "{name}");
        assert!(o.lease_plays().is_empty() && o.lines("replay_stop").is_empty(), "{name}: nothing started");
        assert_eq!(o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload["action"].clone()).collect::<Vec<_>>(), [json!(1)], "{name}");
        assert!(!lock(&o.core.streams).replay.holds(0), "{name}");
        o.book(2, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Uploading, "{name}: a later booking proceeds");
    }
}

#[test]
fn rp2b_s11b_a_loss_published_between_the_check_and_the_call_is_refused_by_the_bundle() {
    // UR-29, row 61: a loss published after `ReplayCall`'s check and before its call (the probe runs there) is refused by the Bundle's admission: the leaf is not reached (the spy, one layer above the leaf,
    // sees no call) and the Bundle counts one refusal; exactly one DEVICE_LOST; the owner is `Lost`.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.pass_all();
    let calls = o.spy.log().len();
    let refusals = o.core.device.refusals();
    let (core, once) = (o.core.clone(), std::sync::atomic::AtomicBool::new(false));
    super::super::test_support::probe(&o.core, "replay_call_checked", move |_| {
        if !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
            core.publish_loss(&crate::device::DeviceError { lost: true, message: "test: another owner's call was lost".to_owned(), device: Some(0), reached: true });
        }
    });
    o.pass_all();
    assert_eq!(o.spy.log().len(), calls, "the leaf was not reached");
    assert_eq!(o.core.device.refusals(), refusals + 1, "the Bundle refused the call");
    assert_eq!(o.phase(0), Phase::Lost);
    assert_eq!(lost_events(&o), 1);
}

#[test]
fn rp2b_f7_an_unconfirmed_port_keeps_the_device_and_a_confirmed_teardown_frees_it() {
    // R3.7: a teardown with a port whose stop the owner could not confirm marks the device (kept, not freed: its reclaim STOPs and drains before it frees), exactly once, in `cleanup`, after the owner ended; a
    // confirmed teardown never marks it.
    for (withheld, marks) in [(true, 1usize), (false, 0)] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let at = ahead(&o, 0, 10_000);
        o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
        let (_, due) = edge(&o, 0, at);
        o.drive(due + o.core.ticks(2 * IDLE_NS));
        assert_eq!(o.phase(0), Phase::Issued);
        if withheld {
            o.spy.withhold_acks();
        }
        o.stop(2, 0);
        o.owners.remove(0).shutdown();
        assert_eq!(o.spy.mark_losts(), 0, "the owner itself marks nothing");
        ezsdr_kernel::module_api::Provider::cleanup(&mut o.radio);
        assert_eq!(o.spy.mark_losts(), marks, "withheld acks: {withheld}");
    }
}

#[test]
fn rp2b_n3b_a_late_report_of_an_earlier_stop_confirms_nothing_of_this_runs() {
    // Carry-in n3 (2b-2 re-check): the owner matches reports to its own commands by tick and drain: a report of a port left playing before arm that arrives after `s + W` (an UNDERFLOW ticked before this STOP, a
    // BurstAck before the zero play, one drained before the STOP) neither confirms this Run's STOP nor closes its zero play; only its own reports do.
    use crate::device::{TxCode, TxReport};
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    o.stop(2, 0);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Settling);
    let PortState::Stopping { t0, after } = o.owners[0].ports()[0].state else { panic!("stopping: {:?}", o.owners[0].ports()[0].state) };
    let zeros = |o: &Own| o.lines("replay_play").iter().filter(|l| l.contains("num=8192") && l.contains("eob=true")).count();
    let before = zeros(&o);
    {
        let mut block = lock(o.core.replay_block(0));
        block.inject(0, TxReport { code: TxCode::Underflow, tick: Some(t0 - 1), channel: 0 }, after + 1);
        block.inject(0, TxReport { code: TxCode::Underflow, tick: Some(t0 + 10), channel: 0 }, after);
        block.inject(0, TxReport { code: TxCode::BurstAck, tick: Some(t0 - 5), channel: 0 }, after + 1);
    }
    o.owners[0].pass();
    assert_eq!(zeros(&o), before, "no zero play on a stale UNDERFLOW");
    assert!(matches!(o.owners[0].ports()[0].state, PortState::Stopping { .. }));
    // Its own reports: the Fake's UNDERFLOW after the window, then the ACK.
    run_while(&mut o, 0, Phase::Settling, 1_000_000, 300);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!(zeros(&o), before + 1);
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_t01_the_phase_table_of_the_first_play() {
    // §2.2, one row per transition reachable before the lease, and no device call in a phase with nothing to do.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let calls = |o: &Own| o.spy.log().iter().filter(|l| l.starts_with("replay_")).count();
    let base = calls(&o);
    assert_eq!(o.phase(0), Phase::Idle);
    o.pass_all();
    assert_eq!(calls(&o), base, "Idle with nothing booked calls nothing");
    // Idle -> Uploading -> Held, then Held -> Idle on a Stop before the claim (no play).
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading);
    run_while(&mut o, 0, Phase::Uploading, 100_000, 50);
    assert_eq!(o.phase(0), Phase::Held);
    let held = calls(&o);
    o.pass_all();
    assert_eq!(calls(&o), held, "Held before the edge calls nothing");
    o.stop(2, 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Idle);
    assert!(o.lease_plays().is_empty(), "no RF: nothing was handed over");
    // Idle -> ... -> Issued -> Settling -> Idle.
    let at = ahead(&o, 0, 10_000);
    o.book(3, 0, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert_eq!(o.phase(0), Phase::Issued);
    let issued = calls(&o);
    let polls = o.lines("replay_poll").len();
    o.pass_all();
    // A running repeat reads its reports every turn (UR-28c): a turn with no refill due reads the time and polls once, nothing else.
    assert_eq!(calls(&o), issued + 1, "a turn with no refill due polls once");
    assert_eq!(o.lines("replay_poll").len(), polls + 1);
    o.stop(4, 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling);
    run_while(&mut o, 0, Phase::Settling, 1_000_000, 300);
    assert_eq!(o.phase(0), Phase::Idle);
    // any -> Lost on a loss, and no call after it.
    o.core.publish_loss(&crate::device::DeviceError { lost: true, message: "test".to_owned(), device: Some(0), reached: true });
    let lost_at = o.spy.log().len();
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Lost);
    assert_eq!(o.spy.log().len(), lost_at);
}

// ---------------------------------------------------------------- the fix round of 2b-3a (dispositions 1-7)

/// Passes (the clock 1 ms after each) until every owner is `Idle`, at most 300 ms of device time.
fn settle_all(o: &mut Own) {
    let until = o.dev() + 300 * MS;
    while o.dev() < until && o.owners.iter().any(|owner| owner.phase() != Phase::Idle) {
        o.pass_all();
        o.advance_ns(1_000_000);
    }
}

/// A repeat booked on stream `k` at its edge and driven until its owner has issued it.
fn issued(o: &mut Own, k: usize, id: u64) {
    let at = ahead(o, k, 10_000);
    o.book(id, k, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(o, k, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert_eq!(o.phase(k), Phase::Issued);
}

#[test]
fn rp2b_fx1_a_failed_time_read_in_the_issue_settles_the_accepted_port() {
    // Fix 1 (Opus M1, Neon M5): a time read that fails without a loss after port 0's head was accepted refuses the booking like any refused issue call: port 0 is STOPped and zero-closed, the command is
    // rejected with its id, the ledger is empty and a later booking proceeds (the owner is not left in `Issuing`).
    let mut o = own(small(380_000_000), &[2], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due - 1);
    let spy = o.spy.clone();
    o.spy.on_call("replay_play", move || spy.fail_after("time_now", 1));
    let from = o.spy.log().len();
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    settle_all(&mut o);
    assert_eq!(o.phase(0), Phase::Idle);
    let log = since(&o, from);
    assert_eq!(log.iter().filter(|l| l.starts_with("replay_stop port=0")).count(), 1, "{log:?}");
    assert_eq!(log.iter().filter(|l| l.starts_with("replay_stop port=1")).count(), 0, "{log:?}");
    assert_eq!(o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload["action"].clone()).collect::<Vec<_>>(), [json!(1)]);
    assert!(!lock(&o.core.streams).replay.holds(0));
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
    o.book(2, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading, "a later booking proceeds");
}

#[test]
fn rp2b_fx1b_a_failed_stop_is_retried_and_the_other_ports_are_stopped() {
    // Fix 1: a STOP that fails without a loss on port 0 of two does not abandon the Stop: port 1 is stopped at once and port 0 on a later pass; both close and the stream is idle.
    let mut o = own(small(380_000_000), &[2], &[LEN]);
    issued(&mut o, 0, 1);
    let base = o.lines("replay_stop").len();
    // One pass makes the attempt twice (the halt's, then the settlement's): the calls are p0, p1, p0 (retry): p0 fails both times.
    o.spy.fail_nth("replay_stop", base);
    o.spy.fail_nth("replay_stop", base + 2);
    o.stop(2, 0);
    o.pass_all();
    let stops = o.lines("replay_stop");
    assert!(stops[base..].iter().any(|l| l.starts_with("replay_stop port=1")), "port 1 is stopped in the same pass: {stops:?}");
    settle_all(&mut o);
    assert_eq!(o.phase(0), Phase::Idle);
    let stops = o.lines("replay_stop");
    assert_eq!(stops[base..].iter().filter(|l| l.starts_with("replay_stop port=0")).count(), 3, "port 0's failed STOP is made again until it lands: {stops:?}");
    assert!(!o.fake.replay_playing(0) && !o.fake.replay_playing(1));
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

/// Runs `f` on a thread of its own and waits for it at most 5 s of real time: a call that waits behind a held lock fails the test (with `gate` released) rather than hanging it.
fn within<T: Send + 'static>(what: &str, gate: &mut Option<super::super::test_support::Gate>, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, wait) = channel();
    let handle = std::thread::spawn(move || {
        let value = f();
        let _ = done.send(());
        value
    });
    if wait.recv_timeout(Wall::from_secs(5)).is_err() {
        if let Some(gate) = gate.take() {
            gate.release();
        }
        panic!("{what} waited behind the drain's device call");
    }
    handle.join().unwrap()
}

#[test]
fn rp2b_fx2_a_stop_confirmation_is_not_lost_to_another_owners_drain() {
    // Fix 2 (Opus M2, Neon M2): stream 1's STOP returns while stream 0's drain is inside its poll; the UNDERFLOW of the STOP is read by that drain. It confirms the STOP (the drain count is read before the
    // call), both streams close and neither port is unusable. Fix 5 as well: stream 1's turn does not wait for the drain's device call.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
    // Both streams book the same start, so that neither port's two commands have run dry when the Stop comes.
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    o.book(2, 1, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert!(o.phase(0) == Phase::Issued && o.phase(1) == Phase::Issued);
    o.stop(10, 0);
    o.stop(11, 1);
    let (mut a, mut b) = (o.owners.remove(0), o.owners.remove(0));
    a.pass();
    assert_eq!(a.phase(), Phase::Settling);
    let mut gate = Some(o.spy.stop_before("replay_poll"));
    let worker = std::thread::spawn(move || {
        a.pass();
        a
    });
    gate.as_ref().unwrap().wait();
    // Stream 1's turn STOPs its port while stream 0's drain is held in its poll (its own drain then waits its turn behind that one).
    let stops = o.spy.stops_returned();
    let second = std::thread::spawn(move || {
        b.pass();
        b
    });
    let begun = std::time::Instant::now();
    while o.spy.stops_returned() == stops {
        if begun.elapsed() > Wall::from_secs(5) {
            gate.take().unwrap().release();
            panic!("stream 1's STOP waited behind the drain's device call");
        }
        std::thread::yield_now();
    }
    // The UNDERFLOW of stream 1's STOP exists on the device when the held poll runs (the Fake's STOP takes about 71 ms to run a 1 MS/s port dry).
    o.advance_ns(72_000_000);
    gate.take().unwrap().release();
    a = worker.join().unwrap();
    b = second.join().unwrap();
    assert_eq!(b.phase(), Phase::Settling);
    o.owners = vec![a, b];
    settle_all(&mut o);
    for k in 0..2 {
        assert_eq!(o.phase(k), Phase::Idle, "stream {k}");
        assert!(o.owners[k].ports().iter().all(|rec| rec.state != PortState::Unusable), "stream {k}");
    }
    assert!(!lock(o.core.replay_block(0)).unconfirmed());
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_fx3_a_stop_after_the_claim_radiates_whatever_the_authority_says() {
    // Fix 3 (Opus M3; mech planned-state-read-as-actual): the Authority lags the device's clock across `issue_due`; the owner claims and hands the play over on the device's time. A Stop booked then, on the
    // Authority's time (before `issue_due`), still radiates: the stream carries its Stop term (the claim is the record of "issued", not the clock).
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due - 1);
    // The device's clock alone passes `issue_due`.
    o.fake.host().advance_for_test(Wall::from_nanos(o.core.ns(3).max(1) as u64 + 2_000));
    assert!(o.dev() >= due && o.core.now() < due, "the Authority lags");
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Issued);
    o.stop(2, 0);
    let stop = lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).replay_stop.expect("the Stop radiates: a play was handed over");
    let (start, _) = edge(&o, 0, at);
    assert_eq!(stop.bound, start + super::stop_window(&o.core, &o.core.description.replay.unwrap(), o.clocks[0].n), "claimed and ahead of its start: `at + W`");
    settle_all(&mut o);
    assert_eq!(o.phase(0), Phase::Idle);
}

#[test]
fn rp2b_fx4_the_claim_is_one_section_of_the_streams_lock() {
    // Fix 4 (Neon M6): a Stop booked while the owner decides its claim (the probe `replay_claim` runs after the Stop check, before the booking is moved or claimed) waits for the owner's section: it is
    // not applied between the check and the claim, so no booking is handed over that a Stop cancelled, and the Stop that follows the claim radiates.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due - 1);
    let stop = Arc::new(std::sync::Mutex::new(Some(o.stop_action(2, 0))));
    let (control, applied) = (o.control.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let (hook_applied, joiner) = (applied.clone(), Arc::new(std::sync::Mutex::new(None)));
    let hook_joiner = joiner.clone();
    super::super::test_support::probe(&o.core, "replay_claim", move |_| {
        let Some(stop) = stop.lock().unwrap().take() else { return };
        let (done, wait) = channel();
        let control = control.clone();
        *hook_joiner.lock().unwrap() = Some(std::thread::spawn(move || {
            control.lock().unwrap().book(stop);
            let _ = done.send(());
        }));
        hook_applied.store(wait.recv_timeout(Wall::from_millis(300)).is_ok(), std::sync::atomic::Ordering::SeqCst);
    });
    o.advance_ns(o.core.ns(2) + 1_000);
    o.pass_all();
    let handle = joiner.lock().unwrap().take().expect("the probe ran");
    handle.join().unwrap();
    assert!(!applied.load(std::sync::atomic::Ordering::SeqCst), "the Stop was applied inside the owner's claim");
    assert!(lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).replay_stop.is_some(), "a Stop after the claim radiates");
    settle_all(&mut o);
    assert_eq!(o.phase(0), Phase::Idle);
}

#[test]
fn rp2b_fx5a_a_drain_in_a_device_call_blocks_no_booking_and_no_loss() {
    // Fix 5 (Neon M1; UR-29a): no lock shared with `streams` is held across a device call. Stream 0's drain is held in its poll; Control books on stream 1 and a loss is published meanwhile: both proceed.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
    issued(&mut o, 0, 1);
    o.stop(10, 0);
    let mut a = o.owners.remove(0);
    a.pass();
    let mut gate = Some(o.spy.stop_before("replay_poll"));
    let worker = std::thread::spawn(move || {
        a.pass();
        a
    });
    gate.as_ref().unwrap().wait();
    let (control, booking) = (o.control.clone(), o.dispatch(3, 1, LEN, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag));
    within("a Replay booking", &mut gate, move || control.lock().unwrap().book(booking));
    let core = o.core.clone();
    within("a loss publication", &mut gate, move || core.publish_loss(&crate::device::DeviceError { lost: true, message: "test".to_owned(), device: Some(0), reached: true }));
    gate.take().unwrap().release();
    worker.join().unwrap();
}

#[test]
fn rp2b_fx5b_cleanup_does_not_wait_for_a_detached_owner_inside_a_drain() {
    // Fix 5: `cleanup` checks its detached owners before any lock: one stuck inside a drain does not hold it, and the device is marked lost (kept) once.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued(&mut o, 0, 1);
    o.stop(10, 0);
    let mut a = o.owners.remove(0);
    a.pass();
    let mut gate = Some(o.spy.stop_before("replay_poll"));
    let worker = std::thread::spawn(move || {
        a.pass();
        a
    });
    gate.as_ref().unwrap().wait();
    o.radio.detached.insert("uhd-tx-s0".to_owned());
    let (done, wait) = channel();
    std::thread::scope(|scope| {
        let radio = &mut o.radio;
        scope.spawn(move || {
            ezsdr_kernel::module_api::Provider::cleanup(radio);
            let _ = done.send(());
        });
        if wait.recv_timeout(Wall::from_secs(5)).is_err() {
            gate.take().unwrap().release();
            panic!("cleanup waited behind the drain's device call");
        }
    });
    assert_eq!(o.spy.mark_losts(), 1);
    gate.take().unwrap().release();
    worker.join().unwrap();
}

#[test]
fn rp2b_fx6_a_zero_play_is_closed_only_by_a_report_of_a_later_drain() {
    // Fix 6 (Neon M3): an UNDERFLOW and a BurstAck that one drain holds: the UNDERFLOW starts the zero play, the BurstAck of the same drain was read before that play was made and does not close it, though its tick is at or after the play's and inside the deadline (only the drain check rejects it).
    use crate::device::{TxCode, TxReport};
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued(&mut o, 0, 1);
    o.stop(2, 0);
    o.owners[0].pass();
    let PortState::Stopping { t0, after } = o.owners[0].ports()[0].state else { panic!("stopping") };
    {
        let mut block = lock(o.core.replay_block(0));
        block.inject(0, TxReport { code: TxCode::Underflow, tick: Some(t0 + 10), channel: 0 }, after + 1);
        block.inject(0, TxReport { code: TxCode::BurstAck, tick: Some(t0 + 20), channel: 0 }, after + 1);
    }
    o.owners[0].pass();
    assert!(matches!(o.owners[0].ports()[0].state, PortState::Closing { .. }), "closed by a report older than its play: {:?}", o.owners[0].ports()[0].state);
    assert_eq!(o.phase(0), Phase::Settling);
    settle_all(&mut o);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_fx7_a_halt_releases_only_its_own_record() {
    // Fix 7 (Neon M4): A is uploading at start K, a Stop cancels it (Control clears A's record), B is booked at the same K before the owner reads the Stop; the owner's halt of A must not drop B's record:
    // a third booking at K is still refused as overlapping B.
    let mut o = own(small(1_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading);
    o.stop(2, 0);
    o.book(3, 0, LEN, at, LatePolicy::DropAndFlag);
    let rejected = o.rejected_rows().len();
    o.pass_all();
    o.book(4, 0, LEN, at, LatePolicy::DropAndFlag);
    let rows = o.rejected_rows();
    assert!(rows[rejected..].iter().any(|row| row["reason"].as_str().is_some_and(|r| r.contains("overlap"))), "B's record is intact: {:?}", &rows[rejected..]);
}

// ---------------------------------------------------------------- tests the plan names for 2b-3a (fix round, item 9)

#[test]
fn rp2b_u06_the_upload_deadline_is_three_times_the_declared_time_plus_one_second() {
    // INFERRED model choice (plan §2.5): an upload that never completes (its memory never reads full) is refused when device time passes `now_0 + 3 x declared + 1 s`, not at it: both sides of the tick.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.spy.short_fullness(4);
    o.book(1, 0, LEN, ahead(&o, 0, 20_000), LatePolicy::DropAndFlag);
    let declared = lock(&o.core.streams).replay.uploads_of(0)[0].dur;
    o.pass_all();
    let first = o.dev();
    // The record, the one send and the fullness check (short): nothing is left but to wait.
    for _ in 0..3 {
        o.pass_all();
    }
    let deadline = first + 3 * declared + o.core.ticks(super::tx::DEADLINE_FIXED.as_nanos() as i64);
    o.advance_to(deadline);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading, "not refused at the deadline itself");
    assert!(o.events(kinds::COMMAND_REJECTED).is_empty());
    o.advance_to(deadline + 1);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Idle, "refused one tick after");
    assert_eq!(o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload["action"].clone()).collect::<Vec<_>>(), [json!(1)]);
    assert!(!lock(&o.core.streams).replay.holds(0));
}

#[test]
fn rp2b_u06b_an_upload_seen_complete_after_the_deadline_is_refused_not_held() {
    // UR-28b, review of 8c-2b (Sol 7): the owner's last pass starts one tick before the deadline and the fullness call that finds the memory full returns after it. Completion is judged on the tick read after that
    // call: the booking is refused for its deadline (not held), and no `upload` row is written for it.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.spy.short_fullness(4);
    o.book(1, 0, LEN, ahead(&o, 0, 20_000), LatePolicy::DropAndFlag);
    let declared = lock(&o.core.streams).replay.uploads_of(0)[0].dur;
    o.pass_all();
    let first = o.dev();
    for _ in 0..3 {
        o.pass_all();
    }
    let deadline = first + 3 * declared + o.core.ticks(super::tx::DEADLINE_FIXED.as_nanos() as i64);
    o.advance_to(deadline - 1);
    let (spy, fake, by) = (o.spy.clone(), o.fake.clone(), o.core.ns(2) as u64);
    o.spy.on_call("replay_fullness", move || {
        spy.short_fullness(0);
        fake.host().advance_for_test(Wall::from_nanos(by));
    });
    o.pass_all();
    assert_eq!(o.dev(), deadline + 1, "the fullness call returned after the deadline");
    assert_eq!(o.phase(0), Phase::Idle, "refused, not held");
    assert_eq!(o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload["action"].clone()).collect::<Vec<_>>(), [json!(1)]);
    assert!(replay_rows(&o, "upload").is_empty(), "{:?}", replay_rows(&o, "upload"));
}

#[test]
fn rp2b_u06d_the_finish_of_an_upload_in_time_is_the_tick_read_after_the_last_fullness_check() {
    // UR-28b, review of the Sol fix round (Neon minor): the `upload` row's `finished_at_tick` is the tick read after the fullness call that found the memory full, not the tick the pass began at: with the
    // fullness call taking 1 ms (well inside the deadline) the row says the later tick.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.spy.short_fullness(4);
    o.book(1, 0, LEN, ahead(&o, 0, 20_000), LatePolicy::DropAndFlag);
    for _ in 0..4 {
        o.pass_all();
    }
    let began = o.dev();
    let (spy, fake) = (o.spy.clone(), o.fake.clone());
    o.spy.on_call("replay_fullness", move || {
        spy.short_fullness(0);
        fake.host().advance_for_test(Wall::from_millis(1));
    });
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Held);
    let rows = replay_rows(&o, "upload");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["finished_at_tick"], json!(o.dev()), "the tick read after the check");
    assert!(o.dev() >= began + o.core.ticks(1_000_000), "the check took 1 ms");
}

#[test]
fn rp2b_u06c_a_failed_time_read_after_the_last_fullness_check_refuses_the_upload() {
    // R3.4, review of 8c-2b (Sol 7): the completion tick is read after the last fullness check; when that read fails (not a loss) the booking is refused with its Action id, as a failed read before the check refuses it.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.spy.short_fullness(4);
    o.book(1, 0, LEN, ahead(&o, 0, 20_000), LatePolicy::DropAndFlag);
    for _ in 0..4 {
        o.pass_all();
    }
    let spy = o.spy.clone();
    o.spy.on_call("replay_fullness", move || {
        spy.short_fullness(0);
        spy.fail_always("time_now");
    });
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Idle, "refused, not held");
    assert_eq!(o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload["action"].clone()).collect::<Vec<_>>(), [json!(1)]);
    assert!(replay_rows(&o, "upload").is_empty());
    // The memory reported full: nothing is left on the input, so the record is restarted at once, with no time read, and the port stays usable.
    assert!(o.names().contains(&"replay_record_restart".to_owned()), "{:?}", o.names());
    assert_eq!(o.owners[0].ports()[0].state, PortState::Idle);
}

#[test]
fn rp2b_s09b_a_stalled_owner_claims_late_exactly_past_the_device_lead() {
    // R3.4, both sides of the boundary on the production claim: the owner passes for the first time after `issue_due` with the device at `target - device lead` (on time) or one tick later (late); the
    // policy decides the late one: send-asap moves it (one TIME_ERROR, `at` the moved sample), drop and reject-at-plan hand nothing over.
    let cases =
        [(LatePolicy::DropAndFlag, 0i64, None), (LatePolicy::DropAndFlag, 1, Some("drop")), (LatePolicy::SendAsapAndFlag, 1, Some("send_asap")), (LatePolicy::RejectAtPlan, 1, Some("plan_violation"))];
    for (policy, offset, outcome) in cases {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let f = o.floor(0, LEN);
        o.book(1, 0, LEN, f.floor.k, policy);
        let (target, due) = edge(&o, 0, f.floor.k);
        o.drive(due - 1);
        o.advance_to(target - o.core.device_lead() + offset);
        o.pass_all();
        let name = format!("{policy:?} at {offset:+}");
        let errors = o.events(kinds::TIME_ERROR);
        match outcome {
            None => {
                assert!(errors.is_empty(), "{name}");
                assert_eq!(o.phase(0), Phase::Issued, "{name}");
            }
            Some(outcome) => {
                assert_eq!(errors.len(), 1, "{name}");
                assert_eq!(errors[0].payload["outcome"], json!(outcome), "{name}");
                if outcome == "send_asap" {
                    assert_eq!(o.phase(0), Phase::Issued, "{name}");
                    assert!(o.lines("replay_play")[1].contains("at=Some("), "{name}");
                    assert!(lock(&o.core.streams).replay.start_of(0).unwrap() > f.floor.k, "{name}: moved");
                } else {
                    assert_eq!(o.phase(0), Phase::Idle, "{name}");
                    assert!(o.lease_plays().is_empty(), "{name}: nothing handed over");
                    assert!(!lock(&o.core.streams).replay.holds(0), "{name}");
                }
            }
        }
        if o.phase(0) == Phase::Issued {
            stop_and_settle(&mut o, 0);
        }
    }
}

#[test]
fn rp2b_n4c_bookings_at_their_floors_stay_on_time_at_each_production_wake() {
    // R3.4: a booking moved by send-asap at its admission (booked before its floor) and the two after it, each at the floor the Stop before gives, are on time at the first production wake after `issue_due`:
    // no TIME_ERROR from the owner (the one of the admission's move only).
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    for round in 0..3u64 {
        let f = o.floor(0, LEN);
        let (at, policy) = if round == 0 { (f.floor.k - 3, LatePolicy::SendAsapAndFlag) } else { (f.floor.k, LatePolicy::DropAndFlag) };
        o.book(round + 1, 0, LEN, at, policy);
        let (_, due) = edge(&o, 0, f.floor.k);
        o.drive(due - 1);
        o.advance_ns(o.core.ns(1) + 137_000);
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Issued, "round {round}");
        assert_eq!(o.events(kinds::TIME_ERROR).len(), 1, "round {round}: the admission's move of round 0 only");
        stop_and_settle(&mut o, 0);
    }
}

#[test]
fn rp2b_s07d_cancel_while_b_is_pending_and_c_is_booked() {
    // RM-40 on the running owners: A (stream 0) is cancelled by a Stop inside its upload chunk, B (stream 1) is pending behind it; C, booked on stream 0 at its floor (computed from the schedule the cancel
    // left), is on time at its issue, and one tick earlier it is late at its admission.
    for (offset, late) in [(0i64, false), (-1, true)] {
        let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
        o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
        o.book(2, 1, LEN, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
        o.pass_all();
        o.pass_all();
        let (control, stop) = (o.control.clone(), o.stop_action(3, 0));
        o.spy.on_call("replay_send", move || control.lock().unwrap().book(stop));
        o.owners[0].pass();
        o.owners[0].pass();
        assert_eq!(o.phase(0), Phase::Idle);
        let f = o.floor(0, LEN);
        o.book(4, 0, LEN, f.floor.k + offset, LatePolicy::DropAndFlag);
        assert_eq!(o.events(kinds::TIME_ERROR).len(), usize::from(late), "offset {offset}");
        if !late {
            let (_, due) = edge(&o, 0, f.floor.k);
            o.drive(due + o.core.ticks(2 * IDLE_NS));
            assert_eq!(o.phase(0), Phase::Issued);
            assert!(o.events(kinds::TIME_ERROR).is_empty(), "C is on time at its issue");
            stop_and_settle(&mut o, 0);
        }
    }
}

#[test]
fn rp2b_f7c_a_shutdown_that_runs_out_of_its_bound_keeps_the_device() {
    // R3.7: an owner still `Issued` when the shutdown's bound runs out (its halt never came) is not confirmed: the shutdown itself says so, and `cleanup` marks the device lost once. A confirmed teardown
    // (rp2b_f7) never does.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued(&mut o, 0, 1);
    let owner = o.owners.remove(0);
    owner.shutdown();
    assert!(lock(o.core.replay_block(0)).unconfirmed());
    ezsdr_kernel::module_api::Provider::cleanup(&mut o.radio);
    assert_eq!(o.spy.mark_losts(), 1);
    // The port is still playing: the reclaim of the kept device is what stops it (not this test's business); the Fake's check is told.
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_f7d_a_shutdown_that_runs_out_of_its_bound_still_writes_the_end_and_closes_the_record() {
    // UR-28d, R3.7, review of 8c-2b (Sol 6): every device-time read fails (not a loss) through the shutdown, so the owner can neither STOP nor settle; at the bound the repeat's `end` row is written from what it
    // has (expected: no port confirmed) and the burst record is closed, with the port unconfirmed.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    o.spy.fail_always("time_now");
    o.stop(2, 0);
    let last = accepted(&o, 0).last().unwrap().end;
    let owner = o.owners.remove(0);
    owner.shutdown();
    assert!(lock(o.core.replay_block(0)).unconfirmed());
    let end = end_row(&o, 0);
    assert_eq!((end["cause"].as_str(), end["radiated"].as_bool(), end["end_kind"].as_str(), end["end_tick"].as_i64()), (Some("stop"), Some(true), Some("expected"), Some(last)), "{end:?}");
    assert_eq!(burst_rows(&o).len(), 1, "the burst record is closed");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s07e_a_shutdown_of_an_idle_owner_cancels_what_the_list_still_holds() {
    // UR-26: a booking and the Provider's stop that the idle owner has not read yet: the shutdown reads them, so the booking is a cancelled command (a rejected row) and leaves the ledger and the queue.
    // RM-16: it is refused by name, also when the owner had begun it.
    for begun in [false, true] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
        if begun {
            o.pass_all();
        }
        lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::ProviderStop);
        assert_eq!(o.phase(0), if begun { Phase::Uploading } else { Phase::Idle });
        o.owners.remove(0).shutdown();
        let told: Vec<_> = o.events(kinds::COMMAND_REJECTED).iter().map(|event| (event.payload["action"].clone(), event.payload["reason"].clone())).collect();
        assert_eq!(told, [(serde_json::json!(1), serde_json::json!(ezsdr_radio::RUN_ENDED))], "begun {begun}");
    }
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::ProviderStop);
    assert_eq!(o.phase(0), Phase::Idle);
    let owner = o.owners.remove(0);
    owner.shutdown();
    assert!(o.rejected_rows().iter().any(|row| row["reason"].as_str().is_some_and(|r| r == ezsdr_radio::RUN_ENDED)), "{:?}", o.rejected_rows());
    assert!(!lock(o.core.replay_block(0)).unconfirmed());
}

/// 2b-4c fix round (Neon M1, Opus m1): a settlement the owner or the Provider begins while an issued repeat's start is still ahead is bound at `max(t0, at) + W`, as a user Stop is. At 1 MS/s and
/// 200 MS/s with `tx_in_flight` 1 ms (W is then short against the issue lead): the port's UNDERFLOW comes after `at`, and the port is confirmed, not `Unusable`.
#[test]
fn rp2b_f5c_e_provider_stop_and_a_partial_issue_before_at_settle_from_at() {
    for n in [200u64, 1] {
        for partial in [false, true] {
            let base = own(small(380_000_000), &[2], &[LEN]).plays().len();
            let (config, ports) = if partial {
                (fake_config(Some(FakeReplayConfig { link_bytes_per_s: 380_000_000, ..replay_config() }), vec![FakeFault::ReplayOpFailed(base + 1)]), 2)
            } else {
                (small(380_000_000), 1)
            };
            let mut o = own_t(config, &[ports], &[LEN], n, Some(1_000_000));
            let at = ahead(&o, 0, 10_000);
            o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
            let (start, due) = edge(&o, 0, at);
            o.drive(due - 1);
            o.advance_to(due + 1_000);
            if partial {
                // the second port's head is refused: the first accepted its timed head at `at`
                o.owners[0].pass();
            } else {
                o.pass_all();
                assert_eq!(o.phase(0), Phase::Issued, "n={n}");
                lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::ProviderStop);
                o.pass_all();
            }
            let mut steps = 0;
            while o.phase(0) != Phase::Idle && steps < 6_000 {
                o.advance_ns(50_000);
                o.pass_all();
                steps += 1;
            }
            assert_eq!(o.phase(0), Phase::Idle, "n={n} partial={partial}");
            assert!(
                o.owners[0].ports().iter().all(|rec| rec.state == PortState::Idle),
                "n={n} partial={partial}: confirmed, not unusable: {:?}",
                o.owners[0].ports().iter().map(|r| r.state).collect::<Vec<_>>()
            );
            assert_eq!(o.fake.take_replay_unconfirmed(), None, "n={n} partial={partial}");
            let stops = o.fake.replay_log().into_iter().filter(|e| matches!(e, ReplayEvent::Stop { tick, .. } if *tick < start)).count();
            assert!(stops > 0, "n={n} partial={partial}: stopped before `at`");
        }
    }
}

#[test]
fn rp2b_f5c_f_a_stop_does_not_count_another_streams_issued_start() {
    // 2b-4c fix round (Neon m1): stream 1's repeat is issued and starts 30 ms after stream 0's; a Stop of stream 0, which is playing by then, is bound at `s + W`, not at stream 1's later start.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
    let a = ahead(&o, 0, 10_000);
    let b = a + 30 * MS / o.clocks[1].n;
    o.book(1, 0, LEN, a, LatePolicy::DropAndFlag);
    o.book(2, 1, LEN, b, LatePolicy::DropAndFlag);
    let (start_b, due_b) = edge(&o, 1, b);
    o.drive(due_b - 1);
    o.advance_to(due_b + 1_000);
    o.pass_all();
    assert!(matches!(o.phase(0), Phase::Issued | Phase::Live) && o.phase(1) == Phase::Issued, "both issued: {:?} {:?}", o.phase(0), o.phase(1));
    o.stop(3, 0);
    let w = super::stop_window(&o.core, &o.core.description.replay.unwrap(), o.clocks[0].n);
    let bound = stop_bound(&o, 0);
    assert!(bound < start_b + w, "stream 0's bound ({bound}) does not count stream 1's start ({start_b} + {w})");
    o.stop(4, 1);
    settle_all(&mut o);
}

// ---------------------------------------------------------------- fix round 2 (re-check items 4 and 5)

#[test]
fn rp2b_fx8_a_failing_poll_does_not_hold_the_settlement_deadline_back() {
    // Opus m3 / Neon M4: `replay_poll` keeps failing without a loss while the clock reads: the settlement still reaches `s + W`, the unconfirmed port is unusable, the owner is idle (device kept at
    // teardown) and another stream's booking is refused: the radio is not usable (UR-39, R5).
    let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
    issued(&mut o, 0, 1);
    o.spy.fail_always("replay_poll");
    o.stop(2, 0);
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle, "the settlement ended at its deadline");
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable);
    assert!(!lock(o.core.replay_block(0)).unconfirmed() || o.owners[0].ports()[0].state == PortState::Unusable);
    o.book(3, 1, LEN, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    o.pass_all();
    assert_eq!(o.phase(1), Phase::Idle, "another stream's booking is refused on the unusable radio");
    assert!(o.rejected_rows().iter().any(|row| row["reason"] == super::tx::text::unusable(0)), "{:?}", o.rejected_rows());
    let _ = o.fake.take_replay_unconfirmed();
}

/// Passes owner `k` alone (the clock 1 ms after each) until it is idle, at most 300 ms of device time.
fn settle_all_owner(o: &mut Own, k: usize) {
    let until = o.dev() + 300 * MS;
    while o.dev() < until && o.owners[k].phase() != Phase::Idle {
        o.owners[k].pass();
        o.advance_ns(1_000_000);
    }
}

#[test]
fn rp2b_fx9_a_lost_answer_of_the_deadline_read_is_published() {
    // Opus m4: the time read that checks `s + W` answers a loss: it is published (not taken for "not yet").
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued(&mut o, 0, 1);
    o.stop(2, 0);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Settling);
    // One pass in the settlement with nothing to confirm yet: the drain's read is time_now #0, the deadline's #1.
    o.spy.lose_after("time_now", 1);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Lost);
}

#[test]
fn rp2b_fx10_a_failed_time_read_refuses_an_upload_and_idles_the_loop() {
    // Neon minor 1: the upload's time read that fails without a loss refuses the booking as a failed record, send or fullness does (it would else hold the head of the link with no deadline); a read that
    // fails at the issue edge changes nothing and the turn reports no work, so the run loop sleeps (no spin).
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading);
    o.spy.fail_after("time_now", 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Idle, "refused");
    assert_eq!(o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload["action"].clone()).collect::<Vec<_>>(), [json!(1)]);
    assert!(!lock(&o.core.streams).replay.holds(0));
    let at = ahead(&o, 0, 10_000);
    o.book(2, 0, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due - 1);
    assert_eq!(o.phase(0), Phase::Held);
    o.spy.fail_after("time_now", 0);
    assert!(!o.owners[0].pass(), "an error that is not a loss is no work: the loop sleeps");
    assert_eq!(o.phase(0), Phase::Held);
}

// ---------------------------------------------------------------- 8c-2b-3b: the lease, Stop and settlement, cold updates

fn rate_of(o: &Own, k: usize) -> ezsdr_kernel::time::Rational {
    ezsdr_kernel::time::Rational::new(o.core.ticks(1_000_000_000) as u64, o.clocks[k].n as u64).unwrap()
}

/// A repeat of `len` samples booked at its floor on stream 0 (Action 1) and driven until its owner has issued it; returns the root tick of its start.
fn issued_floor(o: &mut Own, len: usize) -> i64 {
    let f = o.floor(0, len);
    o.book(1, 0, len, f.floor.k, LatePolicy::DropAndFlag);
    let (start, due) = edge(o, 0, f.floor.k);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert_eq!(o.phase(0), Phase::Issued, "{:?}", o.names());
    start
}

/// The port's lease commands the owner records, oldest first.
fn accepted(o: &Own, port: usize) -> Vec<super::tx::Accepted> {
    o.owners[0].ports()[port].accepted.clone()
}

/// The Fake's play events of the repeat: (port, offset, bytes, samples, timed).
fn lease_log(o: &Own) -> Vec<(usize, u64, u64, u64)> {
    o.lease_plays()
        .into_iter()
        .map(|event| match event {
            ReplayEvent::Play { port, offset_bytes, buffer_bytes, num_samps, .. } => (port, offset_bytes, buffer_bytes, num_samps),
            other => panic!("{other:?}"),
        })
        .collect()
}

/// The stream's Stop term's bound `max(s, at) + W`, written by the Stop's booking.
fn stop_bound(o: &Own, k: usize) -> i64 {
    lock(&o.core.streams).stream(stream_key(Dir::Tx, k)).replay_stop.expect("a radiating Stop").bound
}

#[test]
fn rp2b_n1_lease_depth_two_whole_periods() {
    // RM-40: a repeat runs on a chain of two commands of whole periods (about a second each), the first timed. The command that follows is handed over when the one before it ends, exactly: one tick before
    // nothing, at the tick one command, untimed, so the chain holds two commands after every refill. One port and two.
    const P: usize = 3_000;
    for ports in [1usize, 2] {
        let mut o = own(small(380_000_000), &[ports], &[P]);
        issued_floor(&mut o, P);
        let num = replay::periods_per_command(P as u64, rate_of(&o, 0)) * P as u64;
        let span = num as i64 * o.clocks[0].n;
        let log = lease_log(&o);
        assert_eq!(log.len(), 2 * ports, "the head and the first continuation of each port: {log:?}");
        assert!(log.iter().all(|(_, _, _, n)| *n == num && n % P as u64 == 0), "whole periods: {log:?}");
        let acc = accepted(&o, 0);
        assert_eq!((acc.len(), acc[1].end - acc[0].end), (2, span));
        let ends = [acc[0].end, acc[1].end];
        for (j, end) in ends.into_iter().enumerate() {
            o.advance_to(end - 1);
            o.pass_all();
            assert_eq!(o.lease_plays().len(), (2 + j) * ports, "no refill one tick before command {j} ends");
            o.advance_to(end);
            o.pass_all();
            assert_eq!(o.lease_plays().len(), (3 + j) * ports, "the refill at the end of command {j}");
            let acc = accepted(&o, 0);
            assert_eq!(acc.last().unwrap().end - o.dev(), 2 * span, "two commands ahead after the refill");
        }
        let plays = o.lines("replay_play");
        assert!(plays[plays.len() - 2 * ports..].iter().all(|line| line.contains("at=None") && line.contains("eob=false")), "the refills are untimed: {plays:?}");
        assert!(o.events(kinds::TX_UNDERFLOW).is_empty() && o.events(kinds::TIME_ERROR).is_empty());
        stop_and_settle(&mut o, 0);
    }
}

#[test]
fn rp2b_n5_long_period_in_parts() {
    // RM-40: a period over a second is handed over in sub-period parts, each a command of its own that continues where the one before it ended, the period's parts cycling; the lease is two parts deep.
    const P: usize = 1_343_488;
    let mut o = own(small(380_000_000), &[1], &[P]);
    issued_floor(&mut o, P);
    let parts = replay::sub_period_parts(P as u64, rate_of(&o, 0)).expect("parts");
    assert_eq!(parts.len(), 2);
    let share = lock(o.core.replay_block(0)).dram.clone().unwrap().shares[0].start;
    let expect = |j: usize| (0usize, share + parts[j % 2].start * 4, parts[j % 2].len * 4, parts[j % 2].len);
    assert_eq!(lease_log(&o), [expect(0), expect(1)]);
    let ends: Vec<i64> = accepted(&o, 0).iter().map(|a| a.end).collect();
    for (j, end) in ends.into_iter().enumerate() {
        o.advance_to(end - 1);
        o.pass_all();
        assert_eq!(o.lease_plays().len(), 2 + j);
        o.advance_to(end);
        o.pass_all();
        assert_eq!(lease_log(&o)[2 + j], expect(2 + j), "part {} follows part {}", (2 + j) % 2, (1 + j) % 2);
    }
    // Each part's first sample is the period's sample at its offset: the seam between two parts does not repeat or skip a sample.
    let seam = parts[1].start as usize;
    for j in [seam - 1, seam, seam + 1] {
        assert_eq!(o.fake.replay_emitted(0, 8_192 + j as u64), Some(expected(P, 1, 0, j)), "sample {j}");
    }
    stop_and_settle(&mut o, 0);
}

#[test]
fn rp2b_f1_dead_host_radiates_at_most_depth_times_a_part() {
    // RM-40, F1: a host that stops (no turn of the owner) leaves the chain two commands deep: the radio goes quiet by itself within two commands (or two parts) of the start, and the owner that wakes
    // later reads that UNDERFLOW before it feeds the chain again: no command is handed over, the port is closed with its zero play, and the stream is idle.
    for len in [1_000usize, 1_343_488] {
        let mut o = own(small(380_000_000), &[1], &[len]);
        let at = issued_floor(&mut o, len);
        let part = o.owners[0].ports()[0].accepted[0].end - o.owners[0].ports()[0].accepted[0].start;
        assert!(part <= 2 * 200_000_000, "a command is at most about a second: {part}");
        o.advance_ns(10_000_000_000);
        assert!(!o.fake.replay_playing(0), "the radio went quiet by itself");
        let dry = o.fake.replay_log().into_iter().find_map(|event| match event {
            ReplayEvent::Report { code: crate::device::TxCode::Underflow, tick, .. } => Some(tick),
            _ => None,
        });
        let dry = dry.expect("the chain starved");
        assert!(dry - at <= 2 * part && dry - at >= 2 * part - o.core.ticks(100_000), "radiated {} ticks of at most {}", dry - at, 2 * part);
        assert_eq!(o.lease_plays().len(), 2, "no turn, no command");
        // The host wakes: one turn finds the repeat over and settles the port without a refill.
        settle_all_owner(&mut o, 0);
        assert_eq!(o.phase(0), Phase::Idle);
        assert_eq!(o.lease_plays().len(), 2, "no command after the UNDERFLOW");
        assert_ne!(o.owners[0].ports()[0].state, PortState::Unusable);
        assert_eq!(o.fake.take_replay_unconfirmed(), None);
        // The repeat is over for the stream: a later booking is accepted and uploads.
        o.book(5, 0, len, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Uploading, "len {len}");
        stop_and_settle(&mut o, 0);
    }
}

#[test]
fn rp2b_m8_a_stop_after_the_chain_ran_dry_is_settled_by_that_underflow() {
    // UR-28b: the host was away until both commands ran dry; a Stop then finds the port idle, its STOP answers nothing, and the UNDERFLOW the device already holds is the port's confirmation: the zero
    // play follows, its ACK closes the port, and the port is not unusable.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.advance_ns(3_000_000_000);
    o.stop(2, 0);
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_ne!(o.owners[0].ports()[0].state, PortState::Unusable);
    assert!(o.lines("replay_play").last().unwrap().contains("eob=true"), "the zero play closed the port: {:?}", o.lines("replay_play"));
    assert_eq!(o.lease_plays().len(), 2);
    assert!(!lock(o.core.replay_block(0)).unconfirmed());
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

/// The Fake's log positions of the first STOP, its UNDERFLOW, the zero play and the ACK that closes it, and the ACK's tick.
fn stop_order(o: &Own) -> (i64, i64, i64) {
    let log = o.fake.replay_log();
    let stop = log.iter().rposition(|e| matches!(e, ReplayEvent::Stop { .. })).expect("a STOP");
    let ReplayEvent::Stop { tick: t0, .. } = log[stop] else { unreachable!() };
    let under = log.iter().position(|e| matches!(e, ReplayEvent::Report { code: crate::device::TxCode::Underflow, tick, .. } if *tick >= t0)).unwrap_or_else(|| panic!("its UNDERFLOW in {log:?}"));
    let zero = log.iter().rposition(|e| matches!(e, ReplayEvent::Play { num_samps: 8192, no_eob: false, .. })).expect("the zero play");
    let ack = log.iter().enumerate().find(|(i, e)| *i > zero && matches!(e, ReplayEvent::Report { code: crate::device::TxCode::BurstAck, .. })).map(|(i, _)| i).expect("its ACK");
    assert!(stop < under && under < zero && zero < ack, "STOP, UNDERFLOW, zero play, ACK: {stop} {under} {zero} {ack}");
    let ReplayEvent::Report { tick, .. } = log[ack] else { unreachable!() };
    let ReplayEvent::Report { tick: u, .. } = log[under] else { unreachable!() };
    (t0, u, tick)
}

#[test]
fn rp2b_s08_stop_confirmed_by_own_underflow_then_zero_close() {
    // RM-40: a Stop of a playing port is STOPped, confirmed by that port's own UNDERFLOW (ticked at or after the STOP), closed by the zero play (EOB, 8192 samples of the zero region) and the ACK that
    // answers it, by `s + W`; the UNDERFLOW is the Stop's, so no `radio.TX_UNDERFLOW` is told (RC1). At 1 MS/s and at 200 MS/s.
    for n in [200u64, 1] {
        let mut o = own_t(small(380_000_000), &[1], &[LEN], n, Some(1_000_000));
        let at = issued_floor(&mut o, LEN);
        o.advance_to(at + 3 * o.core.ticks(1_000_000));
        o.stop(2, 0);
        o.pass_all();
        let mut steps = 0;
        while o.phase(0) != Phase::Idle && steps < 6_000 {
            o.advance_ns(50_000);
            o.pass_all();
            steps += 1;
        }
        assert_eq!(o.phase(0), Phase::Idle, "n={n}");
        let (t0, u, ack) = stop_order(&o);
        assert!(u >= t0 && ack >= u, "n={n}");
        assert!(ack <= stop_bound(&o, 0), "the ACK is by s + W: {ack} > {} (n={n})", stop_bound(&o, 0));
        assert_eq!(o.lines("replay_stop").len(), 1, "one STOP (n={n}): {:?}", o.lines("replay_stop"));
        let dram = lock(o.core.replay_block(0)).dram.clone().unwrap();
        let zero = o.lines("replay_play").pop().unwrap();
        assert!(
            zero.contains(&format!("offset={} bytes={} num=8192", dram.zero.start, dram.zero.len)) && zero.contains("eob=true"),
            "the zero play reads the zero region and ends the burst (n={n}): {zero}"
        );
        assert!(o.events(kinds::TX_UNDERFLOW).is_empty(), "the UNDERFLOW of a Stop is not a run underflow (n={n})");
        assert_eq!(o.owners[0].ports()[0].state, PortState::Idle);
        assert_eq!(o.fake.take_replay_unconfirmed(), None);
        let end = end_row(&o, 0);
        assert_eq!((end["cause"].as_str(), end["end_kind"].as_str()), (Some("stop"), Some("observed")), "n={n}: {end:?}");
        assert_eq!(burst_rows(&o)[0]["end"], "stop", "n={n}");
    }
}

#[test]
fn rp2b_s08c_a_confirmation_is_the_ports_own_and_after_its_own_stop() {
    // (a) Two ports are STOPped one turn apart (port 1's first STOP is refused, then made a millisecond later): an UNDERFLOW of port 1 ticked after port 0's STOP but before its own confirms nothing of
    // port 1, which is still `Stopping` and gets no zero play; only its own UNDERFLOW does.
    use crate::device::{TxCode, TxReport};
    let mut o = own(small(380_000_000), &[2], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    let base = o.lines("replay_stop").len();
    o.spy.fail_nth("replay_stop", base + 1);
    o.spy.fail_nth("replay_stop", base + 2);
    o.stop(2, 0);
    o.owners[0].pass();
    assert!(matches!(o.owners[0].ports()[0].state, PortState::Stopping { .. }) && o.owners[0].ports()[1].state == PortState::Running);
    o.advance_ns(1_000_000);
    o.owners[0].pass();
    let [PortState::Stopping { t0: t0_a, .. }, PortState::Stopping { t0: t0_b, after }] = [o.owners[0].ports()[0].state, o.owners[0].ports()[1].state] else { panic!("both stopping") };
    assert!(t0_b > t0_a, "port 1's own STOP came later");
    let zeros = |o: &Own| o.lines("replay_play").iter().filter(|l| l.contains("port=1") && l.contains("eob=true")).count();
    let before = zeros(&o);
    lock(o.core.replay_block(0)).inject(1, TxReport { code: TxCode::Underflow, tick: Some(t0_a + 10), channel: 1 }, after + 1);
    o.owners[0].pass();
    assert!(matches!(o.owners[0].ports()[1].state, PortState::Stopping { .. }), "port 0's STOP floor does not confirm port 1");
    assert_eq!(zeros(&o), before);
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert!(o.owners[0].ports().iter().all(|rec| rec.state == PortState::Idle));
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

/// Stream 0's repeat is issued, then Stopped with the zero play's ACK withheld: returns the owner with its port `Closing`, and the Stop's bound `s + W`. The UNDERFLOW and the zero play are the device's own.
fn closing_with_ack_withheld() -> (Own, i64, u64) {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    o.spy.withhold_acks();
    o.stop(2, 0);
    let mut steps = 0;
    while !matches!(o.owners[0].ports()[0].state, PortState::Closing { .. }) && steps < 400 {
        o.pass_all();
        o.advance_ns(200_000);
        steps += 1;
    }
    let PortState::Closing { drain, .. } = o.owners[0].ports()[0].state else { panic!("closing: {:?}", o.owners[0].ports()[0].state) };
    let bound = stop_bound(&o, 0);
    assert!(o.dev() < bound, "the zero play is out before `s + W`");
    (o, bound, drain)
}

#[test]
fn rp2b_s08c_the_zero_ack_counts_by_its_own_tick_up_to_s_plus_w() {
    // RM-40: the stream's one deadline is the Stop's `s + W`, judged on the report's own tick: an ACK ticked at `s + W` closes the port (also when the owner reads it later), one ticked a tick later
    // does not, and the port is unusable at the first turn past `s + W`. The device's own ACK is withheld, the reports are the test's.
    use crate::device::{TxCode, TxReport};
    for (offset, late_turn, usable) in [(0i64, 0i64, true), (1, 0, false), (-5, 10, true)] {
        let (mut o, bound, drain) = closing_with_ack_withheld();
        lock(o.core.replay_block(0)).inject(0, TxReport { code: TxCode::BurstAck, tick: Some(bound + offset), channel: 0 }, drain + 1);
        // The turn that reads it: at `s + W` itself, or ten ticks past it for a delayed owner.
        o.advance_to(bound + late_turn);
        o.owners[0].pass();
        if usable {
            assert_eq!((o.phase(0), o.owners[0].ports()[0].state), (Phase::Idle, PortState::Idle), "offset {offset}, turn at {late_turn}");
        } else {
            assert_eq!(o.phase(0), Phase::Settling, "an ACK a tick past `s + W` confirms nothing, and `s + W` itself is not past it");
            o.advance_to(bound + 1);
            o.owners[0].pass();
            assert_eq!((o.phase(0), o.owners[0].ports()[0].state), (Phase::Idle, PortState::Unusable));
        }
        let _ = o.fake.take_replay_unconfirmed();
    }
}

#[test]
fn rp2b_s08c_a_second_stop_does_not_move_the_deadline() {
    // RM-40: a second Stop of a repeat that is already settling changes nothing: the first Stop's `s + W` is still the deadline, to the tick.
    let (mut o, bound, _) = closing_with_ack_withheld();
    o.advance_to(bound - 100);
    o.stop(3, 0);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Settling, "inside the window");
    o.advance_to(bound + 1);
    o.owners[0].pass();
    assert_eq!((o.phase(0), o.owners[0].ports()[0].state), (Phase::Idle, PortState::Unusable));
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s08d_the_first_stop_settles_against_its_own_deadline_when_a_later_stop_moved_the_term() {
    // RM-40, UR-39, review of 8c-2b (Sol 2): A is issued and its owner does not run. S1 is booked, then B at its floor; at B's issue edge S2 is booked, and B counts as issued by the clock, so S2's term
    // (`max(s2, at_B) + W`) replaces S1's. The owner then settles S1, which carries its own `s1 + W`: A's zero ACK, never sent, is not confirmed after it, and the port is unusable (UR-39), not still
    // waiting for S2's later bound.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    o.spy.withhold_acks();
    o.stop(2, 0);
    let first = stop_bound(&o, 0);
    let f2 = o.floor(0, LEN);
    o.book(3, 0, LEN, f2.floor.k, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, f2.floor.k);
    o.advance_to(due + 1);
    o.stop(4, 0);
    let second = stop_bound(&o, 0);
    assert!(second > first && due > first, "S2's term is later and B's edge is past S1's deadline");
    for _ in 0..4 {
        o.owners[0].pass();
    }
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable, "S1's deadline passed unconfirmed");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_n3_stop_then_a_timed_play_starts_on_time() {
    // RM-40, #142: a repeat booked right after a Stop, at its floor (the Stop's bound is in it), is issued after the zero play's ACK and starts on its time: the first play is timed (the DUC is fresh),
    // nothing is dropped and no `TIME_ERROR` is told. A booking a tick before the floor is late at its receipt.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.stop(2, 0);
    let f2 = o.floor(0, LEN);
    o.book(3, 0, LEN, f2.floor.k - 1, LatePolicy::DropAndFlag);
    assert_eq!(o.events(kinds::TIME_ERROR).len(), 1, "a tick before the floor is late at its receipt");
    settle_all_owner(&mut o, 0);
    o.book(4, 0, LEN, f2.floor.k, LatePolicy::DropAndFlag);
    let (start, due) = edge(&o, 0, f2.floor.k);
    assert!(o.dev() < due, "the floor is after the settlement");
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert_eq!(o.phase(0), Phase::Issued);
    let plays = o.lease_plays();
    assert!(matches!(plays[2], ReplayEvent::Play { time_ignored: false, dropped_first: false, start: s, issue, .. } if s == start && issue >= stop_order(&o).2), "{:?}", plays[2]);
    assert_eq!(o.events(kinds::TIME_ERROR).len(), 1, "no new TIME_ERROR");
    stop_and_settle(&mut o, 0);
}

#[test]
fn rp2b_n6b_a_withheld_ack_holds_the_next_issue_and_the_port_ends_unusable() {
    // RM-40, R5: a repeat booked at its floor after a Stop whose zero ACK never comes is not issued: the owner is still settling at its issue edge, hands nothing to the device, and at `s + W` the port
    // is unusable, so the booking is refused with R5's text (nothing uploaded, nothing in the ledger).
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    o.spy.withhold_acks();
    o.stop(2, 0);
    let f2 = o.floor(0, LEN);
    o.book(3, 0, LEN, f2.floor.k, LatePolicy::DropAndFlag);
    let lease = o.lease_plays().len();
    let records = o.lines("replay_record").len();
    let until = o.clocks[0].instant(f2.floor.k);
    while o.dev() < until {
        o.pass_all();
        o.advance_ns(200_000);
        if o.phase(0) == Phase::Settling {
            assert_eq!(o.lease_plays().len(), lease, "nothing is issued while the stop is unconfirmed");
        }
    }
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable);
    assert_eq!((o.lease_plays().len(), o.lines("replay_record").len()), (lease, records), "no upload and no play for the refused booking");
    assert!(o.rejected_rows().iter().any(|row| row["reason"] == super::tx::text::unusable(0)), "{:?}", o.rejected_rows());
    assert!(!lock(&o.core.streams).replay.holds(1));
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_n6c_an_unusable_port_makes_every_replay_booking_of_the_radio_refused() {
    // UR-39 (R5): the text says the radio is not usable, so a booking on another stream of the device is refused too, naming the port that did not confirm.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    o.spy.withhold_acks();
    o.stop(2, 0);
    let w = super::stop_window(&o.core, &o.core.description.replay.unwrap(), o.clocks[0].n);
    let until = o.dev() + w + o.core.ticks(2 * IDLE_NS);
    while o.dev() < until {
        o.pass_all();
        o.advance_ns(200_000);
    }
    o.pass_all();
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable);
    let plays = o.lines("replay_play").len();
    let start = ahead(&o, 1, 10_000);
    o.book(3, 1, LEN, start, LatePolicy::DropAndFlag);
    o.pass_all();
    assert!(o.rejected_rows().iter().any(|row| row["reason"] == super::tx::text::unusable(0)), "{:?}", o.rejected_rows());
    assert_eq!(o.lines("replay_play").len(), plays, "nothing is handed to the device for stream 1");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_n6d_a_held_booking_is_refused_at_its_issue_edge_once_another_stream_went_unusable() {
    // UR-39 (R5): stream 1's booking is uploaded and held (150 ms ahead) when stream 0's Stop is never acknowledged; stream 0's port is unusable at `s + W` (about 85 ms), before stream 1's issue edge. At that
    // edge the held booking is refused with R5's text and nothing is handed to the device for port 1.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    let start = ahead(&o, 1, 150);
    o.book(2, 1, LEN, start, LatePolicy::DropAndFlag);
    while o.phase(1) != Phase::Held {
        o.pass_all();
        o.advance_ns(200_000);
    }
    let port1_plays = |o: &Own| o.fake.replay_log().iter().filter(|e| matches!(e, ReplayEvent::Play { port: 1, .. })).count();
    let before = port1_plays(&o);
    o.spy.withhold_acks();
    o.stop(3, 0);
    let (_, due) = edge(&o, 1, start);
    while o.dev() < due + o.core.ticks(2 * IDLE_NS) {
        o.pass_all();
        o.advance_ns(200_000);
    }
    o.pass_all();
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable);
    assert_eq!(o.phase(1), Phase::Idle, "the held booking was refused at its issue edge");
    assert!(o.rejected_rows().iter().any(|row| row["reason"] == super::tx::text::unusable(0)), "{:?}", o.rejected_rows());
    assert_eq!(port1_plays(&o), before, "nothing was handed to the device for port 1");
    assert!(!lock(&o.core.streams).replay.holds(2), "the refused booking left the ledger");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s12_run_stop_during_play() {
    // UR-26: `Provider::stop` while a repeat plays: the owner reads the stop, STOPs the port, closes it with the zero play and its ACK within its bound, hands nothing more to the device, and leaves nothing
    // for the teardown to keep.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.halt(ezsdr_radio::CancelReason::ProviderStop);
    let plays = o.lines("replay_play").len();
    let owner = o.owners.remove(0);
    owner.shutdown();
    assert!(!lock(o.core.replay_block(0)).unconfirmed());
    let after = o.lines("replay_play");
    assert_eq!(after.len(), plays + 1, "only the zero play: {after:?}");
    assert!(after.last().unwrap().contains("eob=true"));
    assert!(!o.fake.replay_playing(0));
    ezsdr_kernel::module_api::Provider::cleanup(&mut o.radio);
    assert_eq!(o.spy.mark_losts(), 0, "nothing was left unconfirmed");
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
    let end = replay_rows(&o, "end");
    assert_eq!((end.len(), end[0]["cause"].as_str(), end[0]["radiated"].as_bool()), (1, Some("stop"), Some(true)), "{end:?}");
}

/// The Fake's first STOP at or after `from` (a log index): its tick, the `s` of a settlement the owner began itself.
fn first_stop_tick(o: &Own, from: usize) -> i64 {
    o.fake.replay_log().into_iter().skip(from).find_map(|e| if let ReplayEvent::Stop { tick, .. } = e { Some(tick) } else { None }).expect("a STOP")
}

/// A settlement the owner began itself, with every UNDERFLOW withheld: the port is unusable at the first turn past `s + W` (`s` the tick read before the first STOP), not at `s + W` itself.
fn assert_deadline(o: &mut Own, s: i64, what: &str) {
    assert_deadline_from(o, s, 0, what);
}

/// As [`assert_deadline`] for a repeat issued and not yet started (`start` its start): the deadline counts from the later of `s` and `start` (RM-40).
fn assert_deadline_from(o: &mut Own, s: i64, start: i64, what: &str) {
    let s = s.max(start);
    let w = super::stop_window(&o.core, &o.core.description.replay.unwrap(), o.clocks[0].n);
    o.advance_to(s + w);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Settling, "{what}: not past `s + W` at `s + W`");
    o.advance_to(s + w + 1);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Idle, "{what}: past `s + W`");
    assert!(o.owners[0].ports().iter().any(|rec| rec.state == PortState::Unusable), "{what}");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s08d_internal_stops_have_a_deadline() {
    // R3.3: a STOP the owner makes itself (a refused issue, a refill the device refuses, a report that ends one port of two) has the deadline `max(s, at) + W`, `s` the tick read before the first STOP; with the
    // confirmation withheld the port is unusable at the first turn past it and the next booking is refused (R5).
    let base = own(small(380_000_000), &[2], &[LEN]).plays().len();
    // (1) a refused issue: port 1's head is answered full.
    let config = fake_config(Some(FakeReplayConfig { link_bytes_per_s: 380_000_000, ..replay_config() }), vec![FakeFault::ReplayOpFailed(base + 1)]);
    let mut o = own(config, &[2], &[LEN]);
    o.spy.withhold_underflows();
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (start, due) = edge(&o, 0, at);
    let from = o.fake.replay_log().len();
    o.drive(due + 1);
    o.advance_to(o.dev().max(due + 1));
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Settling);
    let s = first_stop_tick(&o, from);
    assert_deadline_from(&mut o, s, start, "a refused issue");
    // (2) a refill the device refuses (not as full): the repeat ends.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.spy.withhold_underflows();
    let end0 = accepted(&o, 0)[0].end;
    o.advance_to(end0 - 1);
    o.pass_all();
    o.spy.fail_after("replay_play", 0);
    o.advance_to(end0);
    let from = o.fake.replay_log().len();
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Settling, "{:?}", o.names());
    let s = first_stop_tick(&o, from);
    assert_deadline(&mut o, s, "a refused refill");
    // (3) a report that ends port 0 of two: both ports are STOPped.
    let mut o = own(small(380_000_000), &[2], &[LEN]);
    issued_floor(&mut o, LEN);
    o.spy.withhold_underflows();
    let end0 = accepted(&o, 0)[0].end;
    o.advance_to(end0 - 1);
    let drain = lock(o.core.replay_block(0)).drains() + 1;
    lock(o.core.replay_block(0)).inject(0, crate::device::TxReport { code: crate::device::TxCode::TimeError, tick: Some(end0 - 5), channel: 0 }, drain);
    o.advance_to(end0);
    let from = o.fake.replay_log().len();
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Settling);
    assert_eq!(o.lines("replay_stop").len(), 2, "every port of the stream is stopped: {:?}", o.lines("replay_stop"));
    let s = first_stop_tick(&o, from);
    assert_deadline(&mut o, s, "a one-port fault");
}

#[test]
fn rp2b_s16b_a_refused_refill_ends_the_repeat_and_a_full_one_is_made_again() {
    // Q13: a refill answered full is made again on the next turn and the chain goes on (nothing is stopped); one the device refuses ends the repeat as a settlement of every port (STOP, UNDERFLOW,
    // zero play, ACK) with nothing left playing, and the next booking proceeds.
    let base = own(small(380_000_000), &[1], &[LEN]).plays().len();
    let config = fake_config(Some(FakeReplayConfig { link_bytes_per_s: 380_000_000, ..replay_config() }), vec![FakeFault::ReplayOpFailed(base + 2)]);
    let mut o = own(config, &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let stops = o.lines("replay_stop").len();
    let end0 = accepted(&o, 0)[0].end;
    o.advance_to(end0);
    o.pass_all();
    assert_eq!(o.lease_plays().len(), 2, "full: nothing queued");
    assert_eq!(o.phase(0), Phase::Live);
    o.advance_ns(200_000);
    o.pass_all();
    assert_eq!(o.lease_plays().len(), 3, "made again on the next turn");
    assert_eq!(o.lines("replay_stop").len(), stops, "nothing was stopped");
    stop_and_settle(&mut o, 0);
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let end0 = accepted(&o, 0)[0].end;
    o.advance_to(end0 - 1);
    o.spy.fail_after("replay_play", 0);
    o.advance_to(end0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling);
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_ne!(o.owners[0].ports()[0].state, PortState::Unusable);
    assert!(!o.fake.replay_playing(0));
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
    o.book(5, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading, "a later booking proceeds");
}

#[test]
fn rp2b_c01_a_staged_value_is_applied_before_the_next_repeat_is_issued() {
    // RM-21, UR-26: a cold value is accepted while nothing plays and after a Stop that radiated only from the instant the Stop leaves the stream (`busy_until`), refused before it. The next repeat carries it:
    // the device is configured (untimed) before that repeat's first play, with an `applied` row, and a repeat issued with the same values configures nothing again.
    use ezsdr_kernel::module_api::{Dispatched, UpdateClass};
    const F2: f64 = 2.4e9;
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let update = |o: &Own, id: u64, freq: f64| {
        let action =
            Action::UpdateParameter { target: target_of(&o.core.id), key: Key::parse("radio.tx.c0.frequency_hz").unwrap(), value: Value::num(freq).unwrap(), class: UpdateClass::Cold, at: None };
        o.control.lock().unwrap().book(Dispatched::new(ActionId(id), action, Some(o.core.id.clone())));
    };
    let refused = |o: &Own| o.events(kinds::COMMAND_REJECTED).len();
    // Accepted with nothing booked, and applied to the first repeat.
    update(&o, 10, 2.3e9);
    assert_eq!(refused(&o), 0);
    issued_floor(&mut o, LEN);
    let log = o.spy.log();
    let first_apply = log.iter().position(|l| l.starts_with("apply Tx chan=0 freq=Some(2300000000.0)")).expect("the staged value reached the device");
    let first_play = log.iter().position(|l| l.starts_with("replay_play") && l.contains("at=Some")).unwrap();
    assert!(first_apply < first_play, "configured before the first play: {log:?}");
    // A Stop of a radiating repeat: the value is refused until `busy_until`.
    o.stop(2, 0);
    settle_all_owner(&mut o, 0);
    let busy = lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).replay_stop.unwrap().busy_until;
    o.advance_to(busy - 1);
    update(&o, 11, F2);
    assert_eq!(refused(&o), 1, "refused before `busy_until`");
    o.advance_to(busy);
    update(&o, 12, F2);
    assert_eq!(refused(&o), 1, "accepted at `busy_until`");
    let applies = o.spy.log().iter().filter(|l| l.starts_with("apply Tx")).count();
    let f = o.floor(0, LEN);
    o.book(13, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, f.floor.k);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert_eq!(o.phase(0), Phase::Issued);
    let log = o.spy.log();
    let apply = log.iter().rposition(|l| l.starts_with(&format!("apply Tx chan=0 freq=Some({F2:?})"))).expect("the second value reached the device");
    let play = log.iter().rposition(|l| l.starts_with("replay_play") && l.contains("at=Some")).unwrap();
    assert!(apply < play, "configured before that repeat's first play");
    assert_eq!(log.iter().filter(|l| l.starts_with("apply Tx")).count(), applies + 1);
    let rows = lock(&o.core.rec).written().into_iter().find(|(name, _)| *name == "applied").map(|(_, rows)| rows).unwrap();
    assert!(rows.as_array().unwrap().iter().any(|row| row["claimed"] == json!(F2) && row["key"].as_str().is_some_and(|k| k.contains("frequency_hz"))), "{rows}");
    stop_and_settle(&mut o, 0);
    // A third repeat with no new value configures nothing.
    let applies = o.spy.log().iter().filter(|l| l.starts_with("apply Tx")).count();
    let f = o.floor(0, LEN);
    o.book(14, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, f.floor.k);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert_eq!(o.spy.log().iter().filter(|l| l.starts_with("apply Tx")).count(), applies, "the device already holds the values");
    stop_and_settle(&mut o, 0);
}

#[test]
fn rp2b_s08e_a_user_stops_deadline_is_the_stop_term_not_the_owners_turn() {
    // RM-40 (Opus m7): the deadline of a user Stop is `s + W` of its booking (the Stop term's bound, which the next booking's floor already counts), however late the owner's turn is: an owner that
    // reads the Stop 5 ms after it was booked still gives up at `s + W`, to the tick, not at its own `t0 + W`.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    o.spy.withhold_underflows();
    o.stop(2, 0);
    let bound = stop_bound(&o, 0);
    o.advance_ns(5_000_000);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Settling);
    o.advance_to(bound);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Settling, "not past `s + W` at `s + W`");
    o.advance_to(bound + 1);
    o.owners[0].pass();
    assert_eq!((o.phase(0), o.owners[0].ports()[0].state), (Phase::Idle, PortState::Unusable));
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s08c_an_ack_older_than_the_zero_play_closes_nothing() {
    // RM-40, #142: a `BurstAck` ticked before the zero play was issued (an earlier burst's, drained after the play) does not close the port: only an ACK at or after the play's tick does.
    use crate::device::{TxCode, TxReport};
    let (mut o, bound, drain) = closing_with_ack_withheld();
    let PortState::Closing { before, .. } = o.owners[0].ports()[0].state else { panic!("closing") };
    lock(o.core.replay_block(0)).inject(0, TxReport { code: TxCode::BurstAck, tick: Some(before - 1), channel: 0 }, drain + 1);
    o.owners[0].pass();
    assert!(matches!(o.owners[0].ports()[0].state, PortState::Closing { .. }), "an ACK older than the play closes nothing");
    lock(o.core.replay_block(0)).inject(0, TxReport { code: TxCode::BurstAck, tick: Some(before), channel: 0 }, drain + 1);
    o.owners[0].pass();
    assert_eq!((o.phase(0), o.owners[0].ports()[0].state), (Phase::Idle, PortState::Idle), "an ACK at the play's tick does (by {bound})");
    let _ = o.fake.take_replay_unconfirmed();
}

// ---------------------------------------------------------------- 8c-2b-3b fix round (Opus M1, m1-m6; Neon M1-M3)

/// The owner's starvation tolerance in ticks.
fn tol_of(o: &Own) -> i64 {
    o.core.ticks(super::tx::STARVE_TOL_NS)
}

/// The `replay_play` calls of the spy that are zero plays (EOB).
fn zero_plays(o: &Own) -> usize {
    o.lines("replay_play").iter().filter(|line| line.contains("eob=true")).count()
}

#[test]
fn rp2b_s16c_a_full_refill_is_made_again_while_the_chain_can_be_fed_and_not_after() {
    // Q13, D5: a refill answered full is made again on the next turn while the chain still holds time (`before + tol < last.end`); once the owner's own time shows the chain dry, nothing is handed over
    // (a command accepted then would start untimed, out of phase) and the repeat ends as starved: STOP, UNDERFLOW, zero play, ACK.
    let base = own(small(380_000_000), &[1], &[LEN]).plays().len();
    let faults = |n: usize| fake_config(Some(FakeReplayConfig { link_bytes_per_s: 380_000_000, ..replay_config() }), (2..2 + n).map(|i| FakeFault::ReplayOpFailed(base + i)).collect());
    // Two full answers, then the chain is fed with time to spare.
    let mut o = own(faults(2), &[1], &[LEN]);
    let tol = tol_of(&o);
    issued_floor(&mut o, LEN);
    let (end0, end1) = (accepted(&o, 0)[0].end, accepted(&o, 0)[1].end);
    o.advance_to(end0);
    assert!(!o.pass_all(), "a full queue is no progress: the loop sleeps");
    o.advance_ns(200_000);
    o.pass_all();
    assert_eq!(o.lease_plays().len(), 2, "still full");
    o.advance_to(end1 - 2 * tol);
    o.pass_all();
    assert_eq!(o.lease_plays().len(), 3, "made again while it can be fed");
    assert_eq!(o.phase(0), Phase::Live);
    stop_and_settle(&mut o, 0);
    // Full once, and the owner's next turn finds the chain dry: nothing more is handed over, the repeat ends starved.
    let mut o = own(faults(1), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let (end0, end1) = (accepted(&o, 0)[0].end, accepted(&o, 0)[1].end);
    o.advance_to(end0);
    o.pass_all();
    o.advance_to(end1 - tol);
    o.pass_all();
    assert_eq!(o.lease_plays().len(), 2, "no refill is handed to a chain that is dry: {:?}", o.names());
    assert_eq!(o.phase(0), Phase::Settling, "the repeat ended as starved");
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_ne!(o.owners[0].ports()[0].state, PortState::Unusable);
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_s16e_a_refill_never_follows_a_chain_the_owner_sees_dry() {
    // Opus M1: the host is away past the end of the last command and the device's UNDERFLOW has not reached the owner yet (withheld): the turn finds a refill due, reads a time at or past the chain's end,
    // and hands nothing over. Wrong: an untimed command accepted after the chain starved, which radiates out of phase.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.spy.withhold_underflows();
    let end1 = accepted(&o, 0)[1].end;
    o.advance_to(end1 + 10_000);
    o.pass_all();
    assert_eq!(o.lease_plays().len(), 2, "nothing was handed to a dry chain: {:?}", o.names());
    assert_eq!(o.phase(0), Phase::Settling);
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_r2_a_stale_report_does_not_end_a_healthy_repeat() {
    // Neon M1, Opus m2: an ending report of an earlier drain (another stream's drain stashed it before this repeat was issued) or ticked before the repeat's first command ends nothing: the refill is made.
    use crate::device::{TxCode, TxReport};
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    // No tick: only the drain half of the filter can reject it.
    lock(o.core.replay_block(0)).inject(0, TxReport { code: TxCode::Underflow, tick: None, channel: 0 }, 0);
    issued_floor(&mut o, LEN);
    let (first, end0) = (accepted(&o, 0)[0].tick_before, accepted(&o, 0)[0].end);
    // A report of a later drain, ticked before the repeat's first command (an earlier run's, read late).
    let drain = lock(o.core.replay_block(0)).drains() + 1;
    for code in [TxCode::TimeError, TxCode::Underflow] {
        lock(o.core.replay_block(0)).inject(0, TxReport { code, tick: Some(first - 1), channel: 0 }, drain);
    }
    o.advance_to(end0);
    o.pass_all();
    assert_eq!(o.lease_plays().len(), 3, "the refill was made: {:?}", o.names());
    assert_eq!(o.phase(0), Phase::Live);
    stop_and_settle(&mut o, 0);
}

#[test]
fn rp2b_r3_a_failed_time_read_in_a_refill_turn_does_not_hold_the_other_ports() {
    // Neon M2: a time read that fails without a loss before one port's refill is noted and the turn goes on with the other ports; the failed one is made again on the next turn. The turn that queued
    // something is progress, one that queued nothing is not (the loop sleeps).
    // The reads of a due turn: the turn's own, the drain's, then one before each refill; failing each in turn finds the one before port 0's refill.
    let mut found = false;
    for skip in 0..6 {
        let mut o = own(small(380_000_000), &[2], &[LEN]);
        issued_floor(&mut o, LEN);
        let end0 = accepted(&o, 0)[0].end;
        o.advance_to(end0);
        let before = o.lease_plays().len();
        o.spy.fail_after("time_now", skip);
        o.pass_all();
        let queued = o.lease_plays().len() - before;
        // Port 1 alone was refilled: the read before port 0's refill failed and did not hold port 1 up.
        if queued == 1 && lease_log(&o).last().is_some_and(|play| play.0 == 1) {
            found = true;
            assert_eq!(o.phase(0), Phase::Live);
            o.advance_ns(200_000);
            o.pass_all();
            assert_eq!(o.lease_plays().len() - before, 2, "the failed port was refilled on the next turn");
        }
        stop_and_settle(&mut o, 0);
    }
    assert!(found, "a read before one port's refill failed and the other port was still refilled");
}

#[test]
fn rp2b_r4_a_repeat_that_ended_on_the_device_closes_its_record() {
    // Neon M1, Opus m3: a repeat the device ended (here starved, the UNDERFLOW read by the next turn) radiated, so its record ends at the instant the owner settled it by the Replay Stop rule, with no host
    // close margin: at that instant a cold UpdateParameter is accepted and a booking at its floor is accepted, while the span it radiated still refuses an overlapping booking.
    use ezsdr_kernel::module_api::{Dispatched, UpdateClass};
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    let end1 = accepted(&o, 0)[1].end;
    o.advance_to(end1 + 1_000_000);
    o.pass_all();
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert!(!lock(&o.core.streams).replay.holds(0), "the ledger gave the booking back");
    // The radiated span still refuses an overlapping booking (before any later booking prunes it).
    let k = o.clocks[0].at_or_after(start) + 1_000;
    let overlap = lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.record.accept(k, Some(100), o.core.now(), |_| i64::MIN, 0, ezsdr_radio::staging::Receipt::input());
    assert!(overlap.is_err(), "the radiated span stays in the record");
    // Immediately at idle: a cold value and a booking at its floor.
    let action = Action::UpdateParameter { target: target_of(&o.core.id), key: Key::parse("radio.tx.c0.frequency_hz").unwrap(), value: Value::num(2.3e9).unwrap(), class: UpdateClass::Cold, at: None };
    o.control.lock().unwrap().book(Dispatched::new(ActionId(20), action, Some(o.core.id.clone())));
    let f = o.floor(0, LEN);
    o.book(21, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
    assert!(o.events(kinds::COMMAND_REJECTED).is_empty(), "no busy margin after the repeat ended: {:?}", o.rejected_rows());
    o.stop(22, 0);
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
}

#[test]
fn rp2b_s08c_a_timestamp_less_underflow_confirms_nothing() {
    // RM-40 (R3.3 (c)): an UNDERFLOW without a tick carries no evidence of when it happened: it neither confirms a STOP nor starts the zero play.
    use crate::device::{TxCode, TxReport};
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    o.spy.withhold_underflows();
    let zeros = zero_plays(&o);
    o.stop(2, 0);
    o.owners[0].pass();
    let PortState::Stopping { after, .. } = o.owners[0].ports()[0].state else { panic!("stopping") };
    lock(o.core.replay_block(0)).inject(0, TxReport { code: TxCode::Underflow, tick: None, channel: 0 }, after + 1);
    o.owners[0].pass();
    assert!(matches!(o.owners[0].ports()[0].state, PortState::Stopping { .. }), "confirmed by a report with no tick");
    assert_eq!(zero_plays(&o), zeros);
    let bound = stop_bound(&o, 0);
    o.advance_to(bound + 1);
    o.owners[0].pass();
    assert_eq!((o.phase(0), o.owners[0].ports()[0].state), (Phase::Idle, PortState::Unusable));
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s08f_a_dry_chains_underflow_counts_only_within_the_deadline() {
    // UR-28b (Opus m4, Neon minor 1): the idle-proof UNDERFLOW is a confirmation only when its own tick is at or before `s + W`: a Stop booked while the chain ran, whose settlement the owner could not finish
    // before the chain ran dry long after `s + W`, is not confirmed by that late UNDERFLOW, and no zero play is made past the deadline.
    use crate::device::{TxCode, TxReport};
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    o.spy.withhold_underflows();
    let zeros = zero_plays(&o);
    o.stop(2, 0);
    o.owners[0].pass();
    let PortState::Stopping { after, .. } = o.owners[0].ports()[0].state else { panic!("stopping") };
    let end1 = accepted(&o, 0)[1].end;
    assert!(end1 > stop_bound(&o, 0), "the chain runs dry after `s + W`");
    lock(o.core.replay_block(0)).inject(0, TxReport { code: TxCode::Underflow, tick: Some(end1), channel: 0 }, after + 1);
    o.advance_to(end1);
    o.owners[0].pass();
    assert_eq!(zero_plays(&o), zeros, "no zero play past the deadline");
    assert_eq!((o.phase(0), o.owners[0].ports()[0].state), (Phase::Idle, PortState::Unusable));
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s08g_a_failed_time_read_before_the_zero_play_is_made_again() {
    // Opus m5: the STOP's UNDERFLOW is read and the time read before the zero play fails without a loss: the confirmation is kept and the zero play follows on the next turn; the port is not unusable.
    // The reads of the turn that finds the UNDERFLOW are failed in turn.
    let mut tried = 0;
    for skip in 0..6 {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let at = issued_floor(&mut o, LEN);
        o.advance_to(at + 3 * o.core.ticks(1_000_000));
        o.stop(2, 0);
        o.owners[0].pass();
        let PortState::Stopping { t0, .. } = o.owners[0].ports()[0].state else { panic!("stopping") };
        o.advance_to(t0 + o.core.ticks(75_000_000));
        o.spy.fail_after("time_now", skip);
        o.owners[0].pass();
        tried += 1;
        settle_all_owner(&mut o, 0);
        assert_eq!(o.phase(0), Phase::Idle, "skip {skip}");
        assert_ne!(o.owners[0].ports()[0].state, PortState::Unusable, "a failed read makes the port unusable (skip {skip})");
        assert_eq!(o.fake.take_replay_unconfirmed(), None, "skip {skip}");
    }
    assert_eq!(tried, 6);
}

#[test]
fn rp2b_c01b_a_refused_apply_refuses_the_booking_and_the_device_holds_none() {
    // UR-12, R5: the booking's staged values are applied before its upload; an apply the device refuses (not a loss) refuses the booking with a failed record and nothing is uploaded or played, the stream's
    // configured mark is unknown, and the next booking applies again and proceeds.
    use ezsdr_kernel::module_api::{Dispatched, UpdateClass};
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let action = Action::UpdateParameter { target: target_of(&o.core.id), key: Key::parse("radio.tx.c0.frequency_hz").unwrap(), value: Value::num(2.3e9).unwrap(), class: UpdateClass::Cold, at: None };
    o.control.lock().unwrap().book(Dispatched::new(ActionId(10), action, Some(o.core.id.clone())));
    let plays = o.lines("replay_play").len();
    let sends = o.lines("replay_send").len();
    o.spy.fail_after("apply", 0);
    let f = o.floor(0, LEN);
    o.book(1, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Idle, "refused");
    assert_eq!(o.events(kinds::COMMAND_REJECTED).iter().map(|e| e.payload["action"].clone()).collect::<Vec<_>>(), [json!(1)]);
    assert_eq!((o.lines("replay_send").len(), o.lines("replay_play").len()), (sends, plays), "nothing was uploaded or played");
    assert_eq!(lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).configured, None, "the device is taken to hold none of the values");
    assert!(!lock(&o.core.streams).replay.holds(0));
    let applies = o.lines("apply").len();
    let f = o.floor(0, LEN);
    o.book(2, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, f.floor.k);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert_eq!(o.phase(0), Phase::Issued, "the next booking applies again and proceeds");
    assert_eq!(o.lines("apply").len(), applies + 1);
    stop_and_settle(&mut o, 0);
}

#[test]
fn rp2b_f5c_a_stop_before_the_claim_plays_nothing() {
    // UR-21, F5: (a) a Stop one tick before `issue_due` cancels the booking: no play, no Stop term (nothing radiated); (b) a Stop one tick after `issue_due` that the owner reads before its claim also hands
    // nothing over, but it radiates by the pure rule: the stream carries its Stop term and the next booking's floor starts at or after its cut. (c) the claim is one section of the lock (`rp2b_fx4`).
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let plays = o.lines("replay_play").len();
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due - 2);
    o.advance_to(due - 1);
    o.stop(2, 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!(o.lines("replay_play").len(), plays, "(a) no play");
    assert!(lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).replay_stop.is_none(), "(a) nothing radiated, no Stop term");
    let end = replay_rows(&o, "end");
    assert_eq!((end.len(), end[0]["cause"].as_str(), end[0]["radiated"].as_bool()), (1, Some("cancelled"), Some(false)), "(a) the Manifest says nothing was radiated: {end:?}");
    assert!(burst_rows(&o).is_empty() && replay_rows(&o, "issue").is_empty(), "(a)");
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let plays = o.lines("replay_play").len();
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due - 1);
    o.advance_to(due + 1);
    o.stop(2, 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!(o.lines("replay_play").len(), plays, "(b) no play");
    let stop = lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).replay_stop.expect("(b) the Stop radiates by the pure rule");
    assert!(o.floor(0, LEN).floor.k >= stop.cut, "(b) the next booking's floor counts the Stop's cut");
    let end = replay_rows(&o, "end");
    assert_eq!((end.len(), end[0]["radiated"].as_bool()), (1, Some(false)), "(b) handed nothing over: {end:?}");
    assert!(burst_rows(&o).is_empty(), "(b)");
    let (start, _) = edge(&o, 0, at);
    let w = super::stop_window(&o.core, &o.core.description.replay.unwrap(), o.clocks[0].n);
    assert_eq!(stop.bound, start + w, "(b) the Stop bound is `max(s, at) + W` with `at` ahead of `s` (2b-4c)");
}

#[test]
fn rp2b_f5c_d_a_stop_of_an_issued_repeat_before_at_is_bound_from_at() {
    // UR-21, UR-28b, RM-40 (2b-4c, owner 2026-12-10): a repeat is issued (claimed), a Stop comes between its issue and its start `at`: the Stop's bound is `at + W`, the cut the sample at or after it, and
    // the next booking's floor follows it. A Stop at `at` or after it is `s + W`. At 1 MS/s and 200 MS/s, with the default `tx_in_flight` and with 1 ms: the port's own
    // UNDERFLOW comes after `at` and its zero play's ACK inside the bound, and the port is usable afterwards (the 2b-3b report's 200 MS/s case ended `Unusable` with the bound at `s + W`).
    for (n, t) in [(200u64, None), (1, None), (200, Some(1_000_000)), (1, Some(1_000_000))] {
        for after in [false, true] {
            let mut o = own_t(small(380_000_000), &[1], &[LEN], n, t);
            let at = ahead(&o, 0, 10_000);
            o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
            let (start, due) = edge(&o, 0, at);
            o.drive(due - 1);
            o.advance_to(due + 1);
            o.pass_all();
            assert_eq!(o.phase(0), Phase::Issued, "n={n}: the repeat is claimed");
            let s = if after { start + 1_000 } else { due + 1_000 };
            o.advance_to(s);
            o.stop(2, 0);
            let w = super::stop_window(&o.core, &o.core.description.replay.unwrap(), o.clocks[0].n);
            let expect = s.max(start) + w;
            assert_eq!(stop_bound(&o, 0), expect, "n={n} after={after}: max(s, at) + W");
            let cut = lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).replay_stop.expect("the Stop radiates").cut;
            assert_eq!(cut, o.clocks[0].at_or_after(expect), "n={n} after={after}: the cut is the sample at or after the bound");
            assert!(o.floor(0, LEN).floor.k >= cut, "n={n} after={after}: the next floor follows the bound");
            let mut steps = 0;
            while o.phase(0) != Phase::Idle && steps < 6_000 {
                o.advance_ns(50_000);
                o.pass_all();
                steps += 1;
            }
            assert_eq!(o.phase(0), Phase::Idle, "n={n} after={after}");
            let (_, u, ack) = stop_order(&o);
            assert!(u > start && ack <= expect, "n={n} t={t:?} after={after}: the UNDERFLOW ({u}) comes after `at` ({start}) and the zero play's ACK ({ack}) by the bound ({expect})");
            assert_eq!(o.owners[0].ports()[0].state, PortState::Idle, "n={n} after={after}: the port is usable");
            assert_eq!(o.fake.take_replay_unconfirmed(), None, "n={n} after={after}");
            let end = end_row(&o, 0);
            assert_eq!(end["cause"].as_str(), Some("stop"), "n={n} after={after}: {end:?}");
        }
    }
}

// ------------------------------------------------------------------ 2b-4: endings, headers, the Manifest section

/// The rows of `ezsdr.radio.uhd.replay` so far, of one kind.
fn replay_rows(o: &Own, kind: &str) -> Vec<serde_json::Value> {
    lock(&o.core.rec).replay.iter().filter(|row| row["row"] == kind).cloned().collect()
}

fn burst_rows(o: &Own) -> Vec<serde_json::Value> {
    lock(&o.core.rec).bursts.to_vec()
}

fn payload_of(event: &Event) -> serde_json::Value {
    serde_json::to_value(&event.payload).unwrap()
}

#[test]
fn rp2b_u02_classify_tells_a_dry_device_from_a_starved_chain() {
    use super::tx::{Accepted, Cause, Kind, classify};
    let lease = |start, end, before, after| Accepted { kind: Kind::Lease, start, end, tick_before: before, tick_after: after };
    let (a, b) = (lease(0, 100, -5, -1), lease(100, 200, 10, 20));
    // The second command had returned before the UNDERFLOW and starts at or after it: the device's own memory ran dry with a successor.
    assert_eq!(classify(&[a, b], 90, 5), Cause::Device);
    // The chain ran out at its end, within the tolerance of it: starved.
    assert_eq!(classify(&[a, b], 197, 5), Cause::Starved);
    assert_eq!(classify(&[a, b], 195, 5), Cause::Starved);
    assert_eq!(classify(&[a, b], 194, 5), Cause::Device, "early by more than the tolerance and nothing queued after it");
    // A command whose call returned at or after the UNDERFLOW is not counted: its successor was not certainly queued.
    assert_eq!(classify(&[a, lease(100, 200, 80, 105)], 100, 5), Cause::Starved, "the second call returned after the dry edge");
    // A successor that returned before the UNDERFLOW and starts at or after it makes it the device's, even where the UNDERFLOW is within the tolerance of the last command's end.
    assert_eq!(classify(&[a, lease(100, 102, 10, 20)], 98, 5), Cause::Device, "a queued successor, though the UNDERFLOW is near the end");
}

#[test]
fn rp2b_m01_the_manifest_rows_of_a_starved_repeat() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    let end1 = accepted(&o, 0)[1].end;
    o.advance_to(end1 + 1_000_000);
    o.pass_all();
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    let (up, issue, end) = (replay_rows(&o, "upload"), replay_rows(&o, "issue"), replay_rows(&o, "end"));
    assert_eq!((up.len(), issue.len(), end.len()), (1, 1, 1), "{:?}", lock(&o.core.rec).replay.to_vec());
    assert_eq!(up[0]["port"], 0);
    assert!(up[0]["finished_at_tick"].as_i64().unwrap() > 0 && up[0]["bytes"].as_u64().unwrap() > 0);
    assert_eq!(issue[0]["at"], start, "the issue row names the repeat's start tick");
    assert!(issue[0]["issued_at_tick"].as_i64().unwrap() >= up[0]["finished_at_tick"].as_i64().unwrap());
    assert_eq!(end[0]["cause"], "starved");
    assert_eq!(end[0]["end_kind"], "observed");
    assert_eq!(end[0]["radiated"], true);
    assert!(end[0]["end_tick"].as_i64().unwrap() >= end1 - o.core.ticks(STARVE_TOL_NS_TEST), "the end is the UNDERFLOW's tick: {:?}", end[0]);
    for absent in ["error_tick", "onset"] {
        assert!(end[0].get(absent).is_none(), "{absent} only when observed");
    }
    // The section is written, the raw reports stay in `async`, and the record bound counts per kind.
    let written = lock(&o.core.rec).written();
    assert!(written.iter().any(|(name, _)| *name == "replay"));
    // A TX_UNDERFLOW of cause starved was told.
    let events = o.events(kinds::TX_UNDERFLOW);
    assert_eq!(events.len(), 1);
    assert_eq!((&payload_of(&events[0])["cause"], &payload_of(&events[0])["outcome"]), (&json!("starved"), &json!("ended")));
}

const STARVE_TOL_NS_TEST: i64 = super::tx::STARVE_TOL_NS;

#[test]
fn rp2b_m02_a_stop_writes_a_stop_row_and_no_underflow_event() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    stop_and_settle(&mut o, 0);
    let end = replay_rows(&o, "end");
    assert_eq!(end.len(), 1);
    assert_eq!(end[0]["cause"], "stop");
    assert_eq!(end[0]["radiated"], true);
    assert!(o.events(kinds::TX_UNDERFLOW).is_empty(), "a Stop's own UNDERFLOW tells nothing (RC1)");
    assert!(o.events(kinds::TIME_ERROR).is_empty());
}

#[test]
fn rp2b_m03_a_booking_stopped_before_its_issue_writes_a_cancelled_row() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let f = o.floor(0, LEN);
    o.book(1, 0, LEN, f.floor.k + 10_000_000, LatePolicy::DropAndFlag);
    o.pass_all();
    o.stop(2, 0);
    settle_all_owner(&mut o, 0);
    let end = replay_rows(&o, "end");
    assert_eq!(end.len(), 1, "{:?}", lock(&o.core.rec).replay.to_vec());
    assert_eq!((end[0]["cause"].as_str(), end[0]["radiated"].as_bool()), (Some("cancelled"), Some(false)));
    assert!(burst_rows(&o).is_empty(), "nothing radiated, no BurstRecord");
}

#[test]
fn rp2b_s10_a_late_head_after_the_issue_is_noticed_in_one_turn_and_stops_the_ports() {
    // UR-28c: a TimeError of the first command is read by the turn it is stashed in, not at the next refill. The repeat radiated from its own start: late_radiated.
    use crate::device::{TxCode, TxReport};
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    let first = accepted(&o, 0)[0];
    let at = o.clocks[0].try_instant(o.clocks[0].at_or_after(start)).unwrap();
    o.advance_ns(1_000_000);
    let e = at + o.core.ticks(100_000);
    let drain = lock(o.core.replay_block(0)).drains() + 1;
    lock(o.core.replay_block(0)).inject(0, TxReport { code: TxCode::TimeError, tick: Some(e.max(first.tick_after)), channel: 0 }, drain);
    assert!(accepted(&o, 0)[1].end > o.dev(), "no refill is due");
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling, "{:?}", o.names());
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    let events = o.events(kinds::TIME_ERROR);
    assert_eq!(events.len(), 1);
    let p = payload_of(&events[0]);
    assert_eq!((p["cause"].as_str(), p["outcome"].as_str()), (Some("late"), Some("late_radiated")), "{p}");
    let end = replay_rows(&o, "end");
    assert_eq!(end[0]["cause"], "late_radiated");
    assert_eq!(end[0]["error_tick"].as_i64(), Some(e.max(first.tick_after)));
    assert!(end[0].get("onset").is_none());
    assert_eq!(p["late_by_ns"].as_i64(), Some(o.core.ns(e.max(first.tick_after) - at)));
}

#[test]
fn rm_11_a_late_head_reported_without_a_tick_tells_no_lateness() {
    use crate::device::{TxCode, TxReport};
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.advance_ns(1_000_000);
    let drain = lock(o.core.replay_block(0)).drains() + 1;
    lock(o.core.replay_block(0)).inject(0, TxReport { code: TxCode::TimeError, tick: None, channel: 0 }, drain);
    o.pass_all();
    let events = o.events(kinds::TIME_ERROR);
    assert_eq!(events.len(), 1);
    assert_eq!((&events[0].payload["outcome"], events[0].payload.get("late_by_ns")), (&json!("late_radiated"), None), "nothing was measured: {events:?}");
    settle_all_owner(&mut o, 0);
}

/// A TIME_ERROR of `port` as the next drain would stash it.
fn inject_late(o: &Own, port: usize, tick: Option<i64>) {
    let mut block = lock(o.core.replay_block(0));
    let drain = block.drains() + 1;
    block.inject(port, crate::device::TxReport { code: crate::device::TxCode::TimeError, tick, channel: 0 }, drain);
}

#[test]
fn ur_28d_a_time_error_before_the_repeats_start_is_not_its_lateness() {
    // The first TIME_ERROR at or after the start is `late_radiated`; one ticked before it, though after the issue, is a raw report only and the repeat goes on.
    for (stopped, by, late) in [(false, -1_000, false), (false, -1, false), (false, 0, true), (false, 1_000, true), (true, -1, false), (true, 0, true)] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let start = issued_floor(&mut o, LEN);
        let (issue, end0) = (accepted(&o, 0)[0].tick_before, accepted(&o, 0)[0].end);
        assert!(issue < start - 1_000, "the tick is this repeat's by the issue alone");
        o.advance_to(start + MS);
        if stopped {
            o.stop(2, 0);
        }
        inject_late(&o, 0, Some(start + by));
        o.pass_all();
        assert_eq!(o.phase(0) == Phase::Settling, late || stopped, "{stopped} {by}");
        if !late && !stopped {
            o.advance_to(end0);
            o.pass_all();
            assert_eq!((o.phase(0), o.lease_plays().len()), (Phase::Live, 3), "{by}: the refill is made");
            o.stop(2, 0);
        }
        settle_all_owner(&mut o, 0);
        let errors = o.events(kinds::TIME_ERROR);
        assert_eq!(errors.iter().map(|event| event.payload["late_by_ns"].as_i64()).collect::<Vec<_>>(), if late { vec![Some(o.core.ns(by))] } else { vec![] }, "{stopped} {by}: {errors:?}");
        assert_eq!(end_row(&o, 0).get("error_tick").is_some(), late, "{stopped} {by}");
    }
}

#[test]
fn ur_28d_a_late_repeat_is_told_once_whatever_ticks_its_reports_have() {
    // Two ports of one late head: the reports come in either order, one without a tick; and a tickless one is first read after a Stop.
    for (what, running, settling, lateness) in
        [("tickless, then ticked", Some(None), Some(Some(2_000)), None), ("ticked, then tickless", Some(Some(1_000)), Some(None), Some(1_000)), ("tickless after a Stop", None, Some(None), None)]
    {
        let mut o = own(small(380_000_000), &[2], &[LEN]);
        let start = issued_floor(&mut o, LEN);
        o.spy.withhold_underflows();
        o.advance_to(start + MS);
        match running {
            Some(tick) => inject_late(&o, 0, tick.map(|by: i64| start + by)),
            None => o.stop(2, 0),
        }
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Settling, "{what}");
        if let Some(tick) = settling {
            inject_late(&o, 1, tick.map(|by: i64| start + by));
        }
        settle_all_owner(&mut o, 0);
        assert_eq!(o.phase(0), Phase::Idle, "{what}");
        let errors = o.events(kinds::TIME_ERROR);
        assert_eq!(errors.len(), 1, "{what}: {errors:?}");
        assert_eq!((&errors[0].payload["outcome"], errors[0].payload["late_by_ns"].as_i64()), (&json!("late_radiated"), lateness.map(|by| o.core.ns(by))), "{what}");
        let _ = o.fake.take_replay_unconfirmed();
    }
}

#[test]
fn rp2b_c02_drains_that_keep_failing_do_not_leave_a_repeat_issued_until_a_stop() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.spy.fail_always("replay_poll");
    // Before the bound: still running.
    o.pass_all();
    assert!(matches!(o.phase(0), Phase::Issued | Phase::Live));
    o.advance_ns(super::tx::DRAIN_FAIL_NS / 2);
    o.pass_all();
    assert!(matches!(o.phase(0), Phase::Issued | Phase::Live), "within the bound it waits");
    o.advance_ns(super::tx::DRAIN_FAIL_NS);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling, "the repeat that cannot be watched is stopped: {:?}", o.names());
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_f4_a_full_poll_freezes_the_confirmed_span() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.advance_ns(1_000_000);
    o.pass_all();
    let before = lock(o.core.replay_block(0)).valid_until().unwrap();
    o.spy.overflow_next_poll();
    o.advance_ns(1_000_000);
    o.pass_all();
    o.advance_ns(1_000_000);
    o.pass_all();
    let after = lock(o.core.replay_block(0)).valid_until();
    assert_eq!(after, Some(before), "a full poll moves the confirmed span no further");
    stop_and_settle(&mut o, 0);
    let end = replay_rows(&o, "end");
    assert!(end[0]["confirmed_until"].as_i64().unwrap() <= o.dev(), "{:?}", end[0]);
}

#[test]
fn rp2b_h01_headers_follow_the_clean_polls_and_end_at_the_observed_end() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    let end0 = accepted(&o, 0)[0].end;
    assert!(burst_rows(&o).is_empty());
    // Past the first command's end a clean poll vouches for it: the burst is open; nothing is complete before the end.
    o.advance_to(end0 + 10_000);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Live);
    assert!(burst_rows(&o).is_empty(), "the burst is open until its end");
    stop_and_settle(&mut o, 0);
    let bursts = burst_rows(&o);
    assert_eq!(bursts.len(), 1, "{bursts:?}");
    let s = serde_json::to_string(&bursts[0]).unwrap();
    assert!(s.contains(&format!("{}", o.clocks[0].at_or_after(start))), "starts at the repeat's first sample: {s}");
    let b = &bursts[0];
    assert_eq!(b["target"]["ticks"].as_i64(), Some(o.clocks[0].at_or_after(start)));
    assert_eq!(b["waveform_len"], LEN);
    assert_eq!(b["end"], "stop");
    assert!(b["late_by"].is_null(), "an on-time start");
    let samples = b["samples"].as_u64().unwrap();
    assert_eq!(b["wraps"].as_u64(), Some(samples / LEN as u64), "wraps = samples / L");
    assert!(b["blocks"].as_u64().unwrap() >= 2, "the first command was fed by a clean poll, the rest at the close: {b:?}");
    assert_eq!(stat_of(&o, "tx_samples"), samples as i64);
    assert_eq!(stat_of(&o, "tx_bursts"), 1);
}

#[test]
fn rp2b_s11_a_loss_during_play_closes_the_record_at_the_expected_end() {
    // Q10: the end row counts to the end of the last command handed over (expected); `confirmed_until` is apart from it.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let last_end = accepted(&o, 0)[1].end;
    o.advance_ns(1_000_000);
    o.pass_all();
    o.spy.lose_after("replay_poll", 0);
    o.advance_ns(1_000_000);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Lost);
    let end = replay_rows(&o, "end");
    assert_eq!(end.len(), 1, "{:?}", lock(&o.core.rec).replay.to_vec());
    assert_eq!((end[0]["cause"].as_str(), end[0]["end_kind"].as_str()), (Some("lost"), Some("expected")));
    assert_eq!(end[0]["end_tick"].as_i64(), Some(last_end));
    assert!(end[0].get("confirmed_until").is_some());
    assert_eq!(burst_rows(&o).len(), 1, "closed once");
    o.pass_all();
    assert_eq!(replay_rows(&o, "end").len(), 1, "written once");
}

#[test]
fn rp2b_s10c2_a_refill_that_returns_past_the_dry_edge_is_stopped_as_starved() {
    // The refill is handed over in time, but its call returns at or after the chain's dry edge (a gated device call): the command may have started untimed, so the port is stopped.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let end1 = accepted(&o, 0)[1].end;
    let tol = tol_of(&o);
    o.advance_to(end1 - 4 * tol);
    let fake = o.fake.clone();
    // The gated call: the device clock moves past the dry edge while the call is in flight.
    let by = o.core.ns(5 * tol).max(1) as u64;
    o.spy.on_call("replay_play", move || fake.host().advance_for_test(Wall::from_nanos(by)));
    o.pass_all();
    assert_eq!(o.lease_plays().len(), 3, "the refill was handed over: {:?}", o.names());
    assert_eq!(o.phase(0), Phase::Settling, "stopped: it may have started untimed");
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert!(!o.fake.replay_playing(0), "no restarted untimed play remains");
    assert_eq!(replay_rows(&o, "end")[0]["cause"], "starved");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s09f_clean_start_evidence() {
    // UR-28d: `now >= at` is no evidence; a clean poll at or after `at + issue_lead` is.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    let settle = o.core.ticks(o.owners[0].terms().tx_issue_lead_ns);
    assert!(start + settle > o.dev(), "still before the evidence");
    o.advance_to(start + settle - 1);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Issued, "a poll before at + lead is not evidence");
    o.advance_to(start + settle);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Live);
    stop_and_settle(&mut o, 0);
}

// ------------------------------------------------------------------ 2b-4: endings by fault

fn fault_config(faults: Vec<FakeFault>) -> FakeConfig {
    fake_config(Some(FakeReplayConfig { link_bytes_per_s: 380_000_000, ..replay_config() }), faults)
}

fn late_config(delay: i64) -> FakeConfig {
    fake_config(Some(FakeReplayConfig { link_bytes_per_s: 380_000_000, issue_delay_ticks: delay, ..replay_config() }), vec![])
}

/// The tick of the report of `code` the Fake queued first, at or after `from`.
fn report_tick(o: &Own, code: crate::device::TxCode, from: i64) -> i64 {
    o.fake.replay_log().into_iter().find_map(|e| if let ReplayEvent::Report { code: c, tick, .. } = e { (c == code && tick >= from).then_some(tick) } else { None }).expect("the report")
}

fn stops_of(o: &Own, port: usize) -> usize {
    o.lines("replay_stop").iter().filter(|line| line.starts_with(&format!("replay_stop port={port}"))).count()
}

fn end_row(o: &Own, port: usize) -> serde_json::Value {
    replay_rows(o, "end").into_iter().find(|row| row["port"] == port).expect("an end row")
}

fn ns_of(o: &Own, ticks: i64) -> i64 {
    o.core.ns(ticks)
}

#[test]
fn rp2b_s10_dram_underflow_with_a_successor() {
    // UR-28d: the DRAM goes dry 50 ms into the first command while the second is queued: `device`, the port is STOPped at once, the STOP's own UNDERFLOW confirms it, the zero play follows that report
    // (it is not chained behind the successor), the successor's samples are in the span, and nothing more is handed over.
    let mut o = own(fault_config(vec![FakeFault::ReplayDramUnderflow(0, std::time::Duration::from_millis(50))]), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    let fault_tick = start + o.core.ticks(50_000_000);
    o.advance_to(start + o.core.ticks(60_000_000));
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling, "{:?}", o.names());
    assert_eq!(stops_of(&o, 0), 1, "a successor was queued: the port is STOPped at once");
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_ne!(o.owners[0].ports()[0].state, PortState::Unusable);
    let (_, under, _) = stop_order(&o);
    let end = end_row(&o, 0);
    assert_eq!(end["cause"], "device");
    assert_eq!(end["end_kind"], "observed");
    assert_eq!(end["end_tick"].as_i64(), Some(under), "the span ends at the STOP's own UNDERFLOW");
    assert!(under > fault_tick + o.core.ticks(1_000_000), "the successor's samples are in the span: {under} {fault_tick}");
    assert_eq!(end["error_tick"].as_i64(), Some(report_tick(&o, crate::device::TxCode::Underflow, 0)), "the DRAM fault's tick");
    assert_eq!(o.lease_plays().len(), 2, "nothing was handed over after the fault");
    let bursts = burst_rows(&o);
    assert_eq!(bursts.len(), 1);
    assert_eq!(bursts[0]["target"]["ticks"].as_i64(), Some(o.clocks[0].at_or_after(start)), "a device ending does not move the span's start (only a late repeat's is its error)");
    let events = o.events(kinds::TX_UNDERFLOW);
    assert_eq!(events.len(), 1);
    assert_eq!(payload_of(&events[0])["cause"], "device");
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_s10a_without_a_successor() {
    // The DRAM goes dry in the last command: nothing is queued behind it, so the report itself settles the port: no STOP, no second UNDERFLOW awaited, the zero play at once; `device` because the
    // report is well before the command's end.
    let mut o = own(fault_config(vec![FakeFault::ReplayDramUnderflowNth(0, 1, std::time::Duration::from_millis(50))]), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let c2 = accepted(&o, 0)[1];
    let zeros = zero_plays(&o);
    o.advance_to(c2.start + o.core.ticks(100_000_000));
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling, "{:?}", o.names());
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!(stops_of(&o, 0), 0, "nothing to stop: {:?}", o.names());
    assert_eq!(zero_plays(&o), zeros + 1, "the zero play follows the report");
    assert_ne!(o.owners[0].ports()[0].state, PortState::Unusable);
    let u = report_tick(&o, crate::device::TxCode::Underflow, c2.start);
    assert!(u + tol_of(&o) < c2.end, "well before the command's end");
    let end = end_row(&o, 0);
    assert_eq!((end["cause"].as_str(), end["end_tick"].as_i64()), (Some("device"), Some(u)));
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_s10b_starved() {
    // The host is away 3 s past the dry edge, then one turn: the pending UNDERFLOW is read before anything is handed over, the cause is `starved`, `since_last_refill_ns` is the time from the last refill's
    // return to the UNDERFLOW, the port is zero-closed and the next repeat starts on time.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let end0 = accepted(&o, 0)[0].end;
    o.advance_to(end0);
    o.pass_all();
    let c3 = *accepted(&o, 0).last().unwrap();
    assert_eq!(o.lease_plays().len(), 3, "one refill was made");
    let plays = o.lease_plays().len();
    o.advance_to(c3.end + o.core.ticks(3_000_000_000));
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling, "{:?}", o.names());
    assert_eq!(o.lease_plays().len(), plays, "no play after the UNDERFLOW");
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    let end = end_row(&o, 0);
    assert_eq!(end["cause"], "starved");
    let u = end["end_tick"].as_i64().unwrap();
    assert_eq!(end["since_last_refill_ns"].as_i64(), Some(ns_of(&o, u - c3.tick_after)), "from the last refill's return: {end}");
    assert!(end["since_last_refill_ns"].as_i64().unwrap() > 0);
    // Repeat 2 is on time (the zero play closed the port).
    let f = o.floor(0, LEN);
    o.book(5, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
    let (at, due) = edge(&o, 0, f.floor.k);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    o.advance_to(at + o.core.ticks(10_000_000));
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Live);
    assert!(o.events(kinds::TIME_ERROR).is_empty());
    assert!(o.lines("replay_play").last().unwrap().contains("eob=false"));
    stop_and_settle(&mut o, 0);
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s10d_a_wake_before_the_nominal_end_of_a_dry_chain() {
    // The host wakes after the chain starved but before the tail's nominal end: the UNDERFLOW (a few microseconds early) and the owner's own time both show it dry. Wrong: a refill that starts a new
    // untimed transmission.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let end1 = accepted(&o, 0)[1].end;
    o.advance_to(end1 - o.core.ticks(2_000));
    o.pass_all();
    assert_eq!(o.lease_plays().len(), 2, "nothing handed to a dry chain");
    assert_eq!(o.phase(0), Phase::Settling);
    settle_all_owner(&mut o, 0);
    assert!(!o.fake.replay_playing(0), "no untimed transmission is left");
    assert_eq!(end_row(&o, 0)["cause"], "starved");
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_s10e_a_stop_after_the_chain_starved() {
    // The chain starved before the Stop was read: the stashed UNDERFLOW settles the Stop, no hang, no unusable port.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.advance_ns(3_000_000_000);
    o.stop(2, 0);
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_ne!(o.owners[0].ports()[0].state, PortState::Unusable);
    let end = end_row(&o, 0);
    assert_eq!((end["cause"].as_str(), end["end_kind"].as_str()), (Some("stop"), Some("observed")));
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_s14c_a_port_fault_stops_every_port() {
    // An UNDERFLOW on port 0 with a successor stops both ports; both are zero-closed and neither is unusable.
    let mut o = own(fault_config(vec![FakeFault::ReplayDramUnderflow(0, std::time::Duration::from_millis(50))]), &[2], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    let zeros = zero_plays(&o);
    o.advance_to(start + o.core.ticks(60_000_000));
    o.pass_all();
    settle_all_owner(&mut o, 0);
    assert_eq!((stops_of(&o, 0), stops_of(&o, 1)), (1, 1), "{:?}", o.names());
    assert_eq!(zero_plays(&o), zeros + 2, "both ports are zero-closed");
    assert!(o.owners[0].ports().iter().all(|rec| rec.state != PortState::Unusable));
    assert_eq!(replay_rows(&o, "end").len(), 2);
    assert_eq!(end_row(&o, 1)["cause"], "device", "the cause is the stream's");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_s14c_b_an_idle_port_is_not_stopped_but_the_others_are() {
    // Port 0's last command ran out of DRAM with nothing behind it: it needs no STOP; port 1 is still playing and is STOPped.
    let mut o = own(fault_config(vec![FakeFault::ReplayDramUnderflowNth(0, 1, std::time::Duration::from_millis(50))]), &[2], &[LEN]);
    issued_floor(&mut o, LEN);
    let c2 = accepted(&o, 0)[1];
    o.advance_to(c2.start + o.core.ticks(100_000_000));
    o.pass_all();
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!((stops_of(&o, 0), stops_of(&o, 1)), (0, 1), "{:?}", o.names());
    assert!(o.owners[0].ports().iter().all(|rec| rec.state != PortState::Unusable));
    let _ = o.fake.take_replay_unconfirmed();
}

// ------------------------------------------------------------------ 2b-4: a late repeat (S9)

#[test]
fn rp2b_s09_late_after_issue() {
    // The device receives the head one lead late: the first packet is dropped and a TIME_ERROR follows. The owner sees it through a poll: until then the repeat is Issued, then one pass stops the ports, one
    // TIME_ERROR { late_radiated, late_by = e - at } is told, the `end` row has `error_tick = e` and no `onset`, and the record counts [e, u).
    let probe = own(small(380_000_000), &[1], &[LEN]);
    // The device's issue delay is more than the lead and the first poll's 500 us: the TIME_ERROR is not in that poll.
    let lead = probe.lead() + probe.core.ticks(600_000);
    let mut o = own(late_config(lead), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    // The first TIME_ERROR is ticked where the late head reaches the radio.
    let e = o.fake.replay_log().into_iter().find_map(|ev| if let ReplayEvent::Play { no_eob: true, dequeue, .. } = ev { Some(dequeue) } else { None }).expect("the head");
    assert!(e > start && o.dev() < e, "the error is in the future of the owner's last poll");
    o.advance_to(e - 1);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Issued, "not live, no evidence yet");
    assert!(o.events(kinds::TIME_ERROR).is_empty());
    o.advance_to(e);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling, "one pass after the TIME_ERROR is readable");
    assert_eq!(stops_of(&o, 0), 1);
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    let events = o.events(kinds::TIME_ERROR);
    assert_eq!(events.len(), 1);
    let p = payload_of(&events[0]);
    assert_eq!((p["cause"].as_str(), p["outcome"].as_str()), (Some("late"), Some("late_radiated")));
    assert_eq!(p["late_by_ns"].as_i64(), Some(ns_of(&o, e - start)));
    let end = end_row(&o, 0);
    assert_eq!((end["cause"].as_str(), end["error_tick"].as_i64()), (Some("late_radiated"), Some(e)));
    assert!(end.get("onset").is_none(), "onset only when observed");
    // The record counts [e, u) as samples: from the first sample at or after the error to the one at the end.
    let u = end["end_tick"].as_i64().unwrap();
    let bursts = burst_rows(&o);
    assert_eq!(bursts.len(), 1);
    assert_eq!(bursts[0]["samples"].as_i64(), Some(o.clocks[0].at_or_after(u) - o.clocks[0].at_or_after(e)), "{:?}", bursts[0]);
    assert_eq!(bursts[0]["target"]["ticks"].as_i64(), Some(o.clocks[0].at_or_after(e)), "the span starts at the error tick's sample");
    assert_eq!(bursts[0]["requested_target"]["ticks"].as_i64(), Some(o.clocks[0].at_or_after(start)), "the booking's own start is named");
    assert_eq!(bursts[0]["end"], "stop");
}

#[test]
fn rp2b_s09_boundary_one_tick_short_of_late_is_on_time() {
    let lead = own(small(380_000_000), &[1], &[LEN]).lead();
    let mut o = own(late_config(lead - 1), &[1], &[LEN]);
    // The issue is made at its due tick exactly: one tick of device delay fewer than the lead is on time, the lead itself is late.
    let f = o.floor(0, LEN);
    o.book(1, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
    let (start, due) = edge(&o, 0, f.floor.k);
    o.drive(due - 1);
    o.advance_to(due);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Issued, "{:?}", o.names());
    o.advance_to(start + o.core.ticks(10_000_000));
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Live);
    assert!(o.events(kinds::TIME_ERROR).is_empty());
    assert!(!o.fake.replay_log().iter().any(|e| matches!(e, ReplayEvent::Report { code: crate::device::TxCode::TimeError, .. })));
    stop_and_settle(&mut o, 0);
}

#[test]
fn rp2b_s09c_the_minimum_command_exceeds_the_fakes_packet() {
    // INFERRED model (the Fake's own rule): every command the Provider issues is at least a zero region (8 192 samples), longer than one packet, and a STOP leaves at least a packet: so a STOP of a
    // dropping or playing port is followed by an UNDERFLOW and there is no wholly dropped command.
    let config = FakeReplayConfig::default();
    assert!(config.packet_samples < 8_192 && config.stop_samples >= config.packet_samples as i64);
}

#[test]
fn rp2b_s09c_b_a_stop_during_a_late_drop_is_confirmed_by_an_underflow() {
    let lead = own(small(380_000_000), &[1], &[LEN]).lead();
    let mut o = own(late_config(lead), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    // The head has reached the radio (at `start` plus a few microseconds) and is dropping its first packet; the owner has not polled since.
    o.advance_to(start + o.core.ticks(100_000));
    o.stop(2, 0);
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_ne!(o.owners[0].ports()[0].state, PortState::Unusable, "the STOP's UNDERFLOW confirmed it: {:?}", o.names());
    let (_, under, _) = stop_order(&o);
    assert_eq!(end_row(&o, 0)["end_tick"].as_i64(), Some(under));
    assert_eq!(end_row(&o, 0)["cause"], "stop");
    assert_eq!(o.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_s09d_a_late_play_with_a_surviving_tail_counts_from_the_error() {
    // The owner reads the TIME_ERROR 10 ms late: the span is still [e, u) with u the UNDERFLOW that followed the STOP.
    let lead = own(small(380_000_000), &[1], &[LEN]).lead();
    let mut late = own(late_config(lead), &[1], &[LEN]);
    let start = issued_floor(&mut late, LEN);
    late.advance_to(start + late.core.ticks(10_000_000));
    late.pass_all();
    settle_all_owner(&mut late, 0);
    // The Fake ticks the first TIME_ERROR when its timeline processes the late head, so the tick is read from the raw rows.
    let e = lock(&late.core.rec).device_async.iter().find(|r| r["code"] == "TimeError").and_then(|r| r["tick"].as_i64()).expect("a TIME_ERROR");
    let l = burst_rows(&late);
    assert_eq!(l.len(), 1);
    let u = end_row(&late, 0)["end_tick"].as_i64().unwrap();
    assert_eq!(l[0]["target"]["ticks"].as_i64(), Some(late.clocks[0].at_or_after(e)), "from the error, not from `at`");
    assert_eq!(l[0]["samples"].as_i64(), Some(late.clocks[0].at_or_after(u) - late.clocks[0].at_or_after(e)), "to the UNDERFLOW that followed: {l:?}");
}

#[test]
fn rp2b_s09e_a_short_repeat_stopped_inside_its_first_command_is_one_header() {
    // One header [at, u), SOB and EOB together, never a command-long first header.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    let first = accepted(&o, 0)[0];
    o.advance_to(start + o.core.ticks(10_000_000));
    o.pass_all();
    stop_and_settle(&mut o, 0);
    let bursts = burst_rows(&o);
    assert_eq!(bursts.len(), 1, "{bursts:?}");
    let u = end_row(&o, 0)["end_tick"].as_i64().unwrap();
    assert_eq!(bursts[0]["blocks"], 1);
    assert_eq!(bursts[0]["target"]["ticks"].as_i64(), Some(o.clocks[0].at_or_after(start)));
    assert_eq!(bursts[0]["samples"].as_i64(), Some(o.clocks[0].at_or_after(u) - o.clocks[0].at_or_after(start)), "[at, u)");
    assert!((bursts[0]["samples"].as_i64().unwrap()) < (first.end - first.start) / o.clocks[0].n, "shorter than the first command");
}

#[test]
fn rp2b_r02_a_running_owners_drain_writes_its_raw_rows_for_every_port() {
    // Raw rows are written at the drain, not at consumption: owner 0's drain writes stream 1's report, owner 1 takes it later and adds none.
    let mut o = own(fault_config(vec![FakeFault::ReplayDramUnderflow(1, std::time::Duration::from_millis(50))]), &[1, 1], &[LEN]);
    issued(&mut o, 0, 1);
    issued(&mut o, 1, 2);
    let start = o.clocks[1].instant(accepted_start(&o, 1));
    o.advance_to(start + o.core.ticks(60_000_000));
    o.owners[0].pass();
    let rows = |o: &Own| lock(&o.core.rec).device_async.to_vec();
    let underflows = |o: &Own| rows(o).into_iter().filter(|r| r["code"] == "Underflow" && r["channel"] == 1).count();
    assert_eq!(underflows(&o), 1, "owner 0's drain wrote port 1's report before owner 1 read it");
    let before = rows(&o);
    o.owners[1].pass();
    assert_eq!(o.phase(1), Phase::Settling, "owner 1 took the stashed report");
    assert_eq!(underflows(&o), 1, "taking it adds no row");
    assert_eq!(rows(&o)[..before.len()], before[..], "the rows already written are unchanged");
    settle_all(&mut o);
    let _ = o.fake.take_replay_unconfirmed();
}

fn accepted_start(o: &Own, k: usize) -> i64 {
    o.clocks[k].at_or_after(o.owners[k].ports()[0].accepted[0].start)
}

// ------------------------------------------------------------------ 2b-4 fix round

fn stat_of(o: &Own, name: &str) -> i64 {
    lock(&o.core.rec).written().into_iter().find(|(n, _)| *n == "stats").and_then(|(_, rows)| rows.get(name).and_then(|v| v.as_i64())).unwrap_or(0)
}

#[test]
fn rp2b_k01_a_drain_failure_before_a_stop_does_not_count_against_the_next_repeat() {
    // Disposition 1: the first failed poll of a repeat starts its failure window; a Stop ends the repeat, and the window ends with it. A single failed poll of the next repeat, long after, ends nothing.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.spy.fail_after("replay_poll", 0);
    o.pass_all();
    assert!(matches!(o.phase(0), Phase::Issued | Phase::Live));
    stop_and_settle(&mut o, 0);
    let f = o.floor(0, LEN);
    o.book(2, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, f.floor.k);
    o.drive(due - 1);
    o.advance_to(due);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Issued);
    // Well past the window since the first repeat's failure, the second repeat's first turn reads a failed poll.
    o.advance_ns(4 * super::tx::DRAIN_FAIL_NS);
    o.spy.fail_after("replay_poll", 0);
    o.pass_all();
    assert!(matches!(o.phase(0), Phase::Issued | Phase::Live), "one failed poll is not {}: {:?}", super::tx::DRAIN_FAIL_NS, o.phase(0));
    assert!(o.events(kinds::TX_UNDERFLOW).is_empty());
    stop_and_settle(&mut o, 0);
}

#[test]
fn rp2b_k02_drains_that_keep_failing_tell_a_device_underflow() {
    // Disposition 1: the ending is told (UR-28d `device`) and recorded.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.spy.fail_always("replay_poll");
    o.pass_all();
    o.advance_ns(2 * super::tx::DRAIN_FAIL_NS);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling);
    let events = o.events(kinds::TX_UNDERFLOW);
    assert_eq!(events.len(), 1, "{:?}", o.names());
    assert_eq!(payload_of(&events[0])["cause"], "device");
    // RM-11 (#156): timed at the Authority's now on the transmit clock, floored.
    let (clock, now) = (o.clocks[0], o.core.now());
    assert_eq!(events[0].time, TimePoint::new(clock.domain, (now - clock.origin).div_euclid(clock.n)), "{events:?}");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_k03_a_loss_in_the_head_play_is_recorded_and_closes_the_record() {
    // Disposition 2: the device may hold the command a lost call was made with: the repeat counts to the end of it (`expected`), the `issue` and `end` rows are written, the booking leaves the ledger.
    for (skip, what) in [(0usize, "head"), (1, "continuation")] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let at = ahead(&o, 0, 10_000);
        o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
        let (_, due) = edge(&o, 0, at);
        o.drive(due - 1);
        o.spy.lose_after("replay_play", skip);
        o.advance_to(due);
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Lost, "{what}");
        let end = replay_rows(&o, "end");
        assert_eq!(end.len(), 1, "{what}: {:?}", lock(&o.core.rec).replay.to_vec());
        assert_eq!((end[0]["cause"].as_str(), end[0]["end_kind"].as_str(), end[0]["radiated"].as_bool()), (Some("lost"), Some("expected"), Some(true)), "{what}");
        assert_eq!(replay_rows(&o, "issue").len(), 1, "{what}");
        assert_eq!(burst_rows(&o).len(), 1, "{what}: counted to the end of what was handed over");
        let last = accepted(&o, 0).last().unwrap().end;
        assert_eq!(end[0]["end_tick"].as_i64(), Some(last), "{what}");
        assert_eq!(burst_rows(&o)[0]["samples"].as_i64(), Some(o.clocks[0].at_or_after(last) - accepted_start(&o, 0)), "{what}");
        o.pass_all();
        assert_eq!(replay_rows(&o, "end").len(), 1, "{what}: once");
    }
}

#[test]
fn rp2b_k04_a_loss_between_the_upload_and_the_issue_radiated_nothing() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let until = o.dev() + 300 * MS;
    while o.dev() < until && o.phase(0) != Phase::Held {
        o.pass_all();
        o.advance_ns(100_000);
    }
    assert_eq!(o.phase(0), Phase::Held);
    o.spy.lose_after("time_now", 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Lost);
    let end = replay_rows(&o, "end");
    assert_eq!(end.len(), 1, "{:?}", lock(&o.core.rec).replay.to_vec());
    assert_eq!((end[0]["cause"].as_str(), end[0]["radiated"].as_bool()), (Some("lost"), Some(false)));
    assert!(burst_rows(&o).is_empty());
    assert!(end[0].get("end_tick").is_none());
}

#[test]
fn rp2b_k05_a_stopped_repeat_ends_as_stopped_not_as_eob() {
    // Disposition 5: SC-25. A Stop, a starvation and a device ending all close the burst as the Run's stop does.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    o.advance_to(start + o.core.ticks(10_000_000));
    o.pass_all();
    stop_and_settle(&mut o, 0);
    assert_eq!(burst_rows(&o)[0]["end"], "stop");
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let end1 = accepted(&o, 0)[1].end;
    o.advance_to(end1 + 1_000_000);
    o.pass_all();
    settle_all_owner(&mut o, 0);
    let bursts = burst_rows(&o);
    assert_eq!((bursts.len(), bursts[0]["end"].as_str()), (1, Some("stop")), "a starved repeat: {bursts:?}");
}

#[test]
fn rp2b_k06_a_late_radiated_record_names_the_requested_start_and_the_lateness() {
    // Disposition 4: the record starts at the radiated sample (the applied target), names the booking's start as `requested_target` and the lateness; the receipt-time fields are not overwritten.
    let lead = own(small(380_000_000), &[1], &[LEN]).lead();
    let mut o = own(late_config(lead), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    let e = o.fake.replay_log().into_iter().find_map(|ev| if let ReplayEvent::Play { no_eob: true, dequeue, .. } = ev { Some(dequeue) } else { None }).expect("the head");
    o.advance_to(e);
    o.pass_all();
    settle_all_owner(&mut o, 0);
    let b = &burst_rows(&o)[0];
    assert_eq!(b["requested_target"]["ticks"].as_i64(), Some(o.clocks[0].at_or_after(start)), "{b:?}");
    let late_by = o.core.late_by_in(o.core.root, e - start).unwrap().ticks_in(ClockDomainId::HOST_MONOTONIC).unwrap();
    assert_eq!(b["late_by"]["ticks"].as_i64(), Some(late_by), "{b:?}");
    assert_eq!(b["end"], "stop");
}

#[test]
fn rp2b_k07_a_repeat_over_u32_samples_is_all_counted() {
    // Disposition 3 (the owner): a watch frozen by a full poll feeds nothing until the close, and the close counts every sample, in headers none longer than u32.
    let mut o = own_n(small(380_000_000), &[1], &[LEN], 1);
    let start = issued_floor(&mut o, LEN);
    o.spy.overflow_next_poll();
    o.pass_all();
    let span = 5_000_000_000i64;
    let until = o.clocks[0].instant(o.clocks[0].at_or_after(start) + span);
    while o.dev() < until {
        o.advance_ns(250_000_000);
        o.pass_all();
        assert!(matches!(o.phase(0), Phase::Issued | Phase::Live), "{:?} at {}", o.phase(0), o.dev() - o.core.now());
    }
    stop_and_settle(&mut o, 0);
    let bursts = burst_rows(&o);
    assert_eq!(bursts.len(), 1, "{:?}", lock(&o.core.rec).rejected.to_vec());
    assert!(bursts[0]["samples"].as_u64().unwrap() > u64::from(u32::MAX), "{:?}", bursts[0]);
    assert_eq!(bursts[0]["end"], "stop");
}

#[test]
fn rp2b_k08_a_partial_issue_leaves_no_burst_record() {
    // Disposition 6: plan s14b(e): a partial issue is COMMAND_REJECTED; nothing was transmitted that a record would count.
    let mut o = own(small(380_000_000), &[2], &[LEN]);
    o.spy.fail_nth("replay_play", 3);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    run_while(&mut o, 0, Phase::Settling, 1_000_000, 300);
    assert_eq!(o.phase(0), Phase::Idle);
    assert!(burst_rows(&o).is_empty(), "{:?}", burst_rows(&o));
    assert_eq!((stat_of(&o, "tx_bursts"), stat_of(&o, "tx_samples")), (0, 0));
    let end = replay_rows(&o, "end");
    assert!(end.iter().all(|row| row["cause"] == "cancelled"), "{end:?}");
    assert!(!replay_rows(&o, "issue").is_empty() || end.iter().any(|row| row["radiated"] == true), "the accepted port's span is recorded as rows");
}

#[test]
fn rp2b_k09_a_failed_time_read_after_a_play_leaves_its_return_unknown() {
    // Disposition 7: the read after a refill's play fails (not a loss): the command may have been accepted after the chain's dry edge, so the port is stopped as starved, whatever the clock says.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let end0 = accepted(&o, 0)[0].end;
    o.advance_to(end0 + 1);
    let spy = o.spy.clone();
    o.spy.on_call("replay_play", move || spy.fail_after("time_now", 0));
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling, "{:?}", o.names());
    assert_eq!(o.owners[0].ports()[0].accepted.last().map(|a| a.tick_after), Some(i64::MAX));
    settle_all_owner(&mut o, 0);
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_k10_a_sequence_error_is_told_as_lost_not_as_a_device_underflow() {
    // Disposition 8: the Vocabulary's `lost` cause (UR-28 has a sequence error as `lost`); the event is stamped with the report's tick.
    use crate::device::{TxCode, TxReport};
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.advance_ns(1_000_000);
    let (tick, drain) = (o.dev(), lock(o.core.replay_block(0)).drains() + 1);
    lock(o.core.replay_block(0)).inject(0, TxReport { code: TxCode::SeqError, tick: Some(tick), channel: 0 }, drain);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling);
    let events = o.events(kinds::TX_UNDERFLOW);
    assert_eq!(events.len(), 1);
    assert_eq!(payload_of(&events[0])["cause"], "lost");
    let clock = o.clocks[0];
    assert_eq!(events[0].time, TimePoint::new(clock.domain, (tick - clock.origin).div_euclid(clock.n)), "stamped at the report's tick, in the stream's sample clock as the host transmit does");
    settle_all_owner(&mut o, 0);
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_k11_a_claim_time_send_asap_start_names_the_asked_for_start_and_the_lateness() {
    // Disposition 4: the claim moved the start (send-asap): the record names the booking's asked-for start, and the lateness.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let f = o.floor(0, LEN);
    o.book(1, 0, LEN, f.floor.k, LatePolicy::SendAsapAndFlag);
    let (target, due) = edge(&o, 0, f.floor.k);
    o.drive(due - 1);
    o.advance_to(target - o.core.device_lead() + 1);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Issued);
    o.advance_ns(5_000_000);
    o.pass_all();
    stop_and_settle(&mut o, 0);
    let b = &burst_rows(&o)[0];
    assert_eq!(b["requested_target"]["ticks"].as_i64(), Some(f.floor.k), "{b:?}");
    assert!(b["late_by"]["ticks"].as_i64().unwrap() > 0, "{b:?}");
    assert!(b["target"]["ticks"].as_i64().unwrap() > f.floor.k, "{b:?}");
}

#[test]
fn rp2b_f4b_a_frozen_watch_confirms_less_than_the_end_it_reports() {
    // F4 (a): after a full poll the confirmed span stays; the chain then starves and the UNDERFLOW is read: the `end` row's end is the observed one and `confirmed_until` is the frozen span before it.
    // (b): the frozen watch fed no header; the close counts the repeat to the observed end, once.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    o.advance_ns(1_000_000);
    o.pass_all();
    let frozen = lock(o.core.replay_block(0)).valid_until().unwrap();
    o.spy.overflow_next_poll();
    o.advance_ns(1_000_000);
    o.pass_all();
    let end1 = accepted(&o, 0)[1].end;
    o.advance_to(end1 + 1_000_000);
    o.pass_all();
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    let end = end_row(&o, 0);
    assert_eq!(end["end_kind"], "observed");
    assert_eq!(end["confirmed_until"].as_i64(), Some(frozen), "(a) {end:?}");
    assert!(end["end_tick"].as_i64().unwrap() > frozen, "(a) the observed end is past the confirmed span: {end:?}");
    assert_eq!(burst_rows(&o).len(), 1, "(b)");
}

#[test]
fn rp2b_m02b_the_replay_section_is_bounded_per_kind() {
    // Three repeats with two rows allowed per kind: the first two repeats' rows are kept, the third's are counted as omitted per kind; a Run with no Replay repeat has no `replay` section.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    assert!(!lock(&o.core.rec).written().iter().any(|(name, _)| *name == "replay"), "nothing booked, nothing written");
    *lock(&o.core.rec) = super::super::core::Records::with_limit(2);
    for id in 1..=3u64 {
        let f = o.floor(0, LEN);
        o.book(id, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
        let (_, due) = edge(&o, 0, f.floor.k);
        o.drive(due + o.core.ticks(2 * IDLE_NS));
        assert_eq!(o.phase(0), Phase::Issued);
        stop_and_settle(&mut o, 0);
    }
    for kind in ["upload", "issue", "end"] {
        assert_eq!(replay_rows(&o, kind).len(), 2, "{kind} kept");
    }
    let written = lock(&o.core.rec).written();
    let bound = written.iter().find(|(name, _)| *name == "record_bound").map(|(_, rows)| rows.clone()).expect("record_bound");
    assert_eq!(bound["omitted"]["replay"], json!({ "upload": 1, "issue": 1, "end": 1 }), "{bound:?}");
    assert_eq!(burst_rows(&o).len(), 2, "a stream's `bursts` rows are bounded like any other (RM-42)");
    assert_eq!(lock(&o.core.rec).stats.get("tx_bursts"), Some(&3), "`tx_bursts` counts all three repeats, as the bound cuts rows only");
    assert_eq!(bound["omitted"]["bursts"], json!({ "s0": 1 }), "{bound:?}");
}

#[test]
fn rp2b_s14d_a_one_port_time_error_stops_every_port() {
    // A TIME_ERROR on port 0 of a two-port stream (the Fake's late head): both ports STOPped and zero-closed, one `late_radiated` event, the cause on every port's row.
    let probe = own(small(380_000_000), &[2], &[LEN]);
    let lead = probe.lead() + probe.core.ticks(600_000);
    let mut o = own(late_config(lead), &[2], &[LEN]);
    issued_floor(&mut o, LEN);
    let e = o.fake.replay_log().into_iter().find_map(|ev| if let ReplayEvent::Play { no_eob: true, dequeue, .. } = ev { Some(dequeue) } else { None }).expect("the head");
    o.advance_to(e);
    o.pass_all();
    settle_all_owner(&mut o, 0);
    assert_eq!((stops_of(&o, 0), stops_of(&o, 1)), (1, 1), "{:?}", o.names());
    assert_eq!(o.events(kinds::TIME_ERROR).len(), 1);
    assert!(replay_rows(&o, "end").iter().all(|row| row["cause"] == "late_radiated"));
    assert!(o.owners[0].ports().iter().all(|rec| rec.state != PortState::Unusable));
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_k12_a_receipt_time_send_asap_move_survives_an_on_time_claim_in_the_record() {
    // Fix 2 / disposition 4: booked before its floor with send-asap, the booking is moved at receipt (`held.open.late`, `requested_target`); the claim is on time, so the claim sets nothing. The record keeps
    // what the receipt set. A feed that rebuilds the open block from the claim alone loses both.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let f = o.floor(0, LEN);
    let asked = f.floor.k - 50;
    o.book(1, 0, LEN, asked, LatePolicy::SendAsapAndFlag);
    let (_, due) = edge(&o, 0, f.floor.k);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert_eq!(o.phase(0), Phase::Issued, "{:?}", o.rejected_rows());
    o.advance_ns(5_000_000);
    o.pass_all();
    stop_and_settle(&mut o, 0);
    let b = &burst_rows(&o)[0];
    assert_eq!(b["requested_target"]["ticks"].as_i64(), Some(asked), "{b:?}");
    assert!(b["late_by"]["ticks"].as_i64().unwrap() > 0, "{b:?}");
}

#[test]
fn rp2b_k13_a_loss_while_a_late_repeat_settles_counts_it_from_the_error_sample() {
    let probe = own(small(380_000_000), &[1], &[LEN]);
    let lead = probe.lead() + probe.core.ticks(600_000);
    let mut o = own(late_config(lead), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    let e = o.fake.replay_log().into_iter().find_map(|ev| if let ReplayEvent::Play { no_eob: true, dequeue, .. } = ev { Some(dequeue) } else { None }).expect("the head");
    o.advance_to(e);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling);
    o.spy.lose_after("time_now", 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Lost);
    let b = &burst_rows(&o)[0];
    assert_eq!(b["target"]["ticks"].as_i64(), Some(o.clocks[0].at_or_after(e)), "from the error sample, as without the loss: {b:?}");
    assert_eq!(b["requested_target"]["ticks"].as_i64(), Some(o.clocks[0].at_or_after(start)));
    assert_eq!(end_row(&o, 0)["error_tick"].as_i64(), Some(e));
}

#[test]
fn rp2b_k14_a_loss_in_the_settlement_ends_the_record_by_what_every_port_confirmed() {
    // Q10 (provisional): after every radiating port confirmed its stop, the row and the record end at the observed end; before that, both at the end of the last command handed over.
    let (mut o, _, _) = closing_with_ack_withheld();
    let t0 = o.fake.replay_log().into_iter().rev().find_map(|e| if let ReplayEvent::Stop { tick, .. } = e { Some(tick) } else { None }).expect("a STOP");
    let u = report_tick(&o, crate::device::TxCode::Underflow, t0);
    o.spy.lose_after("time_now", 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Lost);
    let end = end_row(&o, 0);
    assert_eq!((end["end_kind"].as_str(), end["end_tick"].as_i64()), (Some("observed"), Some(u)), "{end:?}");
    let b = &burst_rows(&o)[0];
    let n = o.clocks[0].n;
    let start = accepted_start(&o, 0);
    assert_eq!(b["samples"].as_i64(), Some(o.clocks[0].at_or_after(u) - start), "the record agrees with the row: {b:?}");
    let _ = n;
    // Before the UNDERFLOW was read: both expected.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = issued_floor(&mut o, LEN);
    o.advance_to(at + 3 * o.core.ticks(1_000_000));
    o.spy.withhold_underflows();
    o.stop(2, 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling);
    o.spy.lose_after("time_now", 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Lost);
    let end = end_row(&o, 0);
    assert_eq!(end["end_kind"], "expected", "{end:?}");
    let last = accepted(&o, 0).last().unwrap().end;
    assert_eq!(end["end_tick"].as_i64(), Some(last));
    let b = &burst_rows(&o)[0];
    assert_eq!(b["samples"].as_i64(), Some(o.clocks[0].at_or_after(last) - accepted_start(&o, 0)), "{b:?}");
}

#[test]
fn rp2b_k15_a_device_ended_repeat_whose_port_never_confirmed_keeps_its_span_in_the_record() {
    // The settle reaches its deadline with no confirmation (the polls keep failing): the port is unusable, the repeat is `device`-ended, and the span it radiated still refuses an overlapping booking.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    o.spy.fail_always("replay_poll");
    o.pass_all();
    o.advance_ns(2 * super::tx::DRAIN_FAIL_NS);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Settling);
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable);
    assert!(!lock(&o.core.streams).replay.holds(0), "the ledger gave the booking back");
    let k = o.clocks[0].at_or_after(start) + 1_000;
    let overlap = lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.record.accept(k, Some(100), o.core.now(), |_| i64::MIN, 0, ezsdr_radio::staging::Receipt::input());
    assert!(overlap.is_err(), "the radiated span stays in the record");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_k16_a_loss_during_the_upload_writes_the_end_row() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.spy.lose_after("replay_send", 0);
    let until = o.dev() + 300 * MS;
    while o.dev() < until && o.phase(0) != Phase::Lost {
        o.pass_all();
        o.advance_ns(100_000);
    }
    assert_eq!(o.phase(0), Phase::Lost);
    let end = replay_rows(&o, "end");
    assert_eq!((end.len(), end[0]["cause"].as_str(), end[0]["radiated"].as_bool()), (1, Some("lost"), Some(false)), "{end:?}");
    assert!(burst_rows(&o).is_empty());
}

#[test]
fn rp2b_k17_a_stop_read_before_a_late_heads_time_error_still_tells_it_and_counts_from_the_error() {
    let probe = own(small(380_000_000), &[1], &[LEN]);
    let lead = probe.lead();
    let mut o = own(late_config(lead), &[1], &[LEN]);
    let start = issued_floor(&mut o, LEN);
    o.advance_to(start + o.core.ticks(100_000));
    o.stop(2, 0);
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    let end = end_row(&o, 0);
    assert_eq!(end["cause"], "stop");
    let e = end["error_tick"].as_i64().expect("the error tick is kept");
    let events = o.events(kinds::TIME_ERROR);
    assert_eq!(events.len(), 1, "told once");
    assert_eq!(payload_of(&events[0])["outcome"], "late_radiated");
    let b = &burst_rows(&o)[0];
    assert_eq!(b["target"]["ticks"].as_i64(), Some(o.clocks[0].at_or_after(e)), "{b:?}");
    assert_eq!(b["requested_target"]["ticks"].as_i64(), Some(o.clocks[0].at_or_after(start)));
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_k18_the_earliest_report_decides_the_stream_s_cause_and_error_tick() {
    // Two ports end in one drain; the owner reads both at 60 ms. The error tick is the earlier report's whichever port it is on (a rule that took the first or the last port's would be right for one order only).
    for (early, late) in [(1usize, 0usize), (0, 1)] {
        let faults = vec![FakeFault::ReplayDramUnderflow(early, std::time::Duration::from_millis(20)), FakeFault::ReplayDramUnderflow(late, std::time::Duration::from_millis(50))];
        let mut o = own(fault_config(faults), &[2], &[LEN]);
        let start = issued_floor(&mut o, LEN);
        o.advance_to(start + o.core.ticks(60_000_000));
        o.pass_all();
        let first = report_tick(&o, crate::device::TxCode::Underflow, start);
        let last = o.fake.replay_log().into_iter().filter_map(|e| if let ReplayEvent::Report { code: crate::device::TxCode::Underflow, tick, .. } = e { Some(tick) } else { None }).max().unwrap();
        assert!(last > first + o.core.ticks(10_000_000), "the two reports are 30 ms apart");
        settle_all_owner(&mut o, 0);
        let end = end_row(&o, 0);
        assert_eq!(end["error_tick"].as_i64(), Some(first), "early port {early}: {end:?}");
        let _ = o.fake.take_replay_unconfirmed();
    }
}

#[test]
fn rp2b_k19_the_observed_end_needs_every_radiating_port_to_confirm() {
    // Port 0 ran dry in its last command (confirmed by its own UNDERFLOW, nothing to stop); port 1 is STOPped and the STOPs all fail: it never confirms. The rows and the record are `expected` for both.
    let mut o = own(fault_config(vec![FakeFault::ReplayDramUnderflowNth(0, 1, std::time::Duration::from_millis(50))]), &[2], &[LEN]);
    issued_floor(&mut o, LEN);
    let first = accepted_start(&o, 0);
    let c2 = accepted(&o, 0)[1];
    let last = c2.end;
    o.spy.fail_always("replay_stop");
    o.advance_to(c2.start + o.core.ticks(100_000_000));
    o.pass_all();
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle, "{:?}", o.names());
    for port in 0..2 {
        let end = end_row(&o, port);
        assert_eq!(end["end_kind"], "expected", "port {port}: {end:?}");
    }
    assert!(!burst_rows(&o).is_empty(), "{:?} {:?}", lock(&o.core.rec).replay.to_vec(), lock(&o.core.rec).rejected.to_vec());
    let b = &burst_rows(&o)[0];
    assert_eq!(b["samples"].as_i64(), Some(o.clocks[0].at_or_after(last) - first), "{b:?}");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_k20_a_full_drain_before_any_clean_poll_writes_no_confirmed_until() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let f = o.floor(0, LEN);
    o.book(1, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, f.floor.k);
    o.drive(due - 1);
    o.spy.overflow_next_poll();
    o.advance_to(due);
    o.pass_all();
    o.advance_ns(1_000_000);
    o.pass_all();
    assert_eq!(lock(o.core.replay_block(0)).valid_until(), None);
    stop_and_settle(&mut o, 0);
    assert!(end_row(&o, 0).get("confirmed_until").is_none(), "{:?}", end_row(&o, 0));
    assert_eq!(burst_rows(&o).len(), 1);
}

#[test]
fn rp2b_k21_a_loss_in_a_refill_extends_the_expected_end() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let end0 = accepted(&o, 0)[0].end;
    o.advance_to(end0 + 1);
    o.spy.lose_after("replay_play", 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Lost);
    let last = accepted(&o, 0).last().unwrap().end;
    assert!(last > accepted(&o, 0)[1].start, "three commands are recorded");
    assert_eq!(end_row(&o, 0)["end_tick"].as_i64(), Some(last));
    assert_eq!(burst_rows(&o)[0]["samples"].as_i64(), Some(o.clocks[0].at_or_after(last) - accepted_start(&o, 0)));
}

#[test]
fn rp2b_k21b_a_refill_taken_by_the_second_port_only_counts_in_the_record_after_a_loss() {
    // UR-28d, review of 8c-2b (Sol 5): the refill's play is refused as full on port 0 and queued on port 1, then the device is lost before port 0 tries again. The record ends at the last command handed over on
    // any port, as the `end` row of port 1 does, not at port 0's own last one. The plays of the rig: 0-1 the arm's zero plays, 2-3 the heads, 4-5 the continuations, 6 port 0's refill, 7 port 1's.
    let mut o = own(FakeConfig { faults: vec![FakeFault::ReplayOpFailed(6)], ..small(380_000_000) }, &[2], &[LEN]);
    issued_floor(&mut o, LEN);
    let end0 = accepted(&o, 0)[0].end;
    o.advance_to(end0 + 1);
    o.pass_all();
    assert_eq!((accepted(&o, 0).len(), accepted(&o, 1).len()), (2, 3), "port 0's refill was refused as full, port 1's was queued");
    o.spy.lose_after("replay_poll", 0);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Lost);
    let (last0, last1) = (accepted(&o, 0).last().unwrap().end, accepted(&o, 1).last().unwrap().end);
    assert!(last1 > last0);
    let end = replay_rows(&o, "end");
    assert_eq!(end.iter().map(|row| row["end_tick"].as_i64()).collect::<Vec<_>>(), [Some(last0), Some(last1)], "{end:?}");
    assert_eq!(burst_rows(&o)[0]["samples"].as_i64(), Some(o.clocks[0].at_or_after(last1) - accepted_start(&o, 0)), "the record reaches the last command handed over on any port");
}

// ------------------------------------------------------------------ 2b-6: several devices (R3.1)

/// A rig of two Replay devices, one transmit stream (one channel) on each, at 1 MS/s.
fn two_devices() -> Own {
    own_md(vec![small(380_000_000), small(380_000_000)], &[0, 1], &[1, 1], &[LEN], 200, None)
}

/// Stream `k`'s repeat booked at its floor, `at` a sample both streams share when given (the later floor of the two).
fn book_at_floor(o: &mut Own, id: u64, k: usize, at: i64) {
    o.book(id, k, LEN, at, LatePolicy::DropAndFlag);
}

#[test]
fn rp2b_md03_two_devices_upload_independently_and_never_share_a_link() {
    // R3.1: the uploads, the declared schedule and the link queue are per device: B's floor does not include A's upload (it is the empty-link floor), B is the head of its own queue while A's order is
    // first and unserved, and both uploads run at once (the same-device serialisation is `rp2b_s13c`).
    let mut o = two_devices();
    let empty = o.floor(1, LEN);
    let a = o.floor(0, LEN);
    o.book(1, 0, LEN, a.floor.k, LatePolicy::DropAndFlag);
    assert_eq!(o.floor(1, LEN), empty, "device 1's floor ignores device 0's booking");
    assert!(o.floor(0, LEN).floor.k > a.floor.k, "the same device's next booking is behind it");
    assert_eq!(lock(&o.core.streams).replay.uploads_of(1), Vec::new(), "device 1's schedule is empty");
    o.book(2, 1, LEN, empty.floor.k, LatePolicy::DropAndFlag);
    // B's owner alone passes: it uploads on device 1 although A (order 0, device 0) has not begun.
    let from = (o.spies[0].log().len(), o.spies[1].log().len());
    for _ in 0..8 {
        o.owners[1].pass();
        o.advance_ns(100_000);
    }
    assert_eq!(o.spies[0].log().len(), from.0, "nothing reached device 0");
    assert!(!o.spies[1].lines_of("replay_send").is_empty() && o.phase(1) == Phase::Held, "device 1 uploaded: {:?}", o.spies[1].names());
    assert_eq!(o.phase(0), Phase::Idle, "A has not passed");
    let until = o.dev() + 100 * MS;
    while o.dev() < until && o.phase(0) != Phase::Held {
        o.pass_all();
        o.advance_ns(100_000);
    }
    let up = replay_rows(&o, "upload");
    assert_eq!(up.len(), 2, "{up:?}");
    let by_stream = |k: usize| up.iter().find(|row| row["stream"] == k).unwrap_or_else(|| panic!("no upload row of stream {k}: {up:?}"));
    // Both started within the first passes of their own owners, neither behind the other's finish.
    assert!(by_stream(1)["started_at_tick"].as_i64().unwrap() < by_stream(0)["finished_at_tick"].as_i64().unwrap(), "{up:?}");
}

#[test]
fn rp2b_md04b_one_at_on_two_streams_of_two_devices_reaches_both_heads() {
    // R3.1: an aligned two-device repeat is two streams booked at one `at`: both heads carry the same start tick, each on its own device with its own local port.
    let mut o = two_devices();
    let at = o.floor(0, LEN).floor.k.max(o.floor(1, LEN).floor.k);
    book_at_floor(&mut o, 1, 0, at);
    book_at_floor(&mut o, 2, 1, at);
    let (start, due) = edge(&o, 0, at);
    assert_eq!(start, edge(&o, 1, at).0, "one tick on both clocks");
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert_eq!((o.phase(0), o.phase(1)), (Phase::Issued, Phase::Issued), "{:?} {:?}", o.spies[0].names(), o.spies[1].names());
    for device in [0usize, 1] {
        let heads: Vec<String> = o.spies[device].lines_of("replay_play").into_iter().filter(|line| line.contains("at=Some")).collect();
        assert_eq!(heads.len(), 1, "device {device}'s one head: {heads:?}");
        assert!(heads[0].contains(&format!("at=Some({start})")) && heads[0].contains("port=0 "), "device {device}'s head carries the shared start on its port 0: {heads:?}");
    }
    assert!(o.events(kinds::TIME_ERROR).is_empty(), "on time");
    stop_and_settle(&mut o, 0);
    stop_and_settle(&mut o, 1);
}

#[test]
fn rp2b_md07_a_report_of_one_device_confirms_only_the_stream_of_its_port() {
    // R3.1: both streams' ports are their device's port 0. Device 0's ACKs are withheld, so only device 1's reach the router: a Stop of both settles stream 1 and does not confirm stream 0, whatever the
    // channel number of the reports says (a leaf-1 `channel` 0 is the stream-1 port, never stream 0's).
    let mut o = two_devices();
    o.spies[0].withhold_acks();
    let at = o.floor(0, LEN).floor.k.max(o.floor(1, LEN).floor.k);
    book_at_floor(&mut o, 1, 0, at);
    book_at_floor(&mut o, 2, 1, at);
    let (_, due) = edge(&o, 0, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert_eq!((o.phase(0), o.phase(1)), (Phase::Issued, Phase::Issued));
    o.stop(3, 0);
    o.stop(4, 1);
    let until = o.dev() + 3_000 * MS;
    while o.dev() < until && (o.phase(1) != Phase::Idle || o.phase(0) != Phase::Idle) {
        o.pass_all();
        o.advance_ns(1_000_000);
    }
    assert_eq!(o.phase(1), Phase::Idle, "stream 1 confirmed by its own device's reports");
    assert_eq!(o.owners[1].ports()[0].state, PortState::Idle);
    assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable, "stream 0's port was not confirmed by device 1's reports: {:?}", o.owners[0].ports()[0].state);
}

#[test]
fn rp2b_md08_two_devices_with_a_hundred_reports_each_are_two_drains_that_are_not_full() {
    // R3.1: UHD keeps 128 entries per block, so a drain of 100 reports is not a full queue and 200 merged would be. Each device is drained on its own: its own 100 reports are in the record, tagged with the device,
    // and neither watch froze.
    let o = two_devices();
    const { assert!(100 < crate::replay::REPLAY_QUEUE && 2 * 100 > crate::replay::REPLAY_QUEUE) };
    let before = lock(&o.core.rec).device_async.to_vec().len();
    for spy in &o.spies {
        spy.pad_next_poll(100);
    }
    for device in [0usize, 1] {
        super::block::drain(&o.core, device).unwrap();
    }
    let rows: Vec<serde_json::Value> = lock(&o.core.rec).device_async.iter().skip(before).filter(|row| row["replay"] == true).cloned().collect();
    for device in [0usize, 1] {
        assert_eq!(rows.iter().filter(|row| row["device"] == device).count(), 100, "device {device}'s own queue: {} rows", rows.len());
        assert!(lock(o.core.replay_block(device)).valid_until().is_some(), "device {device}'s drain was not full");
    }
}

#[test]
fn rp2b_md06_the_loss_of_one_device_closes_admission_and_the_healthy_device_stops_by_its_lease() {
    // R3.9 G4 (owner): device 1 is lost during play. Admission closes for every leaf (UR-29): no call reaches device 0 after the loss, so the Module does not STOP it; its repeat ends by its lease (its accepted
    // commands run out), recorded as an `expected` end (Q10), and its handle is kept (marked lost), not settled.
    let mut o = two_devices();
    let at = o.floor(0, LEN).floor.k.max(o.floor(1, LEN).floor.k);
    book_at_floor(&mut o, 1, 0, at);
    book_at_floor(&mut o, 2, 1, at);
    let (start, due) = edge(&o, 0, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert_eq!((o.phase(0), o.phase(1)), (Phase::Issued, Phase::Issued));
    let last_end = o.owners[0].ports()[0].accepted.last().expect("device 0 accepted commands").end;
    o.advance_to(start + o.core.ticks(1_000_000));
    o.pass_all();
    assert!(o.fakes[0].replay_playing(0) && o.fakes[1].replay_playing(0), "both devices radiate");
    o.spies[1].lose_after("replay_poll", 0);
    let loss_tick = o.dev();
    o.advance_ns(1_000_000);
    // Device 1's owner finds the loss in its turn (device 0's owner, which passed before it, polled its healthy device first); device 0's owner finds the Run's loss in the next pass.
    o.pass_all();
    assert!(o.core.is_lost(), "the loss is published");
    let calls0 = o.spies[0].log().len();
    o.pass_all();
    assert_eq!((o.phase(0), o.phase(1)), (Phase::Lost, Phase::Lost), "both owners see the Run's loss");
    assert_eq!(o.spies[0].log().len(), calls0, "no call reached the healthy device after the loss: {:?}", &o.spies[0].log()[calls0.min(o.spies[0].log().len())..]);
    assert_eq!((o.spies[0].mark_losts(), o.spies[1].mark_losts()), (1, 1), "every leaf is marked once: the handles are kept and reclaimed at the next open");
    for stream in [0usize, 1] {
        let end: Vec<_> = replay_rows(&o, "end").into_iter().filter(|row| row["stream"] == stream).collect();
        assert_eq!(end.len(), 1, "stream {stream}: {:?}", lock(&o.core.rec).replay.to_vec());
        assert_eq!((end[0]["cause"].as_str(), end[0]["end_kind"].as_str()), (Some("lost"), Some("expected")), "stream {stream}");
    }
    // Device 0's repeat is still the device's: it stops by its own lease, within `depth x lease` (about 2 s) of the loss, with nobody reading its reports.
    let left = o.core.ns(last_end - loss_tick);
    assert!((1_500_000_000..=2_500_000_000).contains(&left), "the lease ends about 2 s after the loss: {left} ns");
    assert!(o.fakes[0].replay_playing(0));
    o.advance_to(last_end + o.core.ticks(1_000_000));
    assert!(!o.fakes[0].replay_playing(0), "device 0's lease ran out");
    assert_eq!(o.spies[0].log().len(), calls0, "and still no call reached it");
}

// ------------------------------------------------------------------ 2b-6 fix round

/// How a play of stream `k` (on device `k`) is refused before it can be handed to its device, with the loss of the other device `e` made by a real failing call through the `Bundle` where one is needed.
#[derive(Clone, Copy, Debug)]
enum Refusal {
    /// The Provider's loss flag, published by another thread, before the call's own check.
    Flag,
    /// A call on the other device fails lost between the check and the call: the `Bundle`'s closed admission answers with that device's cause.
    OtherCause,
    /// A call on the stream's own device fails lost first (a second caller): the admission answers with the stream's own device as the cause.
    SameCause,
    /// The admission is open when the play passes it, and the leaf's own check for a lost device (set by the other device's loss marking every leaf) refuses it.
    LeafCheck,
}

/// Arms `refusal` for the `nth` (1-based) play the Provider makes from now on.
fn refuse_play(o: &Own, k: usize, nth: usize, refusal: Refusal) {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let (e, hits, core, spies) = (1 - k, Arc::new(AtomicUsize::new(0)), o.core.clone(), o.spies.clone());
    let fail_call_on = move |device: usize| {
        spies[device].lose_after("replay_poll", 0);
        let _ = core.device.replay_poll_of(device);
    };
    let publish = {
        let core = o.core.clone();
        move || {
            core.publish_loss(&crate::device::DeviceError { lost: true, message: "test: the other device was lost".to_owned(), device: Some(e), reached: true });
        }
    };
    if let Refusal::LeafCheck = refusal {
        o.spies[k].refuse_when_marked();
    }
    let spy = o.spies[k].clone();
    let fail_call_on = Arc::new(fail_call_on);
    super::super::test_support::probe(&o.core, "replay_play", move |_| {
        if hits.fetch_add(1, SeqCst) + 1 == nth {
            match refusal {
                Refusal::Flag => publish(),
                Refusal::OtherCause => fail_call_on(e),
                Refusal::SameCause => fail_call_on(k),
                // The admission is passed when the hook runs, inside the leaf's call.
                Refusal::LeafCheck => {
                    let fail_call_on = fail_call_on.clone();
                    spy.on_call("replay_play", move || fail_call_on(e));
                }
            }
        }
    });
}

#[test]
fn rp2b_md09_a_play_refused_before_it_is_handed_over_leaves_no_lease_no_issue_row_and_no_record() {
    // Neon M1: whether the play reached its device is reported by the call (`DeviceError::reached`), not guessed from the device an error names. A play refused before the native call (the Provider's loss flag, the
    // Bundle's closed admission with another device's cause or the stream's own, a leaf's own check for a lost device) records no command as maybe-accepted: no `issue` row, no radiated `end`, no burst record, at the head and at a refill alike, on
    // stream 0 (device 0) and on stream 1 (device 1).
    for k in [0usize, 1] {
        for (nth, name) in [(1usize, "head"), (3, "refill")] {
            for refusal in [Refusal::Flag, Refusal::OtherCause, Refusal::SameCause, Refusal::LeafCheck] {
                let what = format!("stream {k} {name} {refusal:?}");
                let mut o = two_devices();
                let at = o.floor(k, LEN).floor.k;
                book_at_floor(&mut o, 1, k, at);
                refuse_play(&o, k, nth, refusal);
                let (_, due) = edge(&o, k, at);
                o.drive(due + o.core.ticks(2 * IDLE_NS));
                let handed = if nth == 1 { 0 } else { 2 };
                if nth == 3 {
                    let end0 = o.owners[k].ports()[0].accepted[0].end;
                    o.advance_to(end0 - 1);
                    o.pass_all();
                }
                o.advance_ns(2_000_000);
                o.pass_all();
                o.pass_all();
                assert_eq!(o.phase(k), Phase::Lost, "{what}");
                assert_eq!(o.owners[k].ports()[0].accepted.len(), handed, "{what}: no lease was recorded for the refused play");
                if nth == 1 {
                    assert!(replay_rows(&o, "issue").is_empty(), "{what}: {:?}", replay_rows(&o, "issue"));
                    assert!(burst_rows(&o).is_empty(), "{what}");
                    assert!(replay_rows(&o, "end").iter().all(|row| row["radiated"] == false), "{what}");
                } else {
                    let end = replay_rows(&o, "end");
                    assert_eq!(end[0]["end_tick"].as_i64(), Some(o.owners[k].ports()[0].accepted[1].end), "{what}: counted to the last command the device was handed");
                }
            }
        }
    }
}
#[test]
fn rp2b_k08b_a_loss_between_the_heads_of_a_partial_issue_makes_no_burst_record() {
    // UR-28d, review of 8c-2b (Sol 4): a two-port repeat whose head reached port 0 and was refused before port 1's call by the Run's loss: the rows are the partial issue's (port 0 issued and radiated, port 1
    // not), and no burst record is made, as for a partial issue that settles (`rp2b_k08`): port 1 radiated nothing.
    let mut o = own(small(380_000_000), &[2], &[LEN]);
    refuse_play(&o, 0, 2, Refusal::Flag);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    o.pass_all();
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Lost);
    assert_eq!(o.owners[0].ports().iter().map(|rec| rec.accepted.len()).collect::<Vec<_>>(), [1, 0], "port 0 took its head, port 1's was refused before its call");
    assert!(burst_rows(&o).is_empty(), "{:?}", burst_rows(&o));
    let issue: Vec<_> = replay_rows(&o, "issue").iter().map(|row| row["port"].as_u64()).collect();
    assert_eq!(issue, [Some(0)], "the issue row of the port that took the head");
    let end = replay_rows(&o, "end");
    assert_eq!(
        end.iter().map(|row| (row["port"].as_u64(), row["radiated"].as_bool(), row["cause"].as_str())).collect::<Vec<_>>(),
        [(Some(0), Some(true), Some("lost")), (Some(1), Some(false), Some("lost"))],
        "{end:?}"
    );
}

#[test]
fn rp2b_md08b_a_full_drain_of_one_device_freezes_only_its_own_watch() {
    // Neon M3, Opus m6: device 0's queue overflows (128 reports: a full poll), device 1's is clean. Device 0's watch freezes at its last clean poll; device 1's goes on advancing, and a later clean poll
    // of device 0 does not move its frozen watch. A watch, a stash or a `full` shared across devices fails one of the three reads.
    let o = two_devices();
    let valid = |o: &Own, device: usize| lock(o.core.replay_block(device)).valid_until();
    let drain = |o: &Own, device: usize| super::block::drain(&o.core, device).unwrap();
    o.advance_ns(1_000_000);
    drain(&o, 0);
    drain(&o, 1);
    let clean = (valid(&o, 0).expect("clean"), valid(&o, 1).expect("clean"));
    o.advance_ns(1_000_000);
    o.spies[0].pad_next_poll(crate::replay::REPLAY_QUEUE);
    drain(&o, 0);
    drain(&o, 1);
    assert_eq!(valid(&o, 0), Some(clean.0), "device 0's full drain froze its watch");
    assert!(valid(&o, 1) > Some(clean.1), "device 1's clean drain moved its own: {:?} vs {:?}", valid(&o, 1), clean.1);
    o.advance_ns(1_000_000);
    drain(&o, 0);
    drain(&o, 1);
    assert_eq!(valid(&o, 0), Some(clean.0), "no later clean poll of device 0 makes the lost reports back");
    assert!(valid(&o, 1) > Some(clean.1));
}

#[test]
fn rp2b_md10_an_unusable_port_of_either_device_refuses_every_replay_booking_of_the_radio() {
    // Opus m4, Neon m2 (UR-39, R5 stays radio-wide: any Replay port of the radio): stream `u`'s Stop is never acknowledged, so its port is unusable; stream `v` on the other device is then refused, at its booking and, when it was
    // already held, at its issue edge, with R5's text naming the layout's transmit channel `u` (device 1's port is its local port 0), and nothing is handed to the device of `v`.
    for (u, v) in [(0usize, 1usize), (1, 0)] {
        for held in [false, true] {
            let what = format!("unusable stream {u}, booking on stream {v}, held {held}");
            let mut o = two_devices();
            let at = o.floor(u, LEN).floor.k;
            book_at_floor(&mut o, 1, u, at);
            let (start, due) = edge(&o, u, at);
            o.drive(due + o.core.ticks(2 * IDLE_NS));
            assert_eq!(o.phase(u), Phase::Issued, "{what}");
            o.advance_to(start + 3 * o.core.ticks(1_000_000));
            let late_start = ahead(&o, v, 150);
            if held {
                o.book(2, v, LEN, late_start, LatePolicy::DropAndFlag);
                while o.phase(v) != Phase::Held {
                    o.pass_all();
                    o.advance_ns(200_000);
                }
            }
            let plays = o.spies[v].count("replay_play");
            o.spies[u].withhold_acks();
            o.stop(3, u);
            let w = super::stop_window(&o.core, &o.core.description.replay.unwrap(), o.clocks[u].n);
            let until = if held { edge(&o, v, late_start).1 + o.core.ticks(2 * IDLE_NS) } else { o.dev() + w + o.core.ticks(2 * IDLE_NS) };
            while o.dev() < until {
                o.pass_all();
                o.advance_ns(200_000);
            }
            o.pass_all();
            assert_eq!(o.owners[u].ports()[0].state, PortState::Unusable, "{what}");
            if !held {
                let at_v = o.floor(v, LEN).floor.k;
                o.book(3, v, LEN, at_v, LatePolicy::DropAndFlag);
                o.pass_all();
            }
            assert!(o.rejected_rows().iter().any(|row| row["reason"] == super::tx::text::unusable(u)), "{what}: {:?}", o.rejected_rows());
            assert_eq!(o.spies[v].count("replay_play"), plays, "{what}: nothing is handed to the device of stream {v}");
            let _ = o.fakes[u].take_replay_unconfirmed();
        }
    }
}

/// The booking on stream 0 held at its issue edge (uploaded, not yet issued), the device's time at `due + extra_ns`, and the owner not yet passed.
fn held_past_edge(policy: LatePolicy, extra_ns: Option<i64>) -> Own {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, policy);
    let (_, due) = edge(&o, 0, at);
    o.drive(due - 1);
    assert_eq!(o.phase(0), Phase::Held);
    if let Some(extra_ns) = extra_ns {
        o.advance_ns(o.core.ns(2) + extra_ns);
        assert!(o.dev() >= due);
    }
    o
}

#[test]
fn rp2b_b2_a_loss_between_the_edge_check_and_the_claim_wins_over_the_claim() {
    // B2 (Neon M1): the owner decided to claim, and a loss is published before its claim section (`Streams::end` pushes no halt on a loss, so `list.halted()` is false). The claim leaves the record as the loss
    // made it, emits no TIME_ERROR after the loss, and the end row's cause is `lost`. SendAsap and Drop are late at the claim, OnTime is not.
    let mut wrong = Vec::new();
    for (policy, extra_ns, what) in [
        (LatePolicy::SendAsapAndFlag, 3_000_000, "send_asap"),
        (LatePolicy::DropAndFlag, 3_000_000, "drop"),
        (LatePolicy::DropAndFlag, 0, "on time"),
        (LatePolicy::SendAsapAndFlag, 6_000_000, "send_asap past at"),
        (LatePolicy::DropAndFlag, 6_000_000, "drop past at"),
    ] {
        let mut o = held_past_edge(policy, Some(extra_ns));
        // The loss lands after the owner read the device's time and before its claim section (the probe `replay_claim` is inside the section; no hook reaches this seam but the lock's own).
        let after_loss = Arc::new(std::sync::Mutex::new(None));
        let (core, seen) = (o.core.clone(), after_loss.clone());
        super::super::test_support::on_next_lock(&o.core.streams, move || {
            core.device_lost(None, "the device was lost between the edge check and the claim");
            *seen.lock().unwrap() = Some(lock(&core.streams).stream(stream_key(Dir::Tx, 0)).book.record.clone());
        });
        let claimed = o.owners[0].issue_edge();
        if !matches!(claimed, Ok(false)) || o.phase(0) != Phase::Held {
            wrong.push(format!("{what}: issue_edge returned {claimed:?} and left phase {:?}", o.phase(0)));
        }
        let after_loss = after_loss.lock().unwrap().take().expect("the loss was published before the claim");
        if lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).book.record != after_loss {
            wrong.push(format!("{what}: the record is not as the loss left it"));
        }
        if !o.events(kinds::TIME_ERROR).is_empty() {
            wrong.push(format!("{what}: a TIME_ERROR after the loss"));
        }
        o.pass_all();
        let end = replay_rows(&o, "end");
        if (end.len(), end.first().and_then(|row| row["cause"].as_str()), o.phase(0)) != (1, Some("lost"), Phase::Lost) {
            wrong.push(format!("{what}: end rows {end:?}, phase {:?}", o.phase(0)));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn rp2b_b2_a_booking_given_back_after_the_runs_end_leaves_the_record_as_the_end_made_it() {
    // B2 (Neon m2): `Provider::stop` ends the record and queues a halt, but the ledger still holds the booking (only a Stop removes it), so the owner's `give_back` on reading the halt would drop the piece of a
    // record the end already cut. A halted record is not rewritten.
    let mut o = held_past_edge(LatePolicy::DropAndFlag, Some(6_000_000));
    let now = o.core.now();
    super::super::test_support::end_streams(&o.core, now, false, false);
    let after_end = lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).book.record.clone();
    o.pass_all();
    assert!(lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).book.record == after_end, "the record is as the end left it");
    assert!(!lock(&o.core.streams).replay.holds(0), "the ledger gave the booking back");
}

#[test]
fn rp2b_b2_a_repeat_settling_across_the_runs_end_leaves_the_record_as_the_end_made_it() {
    // N55B-92 (Astra M4, Neon M2): an issued repeat starves and enters Settling; `Provider::stop` ends the record then (the owner's read of its halt does nothing in Settling); the settlement then
    // gives the booking back with the device's end (`close_at`), which would lower the end's busy end and ended region. The record is as the end left it.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let end1 = accepted(&o, 0)[1].end;
    o.advance_to(end1 + 1_000_000);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Settling, "{:?}", o.names());
    let now = o.core.now();
    super::super::test_support::end_streams(&o.core, now, false, false);
    let after_end = lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).book.record.clone();
    settle_all_owner(&mut o, 0);
    assert_eq!(o.phase(0), Phase::Idle);
    assert!(lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).book.record == after_end, "the record is as the end left it");
}

#[test]
fn rp2b_b2_h6c_a_repeat_unread_at_a_stop_is_released_and_the_replay_owner_leaves_its_queue() {
    // H6 (c): a Replay booking the owner has not read when a Stop arrives loses its payload at the Stop's receipt (an independent `Weak`); the owner's read of the booking and the halt neither touches the
    // waveform nor leaves the booking behind.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let weak =
        lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.unread_bookings().iter().map(|held| std::sync::Arc::downgrade(held.waveform())).next().expect("the booking is unread");
    assert!(weak.strong_count() > 0);
    o.stop(2, 0);
    assert_eq!(weak.strong_count(), 0, "released at the Stop's receipt");
    o.pass_all();
    settle_all(&mut o);
    assert_eq!(o.phase(0), Phase::Idle);
    assert!(lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.unread_bookings().is_empty());
    assert!(!lock(&o.core.streams).replay.is_head(0, 0, i64::MAX), "the booking left the Replay link queue");
}

#[test]
fn rp2b_b2_h6c_a_loss_after_a_stop_still_reports_the_released_booking_and_frees_its_queue_entry() {
    // Review B step-end (Astra M2): the Stop released the unread booking's payload; a loss published before the owner's first read ends its device calls, not its report: the booking's `rejected` row is written
    // and its link-queue entry goes, with no device call.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    o.stop(2, 0);
    o.core.device_lost(None, "the device was lost between the Stop and the owner's first read");
    o.pass_all();
    let cancelled = o.rejected_rows().iter().filter(|row| row["reason"].as_str().is_some_and(|r| r.contains("cancelled by Stop"))).count();
    assert_eq!(cancelled, 1, "the released booking is reported once: {:?}", o.rejected_rows());
    assert!(lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.unread_bookings().is_empty());
    assert!(!lock(&o.core.streams).replay.is_head(0, 0, i64::MAX), "the booking left the Replay link queue");
}

// ---------------------------------------------------------------- #148: the Replay owner reports its bookings at a device loss as the host owner does (UR-26)

/// The cancellation notes so far: (by Stop, by Provider::stop).
fn cancel_notes(o: &Own) -> (usize, usize) {
    let rows = o.rejected_rows();
    let count = |text: &str| rows.iter().filter(|row| row["reason"].as_str().is_some_and(|r| r.contains(text))).count();
    (count("cancelled by Stop"), count(ezsdr_radio::RUN_ENDED))
}

/// The `replay` end rows so far: (cause, radiated).
fn end_causes(o: &Own) -> Vec<(String, bool)> {
    replay_rows(o, "end").iter().map(|row| (row["cause"].as_str().unwrap().to_owned(), row["radiated"].as_bool().unwrap())).collect()
}

/// Whether any of the orders 0..8 is still in the link queue of the device stream `k` lives on (the queue, not the admission ledger).
fn in_link(o: &Own, k: usize) -> Vec<u64> {
    let streams = lock(&o.core.streams);
    (0..8).filter(|&order| streams.replay.in_link(o.device_of(k), order)).collect()
}

/// The Provider's stop after a loss: every owner's shutdown.
fn finish(o: &mut Own) {
    for owner in std::mem::take(&mut o.owners) {
        owner.shutdown();
    }
}

/// Passes (100 us apart) until the owner of stream 0 is lost, at most 20 times.
fn run_until_lost(o: &mut Own) {
    for _ in 0..20 {
        if o.phase(0) == Phase::Lost {
            return;
        }
        o.pass_all();
        o.advance_ns(100_000);
    }
    assert_eq!(o.phase(0), Phase::Lost);
}

fn lose(o: &Own) {
    o.core.device_lost(None, "the device was lost (#148)");
}

fn weaks(o: &Own) -> Vec<std::sync::Weak<Vec<Vec<crate::device::Iq>>>> {
    let mut streams = lock(&o.core.streams);
    (0..o.chans.len())
        .flat_map(|k| streams.stream_mut(stream_key(Dir::Tx, k)).book.list.unread_bookings().iter().filter_map(|held| held.samples.as_ref().map(Arc::downgrade)).collect::<Vec<_>>())
        .collect()
}

/// A booking on stream 0 after the last Stop, at its floor, with the length `len`.
fn rebook(o: &mut Own, id: u64, k: usize, len: usize) {
    let f = o.floor(k, len);
    o.book(id, k, len, f.floor.k, LatePolicy::DropAndFlag);
}

#[derive(Clone, Copy, Debug)]
enum Begun {
    Uploading,
    Held,
}

/// A booking (order 0) the owner has begun: uploading, or uploaded and held before its issue edge. Returns the rig and the booking's `Weak`.
fn begun(state: Begun, ports: usize) -> (Own, Vec<std::sync::Weak<Vec<Vec<crate::device::Iq>>>>) {
    let mut o = own(small(380_000_000), &[ports], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let weak = weaks(&o);
    match state {
        Begun::Uploading => {
            o.pass_all();
        }
        Begun::Held => {
            let (_, due) = edge(&o, 0, at);
            o.drive(due - 1);
        }
    }
    assert_eq!(o.phase(0), if matches!(state, Begun::Uploading) { Phase::Uploading } else { Phase::Held });
    assert!(o.rejected_rows().is_empty() && weak.iter().all(|w| w.strong_count() > 0));
    (o, weak)
}

#[test]
fn i148_r1_r2_a_stop_before_a_loss_cancels_the_begun_booking_by_stop() {
    // R1, R2: the Stop was received before the loss, the owner reads it after: the begun booking is cancelled by Stop (end rows `cancelled`, nothing radiated), leaves the link queue, no device call.
    for state in [Begun::Uploading, Begun::Held] {
        let (mut o, weak) = begun(state, 1);
        o.stop(2, 0);
        lose(&o);
        let calls = o.spy.log().len();
        o.pass_all();
        o.pass_all();
        finish(&mut o);
        assert_eq!(cancel_notes(&o), (1, 0), "{state:?}: {:?}", o.rejected_rows());
        assert_eq!(end_causes(&o), [("cancelled".to_owned(), false)], "{state:?}");
        assert_eq!(in_link(&o, 0), Vec::<u64>::new(), "{state:?}: the order left the link queue");
        assert_eq!(o.spy.log().len(), calls, "{state:?}: no call after the loss");
        assert!(weak.iter().all(|w| w.strong_count() == 0), "{state:?}: the decoded copy is dropped");
    }
}

#[test]
fn i148_r3_an_issued_booking_at_a_loss_is_lost_with_no_cancellation_note() {
    // R3: an issued booking (Live) is as on main: end row `lost`, no note, with or without a Stop before the loss.
    for stop in [true, false] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        issued_floor(&mut o, LEN);
        let end0 = accepted(&o, 0)[0].end;
        o.advance_to(end0);
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Live, "stop {stop}");
        if stop {
            o.stop(2, 0);
        }
        lose(&o);
        o.pass_all();
        o.pass_all();
        finish(&mut o);
        assert_eq!(cancel_notes(&o), (0, 0), "stop {stop}: {:?}", o.rejected_rows());
        assert_eq!(end_causes(&o).iter().map(|(cause, _)| cause.as_str()).collect::<Vec<_>>(), ["lost"], "stop {stop}");
    }
}

#[test]
fn i148_r3_a_loss_in_the_first_play_is_lost_with_no_cancellation_note() {
    // R3, the `Issuing` exception: the first play answers lost with a Stop already queued: the booking was claimed for issue, so it is not cancelled: `lost`, no note.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let (_, due) = edge(&o, 0, at);
    o.drive(due - 1);
    assert_eq!(o.phase(0), Phase::Held);
    let (control, stop) = (o.control.clone(), o.stop_action(2, 0));
    o.spy.on_call("replay_play", move || control.lock().unwrap().book(stop));
    o.spy.lose_after("replay_play", 0);
    o.advance_to(due + 1);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Lost);
    assert_eq!(lock(&o.core.rec).stats.get("tx_stops_applied").copied().unwrap_or(0), 1, "the Stop was received before the loss: it was applied");
    finish(&mut o);
    assert_eq!(cancel_notes(&o), (0, 0), "{:?}", o.rejected_rows());
    assert_eq!(end_causes(&o).iter().map(|(cause, _)| cause.as_str()).collect::<Vec<_>>(), ["lost"]);
}

#[test]
fn i148_r4_a_pending_booking_at_a_loss_is_cancelled_by_provider_stop_at_the_shutdown() {
    // R4: booked, never read or begun, a loss, no Stop: the lost passes report nothing; the shutdown reports it once by Provider::stop, frees the queue entry, drops the copy, makes no device call.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let weak = weaks(&o);
    lose(&o);
    let calls = o.spy.log().len();
    o.pass_all();
    o.pass_all();
    assert_eq!(cancel_notes(&o), (0, 0), "nothing before the shutdown");
    finish(&mut o);
    assert_eq!(cancel_notes(&o), (0, 1), "{:?}", o.rejected_rows());
    let streams = lock(&o.core.streams);
    assert!(streams.stream(stream_key(Dir::Tx, 0)).book.list.held.is_empty() && !streams.stream(stream_key(Dir::Tx, 0)).book.list.halted());
    drop(streams);
    assert_eq!(in_link(&o, 0), Vec::<u64>::new());
    assert_eq!(o.spy.log().len(), calls, "no call after the loss");
    assert!(weak.iter().all(|w| w.strong_count() == 0));
}

#[test]
fn i148_r5_a_begun_booking_at_a_loss_is_lost_and_cancelled_by_provider_stop() {
    // R5: begun, a loss, no Stop: end rows `lost` as on main, plus one note by Provider::stop at the shutdown and the queue entry freed.
    for state in [Begun::Uploading, Begun::Held] {
        let (mut o, weak) = begun(state, 1);
        lose(&o);
        let calls = o.spy.log().len();
        o.pass_all();
        o.pass_all();
        assert_eq!(cancel_notes(&o), (0, 0), "{state:?}: nothing before the shutdown");
        finish(&mut o);
        assert_eq!(cancel_notes(&o), (0, 1), "{state:?}: {:?}", o.rejected_rows());
        assert_eq!(end_causes(&o), [("lost".to_owned(), false)], "{state:?}");
        assert_eq!(in_link(&o, 0), Vec::<u64>::new(), "{state:?}");
        assert_eq!(o.spy.log().len(), calls, "{state:?}");
        assert!(weak.iter().all(|w| w.strong_count() == 0), "{state:?}");
    }
}

#[test]
fn i148_r6a_each_booking_follows_the_halt_that_came_after_it() {
    // R6 (a), on one stream, Stops separating the repeats: B1 begun, Stop 1, B2, Stop 2, B3, then a loss before the owner reads any of it: B1 and B2 are cancelled by Stop, B3 by Provider::stop.
    let mut o = own(small(380_000_000), &[1], &[LEN, LEN + 16, LEN + 32]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let mut weak = weaks(&o);
    assert_eq!(weak.len(), 1);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading);
    o.stop(2, 0);
    rebook(&mut o, 3, 0, LEN + 16);
    weak.extend(weaks(&o));
    o.stop(4, 0);
    rebook(&mut o, 5, 0, LEN + 32);
    weak.extend(weaks(&o));
    assert!(o.rejected_rows().is_empty(), "{:?}", o.rejected_rows());
    lose(&o);
    let calls = o.spy.log().len();
    o.pass_all();
    o.pass_all();
    finish(&mut o);
    assert_eq!(cancel_notes(&o), (2, 1), "{:?}", o.rejected_rows());
    assert_eq!(end_causes(&o), [("cancelled".to_owned(), false)]);
    assert_eq!(in_link(&o, 0), Vec::<u64>::new());
    assert_eq!(o.spy.log().len(), calls);
    assert!(weak.iter().all(|w| w.strong_count() == 0));
}

#[test]
fn i148_r6b_two_streams_an_instance_stop_and_a_later_booking() {
    // R6 (b): B1 begun on stream 0, B2 pending (unread) on stream 1, an instance Stop, B3 on stream 0 after it; a loss before either owner reads the Stop: B1 and B2 by Stop, B3 by Provider::stop.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN, LEN + 16]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let mut weak = weaks(&o);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Uploading);
    o.book(2, 1, LEN + 16, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    weak.extend(weaks(&o));
    let node = o.core.id.clone();
    let stop = ezsdr_kernel::module_api::Dispatched::new(ActionId(3), Action::Stop { target: Some(target_of(&node)) }, Some(node));
    o.control.lock().unwrap().book(stop);
    rebook(&mut o, 4, 0, LEN + 16);
    weak.extend(weaks(&o));
    assert!(o.rejected_rows().is_empty(), "{:?}", o.rejected_rows());
    lose(&o);
    let calls = o.spy.log().len();
    o.pass_all();
    finish(&mut o);
    assert_eq!(cancel_notes(&o), (2, 1), "{:?}", o.rejected_rows());
    assert_eq!(end_causes(&o), [("cancelled".to_owned(), false)]);
    assert_eq!((in_link(&o, 0), in_link(&o, 1)), (Vec::new(), Vec::new()));
    assert_eq!(o.spy.log().len(), calls);
    assert!(weak.iter().all(|w| w.strong_count() == 0));
}

#[test]
fn i148_r7_a_stop_read_with_a_restart_that_answers_lost_still_reports_and_leaves_the_queue() {
    // R7: the owner reads a Stop on a begun booking of two ports and the first restart answers lost: the note is written, the order leaves the link queue (a tombstone is left; an upload still under way is
    // at the head of the queue, so the queue entry is the owner's to free), the second port gets no call, the end rows are `cancelled`, and the loss then adds nothing.
    for held in [true, false] {
        let (mut o, weak) = if held {
            begun(Begun::Held, 2)
        } else {
            let mut o = own(small(1_000_000), &[2], &[LEN]);
            o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
            let weak = weaks(&o);
            o.pass_all();
            o.pass_all();
            assert_eq!(o.phase(0), Phase::Uploading);
            assert_eq!(in_link(&o, 0), [0], "the upload is under way: the booking is in the queue");
            (o, weak)
        };
        o.stop(2, 0);
        assert!(lock(&o.core.streams).replay.freed_at(0, 0).is_some(), "held {held}: the Stop left a tombstone for the booking");
        o.spy.lose_after("replay_record_restart", 0);
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Lost, "held {held}");
        assert_eq!(o.spy.count("replay_record_restart"), 1, "held {held}: port 1 gets no call after port 0's lost restart");
        let calls = o.spy.log().len();
        o.pass_all();
        finish(&mut o);
        assert_eq!(cancel_notes(&o), (1, 0), "held {held}: {:?}", o.rejected_rows());
        assert_eq!(end_causes(&o), [("cancelled".to_owned(), false), ("cancelled".to_owned(), false)], "held {held}");
        assert_eq!(in_link(&o, 0), Vec::<u64>::new(), "held {held}");
        assert_eq!(o.spy.log().len(), calls, "held {held}");
        assert!(weak.iter().all(|w| w.strong_count() == 0), "held {held}");
    }
}

#[test]
fn i148_r7b_a_refused_upload_whose_restart_answers_lost_is_still_rejected_once() {
    // D4: the send is refused before it reached the device and the restart that follows answers lost: one COMMAND_REJECTED with the booking's id and the upload's refusal, no cancellation note, the order leaves
    // the link queue, the end rows are `cancelled`.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let weak = weaks(&o);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading);
    assert!(lock(&o.core.streams).replay.freed_at(0, 0).is_none(), "no tombstone before the refusal");
    o.spy.fail_unreached_after("replay_send", 0);
    o.spy.lose_after("replay_record_restart", 0);
    run_until_lost(&mut o);
    assert!(lock(&o.core.streams).replay.freed_at(0, 0).is_some(), "the refusal left a tombstone");
    let calls = o.spy.log().len();
    o.pass_all();
    finish(&mut o);
    let rejected = o.events(kinds::COMMAND_REJECTED);
    assert_eq!(rejected.iter().map(|e| (e.payload["action"].clone(), e.payload["kind"].clone())).collect::<Vec<_>>(), [(json!(1), json!("tx_burst"))]);
    assert!(rejected[0].payload["reason"].as_str().is_some_and(|reason| reason.starts_with("UR-21: the upload failed:")), "{:?}", rejected[0].payload);
    assert_eq!(cancel_notes(&o), (0, 0), "{:?}", o.rejected_rows());
    assert_eq!(end_causes(&o), [("cancelled".to_owned(), false)]);
    assert_eq!(in_link(&o, 0), Vec::<u64>::new());
    assert_eq!(o.spy.count("replay_record_restart"), 1, "one restart, the lost one");
    assert_eq!(o.spy.log().len(), calls, "no call after the lost restart");
    assert!(weak.iter().all(|w| w.strong_count() == 0));
}

#[test]
fn i148_d1_a_loss_found_by_the_owners_own_call_reads_the_stop_queued_before_it() {
    // D1 (Sol M2, Neon M4): a Stop is booked while the upload's send is in flight and that send answers lost: the loss is found inside the step (`lose`), not at the top of a pass; the Stop still cancels
    // the begun booking, by Stop, end rows `cancelled`.
    let (mut o, weak) = begun(Begun::Uploading, 1);
    let (control, stop) = (o.control.clone(), o.stop_action(2, 0));
    o.spy.on_call("replay_send", move || control.lock().unwrap().book(stop));
    o.spy.lose_after("replay_send", 0);
    run_until_lost(&mut o);
    let calls = o.spy.log().len();
    o.pass_all();
    finish(&mut o);
    assert_eq!(cancel_notes(&o), (1, 0), "{:?}", o.rejected_rows());
    assert_eq!(end_causes(&o), [("cancelled".to_owned(), false)]);
    assert_eq!(in_link(&o, 0), Vec::<u64>::new());
    assert_eq!(o.spy.log().len(), calls);
    assert!(weak.iter().all(|w| w.strong_count() == 0));
}

#[test]
fn i148_d1_a_provider_stop_queued_before_a_loss_cancels_as_without_it() {
    // D1 (Neon M5): the Run's end (`Provider::stop`) is queued before the loss is published: its halt cancels the begun booking and an unread one by Provider::stop, once, with no second note at the shutdown.
    for state in [Some(Begun::Uploading), Some(Begun::Held), None] {
        let (mut o, weak) = match state {
            Some(state) => begun(state, 1),
            None => {
                let mut o = own(small(380_000_000), &[1], &[LEN]);
                o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
                let weak = weaks(&o);
                (o, weak)
            }
        };
        let now = o.core.now();
        super::super::test_support::end_streams(&o.core, now, false, false);
        lose(&o);
        let calls = o.spy.log().len();
        o.pass_all();
        o.pass_all();
        finish(&mut o);
        assert_eq!(cancel_notes(&o), (0, 1), "{state:?}: {:?}", o.rejected_rows());
        let rows = if state.is_some() { vec![("cancelled".to_owned(), false)] } else { Vec::new() };
        assert_eq!(end_causes(&o), rows, "{state:?}");
        assert_eq!(in_link(&o, 0), Vec::<u64>::new(), "{state:?}");
        assert_eq!(o.spy.log().len(), calls, "{state:?}");
        assert!(weak.iter().all(|w| w.strong_count() == 0), "{state:?}");
    }
}

#[test]
fn i148_d2_a_stop_received_after_the_loss_cancels_nothing_in_the_list_and_records_nothing() {
    // D2: the loss is published, then a Stop is received (past `Control::run`'s check): it is dropped as `run` drops an action after a loss: no halt queued, no payload released, no ledger change, no
    // `tx_stop_applied`. The begun booking is `lost` and, with the booking unread on the other stream, reported by Provider::stop at the shutdown, never by Stop.
    let mut o = own(small(380_000_000), &[1, 1], &[LEN, LEN + 16]);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let mut weak = weaks(&o);
    o.owners[0].pass();
    assert_eq!(o.phase(0), Phase::Uploading);
    o.book(2, 1, LEN + 16, ahead(&o, 1, 10_000), LatePolicy::DropAndFlag);
    weak.extend(weaks(&o));
    lose(&o);
    let items = |o: &Own| -> Vec<usize> { [(Dir::Rx, 0)].into_iter().map(|(dir, k)| lock(&o.core.streams).lines.line(stream_key(dir, k)).map_or(0, |line| line.items.len())).collect() };
    let before = items(&o);
    o.stop(3, 0);
    o.stop(4, 1);
    let node = o.core.id.clone();
    o.control.lock().unwrap().book(ezsdr_kernel::module_api::Dispatched::new(ActionId(5), Action::Stop { target: Some(target_of(&node)) }, Some(node)));
    assert_eq!(items(&o), before, "no Stop item was added to a line");
    for k in 0..2 {
        assert!(!lock(&o.core.streams).stream(stream_key(Dir::Tx, k)).book.list.halted(), "stream {k}: no halt was queued after the loss");
    }
    assert!(weak.iter().all(|w| w.strong_count() > 0), "the Stop released nothing");
    assert!(lock(&o.core.streams).replay.holds(0) && lock(&o.core.streams).replay.holds(1), "the ledger is as the loss left it");
    assert_eq!(lock(&o.core.rec).stats.get("tx_stops_applied").copied().unwrap_or(0), 0, "no Stop was applied");
    o.pass_all();
    finish(&mut o);
    assert_eq!(cancel_notes(&o), (0, 2), "{:?}", o.rejected_rows());
    assert_eq!(end_causes(&o), [("lost".to_owned(), false)]);
    assert_eq!((in_link(&o, 0), in_link(&o, 1)), (Vec::new(), Vec::new()));
    assert!(weak.iter().all(|w| w.strong_count() == 0));
}

#[test]
fn i148_d3_a_lost_configure_leaves_the_booking_to_be_reported() {
    // D3 (Sol M3, Neon M3): the first configure of a staged generation answers lost after `begin` took the booking from the list: it is put back, so a Stop queued before reports it by Stop, and without a Stop the
    // shutdown reports it by Provider::stop; its queue entry goes either way.
    use ezsdr_kernel::module_api::{Dispatched, UpdateClass};
    for stop in [true, false] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let action =
            Action::UpdateParameter { target: target_of(&o.core.id), key: Key::parse("radio.tx.c0.frequency_hz").unwrap(), value: Value::num(2.3e9).unwrap(), class: UpdateClass::Cold, at: None };
        o.control.lock().unwrap().book(Dispatched::new(ActionId(10), action, Some(o.core.id.clone())));
        o.spy.lose_after("apply", 0);
        let f = o.floor(0, LEN);
        o.book(1, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
        let weak = weaks(&o);
        if stop {
            let (control, stop) = (o.control.clone(), o.stop_action(2, 0));
            o.spy.on_call("apply", move || control.lock().unwrap().book(stop));
        }
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Lost, "stop {stop}");
        let calls = o.spy.log().len();
        o.pass_all();
        finish(&mut o);
        assert_eq!(cancel_notes(&o), if stop { (1, 0) } else { (0, 1) }, "stop {stop}: {:?}", o.rejected_rows());
        assert_eq!(in_link(&o, 0), Vec::<u64>::new(), "stop {stop}");
        assert_eq!(o.spy.log().len(), calls, "stop {stop}");
        assert!(weak.iter().all(|w| w.strong_count() == 0), "stop {stop}");
    }
}

#[test]
fn i148_r8_no_booking_is_reported_twice() {
    // R8: after the lost passes repeat (before the shutdown) and the shutdown, a booking is reported once: the notes are as many as the bookings, whatever the path that reported it.
    for (name, stop, notes) in [("a begun booking, no Stop", false, 1usize), ("a Stop before the loss", true, 1)] {
        let (mut o, _weak) = begun(Begun::Held, 1);
        if stop {
            o.stop(2, 0);
        }
        lose(&o);
        for _ in 0..5 {
            o.pass_all();
        }
        finish(&mut o);
        let (by_stop, by_provider) = cancel_notes(&o);
        assert_eq!(by_stop + by_provider, notes, "{name}: {:?}", o.rejected_rows());
        assert_eq!(replay_rows(&o, "end").len(), 1, "{name}: one end row");
    }
}

/// A booking of stream 0 with a port of the radio unusable (another stream's: the radio-wide refusal of UR-39).
fn with_unusable_port(o: &Own) {
    lock(o.core.replay_block(0)).set_unusable((crate::device::Dir::Tx, 7), Some((3, super::block::Why::Stop)));
}

fn unusable_rejections(o: &Own) -> usize {
    o.rejected_rows().iter().filter(|row| row["reason"].as_str().is_some_and(|reason| reason.contains("did not confirm its stop"))).count()
}

#[test]
fn i148_m1_a_loss_published_after_the_turn_began_owns_a_booking_the_unusable_port_would_refuse() {
    // Astra M1: the loss lands after the owner's turn passed its loss check (at its first read of the list). `begin` then finds an unusable port: the refusal is not made, the booking stays in the list for the loss,
    // and the shutdown reports it by Provider::stop; no refusal, no `cancelled` end rows.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    with_unusable_port(&o);
    o.book(1, 0, LEN, ahead(&o, 0, 10_000), LatePolicy::DropAndFlag);
    let weak = weaks(&o);
    let core = o.core.clone();
    super::super::test_support::on_next_lock(&o.core.streams, move || core.device_lost(None, "the device was lost after the turn's loss check"));
    o.owners[0].pass();
    assert_eq!((unusable_rejections(&o), end_causes(&o).len()), (0, 0), "{:?}", o.rejected_rows());
    assert!(o.events(kinds::COMMAND_REJECTED).is_empty());
    o.pass_all();
    finish(&mut o);
    assert_eq!(cancel_notes(&o), (0, 1), "{:?}", o.rejected_rows());
    assert!(end_causes(&o).is_empty(), "nothing was begun");
    assert_eq!(in_link(&o, 0), Vec::<u64>::new());
    assert!(weak.iter().all(|w| w.strong_count() == 0));
}

#[test]
fn i148_m1_a_halt_or_a_loss_after_the_time_read_owns_a_held_booking_the_unusable_port_would_refuse() {
    // Astra M1 (held): the owner read the time at the issue edge, then a Stop is queued (or the loss published) before the refusal: the refusal is not made. A Stop cancels the held booking by Stop (rows
    // `cancelled`); the loss leaves it `lost` and reported by Provider::stop.
    for stop in [true, false] {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let at = ahead(&o, 0, 10_000);
        o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
        let weak = weaks(&o);
        let (_, due) = edge(&o, 0, at);
        o.drive(due - 1);
        assert_eq!(o.phase(0), Phase::Held);
        with_unusable_port(&o);
        o.advance_to(due + 1);
        let (core, control, action) = (o.core.clone(), o.control.clone(), o.stop_action(2, 0));
        super::super::test_support::on_next_lock(&o.core.streams, move || {
            if stop {
                control.lock().unwrap().book(action);
            } else {
                core.device_lost(None, "the device was lost after the time read");
            }
        });
        assert!(matches!(o.owners[0].issue_edge(), Ok(false)), "stop {stop}");
        assert_eq!((unusable_rejections(&o), end_causes(&o).len()), (0, 0), "stop {stop}: {:?}", o.rejected_rows());
        o.pass_all();
        finish(&mut o);
        assert_eq!(cancel_notes(&o), if stop { (1, 0) } else { (0, 1) }, "stop {stop}: {:?}", o.rejected_rows());
        assert_eq!(end_causes(&o), [(if stop { "cancelled" } else { "lost" }.to_owned(), false)], "stop {stop}");
        assert_eq!(in_link(&o, 0), Vec::<u64>::new(), "stop {stop}");
        assert!(weak.iter().all(|w| w.strong_count() == 0), "stop {stop}");
    }
}

/// Runs `f` before the `n`th lock of the streams from now on (the first when `n` is 1).
fn on_streams_lock_n(core: &Arc<Core>, n: usize, f: impl FnOnce() + 'static) {
    if n <= 1 {
        super::super::test_support::on_next_lock(&core.streams, f);
    } else {
        let again = core.clone();
        super::super::test_support::on_next_lock(&core.streams, move || on_streams_lock_n(&again, n - 1, f));
    }
}

#[derive(Clone, Copy, Debug)]
enum Gap {
    Begin,
    IssueEdge,
    DropLate,
}

/// A refusal's streams changes are one section with its check for a halt or a loss (Neon M1): a Stop (past the booking's due instant) or the loss lands before each of the first locks of the streams the refusal takes
/// (whichever is its check and whichever its `give_back`), and the outcome is always one of the two orders: the halt or the loss first (no refusal, the halt's or the shutdown's report), or the refusal first (the
/// booking left the ledger before the Stop, so the Stop radiates nothing).
fn gap_case(gap: Gap, stop: bool, n: usize) {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, if matches!(gap, Gap::DropLate) { LatePolicy::DropAndFlag } else { LatePolicy::SendAsapAndFlag });
    let (_, due) = edge(&o, 0, at);
    let what = format!("{gap:?}, stop {stop}, lock {n}");
    match gap {
        Gap::Begin => {
            with_unusable_port(&o);
            o.owners[0].read_list();
            o.advance_to(due + 1);
        }
        Gap::IssueEdge | Gap::DropLate => {
            o.drive(due - 1);
            assert_eq!(o.phase(0), Phase::Held, "{what}");
            if matches!(gap, Gap::IssueEdge) {
                with_unusable_port(&o);
                o.advance_to(due + 1);
            } else {
                o.advance_to(due + 6_000_000 / 5);
            }
        }
    }
    let (core, control, action) = (o.core.clone(), o.control.clone(), o.stop_action(2, 0));
    on_streams_lock_n(&o.core, n, move || {
        if stop {
            control.lock().unwrap().book(action);
        } else {
            core.device_lost(None, "the device was lost in the refusal's gap");
        }
    });
    let _ = match gap {
        Gap::Begin => o.owners[0].begin(),
        _ => o.owners[0].issue_edge(),
    };
    // The hook may not have fired (fewer locks): fire it now, after the refusal.
    let _ = lock(&o.core.streams);
    let _ = lock(&o.core.streams);
    let _ = lock(&o.core.streams);
    o.pass_all();
    finish(&mut o);
    let refused = if matches!(gap, Gap::DropLate) { o.rejected_rows().iter().filter(|row| row["reason"].as_str().is_some_and(|r| r.contains("late policy"))).count() } else { unusable_rejections(&o) };
    let (by_stop, by_provider) = cancel_notes(&o);
    let radiating = lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).replay_stop.is_some();
    if stop {
        assert_eq!(refused + by_stop, 1, "{what}: reported once: {:?}", o.rejected_rows());
        assert!(!(refused > 0 && radiating), "{what}: a refused booking left a radiating Stop bound");
    } else if refused > 0 {
        assert_eq!((by_provider, end_causes(&o).iter().all(|(cause, _)| cause == "cancelled")), (0, true), "{what}: {:?}", end_causes(&o));
    } else {
        assert_eq!((by_provider, end_causes(&o).iter().all(|(cause, _)| cause == "lost")), (1, true), "{what}: {:?} {:?}", o.rejected_rows(), end_causes(&o));
    }
}

#[test]
fn i148_m7_a_refusal_is_one_section_with_its_check_for_a_halt_or_a_loss() {
    for gap in [Gap::Begin, Gap::IssueEdge, Gap::DropLate] {
        for stop in [true, false] {
            for n in 1..=4 {
                gap_case(gap, stop, n);
            }
        }
    }
}

// ---------------------------------------------------------------- 8c-3 Q10: a detached owner's end is written by whoever takes the closing state first (3a: the owner side)

/// The lease plays the spy was handed (the zero plays are EOB and left out), oldest first: (port, samples, `at`).
fn spy_leases(o: &Own) -> Vec<(usize, u64, Option<i64>)> {
    let field = |line: &str, name: &str| line.split(' ').find_map(|part| part.strip_prefix(name)).map(str::to_owned).unwrap();
    o.lines("replay_play")
        .iter()
        .filter(|line| field(line, "eob=") == "false")
        .map(|line| {
            (field(line, "port=").parse().unwrap(), field(line, "num=").parse().unwrap(), field(line, "at=").strip_prefix("Some(").and_then(|t| t.strip_suffix(')')).map(|t| t.parse().unwrap()))
        })
        .collect()
}

/// What the live record holds of the closing: the `replay` rows, the burst records and the two counters (not the copy the Manifest takes at the seal).
type Snap = (Vec<serde_json::Value>, Vec<serde_json::Value>, i64, i64);

fn snap(o: &Own) -> Snap {
    let rec = lock(&o.core.rec);
    (rec.replay.to_vec(), rec.bursts.to_vec(), rec.stats.get("tx_bursts").copied().unwrap_or(0), rec.stats.get("tx_samples").copied().unwrap_or(0))
}

fn claimed(o: &Own, k: usize) -> Option<bool> {
    lock(o.core.replay_block(o.device_of(k))).closing_claimed(k)
}

/// A one-port repeat issued at its floor: the root ticks its first command starts at, its samples and nominal span, from the spy's log of the plays the device was handed.
fn issued_spied(o: &mut Own) -> (i64, u64, i64) {
    issued_floor(o, LEN);
    let leases: Vec<_> = spy_leases(o).into_iter().filter(|lease| lease.0 == 0).collect();
    assert_eq!(leases.len(), 2, "port 0's head and first continuation: {leases:?}");
    let (start, num) = (leases[0].2.expect("the head is timed"), leases[0].1);
    (start, num, num as i64 * o.clocks[0].n)
}

/// Holds the owner of stream 0 inside the next play it makes on the spy (the leaf, after admission); returns its thread and the gate.
fn hold_owner_in_play(o: &mut Own) -> (std::thread::JoinHandle<ReplayTx>, super::super::test_support::Gate) {
    let gate = o.spy.stop_before("replay_play");
    let mut owner = o.owners.remove(0);
    let worker = std::thread::spawn(move || {
        owner.pass();
        owner
    });
    gate.wait();
    (worker, gate)
}

#[test]
fn q10d_02_no_lease_after_the_claim_and_a_waking_owner_writes_nothing() {
    // D6 and the claim-aware writers: the stop claims (no loss) while the owner is inside an admitted refill. The held play counts (`end_tick` its end); its answer, `record_lease`, the next `observe` and the
    // refill that falls due after the claim change nothing in the live record; no lease play reaches the leaf after the claim (a zero play and a STOP may); the cause stays what the claim wrote, a loss published later too.
    for ports in [1usize, 2] {
        let what = format!("{ports} port(s)");
        let mut o = own(small(380_000_000), &[ports], &[LEN]);
        let (start, num, span) = issued_spied(&mut o);
        let (e0, e1, e2) = (start + span, start + 2 * span, start + 3 * span);
        let handed = spy_leases(&o).len();
        o.advance_to(e0);
        let (worker, gate) = hold_owner_in_play(&mut o);
        close(&o.core, 0, 0, By::Stop { lost: false, halted: false });
        assert_eq!(spy_leases(&o).len(), handed + 1, "{what}: the owner is inside the refill of port 0");
        let written = snap(&o);
        let end = replay_rows(&o, "end");
        assert_eq!(end.len(), ports, "{what}: one end row per port: {:?}", written.0);
        assert!(end.iter().all(|row| row["cause"] == "stop" && row["radiated"] == true && row["end_kind"] == "expected"), "{what}: {end:?}");
        assert_eq!(end[0]["end_tick"].as_i64(), Some(e2), "{what}: the admitted refill counts to its nominal end");
        if ports == 2 {
            assert_eq!(end[1]["end_tick"].as_i64(), Some(e1), "{what}: port 1 had not been handed its refill");
        }
        assert_eq!(written.1.len(), 1, "{what}: one burst record");
        assert_eq!(written.1[0]["samples"].as_i64(), Some(3 * num as i64), "{what}: the record counts the admitted refill once, whatever the ports");
        assert_eq!(written.3, 3 * num as i64, "{what}: tx_samples");
        assert_eq!(claimed(&o, 0), Some(true), "{what}: the slot is a claimed tombstone");
        gate.release();
        o.owners.insert(0, worker.join().unwrap());
        assert_eq!(snap(&o), written, "{what}: the answer of the held play, its record_lease and the pass's observe wrote nothing");
        // The next refill falls due after the claim.
        o.advance_to(e1);
        o.pass_all();
        assert_eq!(spy_leases(&o).len(), handed + 1, "{what}: no lease play reaches the leaf after the claim: {:?}", spy_leases(&o));
        settle_all(&mut o);
        assert_eq!(o.phase(0), Phase::Idle, "{what}");
        assert_eq!(snap(&o), written, "{what}: the settlement wrote nothing");
        assert_eq!(spy_leases(&o).len(), handed + 1, "{what}");
        assert!(o.rejected_rows().iter().all(|row| row["kind"] != "tx_burst"), "{what}: a claimed refill is no COMMAND_REJECTED: {:?}", o.rejected_rows());
        lose(&o);
        o.pass_all();
        assert_eq!(snap(&o), written, "{what}: a loss published later changes nothing");
        assert_eq!(claimed(&o, 0), Some(true), "{what}");
    }
    // The stop claims, no loss, while the owner uploads: the owner goes on to its own end and writes no `upload` row, is refused its first play (nothing reaches the leaf, nothing is rejected) and ends idle.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let captured = close_inside(&o, "replay_send", false, false);
    for _ in 0..200 {
        if captured.lock().unwrap().is_some() {
            break;
        }
        o.pass_all();
        o.advance_ns(100_000);
    }
    let written = captured.lock().unwrap().take().expect("the hook ran");
    assert_eq!(written.0.iter().map(|row| (row["row"].as_str(), row["cause"].as_str())).collect::<Vec<_>>(), [(Some("end"), Some("cancelled"))], "{:?}", written.0);
    let (_, due) = edge(&o, 0, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    settle_all(&mut o);
    assert_eq!(o.phase(0), Phase::Idle);
    assert_eq!((snap(&o), spy_leases(&o).len(), claimed(&o, 0)), (written, 0, Some(true)), "a claimed upload writes no upload row, and no play reaches the leaf");
    assert!(o.events(kinds::COMMAND_REJECTED).is_empty() && o.rejected_rows().iter().all(|row| row["kind"] != "tx_burst"), "{:?}", o.rejected_rows());
}

/// The refill due at the end of the first command, in the one-port rig: the owner stands at that instant with a log of the two commands it was handed.
fn due_refill() -> (Own, i64, u64, i64) {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let (start, num, span) = issued_spied(&mut o);
    o.advance_to(start + span);
    (o, start, num, span)
}

/// Asserts the one `end` row and burst record `snap` holds: `cause`, an `expected` end at `end_tick`, and a record of `samples`.
fn assert_closed(what: &str, snap: &Snap, cause: &str, end_tick: i64, samples: i64) {
    let end: Vec<_> = snap.0.iter().filter(|row| row["row"] == "end").collect();
    assert_eq!(end.len(), 1, "{what}: {:?}", snap.0);
    assert_eq!((end[0]["cause"].as_str(), end[0]["end_kind"].as_str(), end[0]["radiated"].as_bool()), (Some(cause), Some("expected"), Some(true)), "{what}: {end:?}");
    assert_eq!(end[0]["end_tick"].as_i64(), Some(end_tick), "{what}");
    assert_eq!(snap.1.len(), 1, "{what}: one burst record: {:?}", snap.1);
    assert_eq!(snap.1[0]["samples"].as_i64(), Some(samples), "{what}");
}

#[test]
fn q10d_03_an_admitted_play_counts_and_a_refused_one_does_not() {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    let lost_stop = |core: &Arc<Core>, cap: &Arc<Mutex<Option<Snap>>>| {
        core.device_lost(None, "test: the device was lost");
        close(core, 0, 0, By::Stop { lost: true, halted: false });
        *cap.lock().unwrap() = Some({
            let rec = lock(&core.rec);
            (rec.replay.to_vec(), rec.bursts.to_vec(), rec.stats.get("tx_bursts").copied().unwrap_or(0), rec.stats.get("tx_samples").copied().unwrap_or(0))
        });
    };
    // (i) The play was admitted (the spy's hook runs in the leaf) and answers lost: it counts, to its nominal end.
    {
        let (mut o, start, num, span) = due_refill();
        let cap: Arc<Mutex<Option<Snap>>> = Arc::new(Mutex::new(None));
        let (core, c) = (o.core.clone(), cap.clone());
        o.spy.lose_after("replay_play", 0);
        o.spy.on_call("replay_play", move || lost_stop(&core, &c));
        o.pass_all();
        let written = cap.lock().unwrap().take().expect("the hook ran");
        assert_closed("(i) admitted", &written, "lost", start + 3 * span, 3 * num as i64);
        assert_eq!(snap(&o), written, "(i): the owner's own end wrote nothing more");
    }
    // (ii) A loss published in the `replay_call_checked` probe of the refill, and closed there: the call is refused before admission, never marked, never counted.
    // (iii) The same in the `replay_play` probe, before even the loss check.
    for in_play_probe in [false, true] {
        let what = if in_play_probe { "(iii) replay_play probe" } else { "(ii) replay_call_checked probe" };
        let (mut o, start, num, span) = due_refill();
        let handed = spy_leases(&o).len();
        let cap: Arc<Mutex<Option<Snap>>> = Arc::new(Mutex::new(None));
        let armed = Arc::new(AtomicBool::new(false));
        let (core, c) = (o.core.clone(), cap.clone());
        let fire = move || lost_stop(&core, &c);
        if in_play_probe {
            super::super::test_support::probe(&o.core, "replay_play", move |_| fire());
        } else {
            let a = armed.clone();
            super::super::test_support::probe(&o.core, "replay_play", move |_| a.store(true, SeqCst));
            super::super::test_support::probe(&o.core, "replay_call_checked", move |_| {
                if armed.swap(false, SeqCst) {
                    fire();
                }
            });
        }
        o.pass_all();
        let written = cap.lock().unwrap().take().expect("the probe ran");
        assert_closed(what, &written, "lost", start + 2 * span, 2 * num as i64);
        assert_eq!(spy_leases(&o).len(), handed, "{what}: the refused play never reached the leaf");
        assert_eq!(snap(&o), written, "{what}: the owner's own end wrote nothing more");
    }
    // (iv) A refusal by the leaf after admission (not lost, nothing sent): the owner ends the repeat as starved; the mark is cleared, so the close that follows counts the previous command only.
    {
        let (mut o, start, num, span) = due_refill();
        o.spy.fail_unreached_after("replay_play", 0);
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Settling);
        close(&o.core, 0, 0, By::Stop { lost: false, halted: false });
        let written = snap(&o);
        assert_closed("(iv) leaf refusal", &written, "starved", start + 2 * span, 2 * num as i64);
        settle_all(&mut o);
        assert_eq!(snap(&o), written, "(iv): the settlement wrote nothing");
    }
    // (v) The leaf's own loss check after the mark (`rp2b_md09`'s `LeafCheck`): the owner is answered first, `lost` with `reached: false`; the mark is cleared, and nothing is counted for the play.
    {
        let mut o = two_devices();
        let at = o.floor(0, LEN).floor.k;
        book_at_floor(&mut o, 1, 0, at);
        refuse_play(&o, 0, 3, Refusal::LeafCheck);
        let (_, due) = edge(&o, 0, at);
        o.drive(due + o.core.ticks(2 * IDLE_NS));
        let (e0, e1) = (o.owners[0].ports()[0].accepted[0].end, o.owners[0].ports()[0].accepted[1].end);
        o.advance_to(e0 - 1);
        o.pass_all();
        o.advance_ns(2_000_000);
        o.pass_all();
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Lost);
        let written = snap(&o);
        let end = replay_rows(&o, "end");
        assert_eq!((end.len(), end[0]["end_tick"].as_i64()), (1, Some(e1)), "(v): {end:?}");
        close(&o.core, 0, 0, By::Stop { lost: true, halted: false });
        assert_eq!(snap(&o), written, "(v): a later close writes nothing");
    }
}

#[test]
fn q10d_13_the_stop_s_tombstone_outlives_a_late_owner() {
    // The claimed slot stays for the Run: a late owner's own end does not delete it (`enter_lost` or `finish_settle`), a second close writes nothing, no lease play follows, and a booking that arrives is not begun.
    for lost_end in [false, true] {
        let what = if lost_end { "enter_lost" } else { "finish_settle" };
        let (mut o, _start, _num, span) = due_refill();
        let handed = spy_leases(&o).len();
        let (worker, gate) = hold_owner_in_play(&mut o);
        close(&o.core, 0, 0, By::Stop { lost: false, halted: false });
        assert_eq!(claimed(&o, 0), Some(true), "{what}: the claim leaves a tombstone");
        let written = snap(&o);
        gate.release();
        o.owners.insert(0, worker.join().unwrap());
        if lost_end {
            lose(&o);
            o.pass_all();
            assert_eq!(o.phase(0), Phase::Lost, "{what}");
        } else {
            o.advance_ns(o.core.ns(span));
            o.pass_all();
            settle_all(&mut o);
            assert_eq!(o.phase(0), Phase::Idle, "{what}");
        }
        assert_eq!(claimed(&o, 0), Some(true), "{what}: the late owner's own end left the tombstone");
        assert_eq!(snap(&o), written, "{what}: the late owner's end wrote nothing");
        close(&o.core, 0, 0, By::Stop { lost: true, halted: false });
        assert_eq!(snap(&o), written, "{what}: a second close writes nothing");
        assert_eq!(spy_leases(&o).len(), handed + 1, "{what}: no lease play reached the leaf after the claim");
        if !lost_end {
            // A booking that arrives now (after a Stop ended the first repeat's span in the ledger) is not begun: it stays in the list for the shutdown (UR-26).
            o.stop(6, 0);
            o.pass_all();
            let applies = o.spy.count("apply");
            o.advance_ns(o.core.ns(2 * span));
            // With a cold parameter change booked beside it: the owner makes no `apply` call (the configure would reach the device after the claim) and refuses nothing.
            {
                use ezsdr_kernel::module_api::{Dispatched, UpdateClass};
                let action = Action::UpdateParameter {
                    target: target_of(&o.core.id),
                    key: Key::parse("radio.tx.c0.frequency_hz").unwrap(),
                    value: Value::num(2.3e9).unwrap(),
                    class: UpdateClass::Cold,
                    at: None,
                };
                o.control.lock().unwrap().book(Dispatched::new(ActionId(11), action, Some(o.core.id.clone())));
            }
            rebook(&mut o, 7, 0, LEN);
            for _ in 0..3 {
                o.pass_all();
                o.advance_ns(1_000_000);
            }
            assert_eq!(o.phase(0), Phase::Idle, "{what}: the booking was not begun: {:?}", o.rejected_rows());
            assert_eq!(lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.held.len(), 1, "{what}: it stays in the list");
            assert_eq!(claimed(&o, 0), Some(true), "{what}: no slot over the tombstone");
            assert_eq!(snap(&o), written, "{what}: nothing written for it");
            assert_eq!(o.spy.count("apply"), applies, "{what}: no configure reached the device after the claim");
            assert!(o.events(kinds::COMMAND_REJECTED).is_empty() && o.rejected_rows().iter().all(|row| row["kind"] != "tx_burst"), "{what}: nothing refused: {:?}", o.rejected_rows());
        }
    }
}

// ---- the equivalence sweep: a close by the stop at every device call matches the in-time loss at that call

/// A rig of the sweep: `ports` ports of one stream at `n` root ticks per sample, repeats of `len` samples.
#[derive(Clone, Copy)]
struct Sweep {
    ports: usize,
    n: u64,
    len: usize,
}

impl Sweep {
    fn rig(self) -> Own {
        own_n(small(380_000_000), &[self.ports], &[self.len], self.n)
    }
}

/// Drives a rig through a booking, its issue, three refills and a Stop with its settlement, whatever a loss does to it on the way; returns the spy's call counts at the moment the Stop was booked.
fn run_scenario(o: &mut Own, sweep: Sweep) -> BTreeMap<&'static str, usize> {
    let f = o.floor(0, sweep.len);
    o.book(1, 0, sweep.len, f.floor.k, LatePolicy::DropAndFlag);
    let (start, due) = edge(o, 0, f.floor.k);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    for _ in 0..3 {
        // The next refill falls due when the command before the last one handed to port 0 ends.
        let leases: Vec<_> = spy_leases(o).into_iter().filter(|lease| lease.0 == 0).collect();
        if leases.len() < 2 {
            break;
        }
        let due = start + leases[..leases.len() - 1].iter().map(|lease| lease.1 as i64).sum::<i64>() * sweep.n as i64;
        if due > o.dev() {
            o.advance_to(due);
        }
        o.pass_all();
    }
    let marks = o.spy.seen_counts();
    o.stop(9, 0);
    let until = o.dev() + 300 * MS;
    while o.dev() < until && o.owners.iter().any(|owner| !matches!(owner.phase(), Phase::Idle | Phase::Lost)) {
        o.pass_all();
        o.advance_ns(1_000_000);
    }
    marks
}

/// A `Snap` without what two rigs measure differently by a tick (the Fake's link wait is not bit-reproducible): the times of the rows and the records, which `assert_pinned` checks against each rig's own plays.
fn shape(snap: &Snap) -> (Vec<serde_json::Value>, Vec<Option<i64>>, i64, i64) {
    const TIMES: [&str; 9] = ["started_at_tick", "finished_at_tick", "issued_at_tick", "hold_ns", "confirmed_until", "at", "end_tick", "error_tick", "since_last_refill_ns"];
    let rows = snap.0.iter().cloned().map(|mut row| {
        TIMES.iter().for_each(|key| {
            row.as_object_mut().unwrap().remove(*key);
        });
        row
    });
    (rows.collect(), snap.1.iter().map(|record| record["samples"].as_i64()).collect(), snap.2, snap.3)
}

/// The `end_tick` of every `end` row matches the other rig's within a tick (the shape drops it).
fn assert_end_ticks_within_one(what: &str, x: &Snap, y: &Snap) {
    let ticks = |snap: &Snap| snap.0.iter().filter(|row| row["row"] == "end").map(|row| row["end_tick"].as_i64()).collect::<Vec<_>>();
    let (x, y) = (ticks(x), ticks(y));
    assert_eq!(x.len(), y.len(), "{what}");
    for (a, b) in x.iter().zip(&y) {
        assert!(matches!((a, b), (None, None)) || a.zip(*b).is_some_and(|(a, b)| (a - b).abs() <= 1), "{what}: end_tick {a:?} vs {b:?}");
    }
}

/// What a loss at one call must have written, from the plays the leaf saw (the spy's log) and the rig's clock alone: the `issue` rows of the ports that were handed a command, an `end` row per port
/// (`radiated` where it was handed one, `expected` to the end of the last), one record of the longest port's samples when every port radiated, and none otherwise.
fn assert_pinned(what: &str, o: &Own, written: &Snap, sweep: Sweep) {
    let leases = spy_leases(o);
    let per_port: Vec<(u64, i64)> = (0..sweep.ports).map(|p| leases.iter().filter(|l| l.0 == p).fold((0, 0), |(c, sum), l| (c + 1, sum + l.1 as i64))).collect();
    let rows = |kind: &str| written.0.iter().filter(|row| row["row"] == kind).collect::<Vec<_>>();
    let n = sweep.n as i64;
    let Some(start) = leases.iter().find_map(|l| l.2) else {
        assert!(rows("issue").is_empty() && written.1.is_empty(), "{what}: nothing was handed over: {:?}", written.0);
        let end = rows("end");
        assert!(end.is_empty() || end.len() == sweep.ports, "{what}: no end row, or one per port: {:?}", written.0);
        assert!(end.iter().all(|row| row["cause"] == "lost" && row["radiated"] == false), "{what}: {:?}", written.0);
        return;
    };
    let issued: Vec<_> = rows("issue").iter().map(|row| row["port"].as_u64().unwrap() as usize).collect();
    assert_eq!(issued, (0..sweep.ports).filter(|&p| per_port[p].0 > 0).collect::<Vec<_>>(), "{what}: the issue rows: {:?}", written.0);
    let end = rows("end");
    assert_eq!(end.len(), sweep.ports, "{what}: one end row per port: {:?}", written.0);
    for (p, row) in end.iter().enumerate() {
        assert_eq!((row["cause"].as_str(), row["radiated"].as_bool()), (Some("lost"), Some(per_port[p].0 > 0)), "{what}: port {p}: {row}");
        if per_port[p].0 > 0 {
            assert_eq!((row["end_kind"].as_str(), row["end_tick"].as_i64()), (Some("expected"), Some(start + per_port[p].1 * n)), "{what}: port {p}: {row}");
        }
    }
    if per_port.iter().all(|port| port.0 > 0) {
        let samples = per_port.iter().map(|port| port.1).max().unwrap();
        assert_eq!(written.1.len(), 1, "{what}: one record: {:?}", written.1);
        assert_eq!((written.1[0]["samples"].as_i64(), written.2, written.3), (Some(samples), 1, samples), "{what}: the record and the counters");
    } else {
        assert!(written.1.is_empty(), "{what}: a partial issue makes no record: {:?}", written.1);
    }
}

/// Every device call of `sweep`'s scenario is lost once, two ways: the call answers lost (the in-time path), and, inside the call, the loss is published and the stop's close runs first, then the call answers
/// lost. Both leave the same rows, and the second leaves them exactly as the close wrote them whatever the owner does after.
fn sweep_every_call(sweep: Sweep) -> usize {
    use std::sync::Mutex;
    let mut dry = sweep.rig();
    let base = dry.spy.seen_counts();
    // The owners' calls: the ones made while they pass (a booking's own time reads are the test's), each with the state of the closing slot and the line guards the owner holds at it.
    type Seen = (&'static str, usize, usize, String);
    let calls: Arc<Mutex<Vec<Seen>>> = Arc::default();
    {
        let (calls, flag, counts, core) = (calls.clone(), dry.in_pass.clone(), Mutex::new(base.clone()), Arc::downgrade(&dry.core));
        dry.spy.on_each_call(move |name| {
            let mut counts = counts.lock().unwrap();
            let seen = counts.entry(name).or_default();
            if flag.load(std::sync::atomic::Ordering::SeqCst) {
                let signature = core.upgrade().and_then(|core| lock(core.replay_block(0)).closing.get(&0).map(|slot| slot.signature())).unwrap_or_default();
                calls.lock().unwrap().push((name, *seen, super::super::test_support::line_held(), signature));
            }
            *seen += 1;
        });
    }
    let stop_booked = run_scenario(&mut dry, sweep);
    // Calls of one name in one state of the slot are covered by the first and the last of them.
    let all = calls.lock().unwrap().clone();
    let key = |call: &Seen| (call.0, call.3.clone());
    let calls: Vec<_> = all
        .iter()
        .enumerate()
        .filter(|(i, call)| all.iter().position(|c| key(c) == key(call)) == Some(*i) || all.iter().rposition(|c| key(c) == key(call)) == Some(*i))
        .map(|(_, call)| call.clone())
        .collect();
    let mut swept = 0;
    for (name, abs, held, _) in calls {
        let (skip, what) = (abs - base.get(name).copied().unwrap_or(0), format!("{name} #{abs}"));
        let after_stop = abs >= stop_booked.get(name).copied().unwrap_or(0);
        // (a) The call answers lost.
        let mut a = sweep.rig();
        a.spy.lose_after(name, skip);
        run_scenario(&mut a, sweep);
        assert!(a.core.is_lost(), "{what}: the loss reached the owner");
        finish(&mut a);
        let in_time = snap(&a);
        // (b) The loss is published and the stop closes inside the call, which then answers lost. A drain's call holds its gate only, which the stop does not take: it runs on a thread of its own. A call made under
        // any other lock the stop needs (the block) would deadlock the join, which fails the test by hanging; `q10d_10` pins that no call holds the block.
        let mut b = sweep.rig();
        let captured: Arc<Mutex<Option<Snap>>> = Arc::new(Mutex::new(None));
        let (core, cap) = (b.core.clone(), captured.clone());
        b.spy.lose_after(name, skip);
        b.spy.on_call_after(name, skip, move || {
            let stop = move || {
                core.device_lost(None, "test: the device was lost");
                close(&core, 0, 0, By::Stop { lost: true, halted: false });
                let rec = lock(&core.rec);
                *cap.lock().unwrap() = Some((rec.replay.to_vec(), rec.bursts.to_vec(), rec.stats.get("tx_bursts").copied().unwrap_or(0), rec.stats.get("tx_samples").copied().unwrap_or(0)));
            };
            if held == 0 {
                stop();
            } else {
                std::thread::spawn(stop).join().unwrap();
            }
        });
        run_scenario(&mut b, sweep);
        finish(&mut b);
        let written = captured.lock().unwrap().take().unwrap_or_else(|| panic!("{what}: the hook ran"));
        assert_eq!(snap(&b), written, "{what}: the owner's later passes and shutdown wrote nothing after the close");
        assert_eq!(shape(&written), shape(&in_time), "{what}: the close matches the in-time loss");
        assert_end_ticks_within_one(&what, &written, &in_time);
        if after_stop {
            assert!(written.0.iter().filter(|row| row["row"] == "end").all(|row| row["cause"] == "lost"), "{what}: {:?}", written.0);
        } else {
            assert_pinned(&what, &a, &in_time, sweep);
            assert_pinned(&what, &b, &written, sweep);
        }
        swept += 1;
    }
    swept
}

#[test]
fn q10d_01_a_detached_close_matches_an_in_time_loss_at_every_call() {
    let swept = sweep_every_call(Sweep { ports: 1, n: 200, len: LEN });
    assert!(swept > 30, "the sweep covered the booking, upload, issue, refills and settlement: {swept} calls");
}

#[test]
fn q10d_01b_the_sweep_on_two_ports_at_200_ms_s_and_with_a_sub_period_waveform() {
    // The same equivalence where the issue is partial between the ports (two ports), where a sample is one root tick (n = 1) and where a period is over a second, so that a command is a part of it.
    for (sweep, what) in [(Sweep { ports: 2, n: 200, len: LEN }, "two ports"), (Sweep { ports: 1, n: 1, len: LEN }, "200 MS/s"), (Sweep { ports: 1, n: 200, len: 1_343_488 }, "sub-period")] {
        let swept = sweep_every_call(sweep);
        assert!(swept > 30, "{what}: {swept} calls");
    }
}

// ---- the loss and the close at the other transitions

/// The loss is published and the stop closes (`halted`: a halt was queued before the loss) inside the next call of `name`, whatever follows; what the live record held right then.
fn close_inside(o: &Own, name: &'static str, lost: bool, halted: bool) -> Arc<std::sync::Mutex<Option<Snap>>> {
    let captured: Arc<std::sync::Mutex<Option<Snap>>> = Arc::default();
    let (core, cap) = (o.core.clone(), captured.clone());
    o.spy.on_call(name, move || {
        if lost {
            core.device_lost(None, "test: the device was lost");
        }
        close(&core, 0, 0, By::Stop { lost, halted });
        let rec = lock(&core.rec);
        *cap.lock().unwrap() = Some((rec.replay.to_vec(), rec.bursts.to_vec(), rec.stats.get("tx_bursts").copied().unwrap_or(0), rec.stats.get("tx_samples").copied().unwrap_or(0)));
    });
    captured
}

#[test]
fn q10d_04_before_issue_and_halt_precedence() {
    // A booking begun and not issued radiated nothing: whoever closes it writes `radiated: false` rows (`lost`, or `cancelled` when a halt was queued before the loss), no `issue` row and no record, and the owner's own
    // end after it adds nothing. At an upload send, at the check of what landed and at the issue edge's time read.
    for (name, halted, cause) in [("replay_send", false, "lost"), ("replay_fullness", false, "lost"), ("time_now", false, "lost"), ("replay_send", true, "cancelled"), ("time_now", true, "cancelled")]
    {
        let what = format!("{name} halted={halted}");
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let at = ahead(&o, 0, 10_000);
        o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
        let (_, due) = edge(&o, 0, at);
        let captured = if name == "time_now" {
            o.drive(due - 1);
            let captured = close_inside(&o, name, true, halted);
            o.advance_to(due);
            captured
        } else {
            let captured = close_inside(&o, name, true, halted);
            for _ in 0..200 {
                if captured.lock().unwrap().is_some() {
                    break;
                }
                o.pass_all();
                o.advance_ns(100_000);
            }
            captured
        };
        o.pass_all();
        let written = captured.lock().unwrap().take().unwrap_or_else(|| panic!("{what}: the hook ran"));
        let end: Vec<_> = written.0.iter().filter(|row| row["row"] == "end").collect();
        assert_eq!(end.len(), 1, "{what}: {:?}", written.0);
        assert_eq!((end[0]["cause"].as_str(), end[0]["radiated"].as_bool()), (Some(cause), Some(false)), "{what}: {:?}", end[0]);
        assert!(written.0.iter().all(|row| row["row"] != "issue") && written.1.is_empty(), "{what}: no issue row and no record: {:?}", written.0);
        o.pass_all();
        finish(&mut o);
        assert_eq!(snap(&o), written, "{what}: the owner's own end wrote nothing after the close");
    }
}

/// A two-port rig with its repeat booked at its floor; the owner has not passed since. Returns the rig, the head's start tick and the nominal span of one command.
fn two_port_booked() -> (Own, i64, i64) {
    let mut o = own(small(380_000_000), &[2], &[LEN]);
    let f = o.floor(0, LEN);
    o.book(1, 0, LEN, f.floor.k, LatePolicy::DropAndFlag);
    let (start, due) = edge(&o, 0, f.floor.k);
    o.drive(due - 1);
    let num = replay::periods_per_command(LEN as u64, rate_of(&o, 0)) * LEN as u64;
    o.advance_to(due);
    let span = num as i64 * o.clocks[0].n;
    (o, start, span)
}

#[test]
fn q10d_05_a_detached_partial_issue_on_two_ports() {
    use std::sync::Mutex;
    let lease_plays = |spy: &ReplaySpy| spy.lines_of("replay_play").iter().filter(|line| line.contains("eob=false")).count();
    let ends = |snap: &Snap| snap.0.iter().filter(|row| row["row"] == "end").cloned().collect::<Vec<_>>();
    let issues = |snap: &Snap| snap.0.iter().filter(|row| row["row"] == "issue").map(|row| row["port"].as_u64().unwrap()).collect::<Vec<_>>();
    // (a) At port 1's head time read: port 0 was handed its head and port 1 nothing: the issue row of port 0 (the owner had not written it yet), both end rows, no record.
    {
        let (mut o, start, span) = two_port_booked();
        let spy = o.spy.clone();
        let captured: Arc<Mutex<Option<Snap>>> = Arc::default();
        let (core, cap) = (o.core.clone(), captured.clone());
        o.spy.on_call_after("time_now", 3, move || {
            assert_eq!(lease_plays(&spy), 1, "port 0's head was handed over and port 1's has not been");
            core.device_lost(None, "test: the device was lost");
            close(&core, 0, 0, By::Stop { lost: true, halted: false });
            let rec = lock(&core.rec);
            *cap.lock().unwrap() = Some((rec.replay.to_vec(), rec.bursts.to_vec(), rec.stats.get("tx_bursts").copied().unwrap_or(0), rec.stats.get("tx_samples").copied().unwrap_or(0)));
        });
        o.pass_all();
        let written = captured.lock().unwrap().take().expect("the hook ran");
        assert_eq!(issues(&written), [0], "(a) the issue row of the port that was handed a command, once: {:?}", written.0);
        let end = ends(&written);
        assert_eq!(
            end.iter().map(|row| (row["port"].as_u64(), row["radiated"].as_bool(), row["cause"].as_str())).collect::<Vec<_>>(),
            [(Some(0), Some(true), Some("lost")), (Some(1), Some(false), Some("lost"))],
            "(a) {end:?}"
        );
        assert_eq!(end[0]["end_tick"].as_i64(), Some(start + span), "(a) port 0 counts to the end of its head");
        assert!(written.1.is_empty(), "(a) a partial issue makes no record: {:?}", written.1);
        o.pass_all();
        assert_eq!(snap(&o), written, "(a) the owner's own end wrote nothing after the close");
    }
    // (b) Inside port 1's admitted head play: both ports radiated; the record counts the one command, not one per port.
    {
        let (mut o, start, span) = two_port_booked();
        let spy = o.spy.clone();
        let captured: Arc<Mutex<Option<Snap>>> = Arc::default();
        let (core, cap) = (o.core.clone(), captured.clone());
        o.spy.lose_after("replay_play", 1);
        o.spy.on_call_after("replay_play", 1, move || {
            assert_eq!(lease_plays(&spy), 2, "port 1's head is the call");
            core.device_lost(None, "test: the device was lost");
            close(&core, 0, 0, By::Stop { lost: true, halted: false });
            let rec = lock(&core.rec);
            *cap.lock().unwrap() = Some((rec.replay.to_vec(), rec.bursts.to_vec(), rec.stats.get("tx_bursts").copied().unwrap_or(0), rec.stats.get("tx_samples").copied().unwrap_or(0)));
        });
        o.pass_all();
        let written = captured.lock().unwrap().take().expect("the hook ran");
        assert_eq!(issues(&written), [0, 1], "(b) {:?}", written.0);
        let end = ends(&written);
        assert!(end.iter().all(|row| row["radiated"] == true && row["cause"] == "lost" && row["end_tick"].as_i64() == Some(start + span)), "(b) both ports count to the end of the head: {end:?}");
        assert_eq!(
            (written.1.len(), written.1.first().map(|record| record["samples"].as_i64())),
            (1, Some(Some(span / o.clocks[0].n))),
            "(b) the record counts one command's samples: {:?}",
            written.1
        );
        o.pass_all();
        assert_eq!(snap(&o), written, "(b) the owner's own end wrote nothing after the close");
    }
    // (c) The stop claims without a loss before port 1's head: the owner is refused the play, settles port 0 and refuses nothing.
    {
        let (mut o, start, span) = two_port_booked();
        let captured = {
            let spy = o.spy.clone();
            let captured: Arc<Mutex<Option<Snap>>> = Arc::default();
            let (core, cap) = (o.core.clone(), captured.clone());
            o.spy.on_call_after("time_now", 3, move || {
                assert_eq!(lease_plays(&spy), 1);
                close(&core, 0, 0, By::Stop { lost: false, halted: false });
                let rec = lock(&core.rec);
                *cap.lock().unwrap() = Some((rec.replay.to_vec(), rec.bursts.to_vec(), rec.stats.get("tx_bursts").copied().unwrap_or(0), rec.stats.get("tx_samples").copied().unwrap_or(0)));
            });
            captured
        };
        o.pass_all();
        let written = captured.lock().unwrap().take().expect("the hook ran");
        let end = ends(&written);
        assert_eq!(
            end.iter().map(|row| (row["port"].as_u64(), row["radiated"].as_bool(), row["cause"].as_str())).collect::<Vec<_>>(),
            [(Some(0), Some(true), Some("stop")), (Some(1), Some(false), Some("stop"))],
            "(c) {end:?}"
        );
        assert_eq!((end[0]["end_tick"].as_i64(), issues(&written)), (Some(start + span), vec![0]), "(c)");
        assert_eq!(o.phase(0), Phase::Settling, "(c) port 0 is settled");
        settle_all(&mut o);
        assert_eq!(o.phase(0), Phase::Idle, "(c)");
        assert_eq!(snap(&o), written, "(c) the settlement wrote nothing");
        assert_eq!((o.lease_plays().len(), stops_of(&o, 0) > 0, stops_of(&o, 1)), (1, true, 0), "(c) port 0's head was the only lease play; port 0 was STOPped, port 1 not");
        assert!(o.events(kinds::COMMAND_REJECTED).is_empty() && o.rejected_rows().iter().all(|row| row["kind"] != "tx_burst"), "(c) the claim is no refusal: {:?}", o.rejected_rows());
    }
}

/// The state is reached on two rigs. On one the device is lost and the owner passes; on the other it is lost, the stop closes first and the owner passes after. Both leave the same rows (the times apart, which the
/// two rigs measure a tick apart); the second leaves them exactly as the close wrote them. Returns what the close wrote.
fn two_ways(setup: impl Fn() -> Own) -> Snap {
    let mut a = setup();
    lose(&a);
    a.pass_all();
    finish(&mut a);
    let mut b = setup();
    lose(&b);
    close(&b.core, 0, 0, By::Stop { lost: true, halted: false });
    let written = snap(&b);
    b.pass_all();
    finish(&mut b);
    assert_eq!(snap(&b), written, "the owner's passes and shutdown wrote nothing after the close");
    assert_eq!(shape(&written), shape(&snap(&a)), "the close matches the in-time loss");
    written
}

/// As `two_ways` for a stop without a loss: on one rig the owner settles by itself, on the other the stop closes in the state first and the owner settles after.
fn two_ways_without_a_loss(setup: impl Fn() -> Own) -> Snap {
    let mut a = setup();
    settle_all_owner(&mut a, 0);
    assert_eq!(a.phase(0), Phase::Idle);
    finish(&mut a);
    let mut b = setup();
    close(&b.core, 0, 0, By::Stop { lost: false, halted: false });
    let written = snap(&b);
    settle_all_owner(&mut b, 0);
    finish(&mut b);
    assert_eq!(snap(&b), written, "the owner's settlement wrote nothing after the close");
    assert_eq!(shape(&written), shape(&snap(&a)), "the close matches the owner's own end");
    written
}

fn end_of(snap: &Snap, port: usize) -> serde_json::Value {
    snap.0.iter().find(|row| row["row"] == "end" && row["port"] == port).cloned().expect("an end row")
}

#[test]
fn q10d_06_a_detached_settlement_by_what_every_port_confirmed() {
    // A chain that ran dry before the Stop (rp2b_m8): the UNDERFLOW read in the settlement is the port's confirmation.
    let dry_in_settle = || {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        issued_floor(&mut o, LEN);
        o.advance_ns(3_000_000_000);
        o.spy.withhold_acks();
        o.stop(2, 0);
        o.pass_all();
        o.pass_all();
        assert!(matches!(o.owners[0].ports()[0].state, PortState::Closing { .. }), "{:?}", o.owners[0].ports()[0].state);
        o
    };
    let written = two_ways(dry_in_settle);
    assert_eq!(end_of(&written, 0)["end_kind"], "observed", "dry UNDERFLOW read in the settlement: {:?}", written.0);
    // The repeat ended on the device's side (the chain ran dry in `running`, a refill was made before): `starved`, with the time from the last refill's return.
    let starved_with = |withhold: bool| {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        issued_floor(&mut o, LEN);
        let end0 = accepted(&o, 0)[0].end;
        o.advance_to(end0);
        o.pass_all();
        let c3 = *accepted(&o, 0).last().unwrap();
        if withhold {
            o.spy.withhold_acks();
        }
        o.advance_to(c3.end + o.core.ticks(3_000_000_000));
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Settling, "{:?}", o.names());
        o
    };
    let written = two_ways(|| starved_with(true));
    assert_eq!(end_of(&written, 0)["end_kind"], "observed", "dry UNDERFLOW read in running: {:?}", written.0);
    let written = two_ways_without_a_loss(|| starved_with(false));
    let (end, o) = (end_of(&written, 0), starved_with(false));
    let c3 = *accepted(&o, 0).last().unwrap();
    let _ = o.fake.take_replay_unconfirmed();
    assert_eq!((end["cause"].as_str(), end["end_kind"].as_str()), (Some("starved"), Some("observed")), "{end}");
    assert_eq!(end["since_last_refill_ns"].as_i64(), Some(ns_of(&o, end["end_tick"].as_i64().unwrap() - c3.tick_after)), "from the last refill's return: {end}");
    // The STOP's own UNDERFLOW (rp2b_k14): the port is closing.
    let written = two_ways(|| closing_with_ack_withheld().0);
    assert_eq!(end_of(&written, 0)["end_kind"], "observed", "{:?}", written.0);
    // A Stop between the issue and `at`: nothing played yet, the ports are STOPped from `at`.
    let before_at = || {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        issued_floor(&mut o, LEN);
        o.stop(2, 0);
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Settling);
        o
    };
    let written = two_ways(before_at);
    assert_eq!((end_of(&written, 0)["cause"].as_str(), end_of(&written, 0)["end_kind"].as_str()), (Some("lost"), Some("expected")), "{:?}", written.0);
    // Two ports, one never confirms its STOP: both are `expected` (rp2b_k19), the confirmed one included.
    let unconfirmed = || {
        let mut o = own(fault_config(vec![FakeFault::ReplayDramUnderflowNth(0, 1, std::time::Duration::from_millis(50))]), &[2], &[LEN]);
        issued_floor(&mut o, LEN);
        let c2 = accepted(&o, 0)[1];
        o.spy.fail_always("replay_stop");
        o.advance_to(c2.start + o.core.ticks(100_000_000));
        o.pass_all();
        o.pass_all();
        assert_eq!(o.phase(0), Phase::Settling, "{:?}", o.names());
        o
    };
    let written = two_ways(unconfirmed);
    assert!((0..2).all(|port| end_of(&written, port)["end_kind"] == "expected"), "{:?}", written.0);
    // A late head the owner reads after a Stop (rp2b_k17): its error tick counts, and the record is counted from it.
    let late = || {
        let lead = own(small(380_000_000), &[1], &[LEN]).lead();
        let mut o = own(late_config(lead), &[1], &[LEN]);
        let start = issued_floor(&mut o, LEN);
        o.advance_to(start + o.core.ticks(100_000));
        o.spy.withhold_acks();
        o.stop(2, 0);
        o.pass_all();
        o.pass_all();
        assert_eq!(o.events(kinds::TIME_ERROR).len(), 1, "the late head was read in the settlement");
        o
    };
    let written = two_ways(late);
    assert!(end_of(&written, 0)["error_tick"].as_i64().is_some(), "{:?}", written.0);
    let (error_tick, record) = (end_of(&written, 0)["error_tick"].as_i64().unwrap(), &written.1[0]);
    let o = late();
    assert_eq!(record["target"]["ticks"].as_i64(), Some(o.clocks[0].at_or_after(error_tick)), "counted from the error sample: {record}");
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn q10d_07_two_devices_each_stream_closes_once() {
    // Stream 0 (device 0) is held in an admitted refill and closed by the stop; stream 1 (device 1) sees the loss. Each stream's rows come once, from its own device's block, and a close asked of the wrong block writes nothing.
    let mut o = two_devices();
    let at = o.floor(0, LEN).floor.k;
    book_at_floor(&mut o, 1, 0, at);
    book_at_floor(&mut o, 2, 1, at);
    let (start, due) = edge(&o, 0, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert!(o.phase(0) == Phase::Issued && o.phase(1) == Phase::Issued);
    let span = replay::periods_per_command(LEN as u64, rate_of(&o, 0)) as i64 * LEN as i64 * o.clocks[0].n;
    // The devices' clocks differ by a few ticks: the refill is due on both a moment after the first command ends.
    o.advance_to(start + span + o.core.ticks(100_000));
    let gate = o.spies[0].stop_before("replay_play");
    let mut owner0 = o.owners.remove(0);
    let worker = std::thread::spawn(move || {
        owner0.pass();
        owner0
    });
    gate.wait();
    // Stream 1's owner refills on its own device, then the loss reaches it.
    o.pass_all();
    lose(&o);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Lost, "stream 1's owner saw the loss");
    let by_stream = |o: &Own, k: usize| replay_rows(o, "end").into_iter().filter(|row| row["stream"] == k).collect::<Vec<_>>();
    assert_eq!(by_stream(&o, 1).len(), 1, "{:?}", replay_rows(&o, "end"));
    assert!(by_stream(&o, 0).is_empty(), "stream 0's owner is in its call");
    close(&o.core, 1, 0, By::Stop { lost: true, halted: false });
    assert!(by_stream(&o, 0).is_empty(), "stream 0 has no slot in device 1's block");
    close(&o.core, 1, 1, By::Stop { lost: true, halted: false });
    assert_eq!(by_stream(&o, 1).len(), 1, "stream 1 wrote its own rows: nothing more");
    close(&o.core, 0, 0, By::Stop { lost: true, halted: false });
    let written = snap(&o);
    assert_eq!((by_stream(&o, 0).len(), by_stream(&o, 1).len()), (1, 1), "{:?}", written.0);
    for k in 0..2 {
        let row = &by_stream(&o, k)[0];
        assert_eq!((row["cause"].as_str(), row["end_tick"].as_i64()), (Some("lost"), Some(start + 3 * span)), "stream {k}: both streams count the refill handed to them to its nominal end: {row}");
    }
    assert_eq!(written.1.len(), 2, "a record per stream: {:?}", written.1);
    gate.release();
    o.owners.insert(0, worker.join().unwrap());
    o.pass_all();
    assert_eq!(snap(&o), written, "the owner that was in its call wrote nothing after");
}

#[test]
fn q10d_08_no_slot_outside_an_active_booking() {
    // The closing state exists from the instant the booking is begun (`self.active`), not from its removal from the list: nothing for the stop to write before.
    // An idle owner.
    let o = own(small(380_000_000), &[1], &[LEN]);
    close(&o.core, 0, 0, By::Stop { lost: true, halted: false });
    assert_eq!((claimed(&o, 0), snap(&o).0.len()), (None, 0), "an idle owner has no slot");
    // A configure held in `apply` (the booking is out of the list, not begun): the loss and the close write nothing, and no slot is left behind.
    {
        use ezsdr_kernel::module_api::{Dispatched, UpdateClass};
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let action =
            Action::UpdateParameter { target: target_of(&o.core.id), key: Key::parse("radio.tx.c0.frequency_hz").unwrap(), value: Value::num(2.3e9).unwrap(), class: UpdateClass::Cold, at: None };
        o.control.lock().unwrap().book(Dispatched::new(ActionId(10), action, Some(o.core.id.clone())));
        let at = ahead(&o, 0, 10_000);
        o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
        let gate = o.spy.stop_before("apply");
        let mut owner = o.owners.remove(0);
        let worker = std::thread::spawn(move || {
            owner.pass();
            owner
        });
        gate.wait();
        lose(&o);
        close(&o.core, 0, 0, By::Stop { lost: true, halted: false });
        assert_eq!((claimed(&o, 0), snap(&o).0.len()), (None, 0), "no slot and no row for a booking held in apply");
        gate.release();
        o.owners.insert(0, worker.join().unwrap());
    }
    // A booking with no order (a host booking in a Replay owner's list): while an earlier repeat is live the booking waits in the list; the owner then reports it, begins nothing, and leaves no slot.
    {
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        issued_floor(&mut o, LEN);
        o.stop(2, 0);
        o.pass_all();
        rebook(&mut o, 3, 0, LEN);
        o.pass_all();
        let held = lock(&o.core.streams).stream_mut(stream_key(Dir::Tx, 0)).book.list.held.values_mut().map(|held| held.order = None).count();
        assert_eq!(held, 1, "the second booking waits in the list: {:?}", o.rejected_rows());
        settle_all(&mut o);
        for _ in 0..3 {
            o.pass_all();
        }
        assert_eq!(claimed(&o, 0), None, "no slot for a booking with no order");
        assert_eq!(o.phase(0), Phase::Idle);
    }
    // A booking refused before it was begun (its radio is unusable): its rows are the owner's own, written directly, and the stop finds no slot.
    {
        let mut o = own(small(380_000_000), &[1, 1], &[LEN]);
        let at = issued_floor(&mut o, LEN);
        o.advance_to(at + 3 * o.core.ticks(1_000_000));
        o.spy.withhold_acks();
        o.stop(2, 0);
        let w = super::stop_window(&o.core, &o.core.description.replay.unwrap(), o.clocks[0].n);
        let until = o.dev() + w + o.core.ticks(2 * IDLE_NS);
        while o.dev() < until {
            o.pass_all();
            o.advance_ns(200_000);
        }
        o.pass_all();
        assert_eq!(o.owners[0].ports()[0].state, PortState::Unusable);
        let start = ahead(&o, 1, 10_000);
        o.book(3, 1, LEN, start, LatePolicy::DropAndFlag);
        o.pass_all();
        let before = replay_rows(&o, "end").iter().filter(|row| row["stream"] == 1).count();
        assert_eq!(before, 1, "the refused booking's end row: {:?}", replay_rows(&o, "end"));
        assert_eq!(claimed(&o, 1), None, "a refusal before the booking was begun leaves no slot");
        let rows = snap(&o);
        close(&o.core, 0, 1, By::Stop { lost: true, halted: false });
        assert_eq!(snap(&o), rows, "the stop writes nothing for it");
        let _ = o.fake.take_replay_unconfirmed();
    }
}

#[test]
fn q10d_10_no_block_lock_across_any_device_call() {
    // UR-29a: a slot section, the mark of D2a included, makes no device call and holds nothing across one. Every call of the spy finds the block's lock free, through the whole scenario and through a close inside an admitted
    // call.
    let check = |o: &Own| {
        let core = Arc::downgrade(&o.core);
        o.spy.on_each_call(move |name| {
            let core = core.upgrade().expect("the rig");
            assert!(!matches!(core.replay_block(0).try_lock(), Err(std::sync::TryLockError::WouldBlock)), "the block's lock is held at the entry of {name}");
        });
    };
    let sweep = Sweep { ports: 2, n: 200, len: LEN };
    let mut o = sweep.rig();
    check(&o);
    run_scenario(&mut o, sweep);
    finish(&mut o);
    assert!(!replay_rows(&o, "end").is_empty());
    let (mut o, _start, _num, _span) = due_refill();
    check(&o);
    let cap = close_inside(&o, "replay_play", true, false);
    o.spy.lose_after("replay_play", 0);
    o.pass_all();
    assert!(cap.lock().unwrap().is_some());
}

#[test]
fn q10d_11_a_close_between_bookings_writes_nothing() {
    // Booking 1 ended by its owner: its slot is gone, so a close finds nothing to write. Booking 2, detached in its upload, is written by the close: its `radiated: false` rows only.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    stop_and_settle(&mut o, 0);
    let first = snap(&o);
    assert_eq!((claimed(&o, 0), first.0.iter().filter(|row| row["row"] == "end").count(), first.1.len()), (None, 1, 1), "{:?}", first.0);
    close(&o.core, 0, 0, By::Stop { lost: false, halted: false });
    assert_eq!((snap(&o), claimed(&o, 0)), (first.clone(), None), "the close between the bookings wrote nothing and left no tombstone");
    rebook(&mut o, 2, 0, LEN);
    o.pass_all();
    assert_eq!(o.phase(0), Phase::Uploading);
    lose(&o);
    close(&o.core, 0, 0, By::Stop { lost: true, halted: false });
    let written = snap(&o);
    let end: Vec<_> = written.0.iter().filter(|row| row["row"] == "end").collect();
    assert_eq!(end.len(), 2, "{:?}", written.0);
    assert_eq!((end[1]["cause"].as_str(), end[1]["radiated"].as_bool()), (Some("lost"), Some(false)), "{end:?}");
    assert_eq!((written.0.iter().filter(|row| row["row"] == "issue").count(), written.1.len()), (1, 1), "booking 2 has no issue row and no record");
    o.pass_all();
    assert_eq!(snap(&o), written, "the owner's own end wrote nothing after the close");
}

// ---------------------------------------------------------------- 8c-3 Q10 3b: `Provider::stop` closes what an owner left unwritten

use super::super::{JoinPoint, Running};
use ezsdr_kernel::module_api::{Provider as _, StopMode};

/// Stream 0's owner (taken from the rig) runs `body` on a thread named `uhd-tx-s0`, as `Provider::start` runs it; the channel says the body returned. The radio's `to_tx` are the owners' own command queues.
fn spawn_owner(o: &mut Own, body: impl FnOnce(ReplayTx) + Send + 'static) -> std::sync::mpsc::Receiver<()> {
    spawn_owner_of(o, 0, body)
}

/// As `spawn_owner` for the owner at index `k` of the rig's owners (the thread is `uhd-tx-s<k>` while every earlier owner is still in the rig).
fn spawn_owner_of(o: &mut Own, k: usize, body: impl FnOnce(ReplayTx) + Send + 'static) -> std::sync::mpsc::Receiver<()> {
    let owner = o.owners.remove(k);
    o.radio.running = Some(Running { to_tx: o._cmds.clone(), to_rx: Vec::new(), threads: Vec::new() });
    let (done, ended) = channel();
    let core = o.core.clone();
    o.radio
        .spawn(&core, format!("uhd-tx-s{k}"), move || {
            body(owner);
            let _ = done.send(());
        })
        .unwrap();
    ended
}

/// A receive owner that does nothing but end at its `Shutdown`, so that the receive stage has a thread and `JoinPoint::Begun` fires for it. It is a participant of the manual clock while it waits, so a test starts it
/// only where no other thread needs the clock before the stop sends the `Shutdown`.
fn spawn_rx_dummy(o: &mut Own) {
    let (to_rx, commands) = channel::<super::super::rx::RxCmd>();
    o.radio.running.as_mut().unwrap().to_rx = vec![to_rx];
    let core = o.core.clone();
    o.radio
        .spawn(&core, "uhd-rx-s0".to_owned(), move || {
            let _ = commands.recv();
        })
        .unwrap();
}

/// The join stages' clock is the test's: it moves only while the transmit stage polls a thread that has not ended, so a held owner is left detached and a finished one never expires. `hook` sees every point.
fn join_seam(o: &mut Own, hook: impl Fn(&JoinPoint<'_>) + Send + Sync + 'static) {
    let (base, offset) = (std::time::Instant::now(), Arc::new(std::sync::atomic::AtomicU64::new(0)));
    let read = offset.clone();
    o.radio.join_seam.now = Some(Arc::new(move || base + Wall::from_nanos(read.load(std::sync::atomic::Ordering::SeqCst))));
    o.radio.join_seam.at = Some(Arc::new(move |point| {
        if let JoinPoint::Polled { names, .. } = point
            && names.first().is_some_and(|name| name.starts_with("uhd-tx-"))
        {
            offset.fetch_add(250_000_000, std::sync::atomic::Ordering::SeqCst);
        }
        hook(point);
    }));
}

/// Waits for the owner thread to end (its end signal, or the channel dropped by a body that panicked) on the manual host clock: the test thread drives it, so the owner's idle waits and its shutdown's bound pass only while this thread waits on the clock too.
fn wait_on(host: &crate::host::HostClock, ended: &std::sync::mpsc::Receiver<()>) -> bool {
    (0..30_000).any(|_| {
        host.sleep(Wall::from_millis(1));
        !matches!(ended.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty))
    })
}

fn wait_ended(o: &Own, ended: &std::sync::mpsc::Receiver<()>) -> bool {
    wait_on(&o.fake.host(), ended)
}

/// What the spy's log says port 0 was handed: the nominal end of its last lease command (the head is timed, each continuation follows the one before) and the samples of all of them (independent of the closing slot).
fn handed_port0(o: &Own) -> (i64, i64) {
    let leases: Vec<_> = spy_leases(o).into_iter().filter(|lease| lease.0 == 0).collect();
    let samples = leases.iter().map(|lease| lease.1 as i64).sum::<i64>();
    (leases[0].2.expect("the head is timed") + samples * o.clocks[0].n, samples)
}

/// The `replay` section the Manifest will carry.
fn replay_section(o: &Own) -> Vec<serde_json::Value> {
    let name = ezsdr_kernel::spec::Namespace::parse("ezsdr.radio.uhd.replay").unwrap();
    o.radio.instance.sections.get(&name).and_then(|rows| rows.as_array()).cloned().unwrap_or_default()
}

#[test]
fn q10d_09_provider_stop_closes_an_unwritten_owner() {
    // (i) The device is lost while the owner is inside `time_now` (admitted) and the tx stage leaves it detached: `stop` writes the one `end` row and the record, and nothing changes when the owner wakes.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let gate = o.spy.stop_before("time_now");
    let ended = spawn_owner(&mut o, ReplayTx::run);
    gate.wait();
    let (end_tick, samples) = handed_port0(&o);
    lose(&o);
    join_seam(&mut o, |_| {});
    o.radio.stop(StopMode::Orderly).unwrap();
    assert!(o.radio.detached.contains("uhd-tx-s0"), "the owner was left detached");
    o.radio.cleanup();
    let written = snap(&o);
    assert_closed("stop's sweep", &written, "lost", end_tick, samples);
    assert_eq!(replay_section(&o).iter().filter(|row| row["row"] == "end").count(), 1, "the section carries the end row once: {:?}", replay_section(&o));
    assert_eq!(replay_section(&o), written.0, "the section is the live rows");
    gate.release();
    assert!(wait_ended(&o, &ended), "the detached owner ended");
    assert_eq!(snap(&o), written, "the woken owner wrote nothing");
    assert_eq!(replay_section(&o), written.0, "and the sections are as they were");
}

/// Stops the rig's radio with `at_rx_stage` run when the receive stage begins (the transmit owners are joined or detached by then; the stop's sweep has not run). Needs a receive thread (`spawn_rx_dummy`) when it is to fire.
fn stop_with(o: &mut Own, at_rx_stage: impl Fn() + Send + Sync + 'static) {
    join_seam(o, move |point| {
        if let JoinPoint::Begun { names, .. } = point
            && names.first().is_some_and(|name| name.starts_with("uhd-rx-"))
        {
            at_rx_stage();
        }
    });
    o.radio.stop(StopMode::Orderly).unwrap();
}

/// A one-port repeat issued at its floor and its owner held inside `time_now` on a thread of its own: the gate, the owner's end signal, and what the spy says was handed (nominal end, samples).
fn held_issued_owner(o: &mut Own) -> (super::super::test_support::Gate, std::sync::mpsc::Receiver<()>, (i64, i64)) {
    issued_floor(o, LEN);
    let gate = o.spy.stop_before("time_now");
    let ended = spawn_owner(o, ReplayTx::run);
    gate.wait();
    let handed = handed_port0(o);
    (gate, ended, handed)
}

#[test]
fn q10d_09_provider_stop_closes_an_unwritten_owner_ii_to_iv() {
    use std::sync::Mutex;
    // (ii) The owner wakes while the receive stage begins (`Begun`, before the receive join and the sweep): it writes its own end rows and record, the stop writes none, and the owner's rows are the ones the Manifest carries.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let (gate, ended, (end_tick, samples)) = held_issued_owner(&mut o);
    spawn_rx_dummy(&mut o);
    lose(&o);
    let at_hook: Arc<Mutex<Option<Snap>>> = Arc::default();
    let (core, host, hook_snap) = (o.core.clone(), o.fake.host(), at_hook.clone());
    let held = Mutex::new(Some((gate, ended)));
    let before: Arc<Mutex<Option<Snap>>> = Arc::default();
    let before_hook = before.clone();
    stop_with(&mut o, move || {
        let rec = lock(&core.rec);
        *before_hook.lock().unwrap() = Some((rec.replay.to_vec(), rec.bursts.to_vec(), 0, 0));
        drop(rec);
        let (gate, ended) = held.lock().unwrap().take().unwrap();
        gate.release();
        assert!(wait_on(&host, &ended), "the owner ended");
        let rec = lock(&core.rec);
        *hook_snap.lock().unwrap() = Some((rec.replay.to_vec(), rec.bursts.to_vec(), rec.stats.get("tx_bursts").copied().unwrap_or(0), rec.stats.get("tx_samples").copied().unwrap_or(0)));
    });
    let before = before.lock().unwrap().take().expect("the hook ran");
    assert!(before.0.iter().all(|row| row["row"] != "end") && before.1.is_empty(), "no end row before the owner woke: {:?}", before.0);
    let by_owner = at_hook.lock().unwrap().take().unwrap();
    assert_closed("the owner's own end", &by_owner, "lost", end_tick, samples);
    o.radio.cleanup();
    assert_eq!(snap(&o), by_owner, "the stop wrote nothing after the owner's rows");
    assert_eq!(replay_section(&o), by_owner.0, "the Manifest carries the owner's rows");

    // (iii) No loss and the owner wedged: the shutdown's rule, cause `stop`, an expected end at the last command's end, the record; the owner's wake changes nothing.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let (gate, ended, (end_tick, samples)) = held_issued_owner(&mut o);
    stop_with(&mut o, || {});
    assert!(o.radio.detached.contains("uhd-tx-s0"));
    let written = snap(&o);
    assert_closed("a wedged owner, no loss", &written, "stop", end_tick, samples);
    gate.release();
    assert!(wait_ended(&o, &ended), "the detached owner ended");
    assert_eq!(snap(&o), written, "the woken owner wrote nothing");
    o.radio.cleanup();
    assert_eq!(replay_section(&o), written.0);

    // (iv) An owner whose body panicked and was joined: the panic published the loss, its slot is still open, the stop writes it as `lost`.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    issued_floor(&mut o, LEN);
    let (end_tick, samples) = handed_port0(&o);
    let ended = spawn_owner(&mut o, |mut owner| {
        owner.pass();
        panic!("test: the owner's body panics");
    });
    // The stop's transmit stage joins the thread, whose handler publishes the loss before it ends.
    o.radio.stop(StopMode::Orderly).unwrap();
    assert!(ended.try_recv().is_err() && o.radio.detached.is_empty(), "the panicked owner was joined");
    assert!(o.core.is_lost(), "the panic published the loss");
    assert_closed("a panicked owner", &snap(&o), "lost", end_tick, samples);
    o.radio.cleanup();
    assert_eq!(replay_section(&o), snap(&o).0);
}

#[test]
fn q10d_04b_the_stop_s_sweep_keeps_a_halt_received_before_the_loss() {
    // A booking begun and not issued, its owner detached inside a call of its upload (the first send, the check of what landed) or of the issue edge (the time read, Held): a user Stop queued before the loss and unread
    // makes the stop write `cancelled`; without it the rows say `lost`. Both: `radiated: false`, no `issue` row and no record, and nothing changes when the owner wakes (UR-26, D4).
    for (name, halted, cause) in [
        ("replay_send", false, "lost"),
        ("replay_send", true, "cancelled"),
        ("replay_fullness", false, "lost"),
        ("replay_fullness", true, "cancelled"),
        ("time_now", false, "lost"),
        ("time_now", true, "cancelled"),
    ] {
        let what = format!("{name} halted={halted}");
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let at = ahead(&o, 0, 10_000);
        o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
        if name == "time_now" {
            // The upload is done and the booking is held; the owner is inside the time read at the issue edge.
            let (_, due) = edge(&o, 0, at);
            o.drive(due - 1);
            assert_eq!(o.phase(0), Phase::Held, "{what}");
            o.advance_to(due);
        }
        let gate = o.spy.stop_before(name);
        let ended = spawn_owner(&mut o, ReplayTx::run);
        gate.wait_on_clock(&o.fake.host());
        if halted {
            o.stop(2, 0);
        }
        assert_eq!(lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).book.list.halted(), halted, "{what}: the Stop is queued and unread");
        lose(&o);
        stop_with(&mut o, || {});
        assert!(o.radio.detached.contains("uhd-tx-s0"), "{what}");
        let written = snap(&o);
        let end: Vec<_> = written.0.iter().filter(|row| row["row"] == "end").collect();
        assert_eq!(end.len(), 1, "{what}: {:?}", written.0);
        assert_eq!((end[0]["cause"].as_str(), end[0]["radiated"].as_bool()), (Some(cause), Some(false)), "{what}: {:?}", end[0]);
        assert!(written.0.iter().all(|row| row["row"] != "issue") && written.1.is_empty(), "{what}: no issue row and no record: {:?}", written.0);
        gate.release();
        assert!(wait_ended(&o, &ended), "{what}: the detached owner ended");
        assert_eq!(snap(&o), written, "{what}: the woken owner wrote nothing");
        o.radio.cleanup();
    }
}

#[test]
fn q10d_07b_two_devices_the_stop_s_sweep_closes_only_the_stream_the_owner_left() {
    // Stream 1's owner is detached inside an admitted refill on device 1; stream 0's owner saw the loss in time on device 0. The sweep writes stream 1's rows once, from its own block (a close on device 0 would find
    // nothing), and adds nothing for stream 0.
    let mut o = two_devices();
    let at = o.floor(0, LEN).floor.k;
    book_at_floor(&mut o, 1, 0, at);
    book_at_floor(&mut o, 2, 1, at);
    let (start, due) = edge(&o, 0, at);
    o.drive(due + o.core.ticks(2 * IDLE_NS));
    assert!(o.phase(0) == Phase::Issued && o.phase(1) == Phase::Issued);
    let span = replay::periods_per_command(LEN as u64, rate_of(&o, 0)) as i64 * LEN as i64 * o.clocks[0].n;
    o.advance_to(start + span + o.core.ticks(100_000));
    let gate = o.spies[1].stop_before("replay_play");
    let ended = spawn_owner_of(&mut o, 1, ReplayTx::run);
    gate.wait();
    // Stream 0's owner (the one left in the rig) refills on device 0, then sees the loss.
    o.owners[0].pass();
    lose(&o);
    o.owners[0].pass();
    assert_eq!(o.owners[0].phase(), Phase::Lost, "stream 0's owner saw the loss");
    let by_stream = |o: &Own, k: usize| replay_rows(o, "end").into_iter().filter(|row| row["stream"] == k).collect::<Vec<_>>();
    let own_rows = by_stream(&o, 0);
    assert!(own_rows.len() == 1 && by_stream(&o, 1).is_empty(), "{:?}", replay_rows(&o, "end"));
    stop_with(&mut o, || {});
    assert!(o.radio.detached.contains("uhd-tx-s1"));
    let written = snap(&o);
    assert_eq!(by_stream(&o, 0), own_rows, "stream 0's row is its owner's, once");
    let one = by_stream(&o, 1);
    assert_eq!(one.len(), 1, "{:?}", written.0);
    assert_eq!((one[0]["cause"].as_str(), one[0]["end_tick"].as_i64()), (Some("lost"), Some(start + 3 * span)), "the refill handed to the held owner counts to its nominal end: {}", one[0]);
    assert_eq!(written.1.len(), 2, "a record per stream: {:?}", written.1);
    gate.release();
    assert!(wait_ended(&o, &ended), "the detached owner ended");
    assert_eq!(snap(&o), written, "the owner that was in its call wrote nothing after");
    o.radio.cleanup();
}

#[test]
fn q10d_14_an_owner_detached_in_apply_begins_nothing_after_the_sweep() {
    // The owner is inside the configure of its booking (out of the list, no slot yet) when the stop sweeps. The sweep marks the block, so when `apply` answers (Ok, or a refusal that is not a loss) the owner inserts no slot,
    // writes no row, rejects nothing, hands the device no upload and leaves the booking in the list for the shutdown (UR-26).
    use ezsdr_kernel::module_api::{Dispatched, UpdateClass};
    for fail in [false, true] {
        let what = if fail { "a refused configure" } else { "a configure that went through" };
        let mut o = own(small(380_000_000), &[1], &[LEN]);
        let action =
            Action::UpdateParameter { target: target_of(&o.core.id), key: Key::parse("radio.tx.c0.frequency_hz").unwrap(), value: Value::num(2.3e9).unwrap(), class: UpdateClass::Cold, at: None };
        o.control.lock().unwrap().book(Dispatched::new(ActionId(10), action, Some(o.core.id.clone())));
        let at = ahead(&o, 0, 10_000);
        o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
        if fail {
            o.spy.fail_after("apply", 0);
        }
        let gate = o.spy.stop_before("apply");
        // One pass, no shutdown: the shutdown would read the halt and cancel the booking the list still holds (UR-26), which hides where the owner left it.
        let ended = spawn_owner(&mut o, |mut owner| {
            owner.pass();
        });
        gate.wait();
        stop_with(&mut o, || {});
        assert!(o.radio.detached.contains("uhd-tx-s0"));
        assert_eq!((claimed(&o, 0), snap(&o).0.len()), (None, 0), "{what}: no slot and no row for a booking held in apply");
        let uploads = (o.spy.count("replay_send"), o.spy.count("replay_play"), o.spy.count("replay_fullness"));
        gate.release();
        assert!(wait_ended(&o, &ended), "the detached owner ended");
        assert_eq!((claimed(&o, 0), snap(&o).0.len()), (None, 0), "{what}: apply answered: still no slot, no row");
        assert_eq!((o.spy.count("replay_send"), o.spy.count("replay_play"), o.spy.count("replay_fullness")), uploads, "{what}: no upload and no play after the sweep");
        assert!(lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).book.list.held.len() == 1, "{what}: the booking is still in the list");
        assert!(o.rejected_rows().iter().all(|row| row["kind"] != "tx_burst") && o.events(kinds::COMMAND_REJECTED).is_empty(), "{what}: nothing is rejected: {:?}", o.rejected_rows());
        o.radio.cleanup();
    }
}

#[test]
fn q10d_15_a_detached_two_channel_configure_finishes_and_begins_nothing_after_the_sweep() {
    // The owner is inside channel 0's `apply` of its booking's configure when the stop sweeps (a thread left detached, no loss). Work already admitted completes (UR-16): channel 1's `apply` goes on to the device after the
    // sweep, and the owner is not told the device is lost. It then finds the block swept: no slot, no closing row, no burst record, no upload, play or fullness call, and the booking stays in the list for the shutdown (UR-26).
    use ezsdr_kernel::module_api::{Dispatched, UpdateClass};
    let mut o = own(small(380_000_000), &[2], &[LEN]);
    for (id, c) in [(10, 0), (11, 1)] {
        let action = Action::UpdateParameter {
            target: target_of(&o.core.id),
            key: Key::parse(&format!("radio.tx.c{c}.frequency_hz")).unwrap(),
            value: Value::num(2.3e9).unwrap(),
            class: UpdateClass::Cold,
            at: None,
        };
        o.control.lock().unwrap().book(Dispatched::new(ActionId(id), action, Some(o.core.id.clone())));
    }
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    let gate = o.spy.stop_before("apply");
    // One pass, no shutdown: the shutdown would read the stop's halt and cancel the booking the list still holds.
    let ended = spawn_owner(&mut o, |mut owner| {
        owner.pass();
    });
    gate.wait();
    assert_eq!(o.spy.count("apply"), 1, "the owner is inside channel 0's apply");
    stop_with(&mut o, || {});
    assert!(o.radio.detached.contains("uhd-tx-s0"));
    let calls = |o: &Own| ["replay_send", "replay_play", "replay_fullness"].map(|name| o.spy.count(name));
    let before = calls(&o);
    gate.release();
    assert!(wait_ended(&o, &ended), "the detached owner ended");
    assert_eq!(o.spy.count("apply"), 2, "channel 1's apply, admitted work, completed");
    assert_eq!(calls(&o), before, "no upload, play or fullness call after the sweep");
    assert!(!o.core.is_lost() && lost_events(&o) == 0, "the device is not reported lost");
    assert_eq!((claimed(&o, 0), snap(&o).0.len(), snap(&o).1.len()), (None, 0, 0), "no slot and no closing row");
    assert_eq!(lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).book.list.held.len(), 1, "the booking is still in the list");
    // A booking cancelled before it was begun after the sweep (no slot) writes no row either.
    super::closing::cancelled(&o.core, 0, 0, std::iter::once(0), super::tx::Cause::Cancelled);
    assert_eq!(snap(&o).0.len(), 0, "a swept block takes no direct cancellation row");
    o.radio.cleanup();
}

#[test]
fn q10d_16_a_halt_the_owner_read_before_the_stop_keeps_its_precedence() {
    // The owner pops a user Stop at the loss (`drain_lost`) and is preempted before it writes its cancellation (the `halt_read` probe): the stop's peek finds no halt, but the slot noted it, so the rows say `cancelled`.
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let at = ahead(&o, 0, 10_000);
    o.book(1, 0, LEN, at, LatePolicy::DropAndFlag);
    for _ in 0..200 {
        if matches!(o.phase(0), Phase::Uploading) {
            break;
        }
        o.pass_all();
        o.advance_ns(100_000);
    }
    assert_eq!(o.phase(0), Phase::Uploading);
    o.stop(2, 0);
    lose(&o);
    let core = o.core.clone();
    super::super::test_support::probe(&o.core, "halt_read", move |_| {
        assert!(!lock(&core.streams).stream(stream_key(Dir::Tx, 0)).book.list.halted(), "the halt is read");
        super::closing::sweep(&core);
    });
    o.pass_all();
    let written = snap(&o);
    let end: Vec<_> = written.0.iter().filter(|row| row["row"] == "end").collect();
    assert_eq!(end.len(), 1, "{:?}", written.0);
    assert_eq!((end[0]["cause"].as_str(), end[0]["radiated"].as_bool()), (Some("cancelled"), Some(false)), "{:?}", end[0]);
}

/// Books a repeat of `len` samples at `at` on stream 0 with the on-time mark (RM-14).
fn book_on_time(o: &mut Own, id: u64, len: usize, at: i64) {
    let mut dispatched = o.dispatch(id, 0, len, at, LatePolicy::SendAsapAndFlag);
    let Action::TxBurst { metadata, .. } = &mut dispatched.action else { unreachable!() };
    metadata.insert(ezsdr_kernel::spec::Key::parse("radio.tx.start").unwrap(), ezsdr_kernel::spec::Value::Scalar(ezsdr_kernel::spec::Scalar::from("on_time")));
    o.control.lock().unwrap().book(dispatched);
}

/// The `(starts_at, late_by_ns)` of the `TIME_ERROR`s so far, each a `send_asap`.
fn told(o: &Own) -> Vec<(i64, i64)> {
    o.events(kinds::TIME_ERROR)
        .iter()
        .map(|e| {
            assert_eq!(e.payload["outcome"], json!("send_asap"), "{e:?}");
            (e.payload["starts_at"]["ticks"].as_i64().expect("the new start is told"), e.payload["late_by_ns"].as_i64().unwrap())
        })
        .collect()
}

#[test]
fn rm_40_an_on_time_replay_repeat_before_its_floor_is_refused_at_receipt() {
    let mut o = own(small(380_000_000), &[1], &[LEN]);
    let f = o.floor(0, LEN);
    book_on_time(&mut o, 1, LEN, f.floor.k - 1);
    let refused = o.events(kinds::COMMAND_REJECTED);
    assert!(refused.len() == 1 && refused[0].payload["reason"].as_str().unwrap().starts_with("RM-14:"), "{refused:?}");
    assert!(o.events(kinds::TIME_ERROR).is_empty() && !lock(&o.core.streams).replay.holds(0));
    let f = o.floor(0, LEN);
    book_on_time(&mut o, 2, LEN, f.floor.k);
    o.pass_all();
    assert!(o.phase(0) != Phase::Idle && o.rejected_rows().len() == 1, "on time at the floor: {:?}", o.rejected_rows());
}

#[test]
fn rm_14_an_on_time_replay_repeat_late_at_the_claim_waits_for_the_new_issue_edge_on_its_lattice() {
    // The upload is still on the link at the issue edge (as S13): the start moves a whole number of periods (100 000 samples, 100 ms) past its instant, stays held and unclaimed until the new edge, and
    // moves again, on the same lattice, when the owner is late for that one too. A Stop between the two edges cancels it.
    let len = 100_000i64;
    for (stop, moves) in [(true, 1), (false, 1), (false, 2)] {
        let mut o = own(small(8_000_000), &[1], &[len as usize]);
        let t = o.floor(0, len as usize).floor.k;
        book_on_time(&mut o, 1, len as usize, t);
        o.pass_all();
        run_while(&mut o, 0, Phase::Uploading, 100_000, 400);
        o.pass_all();
        let k = lock(&o.core.streams).replay.start_of(0).unwrap();
        assert!(k > t && (k - t) % len == 0, "{k} from {t}");
        assert_eq!((o.phase(0), told(&o)), (Phase::Held, vec![(k, (k - t) * 1_000)]));
        assert_eq!(o.lines("replay_play").len(), 1, "no play yet (the arm's zero play only)");
        if stop {
            o.stop(5, 0);
            run_while(&mut o, 0, Phase::Held, 1_000_000, 500);
            assert_eq!((o.phase(0), o.lines("replay_play").len()), (Phase::Idle, 1), "nothing played");
            assert!(lock(&o.core.streams).stream(stream_key(Dir::Tx, 0)).replay_stop.is_none());
            assert!(burst_rows(&o).is_empty() && replay_rows(&o, "issue").is_empty());
            continue;
        }
        let mut last = k;
        if moves == 2 {
            // The owner is away past the new start: it moves once more.
            o.advance_to(o.clocks[0].instant(k));
            o.pass_all();
            last = lock(&o.core.streams).replay.start_of(0).unwrap();
            assert!(last > k && (last - t) % len == 0, "{last} from {t}");
            assert_eq!((o.phase(0), told(&o).last().copied()), (Phase::Held, Some((last, (last - t) * 1_000))));
        }
        run_while(&mut o, 0, Phase::Held, 1_000_000, 500);
        assert_eq!(o.phase(0), Phase::Issued);
        assert!(o.lines("replay_play")[1].contains(&format!("at=Some({})", o.clocks[0].instant(last))), "{:?}", o.lines("replay_play"));
        o.advance_to(o.clocks[0].instant(last) + 1_000_000);
        o.pass_all();
        stop_and_settle(&mut o, 0);
        // The `issue` row and the burst record say the start and the lateness the last TIME_ERROR said (RM-14).
        assert_eq!(replay_rows(&o, "issue")[0]["at"], json!(o.clocks[0].instant(last)), "{moves} moves");
        let record = burst_rows(&o)[0].clone();
        assert_eq!(
            (record["late_by"]["ticks"].as_i64(), record["requested_target"]["ticks"].as_i64(), record["target"]["ticks"].as_i64()),
            (Some((last - t) * 1_000), Some(t), Some(last)),
            "{moves} moves: {record}"
        );
    }
}
