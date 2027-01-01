//! The receive Replay owner, recording and readout, on the rig. A test books through `Control` and calls each owner's `pass`, moving the device's clock and
//! the Authority together; the observers are the spy's log (what was submitted), the Fake's DRAM (what landed), the events, the rows and the counters. The readout's tests add the delivered samples.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration as Wall;

use super::super::PreparedStream;
use super::super::control::{Control, Start};
use super::super::core::{Core, lock, stream_key};
use super::super::mode::DescriptionExt;
use super::super::rx::RxCmd;
use super::super::test_support::{ReplaySpy, clock_guard, probe, target_of};
use super::super::tx::TxCmd;
use super::admission_tests::{NoActions, waveform_bytes};
use super::arm_tests::{ArmRig, arm_rig_inputs, arm_rig_on, fake_config, replay_config};
use super::rx::{ReplayRx, State};
use super::tx::ReplayTx;
use crate::device::{Device, Dir, FakeConfig, FakeDevice, FakeFault, FakeReplayConfig};
use crate::replay::ReplayRecv;
use ezsdr_kernel::event::{Action, ActionId, Event, EventKind};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::module_api::{Dispatched, Provider, StopMode};
use ezsdr_kernel::spec::{Ident, Key, Value};
use ezsdr_kernel::stream::LatePolicy;
use ezsdr_kernel::stream::{BlockFlags, DataLink};
use ezsdr_kernel::time::{AbsoluteDeadline, ManualTimeAuthority, Rational, SampleClockHandle, TimePoint};
use ezsdr_radio::kinds;
use ezsdr_radio::payloads::{RxOverflowCause, RxOverflowPayload};
use ezsdr_radio::replay::{self, stop_words};
use ezsdr_radio::rx_link;
use ezsdr_radio::timeline::Channels;
use ezsdr_radio::x3xx;

/// The host's clock, the device's with it, reaches device tick `tick`, and the Authority follows.
fn go(core: &Core, time: &ManualTimeAuthority, fake: &FakeDevice, tick: i64) {
    let by = core.ns(tick - fake.time_now().unwrap());
    if by > 0 {
        fake.host().advance_for_test(Wall::from_nanos(by as u64));
    }
    let now = fake.time_now().unwrap().max(core.now());
    time.advance_to(core.at(now)).unwrap();
}

struct Own {
    rig: ArmRig,
    core: Arc<Core>,
    spy: Arc<ReplaySpy>,
    fake: Arc<FakeDevice>,
    control: Arc<Mutex<Control>>,
    owners: Vec<ReplayRx>,
    tx_owners: Vec<ReplayTx>,
    handles: Vec<SampleClockHandle>,
    cmds: Vec<Sender<RxCmd>>,
    _tx_cmds: Vec<Sender<TxCmd>>,
    /// Root ticks a receive sample.
    n: i64,
    /// The spy's log lines before the owners' own.
    mark: usize,
    /// Each device's log length once armed: what is before is the arm's.
    armed: Vec<usize>,
    seen: RefCell<Vec<Event>>,
    next_id: u64,
    _clock: crate::host::Driver,
}

/// A receive Replay rig: the channels named (`device:subdev:ubx:0`), each receive channel's stream, and the fakes' settings.
struct Setup {
    rx: Vec<&'static str>,
    tx: Vec<&'static str>,
    stream_of: Vec<usize>,
    devices: usize,
    faults: Vec<FakeFault>,
    replay: FakeReplayConfig,
    drift_ppm: f64,
    n: i64,
    block_len: u32,
    /// The readout chunk in samples.
    chunk: u64,
}

impl Default for Setup {
    fn default() -> Setup {
        Setup {
            rx: vec!["0:A:ubx:0"],
            tx: vec![],
            stream_of: vec![0],
            devices: 1,
            faults: vec![],
            replay: replay_config(),
            drift_ppm: 0.0,
            n: 200,
            block_len: 2_000,
            chunk: x3xx::rx_readout_chunk_samples(10),
        }
    }
}

/// The samples of the waveform a transmit booking names.
const TX_LEN: usize = 4_000;

/// `channels` receive channels (1 or 2) on as many streams as `streams`, with `tx` transmit channels beside them, on a 16 MiB Fake, armed.
fn own(channels: usize, streams: usize, tx: usize, faults: Vec<FakeFault>) -> Own {
    own_rate(channels, streams, tx, faults, 200)
}

/// As `own`, the receive streams at `n` root ticks a sample.
fn own_rate(channels: usize, streams: usize, tx: usize, faults: Vec<FakeFault>, n: i64) -> Own {
    let rx = ["0:A:ubx:0", "0:B:ubx:0"][..channels].to_vec();
    build(Setup { rx, tx: ["0:A:ubx:0"][..tx].to_vec(), stream_of: (0..channels).map(|c| c % streams).collect(), faults, n, ..Setup::default() })
}

fn build(setup: Setup) -> Own {
    let n = setup.n;
    let configs: Vec<FakeConfig> =
        (0..setup.devices).map(|d| FakeConfig { drift_ppm: setup.drift_ppm, ..fake_config(Some(setup.replay.clone()), if d == 0 { setup.faults.clone() } else { vec![] }) }).collect();
    let host = crate::host::HostClock::manual();
    // Held before the devices are made, so that the host's delay between them does not set their times apart.
    let clock = clock_guard(&host);
    let fakes: Vec<Arc<FakeDevice>> = configs.iter().map(|config| Arc::new(FakeDevice::on_clock(config.clone(), host.clone()))).collect();
    let waveform = waveform_bytes(TX_LEN, 1);
    let inputs = BTreeMap::from([(ContentHash::of_bytes(&waveform), Arc::<[u8]>::from(waveform))]);
    let mut rig =
        arm_rig_inputs(fakes, configs, &setup.rx, &setup.tx, (!setup.tx.is_empty(), true), true, false, inputs, |d| (d.block_len, d.rx_readout_chunk_samples) = (setup.block_len, setup.chunk));
    rig.radio.arm().expect("arm");
    let core = rig.core.clone();
    let (spy, fake) = (rig.spy.clone(), rig.fake.clone());
    let mut settings = core.description.defaults();
    let streams = setup.stream_of.iter().max().unwrap() + 1;
    for (c, k) in setup.stream_of.iter().enumerate() {
        settings.insert(Key::parse(&format!("radio.rx.c{c}.stream")).unwrap(), Value::from(*k as i64));
        settings.insert(Key::parse(&format!("radio.rx.c{c}.sample_rate_hz")).unwrap(), Value::num(200e6 / n as f64).unwrap());
    }
    let mut start = Start { t0: 0, rx: vec![None; core.description.stream_count(Dir::Rx)], tx: vec![None; core.description.stream_count(Dir::Tx)] };
    let mut prepared_rx = Vec::new();
    for (k, begun) in start.rx.iter_mut().enumerate().take(streams) {
        let mut set = Channels::first(0);
        (0..setup.stream_of.len()).filter(|c| setup.stream_of[*c] == k).for_each(|c| set = set.with(c as u32));
        let handle = core.clocks.declare_sample_clock(core.stream_node(Dir::Rx, k), core.root, Rational::new(n as u64, 1).unwrap()).unwrap();
        *begun = Some((set, n));
        prepared_rx.push(PreparedStream { k, handle: Some(handle), channels: set, clock: None });
    }
    let (mut tx_owners, mut tx_cmds) = (Vec::new(), Vec::new());
    if !setup.tx.is_empty() {
        let stream = &rig.radio.prepared.as_ref().unwrap().tx[0];
        let (tx_clock, channels) = (stream.clock.expect("the armed clock"), stream.channels);
        start.tx[0] = Some((tx_clock, channels));
        let (sender, receiver) = channel();
        tx_cmds.push(sender);
        tx_owners.push(ReplayTx::new(core.clone(), 0, receiver, Some(tx_clock), channels));
    }
    let control = Arc::new(Mutex::new(Control::new(core.clone(), Arc::new(NoActions), settings.clone(), vec![false; setup.devices], start)));
    let (mut owners, mut cmds, mut handles) = (Vec::new(), Vec::new(), Vec::new());
    // The radio's own streams and configuration are the test's, so that `Provider::start` runs the same ones.
    let prepared = rig.radio.prepared.as_mut().unwrap();
    prepared.config = settings;
    for stream in prepared_rx {
        prepared.rx[stream.k] = PreparedStream { k: stream.k, handle: stream.handle.clone(), channels: stream.channels, clock: None };
        let (sender, receiver) = channel();
        cmds.push(sender);
        handles.push(stream.handle.clone().unwrap());
        owners.push(ReplayRx::new(core.clone(), stream.k, receiver, stream.handle, stream.channels));
    }
    let start_up = core.start_up.load(Ordering::Acquire);
    let now = fake.time_now().unwrap().max(start_up);
    go(&core, &rig._time, &fake, now);
    let mark = spy.log().len();
    let armed = rig.spies.iter().map(|spy| spy.log().len()).collect();
    Own { rig, core, spy, fake, control, owners, tx_owners, handles, cmds, _tx_cmds: tx_cmds, n, mark, seen: RefCell::new(Vec::new()), next_id: 1, _clock: clock, armed }
}

/// 1 ms of root ticks.
const MS: i64 = 200_000;

impl Own {
    fn dev(&self) -> i64 {
        self.fake.time_now().unwrap()
    }

    fn at(&self, tick: i64) {
        go(&self.core, &self.rig._time, &self.fake, tick);
    }

    fn pass(&mut self) {
        for owner in &mut self.owners {
            owner.pass();
        }
        for owner in &mut self.tx_owners {
            owner.pass();
        }
    }

    /// Passes and 100 us steps until `done`; panics after `ms` of device time.
    fn drive(&mut self, ms: i64, done: impl Fn(&Own) -> bool) {
        let until = self.dev() + ms * MS;
        loop {
            self.pass();
            if done(self) {
                return;
            }
            assert!(
                self.dev() < until,
                "not within {ms} ms: {:?} {:?} PROBE {:?} {:?}",
                self.states(),
                self.core.unusable_port(),
                self.refusals(),
                self.names().iter().filter(|n| *n != "replay_fullness").collect::<Vec<_>>()
            );
            self.at(self.dev() + MS / 10);
        }
    }

    /// Until every owner is idle and nothing of the lines is left to begin, or ended or lost.
    fn finish(&mut self) {
        self.pass();
        self.drive(2_000, |o| o.owners.iter().all(|owner| matches!(owner.state(), State::Idle | State::Ended | State::Lost)));
    }

    fn states(&self) -> Vec<&'static str> {
        self.owners
            .iter()
            .map(|owner| match owner.state() {
                State::Idle => "idle",
                State::Recording(_) => "recording",
                State::Queued { .. } => "queued",
                State::Reading(_) => "reading",
                State::Sweeping(..) => "sweeping",
                State::Ended => "ended",
                State::Lost => "lost",
            })
            .collect()
    }

    /// A `start_rx` of `samples` on stream `k`, `ahead` ticks from now or untimed; its Action id.
    fn start(&mut self, k: usize, samples: u64, ahead: Option<i64>) -> u64 {
        let node = self.core.stream_node(Dir::Rx, k);
        let id = self.next_id;
        self.next_id += 1;
        let params = BTreeMap::from([(Key::parse(ezsdr_radio::RX_SAMPLES).unwrap(), Value::from(samples as i64))]);
        let at = ahead.map(|ahead| AbsoluteDeadline::new(self.core.at(self.core.now() + ahead)));
        let action = Action::Command { target: target_of(&node), ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params, at };
        self.control.lock().unwrap().book(Dispatched::new(ActionId(id), action, Some(node)));
        id
    }

    /// A repeat of the waveform on transmit stream 0, 100 ms ahead; its Action id.
    fn repeat(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let bytes = waveform_bytes(TX_LEN, 1);
        let hash = ContentHash::of_bytes(&bytes);
        let waveform = ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
        let node = self.core.stream_node(Dir::Tx, 0);
        let clock = self.rig.radio.prepared.as_ref().unwrap().tx[0].clock.unwrap();
        let at = AbsoluteDeadline::new(TimePoint::new(clock.domain, clock.at_or_after(self.dev() + 100 * MS)));
        let action = Action::TxBurst { target: target_of(&node), waveform: waveform.into(), repeat: true, at, requested_at: None, late_policy: LatePolicy::DropAndFlag, metadata: BTreeMap::new() };
        self.control.lock().unwrap().book(Dispatched::new(ActionId(id), action, Some(node)));
        id
    }

    fn stop_fn(&self, k: usize) -> impl Fn() + Send + Sync + 'static {
        let (control, node) = (self.control.clone(), self.core.stream_node(Dir::Rx, k));
        move || control.lock().unwrap().book(Dispatched::new(ActionId(900 + k as u64), Action::Stop { target: Some(target_of(&node)) }, Some(node.clone())))
    }

    /// The Run's end, as `Provider::stop` books it.
    fn end_fn(&self, mode: StopMode) -> impl Fn() + Send + Sync + 'static {
        let core = self.core.clone();
        move || {
            let mut streams = lock(&core.streams);
            let at = core.now();
            streams.stop = Some((at, mode));
            streams.end(&core, at, mode == StopMode::Abort, false);
            core.release_streams(streams);
        }
    }

    /// The origin of stream `k`'s first segment still on its line.
    fn origin(&self, k: usize) -> i64 {
        lock(&self.core.streams).line(stream_key(Dir::Rx, k)).unwrap().plan.first().expect("a planned segment").origin
    }

    /// Passes until stream `k` records: the origin of its segment.
    fn recording(&mut self, k: usize) -> i64 {
        self.drive(100, |o| o.states()[k] == "recording");
        self.origin(k)
    }

    /// The device's time reaches 1 ms past the next segment's origin inside the `nth` `replay_rx_start` from now: that radio does not run it.
    fn late(&self, nth: usize, k: usize) {
        let (core, time, fake) = (self.core.clone(), self.rig._time.clone(), self.fake.clone());
        self.spy.on_call_after("replay_rx_start", nth, move || {
            let origin = lock(&core.streams).line(stream_key(Dir::Rx, k)).unwrap().plan.first().unwrap().origin;
            go(&core, &time, &fake, origin + MS);
        });
    }

    fn lines(&self) -> Vec<String> {
        self.spy.log().into_iter().skip(self.mark).filter(|line| line.starts_with("replay_") || line.starts_with("rx_")).collect()
    }

    fn names(&self) -> Vec<String> {
        self.lines().iter().map(|line| line.split(' ').next().unwrap().to_owned()).collect()
    }

    fn count(&self, name: &str) -> usize {
        self.names().iter().filter(|n| *n == name).count()
    }

    fn of(&self, name: &str) -> Vec<String> {
        self.lines().into_iter().filter(|line| line.split(' ').next() == Some(name)).collect()
    }

    fn events(&self, kind: &str) -> Vec<Event> {
        self.seen.borrow_mut().extend(self.rig.events.drain(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 0)));
        self.seen.borrow().iter().filter(|event| event.kind.as_str() == kind).cloned().collect()
    }

    /// The reasons of the refusals, with the Action each names.
    fn refusals(&self) -> Vec<(Option<u64>, String)> {
        self.events(kinds::COMMAND_REJECTED).iter().map(|e| (e.payload["action"].as_u64(), e.payload["reason"].as_str().unwrap().to_owned())).collect()
    }

    fn stat(&self, name: &'static str) -> i64 {
        lock(&self.core.rec).stats[name]
    }

    fn applied(&self) -> usize {
        lock(&self.core.rec)
            .written()
            .into_iter()
            .find(|(name, _)| *name == "applied")
            .map_or(0, |(_, rows)| rows.as_array().map_or(0, |rows| rows.iter().filter(|row| row["key"] == "rx_stop").count()))
    }

    /// The receive port of channel `c` and the byte offset of its share.
    fn share(&self, c: usize) -> (usize, u64) {
        let (device, port) = self.core.rx_place(c);
        (port, lock(self.core.replay_block(device)).dram.as_ref().unwrap().shares[port].start)
    }

    /// Each command's port of device `spy` has a STOP after its last one, unless that port's record was `full` when the failure happened.
    fn stopped(&self, spy: &ReplaySpy, full: &[usize], what: &str) {
        let device = self.rig.spies.iter().position(|of| std::ptr::eq(Arc::as_ptr(of), spy)).expect("a device of the rig");
        let lines = spy.log().split_off(self.armed[device]);
        for port in 0..3 {
            let Some(last) = lines.iter().rposition(|line| line.starts_with(&format!("replay_rx_start port={port} "))) else { continue };
            let stop = format!("replay_rx_stop port=Some({port})");
            assert!(full.contains(&port) || lines[last..].contains(&stop), "port {port} is left recording: {what}: {lines:?}");
        }
    }

    fn w(&self) -> i64 {
        replay::rx_window_ticks(x3xx::RX_REPLAY_PACKET_SAMPLES, Rational::new(self.n as u64, 1).unwrap(), self.core.ticks(x3xx::DELIVERY_ALLOWANCE_NS), self.core.ticks(x3xx::RX_WAIT_MAX_NS))
    }
}

/// The `at=` of a logged `replay_rx_start`.
fn field(line: &str, name: &str) -> i64 {
    line.split(' ').find_map(|part| part.strip_prefix(name)).unwrap_or_else(|| panic!("no {name} in {line}")).parse().unwrap()
}

const LEN: u64 = 100_000;

/// A record at D = 4 long enough for a second issue.
const LEN4: u64 = 1_500_000;

impl Own {
    /// From the STOP of a late radio, the device's time where the index of the second issue is odd before it is rounded to a word.
    fn at_odd_index(&mut self, origin: i64) {
        self.drive(200, |o| o.count("replay_rx_stop") == 1);
        let lead = self.core.ticks(ezsdr_radio::timeline::start_lead_ns(&self.core.description.timing));
        let odd = ((self.dev() + self.w() + lead - origin) / self.n) | 1;
        self.at(origin + (odd + 2) * self.n - lead);
        let index = (self.dev() + lead - origin + self.n - 1) / self.n;
        assert_eq!(index % 2, 1, "the index before rounding is odd");
    }
}

#[test]
fn rx4_b01_the_start_calls() {
    // Design 8c RX 6.1: every port's record and count first, then every radio's command, with the range, the length before decimation and the instant; no host stream is opened or started.
    let mut o = own(2, 1, 0, vec![]);
    let id = o.start(0, LEN, None);
    let origin = o.recording(0);
    let ((p0, at0), (p1, at1)) = (o.share(0), o.share(1));
    assert_eq!(
        o.lines(),
        [
            format!("replay_record port={p0} offset={at0} bytes={}", 4 * LEN),
            format!("replay_fullness port={p0}"),
            format!("replay_record port={p1} offset={at1} bytes={}", 4 * LEN),
            format!("replay_fullness port={p1}"),
            format!("replay_rx_start port={p0} n={} at={origin}", LEN * 200),
            format!("replay_rx_start port={p1} n={} at={origin}", LEN * 200),
        ],
        "start_rx {id}"
    );
    o.finish();
    assert_eq!((o.stat("rx_record_samples"), o.stat("rx_stops_applied"), o.stat("rx_unread_samples"), o.stat("rx_readout_retries")), (LEN as i64, 1, 0, 0));
    assert_eq!(o.applied(), 1, "one rx_stop row");
    assert_eq!(o.count("replay_rx_stop"), 0, "a full record ends by itself: {:?}", o.names());
    assert!(o.events(kinds::LATE_COMMAND).is_empty() && o.refusals().is_empty() && o.events(kinds::RX_UNREAD).is_empty());
}

#[test]
fn rx4_b01_the_provider_starts_the_owner_and_no_host_stream() {
    // UR-15, RM-40: `start` spawns the Replay's owner for a receive Replay stream: no `rx_start`, and nothing is recorded until a `start_rx`.
    let config = fake_config(Some(replay_config()), vec![]);
    let fake = Arc::new(FakeDevice::on_clock(config.clone(), crate::host::HostClock::manual()));
    let mut rig = arm_rig_on(vec![fake], vec![config], &["0:A:ubx:0"], &[], (false, true), true, false);
    rig.radio.arm().expect("arm");
    let sent = rig.spy.names().len();
    let at = rig.core.start_up.load(Ordering::Acquire);
    rig.radio.start(Some(rig.core.at(at))).expect("start");
    assert!(rig.radio.running.as_ref().unwrap().threads.iter().any(|(name, _)| name == "uhd-rx-s0"), "the stream's owner thread runs");
    rig.radio.stop(StopMode::Orderly).expect("stop");
    let after = rig.spy.names()[sent..].to_vec();
    assert!(!after.iter().any(|n| n.starts_with("rx_") || n.starts_with("replay_")), "nothing is started or recorded: {after:?}");
    rig.radio.cleanup();
    assert_eq!(rig.spy.mark_losts(), 0, "the owner ended and nothing is unconfirmed");
}

#[test]
fn rx4_b02_one_late_port_is_issued_again_at_an_aligned_index() {
    // S9, design 8c RX 6.4: the second radio does not run its command. Its record is set again from sample i1 and commanded at origin + i1 D; the DRAM's word i1 is sample i1; one LATE_COMMAND. D = 4.
    let mut o = own_rate(2, 1, 0, vec![], 4);
    o.start(0, LEN4, None);
    o.late(1, 0);
    let origin = o.recording(0);
    o.at_odd_index(origin);
    o.finish();
    let starts = o.of("replay_rx_start");
    assert_eq!(starts.len(), 3, "{starts:?}");
    let ((_, _), (p1, at1)) = (o.share(0), o.share(1));
    let t1 = field(&starts[2], "at=");
    let i1 = ((t1 - origin) / 4) as u64;
    assert!(field(&starts[2], "port=") == p1 as i64 && i1 % 2 == 0 && i1 > 0 && i1 < LEN4 && t1 == origin + 4 * i1 as i64, "{i1} {starts:?}");
    assert_eq!(field(&starts[2], "n="), ((LEN4 - i1) * 4) as i64);
    assert!(o.of("replay_record").contains(&format!("replay_record port={p1} offset={} bytes={}", at1 + 4 * i1, 4 * (LEN4 - i1))), "{:?}", o.of("replay_record"));
    assert_eq!(o.fake.replay_dram(at1 + 4 * i1, 1), [Some(o.fake.rx_content(1, t1, 4))], "the word at i1 is sample i1");
    let late = o.events(kinds::LATE_COMMAND);
    assert_eq!(late.len(), 1);
    assert_eq!((late[0].payload["requested"]["ticks"].as_i64(), late[0].payload["applied"]["ticks"].as_i64()), (Some(origin), Some(t1)), "{:?}", late[0].payload);
    assert_eq!(o.stat("rx_record_samples"), (LEN4 - i1) as i64, "the common interval begins at the late port's first sample");
    o.finish();
    assert_eq!(spans(&o.taken(0, &[0, 1])), grid(i1 as i64, LEN4 as i64, 2_000));
}

#[test]
fn rx4_b02_two_late_ports_are_issued_again_together() {
    // Design 8c RX 6.4: ports found late by one check share one T1 and one LATE_COMMAND, though the second STOP returns 2 ms after the first.
    let mut o = own(2, 1, 0, vec![]);
    o.start(0, LEN, None);
    let origin = o.recording(0);
    o.spy.short_fullness(u64::MAX);
    let (core, time, fake, second_stop) = (o.core.clone(), o.rig._time.clone(), o.fake.clone(), Arc::new(Mutex::new(0)));
    let stopped = second_stop.clone();
    o.spy.on_call_after("replay_rx_stop", 1, move || {
        let later = fake.time_now().unwrap() + 2 * MS;
        go(&core, &time, &fake, later);
        *stopped.lock().unwrap() = later;
    });
    o.drive(200, |o| o.count("replay_rx_start") == 4);
    assert!(o.dev() >= *second_stop.lock().unwrap() + o.w(), "the port STOPped last has its own window too");
    o.spy.short_fullness(0);
    let starts = o.of("replay_rx_start");
    assert_eq!((field(&starts[2], "port="), field(&starts[3], "port=")), (o.share(0).0 as i64, o.share(1).0 as i64), "{starts:?}");
    assert_eq!(field(&starts[2], "at="), field(&starts[3], "at="), "{starts:?}");
    o.finish();
    let i1 = (field(&starts[2], "at=") - origin) / 200;
    assert_eq!((o.events(kinds::LATE_COMMAND).len(), o.stat("rx_record_samples")), (1, LEN as i64 - i1));
    assert_eq!(spans(&o.taken(0, &[0, 1])), grid(i1, LEN as i64, 2_000));
}

#[test]
fn rx4_b03_the_count_decides_whether_a_command_ran() {
    // S9b: nothing but the count says so. A radio that says nothing and recorded nothing by the check is stopped, read again and issued again; no report is asked for.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, LEN, None);
    let origin = o.recording(0);
    o.spy.short_fullness(u64::MAX);
    o.drive(200, |o| o.count("replay_rx_stop") == 1);
    assert!(o.dev() >= origin + 2 * o.w(), "the check is 2 w_r after the start: {}", o.dev() - origin);
    // The silent radio is STOPped before it is commanded again: a radio takes one command.
    assert_eq!(o.count("replay_rx_start"), 1, "{:?}", o.names());
    o.drive(200, |o| o.count("replay_rx_start") == 2);
    o.spy.short_fullness(0);
    assert_eq!(o.count("replay_poll"), 0);
    o.finish();
    assert_eq!(o.events(kinds::LATE_COMMAND).len(), 1);
    // A report of a late command beside words in the port: the words decide.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, LEN, None);
    o.recording(0);
    let report = crate::device::TxReport { code: crate::device::TxCode::TimeError, tick: None, channel: 0 };
    let port = o.share(0).0;
    lock(o.core.replay_block(0)).inject(port, report, 0);
    o.finish();
    assert_eq!((o.count("replay_rx_start"), o.events(kinds::LATE_COMMAND).len(), o.stat("rx_record_samples")), (1, 0, LEN as i64), "{:?}", o.names());
}

#[test]
fn rx4_b04_no_common_interval() {
    // S9c, T1, T8: where the late port cannot be issued again, both radios are stopped and the segment ends with nothing recorded in common.
    // The record is too short for a second start: a LATE_COMMAND, a row, no sample.
    let mut o = own(2, 1, 0, vec![]);
    o.start(0, 2_000, None);
    o.late(1, 0);
    o.finish();
    assert_eq!(o.count("replay_rx_start"), 2, "nothing is issued again: {:?}", o.names());
    assert_eq!((o.events(kinds::LATE_COMMAND).len(), o.stat("rx_record_samples"), o.stat("rx_stops_applied"), o.applied()), (1, 0, 1, 1));
    assert!(o.events(kinds::LATE_COMMAND)[0].payload.get("applied").is_none(), "nothing is issued any more, so no start is told");
    assert_eq!(o.count("replay_rx_stop"), 1, "the late radio is stopped; the other had recorded its whole short range: {:?}", o.names());
    assert_eq!(overflows(&o).iter().map(|row| row.1).collect::<Vec<_>>(), [2_000], "no common interval: the whole segment is lost");
    assert!(o.count("replay_play") == 0 && o.taken(0, &[0, 1]).is_empty(), "{:?}", o.names());
    // A Stop before the check, and a Stop between the check and the second read: the cut is not the record's own end, so nothing is told late.
    for stopped in [false, true] {
        let mut o = own(1, 1, 0, vec![]);
        o.start(0, LEN, None);
        o.late(0, 0);
        let origin = o.recording(0);
        if stopped {
            o.drive(200, |o| o.count("replay_rx_stop") == 1);
        }
        (o.stop_fn(0))();
        o.finish();
        assert_eq!((o.count("replay_rx_start"), o.events(kinds::LATE_COMMAND).len(), o.stat("rx_record_samples")), (1, 0, 0), "stopped={stopped} {:?}", o.names());
        let cut = (rx_stops(&o)[0] - origin) / 200;
        assert_eq!(overflows(&o), [(o.core.at(origin), cut as u64)], "a segment that recorded nothing is lost up to its cut (stopped={stopped})");
    }
    // The record ends after the check and before a second start could: the late radio is given up and the other, still recording, is stopped with it.
    let mut o = own(2, 1, 0, vec![]);
    let samples = ((3 * o.w() + o.core.ticks(ezsdr_radio::timeline::start_lead_ns(&o.core.description.timing)) / 2) / 400 * 2) as u64;
    o.start(0, samples, None);
    o.late(1, 0);
    o.finish();
    assert_eq!((o.count("replay_rx_start"), o.count("replay_rx_stop"), o.stat("rx_record_samples")), (2, 2, 0), "{:?}", o.names());
    // S9c: the second issue is late too: no third, one LATE_COMMAND, no common interval.
    let mut o = own(2, 1, 0, vec![]);
    o.start(0, LEN, None);
    o.late(1, 0);
    let (core, time, fake) = (o.core.clone(), o.rig._time.clone(), o.fake.clone());
    let lead = core.ticks(ezsdr_radio::timeline::start_lead_ns(&core.description.timing));
    o.spy.on_call_after("replay_rx_start", 2, move || {
        let past = fake.time_now().unwrap() + lead + MS;
        go(&core, &time, &fake, past);
    });
    o.finish();
    assert_eq!((o.count("replay_rx_start"), o.events(kinds::LATE_COMMAND).len(), o.stat("rx_record_samples")), (3, 1, 0), "{:?}", o.names());
    assert_eq!(overflows(&o).iter().map(|row| row.1).collect::<Vec<_>>(), [LEN], "one loss for the stream, not one a port");
    // Two late ports, and the first one's second read fails: the segment is given up, so the other is not issued again and nothing is told late.
    let mut o = own(2, 1, 0, vec![]);
    o.start(0, LEN, None);
    o.recording(0);
    o.spy.short_fullness(u64::MAX);
    o.drive(200, |o| o.count("replay_rx_stop") == 2);
    o.spy.fail_after("replay_fullness", 0);
    o.drive(200, |o| o.states()[0] != "recording");
    assert_eq!((o.count("replay_rx_start"), o.count("replay_rx_stop"), o.events(kinds::LATE_COMMAND).len()), (2, 2, 0), "{:?}", o.names());
    assert_eq!(o.core.unusable_port().map(|(port, _)| port), Some(o.share(0).0));
    // An orderly end after the bound of a short late record: nothing is issued or told late.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, 400, None);
    o.late(0, 0);
    let origin = o.recording(0);
    assert!(o.dev() > origin + 400 * 200, "the bound has passed");
    (o.end_fn(StopMode::Orderly))();
    o.finish();
    assert_eq!((o.count("replay_rx_start"), o.events(kinds::LATE_COMMAND).len()), (1, 0), "{:?}", o.names());
    // T8: the Run ends before the check: the rows and the one loss, no other event.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, LEN, None);
    o.late(0, 0);
    o.recording(0);
    (o.end_fn(StopMode::Orderly))();
    o.finish();
    assert_eq!((o.states(), o.events(kinds::LATE_COMMAND).len(), o.events(kinds::RX_UNREAD).len(), o.applied()), (vec!["ended"], 0, 0, 1));
    assert_eq!(o.events(kinds::RX_OVERFLOW).len(), 1);
}

#[test]
fn ur_17_a_loss_in_the_second_issue_tells_no_late_command() {
    // The first port is issued again, and the loss comes in the second's: nothing is told of the start.
    for (port, published) in [(0, false), (1, false), (1, true)] {
        let mut o = own(2, 1, 0, vec![]);
        o.start(0, LEN, None);
        o.recording(0);
        o.spy.short_fullness(u64::MAX);
        if published {
            // Another owner's loss, after every call succeeded.
            let core = o.core.clone();
            crate::provider::test_support::probe(&o.core, "rx_replay_before_late_command", move |_| core.device_lost(Some(0), "test: lost"));
        } else {
            o.spy.lose_after("replay_rx_start", port);
        }
        o.drive(200, |o| o.core.is_lost());
        assert_eq!(o.count("replay_rx_start"), 2 + port + 1, "{port}: {:?}", o.names());
        assert!(o.core.is_lost() && o.events(kinds::LATE_COMMAND).is_empty(), "{port}: {:?}", o.names());
    }
}

/// The time and `lost` of each `RX_OVERFLOW`, which must name an overrun.
fn overflows(o: &Own) -> Vec<(TimePoint, u64)> {
    o.events(kinds::RX_OVERFLOW)
        .iter()
        .map(|event| {
            let payload = RxOverflowPayload::from_payload(&event.payload).unwrap();
            assert_eq!(payload.cause, ezsdr_radio::payloads::RxOverflowCause::Overrun);
            (event.time, payload.lost)
        })
        .collect()
}

#[test]
fn rx4_b04_a_second_start_that_did_not_run_either_loses_the_whole_segment() {
    // KL-64: a radio that runs neither start command records nothing. The loss is told, with one segment booked and with a second behind it, which records as usual.
    for segments in [1, 2] {
        let mut o = own(1, 1, 0, vec![]);
        o.start(0, LEN, None);
        if segments == 2 {
            o.start(0, 400, None);
        }
        o.late(0, 0);
        let (core, time, fake) = (o.core.clone(), o.rig._time.clone(), o.fake.clone());
        let lead = core.ticks(ezsdr_radio::timeline::start_lead_ns(&core.description.timing));
        o.spy.on_call_after("replay_rx_start", 1, move || {
            let past = fake.time_now().unwrap() + lead + MS;
            go(&core, &time, &fake, past);
        });
        let origin = o.recording(0);
        o.finish();
        if segments == 2 {
            o.drive(2_000, |o| o.stat("rx_record_samples") > 0 && o.states()[0] == "idle");
        }
        assert_eq!((o.events(kinds::LATE_COMMAND).len(), o.stat("rx_record_samples")), (1, if segments == 2 { 400 } else { 0 }), "{:?}", o.names());
        assert_eq!(overflows(&o), [(o.core.at(origin), LEN)], "segments={segments}");
        assert_eq!(o.taken(0, &[0]).iter().map(|got| got.len).sum::<i64>(), if segments == 2 { 400 } else { 0 });
    }
}

#[test]
fn rx4_b05_a_stop_waits_for_the_words_up_to_the_cut() {
    // S6, design 8c RX 6.3: after a Stop the radio is stopped only once its count holds every word up to the cut (or w_r past it); no tail is reported for a record that reached its cut.
    for n in [1, 200, 2040] {
        let mut o = own_rate(1, 1, 0, vec![], n);
        o.start(0, 1_000_000, None);
        let origin = o.recording(0);
        o.at(origin + 500 * n);
        o.pass();
        (o.stop_fn(0))();
        let cut = lock(&o.core.streams).line(stream_key(Dir::Rx, 0)).unwrap().plan[0].cut.unwrap();
        let at = Arc::new(Mutex::new((0, 0)));
        let (fake, seen, (port, start)) = (o.fake.clone(), at.clone(), o.share(0));
        o.spy.on_call("replay_rx_stop", move || {
            *seen.lock().unwrap() = (fake.time_now().unwrap(), fake.replay_fullness(port).unwrap());
            let _ = start;
        });
        o.finish();
        let (stopped, bytes) = *at.lock().unwrap();
        assert!(stopped >= origin + cut * n, "n={n}: stopped at {stopped}, cut {}", origin + cut * n);
        assert!(bytes / 8 >= stop_words(0, cut as u64, 1_000_000, 2) || stopped >= origin + cut * n + o.w(), "n={n}: {bytes} bytes for a cut at {cut}");
        assert_eq!(o.stat("rx_record_samples"), cut, "n={n}");
        assert!(o.events(kinds::RX_OVERFLOW).is_empty(), "n={n}");
    }
}

#[test]
fn rx4_b06_a_command_at_the_edges_of_its_start() {
    // RM-25, design 8c RX 6.1: a command before the origin is sent (with START_LEAD_SHORT under the declared lead); at or after it, neither a command nor a STOP: the radio is read and issued again.
    for (before, sent, short) in [(MS * 100, true, false), (1, true, true), (0, false, false), (-1, false, false)] {
        let mut o = own(1, 1, 0, vec![]);
        o.start(0, LEN, None);
        let (core, time, fake, once) = (o.core.clone(), o.rig._time.clone(), o.fake.clone(), AtomicBool::new(false));
        probe(&o.core, "rx_replay_before_command", move |_| {
            if !once.swap(true, Ordering::SeqCst) {
                let origin = lock(&core.streams).line(stream_key(Dir::Rx, 0)).unwrap().plan[0].origin;
                let at = origin - before;
                if at > fake.time_now().unwrap() {
                    go(&core, &time, &fake, at);
                }
            }
        });
        o.pass();
        assert_eq!(o.count("replay_rx_start"), usize::from(sent), "{before}");
        assert_eq!(o.events(kinds::START_LEAD_SHORT).len(), usize::from(short), "{before}");
        assert_eq!(o.count("replay_rx_stop"), 0, "{before}");
        o.finish();
        assert_eq!(o.count("replay_rx_start"), 1, "{before}: {:?}", o.names());
        assert_eq!(o.events(kinds::LATE_COMMAND).len(), usize::from(!sent), "{before}");
        assert_eq!(o.stat("rx_record_samples") == LEN as i64, sent, "{before}");
        assert_eq!(spans(&o.taken(0, &[0])), grid(LEN as i64 - o.stat("rx_record_samples"), LEN as i64, 2_000), "{before}");
    }
    // The origin passes between the two ports' commands: one is sent, the other not.
    let mut o = own(2, 1, 0, vec![]);
    o.start(0, LEN, None);
    let (core, time, fake, turn) = (o.core.clone(), o.rig._time.clone(), o.fake.clone(), std::sync::atomic::AtomicUsize::new(0));
    probe(&o.core, "rx_replay_before_command", move |_| {
        if turn.fetch_add(1, Ordering::SeqCst) == 1 {
            let origin = lock(&core.streams).line(stream_key(Dir::Rx, 0)).unwrap().plan[0].origin;
            go(&core, &time, &fake, origin);
        }
    });
    o.pass();
    assert_eq!(o.count("replay_rx_start"), 1);
    o.finish();
    assert_eq!((o.count("replay_rx_start"), o.events(kinds::LATE_COMMAND).len()), (2, 1));
}

#[test]
fn rx4_b07_the_run_s_end_while_recording() {
    // S16, S16c: an orderly end stops the radios once their counts reach the end, and reports what was recorded as unread; an abort stops at once and reports nothing. Both are bounded by the host's
    // clock, also when the device's stands still.
    for (mode, frozen) in [(StopMode::Orderly, false), (StopMode::Abort, false), (StopMode::Orderly, true), (StopMode::Abort, true)] {
        let mut o = own(2, 2, 0, vec![]);
        o.start(0, 1_000_000, None);
        o.start(1, 1_000_000, None);
        let origin = o.recording(0).max(o.recording(1));
        o.drive(300, |o| o.dev() >= origin + 40 * MS);
        if frozen {
            // The device's clock stands still while the host's goes on: the end's instant is far ahead of what the device reads.
            o.spy.freeze_time();
            o.drive(600, |o| o.dev() >= origin + 340 * MS);
        }
        (o.end_fn(mode))();
        let from = o.fake.host().now();
        o.finish();
        let took = o.core.ticks(i64::try_from((o.fake.host().now() - from).as_nanos()).unwrap());
        assert_eq!(o.states(), ["ended", "ended"], "{mode:?} frozen={frozen}");
        // A device clock that stands still is waited out for 100 ms, once.
        assert!(took <= 6 * o.w() + if frozen { 100 * MS } else { 0 }, "{mode:?} frozen={frozen}: {took} ticks");
        assert_eq!(o.count("replay_rx_stop"), 2, "{:?}", o.names());
        assert!(!o.names().iter().any(|n| n == "replay_play" || n == "replay_recv" || n == "replay_record_restart"), "no readout and no sweep: {:?}", o.names());
        let unread: u64 = o.events(kinds::RX_UNREAD).iter().map(|e| e.payload["lost"].as_u64().unwrap()).sum();
        match mode {
            StopMode::Abort => assert_eq!((unread, o.stat("rx_unread_samples"), o.applied(), o.stat("rx_stops_applied")), (0, 0, 0, 2), "frozen={frozen}"),
            _ => {
                assert_eq!((o.events(kinds::RX_UNREAD).len(), o.applied()), (2, 2), "frozen={frozen}");
                assert!(unread > 0 && unread as i64 == o.stat("rx_record_samples") && unread as i64 == o.stat("rx_unread_samples"), "frozen={frozen}: {unread}");
            }
        }
        // The owner's thread ends on its `Shutdown`.
        for (owner, cmds) in o.owners.drain(..).zip(&o.cmds) {
            cmds.send(RxCmd::Shutdown(mode)).unwrap();
            owner.run();
        }
    }
    // The device's clock stands still and no word arrives: an ended Run waits w_r past the cut and 100 ms for the clock, and no more.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, 1_000_000, None);
    let origin = o.recording(0);
    o.drive(100, |o| o.dev() >= origin + 5 * MS);
    o.spy.short_fullness(u64::MAX);
    o.spy.freeze_time();
    (o.end_fn(StopMode::Orderly))();
    let from = o.fake.host().now();
    o.finish();
    let took = o.core.ticks(i64::try_from((o.fake.host().now() - from).as_nanos()).unwrap());
    assert!(took <= 6 * o.w() + 100 * MS, "{took} ticks");
}

#[test]
fn rx4_b08_a_loss_and_a_failure_at_every_call() {
    // UR-29, design 8c RX 6.6: each device call of a two-port record, its late re-issue and its Stop fails once, lost or not. A loss: no call after it, no tail. A failure: the owner comes to rest, and a
    // radio it could not be sure of makes the radio unusable or is refused.
    let script = |o: &mut Own| {
        o.start(0, LEN, None);
        o.late(1, 0);
        o.pass();
        o.drive(400, |o| o.count("replay_rx_start") >= 3 || o.states()[0] != "recording");
        (o.stop_fn(0))();
        o.drive(2_000, |o| ["idle", "ended", "lost"].contains(&o.states()[0]));
    };
    let calls = {
        let mut o = own(2, 1, 0, vec![]);
        script(&mut o);
        o.names()
    };
    assert!(["replay_record", "replay_fullness", "replay_rx_start", "replay_rx_stop"].iter().all(|name| calls.iter().any(|call| call == name)), "{calls:?}");
    // Where each row of the table begins in the calls: the two commands, the drain, the sweep.
    let second_start = calls.iter().enumerate().filter(|(_, call)| *call == "replay_rx_start").nth(1).unwrap().0;
    let drain = calls.iter().position(|call| call == "replay_poll").unwrap();
    let mut seen = BTreeMap::<String, usize>::new();
    for (i, name) in calls.iter().enumerate() {
        let nth = *seen.entry(name.clone()).and_modify(|n| *n += 1).or_insert(0);
        let name: &'static str = ["replay_record", "replay_fullness", "replay_rx_start", "replay_rx_stop", "replay_poll"].iter().find(|n| *n == name).unwrap_or_else(|| panic!("{name}"));
        for lost in [true, false] {
            let mut o = own(2, 1, 0, vec![]);
            // The ports whose record was full when the call failed: they need no STOP.
            let full = Arc::new(Mutex::new(Vec::new()));
            let (seen_full, fake, shares) = (full.clone(), o.fake.clone(), [o.share(0), o.share(1)]);
            o.spy.on_call_after(name, nth, move || {
                for (port, start) in shares {
                    fake.replay_fullness(port).unwrap();
                    if fake.replay_dram(start + 4 * (LEN - 1), 1)[0].is_some() {
                        seen_full.lock().unwrap().push(port);
                    }
                }
            });
            if lost {
                o.spy.lose_after(name, nth)
            } else {
                o.spy.fail_after(name, nth)
            }
            script(&mut o);
            let what = format!("{name} #{nth} lost={lost}: {:?}", o.names());
            if lost {
                assert!(o.core.is_lost(), "{what}");
                assert_eq!(o.states(), ["lost"], "{what}");
                assert_eq!(o.names().iter().enumerate().filter(|(_, n)| *n == name).nth(nth).unwrap().0 + 1, o.names().len(), "no call after the lost one: {what}");
                // The record had nothing in common with the late port: its loss is told as it heads the queue, so a call lost after the settling drain is lost after the tail.
                assert!(o.events(kinds::RX_UNREAD).is_empty(), "{what}");
                assert_eq!(o.events(kinds::RX_OVERFLOW).len(), usize::from(i > drain), "{what}");
                continue;
            }
            assert!(!o.core.is_lost(), "{what}");
            assert_eq!(o.states(), ["idle"], "{what}");
            o.stopped(&o.spy, &full.lock().unwrap(), &what);
            let failed = o.lines().into_iter().filter(|line| line.split(' ').next() == Some(name)).nth(nth).unwrap();
            let port = failed.split(' ').find_map(|part| part.strip_prefix("port=")).map(|p| p.trim_start_matches("Some(").trim_end_matches(')').parse::<usize>().unwrap());
            let unusable = o.core.unusable_port().map(|(port, _)| port);
            let refused = o.refusals().len();
            if name == "replay_poll" {
                assert_eq!((refused, unusable), (0, None), "{what}");
            } else if i <= second_start {
                assert_eq!((refused, unusable), (1, None), "before a command, or of it: refused and usable: {what}");
            } else if i < drain {
                assert_eq!((refused, unusable), (0, port), "after the command: that port unusable: {what}");
            } else {
                assert!(refused == 0 && unusable.is_some(), "a sweep's failure leaves the radio unusable: {what}");
            }
        }
    }
}

#[test]
fn rx4_b09_a_port_that_never_quiets() {
    // T6, UR-17: a radio that ignores its STOP keeps recording; 4 w_r later the port is unusable, however its count moves, every later start is refused, and `cleanup` keeps the device.
    let mut o = own(1, 1, 1, vec![FakeFault::ReplayRadioStopIgnored(0, 0)]);
    o.start(0, 1_000_000, None);
    let origin = o.recording(0);
    o.drive(200, |o| o.dev() >= origin + 5 * MS);
    (o.stop_fn(0))();
    let from = o.dev();
    o.drive(2_000, |o| o.count("replay_rx_stop") == 1);
    let stopped = o.dev();
    o.drive(2_000, |o| o.core.unusable_port().is_some());
    assert!(o.dev() - stopped <= 4 * o.w(), "unusable within 4 w_r of the STOP: {} after {}, {from}", o.dev() - stopped, 4 * o.w());
    o.finish();
    let (port, why) = o.core.unusable_port().unwrap();
    let text = format!("UR-17: Replay port {port} did not stop recording; the radio is not usable until the device is opened again");
    assert_eq!(super::tx::text::unusable_for(port, why), text);
    // Nothing of the record is counted: the whole of it up to the cut is told lost.
    assert_eq!((o.stat("rx_record_samples"), o.events(kinds::RX_OVERFLOW).len()), (0, 1));
    assert_eq!((o.count("replay_play"), o.stat("rx_readout_retries")), (0, 0), "an empty record is not read");
    let starts = o.count("replay_rx_start");
    let id = o.start(0, LEN, None);
    o.drive(500, |o| !o.refusals().is_empty());
    assert_eq!(o.refusals(), [(Some(id), text.clone())]);
    assert_eq!(o.count("replay_rx_start"), starts);
    // A transmit repeat is refused with the same text.
    let id = o.repeat();
    o.drive(500, |o| o.refusals().iter().any(|(refused, _)| *refused == Some(id)));
    assert!(o.refusals().contains(&(Some(id), text)), "{:?}", o.refusals());
    o.rig.radio.cleanup();
    assert_eq!(o.spy.mark_losts(), 1);
    // A transmit port that did not stop refuses a receive start, with the transmit's text.
    let mut o = own(1, 1, 1, vec![]);
    o.repeat();
    o.drive(500, |o| o.count("replay_play") > 1);
    o.spy.fail_always("replay_stop");
    let node = o.core.stream_node(Dir::Tx, 0);
    o.control.lock().unwrap().book(Dispatched::new(ActionId(700), Action::Stop { target: Some(target_of(&node)) }, Some(node)));
    o.drive(5_000, |o| o.core.unusable_port().is_some());
    let (port, why) = o.core.unusable_port().unwrap();
    let id = o.start(0, LEN, None);
    o.drive(500, |o| o.refusals().iter().any(|(refused, _)| *refused == Some(id)));
    assert!(o.refusals().contains(&(Some(id), super::tx::text::unusable_for(port, why))), "{:?}", o.refusals());
    assert!(!super::tx::text::unusable_for(port, why).starts_with("UR-17"), "{why:?}");
    assert_eq!(o.count("replay_rx_start"), 0);
    // This test leaves a repeat playing on purpose (the spy swallows every STOP): the Fake's drop check is told so.
    let _ = o.fake.take_replay_unconfirmed();
}

#[test]
fn rx4_b10_the_first_clock_is_prepare_s_and_each_next_one_new() {
    // RM-3, RM-25: the first segment records under the clock `prepare` declared, a later one under a new one; its first block registers it and it ends at the cut. A segment that published nothing
    // registers none.
    let mut o = own(1, 1, 0, vec![]);
    let probe_id = |o: &Own| o.core.clocks.declare_sample_clock(o.core.stream_node(Dir::Rx, 0), o.core.root, Rational::new(200, 1).unwrap()).unwrap().id();
    let before = probe_id(&o);
    o.start(0, LEN, None);
    o.finish();
    let first = probe_id(&o);
    o.start(0, LEN, None);
    o.finish();
    let second = probe_id(&o);
    let next = probe_id(&o);
    assert!(o.core.clocks.get(o.handles[0].id()).is_ok(), "registered by the first block");
    let records = o.core.clocks.sample_clock_records();
    let lengths: Vec<i64> = records.iter().map(|record| record.ended_at.expect("ended").ticks_in(record.root).unwrap() - record.origin.ticks_in(record.root).unwrap()).collect();
    assert_eq!(lengths, [LEN as i64 * 200; 2], "each ends at its cut");
    assert_eq!(o.count("replay_rx_start"), 2);
    // The ids are handed out in order: none between the first two probes, one (the second segment's) between the next two.
    assert_eq!((id_gap(before, first), id_gap(first, second), id_gap(second, next)), (1, 2, 1));
    // A first segment at another ratio than `prepare`'s declares its own.
    let mut o = own(1, 1, 0, vec![]);
    let other = o.core.clocks.declare_sample_clock(o.core.stream_node(Dir::Rx, 0), o.core.root, Rational::new(400, 1).unwrap()).unwrap();
    let (_, receiver) = channel();
    o.owners[0] = ReplayRx::new(o.core.clone(), 0, receiver, Some(other), Channels::first(1));
    let before = probe_id(&o);
    o.start(0, LEN, None);
    o.finish();
    assert_eq!(id_gap(before, probe_id(&o)), 2);
}

#[test]
fn rm_45_a_recorded_segment_s_clock_has_the_frequency_read_back_for_it() {
    // Two channels of one stream at their own frequencies, in block order, and channel 0 retuned between the segments: the first segment's clock is `prepare`'s, the second is
    // declared for it.
    let mut o = own(2, 1, 0, vec![FakeFault::RxTunesOff(7.0)]);
    for values in [[(0, 2.0e9), (1, 3.0e9)].as_slice(), &[(0, 2.4e9)]] {
        for (c, hz) in values {
            let node = o.core.id.clone();
            let (key, value) = (Key::parse(&format!("radio.rx.c{c}.frequency_hz")).unwrap(), Value::num(*hz).unwrap());
            let action = Action::UpdateParameter { target: target_of(&node), key, value, class: ezsdr_kernel::module_api::UpdateClass::Cold, at: None };
            o.control.lock().unwrap().book(Dispatched::new(ActionId(o.next_id), action, Some(node)));
            o.next_id += 1;
        }
        o.start(0, LEN, None);
        o.finish();
    }
    assert!(o.refusals().is_empty(), "{:?}", o.refusals());
    let read: Vec<_> = o.core.clocks.sample_clock_records().iter().map(ezsdr_radio::rx_clock_frequencies).collect();
    assert_eq!(read, [Some(vec![2_000_000_007.0, 3_000_000_007.0]), Some(vec![2_400_000_007.0, 3_000_000_007.0])]);
}

fn id_gap(a: ClockDomainId, b: ClockDomainId) -> i64 {
    let number = |id: ClockDomainId| format!("{id:?}").chars().filter(char::is_ascii_digit).collect::<String>().parse::<i64>().unwrap();
    number(b) - number(a)
}

#[test]
fn rx4_b11_a_record_shorter_than_the_window() {
    // A record shorter than w_r: on time it is whole; late there is no room to issue it again; words that arrive between the check and the second read are the record, from its first sample.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, 400, None);
    o.finish();
    assert_eq!((o.stat("rx_record_samples"), o.events(kinds::LATE_COMMAND).len()), (400, 0));
    assert_eq!(spans(&o.taken(0, &[0])), [(0, 400)]);
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, 400, None);
    o.late(0, 0);
    o.finish();
    assert_eq!((o.stat("rx_record_samples"), o.events(kinds::LATE_COMMAND).len(), o.count("replay_rx_start")), (0, 1, 1));
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, 400, None);
    o.spy.short_fullness(u64::MAX);
    // The count reads nothing at the check: stopped there, 2 w_r after the start, and read again.
    let origin = o.recording(0);
    o.drive(400, |o| o.count("replay_rx_stop") == 1);
    let after = o.dev() - (origin + 2 * o.w());
    assert!((0..MS).contains(&after), "the STOP is at the check: {after} past it");
    o.spy.short_fullness(0);
    o.finish();
    assert_eq!((o.stat("rx_record_samples"), o.events(kinds::LATE_COMMAND).len(), o.count("replay_rx_start")), (400, 0, 1), "{:?}", o.names());
    assert_eq!(spans(&o.taken(0, &[0])), [(0, 400)]);
}

#[test]
fn rx4_b12_something_happens_between_every_two_steps() {
    // Design 8c RX 6: a Stop, either end or a loss at each boundary of the start and of the second issue. Every commanded radio is stopped or ran out, a loss makes no later call, the other stream
    // goes on.
    for boundary in ["configured", "between", "commanded", "rechecking"] {
        for what in ["stop", "orderly", "abort", "loss"] {
            // Two ports of device 0 on stream 0, and stream 1 on device 1, booked behind it.
            let mut o = build(Setup { rx: vec!["0:A:ubx:0", "0:B:ubx:0", "1:A:ubx:0"], stream_of: vec![0, 0, 1], devices: 2, ..Setup::default() });
            let act: Box<dyn Fn() + Send + Sync> = match what {
                "stop" => Box::new(o.stop_fn(0)),
                "orderly" => Box::new(o.end_fn(StopMode::Orderly)),
                "abort" => Box::new(o.end_fn(StopMode::Abort)),
                _ => {
                    let core = o.core.clone();
                    Box::new(move || core.device_lost(Some(0), "test: lost"))
                }
            };
            o.start(0, LEN, None);
            o.start(1, LEN, None);
            match boundary {
                "configured" => {
                    let once = AtomicBool::new(false);
                    probe(&o.core, "rx_replay_before_first_command", move |_| {
                        if !once.swap(true, Ordering::SeqCst) {
                            act();
                        }
                    });
                }
                "between" => o.spy.on_call_after("replay_rx_start", 0, act),
                "commanded" => o.spy.on_call_after("replay_rx_start", 1, act),
                _ => {
                    o.late(1, 0);
                    o.spy.on_call("replay_rx_stop", act);
                }
            }
            let at = format!("{boundary} {what}");
            o.owners[0].pass();
            if boundary != "rechecking" && what != "loss" {
                assert_eq!(lock(&o.core.streams).first_undelivered(stream_key(Dir::Rx, 0)), None, "a segment that left the plan is not marked started: {at}");
            }
            o.finish();
            let at = format!("{at}: {:?}", o.names());
            let rest = match what {
                "stop" => "idle",
                // An end before the first command leaves the owner where it was.
                "orderly" | "abort" if boundary == "configured" => "idle",
                "loss" => "lost",
                _ => "ended",
            };
            assert_eq!(o.states()[0], rest, "{at}");
            assert!(o.refusals().is_empty(), "{at}");
            if boundary == "configured" {
                assert_eq!(o.count("replay_rx_start"), 0, "{at}");
            }
            if what != "loss" {
                o.stopped(&o.spy, &[], &at);
            }
            if what == "stop" {
                let behind = o.rig.spies[1].log().split_off(o.armed[1]).iter().filter(|line| line.starts_with("replay_rx_start ")).count();
                assert_eq!((o.states()[1], behind), ("idle", 1), "the stream behind goes on: {at}");
                let starts = o.count("replay_rx_start");
                o.start(0, LEN, None);
                o.finish();
                assert_eq!(o.count("replay_rx_start"), starts + 2, "the next segment records: {at}");
            }
        }
    }
}

#[test]
fn rx4_b13_a_refused_segment() {
    // T7: a configure that fails is refused by its Action's id and the next `start_rx` records; a SampleClock that cannot be declared is refused before any command.
    let mut o = own(1, 1, 0, vec![]);
    o.spy.fail_after("apply", 0);
    let id = o.start(0, LEN, None);
    let order = lock(&o.core.streams).line(stream_key(Dir::Rx, 0)).unwrap().plan[0].by.unwrap();
    o.finish();
    let refusals = o.refusals();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert_eq!(refusals[0].0, Some(id));
    let queued = lock(&o.core.streams).rx_readouts.queue(&[(0, replay::Readout { order, ready: 0, dur: 1 })]);
    assert!(queued.is_empty(), "the refused order is off the queue for good: {queued:?}");
    assert_eq!((o.count("replay_rx_start"), o.count("replay_record")), (0, 0), "{:?}", o.names());
    o.start(0, LEN, None);
    o.finish();
    assert_eq!((o.count("replay_rx_start"), o.stat("rx_record_samples")), (1, LEN as i64));
    assert_eq!(spans(&o.taken(0, &[0])), grid(0, LEN as i64, 2_000));
    let top = ClockDomainId::local(u32::MAX - 1);
    o.core.clocks.register(ezsdr_kernel::time::ClockDomain::root(top, Rational::new(3, 1).unwrap(), ezsdr_kernel::time::EpochRef::Arbitrary { set_by: "test".to_owned() })).unwrap();
    let id = o.start(0, LEN, None);
    o.finish();
    assert_eq!(o.refusals().last().unwrap().0, Some(id), "{:?}", o.refusals());
    assert!(o.refusals().last().unwrap().1.starts_with("UR-25: "), "{:?}", o.refusals());
    assert_eq!(o.count("replay_rx_start"), 1, "no command without a clock");
}

#[test]
fn rx4_b14_words_left_in_a_port_send_it_back_to_the_sweep() {
    // Design 8c RX 6.1: a count above zero after the record is set. Once: swept and begun again. Again: the port is unusable and the segment refused. At the second issue: the port records nothing.
    let mut o = own(1, 1, 0, vec![]);
    o.spy.fullness_over_next(1);
    o.start(0, LEN, None);
    o.finish();
    o.finish();
    assert_eq!((o.count("replay_record") >= 3, o.count("replay_rx_start"), o.stat("rx_record_samples")), (true, 1, LEN as i64), "a sweep, then the record: {:?}", o.names());
    assert_eq!(spans(&o.taken(0, &[0])), grid(0, LEN as i64, 2_000));
    assert!(o.refusals().is_empty());
    let mut o = own(2, 2, 0, vec![]);
    // Every record is found with words in it: the read that follows each `replay_record`, and no read of a sweep.
    let spy = o.spy.clone();
    o.spy.on_each_call(move |name| {
        if name == "replay_record" {
            spy.fullness_over_next(1);
        }
    });
    let first = o.start(0, LEN, None);
    let second = o.start(1, LEN, None);
    o.finish();
    o.finish();
    let reasons = o.refusals();
    assert!(reasons.iter().any(|(id, reason)| *id == Some(first) && reason.starts_with("UR-17: Replay port")), "{reasons:?}");
    assert!(reasons.iter().any(|(id, _)| *id == Some(second)), "the other stream's start is answered too: {reasons:?}");
    assert_eq!((reasons.len(), o.count("replay_rx_start")), (2, 0), "{reasons:?}");
    // At the second issue.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, LEN, None);
    o.late(0, 0);
    o.recording(0);
    o.drive(200, |o| o.count("replay_rx_stop") == 1);
    let spy = o.spy.clone();
    o.spy.on_call("replay_record", move || spy.fullness_over_next(1));
    o.finish();
    assert_eq!((o.count("replay_rx_start"), o.stat("rx_record_samples"), o.events(kinds::LATE_COMMAND).len()), (1, 0, 1), "{:?}", o.names());
}

#[test]
fn rx4_b15_the_second_issue_names_its_own_port_and_range() {
    // With a transmit channel beside it, the receive port is the second: the offset, the length and the command are its share's.
    let mut o = own(1, 1, 1, vec![]);
    o.start(0, LEN, None);
    o.late(0, 0);
    let origin = o.recording(0);
    o.finish();
    let (port, start) = o.share(0);
    assert_eq!(port, 1);
    let again = &o.of("replay_rx_start")[1];
    let i1 = ((field(again, "at=") - origin) / 200) as u64;
    assert_eq!((field(again, "port="), field(again, "n=")), (1, ((LEN - i1) * 200) as i64));
    assert_eq!(o.of("replay_record")[1], format!("replay_record port=1 offset={} bytes={}", start + 4 * i1, 4 * (LEN - i1)));
    // Two devices with different port counts: device 0 has a transmit and a receive port, device 1 two receive ports. Each command and span reaches its own device and port.
    let mut o = build(Setup { rx: vec!["0:A:ubx:0", "1:A:ubx:0", "1:B:ubx:0"], tx: vec!["0:A:ubx:0"], stream_of: vec![0, 1, 1], devices: 2, n: 4, ..Setup::default() });
    assert_eq!([o.core.rx_place(0), o.core.rx_place(1), o.core.rx_place(2)], [(0, 1), (1, 0), (1, 1)]);
    o.start(0, LEN4, None);
    o.start(1, LEN4, None);
    let device1 = o.rig.spies[1].clone();
    let before = device1.log().len();
    o.late(0, 0);
    let origin = o.recording(0);
    o.at_odd_index(origin);
    o.finish();
    let starts = o.of("replay_rx_start");
    let i1 = ((field(&starts[1], "at=") - origin) / 4) as u64;
    assert_eq!((starts.len(), field(&starts[1], "port="), i1 % 2), (2, 1, 0), "{starts:?}");
    assert_eq!(o.of("replay_record")[1], format!("replay_record port=1 offset={} bytes={}", o.share(0).1 + 4 * i1, 4 * (LEN4 - i1)));
    let lines: Vec<String> = device1.log()[before..].iter().filter(|line| line.starts_with("replay_rx_start") || line.starts_with("replay_record ")).cloned().collect();
    for (port, offset) in [o.share(1), o.share(2)] {
        assert!(lines.contains(&format!("replay_record port={port} offset={offset} bytes={}", 4 * LEN4)), "{lines:?}");
        assert!(lines.iter().any(|line| line.starts_with(&format!("replay_rx_start port={port} "))), "{lines:?}");
    }
}

#[test]
fn rx4_b19_a_start_passing_between_two_commands_is_one_late_command() {
    // UR-17: the first port's radio gets its command too late and the second is not commanded at all. Both are issued again in one turn, at one sample, with one event.
    let mut o = own(2, 1, 0, vec![]);
    o.start(0, LEN, None);
    o.late(0, 0);
    o.finish();
    let starts = o.of("replay_rx_start");
    assert_eq!(starts.len(), 3, "{starts:?}");
    assert_eq!((field(&starts[1], "port="), field(&starts[2], "port=")), (0, 1), "{starts:?}");
    assert_eq!(field(&starts[1], "at="), field(&starts[2], "at="), "one sample: {starts:?}");
    assert_eq!(o.events(kinds::LATE_COMMAND).len(), 1, "{:?}", o.names());
}

#[test]
fn rx4_b16_an_overrun_near_the_end() {
    // Design 8c RX 2.2: the last word of an overrun may be partial. Overrun at n-1: the port's count is full and the record whole; at n-2 and n-3: the last word is not counted as sound.
    for (back, sound) in [(1, 4_000), (2, 3_996), (3, 3_996)] {
        let mut o = own(1, 1, 0, vec![FakeFault::ReplayRecordOverrun(0, 4_000 - back)]);
        assert_eq!(o.share(0).0, 0);
        o.start(0, 4_000, None);
        o.finish();
        assert_eq!(o.stat("rx_record_samples"), sound, "n-{back} {:?}", o.names());
    }
    // A second issue at i1: the index counts from the second command's first sample.
    let run = |faults: Vec<FakeFault>| {
        let mut o = own(1, 1, 0, faults);
        o.start(0, LEN, None);
        o.late(0, 0);
        let origin = o.recording(0);
        o.finish();
        let i1 = ((field(&o.of("replay_rx_start")[1], "at=") - origin) / 200) as u64;
        (i1, o.stat("rx_record_samples"))
    };
    let (i1, whole) = run(vec![]);
    assert_eq!(whole, (LEN - i1) as i64);
    assert_eq!(run(vec![FakeFault::ReplayRecordOverrun(0, LEN - i1 - 2)]), (i1, (LEN - i1 - 4) as i64), "s = {i1}");
    // A DRAM word of 4 samples: the count is in its words.
    let mut o = build(Setup { replay: FakeReplayConfig { word_bytes: 16, ..replay_config() }, ..Setup::default() });
    assert_eq!(o.core.description.rx_replay.unwrap().record_align_samples, 4);
    o.start(0, 4_000, None);
    o.finish();
    assert_eq!((o.stat("rx_record_samples"), o.count("replay_rx_stop")), (4_000, 0), "{:?}", o.names());
    // One port of two, the other whole: the common interval is the short one's.
    let mut o = own(2, 1, 0, vec![FakeFault::ReplayRecordOverrun(1, 3_998)]);
    o.start(0, 4_000, None);
    o.finish();
    assert_eq!(o.stat("rx_record_samples"), 3_996, "{:?}", o.names());
}

#[test]
fn rx4_b17_the_queue_between_segments_and_streams() {
    // RM-40: a stream's next segment is ready after the readout of the one before it; a settled segment waits for the orders before it; an ended Run stops a sweep and, past its bound, an abort waits for nothing.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, LEN, None);
    o.start(0, LEN, None);
    let plan: Vec<i64> = lock(&o.core.streams).line(stream_key(Dir::Rx, 0)).unwrap().plan.iter().map(|segment| segment.origin).collect();
    let terms = o.core.description.rx_replay.unwrap();
    let readout = o.core.ticks(replay::readout_ns(&terms, LEN * 4));
    let lead = o.core.ticks(ezsdr_radio::timeline::start_lead_ns(&o.core.description.timing));
    assert!(plan[1] >= plan[0] + LEN as i64 * 200 + 2 * o.w() + readout + o.w() + lead, "{plan:?}: a readout is {readout} ticks");
    let mut o = own(2, 2, 0, vec![]);
    o.start(0, 500_000, None);
    o.start(1, 1_000, None);
    o.drive(400, |o| o.states()[1] == "queued");
    let until = o.dev() + 50 * MS;
    o.drive(100, |o| o.dev() >= until);
    assert_eq!(o.states(), ["recording", "queued"], "the second order waits for the first");
    // The end finds a sweep under way.
    o.drive(5_000, |o| o.states()[0] == "sweeping");
    (o.end_fn(StopMode::Orderly))();
    let calls = o.lines().len();
    o.owners[0].pass();
    assert_eq!((o.states()[0], o.lines().len()), ("ended", calls), "{:?}", o.names());
    // An abort after the bound, the record still short: stopped at once, not a window past the cut.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, LEN, None);
    let origin = o.recording(0);
    o.spy.short_fullness(16);
    o.drive(300, |o| o.dev() >= origin + LEN as i64 * 200);
    assert_eq!((o.states()[0], o.count("replay_rx_stop")), ("recording", 0));
    (o.end_fn(StopMode::Abort))();
    o.owners[0].pass();
    assert_eq!((o.states()[0], o.count("replay_rx_stop")), ("ended", 1), "{:?}", o.names());
    // A receive Stop releases the readout queue at its receipt, before it is booked: a booking it removes leaves no readout behind it to start in the past.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, LEN, None);
    o.recording(0);
    let at = o.core.now();
    (o.stop_fn(0))();
    let behind = replay::Readout { order: 99, ready: 0, dur: 1 };
    let queued = lock(&o.core.streams).rx_readouts.queue(&[(0, behind)]);
    assert!(queued.iter().any(|queued| queued.order == 99 && queued.start >= at), "{queued:?}: the Stop was at {at}");
}

#[test]
fn rx4_b07_provider_stop_while_two_owners_record() {
    // UR-16, design 8c RX 6.5: the real `Provider::stop` with both owners' threads recording at D = 2040: both are joined (none detached), within 6 w_r, and no sweep or readout call follows.
    for mode in [StopMode::Orderly, StopMode::Abort] {
        let mut o = build(Setup { rx: vec!["0:A:ubx:0", "0:B:ubx:0"], stream_of: vec![0, 1], n: 2040, ..Setup::default() });
        let (sender, receiver) = channel::<Dispatched>();
        let receiver = Mutex::new(receiver);
        o.rig.radio.prepared.as_mut().unwrap().actions = Arc::new(Queue(receiver));
        let t0 = o.core.at(o.dev());
        o.rig.radio.start(Some(t0)).expect("start");
        for k in 0..2 {
            let node = o.core.stream_node(Dir::Rx, k);
            let params = BTreeMap::from([(Key::parse(ezsdr_radio::RX_SAMPLES).unwrap(), Value::from(1_000_000i64))]);
            let action = Action::Command { target: target_of(&node), ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params, at: None };
            sender.send(Dispatched::new(ActionId(k as u64 + 1), action, Some(node))).unwrap();
        }
        let host = o.fake.host();
        for _ in 0..1_000 {
            if o.count("replay_rx_start") == 2 {
                break;
            }
            host.sleep(Wall::from_millis(1));
            o.at(o.dev());
        }
        assert_eq!(o.count("replay_rx_start"), 2, "{:?}", o.names());
        // Both record: 150 ms, seven packets, past the later origin.
        let recorded = o.origin(0).max(o.origin(1)) + 150 * MS;
        while o.dev() < recorded {
            host.sleep(Wall::from_millis(1));
            o.at(o.dev());
        }
        let (from, calls) = (o.dev(), o.lines().len());
        o.rig.radio.stop(mode).expect("stop");
        assert!(o.rig.radio.detached.is_empty(), "{mode:?}: {:?}", o.rig.radio.detached);
        assert!(o.dev() - from <= 6 * o.w(), "{mode:?}: {} ticks", o.dev() - from);
        let after = o.lines().split_off(calls);
        assert!(!after.iter().any(|line| ["replay_record", "replay_play", "replay_recv"].iter().any(|call| line.starts_with(call))), "{mode:?}: {after:?}");
        assert_eq!(after.iter().filter(|line| line.starts_with("replay_rx_stop")).count(), 2, "{mode:?}: {after:?}");
        let unread: Vec<u64> = o.events(kinds::RX_UNREAD).iter().map(|e| e.payload["lost"].as_u64().unwrap()).collect();
        match mode {
            StopMode::Abort => assert!(unread.is_empty(), "{unread:?}"),
            _ => assert!(unread.len() == 2 && unread.iter().all(|lost| *lost > 7 * 2_032), "both had recorded: {unread:?}"),
        }
    }
}

/// The Run's Actions as a test sends them.
struct Queue(Mutex<std::sync::mpsc::Receiver<Dispatched>>);
impl ezsdr_kernel::module_api::ActionReceiver for Queue {
    fn recv(&self) -> Option<Dispatched> {
        self.0.lock().unwrap().try_recv().ok()
    }
}

#[test]
fn rx4_b18_the_device_s_clock_decides_and_the_host_s_only_bounds() {
    // The start check and the cut are the device's instants: a clock 500 ppm behind the host's moves neither early. A device clock that stands still ends at the host's bound, 1 s later.
    let slow = || Setup { drift_ppm: -500.0, ..Setup::default() };
    let mut o = build(slow());
    o.start(0, LEN, Some(60_000 * MS));
    o.pass();
    let origin = o.origin(0);
    while o.dev() < origin - 5 * MS {
        o.at(origin - 5 * MS);
        o.pass();
        assert_eq!((o.count("replay_rx_start"), o.count("replay_rx_stop")), (1, 0), "{:?}", o.names());
    }
    o.finish();
    assert_eq!((o.count("replay_rx_stop"), o.events(kinds::LATE_COMMAND).len(), o.stat("rx_record_samples")), (0, 0, LEN as i64), "{:?}", o.names());
    // A record of 51 s: the drift passes w_r before the cut. The record is whole; one that stays short is stopped w_r past the device's cut, not the host's.
    let samples = 5_000_000u64;
    for short in [false, true] {
        let mut o = build(Setup { n: 2040, replay: FakeReplayConfig { mem_bytes: 64 << 20, ..replay_config() }, ..slow() });
        o.start(0, samples, None);
        let cut = o.recording(0) + samples as i64 * 2040;
        // The first turn of the record fixes the host's instant of the cut.
        o.pass();
        assert!((cut - o.dev()) / 2000 > o.w(), "the drift over the record exceeds w_r");
        while o.dev() < cut - 100 * MS {
            o.at(cut - 100 * MS);
            o.pass();
            assert_eq!(o.count("replay_rx_stop"), 0, "{:?}", o.names());
        }
        if short {
            o.spy.short_fullness(16);
            o.drive(500, |o| o.count("replay_rx_stop") == 1);
            assert!(o.dev() >= cut + o.w(), "the STOP is {} before w_r past the cut", cut + o.w() - o.dev());
        } else {
            o.drive(500, |o| o.states()[0] != "recording");
            assert_eq!((o.count("replay_rx_stop"), o.stat("rx_record_samples")), (0, samples as i64), "{:?}", o.names());
        }
    }
    // The Run ends while the host's clock is past instants the device's has not reached: 1 ms into a record booked 60 s ahead, before its first packet, and just past the bound of a 51 s record that reads short.
    let mut o = build(slow());
    o.start(0, LEN, Some(60_000 * MS));
    let origin = o.recording(0);
    while o.dev() < origin + MS {
        o.at(origin + MS);
    }
    (o.end_fn(StopMode::Orderly))();
    o.finish();
    let unread: Vec<u64> = o.events(kinds::RX_UNREAD).iter().map(|e| e.payload["lost"].as_u64().unwrap()).collect();
    assert!(unread.len() == 1 && unread[0] >= 1_000, "the packet under way at the end is waited for: {unread:?}");
    let mut o = build(Setup { n: 2040, replay: FakeReplayConfig { mem_bytes: 64 << 20, ..replay_config() }, ..slow() });
    o.start(0, samples, None);
    let cut = o.recording(0) + samples as i64 * 2040;
    o.pass();
    while o.dev() < cut + MS {
        o.at(cut + MS);
    }
    o.spy.short_fullness(16);
    (o.end_fn(StopMode::Orderly))();
    o.drive(500, |o| o.count("replay_rx_stop") == 1);
    assert!(o.dev() >= cut + o.w(), "the STOP is {} before w_r past the cut", cut + o.w() - o.dev());
    // The device's clock stands still.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, LEN, None);
    let cut = o.recording(0) + LEN as i64 * 200;
    let left = cut - o.dev();
    // A record that never reads full, so that the cut and not a count ends it.
    o.spy.short_fullness(16);
    o.spy.freeze_time();
    let from = o.dev();
    // Steps of 1 ms: the spy gives a frozen answer up after 10 000 reads.
    while o.states()[0] == "recording" && o.dev() - from < 3_000 * MS {
        o.at(o.dev() + MS);
        o.pass();
    }
    let second = o.core.ticks(1_000_000_000);
    assert!((left + second..left + second + 4 * o.w()).contains(&(o.dev() - from)), "{} for {left} ticks left", o.dev() - from);
}

// The readout. The observers add the blocks a link was given: every sample is compared with what the device's channel takes at that sample's instant.

/// One published block: its first sample and length in its segment's SampleClock, its flags and loss, and the segment's origin.
#[derive(Clone, PartialEq, Debug)]
struct Got {
    first: i64,
    len: i64,
    gap: bool,
    lost: Option<u64>,
    origin: i64,
}

impl Own {
    /// Stream `k`'s blocks since the last call; channel `i` of a block holds what device channel `chans[i]` takes at each sample's instant.
    fn taken(&self, k: usize, chans: &[usize]) -> Vec<Got> {
        let mut got = Vec::new();
        while let Some((block, _)) = self.rig.links[k].receive() {
            let header = block.header();
            let domain = header.first_sample_time.domain();
            let first = header.first_sample_time.ticks_in(domain).unwrap();
            let ezsdr_kernel::time::ClockDomainKind::Derived { origin, .. } = self.core.clocks.get(domain).unwrap().kind else { panic!("a SampleClock") };
            let (bytes, len) = (block.host_bytes().unwrap(), header.len as usize);
            assert_eq!(usize::from(header.channels), chans.len());
            for (c, chan) in chans.iter().enumerate() {
                for i in 0..len {
                    let [re, im] = self.fake.rx_content(*chan, origin + (first + i as i64) * self.n, self.n);
                    let want = (ezsdr_hostmem::dequantize(re), ezsdr_hostmem::dequantize(im));
                    assert_eq!(ezsdr_hostmem::read_cf32(bytes, len, c, i), want, "channel {c}, sample {} of the segment at {origin}", first + i as i64);
                }
            }
            got.push(Got { first, len: len as i64, gap: header.flags.contains(BlockFlags::GAP_BEFORE), lost: header.lost, origin });
        }
        got
    }

    /// The `(first, lost)` of each event of `kind`, in order.
    fn told(&self, kind: &str) -> Vec<(i64, u64)> {
        let lost = |e: &Event| if kind == kinds::RX_OVERFLOW { RxOverflowPayload::from_payload(&e.payload).unwrap().lost } else { e.payload["lost"].as_u64().unwrap() };
        self.events(kind).iter().map(|e| (e.time.ticks_in(e.time.domain()).unwrap(), lost(e))).collect() // own domain: the event's sample index in its segment's clock
    }

    /// The registered clocks' `(origin, end)` in root ticks.
    fn clocks(&self) -> Vec<(i64, Option<i64>)> {
        self.core.clocks.sample_clock_records().iter().map(|r| (r.origin.ticks_in(r.root).unwrap(), r.ended_at.map(|end| end.ticks_in(r.root).unwrap()))).collect()
    }
}

/// The blocks of `[a, b)` on the grid of `block_len`, as `(first, len)`.
fn grid(a: i64, b: i64, block_len: i64) -> Vec<(i64, i64)> {
    let mut blocks = Vec::new();
    let mut first = a;
    while first < b {
        let end = ((first / block_len + 1) * block_len).min(b);
        blocks.push((first, end - first));
        first = end;
    }
    blocks
}

fn spans(got: &[Got]) -> Vec<(i64, i64)> {
    got.iter().map(|block| (block.first, block.len)).collect()
}

/// A rig of `channels` channels on one stream, reading in chunks of `chunk` samples into blocks of `block_len`.
fn reading(channels: usize, chunk: u64, block_len: u32, faults: Vec<FakeFault>) -> Own {
    build(Setup { rx: ["0:A:ubx:0", "0:B:ubx:0"][..channels].to_vec(), stream_of: vec![0; channels], chunk, block_len, faults, ..Setup::default() })
}

const CHUNK: u64 = 8_192;

#[test]
fn rx4_c01_chunks_blocks_and_pacing() {
    // Design 8c RX 6.5, MR-46: chunks of each port in turn, blocks on the grid from sample 0 whatever the chunks' edges, none before every port has it.
    let samples = 20_000i64;
    for block_len in [1u32, 2_000, CHUNK as u32 + 2] {
        let mut o = reading(2, CHUNK, block_len, vec![]);
        // The `got` lines with an end of burst, one a port a chunk, seen when each block is published.
        let ends: Arc<Mutex<Vec<(i64, usize)>>> = Arc::default();
        let (seen, spy) = (ends.clone(), o.spy.clone());
        o.rig.links[0].hook(move |block| {
            let first = block.header().first_sample_time;
            let end = first.ticks_in(first.domain()).unwrap() + i64::from(block.header().len); // own domain: the block's index in its segment's clock
            seen.lock().unwrap().push((end, spy.log().iter().filter(|line| line.starts_with("got ") && line.ends_with("eob=true")).count()));
        });
        o.start(0, samples as u64, None);
        o.finish();
        let got = o.taken(0, &[0, 1]);
        assert_eq!(spans(&got), grid(0, samples, i64::from(block_len)), "block_len {block_len}");
        assert!(got.iter().all(|block| !block.gap && block.lost.is_none()), "block_len {block_len}");
        assert!(ends.lock().unwrap().iter().all(|(end, eobs)| *eobs as i64 >= 2 * ((end + CHUNK as i64 - 1) / CHUNK as i64)), "block_len {block_len}");
        let ((p0, at0), (p1, at1)) = (o.share(0), o.share(1));
        let want: Vec<String> = (0..3u64)
            .flat_map(|chunk| {
                [(p0, at0), (p1, at1)].map(|(port, at)| {
                    let len = CHUNK.min(samples as u64 - chunk * CHUNK);
                    format!("replay_play port={port} offset={} bytes={} num={len} at=Some({}) eob=true", at + 4 * chunk * CHUNK, 4 * len, chunk + 1)
                })
            })
            .collect();
        assert_eq!(o.of("replay_play"), want);
        assert_eq!((o.stat("rx_blocks"), o.stat("rx_samples"), o.stat("rx_readout_retries")), (grid(0, samples, i64::from(block_len)).len() as i64, samples, 0));
        assert_eq!(o.clocks(), [(o.clocks()[0].0, Some(o.clocks()[0].0 + samples * 200))]);
        assert!(o.events(kinds::RX_OVERFLOW).is_empty() && o.events(kinds::RX_UNREAD).is_empty() && o.events(kinds::LATE_COMMAND).is_empty());
    }
    // A chunk is not asked for before the bytes ahead of it take on the link, from the readout's start.
    let mut o = reading(2, 65_536, 2_000, vec![]);
    let at: Arc<Mutex<Vec<Wall>>> = Arc::default();
    for nth in 0..6 {
        let (at, host) = (at.clone(), o.fake.host());
        o.spy.on_call_after("replay_play", nth, move || at.lock().unwrap().push(host.now()));
    }
    o.start(0, 150_000, None);
    o.drive(500, |o| o.states()[0] == "reading");
    let (began, host) = (o.fake.host().now(), o.fake.host());
    // No step of device time between turns but the owner's own waits, so that the link could run ahead of the pace.
    while !matches!(o.owners[0].state(), State::Idle) {
        if !o.owners[0].pass() {
            host.sleep(Wall::from_micros(10));
        }
    }
    let terms = o.core.description.rx_replay.unwrap();
    let at = at.lock().unwrap().clone();
    assert_eq!(at.len(), 6);
    for (i, time) in at.iter().enumerate() {
        let due = began + Wall::from_nanos(replay::chunk_issue_ns(&terms, (i as u64 / 2) * 65_536 * 8) as u64);
        assert!(*time >= due, "play {i}: {time:?} before {due:?}");
    }
    assert_eq!(spans(&o.taken(0, &[0, 1])), grid(0, 150_000, 2_000));
    // An odd `B` (a Stop at sample 5 001): the chunk is asked for to the next word and cut before the publish.
    let mut o = reading(1, CHUNK, 2_000, vec![]);
    o.start(0, 20_000, None);
    let origin = o.recording(0);
    o.at(origin + 5_001 * 200);
    (o.stop_fn(0))();
    o.finish();
    assert_eq!(spans(&o.taken(0, &[0])), grid(0, 5_001, 2_000));
    assert!(o.of("replay_play")[0].contains("num=5002 "), "{:?}", o.of("replay_play"));
    assert!(o.events(kinds::RX_OVERFLOW).is_empty());
}

#[test]
fn rx4_c02_every_read_fault_once() {
    // S10: one damaged attempt of the second port's first chunk, each way it can be: that port alone reads the chunk again, and every sample arrives.
    type Damage = Box<dyn FnMut(usize, usize, ReplayRecv) -> ReplayRecv + Send>;
    /// What becomes of a packet's sample count, time and end of burst.
    type Change = fn(usize, Option<i64>, bool) -> (usize, Option<i64>, bool);
    // The answers of the attempt: the first port's chunk takes 5 packets (8192 samples of 1996), so the second port's are answers 5 to 9.
    let packet = |f: Change, at: usize| -> Damage {
        Box::new(move |n, _, answer| match answer {
            ReplayRecv::Packet { samples, tick, eob } if n == at => {
                let (samples, tick, eob) = f(samples, tick, eob);
                ReplayRecv::Packet { samples, tick, eob }
            }
            other => other,
        })
    };
    let damage: Vec<(&str, Damage)> = vec![
        ("sequence", Box::new(|n, _, answer| if n == 6 { ReplayRecv::Sequence } else { answer })),
        ("other", Box::new(|n, _, answer| if n == 6 { ReplayRecv::Other(8) } else { answer })),
        // The mark's packet at another time is another command's: thrown away, and the rest with it, to the deadline.
        ("wrong time", packet(|samples, tick, eob| (samples, tick.map(|t| t + 1), eob), 5)),
        ("a later packet with a time", packet(|samples, _, eob| (samples, Some(99), eob), 6)),
        ("an early end of burst", packet(|samples, tick, _| (samples, tick, true), 6)),
        ("no end of burst", packet(|samples, tick, _| (samples, tick, false), 9)),
        ("too many", packet(|samples, tick, eob| (samples + 2, tick, eob), 9)),
        ("short", packet(|samples, tick, eob| (samples - 2, tick, eob), 6)),
        ("no packets", Box::new(|n, _, answer| if (5..10).contains(&n) { ReplayRecv::Timeout } else { answer })),
    ];
    for (what, hook) in damage {
        let mut o = reading(2, CHUNK, 2_000, vec![]);
        o.spy.on_answer(hook);
        o.start(0, 12_000, None);
        o.finish();
        let what = format!("{what}: {:?}", o.names());
        assert_eq!(spans(&o.taken(0, &[0, 1])), grid(0, 12_000, 2_000), "{what}");
        assert_eq!((o.stat("rx_readout_retries"), o.core.unusable_port()), (1, None), "{what}");
        let ((p0, _), (p1, _)) = (o.share(0), o.share(1));
        let ports: Vec<i64> = o.of("replay_play").iter().map(|line| field(line, "port=")).collect();
        assert_eq!(ports, [p0 as i64, p1 as i64, p1 as i64, p0 as i64, p1 as i64], "{what}");
        assert_eq!(o.of("replay_stop"), [format!("replay_stop port={p1}")], "{what}");
        assert!(o.events(kinds::RX_OVERFLOW).is_empty(), "{what}");
    }
    // Packets that keep coming and never complete the chunk: the deadline is the command's and no packet moves it.
    let mut o = reading(1, CHUNK, 2_000, vec![]);
    let stopped = Arc::new(AtomicBool::new(false));
    let seen = stopped.clone();
    o.spy.on_answer(move |_, _, answer| if seen.load(Ordering::SeqCst) { answer } else { ReplayRecv::Packet { samples: 0, tick: None, eob: false } });
    o.spy.on_call("replay_stop", move || stopped.store(true, Ordering::SeqCst));
    o.start(0, 12_000, None);
    o.finish();
    assert_eq!(spans(&o.taken(0, &[0])), grid(0, 12_000, 2_000));
    assert_eq!((o.stat("rx_readout_retries"), o.core.unusable_port()), (1, None), "{:?}", o.names());
    // A drain that hears packets for 3.5 w_r and then nothing has not been quiet for w_r by its bound of 4 w_r.
    let mut o = reading(1, CHUNK, 2_000, vec![]);
    let (host, half) = (o.fake.host(), Wall::from_nanos(o.core.ns(o.w() / 2) as u64));
    o.spy.fail_after("replay_recv", 0);
    let mut heard = 0;
    o.spy.on_answer(move |_, _, answer| {
        if heard == 3 {
            return answer;
        }
        heard += 1;
        if heard == 3 {
            host.sleep(half);
        }
        ReplayRecv::Packet { samples: 0, tick: None, eob: false }
    });
    o.spy.on_call("replay_stop", {
        let (spy, host) = (o.spy.clone(), o.fake.host());
        // The packets the STOP leaves are taken off the device first, so that each drain `recv` waits its whole window.
        move || {
            host.sleep(Wall::from_millis(50));
            let mut buf = vec![[0i16; 2]; 1_996];
            while spy.inner.replay_recv(0, &mut buf, Wall::from_millis(1)).is_ok_and(|got| got != ReplayRecv::Timeout) {}
        }
    });
    o.start(0, 12_000, None);
    o.finish();
    assert!(o.core.unusable_port().is_some(), "{:?}", o.names());
    // A full command queue and a call that fails: the same, once.
    for (faults, fail) in [(vec![FakeFault::ReplayOpFailed(1)], None), (vec![], Some("replay_play")), (vec![], Some("replay_recv"))] {
        let mut o = reading(2, CHUNK, 2_000, faults);
        if let Some(name) = fail {
            o.spy.fail_after(name, if name == "replay_play" { 1 } else { 6 });
        }
        o.start(0, 12_000, None);
        o.finish();
        assert_eq!(spans(&o.taken(0, &[0, 1])), grid(0, 12_000, 2_000), "{fail:?}");
        assert_eq!((o.stat("rx_readout_retries"), o.count("replay_play"), o.count("replay_stop")), (1, 5, 1), "{fail:?} {:?}", o.names());
    }
    // A STOP that fails, and a readout that goes on past 4 w_r: the radio is unusable and the rest of the segment is one tail.
    for endless in [false, true] {
        let mut o = reading(1, CHUNK, 2_000, vec![]);
        if endless {
            o.spy.endless_recv();
        } else {
            o.spy.fail_after("replay_recv", 0);
            o.spy.fail_after("replay_stop", 0);
        }
        o.start(0, 12_000, None);
        o.drive(500, |o| o.count("replay_play") == 1);
        let from = o.dev();
        o.finish();
        let what = format!("endless={endless} {:?}", o.names());
        assert!(o.dev() - from <= 6 * o.w(), "{what}: {}", o.dev() - from);
        let (port, why) = o.core.unusable_port().expect("unusable");
        assert_eq!(super::tx::text::unusable_for(port, why), format!("UR-17: Replay port {port} did not stop reading out; the radio is not usable until the device is opened again"), "{what}");
        assert_eq!((o.states()[0], o.count("replay_play"), o.stat("rx_readout_retries"), o.count("replay_record")), ("idle", 1, 0, 1), "{what}");
        assert_eq!(o.told(kinds::RX_OVERFLOW), [(field(&o.of("replay_rx_start")[0], "at="), 12_000)], "{what}");
        assert!(o.taken(0, &[0]).is_empty(), "{what}");
        assert_eq!(lock(&o.core.streams).rx_readouts.queue(&[]), [], "{what}: the queue is free");
    }
}

#[test]
fn rx4_c03_an_old_attempt_is_not_taken() {
    // T2: the first attempt's packets arrive after the second command; only the mark tells them apart. The DRAM is rewritten between the two, so that what is delivered says which was taken.
    let mut o = reading(1, CHUNK, 2_000, vec![FakeFault::ReplayRecvTimeout(1)]);
    // The first `recv` of the readout fails, and the drain's sees nothing for w_r (the fake's second: the arm's drain was its first).
    o.spy.fail_after("replay_recv", 0);
    let fresh: Vec<[i16; 2]> = (0..CHUNK).map(|i| [-(i as i16), 7]).collect();
    let (fake, poke) = (o.fake.clone(), Arc::new(Mutex::new(0u64)));
    let (data, at) = (fresh.clone(), poke.clone());
    o.spy.on_call_after("replay_play", 1, move || {
        // The old packets are in the host's queue with the old content before the words change.
        fake.replay_fullness(0).unwrap();
        fake.replay_poke(*at.lock().unwrap(), &data);
    });
    o.start(0, CHUNK, None);
    o.recording(0);
    *poke.lock().unwrap() = o.share(0).1;
    o.finish();
    let lines: Vec<String> = o.spy.log().into_iter().skip(o.mark).filter(|line| line.starts_with("got ") || line.starts_with("replay_play")).collect();
    let second = lines.iter().enumerate().filter(|(_, line)| line.starts_with("replay_play")).nth(1).expect("read again").0;
    assert!(lines[second..].iter().any(|line| line.contains("tick=Some(1)")), "the old packet came after the new command: {lines:?}");
    let mut seen = Vec::new();
    while let Some((block, _)) = o.rig.links[0].receive() {
        let (bytes, len) = (block.host_bytes().unwrap(), block.header().len as usize);
        seen.extend((0..len).map(|i| ezsdr_hostmem::read_cf32(bytes, len, 0, i)));
    }
    let want: Vec<(f32, f32)> = fresh.iter().map(|[re, im]| (ezsdr_hostmem::dequantize(*re), ezsdr_hostmem::dequantize(*im))).collect();
    assert_eq!((seen.len(), seen == want, o.stat("rx_readout_retries")), (CHUNK as usize, true, 1));
}

#[test]
fn rx4_c04_retries_run_out() {
    // S11: a chunk that fails R + 1 times: the rest of the segment is one tail from the first sample not published, overrun when the record was already short of its cut, else sequence, and the next
    // segment arrives. R failures are still read.
    let chunk = CHUNK as i64;
    let samples = 3 * chunk;
    for (failures, short) in [(3usize, false), (4, false), (4, true)] {
        let mut faults: Vec<FakeFault> = (0..failures).map(|i| FakeFault::ReplayOpFailed(1 + i)).collect();
        if short {
            faults.push(FakeFault::ReplayRecordOverrun(0, 20_000));
        }
        let mut o = reading(1, CHUNK, 2_048, faults);
        o.start(0, samples as u64, None);
        o.finish();
        let what = format!("{failures} short={short} {:?}", o.names());
        let got = o.taken(0, &[0]);
        let c = samples;
        if failures == 3 {
            assert_eq!((spans(&got), o.stat("rx_readout_retries")), (grid(0, c, 2_048), 3), "{what}");
            assert!(o.events(kinds::RX_OVERFLOW).is_empty(), "{what}");
        } else {
            // The first chunk is published to its last whole block.
            assert_eq!((spans(&got), o.stat("rx_readout_retries")), (grid(0, chunk, 2_048), 3), "{what}");
            let lost = o.events(kinds::RX_OVERFLOW);
            assert_eq!(o.told(kinds::RX_OVERFLOW), [(chunk, (c - chunk) as u64)], "{what}");
            let cause = if short { RxOverflowCause::Overrun } else { RxOverflowCause::Sequence };
            assert_eq!(RxOverflowPayload::from_payload(&lost[0].payload).unwrap().cause, cause, "{what}");
        }
        assert_eq!((o.core.unusable_port(), o.clocks()[0].1), (None, Some(got[0].origin + c * 200)), "the clock ends at the cut: {what}");
        o.start(0, CHUNK, None);
        o.finish();
        assert_eq!(spans(&o.taken(0, &[0])), grid(0, chunk, 2_048), "{what}");
    }
}

#[test]
fn rx4_c04_each_chunk_has_its_own_retries() {
    // Three failures in the second chunk and three in the third: every one is read again.
    let mut o = reading(1, CHUNK, 2_000, [1, 2, 3, 5, 6, 7].map(FakeFault::ReplayOpFailed).to_vec());
    o.start(0, 3 * CHUNK, None);
    o.finish();
    assert_eq!(spans(&o.taken(0, &[0])), grid(0, 3 * CHUNK as i64, 2_000), "{:?}", o.names());
    assert_eq!(o.stat("rx_readout_retries"), 6);
}

#[test]
fn rx4_c05_the_queue_is_in_booking_order() {
    // T3: the first booking is read again and again while the second stream's record is quiet: it waits. T4: a first booking not yet begun holds the second until a Stop removes it. An empty segment
    // waits for its turn too, and plays nothing.
    let mut o = build(Setup { rx: vec!["0:A:ubx:0", "0:B:ubx:0"], stream_of: vec![0, 1], chunk: CHUNK, faults: (0..3).map(FakeFault::ReplayOpFailed).collect(), ..Setup::default() });
    o.start(0, 20_000, None);
    o.start(1, 2_000, None);
    o.finish();
    let ((p0, _), (p1, _)) = (o.share(0), o.share(1));
    let ports: Vec<i64> = o.of("replay_play").iter().map(|line| field(line, "port=")).collect();
    assert_eq!(ports, [p0, p0, p0, p0, p0, p0, p1].map(|p| p as i64), "{:?}", o.names());
    assert_eq!((spans(&o.taken(0, &[0])), spans(&o.taken(1, &[1]))), (grid(0, 20_000, 2_000), grid(0, 2_000, 2_000)));
    // T4.
    let mut o = build(Setup { rx: vec!["0:A:ubx:0", "0:B:ubx:0"], stream_of: vec![0, 1], ..Setup::default() });
    o.start(0, 2_000, Some(500 * MS));
    let origin = o.origin(0);
    o.start(1, 2_000, None);
    o.drive(400, |o| o.states()[1] == "queued");
    let until = o.dev() + 50 * MS;
    o.drive(100, |o| o.dev() >= until);
    assert_eq!((o.states()[1], o.count("replay_play")), ("queued", 0), "{:?}", o.names());
    // A Stop at its origin cuts it at sample 0: it leaves the queue with nothing to read.
    o.at(origin);
    (o.stop_fn(0))();
    o.finish();
    assert_eq!((o.count("replay_play"), spans(&o.taken(1, &[1]))), (1, grid(0, 2_000, 2_000)), "{:?}", o.lines());
    // An empty segment behind one that is not over.
    let mut o = build(Setup { rx: vec!["0:A:ubx:0", "0:B:ubx:0"], stream_of: vec![0, 1], ..Setup::default() });
    o.start(0, 500_000, None);
    o.start(1, 100, None);
    o.late(1, 1);
    o.late(2, 1);
    o.drive(400, |o| o.states()[1] == "queued");
    let until = o.dev() + 50 * MS;
    o.drive(100, |o| o.dev() >= until);
    assert_eq!(o.states()[1], "queued", "it waits for the first booking: {:?}", o.names());
    o.finish();
    assert_eq!(spans(&o.taken(0, &[0])), grid(0, 500_000, 2_000));
}

#[test]
fn rx4_c06_run_end_while_reading_and_queued() {
    // S16b, S16d, T9: the end books while stream 0 reads and stream 1 waits: nothing is published after it, an orderly end tells the samples not published as unread, an abort nothing, and a registered
    // clock ends at the cut either way. The end is booked: between two packets, after the chunk's last packet and before its delivery.
    let samples = 20_000i64;
    for mode in [StopMode::Orderly, StopMode::Abort] {
        for (at_delivery, between) in [(false, false), (true, false), (false, true)] {
            let mut o = build(Setup { rx: vec!["0:A:ubx:0", "0:B:ubx:0"], stream_of: vec![0, 1], chunk: CHUNK, block_len: 3_000, ..Setup::default() });
            let end = o.end_fn(mode);
            if at_delivery {
                let turn = AtomicBool::new(false);
                let seen = Mutex::new(0);
                probe(&o.core, "rx_replay_before_delivery", move |_| {
                    let mut chunks = seen.lock().unwrap();
                    *chunks += 1;
                    if *chunks == 2 && !turn.swap(true, Ordering::SeqCst) {
                        end();
                    }
                });
            } else if between {
                // In the publish of the first chunk's last whole block: the second chunk is not asked for.
                o.rig.links[0].hook(move |block| {
                    let first = block.header().first_sample_time;
                    let index = first.ticks_in(first.domain()).unwrap(); // own domain: the block's index in its segment's clock
                    if index == 3_000 {
                        end();
                    }
                });
            } else {
                // The third packet of the second chunk (8192 samples are 5 packets).
                o.spy.on_call_after("replay_recv", 7, end);
            }
            o.start(0, samples as u64, None);
            o.start(1, 2_000, None);
            o.finish();
            let what = format!("{mode:?} at_delivery={at_delivery} between={between} {:?}", o.names());
            assert_eq!((o.count("replay_play"), o.count("replay_stop")), (if between { 1 } else { 2 }, usize::from(!at_delivery && !between)), "{what}");
            assert_eq!(o.states(), ["ended", "ended"], "{what}");
            let got = o.taken(0, &[0]);
            // The first chunk's whole blocks: 0..6000 of 8192; the rest of the chunk is held, and unread.
            assert_eq!(spans(&got), grid(0, 6_000, 3_000), "{what}");
            assert!(o.taken(1, &[1]).is_empty(), "{what}");
            assert_eq!(o.clocks(), [(got[0].origin, Some(got[0].origin + samples * 200))], "{what}");
            let unread = o.told(kinds::RX_UNREAD);
            match mode {
                StopMode::Abort => assert!(unread.is_empty() && o.events(kinds::RX_OVERFLOW).is_empty(), "{what}"),
                _ => {
                    assert_eq!(unread.len(), 2, "{what}");
                    assert!(unread.contains(&(6_000, samples as u64 - 6_000)), "{unread:?} {what}");
                    assert!(unread.iter().any(|(_, lost)| *lost == 2_000), "{unread:?} {what}");
                }
            }
        }
    }
    // UR-16: the real `Provider::stop` with both owners' threads, one reading and one queued, the device's clock standing still: joined inside 1 s, nothing published after. A slow link at D = 200
    // and at D = 2040, a STOP after which every packet of the command still comes, and a link that is silent.
    for (mode, n, bytes_per_s) in [StopMode::Orderly, StopMode::Abort].into_iter().flat_map(|mode| [(200, 100_000_000), (2040, 40_000_000), (200, 1)].map(move |(n, rate)| (mode, n, rate))) {
        let silent = bytes_per_s == 1;
        let slow = FakeReplayConfig { readout_bytes_per_s: bytes_per_s, read_after_stop: 100_000, ..replay_config() };
        let mut o = build(Setup { rx: vec!["0:A:ubx:0", "0:B:ubx:0"], stream_of: vec![0, 1], replay: slow, n, ..Setup::default() });
        let (sender, receiver) = channel::<Dispatched>();
        o.rig.radio.prepared.as_mut().unwrap().actions = Arc::new(Queue(Mutex::new(receiver)));
        let t0 = o.core.at(o.dev());
        o.rig.radio.start(Some(t0)).expect("start");
        let samples = 600_000u64;
        for k in 0..2 {
            let node = o.core.stream_node(Dir::Rx, k);
            let params = BTreeMap::from([(Key::parse(ezsdr_radio::RX_SAMPLES).unwrap(), Value::from(samples as i64))]);
            let action = Action::Command { target: target_of(&node), ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params, at: None };
            sender.send(Dispatched::new(ActionId(k as u64 + 1), action, Some(node))).unwrap();
        }
        let host = o.fake.host();
        // Under way: the second chunk's command, or on the silent link a `recv` of the first.
        let under_way = |o: &Own| if silent { o.count("replay_play") == 1 && o.lines().iter().rev().any(|line| line.starts_with("replay_recv")) } else { o.count("replay_play") >= 2 };
        for _ in 0..100_000 {
            if under_way(&o) {
                break;
            }
            host.sleep(Wall::from_millis(1));
            o.at(o.dev());
        }
        assert!(under_way(&o), "{mode:?} n={n}: {:?}", o.names());
        o.spy.freeze_time();
        let from = host.now();
        o.rig.radio.stop(mode).expect("stop");
        assert!(o.rig.radio.detached.is_empty(), "{mode:?} n={n}: {:?}", o.rig.radio.detached);
        assert!(o.core.ticks(i64::try_from((host.now() - from).as_nanos()).unwrap()) <= 6 * o.w(), "{mode:?} n={n}");
        if silent {
            // The deadline is further off than w_r: each `recv` waits w_r at most, so that the end is seen within one.
            let w = format!("timeout={:?}", Wall::from_nanos(o.core.ns(o.w()) as u64));
            let first = o.of("replay_recv").into_iter().next().expect("a recv");
            assert!(first.ends_with(&w), "{first}, not {w}");
        }
        let published: i64 = [0, 1].iter().map(|k| o.taken(*k, &[*k]).iter().map(|block| block.len).sum::<i64>()).sum();
        assert!(published < 2 * samples as i64, "{mode:?} n={n}: the end found a readout under way");
        let unread: u64 = o.told(kinds::RX_UNREAD).iter().map(|(_, lost)| *lost).sum();
        match mode {
            StopMode::Abort => assert_eq!(unread, 0),
            _ => assert_eq!(unread as i64 + published, 2 * samples as i64, "{mode:?}"),
        }
        assert!(o.clocks().iter().all(|(_, end)| end.is_some()), "{mode:?}: {:?}", o.clocks());
    }
}

#[test]
fn rx4_c07_a_full_block_link() {
    // S19, RM-38: a `Full` answer discards the block, the next accepted one carries the gap and the discarded count, one event a segment, and neither the readout nor the queue waits.
    let mut o = build(Setup { rx: vec!["0:A:ubx:0", "0:B:ubx:0"], stream_of: vec![0, 1], chunk: CHUNK, ..Setup::default() });
    o.rig.links[0].answer(2_000, 6_000, ezsdr_kernel::stream::PublishOutcome::Full);
    o.rig.links[0].answer(8_000, 10_000, ezsdr_kernel::stream::PublishOutcome::Full);
    o.start(0, 12_000, None);
    o.start(1, 2_000, None);
    o.finish();
    let got = o.taken(0, &[0]);
    let shape: Vec<(i64, i64, bool, Option<u64>)> = got.iter().map(|b| (b.first, b.len, b.gap, b.lost)).collect();
    assert_eq!(shape, [(0, 2_000, false, None), (6_000, 2_000, true, Some(4_000)), (10_000, 2_000, true, Some(2_000))]);
    assert_eq!(o.events(EventKind::LINK_BACKPRESSURE).len(), 1);
    assert_eq!((o.stat(rx_link::DISCARDED_STAT), o.stat("rx_blocks"), o.stat("rx_samples")), (6_000, 4, 8_000));
    assert!(o.events(kinds::RX_OVERFLOW).is_empty());
    assert_eq!(spans(&o.taken(1, &[1])), grid(0, 2_000, 2_000), "the queue goes on");
}

#[test]
fn rx4_c08_loss_at_every_call_of_the_readout() {
    // S13, UR-29: a loss at each call of a two-port readout with one failed attempt: no call after it, no tail, what was published is right, and a registered clock ends at the cut.
    let script = |o: &mut Own| {
        o.spy.fail_after("replay_recv", 6);
        o.start(0, 12_000, None);
        o.finish();
    };
    let reads = |o: &Own| {
        o.lines()
            .into_iter()
            .skip_while(|line| !line.starts_with("replay_play"))
            .take_while(|line| !line.starts_with("replay_record_restart") && !line.starts_with("replay_record "))
            .collect::<Vec<_>>()
    };
    let calls = {
        let mut o = reading(2, CHUNK, 2_000, vec![]);
        script(&mut o);
        reads(&o)
    };
    assert!(["replay_play", "replay_recv", "replay_stop"].iter().all(|name| calls.iter().any(|line| line.starts_with(name))), "{calls:?}");
    let mut seen = BTreeMap::<&str, usize>::new();
    for line in &calls {
        let name: &'static str = ["replay_play", "replay_recv", "replay_stop"].iter().find(|name| line.split(' ').next() == Some(name)).unwrap_or_else(|| panic!("{line}"));
        let nth = *seen.entry(name).and_modify(|n| *n += 1).or_insert(0);
        let mut o = reading(2, CHUNK, 2_000, vec![]);
        o.spy.lose_after(name, nth);
        script(&mut o);
        let what = format!("{name} #{nth}: {:?}", o.names());
        assert!(o.core.is_lost(), "{what}");
        assert_eq!(o.states(), ["lost"], "{what}");
        assert!(o.lines().last().unwrap().starts_with(name), "no call after the lost one: {what}");
        assert!(o.events(kinds::RX_UNREAD).is_empty() && o.events(kinds::RX_OVERFLOW).is_empty(), "{what}");
        let got = o.taken(0, &[0, 1]);
        assert!(spans(&got) == grid(0, 8_000, 2_000) || got.is_empty(), "{what}");
        if let Some(block) = got.first() {
            assert_eq!(o.clocks(), [(block.origin, Some(block.origin + 12_000 * 200))], "{what}");
        }
    }
}

#[test]
fn rx4_c08_a_loss_published_by_another_ends_the_clock() {
    let mut o = reading(1, CHUNK, 2_000, vec![]);
    o.start(0, 20_000, None);
    o.drive(500, |o| o.count("replay_play") == 2);
    o.core.device_lost(Some(0), "test: lost");
    let calls = o.lines().len();
    o.pass();
    assert_eq!((o.states()[0], o.lines().len()), ("lost", calls), "{:?}", o.names());
    let got = o.taken(0, &[0]);
    assert_eq!(o.clocks(), [(got[0].origin, Some(got[0].origin + 20_000 * 200))]);
}

#[test]
fn rx4_c09_the_next_record_is_clean() {
    // After an overrun and after a Stop the next segment holds its own words. T5: a readout that outlasts the next origin makes that segment late, its head missing, and no record is set before the
    // readout is over.
    let mut o = reading(1, CHUNK, 2_000, vec![FakeFault::ReplayRecordOverrun(0, 5_000)]);
    o.start(0, 20_000, None);
    o.finish();
    assert_eq!(spans(&o.taken(0, &[0])).last().map(|(first, len)| first + len), Some(4_998));
    o.start(0, 20_000, None);
    o.drive(500, |o| o.states()[0] == "recording");
    let origin = field(o.of("replay_rx_start").last().unwrap(), "at=");
    o.drive(500, |o| o.dev() >= origin + 5_001 * 200);
    (o.stop_fn(0))();
    o.finish();
    let got = o.taken(0, &[0]);
    assert!(got.last().is_some_and(|b| b.first + b.len >= 5_000), "{got:?}");
    o.start(0, 4_000, None);
    o.finish();
    assert_eq!(spans(&o.taken(0, &[0])), grid(0, 4_000, 2_000));
    // T5.
    // The device's time passes the next origin inside the readout: its attempt is past its deadline and read again, and the next segment begins late.
    let mut o = reading(1, CHUNK, 2_000, vec![]);
    o.start(0, 20_000, None);
    o.start(0, 500_000, None);
    let next_origin = lock(&o.core.streams).line(stream_key(Dir::Rx, 0)).unwrap().plan[1].origin;
    let (core, time, fake) = (o.core.clone(), o.rig._time.clone(), o.fake.clone());
    o.spy.on_call_after("replay_recv", 2, move || go(&core, &time, &fake, next_origin + MS));
    o.finish();
    // The second segment is begun by the turn after the first one's sweep.
    o.finish();
    let got = o.taken(0, &[0]);
    let first = got.iter().filter(|b| b.origin == got[0].origin).map(|b| b.len).sum::<i64>();
    assert_eq!((first, o.stat("rx_readout_retries")), (20_000, 1));
    let next: Vec<&Got> = got.iter().filter(|b| b.origin != got[0].origin).collect();
    assert_eq!(o.events(kinds::LATE_COMMAND).len(), 1, "{:?}", o.names());
    assert!(next[0].first > 0 && next[0].gap && next[0].lost == Some(next[0].first as u64), "{:?}", next[0]);
    let lines = o.lines();
    let last_recv = lines.iter().position(|line| line.starts_with("replay_record ") && line.ends_with("bytes=2000000")).expect("the second record");
    assert!(lines[..last_recv].iter().filter(|line| line.starts_with("replay_play")).count() >= 4, "the first readout is over first: {lines:?}");
}

#[test]
fn rx4_c10_transmit_is_not_held() {
    // S14: with a readout's `recv` standing, the transmit owner leases, plays and stops.
    let mut o = own(1, 1, 1, vec![]);
    o.start(0, 20_000, None);
    o.drive(400, |o| o.states()[0] == "reading");
    let (reached, at) = channel::<()>();
    let (release, released) = channel::<()>();
    o.spy.on_call("replay_recv", move || {
        reached.send(()).unwrap();
        released.recv().unwrap();
    });
    o.pass();
    let id = o.repeat();
    let (mut rx, node) = (o.owners.remove(0), o.core.stream_node(Dir::Tx, 0));
    std::thread::scope(|scope| {
        let held = scope.spawn(|| {
            // The first pass after the gate is set commands the chunk, the next one receives.
            rx.pass();
            rx.pass();
        });
        at.recv_timeout(Wall::from_secs(5)).expect("the receive owner is in `recv`");
        let plays = o.of("replay_play").len();
        o.drive(500, |o| o.of("replay_play").len() > plays);
        o.control.lock().unwrap().book(Dispatched::new(ActionId(700), Action::Stop { target: Some(target_of(&node)) }, Some(node.clone())));
        o.drive(5_000, |o| o.of("replay_stop").len() == 1);
        release.send(()).unwrap();
        held.join().unwrap();
    });
    o.owners.push(rx);
    assert!(o.refusals().iter().all(|(refused, _)| *refused != Some(id)), "{:?}", o.refusals());
    o.finish();
    // The repeat's STOP is confirmed by its own reports.
    let until = o.dev() + 500 * MS;
    o.drive(1_000, |o| o.dev() >= until);
    assert_eq!(spans(&o.taken(0, &[0])), grid(0, 20_000, 2_000));
}

#[test]
fn rx4_c11_a_whole_chunk_in_the_smallest_blocks() {
    // One chunk of the link's own size in blocks of one sample: every sample arrives once, in order, with the device's content. The link keeps no block, so that the pool reuses its one slot.
    let samples = x3xx::rx_readout_chunk_samples(10) as i64;
    let mut o = reading(1, samples as u64, 1, vec![]);
    o.rig.links[0].answer(0, samples, ezsdr_kernel::stream::PublishOutcome::DroppedNewest);
    // A block's first sample index, its clock and its value.
    type Seen = (i64, ClockDomainId, (f32, f32));
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let times: Arc<Mutex<(Option<std::time::Instant>, Wall)>> = Arc::default();
    let (kept, timed) = (seen.clone(), times.clone());
    o.rig.links[0].hook(move |block| {
        let first = block.header().first_sample_time;
        assert_eq!(block.header().len, 1);
        kept.lock().unwrap().push((first.ticks_in(first.domain()).unwrap(), first.domain(), ezsdr_hostmem::read_cf32(block.host_bytes().unwrap(), 1, 0, 0))); // own domain: the block's index in its segment's clock
        let mut times = timed.lock().unwrap();
        // shortcut: a number for the report, no oracle: the span from the first publish to the last.
        let started = *times.0.get_or_insert_with(std::time::Instant::now);
        times.1 = started.elapsed();
    });
    o.start(0, samples as u64, None);
    o.finish();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len() as i64, samples);
    let ezsdr_kernel::time::ClockDomainKind::Derived { origin, .. } = o.core.clocks.get(seen[0].1).unwrap().kind else { panic!("a SampleClock") };
    for (i, (first, _, value)) in seen.iter().enumerate() {
        let [re, im] = o.fake.rx_content(0, origin + i as i64 * o.n, o.n);
        assert_eq!((*first, *value), (i as i64, (ezsdr_hostmem::dequantize(re), ezsdr_hostmem::dequantize(im))), "sample {i}");
    }
    eprintln!("PUBLISH of one chunk of {samples} blocks: {:?}", times.lock().unwrap().1);
}

/// The `got` lines that close a port's chunk.
fn chunk_ends(o: &Own) -> usize {
    o.spy.log().iter().filter(|line| line.starts_with("got ") && line.ends_with("eob=true")).count()
}

#[test]
fn rx4_c12_a_command_that_is_due_is_not_slept_on() {
    // The run loop sleeps when a pass answers false. With the next command's instant come, the pass that takes a port's last packet answers true and the next one commands the next port; before the
    // instant it answers false.
    let mut o = reading(2, 65_536, 2_000, vec![]);
    o.start(0, 200_000, None);
    o.drive(500, |o| o.states()[0] == "reading");
    let turn = |o: &mut Own| {
        let before = chunk_ends(o);
        for _ in 0..10_000 {
            let busy = o.owners[0].pass();
            if chunk_ends(o) > before {
                return busy;
            }
        }
        panic!("no chunk ended: {:?}", o.names());
    };
    assert!(turn(&mut o), "port 1 of chunk 0 is due at once: {:?}", o.names());
    let plays = o.count("replay_play");
    o.owners[0].pass();
    assert_eq!(o.count("replay_play"), plays + 1, "{:?}", o.names());
    // 512 KiB took 0.66 ms on the Fake's link; chunk 1 is due 1.3 ms after the readout's start.
    assert!(!turn(&mut o), "chunk 1 is not due yet: {:?}", o.names());
    o.finish();
    assert_eq!(spans(&o.taken(0, &[0, 1])), grid(0, 200_000, 2_000));
}

#[test]
fn rx4_c13_a_recv_that_fails_at_once_while_draining() {
    // The drain's `recv` fails without waiting, for all of the drain: each failure is followed by a 1 ms wait, and past 4 w_r the radio is unusable.
    let mut o = reading(1, CHUNK, 2_000, vec![]);
    o.start(0, 12_000, None);
    o.drive(500, |o| o.states()[0] == "reading");
    o.spy.fail_always("replay_recv");
    let from = o.dev();
    let mut passes = 0;
    while o.core.unusable_port().is_none() {
        o.owners[0].pass();
        passes += 1;
        assert!(passes < 1_000, "{passes} turns, {} ticks on", o.dev() - from);
    }
    let most = 4 * o.w() / MS + 3;
    assert!(o.count("replay_recv") as i64 <= most, "{} calls", o.count("replay_recv"));
    assert!(o.dev() - from <= 5 * o.w(), "{}", o.dev() - from);
}

#[test]
fn rx4_c04_each_port_has_its_own_retries() {
    // Each port of one chunk finds the queue full three times: both are read.
    let mut o = reading(2, CHUNK, 2_000, [0, 1, 2, 4, 5, 6].map(FakeFault::ReplayOpFailed).to_vec());
    o.start(0, CHUNK, None);
    o.finish();
    assert_eq!(spans(&o.taken(0, &[0, 1])), grid(0, CHUNK as i64, 2_000), "{:?}", o.names());
    assert_eq!(o.stat("rx_readout_retries"), 6);
}

#[test]
fn rx4_c06_an_end_booked_inside_the_drain_s_recv() {
    // The queue is full for a play, so the drain's one `recv` waits `w_r` in silence; the Run's end is booked inside it. It is the end that is acted on: with retries left and with none, nothing is
    // counted, swept or told but the end's own.
    let samples = 12_000u64;
    for mode in [StopMode::Orderly, StopMode::Abort] {
        for failures in [1usize, 4] {
            let mut o = reading(1, CHUNK, 2_000, (0..failures).map(FakeFault::ReplayOpFailed).collect());
            o.spy.on_call_after("replay_recv", failures - 1, o.end_fn(mode));
            o.start(0, samples, None);
            o.finish();
            let what = format!("{mode:?} failures={failures} {:?}", o.names());
            assert_eq!((o.states(), o.count("replay_play"), o.count("replay_record")), (vec!["ended"], failures, 1), "{what}");
            assert_eq!(o.stat("rx_readout_retries"), failures as i64 - 1, "{what}");
            assert!(o.events(kinds::RX_OVERFLOW).is_empty(), "{what}");
            let unread: Vec<u64> = o.events(kinds::RX_UNREAD).iter().map(|e| e.payload["lost"].as_u64().unwrap()).collect();
            assert_eq!(unread, if mode == StopMode::Abort { vec![] } else { vec![samples] }, "{what}");
        }
    }
}

// The reference model (test plan §1): random bookings, device facts and ends, and what the radio must deliver, told, counted and recorded for them. The model has its own window, readout time, queue, origins
// and intervals: it calls neither `ezsdr_radio::replay` nor the owner.

/// Splitmix64.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n
    }
}

/// Root ticks a sample, the start lead, the delivery allowance, and the chunk in samples of the model's runs.
const MN: i64 = 200;
const MLEAD: i64 = 10 * MS;
const MCHUNK: i64 = 1_024;
/// `w_r`: one 2032-sample packet and 3 ms.
const MW: i64 = 2_032 * MN + 3 * MS;

struct MSeg {
    samples: i64,
    /// The root tick of its sample 0.
    origin: i64,
    /// What its booking fixed: the end of the bound before it, and the declared ready instant.
    e: i64,
    ready: i64,
    /// Ports from this one do not run their first command.
    late_from: Option<usize>,
    /// Its command goes out and does not run (the clock passes the start inside it); else the start has passed before the command.
    commanded: bool,
    /// `(chunk, port, count)`: that read fails `count` times.
    fails: Option<(i64, usize, usize)>,
    /// A Stop at this sample.
    stop_at: Option<i64>,
    /// The Stop's cut, once booked.
    stopped: Option<i64>,
}

/// The count of the chunk whose delivery the Run ends at, or the `(stream, segment, sample)` being recorded.
type FinishAt = Result<usize, (usize, usize, i64)>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Finish {
    Orderly,
    Abort,
    Loss,
}

struct Case {
    ports: usize,
    block_len: u32,
    segs: Vec<Vec<MSeg>>,
    /// Each port's overrun, in samples of a record.
    overrun: Vec<Option<i64>>,
    full: Vec<Vec<(i64, i64)>>,
    /// How and when the Run ends.
    finish: Option<(Finish, FinishAt)>,
}

impl Case {
    fn chans(&self, k: usize) -> Vec<usize> {
        (0..self.ports).filter(|c| c % self.segs.len() == k).collect()
    }
}

/// The declared readout of `samples` of `channels` channels, in root ticks: 15 ms and the bytes at 80 MB/s.
fn declared_ticks(samples: i64, channels: usize) -> i64 {
    let ns = 15_000_000 + (samples * channels as i64 * 4 * 1_000_000_000 + 79_999_999) / 80_000_000;
    (ns + 4) / 5
}

fn case(seed: u64) -> Case {
    let mut rng = Rng(0x40B0_0C4D ^ seed);
    let ports = 1 + rng.below(2) as usize;
    let streams = 1 + rng.below(ports as u64) as usize;
    let overrun: Vec<Option<i64>> = (0..ports).map(|_| (rng.below(5) == 0).then(|| 3 + rng.below(6_000) as i64)).collect();
    let mut segs: Vec<Vec<MSeg>> = (0..streams).map(|_| Vec::new()).collect();
    for (k, stream) in segs.iter_mut().enumerate() {
        for j in 0..1 + rng.below(3) as usize {
            let chans = (0..ports).filter(|c| c % streams == k).count();
            let big = rng.below(12) == 0;
            // A late radio is made by moving the device's clock past the start, which another stream's commands would see too. Half are long enough to be issued again.
            let late = rng.below(3) == 0 && streams == 1 && (0..ports).filter(|c| c % streams == k).all(|c| overrun[c].is_none());
            let late_from = late.then(|| rng.below(chans as u64) as usize);
            let samples = if big || late && rng.below(2) == 0 { 40_000 } else { 2 * (500 + rng.below(3_000) as i64) };
            let stop_at = (rng.below(if late { 2 } else { 4 }) == 0).then(|| if j == 0 && !late && rng.below(5) == 0 { -1 } else { rng.below(samples as u64) as i64 });
            stream.push(MSeg { samples, origin: 0, e: 0, ready: 0, late_from, commanded: rng.below(2) == 0, fails: None, stop_at, stopped: None });
        }
        // One segment of a stream meets a bad read; only the last one a read that never succeeds (its retries would make the next segment late).
        if rng.below(2) == 0 {
            let j = rng.below(stream.len() as u64) as usize;
            let chans = (0..ports).filter(|c| c % streams == k).count();
            let most = if j + 1 == stream.len() { 4 } else { 2 };
            stream[j].fails = Some((rng.below(3) as i64, rng.below(chans as u64) as usize, 1 + rng.below(most) as usize));
        }
    }
    let block_len = 300 + rng.below(400) as u32;
    let full = (0..streams)
        .map(|_| {
            (rng.below(4) == 0)
                .then(|| {
                    let from = rng.below(4_000) as i64;
                    (from, from + 1 + rng.below(3_000) as i64)
                })
                .into_iter()
                .collect()
        })
        .collect();
    let finish = (rng.below(3) > 0).then(|| {
        let mode = [Finish::Orderly, Finish::Orderly, Finish::Abort, Finish::Loss][rng.below(4) as usize];
        let k = rng.below(streams as u64) as usize;
        let j = rng.below(segs[k].len() as u64) as usize;
        let at = if rng.below(2) == 0 { Ok(1 + rng.below(8) as usize) } else { Err((k, j, rng.below(segs[k][j].samples as u64) as i64)) };
        (mode, at)
    });
    Case { ports, block_len, segs, overrun, full, finish }
}

/// One thing told about a stream: the kind, its sample (in the segment's clock, or the sample its root instant is), the count, and the origin of the SampleClock the time is on (`None`: the root).
type Told = (String, i64, u64, Option<i64>);

#[derive(Default)]
struct Expected {
    blocks: Vec<Vec<Got>>,
    told: Vec<Vec<Told>>,
    clocks: Vec<(i64, Option<i64>)>,
    record: i64,
    stops: i64,
    unread: i64,
    retries: i64,
    published: i64,
    count: i64,
    discarded: i64,
    /// The port of each readout command, by stream and segment.
    plays: BTreeMap<(usize, usize), Vec<usize>>,
}

/// What one run did, as the driver saw it: what the model cannot fix in advance.
#[derive(Default)]
struct Seen {
    /// Segments of each stream the owner began.
    begun: Vec<usize>,
    /// Where a late port was issued again, by stream and segment.
    t1: BTreeMap<(usize, usize), i64>,
    /// `(stream, segment)` in the order the readouts began, with how many chunks went out.
    read: Vec<(usize, usize, i64)>,
    /// The segments settled before the Run's end.
    settled: std::collections::BTreeSet<(usize, usize)>,
    /// The segments that left the readout queue before the Run's end.
    left: std::collections::BTreeSet<(usize, usize)>,
    /// The segments with a readout command out when the Run's end was booked.
    under_way: std::collections::BTreeSet<(usize, usize)>,
    /// The instant of the Run's end.
    ended: Option<i64>,
}

/// The intervals of one segment whose record ran to its cut: `(c, s of each port, A, B)`.
fn m_intervals(case: &Case, seen: &Seen, k: usize, j: usize, run_end: Option<i64>) -> (i64, i64, i64) {
    let seg = &case.segs[k][j];
    let mut c = seg.stopped.unwrap_or(seg.samples);
    if let Some(at) = run_end {
        c = c.min(((at - seg.origin).max(0) + MN - 1) / MN);
    }
    let (mut a, mut b) = (0, c);
    for (p, chan) in case.chans(k).into_iter().enumerate() {
        let late = seg.late_from.is_some_and(|from| p >= from);
        let s = if late { seen.t1.get(&(k, j)).map_or(c, |t1| ((t1 - seg.origin) / MN).min(c)) } else { 0 };
        // A port's overrun happens once, in the first of its records that gets there.
        let spent = |m: i64| case.segs[k][..j].iter().any(|before| before.stopped != Some(0) && m < before.samples && m < before.stopped.unwrap_or(before.samples) + 2_000);
        let g = match case.overrun[chan] {
            // Words are pairs of samples; a record that filled its range reads as whole (KL-64).
            Some(m) if m < seg.samples && m < c + 2_000 && !spent(m) => {
                let words = (m + 1) / 2;
                if 2 * words == seg.samples { seg.samples } else { 2 * (words - 1) }
            }
            _ => c,
        };
        let never = late && !seen.t1.contains_key(&(k, j));
        a = a.max(if never { c } else { s });
        b = b.min(if never { c } else { g });
    }
    (c, a, b)
}

fn model(case: &Case, seen: &Seen) -> Expected {
    let streams = case.segs.len();
    let mut out = Expected { blocks: vec![Vec::new(); streams], told: vec![Vec::new(); streams], ..Expected::default() };
    let finish = seen.ended.map(|at| (case.finish.unwrap().0, at));
    let block_len = i64::from(case.block_len);
    for k in 0..streams {
        for j in 0..case.segs[k].len() {
            let seg = &case.segs[k][j];
            let read = seen.read.iter().find(|r| (r.0, r.1) == (k, j)).map(|r| r.2);
            // The Run's end found it: before its readout began, or in it.
            let began = j < seen.begun[k];
            let recording_at_end = finish.filter(|_| began && !seen.settled.contains(&(k, j)));
            let (c, a, b) = m_intervals(case, seen, k, j, recording_at_end.map(|f| f.1));
            if !began || c == 0 {
                continue;
            }
            if seg.late_from.is_some() {
                out.told[k].push((kinds::LATE_COMMAND.to_owned(), 0, 0, None));
            }
            if let Some((Finish::Loss, _)) = recording_at_end {
                continue;
            }
            if let Some((Finish::Abort, at)) = recording_at_end {
                out.stops += i64::from(at >= seg.origin);
                continue;
            }
            out.stops += 1;
            out.record += a.max(b) - a;
            // The readout: chunk after chunk, port after port, whole blocks as they are whole.
            let mut p = a;
            let mut registered = false;
            let mut accepted = 0;
            let mut refused = false;
            let end = (b + 1) / 2 * 2;
            let chunks = if b > a { (end - a + MCHUNK - 1) / MCHUNK } else { 0 };
            let exhausted = seg.fails.filter(|f| f.2 == 4 && f.0 < chunks);
            let done = read.unwrap_or(0);
            for chunk in 0..done.min(chunks) {
                let held = (a + (chunk + 1) * MCHUNK).min(end);
                while p < b {
                    let stop = ((p / block_len + 1) * block_len).min(b);
                    if stop > held {
                        break;
                    }
                    registered = true;
                    let len = stop - p;
                    if case.full[k].iter().any(|(from, to)| (*from..*to).contains(&p)) {
                        out.discarded += len;
                        if !std::mem::replace(&mut refused, true) {
                            out.told[k].push((EventKind::LINK_BACKPRESSURE.to_owned(), p, 0, Some(seg.origin)));
                        }
                    } else {
                        let lost = (p > accepted).then(|| (p - accepted) as u64);
                        out.blocks[k].push(Got { first: p, len, gap: lost.is_some(), lost, origin: seg.origin });
                        out.published += len;
                        out.count += 1;
                        accepted = stop;
                    }
                    p = stop;
                }
            }
            // The commands of the chunks that went out, and of the one under way when it never succeeds.
            for chunk in 0..chunks {
                for (port, chan) in case.chans(k).into_iter().enumerate() {
                    let failures = seg.fails.filter(|f| (f.0, f.1) == (chunk, port)).map_or(0, |f| f.2);
                    let gave_up = exhausted.is_some_and(|f| (chunk, port) > (f.0, f.1));
                    // The chunk under way is commanded too when its command was out as the end was booked, or when it is the one that never succeeds.
                    let under_way = seen.under_way.contains(&(k, j)) || exhausted.is_some_and(|f| f.0 == chunk);
                    if read.is_some() && !gave_up && (chunk < done || chunk == done && under_way) {
                        out.plays.entry((k, j)).or_default().extend(std::iter::repeat_n(chan, if failures == 4 { 4 } else { failures + 1 }));
                        out.retries += failures.min(3) as i64;
                    }
                }
            }
            let clock_end = seg.origin + c * MN;
            if registered {
                out.clocks.push((seg.origin, Some(clock_end)));
            }
            let gave_up = exhausted.is_some_and(|f| read.is_some() && done == f.0);
            // A tail is on the segment's clock once a block was built, else on the root.
            let on = registered.then_some(seg.origin);
            let ran_out = chunks == done && read.is_some() || chunks == 0 && !matches!(finish, Some((_, at)) if at <= clock_end);
            // Nothing common: the whole segment is lost, told as it heads the queue, which is at once, so an abort at its cut's very instant comes after.
            let unrecorded = if b > a { a.max(b) } else { 0 };
            let ran_out = ran_out || b <= a && !matches!(finish, Some((_, at)) if at < clock_end);
            if gave_up {
                let cause = if b < c { "overrun" } else { "sequence" };
                out.told[k].push((format!("{} {cause}", kinds::RX_OVERFLOW), p, (c - p) as u64, on));
            } else if ran_out {
                if c > unrecorded {
                    out.told[k].push((format!("{} overrun", kinds::RX_OVERFLOW), unrecorded, (c - unrecorded) as u64, on));
                }
            } else if let Some((Finish::Orderly, _)) = finish {
                if b > p {
                    out.told[k].push((kinds::RX_UNREAD.to_owned(), p, (b - p) as u64, on));
                    out.unread += b - p;
                }
                if c > unrecorded {
                    out.told[k].push((format!("{} overrun", kinds::RX_OVERFLOW), unrecorded, (c - unrecorded) as u64, on));
                }
            }
        }
    }
    out
}

/// Books every segment of `case` at once, drives it, and compares everything with the model. Returns which paths it took.
fn run_case(seed: u64) -> Vec<&'static str> {
    let case = case(seed);
    let streams = case.segs.len();
    let faults = (0..case.ports).filter_map(|p| case.overrun[p].map(|m| FakeFault::ReplayRecordOverrun(p, m as u64))).collect();
    let mut o = build(Setup {
        rx: ["0:A:ubx:0", "0:B:ubx:0"][..case.ports].to_vec(),
        stream_of: (0..case.ports).map(|c| c % streams).collect(),
        chunk: MCHUNK as u64,
        block_len: case.block_len,
        faults,
        ..Setup::default()
    });
    let mut case = case;
    for (k, ranges) in case.full.iter().enumerate() {
        for (from, to) in ranges {
            o.rig.links[k].answer(*from, *to, ezsdr_kernel::stream::PublishOutcome::Full);
        }
    }
    let what = |o: &Own| format!("seed {seed}: {:?} PROBE {:?}", o.states(), o.names().iter().filter(|n| *n != "replay_fullness").collect::<Vec<_>>());
    // Booked at one instant, in a random order of the streams: each origin follows the declared queue.
    let mut rng = Rng(0x41B0_0C4D ^ seed);
    let received = o.core.now();
    let mut next = vec![0; streams];
    let mut queue_end = i64::MIN;
    let mut stream_end: Vec<Option<i64>> = vec![None; streams];
    let mut order = Vec::new();
    while (0..streams).any(|k| next[k] < case.segs[k].len()) {
        let k = rng.below(streams as u64) as usize;
        let (j, channels) = (next[k], case.chans(k).len());
        let Some(samples) = case.segs[k].get(j).map(|seg| seg.samples) else { continue };
        next[k] += 1;
        let (cut, bound_end) = j.checked_sub(1).map_or((None, received), |i| {
            let prev = &case.segs[k][i];
            (Some(prev.origin + prev.samples * MN), prev.origin + prev.samples * MN)
        });
        let ready = stream_end[k].map_or(received, |end| received.max(end + MW));
        let origin = (ready.max(cut.unwrap_or(i64::MIN)) + MLEAD).div_euclid(MN) * MN;
        let origin = if origin < ready.max(cut.unwrap_or(i64::MIN)) + MLEAD { origin + MN } else { origin };
        let seg = &mut case.segs[k][j];
        (seg.origin, seg.e, seg.ready) = (origin, bound_end, ready);
        o.start(k, samples as u64, None);
        order.push((k, j));
        let start = queue_end.max(origin + samples * MN + 2 * MW);
        queue_end = start + declared_ticks(samples, channels);
        stream_end[k] = Some(queue_end);
        assert_eq!(lock(&o.core.streams).line(stream_key(Dir::Rx, k)).unwrap().plan.last().unwrap().origin, origin, "seed {seed}: stream {k} segment {j}");
    }
    let mut seen = Seen { begun: vec![0; streams], ..Seen::default() };
    let chunks_out = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ended: Arc<Mutex<Option<i64>>> = Arc::default();
    // Whether the Run may end now: no recording segment is late, or has an overrun too close to where it would be cut for the model to say which comes first.
    let armed = Arc::new(AtomicBool::new(true));
    {
        let (chunks_out, ended, armed) = (chunks_out.clone(), ended.clone(), armed.clone());
        let finish = case.finish;
        let (core, end_fns) = (o.core.clone(), [o.end_fn(StopMode::Orderly), o.end_fn(StopMode::Abort)]);
        probe(&o.core, "rx_replay_before_delivery", move |_| {
            let n = chunks_out.load(Ordering::SeqCst) + 1;
            if let Some((mode, Ok(at))) = finish {
                if n >= at && armed.load(Ordering::SeqCst) && ended.lock().unwrap().is_none() {
                    // Between a chunk's last packet and its delivery. A loss between two turns is the sample trigger's.
                    *ended.lock().unwrap() = Some(core.now());
                    match mode {
                        Finish::Loss => _ = core.publish_loss(&crate::device::DeviceError::lost_before_call()),
                        _ => end_fns[usize::from(mode == Finish::Abort)](),
                    }
                }
            }
            if ended.lock().unwrap().is_none() {
                chunks_out.store(n, Ordering::SeqCst);
            }
        });
    }
    let late_now: Arc<Mutex<Option<(usize, i64)>>> = Arc::default();
    {
        let late_now = late_now.clone();
        let (core, time, fake) = (o.core.clone(), o.rig._time.clone(), o.fake.clone());
        probe(&o.core, "rx_replay_before_command", move |_| {
            let mut late = late_now.lock().unwrap();
            if let Some((left, origin)) = *late {
                if left == 0 {
                    go(&core, &time, &fake, origin + MS);
                    *late = None;
                } else {
                    *late = Some((left - 1, origin));
                }
            }
        });
    }
    // A Stop before the first segment's origin takes it off the line.
    for k in 0..streams {
        if case.segs[k][0].stop_at == Some(-1) {
            (o.stop_fn(k))();
            case.segs[k][0].stopped = Some(0);
            seen.begun[k] = 1;
        }
    }
    let mut hooked = std::collections::BTreeSet::new();
    let mut reading: Vec<Option<(usize, usize)>> = vec![None; streams];
    let mut lost = false;
    let until = o.dev() + 4_000 * MS;
    loop {
        // The cut a Stop or an end would give the recording segment of stream `k` now.
        let recording = |o: &Own, case: &Case, seen: &Seen, k: usize| {
            let j = seen.begun[k].checked_sub(1)?;
            (o.states()[k] == "recording" && o.core.now() >= case.segs[k][j].origin).then(|| (j, (o.core.now() - case.segs[k][j].origin + MN - 1) / MN))
        };
        let clear = |case: &Case, k: usize, c: i64| case.chans(k).iter().all(|&chan| case.overrun[chan].is_none_or(|m| m + 1_500 < c || m > c + 5_000));
        let safe = (0..streams).all(|k| recording(&o, &case, &seen, k).is_none_or(|(j, c)| case.segs[k][j].late_from.is_none() && clear(&case, k, c)));
        armed.store(safe, Ordering::SeqCst);
        for k in 0..streams {
            let Some((j, c)) = recording(&o, &case, &seen, k) else { continue };
            // A late segment's Stop waits for its second issue, which the model takes from the event.
            let issued = case.segs[k][j].late_from.is_none() || o.events(kinds::LATE_COMMAND).iter().any(|e| e.payload["requested"]["ticks"].as_i64() == Some(case.segs[k][j].origin));
            let seg = &mut case.segs[k][j];
            let due = issued && seg.stopped.is_none() && seg.stop_at.is_some_and(|s| c > s) && c < seg.samples && ended.lock().unwrap().is_none() && !lost;
            if due && clear(&case, k, c) {
                (o.stop_fn(k))();
                case.segs[k][j].stopped = Some(c);
                // The next one's origin follows the cut it now has.
                let origin = case.segs[k][j].origin;
                if let Some(after) = case.segs[k].get_mut(j + 1) {
                    let least = after.ready.max(origin + c * MN) + MLEAD;
                    after.origin = after.e.max((least + MN - 1).div_euclid(MN) * MN);
                }
            }
        }
        if let Some((mode, Err((k, j, sample)))) = case.finish {
            if ended.lock().unwrap().is_none() && !lost && safe && recording(&o, &case, &seen, k).is_some_and(|(at, c)| at == j && c > sample) {
                *ended.lock().unwrap() = Some(o.core.now());
                for (k, segment) in reading.iter().enumerate() {
                    if let Some(segment) = segment.filter(|_| o.owners[k].state().taking()) {
                        seen.under_way.insert(segment);
                    }
                }
                match mode {
                    Finish::Orderly => (o.end_fn(StopMode::Orderly))(),
                    Finish::Abort => (o.end_fn(StopMode::Abort))(),
                    Finish::Loss => lost = o.core.publish_loss(&crate::device::DeviceError::lost_before_call()),
                }
            }
        }
        lost |= o.core.is_lost();

        // As the run loop: an owner passes again at once while it says it is busy, and the clock moves only when it would sleep.
        let mut turns: Vec<usize> = (0..streams).rev().collect();
        while let Some(k) = turns.pop() {
            let was = o.states()[k];
            if was == "idle" {
                let j = seen.begun[k];
                if let Some((seg, from)) = case.segs[k].get(j).and_then(|seg| seg.late_from.map(|from| (seg, from))) {
                    // Set once for a segment, however often the idle owner passes.
                    if !seg.commanded {
                        *late_now.lock().unwrap() = Some((from, seg.origin));
                    } else if hooked.insert(j) {
                        let (core, time, fake, origin) = (o.core.clone(), o.rig._time.clone(), o.fake.clone(), seg.origin);
                        o.spy.on_call_after("replay_rx_start", from, move || go(&core, &time, &fake, origin + MS));
                    }
                }
            }
            let (before, open) = (chunks_out.load(Ordering::SeqCst), ended.lock().unwrap().is_none());
            if o.owners[k].pass() {
                turns.push(k);
            }
            *late_now.lock().unwrap() = None;
            let state = o.states()[k];
            if was == "idle" && state == "recording" {
                seen.begun[k] += 1;
            }
            if was == "recording" && state != "recording" && ended.lock().unwrap().is_none() {
                seen.settled.insert((k, seen.begun[k] - 1));
            }
            if matches!(was, "queued" | "reading") && !matches!(state, "queued" | "reading") && ended.lock().unwrap().is_none() && !lost {
                seen.left.insert((k, seen.begun[k] - 1));
            }
            if let Some(r) = reading[k] {
                // The end was booked at a delivery inside this pass: that chunk's command was out.
                if open && ended.lock().unwrap().is_some() {
                    seen.under_way.insert(r);
                }
                let chunks = chunks_out.load(Ordering::SeqCst) - before;
                seen.read.iter_mut().find(|read| (read.0, read.1) == r).unwrap().2 += chunks as i64;
                if state != "reading" {
                    reading[k] = None;
                }
            }
            if was != "reading" && state == "reading" {
                let j = seen.begun[k] - 1;
                seen.read.push((k, j, 0));
                reading[k] = Some((k, j));
                // This segment's bad read: its failures are the next commands of its chunk and port.
                if let Some((chunk, port, count)) = case.segs[k][j].fails {
                    let t1 = o
                        .events(kinds::LATE_COMMAND)
                        .iter()
                        .filter_map(|e| e.payload["applied"]["ticks"].as_i64())
                        .find(|t1| *t1 > case.segs[k][j].origin && *t1 < case.segs[k][j].origin + case.segs[k][j].samples * MN);
                    if let Some(t1) = t1.filter(|_| case.segs[k][j].late_from.is_some()) {
                        seen.t1.insert((k, j), t1);
                    }
                    let (_, a, b) = m_intervals(&case, &seen, k, j, None);
                    let chunks = ((b + 1) / 2 * 2 - a + MCHUNK - 1) / MCHUNK;
                    if chunk < chunks {
                        let skip = chunk as usize * case.chans(k).len() + port;
                        for i in 0..count {
                            o.spy.fail_after("replay_play", skip + i);
                        }
                    }
                }
            }
        }
        let done = (0..streams).all(|k| match o.states()[k] {
            "idle" => seen.begun[k] == case.segs[k].len() || ended.lock().unwrap().is_some(),
            "ended" | "lost" => true,
            _ => false,
        });
        if done {
            break;
        }
        assert!(o.dev() < until, "{}", what(&o));
        o.at(o.dev() + MS / 2);
    }
    lost |= o.core.is_lost();
    seen.ended = *ended.lock().unwrap();
    // Where each late port was issued again: the event says it, and the model checks that it is where a second issue can be.
    let late: Vec<(i64, Option<i64>)> = o.events(kinds::LATE_COMMAND).iter().map(|e| (e.payload["requested"]["ticks"].as_i64().unwrap(), e.payload["applied"]["ticks"].as_i64())).collect();
    for (requested, applied) in &late {
        let (k, j) = (0..streams)
            .flat_map(|k| (0..case.segs[k].len()).map(move |j| (k, j)))
            .find(|&(k, j)| case.segs[k][j].origin == *requested)
            .unwrap_or_else(|| panic!("seed {seed}: no segment at {requested}"));
        // Nothing was issued again: the model finds the port never recorded.
        let Some(applied) = applied else { continue };
        let after = applied - requested;
        assert!(after % (2 * MN) == 0 && (MLEAD..=4 * MW + MLEAD).contains(&after), "seed {seed}: issued again {after} ticks on");
        assert!(after / MN < case.segs[k][j].samples, "seed {seed}: a start is told where samples are left");
        seen.t1.insert((k, j), *applied);
    }
    // No sample goes unread in silence: a segment that left the queue before the Run's end, every begun one when nothing ended it, was read to the last chunk, or to the chunk whose retries ran out.
    for k in 0..streams {
        for j in 0..seen.begun[k] {
            let (c, a, b) = m_intervals(&case, &seen, k, j, None);
            if c == 0 || seen.ended.is_some() && !seen.left.contains(&(k, j)) {
                continue;
            }
            let chunks = if b > a { ((b + 1) / 2 * 2 - a + MCHUNK - 1) / MCHUNK } else { 0 };
            // With nothing to read the record goes to the sweep without waiting its turn.
            assert!(chunks == 0 || seen.left.contains(&(k, j)), "seed {seed}: stream {k} segment {j} never left the queue, {}", what(&o));
            let through = case.segs[k][j].fails.filter(|f| f.2 == 4 && f.0 < chunks).map_or(chunks, |f| f.0);
            let done = seen.read.iter().find(|r| (r.0, r.1) == (k, j)).map(|r| r.2);
            assert!(done.unwrap_or(0) == through && (chunks == 0 || done.is_some()), "seed {seed}: stream {k} segment {j}: {done:?} of {through} chunks read, {}", what(&o));
        }
    }
    let want = model(&case, &seen);
    for k in 0..streams {
        let got = o.taken(k, &case.chans(k));
        let shape: Vec<_> = case.segs[k].iter().map(|s| (s.samples, s.origin, s.late_from, s.fails, s.stop_at, s.stopped)).collect();
        assert_eq!(
            got,
            want.blocks[k],
            "blocks of stream {k}, {shape:?} read {:?} {:?} overrun {:?} full {:?} block_len {}, {}",
            seen.read,
            case.finish,
            case.overrun,
            case.full,
            case.block_len,
            what(&o)
        );
        let node = o.core.stream_node(Dir::Rx, k);
        o.events(kinds::LATE_COMMAND);
        let told: Vec<Told> = o
            .seen
            .borrow()
            .iter()
            .filter(|e| matches!(&e.source, ezsdr_kernel::event::EventSource::Node { node: n } if *n == node))
            .map(|e| {
                let domain = e.time.domain();
                let ticks = e.time.ticks_in(domain).unwrap();
                let on = (domain != o.core.root).then(|| match o.core.clocks.get(domain).unwrap().kind {
                    ezsdr_kernel::time::ClockDomainKind::Derived { origin, .. } => origin,
                    _ => panic!("a SampleClock"),
                });
                match e.kind.as_str() {
                    kinds::LATE_COMMAND => (e.kind.as_str().to_owned(), 0, 0, on),
                    kind => {
                        let segment = case.segs[k].iter().rev().find(|seg| domain == o.core.root && seg.origin <= ticks);
                        let sample = segment.map_or(ticks, |seg| (ticks - seg.origin) / MN);
                        match kind {
                            kinds::RX_OVERFLOW => {
                                let payload = RxOverflowPayload::from_payload(&e.payload).unwrap();
                                let cause = if payload.cause == RxOverflowCause::Overrun { "overrun" } else { "sequence" };
                                (format!("{kind} {cause}"), sample, payload.lost, on)
                            }
                            kinds::RX_UNREAD => (kind.to_owned(), sample, e.payload["lost"].as_u64().unwrap(), on),
                            _ => (kind.to_owned(), sample, 0, on),
                        }
                    }
                }
            })
            .collect();
        let shape: Vec<_> = case.segs[k].iter().map(|s| (s.samples, s.origin, s.late_from, s.fails, s.stop_at, s.stopped)).collect();
        // The collector keeps the order of one kind, not across kinds (they come by different queues).
        let by_kind = |mut told: Vec<Told>| {
            told.sort_by(|a, b| a.0.cmp(&b.0));
            told
        };
        let (told, expected) = (by_kind(told), by_kind(want.told[k].clone()));
        assert_eq!(
            told,
            expected,
            "events of stream {k}, {shape:?} begun {:?} read {:?} ended {:?} {:?} overrun {:?} full {:?}, {}",
            seen.begun,
            seen.read,
            seen.ended,
            case.finish,
            case.overrun,
            case.full,
            what(&o)
        );
    }
    let mut clocks = o.clocks();
    clocks.sort();
    let mut want_clocks = want.clocks.clone();
    want_clocks.sort();
    assert_eq!(clocks, want_clocks, "clocks, {}", what(&o));
    let plays: Vec<usize> = o.of("replay_play").iter().map(|line| field(line, "port=") as usize).collect();
    let want_plays: Vec<usize> = order.iter().flat_map(|segment| want.plays.get(segment).cloned().unwrap_or_default()).collect();
    // A loss may find the next chunk's first command already out.
    let extra = usize::from(lost && plays.len() == want_plays.len() + 1);
    assert_eq!(plays[..plays.len() - extra], want_plays, "the readout commands, in the queue's order, {}", what(&o));
    lock(&o.core.streams).record(&o.core);
    let written = lock(&o.core.rec).written();
    let section = written.into_iter().find(|(name, _)| *name == "segments").map_or_else(Vec::new, |(_, rows)| rows.as_array().unwrap().clone());
    let mut rows: Vec<(usize, i64, i64)> = section
        .iter()
        .filter(|row| row["direction"] == "rx")
        .map(|row| (row["stream"].as_u64().unwrap() as usize, row["origin"]["ticks"].as_i64().unwrap(), row["ended_at"]["ticks"].as_i64().unwrap()))
        .collect();
    rows.sort();
    // RM-43: a row for every segment that began before the Run's end, ended at its cut: its bound, its Stop, or the end's instant. An abort cuts a record under way at the first sample not delivered,
    // which is its sample 0 (RM-16): no row.
    let aborted = case.finish.is_some_and(|f| f.0 == Finish::Abort);
    let mut want_rows: Vec<(usize, i64, i64)> = (0..streams)
        .flat_map(|k| case.segs[k].iter().map(move |seg| (k, seg)))
        .filter_map(|(k, seg)| {
            let mut c = seg.stopped.unwrap_or(seg.samples);
            if let Some(at) = seen.ended {
                if aborted && at < seg.origin + c * MN {
                    return None;
                }
                c = c.min(((at - seg.origin).max(0) + MN - 1) / MN);
            }
            (c > 0).then_some((k, seg.origin, seg.origin + c * MN))
        })
        .collect();
    want_rows.sort();
    assert_eq!(rows, want_rows, "segments, {:?} ended {:?}, {}", case.finish, seen.ended, what(&o));
    let stats = ["rx_record_samples", "rx_stops_applied", "rx_unread_samples", "rx_readout_retries"].map(|name| o.stat(name));
    assert_eq!(stats, [want.record, want.stops, want.unread, want.retries], "record, stops, unread, retries: {}", what(&o));
    let published = ["rx_samples", "rx_blocks", rx_link::DISCARDED_STAT].map(|name| lock(&o.core.rec).stats.get(name).copied().unwrap_or(0));
    assert_eq!(published, [want.published, want.count, want.discarded], "samples, blocks, discarded: {}", what(&o));
    let mut took = Vec::new();
    let segs: Vec<&MSeg> = case.segs.iter().flatten().collect();
    if segs.iter().any(|s| s.late_from.is_some()) && !seen.t1.is_empty() {
        took.push("issued again");
    }
    if segs.iter().any(|s| s.late_from.is_some() && s.commanded) && !late.is_empty() {
        took.push("commanded late");
    }
    if segs.iter().any(|s| s.late_from.is_some() && s.stopped.is_some()) {
        took.push("late and stopped");
    }
    if late.iter().any(|(_, applied)| applied.is_none()) {
        took.push("never");
    }
    for (name, on) in [
        ("stopped", segs.iter().any(|s| s.stopped.is_some_and(|c| c > 0))),
        ("vanished", segs.iter().any(|s| s.stopped == Some(0))),
        ("overrun tail", want.told.iter().flatten().any(|t| t.0.ends_with("overrun"))),
        ("exhausted", want.told.iter().flatten().any(|t| t.0.ends_with("sequence"))),
        ("retried", want.retries > 0),
        ("discarded", want.discarded > 0),
        ("unread", want.unread > 0),
        ("aborted", seen.ended.is_some() && case.finish.is_some_and(|f| f.0 == Finish::Abort)),
        ("lost", lost),
        ("lost at delivery", lost && case.finish.is_some_and(|f| f.0 == Finish::Loss && f.1.is_ok())),
        ("two streams", streams == 2),
    ] {
        if on {
            took.push(name);
        }
    }
    took
}

#[test]
fn rx4_m01_random_segments_match_the_model() {
    // Test plan §1: 300 seeds, 1 or 2 ports on 1 or 2 streams, 1 to 3 segments each, with late radios, overruns, bad reads, full links, Stops, ends and losses. Blocks (and their contents, `taken`), events,
    // clocks, readout commands, segment rows and counters against the model.
    let mut reached = BTreeMap::new();
    for seed in 0..300 {
        for path in run_case(seed) {
            *reached.entry(path).or_insert(0) += 1;
        }
    }
    let paths = [
        "commanded late",
        "late and stopped",
        "issued again",
        "never",
        "stopped",
        "vanished",
        "overrun tail",
        "exhausted",
        "retried",
        "discarded",
        "unread",
        "aborted",
        "lost",
        "lost at delivery",
        "two streams",
    ];
    assert!(paths.iter().all(|path| reached.get(path).is_some_and(|n| *n >= 3)), "{reached:?}");
}

#[test]
fn rx4_d04_a_record_report_is_a_row_once() {
    // S23, design 8c RX 8.1: a radio that did not run its command reports on its block's record queue. Whichever owner drains it, it is one row of `async` with its name, its device, no port and no tick,
    // under its own kind and not under `other`; it decides nothing. The late radio on each of two devices in turn.
    for late in 0..2usize {
        let mut o = build(Setup { rx: vec!["0:A:ubx:0", "1:A:ubx:0"], stream_of: vec![0, 1], devices: 2, ..Setup::default() });
        o.start(late, LEN, None);
        let (core, time, fake, lines) = (o.core.clone(), o.rig._time.clone(), o.fake.clone(), o.core.clone());
        o.rig.spies[late].on_call_after("replay_rx_start", 0, move || {
            let origin = lock(&lines.streams).line(stream_key(Dir::Rx, late)).unwrap().plan.first().unwrap().origin;
            go(&core, &time, &fake, origin + MS);
        });
        o.finish();
        let written = lock(&o.core.rec).written();
        let rows = written.iter().find(|(name, _)| *name == "async").map(|(_, rows)| rows.as_array().unwrap().clone()).expect("async rows");
        let records: Vec<_> = rows.iter().filter(|row| row["record"] == true).collect();
        assert_eq!(records.len(), 1, "{rows:?}");
        let row = records[0];
        assert_eq!((row["code"].as_str(), &row["tick"], &row["channel"]), (Some("LateCommand"), &serde_json::Value::Null, &serde_json::Value::Null), "{row:?}");
        assert_eq!((row["device"].as_u64(), row["replay"].as_bool(), row["drain"].as_u64().is_some()), (Some(late as u64), Some(true), true), "{row:?}");
        assert_eq!(crate::provider::core::async_key(row, false), ezsdr_radio::records::RowKey::kind("LateCommand"));
        // The words decided: the radio was issued again.
        assert_eq!((o.events(kinds::LATE_COMMAND).len(), o.stat("rx_stops_applied")), (1, 1), "device {late}");
    }
}

/// Publishes another owner's loss at the `nth` pass of the test point `at`.
fn lose_at(o: &Own, at: &'static str, nth: usize) {
    let (core, seen) = (o.core.clone(), AtomicUsize::new(0));
    probe(&o.core, at, move |_| {
        if seen.fetch_add(1, Ordering::SeqCst) + 1 == nth {
            core.publish_loss(&crate::device::DeviceError::lost_before_call());
        }
    });
}

#[test]
fn rx4_c14_a_loss_published_at_a_delivery_publishes_nothing() {
    // UR-29: another owner's loss after a chunk's last packet and before its delivery, on a middle chunk and on the last: that chunk is not published, no tail is told, the registered clock ends.
    for last in [false, true] {
        let mut o = reading(1, CHUNK, 3_000, vec![FakeFault::ReplayRecordOverrun(0, 18_000)]);
        lose_at(&o, "rx_replay_before_delivery", if last { 3 } else { 2 });
        o.start(0, 20_000, None);
        o.finish();
        let got = o.taken(0, &[0]);
        assert_eq!(spans(&got), grid(0, if last { 15_000 } else { 6_000 }, 3_000), "last={last}");
        assert!(o.events(kinds::RX_OVERFLOW).is_empty() && o.events(kinds::RX_UNREAD).is_empty(), "last={last}");
        assert_eq!((o.states(), o.clocks()), (vec!["lost"], vec![(got[0].origin, Some(got[0].origin + 20_000 * 200))]), "last={last}");
    }
}

#[test]
fn rx4_c15_nothing_is_booked_or_told_after_a_loss() {
    // UR-29: the loss published as the segment is about to settle, to tell its tails, or to be refused: no row or count of a stop, no tail, no COMMAND_REJECTED.
    let mut o = reading(1, CHUNK, 3_000, vec![]);
    lose_at(&o, "rx_replay_before_settle", 1);
    o.start(0, 2_000, None);
    o.finish();
    assert_eq!((o.states(), o.applied(), o.stat("rx_stops_applied"), o.stat("rx_record_samples")), (vec!["lost"], 0, 0, 0), "settle");
    let mut o = reading(1, CHUNK, 3_000, vec![FakeFault::ReplayRecordOverrun(0, 4_000)]);
    lose_at(&o, "rx_replay_before_tails", 1);
    o.start(0, 6_000, None);
    o.finish();
    // The overrun fired: without it there is no tail to tell, and no loss.
    assert_eq!(o.states(), ["lost"], "tails");
    assert!(!o.taken(0, &[0]).is_empty() && o.events(kinds::RX_OVERFLOW).is_empty(), "tails");
    let mut o = reading(1, CHUNK, 3_000, vec![]);
    lose_at(&o, "rx_replay_before_refuse", 1);
    o.spy.fail_after("replay_record", 0);
    o.start(0, 2_000, None);
    o.finish();
    assert!(o.refusals().is_empty(), "refuse: {:?}", o.refusals());
    let mut o = reading(1, CHUNK, 3_000, vec![]);
    lose_at(&o, "rx_replay_before_give_up_booking", 1);
    o.start(0, 100_000, None);
    let origin = o.recording(0);
    o.drive(100, |o| o.dev() > origin);
    (o.end_fn(StopMode::Abort))();
    o.finish();
    assert_eq!((o.states(), o.stat("rx_stops_applied")), (vec!["lost"], 0), "give up");
}

/// The `at` of each `rx_stop` row, in order.
fn rx_stops(o: &Own) -> Vec<i64> {
    let written = lock(&o.core.rec).written();
    let rows = written.iter().find(|(name, _)| *name == "applied").map(|(_, rows)| rows.as_array().unwrap().clone()).unwrap_or_default();
    rows.iter().filter(|row| row["key"] == "rx_stop").map(|row| row["at"]["ticks"].as_i64().unwrap()).collect()
}

/// The `(stream, ended_at)` of each receive row of `segments`, in order.
fn segment_ends(o: &Own) -> Vec<(u64, i64)> {
    lock(&o.core.streams).record(&o.core);
    let written = lock(&o.core.rec).written();
    let rows = written.iter().find(|(name, _)| *name == "segments").map(|(_, rows)| rows.as_array().unwrap().clone()).unwrap_or_default();
    let mut ends: Vec<(u64, i64)> = rows.iter().filter(|row| row["direction"] == "rx").map(|row| (row["stream"].as_u64().unwrap(), row["ended_at"]["ticks"].as_i64().unwrap())).collect();
    ends.sort();
    ends
}

#[test]
fn rx4_b20_a_segment_given_up_early_settles_at_its_cut() {
    // RM-25, RM-40: both starts missed, so nothing is recorded: the segment still settles at its cut, with the cut the plan has then. A Stop before that cuts it; the next segments follow the Stop, not the
    // record's first bound. Until then no call reaches the block or a radio.
    for what in ["stop", "orderly", "abort", "loss", "frozen"] {
        let mut o = build(Setup { rx: vec!["0:A:ubx:0", "0:B:ubx:0"], stream_of: vec![0, 1], ..Setup::default() });
        o.start(0, LEN4, None);
        o.late(0, 0);
        // The second issue starts a lead after it is made: the clock passes that too.
        let (core, time, fake) = (o.core.clone(), o.rig._time.clone(), o.fake.clone());
        o.spy.on_call_after("replay_rx_start", 1, move || go(&core, &time, &fake, fake.time_now().unwrap() + 50 * MS));
        o.drive(100, |o| o.count("replay_rx_start") == 2);
        let origin = o.origin(0);
        let until = o.dev() + 100 * MS;
        o.drive(200, |o| o.dev() >= until);
        let calls = o.lines().len();
        let until = o.dev() + 20 * MS;
        o.drive(100, |o| o.dev() >= until);
        assert_eq!((o.states()[0], o.lines().len(), o.applied()), ("recording", calls, 0), "{what}: {:?}", o.names());
        let end = origin + LEN4 as i64 * 200;
        // The cut a command at `now` leaves: the first sample at or after it.
        let cut_at = |now: i64| origin + (now - origin + 199) / 200 * 200;
        let now = o.core.now();
        match what {
            "stop" => {
                (o.stop_fn(0))();
                o.start(0, 2_000, None);
                o.start(1, 2_000, None);
                o.drive(400, |o| o.count("replay_play") == 2);
                assert!(o.dev() < end, "{what}: the next segments do not wait for the first bound");
                o.finish();
                let stops = rx_stops(&o);
                assert_eq!((stops.len(), stops[0]), (3, cut_at(now)), "{what}");
                assert_eq!(segment_ends(&o).iter().filter(|row| row.0 == 0).map(|row| row.1).min(), Some(stops[0]), "{what}");
            }
            "orderly" | "abort" => {
                (o.end_fn(if what == "orderly" { StopMode::Orderly } else { StopMode::Abort }))();
                o.finish();
                // An orderly end settles it: one row and the settle's drain of the record queue. An abort has neither.
                let (rows, drains) = if what == "orderly" { (vec![cut_at(now)], 1) } else { (vec![], 0) };
                assert_eq!((o.states()[0], rx_stops(&o), o.stat("rx_stops_applied"), o.lines().len()), ("ended", rows, 1, calls + drains), "{what}: {:?}", o.names());
            }
            "loss" => {
                assert!(o.core.publish_loss(&crate::device::DeviceError::lost_before_call()));
                o.finish();
                assert_eq!((o.states()[0], o.applied(), o.lines().len()), ("lost", 0, calls), "{what}");
            }
            _ => {
                // The device's clock reads stand still: the host's bounds the wait (1 ms a step, the spy gives a frozen answer up after 10 000 reads).
                o.spy.freeze_time();
                let from = o.dev();
                while o.applied() == 0 && o.dev() - from < 5_000 * MS {
                    o.at(o.dev() + MS);
                    o.pass();
                }
                assert_eq!(rx_stops(&o), [end], "{what}");
            }
        }
    }
}

#[test]
fn rx4_b22_a_long_session_keeps_no_more_orders_than_its_plan() {
    // Twenty short segments one after another: the ledger drops each finished order once the line has dropped its segment.
    let mut o = own(1, 1, 0, vec![]);
    for segment in 0..20 {
        o.start(0, 200, None);
        o.finish();
        let kept = lock(&o.core.streams).rx_readouts.finished_kept();
        assert!(kept <= 2, "segment {segment}: {kept} orders kept");
    }
    assert_eq!(o.stat("rx_record_samples"), 20 * 200);
}

#[test]
fn rx4_p01_a_port_that_loses_the_head_of_a_record_is_proved_at_the_arm() {
    // UR-13d (bench 2026-12-23): after a kill the next record lacks its head. The arm's own records take the loss, and the first segment is whole and starts at its origin.
    for lost in [50u64, 5_000] {
        let mut o = own(1, 1, 0, vec![FakeFault::ReplayRecordHeadLoss(0, lost)]);
        o.start(0, LEN, None);
        let origin = o.recording(0);
        o.finish();
        let (_, share) = o.share(0);
        assert_eq!(o.fake.replay_dram(share, 1), [Some(o.fake.rx_content(0, origin, 200))], "{lost}: the first sample is the origin's");
        assert_eq!(o.stat("rx_record_samples"), LEN as i64, "{lost}");
        assert!(o.events(kinds::RX_OVERFLOW).is_empty(), "{lost}: {:?}", o.events(kinds::RX_OVERFLOW));
    }
}

#[test]
fn rm_25_a_late_start_is_told_before_a_stalled_record_settles() {
    // The device's clock stands before the origin while the host's goes on: the record settles by the host's clock (UR-29a), the late start told first.
    let mut o = own(1, 1, 0, vec![]);
    o.start(0, 1_000, Some(-MS));
    let origin = o.recording(0);
    assert!(o.dev() < origin);
    o.pass();
    assert!(o.events(kinds::LATE_COMMAND).is_empty(), "not before the segment begins");
    o.spy.freeze_time();
    // 10 ms a turn: the spy gives a still clock up after 10 000 reads.
    for _ in 0..200 {
        o.at(o.dev() + 10 * MS);
        o.pass();
        if o.states() != ["recording"] {
            break;
        }
    }
    assert!(o.states() != ["recording"], "the record settles by the host's clock");
    assert_eq!(o.events(kinds::LATE_COMMAND).len(), 1, "{:?}", o.names());
}

#[test]
fn rm_44_a_receive_replay_start_is_planned_and_a_replay_transmit_start_waits() {
    let o = own(1, 1, 1, vec![]);
    let asked = |id: u64, action: Action, node: ezsdr_kernel::id::ResourceId| o.control.lock().unwrap().book(Dispatched::new(ActionId(id), action, Some(node)));
    let ask = (Key::parse("radio.report_start").unwrap(), Value::from(true));
    let node = o.core.stream_node(Dir::Rx, 0);
    let params = BTreeMap::from([ask.clone(), (Key::parse(ezsdr_radio::RX_SAMPLES).unwrap(), Value::from(4_000))]);
    let start = Action::Command { target: target_of(&node), ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(), verb: Ident::parse("start_rx").unwrap(), params, at: None };
    asked(70, start, node);
    let bytes = waveform_bytes(TX_LEN, 1);
    let hash = ContentHash::of_bytes(&bytes);
    let waveform = ezsdr_kernel::manifest::ingest_input(Ident::parse("waveform").unwrap(), ezsdr_kernel::spec::Namespace::parse("ezsdr.input").unwrap(), format!("mem:{hash}"), &bytes);
    let node = o.core.stream_node(Dir::Tx, 0);
    let clock = o.rig.radio.prepared.as_ref().unwrap().tx[0].clock.unwrap();
    let at = AbsoluteDeadline::new(TimePoint::new(clock.domain, clock.at_or_after(o.dev() + 100 * MS)));
    let burst = Action::TxBurst { target: target_of(&node), waveform: waveform.into(), repeat: true, at, requested_at: None, late_policy: LatePolicy::DropAndFlag, metadata: BTreeMap::from([ask]) };
    asked(71, burst, node);
    let origin = lock(&o.core.streams).planned(stream_key(Dir::Rx, 0)).last().expect("the start's segment").segment.origin;
    let answers: Vec<_> = o.events(kinds::START_RESULT).iter().map(|event| (event.payload["action"].clone(), event.payload["outcome"].clone(), event.payload.get("at").cloned())).collect();
    assert_eq!(answers, [(70.into(), "planned".into(), Some(serde_json::to_value(o.core.at(origin)).unwrap()))]);
    // The transmit start is booked and waits for its owner's plays.
    assert_eq!(lock(&o.core.streams).asked.booked(), [ActionId(71)]);
}

#[test]
fn ur_29_a_receive_stop_after_the_loss_releases_nothing() {
    let o = own(1, 1, 0, vec![]);
    o.core.device_lost(Some(0), "scripted");
    o.at(o.dev() + 100 * MS);
    let queued = [(0, ezsdr_radio::replay::Readout { order: 99, ready: 0, dur: 10 })];
    let next = |core: &Core| lock(&core.streams).rx_readouts.ready(&queued, 0, 0, 1);
    let before = next(&o.core);
    o.stop_fn(0)();
    assert_eq!(next(&o.core), before, "UR-26: nothing of the Stop is applied");
}

#[test]
fn rm_25_a_replay_start_a_stop_moved_during_its_lo_wait_begins_at_its_new_origin() {
    // `fails`: the device also refuses B's configure, which a moved start does not hide.
    for fails in [false, true] {
        // RM-25: A is refused, so B waits behind A's bound and lead; a `Stop` while B's LO settles cuts A's running call and moves B earlier.
        let defaults = own(1, 1, 0, vec![]).core.description.defaults();
        let Some(Value::Scalar(ezsdr_kernel::spec::Scalar::Num(hz))) = defaults.get(&Key::parse("radio.rx.c0.frequency_hz").unwrap()) else { panic!("a frequency") };
        let mut o = own(1, 1, 0, vec![FakeFault::LoUnlocked { dir: Dir::Rx, chan: 0, hz: hz.get(), reads: 4 }]);
        let a = o.start(0, 100_000, None);
        o.spy.fail_after("apply", 0);
        o.pass();
        o.at(o.dev() + MS);
        let b = o.start(0, 10_000, None);
        let origin = |core: &Core| lock(&core.streams).planned(stream_key(Dir::Rx, 0)).first().expect("B's segment").segment.origin;
        let before = origin(&o.core);
        let seen = Arc::new(Mutex::new(None));
        let (core, time, fake, stop, after) = (o.core.clone(), o.rig._time.clone(), o.fake.clone(), o.stop_fn(0), seen.clone());
        o.spy.on_call_after("apply", 0, move || {
            go(&core, &time, &fake, fake.time_now().unwrap() + 10 * MS);
            stop();
            *after.lock().unwrap() = Some(origin(&core));
        });
        let ledger = Arc::new(Mutex::new(None));
        let (core, time, fake, kept) = (o.core.clone(), o.rig._time.clone(), o.fake.clone(), ledger.clone());
        o.core.probes.lock().unwrap().insert(
            "rx_replay_before_refuse",
            Arc::new(move |_| {
                go(&core, &time, &fake, fake.time_now().unwrap() + 5 * MS);
                *kept.lock().unwrap() = Some(lock(&core.streams).rx_readouts.clone());
            }),
        );
        if fails {
            o.spy.fail_after("apply", 0);
        }
        o.pass();
        let moved = seen.lock().unwrap().expect("the Stop came during B's configure");
        assert!(moved < before, "the Stop moved B: {moved} {before}");
        if !fails {
            // RM-40: nothing left the queue, so it holds declared times only, as before the refusal that was none.
            assert_eq!(Some(lock(&o.core.streams).rx_readouts.clone()), *ledger.lock().unwrap(), "the readout queue");
        }
        o.finish();
        assert_eq!(o.refusals().iter().map(|(id, _)| *id).collect::<Vec<_>>(), if fails { vec![Some(a), Some(b)] } else { vec![Some(a)] }, "{fails}");
        assert_eq!(o.count("replay_rx_start"), usize::from(!fails), "B records: {fails}");
    }
}

/// RM-25, RM-40 (#181): behind a record that never began, stopped in its lead or refused by the device, the port is swept for `w_r`, one packet and 3 ms: the record booked next, at once, begins that and the lead behind the end
/// planned for it and is whole at every rate. Behind the shortest record that ran, its readout decides, as it always did.
#[test]
fn rm_40_the_record_behind_one_that_never_began_is_whole() {
    let (mut wrong, mut cases) = (Vec::new(), 0);
    for n in [200, 700, 800, 1_000, 2_040] {
        let w = 2_032 * n + 3 * MS;
        for (what, passes) in [("stopped", &[1, 2, 3, 5, 10, 20, 50, 80][..]), ("refused", &[1, 2, 3, 5, 10, 20, 50, 80]), ("ran", &[1])] {
            for &passes in passes {
                let mut o = own_rate(1, 1, 0, vec![], n);
                if what == "refused" {
                    o.spy.fail_after("replay_rx_start", 0);
                }
                o.start(0, if what == "stopped" { 4_000 } else { 2 }, None);
                let first = o.origin(0);
                for _ in 0..passes {
                    o.pass();
                    o.at(o.dev() + MS / 10);
                }
                assert!(o.core.now() < first && o.refusals().len() == usize::from(what == "refused"), "{n} {passes}");
                if what == "stopped" {
                    o.stop_fn(0)();
                }
                o.start(0, 2_000, None);
                let origin = lock(&o.core.streams).line(stream_key(Dir::Rx, 0)).unwrap().plan.last().unwrap().origin;
                // A `Stop` cut it at its first sample. A readout begins two windows behind the record and takes 15 ms and 8 bytes at 80 MB/s (1 GbE).
                let (behind, whole) = match what {
                    "stopped" => (w, 2_000),
                    "refused" => (2 * n + w, 2_000),
                    _ => (2 * n + 2 * w + 15 * MS + 20 + w, 2_002),
                };
                let expected = (first + behind + 10 * MS + n - 1) / n * n;
                let until = o.dev() + 1_000 * MS;
                while o.dev() < until && !(o.states()[0] == "idle" && o.stat("rx_record_samples") >= whole) {
                    o.pass();
                    o.at(o.dev() + MS / 10);
                }
                cases += 1;
                if o.stat("rx_record_samples") != whole || !o.events(kinds::LATE_COMMAND).is_empty() || origin != expected {
                    let from = |at: i64| (at - first) as f64 / MS as f64;
                    wrong.push(format!(
                        "{n} ticks a sample, {what}, {passes} passes: recorded {} of {whole}, at {:+.3} ms from the first's instant, not {:+.3}",
                        o.stat("rx_record_samples"),
                        from(origin),
                        from(expected)
                    ));
                }
            }
        }
    }
    eprintln!("RM-40: {cases} records behind another; {} wrong", wrong.len());
    for line in &wrong {
        eprintln!("  {line}");
    }
    assert!(wrong.is_empty());
}

impl Own {
    fn stop_one_fn(&self, k: usize, start: u64) -> impl Fn() + Send + Sync + 'static {
        let (control, node) = (self.control.clone(), self.core.stream_node(Dir::Rx, k));
        let params = BTreeMap::from([(Key::parse(ezsdr_radio::RX_START_ACTION).unwrap(), Value::from(start as i64)), (Key::parse("radio.report_start").unwrap(), Value::from(true))]);
        let action = Action::Command { target: target_of(&node), ns: ezsdr_kernel::spec::Namespace::parse("radio").unwrap(), verb: Ident::parse(ezsdr_radio::STOP_RX).unwrap(), params, at: None };
        move || control.lock().unwrap().book(Dispatched::new(ActionId(700), action.clone(), Some(node.clone())))
    }

    fn stop_one(&mut self, k: usize, start: u64) {
        self.stop_one_fn(k, start)();
    }
}

/// RM-46, UR-17 (design review, 2027-01-01): a record is stopped before every taking of the streams' lock of the turn that configures it, sizes its ports' records and commands their radios, whether its start has taken
/// effect (untimed) or not (100 ms ahead), with one channel or two: nothing is refused, no record of no sample is asked of a port, the stop is answered once, and the record booked next is whole.
#[test]
fn rm_46_a_record_stopped_before_every_lock_of_the_turn_that_begins_it() {
    let (mut failures, mut cases, mut commanded) = (Vec::new(), 0, 0);
    for (channels, ahead) in [(1, None), (1, Some(100 * MS)), (2, None), (2, Some(100 * MS))] {
        for n in 0.. {
            let mut o = own(channels, 1, 0, vec![]);
            let first = o.start(0, 20_000, ahead);
            let (stop, hit) = (o.stop_one_fn(0, first), Arc::new(AtomicBool::new(false)));
            let flag = hit.clone();
            let act = move || {
                flag.store(true, Ordering::SeqCst);
                stop();
            };
            super::super::starts_tests::before_lock(o.core.clone(), n, Box::new(act));
            o.pass();
            if !hit.load(Ordering::SeqCst) {
                break;
            }
            cases += 1;
            commanded += o.count("replay_rx_start");
            o.start(0, 10_000, None);
            let origin = o.origin(0);
            let until = o.dev() + 1_000 * MS;
            while o.dev() < until && !(o.states()[0] == "idle" && o.stat("rx_record_samples") > 0) {
                o.pass();
                o.at(o.dev() + MS / 10);
            }
            let last = o.of("replay_rx_start").last().map(|line| field(line, "at="));
            let empty = o.of("replay_record").iter().filter(|line| line.ends_with("bytes=0")).count();
            let answers = o.events(kinds::START_RESULT).len();
            if !o.refusals().is_empty() || empty > 0 || answers != 1 || o.stat("rx_record_samples") != 10_000 || last != Some(origin) {
                failures.push(format!(
                    "{channels} channel(s), {ahead:?} ahead, lock {n}: refusals {:?}; records of 0 bytes {empty}; answers {answers}; recorded {} of 10000",
                    o.refusals(),
                    o.stat("rx_record_samples")
                ));
            }
        }
    }
    eprintln!("RM-46: {cases} stops inside the turn that begins the record, {commanded} after its radio's command; {} wrong", failures.len());
    for failure in &failures {
        eprintln!("  {failure}");
    }
    assert!(failures.is_empty() && cases > 10 && commanded > 0);
}

/// RM-46, RM-40: a booked record is stopped and another booked at once, at many instants of what the owner does for the first, at the highest and the lowest rate and at two where the sweep is about as long as the
/// lead: the second begins one packet, 3 ms and the lead behind the first's instant, is recorded whole, and nothing else is.
#[test]
fn rm_46_a_record_stopped_and_another_booked() {
    let mut failures = Vec::new();
    let mut cases = 0;
    for n in [200, 700, 800, 2_040] {
        for (what, ahead) in [("its instant", Some(0)), ("20 ms before it", Some(-20 * MS)), ("no instant", None)] {
            for passes in [0usize, 1, 2, 3, 5, 10, 50, 300, 700, 800, 850, 900, 950, 980, 995, 999] {
                let len = if n == 200 { 20_000 } else { 4_000 };
                let mut o = own_rate(1, 1, 0, vec![], n);
                let first = o.start(0, len, Some(100 * MS));
                let t = o.origin(0);
                for _ in 0..passes {
                    o.pass();
                    o.at(o.dev() + MS / 10);
                }
                let (state, left) = (o.states()[0], t - o.core.now());
                o.stop_one(0, first);
                let asked = ahead.map(|ahead| t + ahead - o.core.now());
                o.start(0, len / 2, asked);
                let origin = o.origin(0);
                let until = o.dev() + 3_000 * MS;
                while o.dev() < until && !(o.states()[0] == "idle" && o.stat("rx_record_samples") > 0) {
                    o.pass();
                    o.at(o.dev() + MS / 10);
                }
                cases += 1;
                let last = o.of("replay_rx_start").last().map(|line| field(line, "at="));
                let behind = (o.w() + 10 * MS + n - 1) / n * n;
                if !(o.stat("rx_record_samples") == (len / 2) as i64 && last == Some(origin) && o.refusals().is_empty() && origin == t + behind) {
                    failures.push(format!(
                        "{n} ticks a sample, {what}, stopped {:.1} ms before the first's instant ({state}): the second at {:+.1} ms from it; recorded {} of {}; late {}; refusals {:?}",
                        left as f64 / MS as f64,
                        (origin - t) as f64 / MS as f64,
                        o.stat("rx_record_samples"),
                        len / 2,
                        o.events(kinds::LATE_COMMAND).len(),
                        o.refusals()
                    ));
                }
            }
        }
    }
    eprintln!("RM-46: {cases} records stopped and replaced; {} not whole", failures.len());
    for failure in &failures {
        eprintln!("  {failure}");
    }
    assert!(failures.is_empty());
}

/// RM-46, RM-40: of three records booked one behind the other, the second is stopped at many instants: the first is whole, the third is whole at the origin it had, and of the second there is what
/// it had recorded by then; once it is recorded to its end it is refused.
#[test]
fn rm_46_the_record_behind_a_stopped_one_keeps_its_origin() {
    let (mut before_it, mut running, mut ran_out) = (0, 0, 0);
    for passes in (0..1_200).step_by(40) {
        let mut o = own_rate(1, 1, 0, vec![], 200);
        let ids: Vec<u64> = (0..3).map(|_| o.start(0, 20_000, None)).collect();
        let origins: Vec<i64> = lock(&o.core.streams).line(stream_key(Dir::Rx, 0)).unwrap().plan.iter().map(|segment| segment.origin).collect();
        for _ in 0..passes {
            o.pass();
            o.at(o.dev() + MS / 10);
        }
        let (at, origin) = (o.core.now(), origins[1]);
        o.stop_one(0, ids[1]);
        let until = o.dev() + 3_000 * MS;
        while o.dev() < until && !(o.states()[0] == "idle" && o.core.now() > origins[2] + 20_000 * 200) {
            o.pass();
            o.at(o.dev() + MS / 10);
        }
        let end = origin + 20_000 * 200;
        let recorded: i64 = if at <= origin {
            0
        } else if at < end {
            (at - origin + 199) / 200
        } else {
            20_000
        };
        *(if at <= origin {
            &mut before_it
        } else if at < end {
            &mut running
        } else {
            &mut ran_out
        }) += 1;
        let begun: Vec<i64> = o.of("replay_rx_start").iter().map(|line| field(line, "at=")).collect();
        let armed = begun.contains(&origins[0]) && begun.contains(&origins[2]);
        let refused = o.refusals().iter().any(|(_, reason)| reason.contains(ezsdr_radio::RAN_TO_ITS_END));
        let what = format!("stopped after {passes} passes, {} ticks from the second's origin: {begun:?} {:?}", at - origin, o.refusals());
        assert!(armed && refused == (at >= end) && o.refusals().len() == usize::from(refused), "{what}");
        // A cut keeps whole DRAM words (two samples).
        assert!((o.stat("rx_record_samples") - 40_000 - recorded).abs() <= 2, "{what}: recorded {} of {}", o.stat("rx_record_samples"), 40_000 + recorded);
    }
    assert!(before_it > 3 && running > 3 && ran_out > 3, "{before_it} {running} {ran_out}");
}

/// RM-46, RM-25: of two records booked one behind the other, the second is stopped, a plain `Stop` cuts the first and a third is booked at once: the third is recorded whole, no earlier than the
/// second's instant, and of the other two there is what they had recorded by then.
#[test]
fn rm_46_a_record_stopped_then_a_plain_stop_and_a_start() {
    let (mut before_it, mut begun) = (0, 0);
    for passes in (0..1_000).step_by(20) {
        let mut o = own_rate(1, 1, 0, vec![], 200);
        o.start(0, 20_000, None);
        let second = o.start(0, 20_000, None);
        let planned = |o: &Own| lock(&o.core.streams).line(stream_key(Dir::Rx, 0)).unwrap().plan.iter().map(|segment| segment.origin).collect::<Vec<i64>>();
        let old = planned(&o);
        for _ in 0..passes {
            o.pass();
            o.at(o.dev() + MS / 10);
        }
        let at = o.core.now();
        o.stop_one(0, second);
        o.stop_fn(0)();
        o.start(0, 10_000, None);
        let origin = *planned(&o).last().unwrap();
        while o.dev() < at + 3_000 * MS && !(o.states()[0] == "idle" && o.core.now() > origin + 10_000 * 200) {
            o.pass();
            o.at(o.dev() + MS / 10);
        }
        let recorded: i64 = old.iter().map(|from| ((at - from + 199) / 200).clamp(0, 20_000)).sum();
        *(if at <= old[1] { &mut before_it } else { &mut begun }) += 1;
        let last = o.of("replay_rx_start").last().map(|line| field(line, "at="));
        let what = format!("stopped after {passes} passes, {} ticks from the second's origin; the third {} from it; recorded {}", at - old[1], origin - old[1], o.stat("rx_record_samples"));
        assert!(origin >= old[1] && last == Some(origin) && (o.stat("rx_record_samples") - 10_000 - recorded).abs() <= 4, "{what}, not {}", 10_000 + recorded);
        assert!(o.refusals().iter().all(|(_, reason)| reason.contains(ezsdr_radio::RAN_TO_ITS_END)) && o.refusals().len() == usize::from(at >= old[1] + 20_000 * 200), "{what}: {:?}", o.refusals());
    }
    assert!(before_it > 5 && begun > 5, "{before_it} {begun}");
}

/// RM-46, UR-42 (code review, 2027-01-01): `rm_46_a_stop_rx_ends_the_lo_wait_of_its_own_start_alone` on a Replay radio: the LO of the first of two records locks after the record's bound. A `stop_rx` of the second leaves
/// the first all it gets without it; one of the first, past its origin, ends the wait as a plain `Stop` does.
#[test]
fn rm_46_a_stop_rx_ends_the_lo_wait_of_its_own_record_alone() {
    let defaults = own(1, 1, 0, vec![]).core.description.defaults();
    let Some(Value::Scalar(ezsdr_kernel::spec::Scalar::Num(hz))) = defaults.get(&Key::parse("radio.rx.c0.frequency_hz").unwrap()) else { panic!("a frequency") };
    // `stop`: nothing, a plain `Stop`, or the record a `stop_rx` names.
    let waiting = |samples: u64, after: i64, stop: Option<Option<usize>>| {
        let mut o = own(1, 1, 0, vec![FakeFault::LoUnlocked { dir: Dir::Rx, chan: 0, hz: hz.get(), reads: 40 }]);
        let ids = [o.start(0, samples, None), o.start(0, 10_000, None)];
        let act: Box<dyn Fn() + Send> = match stop {
            None => Box::new(|| {}),
            Some(None) => Box::new(o.stop_fn(0)),
            Some(Some(k)) => Box::new(o.stop_one_fn(0, ids[k])),
        };
        let (origin, core, time, fake) = (o.origin(0), o.core.clone(), o.rig._time.clone(), o.fake.clone());
        o.spy.on_call_after("apply", 0, move || {
            go(&core, &time, &fake, origin + after);
            act();
        });
        // Until the port is swept behind the first record: the second has not begun.
        o.finish();
        o.events(kinds::LATE_COMMAND);
        let events: Vec<_> = o.seen.borrow().iter().filter(|event| event.payload["action"] != 700).map(|event| format!("{} {}", event.kind.as_str(), event.payload)).collect();
        let rows: Vec<_> = segment_ends(&o).into_iter().filter(|(_, end)| *end == origin + samples as i64 * 200).collect();
        (o.lines(), events, rows)
    };
    for (samples, after, stop) in [(20_000, MS, Some(0)), (20_000, MS, None), (2_000, 5 * MS, None)] {
        let (lines, events, _) = waiting(samples, after, Some(stop));
        assert!(!lines.iter().any(|line| line.ends_with(&format!("bytes={}", 4 * samples))), "the wait ended: {lines:?}");
        assert!(!events.iter().any(|event| event.starts_with(kinds::COMMAND_REJECTED)), "{events:?}");
    }
    for after in [MS, 2 * MS, 5 * MS] {
        let alone = waiting(2_000, after, None);
        assert!(alone.1.iter().any(|event| event.starts_with(kinds::LATE_COMMAND)) && alone.2.len() == 1, "{alone:?}");
        assert_eq!(waiting(2_000, after, Some(Some(1))), alone, "the second stopped {after} ticks after the first's origin");
    }
}
