//! 8c-2b-2: the Replay radio's arm, the report router and the one-call loss helper, on the rig (the selector still refuses `replay`: a test builds the Provider for a host layout and
//! replaces its description, so the Replay code is reached without the public entry point).
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration as Wall;

use super::super::core::{Core, DeviceSet, lock, stream_key};
use super::super::mode::DescriptionExt;
use super::super::test_support::{ReplaySpy, ScriptedLink, clock_guard, rig_on_bundle_inputs};
use super::super::{Prepared, PreparedStream, UhdRadio};
use crate::device::fake_replay::ReplayEvent;
use crate::device::{Device, Dir, FakeConfig, FakeDevice, FakeFault, FakeReplayConfig, LeftPlaying, TxCode};
use crate::host::ClockMode;
use crate::replay::ReplayPlay;
use crate::replay::{ReplayRecv, ReplayRole};
use crate::{Bundle, LeftRecording};
use ezsdr_kernel::binding::Binding;
use ezsdr_kernel::event::{EventCollector, EventKind};
use ezsdr_kernel::module_api::{ActionReceiver, Dispatched, Provider};
use ezsdr_kernel::spec::{Ident, Scalar, Value};
use ezsdr_kernel::time::{ManualTimeAuthority, Rational, TimePoint};
use ezsdr_radio::replay::{Dram, plan_dram};
use ezsdr_radio::timeline::Channels;
use serde_json::json;

struct NoActions;
impl ActionReceiver for NoActions {
    fn recv(&self) -> Option<Dispatched> {
        None
    }
}

/// A receive link that takes nothing, so that the receive side has a stream.
pub(super) struct NoLink;
impl ezsdr_kernel::stream::DataLink for NoLink {
    fn publish(&self, _block: ezsdr_kernel::stream::BlockRef) -> ezsdr_kernel::stream::PublishOutcome {
        ezsdr_kernel::stream::PublishOutcome::Accepted
    }
    fn receive(&self) -> Option<(ezsdr_kernel::stream::BlockRef, ezsdr_kernel::stream::DropCarry)> {
        None
    }
    fn drops(&self) -> u64 {
        0
    }
    fn take_drop_carry(&self) -> ezsdr_kernel::stream::DropCarry {
        ezsdr_kernel::stream::DropCarry::default()
    }
    fn policy(&self) -> ezsdr_kernel::stream::BackPressure {
        ezsdr_kernel::stream::BackPressure::DropOldest
    }
}

/// A small DRAM (the fake keeps a map entry per written sample): 16 MiB.
pub(super) const MEM: u64 = 16 << 20;

pub(super) fn replay_config() -> FakeReplayConfig {
    FakeReplayConfig { mem_bytes: MEM, ..FakeReplayConfig::default() }
}

pub(super) fn fake_config(replay: Option<FakeReplayConfig>, faults: Vec<FakeFault>) -> FakeConfig {
    FakeConfig { clock: ClockMode::Manual, replay, faults, ..FakeConfig::default() }
}

/// The `clock_source` or `time_source` list of an `n`-device binding: the first device's own (`first`), every later one `external` (UR-5).
pub(super) fn sources(n: usize, first: &str) -> Vec<String> {
    (0..n).map(|i| if i == 0 { first.to_owned() } else { "external".to_owned() }).collect()
}

pub(super) struct ArmRig {
    pub(super) radio: UhdRadio,
    pub(super) core: Arc<Core>,
    pub(super) spy: Arc<ReplaySpy>,
    pub(super) fake: Arc<FakeDevice>,
    /// Every device of the rig, the first being `fake` and `spy` (R3.1).
    pub(super) fakes: Vec<Arc<FakeDevice>>,
    pub(super) spies: Vec<Arc<ReplaySpy>>,
    pub(super) events: Arc<EventCollector>,
    /// Each receive stream's one link: it takes every block unless a test says otherwise.
    pub(super) links: Vec<Arc<ScriptedLink>>,
    pub(super) _time: Arc<ManualTimeAuthority>,
}

/// W3: a Provider for `rx` and `tx` elements whose description is the Replay radio's, its repeat limits taken from the plan of the **fake's** registers when `fit` (so that a 16 MiB fake and a
/// description that claims 1 GiB cannot disagree), prepared by hand: one transmit stream carries every transmit channel at 1 MS/s, and a receive stream with a link when `rx` has an element.
fn arm_rig(config: FakeConfig, rx: &[&str], tx: &[&str], fit: bool) -> ArmRig {
    arm_rig_md(vec![config], rx, tx, fit, false)
}

/// `arm_rig` on one Fake a configuration of `configs` (R3.1: they share a manual host clock, and the binding lists one `args` each); `per_device` gives each device that has a transmit channel its own transmit
/// stream (a stream lives on one device), else one stream carries every transmit channel. The fit is the smallest plan over the devices that have a channel of the direction, as the profile declares.
fn arm_rig_md(configs: Vec<FakeConfig>, rx: &[&str], tx: &[&str], fit: bool, per_device: bool) -> ArmRig {
    let host = crate::host::HostClock::manual();
    let fakes: Vec<Arc<FakeDevice>> = configs.iter().map(|config| Arc::new(FakeDevice::on_clock(config.clone(), host.clone()))).collect();
    arm_rig_on(fakes, configs, rx, tx, (true, false), fit, per_device)
}

/// `arm_rig_md` on fakes already made, `replay` being the layout's `(tx_replay, rx_replay)`.
pub(super) fn arm_rig_on(fakes: Vec<Arc<FakeDevice>>, configs: Vec<FakeConfig>, rx: &[&str], tx: &[&str], replay: (bool, bool), fit: bool, per_device: bool) -> ArmRig {
    arm_rig_inputs(fakes, configs, rx, tx, replay, fit, per_device, BTreeMap::new(), |_| {})
}

/// `arm_rig_on` with the Core holding `inputs` (the waveforms a transmit booking names).
#[allow(clippy::too_many_arguments)]
pub(super) fn arm_rig_inputs(
    fakes: Vec<Arc<FakeDevice>>,
    configs: Vec<FakeConfig>,
    rx: &[&str],
    tx: &[&str],
    replay: (bool, bool),
    fit: bool,
    per_device: bool,
    inputs: BTreeMap<ezsdr_kernel::hash::ContentHash, Arc<[u8]>>,
    // What a test changes of the description before the Core is built.
    tweak: impl FnOnce(&mut ezsdr_radio::channels::Description),
) -> ArmRig {
    let config = configs[0].clone();
    let spies: Vec<Arc<ReplaySpy>> = fakes.iter().map(|fake| Arc::new(ReplaySpy::new(fake.clone()))).collect();
    let (fake, spy) = (fakes[0].clone(), spies[0].clone());
    let bundle = Arc::new(Bundle::new(spies.iter().map(|spy| spy.clone() as Arc<dyn Device>).collect()).expect("fakes on one clock form a Bundle"));
    let args: Vec<String> = (0..configs.len()).map(|d| format!("type=fake-rig{d}")).collect();
    let list = |names: &[&str]| Value::List(names.iter().map(|n| Scalar::from(*n)).collect());
    let binding: Binding = serde_json::from_value(json!({
        "module": { "id": "ezsdr.radio.uhd", "version": { "major": 0, "minor": 4, "patch": 0 } },
        "profile": { "name": "x3xx", "version": { "major": 0, "minor": 1, "patch": 0 } },
        "selector": { "args": args, "clock_source": sources(args.len(), "internal"), "time_source": sources(args.len(), "internal"), "rx": rx, "tx": tx }
    }))
    .unwrap();
    let mut radio = UhdRadio::from_binding(&binding, bundle.clone()).unwrap();
    let flag = |on: bool| Value::Scalar(Scalar::from(on));
    let selector = BTreeMap::from([
        (Ident::parse("rx").unwrap(), list(rx)),
        (Ident::parse("tx").unwrap(), list(tx)),
        (Ident::parse("tx_replay").unwrap(), flag(replay.0)),
        (Ident::parse("rx_replay").unwrap(), flag(replay.1)),
    ]);
    let layout = ezsdr_radio::channels::from_selector_with(&selector, configs.len()).unwrap();
    let mut description = ezsdr_radio::channels::Description::new(&layout, 2_000);
    assert_eq!((description.replay.is_some(), description.rx_replay.is_some()), (replay.0 && !tx.is_empty(), replay.1 && !rx.is_empty()), "the layout is the Replay radio asked for");
    if let (true, Some(registers)) = (fit, &config.replay) {
        let device_of = |name: &&str| name.split(':').next().and_then(|d| d.parse::<usize>().ok()).unwrap_or(0);
        let on = |names: &[&str], d: usize, on: bool| if on { names.iter().filter(|name| device_of(name) == d).count() as u64 } else { 0 };
        // The smallest plan over the devices that count a channel of the direction.
        let smallest = |direction: fn((u64, u64)) -> u64| {
            (0..configs.len())
                .filter_map(|d| {
                    let counts = (on(tx, d, replay.0), on(rx, d, replay.1));
                    let registers = configs[d].replay.as_ref().unwrap_or(registers);
                    (direction(counts) > 0).then(|| plan_dram(registers.mem_bytes, u64::from(registers.word_bytes), counts.0, counts.1, registers.ports as u64).expect("the fake's plan"))
                })
                .min_by_key(|plan| plan.share_bytes)
        };
        if let Some(plan) = smallest(|counts| counts.0) {
            description.repeat_max_samples = plan.repeat_max_samples();
            description.repeat_align_samples = plan.repeat_align_samples();
        }
        if let (Some(terms), Some(plan)) = (description.rx_replay.as_mut(), smallest(|counts| counts.1)) {
            (terms.record_max_samples, terms.record_align_samples) = (plan.repeat_max_samples(), plan.repeat_align_samples());
        }
    }
    tweak(&mut description);
    radio.description = description.clone();
    let scripted: Vec<Arc<ScriptedLink>> = (0..description.stream_count(Dir::Rx)).map(|_| Arc::new(ScriptedLink::new(ezsdr_kernel::stream::BackPressure::Block, &[]))).collect();
    let links = scripted.iter().map(|link| vec![link.clone() as Arc<dyn ezsdr_kernel::stream::DataLink>]).collect();
    let (core, time, events) = rig_on_bundle_inputs(bundle, links, inputs, description.clone());
    let declare = |dir: Dir, k: usize, channels: Channels| {
        let handle = core.clocks.declare_sample_clock(core.stream_node(dir, k), core.root, Rational::new(200, 1).unwrap()).unwrap();
        PreparedStream { k, handle: Some(handle), channels, clock: None }
    };
    let rx_streams = (0..description.stream_count(Dir::Rx)).map(|k| if k == 0 { declare(Dir::Rx, 0, Channels::first(rx.len() as u32)) } else { empty(k) }).collect();
    let tx_streams = (0..description.stream_count(Dir::Tx))
        .map(|k| match (per_device, k) {
            (false, 0) => declare(Dir::Tx, 0, Channels::first(tx.len() as u32)),
            (true, _) if k < tx.len() => declare(Dir::Tx, k, Channels::first(0).with(k as u32)),
            _ => empty(k),
        })
        .collect();
    radio.prepared = Some(Prepared { core: core.clone(), actions: Arc::new(NoActions), config: description.defaults(), rx: rx_streams, tx: tx_streams });
    ArmRig { radio, core, spy, fake, fakes, spies, events, links: scripted, _time: time }
}

pub(super) fn empty(k: usize) -> PreparedStream {
    PreparedStream { k, handle: None, channels: Channels::first(0), clock: None }
}

/// The plan of the fake's registers for `tx` transmit channels.
pub(super) fn plan(config: &FakeReplayConfig, tx: u64) -> Dram {
    plan_dram(config.mem_bytes, u64::from(config.word_bytes), tx, 0, config.ports as u64).expect("a plan")
}

fn pos(names: &[String], name: &str) -> usize {
    names.iter().position(|n| n == name).unwrap_or_else(|| panic!("no {name} in {names:?}"))
}

fn lost_events(rig: &ArmRig) -> usize {
    rig.events.drain(TimePoint::new(ezsdr_kernel::id::ClockDomainId::HOST_MONOTONIC, 0)).iter().filter(|event| event.kind.as_str() == EventKind::DEVICE_LOST).count()
}

#[test]
fn rp2b_n2_graph_changes_before_any_rx_streamer() {
    // UR-13, 01-replay.md 10.3: a Replay arm opens the block (wiring its ports) and writes the zero region before the receive streamer opens, and opens no transmit streamer at all. The spy's one log
    // sees both APIs; the Fake's log shows the open's STOP of every port in port order.
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &["0:A:ubx:0"], &["0:A:ubx:0"], true);
    rig.radio.arm().expect("arm");
    let names = rig.spy.names();
    let first_rx = pos(&names, "rx_open");
    for graph in ["replay_open", "replay_record", "replay_send"] {
        assert!(pos(&names, graph) < first_rx, "{graph} before the first rx_open: {names:?}");
    }
    assert!(pos(&names, "replay_open") < pos(&names, "replay_record") && pos(&names, "replay_record") < pos(&names, "replay_send"));
    assert_eq!(names.iter().filter(|n| *n == "tx_open").count(), 0, "a Replay radio opens no transmit streamer: {names:?}");
    let log = rig.fake.replay_log();
    assert!(matches!(log[0], crate::device::fake_replay::ReplayEvent::Open { .. }), "{log:?}");
    assert!(
        matches!(log[1], crate::device::fake_replay::ReplayEvent::Stop { port: 0, .. }) && matches!(log[2], crate::device::fake_replay::ReplayEvent::Stop { port: 1, .. }),
        "the open's STOPs, in port order: {log:?}"
    );
}

#[test]
fn rp2b_a01_arm_opens_no_tx_streamer() {
    // The transmit streamer's open fails on this fake, and a Replay arm never asks: it succeeds, the stream's clock is registered and the stream's record holds no streamer.
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![FakeFault::TxOpenFails(0)]), &[], &["0:A:ubx:0"], true);
    rig.radio.arm().expect("arm");
    assert_eq!(rig.spy.count("tx_open"), 0);
    let prepared = rig.radio.prepared.as_ref().unwrap();
    assert!(prepared.tx[0].clock.is_some(), "the stream's SampleClock is registered at arm");
    assert_eq!(lock(&rig.core.streams).stream(stream_key(Dir::Tx, 0)).set, DeviceSet::Unknown, "no streamer is recorded");
}

#[test]
fn rp2b_a02_plan_vs_registers() {
    // UR-13: the device's registers give a DRAM plan; the description's is the profile's. A 16 MiB fake against the 1 GiB description refuses, naming both plans; a description fitted to the fake arms.
    let config = replay_config();
    let mut rig = arm_rig(fake_config(Some(config.clone()), vec![]), &[], &["0:A:ubx:0"], false);
    let error = rig.radio.arm().unwrap_err();
    let (registers, profile) = (plan(&config, 1).share_bytes, rig.core.description.repeat_max_samples * 4);
    assert!(error.message.starts_with("UR-13: the device's DRAM plan"), "{}", error.message);
    assert!(error.message.contains(&registers.to_string()) && error.message.contains(&profile.to_string()), "both plans named: {}", error.message);
    assert!(!rig.core.is_lost());
    let mut rig = arm_rig(fake_config(Some(config), vec![]), &[], &["0:A:ubx:0"], true);
    rig.radio.arm().expect("a description fitted to the registers arms");
}

#[test]
fn rp2b_a02b_the_plan_is_over_the_layouts_transmit_channels_not_the_active_streams() {
    // A two-channel layout whose stream carries one channel: the plan is still for two channels (a stream that omits a channel does not change the shares).
    let config = replay_config();
    let mut rig = arm_rig(fake_config(Some(config.clone()), vec![]), &[], &["0:A:ubx:0", "0:B:ubx:0"], true);
    rig.radio.prepared.as_mut().unwrap().tx[0].channels = Channels::first(1);
    assert_eq!(rig.core.description.repeat_max_samples, plan(&config, 2).repeat_max_samples());
    rig.radio.arm().expect("arm");
    assert_eq!(rig.fake.replay_routes(), "0/Replay#0:0 -> 0/Radio#0:0\n0/Replay#0:1 -> 0/Radio#1:0\n", "both of the layout's channels are connected");
}

#[test]
fn rp2b_f6_ports_exceeded_at_arm() {
    // F6: a layout with more transmit channels than the block has ports is refused at arm, by the plan's own refusal, before the zero region is written.
    let config = FakeReplayConfig { ports: 1, ..replay_config() };
    let mut rig = arm_rig(fake_config(Some(config), vec![]), &[], &["0:A:ubx:0", "0:B:ubx:0"], false);
    let error = rig.radio.arm().unwrap_err();
    assert_eq!(error.message, "UR-13: the layout needs 2 Replay ports and the device's block has 1");
    assert_eq!(rig.spy.count("replay_record"), 0);
    assert!(!rig.core.is_lost());
}

#[test]
fn rp2b_s15_image_without_replay_refuses() {
    // S15: a device whose image has no Replay block refuses at arm with the image's text, not as a loss, before any other call.
    let mut rig = arm_rig(fake_config(None, vec![]), &["0:A:ubx:0"], &["0:A:ubx:0"], false);
    let error = rig.radio.arm().unwrap_err();
    assert_eq!(error.message, "UR-13: the device's FPGA image has no Replay block (selector tx_replay or rx_replay)");
    assert!(!rig.core.is_lost());
    assert_eq!(rig.spy.names().iter().filter(|n| n.starts_with("replay_")).collect::<Vec<_>>(), ["replay_open"], "only the open was tried");
    assert_eq!((rig.spy.count("tx_open"), rig.spy.count("rx_open")), (0, 0));
}

#[test]
fn rp2b_a03_zero_region_written_every_open() {
    // The zero region (the top 8 192 samples of DRAM) is written with zeros at every arm, over whatever was there, after the open wired the ports.
    let config = replay_config();
    let zero = plan(&config, 1).zero;
    let mut rig = arm_rig(fake_config(Some(config), vec![]), &[], &["0:A:ubx:0"], true);
    // a previous owner left non-zero samples there
    rig.fake.replay_open(&rig.core.replay_roles(0)).unwrap();
    rig.fake.replay_record(0, zero.start, zero.len).unwrap();
    rig.fake.replay_send(0, &vec![[7, 7]; (zero.len / 4) as usize], Wall::from_secs(1)).unwrap();
    assert!(rig.fake.replay_dram(zero.start, 8192).iter().all(|iq| *iq == Some([7, 7])));
    rig.radio.arm().expect("arm");
    assert!(rig.fake.replay_dram(zero.start, 8192).iter().all(|iq| *iq == Some([0, 0])), "the zero region reads zero");
    let names = rig.spy.names();
    assert!(pos(&names, "replay_open") < pos(&names, "replay_record"));
    assert!(rig.spy.log().iter().any(|l| *l == format!("replay_record port=0 offset={} bytes={}", zero.start, zero.len)), "{:?}", rig.spy.log());
}

#[test]
fn rx3_a12_a_radio_without_replay_has_no_replay_port() {
    let (core, _fake, _time, _events) = crate::provider::test_support::rig();
    assert!(!core.description.tx.is_empty() && core.description.replay.is_none());
    assert_eq!(core.tx_ports_of(0), Vec::<usize>::new());
    assert!(core.replay_roles(0).is_empty());
}

#[test]
fn rp2b_a04_each_port_is_wired_to_its_slot() {
    // Port p is the p-th transmit channel of the device; its slot is that channel's board.
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:B:ubx:0", "0:A:ubx:0"], true);
    rig.fake.set_subdev_spec(Dir::Tx, "B:0 A:0").unwrap();
    rig.radio.arm().expect("arm");
    assert_eq!(rig.spy.lines_of("replay_open"), ["replay_open [Tx { slot: 1, tx_channel: 0 }, Tx { slot: 0, tx_channel: 1 }]"]);
    assert_eq!(rig.fake.replay_routes(), "0/Replay#0:0 -> 0/Radio#1:0\n0/Replay#0:1 -> 0/Radio#0:0\n");
}

#[test]
fn rp2b_a05_a_port_left_playing_is_settled_at_arm() {
    // #142: a port a dead client left playing is STOPped by the open; its UNDERFLOW (a chain) or EOB ACK (a continuous play) arrives about a stop window later. The arm waits that long without
    // trusting an early drain, reads each port's report, and zero-closes every port with an EOB play, so that the first timed repeat after it honours its `at`.
    use crate::device::fake_replay::ReplayEvent;
    let config = FakeReplayConfig { left_playing: vec![(0, LeftPlaying::Chain), (1, LeftPlaying::Continuous)], ..replay_config() };
    let zero = plan(&config, 2).zero;
    let mut rig = arm_rig(fake_config(Some(config), vec![]), &[], &["0:A:ubx:0", "0:B:ubx:0"], true);
    rig.radio.arm().expect("arm");
    assert!(!rig.fake.replay_playing(0) && !rig.fake.replay_playing(1));
    let log = rig.fake.replay_log();
    let underflow = log.iter().find_map(|e| if let ReplayEvent::Report { port: 0, code: TxCode::Underflow, tick, .. } = e { Some(*tick) } else { None }).expect("the chain's UNDERFLOW");
    for port in 0..2 {
        let zeros: Vec<_> = log
            .iter()
            .filter(|e| matches!(e, ReplayEvent::Play { port: p, offset_bytes, buffer_bytes: 32_768, num_samps: 8192, no_eob: false, .. } if *p == port && *offset_bytes == zero.start))
            .collect();
        assert_eq!(zeros.len(), 1, "port {port} is zero-closed once: {log:?}");
    }
    let zero0 = log.iter().find_map(|e| if let ReplayEvent::Play { port: 0, issue, num_samps: 8192, .. } = e { Some(*issue) } else { None }).unwrap();
    assert!(zero0 >= underflow, "the zero play follows the UNDERFLOW that confirmed the STOP ({zero0} >= {underflow})");
    // the DUC is fresh: a timed play after the arm is not started on arrival
    let now = rig.fake.time_now().unwrap();
    rig.fake.replay_play(&ReplayPlay { port: 0, offset_bytes: 0, buffer_bytes: 4096, num_samps: 512, at: Some(now + 4_000_000), eob: true }).unwrap();
    let played = rig.fake.replay_log().into_iter().rev().find_map(|e| if let ReplayEvent::Play { port: 0, time_ignored, num_samps: 512, .. } = e { Some(time_ignored) } else { None }).unwrap();
    assert!(!played, "the first timed repeat after the arm honours its `at`");
    assert_eq!(rig.fake.take_replay_unconfirmed().map(|_| ()), Some(()), "the timed play above is still to be read; the arm itself left nothing unconfirmed");
}

#[test]
fn rp2b_a05_arm_leaves_nothing_unconfirmed() {
    // After an arm with ports left playing, the fake has nothing unconfirmed (a drop would panic, UR-33d).
    let config = FakeReplayConfig { left_playing: vec![(0, LeftPlaying::Chain), (1, LeftPlaying::Continuous)], ..replay_config() };
    let mut rig = arm_rig(fake_config(Some(config), vec![]), &[], &["0:A:ubx:0", "0:B:ubx:0"], true);
    rig.radio.arm().expect("arm");
    assert_eq!(rig.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_a05b_arm_refusal_after_the_open_stops_cleans_up() {
    // A live refusal after the open rolls back: every port is STOPped again, a port that is connected and whose zero region was written is zero-closed (its ACK read), a record is restarted, and no
    // streamer was opened. A loss retains: no call follows it.
    let two = ["0:A:ubx:0", "0:B:ubx:0"];
    let after = |rig: &ArmRig, failing: &str| -> Vec<String> {
        let log = rig.spy.log();
        let i = log.iter().position(|l| l.starts_with(failing)).unwrap_or_else(|| panic!("no {failing}: {log:?}"));
        log[i + 1..].to_vec()
    };
    let plays = |lines: &[String]| lines.iter().filter(|l| l.starts_with("replay_play")).cloned().collect::<Vec<_>>();
    let clean = |rig: &ArmRig| {
        assert_eq!((rig.spy.count("tx_open"), rig.spy.count("rx_open")), (0, 0), "no streamer opened");
        assert!(!rig.fake.replay_playing(0) && !rig.fake.replay_playing(1));
        assert_eq!(rig.fake.take_replay_unconfirmed(), None, "nothing left unconfirmed");
        assert!(!rig.core.is_lost());
    };
    // (a) the zero write fails: the record is restarted, both ports STOPped, no play (nothing to close with)
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &two, true);
    rig.spy.fail_nth("replay_send", 0);
    assert!(rig.radio.arm().is_err());
    let rest = after(&rig, "replay_send");
    assert!(rest.contains(&"replay_record_restart port=0".to_owned()) && rest.contains(&"replay_stop port=0".to_owned()) && rest.contains(&"replay_stop port=1".to_owned()), "(a) {rest:?}");
    assert!(plays(&rest).is_empty(), "(a) {rest:?}");
    clean(&rig);
    // (b) the plan check refuses: STOP only
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &two, false);
    assert!(rig.radio.arm().is_err());
    let rest = after(&rig, "replay_open");
    assert!(rest.contains(&"replay_stop port=0".to_owned()) && rest.contains(&"replay_stop port=1".to_owned()), "(b) {rest:?}");
    assert!(plays(&rest).is_empty() && rig.spy.count("replay_record") == 0, "(b) {rest:?}");
    clean(&rig);
    // (c) the second zero play fails: both ports are wired, so both are zero-closed by the rollback
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &two, true);
    rig.spy.fail_nth("replay_play", 1);
    assert!(rig.radio.arm().is_err());
    let rest = after(&rig, "replay_play port=1");
    assert!(rest.contains(&"replay_stop port=0".to_owned()) && rest.contains(&"replay_stop port=1".to_owned()), "(c) {rest:?}");
    let zero = plan(&replay_config(), 2).zero;
    assert_eq!(plays(&rest), [0, 1].map(|port| format!("replay_play port={port} offset={} bytes=32768 num=8192 at=None eob=true", zero.start)), "(c)");
    clean(&rig);
    // (d) the rate comparison refuses: both ports are zero-closed
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![FakeFault::RatesMismatch(0)]), &[], &two, true);
    let error = rig.radio.arm().unwrap_err();
    assert!(error.message.starts_with("UR-13:") && error.message.contains("rates"), "{}", error.message);
    let rest = after(&rig, "rates");
    assert_eq!(plays(&rest).len(), 2, "(d) {rest:?}");
    clean(&rig);
    // (e) a loss at the second zero play: the Provider publishes it once and makes no call after it
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![FakeFault::LostOnCall("replay_play", 1)]), &[], &two, true);
    assert!(rig.radio.arm().is_err());
    assert!(rig.core.is_lost());
    assert!(rig.spy.log().last().is_some_and(|line| line.starts_with("replay_play port=1")), "no call after the loss: {:?}", rig.spy.log());
    assert_eq!(lost_events(&rig), 1);
    rig.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_a07a_the_rate_set_is_compared_after_connect() {
    // A7: UR-13's set comparison (`check_rates`) is made after the open wired the ports, and its outcome is the Manifest's `rates_checked`.
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0"], true);
    assert!(!rig.core.rates_checked_of(0, Dir::Tx));
    rig.radio.arm().expect("arm");
    assert!(rig.core.rates_checked_of(0, Dir::Tx));
    let names = rig.spy.names();
    assert!(pos(&names, "replay_open") < pos(&names, "rates"), "{names:?}");
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![FakeFault::RatesMismatch(0)]), &[], &["0:A:ubx:0"], true);
    assert!(rig.radio.arm().is_err());
    assert!(rig.core.rates_checked_of(0, Dir::Tx), "a mismatch is an outcome, held");
}

#[test]
fn rp2b_a07b_the_applied_rate_is_prepares_fact_not_arms() {
    // A7: the applied-rate read-back is `configure`'s result (UR-12); a wrong rate refuses there and leaves the set comparison unmade, which arm makes on its own.
    let wrong = FakeFault::WrongRate { claimed: 1e6, applied: 1.9e6, nth: 0 };
    let rig = arm_rig(fake_config(Some(replay_config()), vec![wrong]), &[], &["0:A:ubx:0"], true);
    let settings = crate::device::Settings { rate: Some(1e6), ..crate::device::Settings::default() };
    let error = rig.core.configure(Dir::Tx, &[(0, settings)], 1e6, 0).unwrap_err();
    assert!(error.message.starts_with("UR-12:"), "{}", error.message);
    assert!(!rig.core.rates_checked_of(0, Dir::Tx));
}

#[test]
fn rp2b_a10_record_over_zero_refused() {
    // A10: an upload record never touches the zero region (both boundaries), and the zero write is exactly the zero region.
    use super::arm::check_record;
    let dram = plan(&replay_config(), 2);
    let (zero, word) = (dram.zero, dram.word_bytes);
    let last_share = dram.shares[1];
    assert!(last_share.start + last_share.len <= zero.start, "the shares end at or before the zero region");
    assert!(check_record(&dram, 0, zero.start, false).is_ok(), "up to the zero region");
    assert!(check_record(&dram, 0, zero.start + word, false).is_err(), "one word into it");
    assert!(check_record(&dram, zero.start, word, false).is_err(), "starting in it");
    assert!(check_record(&dram, zero.start + zero.len - word, word, false).is_err(), "its last word");
    assert!(check_record(&dram, zero.start, zero.len, true).is_ok(), "the zero write");
    assert!(check_record(&dram, zero.start, zero.len - word, true).is_err(), "a part of it is not the zero write");
    assert!(check_record(&dram, 0, word, true).is_err(), "nor is a share");
}

#[test]
fn rp2b_s11a_one_call_helper() {
    // UR-3b, mech `loss-checked-apart-from-call`: the Provider calls a Replay method only through `ReplayCall`, which checks the loss first. After a loss no call of the nine reaches the device; and no
    // other source file of the Provider names a Replay method on the device.
    use super::call::ReplayCall;
    let rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0"], true);
    let call = ReplayCall::new(&rig.core, 0);
    let roles = rig.core.replay_roles(0);
    call.open(&roles).unwrap();
    let before = rig.spy.names().len();
    rig.core.device_lost(Some(0), "test loss");
    let play = ReplayPlay { port: 0, offset_bytes: 0, buffer_bytes: 8, num_samps: 2, at: None, eob: true };
    let lost = |e: Option<crate::device::DeviceError>| e.is_some_and(|e| e.lost);
    assert!(lost(call.open(&roles).err()) && lost(call.record(0, 0, 8).err()) && lost(call.send(0, &[], Wall::ZERO).err()));
    assert!(lost(call.fullness(0).err()) && lost(call.restart(0).err()) && lost(call.play(&play).err()) && lost(call.stop(0).err()) && lost(call.poll().err()));
    let own = |call: &ReplayCall| {
        lost(call.record_local(0, 0, 8).err())
            && lost(call.restart_local(0).err())
            && lost(call.fullness_local(0).err())
            && lost(call.recv_local(0, &mut [], Wall::ZERO).err())
            && lost(call.rx_stop(None).err())
    };
    assert!(own(&call));
    assert_eq!(rig.spy.names().len(), before, "no call reached the device after the loss");
    // The Provider's own flag alone (the Bundle's admission stays open): the helper's check is what stops every call.
    let rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0"], true);
    let call = ReplayCall::new(&rig.core, 0);
    call.open(&roles).unwrap();
    let before = rig.spy.names().len();
    rig.core.set_lost_flag_only();
    assert!(lost(call.open(&roles).err()) && lost(call.record(0, 0, 8).err()) && lost(call.send(0, &[], Wall::ZERO).err()));
    assert!(lost(call.fullness(0).err()) && lost(call.restart(0).err()) && lost(call.play(&play).err()) && lost(call.stop(0).err()) && lost(call.poll().err()));
    assert!(own(&call));
    assert_eq!(rig.spy.names().len(), before, "no call reached the device on the Provider's flag alone");
    // the scan: no Replay method of the device is named in the Provider's production sources outside `replay/call.rs`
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
            if !name.ends_with(".rs") || name.ends_with("/replay/call.rs") || name.ends_with("_tests.rs") || name.ends_with("/test_support.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&entry).unwrap();
            for (n, line) in text.lines().enumerate() {
                if [
                    "replay_open(",
                    "replay_rx_start(",
                    "replay_recv(",
                    "replay_rx_stop(",
                    "replay_record(",
                    "replay_send(",
                    "replay_fullness(",
                    "replay_record_restart(",
                    "replay_play(",
                    "replay_stop(",
                    "replay_poll(",
                ]
                .iter()
                .any(|m| line.contains(&format!(".{m}")) || line.contains(&format!(".{}_of(", m.trim_end_matches('('))) || line.contains(".replay_play_marked_of("))
                {
                    found.push(format!("{name}:{}", n + 1));
                }
            }
        }
    }
    assert!(found.is_empty(), "a Replay method called outside ReplayCall: {found:?}");
}

/// A fake with its block open with both ports wired, and a core to route reports through; two finite plays are started so that each port ends with an UNDERFLOW.
fn two_ports_dry() -> ArmRig {
    let rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0", "0:B:ubx:0"], true);
    let call = super::call::ReplayCall::new(&rig.core, 0);
    call.open(&rig.core.replay_roles(0)).unwrap();
    for port in 0..2 {
        // a finite no-EOB command of 512 samples with no start time: the port runs dry after it
        call.play(&ReplayPlay { port, offset_bytes: 0, buffer_bytes: 4096, num_samps: 512, at: None, eob: false }).unwrap();
    }
    rig.core.device.host().sleep(Wall::from_millis(20));
    rig
}

#[test]
fn rp2b_r01_one_drain_serves_every_port() {
    // One drain reads both ports' reports into the stash; port 1's owner still gets its report after port 0's owner drained, and there is one watch.
    use super::block::{ReplayBlock, drain};
    let rig = two_ports_dry();
    drain(&rig.core, 0).unwrap();
    let mut block = lock(rig.core.replay_block(0));
    assert!(ReplayBlock::valid_until(&block).is_some(), "one clean poll set the one watch");
    let zero = block.take(0);
    assert_eq!(zero.iter().map(|s| (s.report.channel, s.report.code)).collect::<Vec<_>>(), [(0, TxCode::Underflow)]);
    let one = block.take(1);
    assert_eq!(one.iter().map(|s| (s.report.channel, s.report.code)).collect::<Vec<_>>(), [(1, TxCode::Underflow)], "port 1's report was kept for port 1's owner");
    assert_eq!(zero[0].drain, one[0].drain, "both came in one drain");
    assert!(block.take(0).is_empty() && block.take(1).is_empty(), "a report is read once");
}

#[test]
fn rp2b_r02_raw_rows_once_in_drain_order_at_the_drain() {
    // UR-28: every drained report is a raw row of `async` at the drain, in drain order, once, before any owner took its stash; draining again, or an owner taking its stash, adds none.
    use super::block::drain;
    let rig = two_ports_dry();
    drain(&rig.core, 0).unwrap();
    let rows = |core: &Core| lock(&core.rec).device_async.to_vec();
    let first = rows(&rig.core);
    assert_eq!(
        first.iter().map(|r| (r["code"].as_str().unwrap().to_owned(), r["channel"].as_u64().unwrap())).collect::<Vec<_>>(),
        [("Underflow".to_owned(), 0), ("Underflow".to_owned(), 1)],
        "{first:?}"
    );
    assert!(first.iter().all(|r| r["tick"].is_i64() && r["drain"] == 1 && r["replay"] == true), "{first:?}");
    let _ = lock(rig.core.replay_block(0)).take(1);
    drain(&rig.core, 0).unwrap();
    assert_eq!(rows(&rig.core), first, "an owner taking its stash and an empty drain add no row");
}

#[test]
fn rp2b_sk01_a_replay_stream_runs_a_shutdown_only_owner() {
    // 2b-2's `ReplayTx` is a skeleton: `start` spawns it for a Replay stream in place of the host owner, and `Provider::stop` ends it; nothing is sent to the device by it.
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0"], true);
    rig.radio.arm().expect("arm");
    let sent = rig.spy.names().len();
    let at = rig.core.start_up.load(std::sync::atomic::Ordering::Acquire);
    rig.radio.start(Some(rig.core.at(at))).expect("start");
    assert!(rig.radio.running.as_ref().unwrap().threads.iter().any(|(name, _)| name == "uhd-tx-s0"), "the stream's owner thread runs");
    rig.radio.stop(ezsdr_kernel::module_api::StopMode::Orderly).expect("stop");
    assert_eq!(rig.spy.names()[sent..].iter().filter(|n| n.starts_with("tx_") || n.starts_with("replay_")).count(), 0, "the skeleton sends nothing: {:?}", &rig.spy.names()[sent..]);
    assert_eq!(rig.spy.count("raise_thread_priority"), 0, "the host owner raises its thread's priority first thing; the Replay owner is not that owner");
    rig.radio.cleanup();
    assert_eq!(rig.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_g01_a_held_call_blocks_no_other_call_and_no_loss_publication() {
    // UR-3b, UR-29a: no Replay call runs under the device gate across the device call. A send held in the device lets another thread poll and publish a loss; with the gate held across the send, both wait for it
    // (deadlock until the test's own bound).
    use super::call::ReplayCall;
    let rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0"], true);
    let core = rig.core.clone();
    ReplayCall::new(&core, 0).open(&core.replay_roles(0)).unwrap();
    let gate = rig.spy.stop_before("replay_send");
    let holder = {
        let core = core.clone();
        std::thread::spawn(move || ReplayCall::new(&core, 0).send(0, &[[0, 0]], Wall::from_millis(10)))
    };
    gate.wait();
    let (done, finished) = std::sync::mpsc::channel();
    let other = {
        let core = core.clone();
        std::thread::spawn(move || {
            let poll = ReplayCall::new(&core, 0).poll();
            core.publish_loss(&crate::device::DeviceError { lost: true, message: "test loss".to_owned(), device: Some(0), reached: true });
            let _ = done.send(poll.is_ok());
        })
    };
    let outcome = finished.recv_timeout(Wall::from_secs(5));
    gate.release();
    let _ = holder.join();
    let _ = other.join();
    assert_eq!(outcome, Ok(true), "a poll and a loss publication proceed while a send is held in the device");
    assert!(core.is_lost());
}

#[test]
fn rp2b_s0_the_settle_counts_from_the_open_s_own_stops() {
    // UR-13d: the open takes device time before its STOPs (the graph's make and commit); `s` is read after the open returns, so the wait covers the Stop window of those STOPs. A port left playing
    // continuously reports its EOB ACK one window after its STOP; the zero close must not take that stale ACK for its own.
    let config = FakeReplayConfig { left_playing: vec![(1, LeftPlaying::Continuous)], ..replay_config() };
    let mut rig = arm_rig(fake_config(Some(config), vec![]), &[], &["0:A:ubx:0", "0:B:ubx:0"], true);
    let host = rig.fake.host();
    rig.spy.on_call("replay_open", move || host.sleep(Wall::from_millis(200)));
    rig.radio.arm().expect("arm");
    let log = rig.fake.replay_log();
    let stale =
        log.iter().find_map(|e| if let crate::device::fake_replay::ReplayEvent::Report { port: 1, code: TxCode::BurstAck, tick, .. } = e { Some(*tick) } else { None }).expect("the old play's ACK");
    let zero = log.iter().find_map(|e| if let crate::device::fake_replay::ReplayEvent::Play { port: 1, issue, num_samps: 8192, .. } = e { Some(*issue) } else { None }).expect("port 1's zero play");
    assert!(zero >= stale, "the zero play follows the old play's ACK ({zero} >= {stale})");
    assert_eq!(rig.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_z01_a_short_zero_upload_refuses_arm_before_any_zero_play() {
    // UR-13d: the zero region's upload landed in full (`replay_fullness` equals its bytes) before any port plays it; a short one refuses arm, rolled back, with no zero play.
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0"], true);
    rig.spy.short_fullness(8);
    let error = rig.radio.arm().unwrap_err();
    assert!(error.message.starts_with("UR-13:") && error.message.contains("zero region"), "{}", error.message);
    assert!(rig.spy.log().contains(&"replay_record_restart port=0".to_owned()), "the begun record is restarted: {:?}", rig.spy.log());
    assert_eq!(rig.spy.count("replay_play"), 0, "nothing played the zero region");
    assert!(!rig.core.is_lost());
    assert_eq!(rig.fake.take_replay_unconfirmed(), None);
}

#[test]
fn rp2b_z02_a_queue_full_zero_play_fails_arm_at_once() {
    // UR-13d: a `QueueFull` answer to a zero play is a refusal; no other port is played after it (the rollback's own STOP comes next).
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![FakeFault::ReplayOpFailed(0)]), &[], &["0:A:ubx:0", "0:B:ubx:0"], true);
    let error = rig.radio.arm().unwrap_err();
    assert!(error.message.starts_with("UR-13:") && error.message.contains("queue is full"), "{}", error.message);
    let names = rig.spy.names();
    let first = pos(&names, "replay_play");
    let stop = names[first..].iter().position(|n| n == "replay_stop").expect("the rollback's STOP") + first;
    assert_eq!(names[first..stop].iter().filter(|n| *n == "replay_play").count(), 1, "only the refused play was made before the rollback: {names:?}");
    assert!(!rig.core.is_lost());
}

#[test]
fn rp2b_w01_reports_drained_before_the_run_do_not_poison_its_watch() {
    // UR-28a: arm's own drains (the open's settle, the zero close) are before the Run; a full one among them leaves the Run's watch as new, and their reports are not the first owner's.
    use super::block::drain;
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0", "0:B:ubx:0"], true);
    rig.spy.overflow_next_poll();
    rig.radio.arm().expect("arm");
    {
        let mut block = lock(rig.core.replay_block(0));
        assert_eq!(block.valid_until(), None, "the Run's watch starts after arm");
        assert!(block.take(0).is_empty() && block.take(1).is_empty(), "no report of arm is left for an owner");
    }
    drain(&rig.core, 0).unwrap();
    assert!(lock(rig.core.replay_block(0)).valid_until().is_some(), "a clean poll of the Run counts");
}

#[test]
fn rp2b_r03_a_full_drain_freezes_the_watch() {
    // F4: after a full drain no later clean poll moves `valid_until`.
    use super::block::drain;
    let rig = two_ports_dry();
    drain(&rig.core, 0).unwrap();
    let first = lock(rig.core.replay_block(0)).valid_until();
    assert!(first.is_some());
    rig.core.device.host().sleep(Wall::from_millis(5));
    rig.spy.overflow_next_poll();
    drain(&rig.core, 0).unwrap();
    rig.core.device.host().sleep(Wall::from_millis(5));
    drain(&rig.core, 0).unwrap();
    assert_eq!(lock(rig.core.replay_block(0)).valid_until(), first, "frozen at the last poll before the full one");
}

#[test]
fn rp2b_r04_the_watch_takes_the_tick_read_before_the_poll() {
    // F4: a report that arrives while the poll runs is the next drain's, and the watch never claims more than the poll saw: the tick is read before the poll.
    use super::block::drain;
    let rig = two_ports_dry();
    let host = rig.core.device.host();
    rig.spy.on_call("replay_poll", move || host.sleep(Wall::from_millis(5)));
    let before = rig.fake.time_now().unwrap();
    drain(&rig.core, 0).unwrap();
    let valid = lock(rig.core.replay_block(0)).valid_until().expect("a clean poll");
    assert!(valid >= before && valid < before + rig.core.ticks(1_000_000), "the tick is the one before the poll's 5 ms: {valid} against {before}");
}

#[test]
fn rp2b_z03_a_transient_short_fullness_is_waited_out() {
    // The block's count lags the host's send: a short answer that comes right within the bound is not a refusal.
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![FakeFault::ReplayUploadShort(0)]), &[], &["0:A:ubx:0"], true);
    rig.radio.arm().expect("arm");
    let log = rig.spy.names();
    assert!(log[pos(&log, "replay_send")..].iter().filter(|name| *name == "replay_fullness").count() >= 2, "the count was read again after the short answer");
}

#[test]
fn rp2b_s1_a_refused_clock_read_after_the_open_is_rolled_back() {
    // A non-lost failure of the device-time read that follows the open still rolls back: the open STOPped a port left playing, and every port is STOPped again and settled.
    let config = FakeReplayConfig { left_playing: vec![(1, LeftPlaying::Continuous)], ..replay_config() };
    let mut rig = arm_rig(fake_config(Some(config), vec![]), &[], &["0:A:ubx:0", "0:B:ubx:0"], true);
    rig.spy.fail_nth("time_now", 0);
    let error = rig.radio.arm().unwrap_err();
    assert!(error.message.starts_with("UR-13:") && error.message.contains("time_now"), "{}", error.message);
    assert!(!rig.core.is_lost());
    assert_eq!((rig.spy.count("replay_stop"), rig.spy.count("tx_open"), rig.spy.count("rx_open")), (2, 0, 0), "the rollback STOPped both ports: {:?}", rig.spy.names());
    assert!(!rig.fake.replay_playing(1));
    assert_eq!(rig.fake.take_replay_unconfirmed(), None, "the left-playing port's report was settled and drained");
}

#[test]
fn rp2b_md04a_each_device_with_a_transmit_channel_is_armed_with_its_own_plan_and_ports() {
    // R3.1: the block of each device that has a transmit channel is opened, STOPped, zero-written and connected through its own calls, and its plan is checked against its own registers (device 1's memory
    // is half device 0's, so its shares are smaller); the profile declares the smallest share. A device with no transmit channel (a third, here the receive device) is never opened as a Replay device.
    let (big, small) = (replay_config(), FakeReplayConfig { mem_bytes: MEM / 2, ..replay_config() });
    let configs = vec![fake_config(Some(big.clone()), vec![]), fake_config(Some(small.clone()), vec![]), fake_config(Some(big.clone()), vec![])];
    let mut rig = arm_rig_md(configs, &["2:A:ubx:0"], &["0:A:ubx:0", "1:A:ubx:0"], true, true);
    assert_eq!(rig.core.description.repeat_max_samples, plan(&small, 1).repeat_max_samples(), "the profile declares the smallest share");
    rig.radio.arm().expect("arm");
    for (device, registers) in [(0usize, &big), (1, &small)] {
        let spy = &rig.spies[device];
        let names = spy.names();
        assert_eq!(names.iter().filter(|n| *n == "replay_open").count(), 1, "device {device}: {names:?}");
        assert_eq!((spy.count("replay_record"), spy.count("replay_send")), (2, 1), "device {device}: {names:?}");
        let (share, zero) = (plan(registers, 1).share_bytes, plan(registers, 1).zero);
        assert_eq!(
            spy.lines_of("replay_record"),
            [format!("replay_record port=0 offset=0 bytes={share}"), format!("replay_record port=0 offset={} bytes={}", zero.start, zero.len)],
            "device {device}'s share and zero region are of its own memory"
        );
        assert_eq!(lock(rig.core.replay_block(device)).dram, Some(plan(registers, 1)), "device {device}'s plan is of its own registers");
        assert_eq!(spy.lines_of("replay_open"), ["replay_open [Tx { slot: 0, tx_channel: 0 }]"], "device {device}'s only port is its port 0");
    }
    assert_eq!(rig.spies[2].count("replay_open"), 0, "a device with no transmit channel is not opened as a Replay device");
    assert!(rig.spies[2].names().iter().all(|n| !n.starts_with("replay_")), "{:?}", rig.spies[2].names());
}

#[test]
fn rp2b_md05_an_arm_refusal_on_the_second_device_rolls_back_the_first() {
    // R3.1: device 1 has no Replay block; its open is refused before anything on it changed, and device 0, armed before it, is STOPped again on every port and its port zero-closed again.
    let configs = vec![fake_config(Some(replay_config()), vec![]), fake_config(None, vec![])];
    let mut rig = arm_rig_md(configs, &[], &["0:A:ubx:0", "1:A:ubx:0"], true, true);
    let error = rig.radio.arm().unwrap_err();
    assert!(error.message.contains("has no Replay block"), "{}", error.message);
    assert_eq!(rig.spies[1].names().iter().filter(|n| n.starts_with("replay_")).collect::<Vec<_>>(), vec!["replay_open"], "device 1 saw only the refused open");
    let log = rig.fakes[0].replay_log();
    let zero_play = log.iter().position(|event| matches!(event, crate::device::fake_replay::ReplayEvent::Play { num_samps: 8192, .. })).expect("device 0 was armed");
    let after = &log[zero_play..];
    let stops: Vec<usize> = after.iter().filter_map(|event| if let crate::device::fake_replay::ReplayEvent::Stop { port, .. } = event { Some(*port) } else { None }).collect();
    assert_eq!(stops, vec![0, 1], "device 0's ports are STOPped again by the rollback: {after:?}");
    let zero_plays = after.iter().filter(|event| matches!(event, crate::device::fake_replay::ReplayEvent::Play { num_samps: 8192, .. })).count();
    assert_eq!(zero_plays, 2, "the port was zero-closed by the arm and again by the rollback");
    assert!(!rig.core.is_lost());
}

#[test]
fn rp2b_md05c_a_rollback_that_fails_without_a_loss_still_rolls_back_the_later_devices() {
    // Neon M2: device 1's upload is refused after device 0 armed; device 0's rollback then fails (not a loss). The rollback goes on: device 1's begun record is restarted and its ports STOPped.
    let configs = vec![fake_config(Some(replay_config()), vec![]), fake_config(Some(replay_config()), vec![])];
    let mut rig = arm_rig_md(configs, &[], &["0:A:ubx:0", "1:A:ubx:0"], true, true);
    let spy0 = rig.spies[0].clone();
    rig.spies[1].on_call("replay_open", move || spy0.fail_always("replay_stop"));
    rig.spies[1].fail_nth("replay_send", 0);
    assert!(rig.radio.arm().is_err());
    assert_eq!(rig.spies[1].count("replay_record_restart"), 1, "device 1's begun record was restarted: {:?}", rig.spies[1].names());
    assert!(rig.spies[1].count("replay_stop") >= 1, "device 1's ports were STOPped again: {:?}", rig.spies[1].names());
    assert!(!rig.core.is_lost());
}

#[test]
fn rp2b_md05d_a_loss_during_the_second_devices_arm_makes_no_call_to_the_first_in_the_rollback() {
    // Neon m3: device 1 is lost at its open; device 0, armed before it, gets no call after the loss (its rollback is not made).
    let configs = vec![fake_config(Some(replay_config()), vec![]), fake_config(Some(replay_config()), vec![])];
    let mut rig = arm_rig_md(configs, &[], &["0:A:ubx:0", "1:A:ubx:0"], true, true);
    rig.spies[1].lose_after("replay_open", 0);
    let (spy0, seen) = (rig.spies[0].clone(), Arc::new(std::sync::Mutex::new(0usize)));
    let seen2 = seen.clone();
    rig.spies[1].on_call("replay_open", move || *seen2.lock().unwrap() = spy0.log().len());
    let error = rig.radio.arm().unwrap_err();
    assert!(rig.core.is_lost(), "{}", error.message);
    let before = *seen.lock().unwrap();
    assert!(before > 0, "device 0 was armed first");
    assert_eq!(rig.spies[0].log().len(), before, "no call reached device 0 after the loss: {:?}", rig.spies[0].log());
}

#[test]
fn rp2b_md04c_device_0_receive_only_and_replay_transmit_on_device_1_arms_only_device_1() {
    // Neon m3, Opus S9: RX only on device 0, the one TX channel on device 1: device 0 is never opened as a Replay device, device 1's plan is the profile's.
    let configs = vec![fake_config(Some(replay_config()), vec![]), fake_config(Some(replay_config()), vec![])];
    let mut rig = arm_rig_md(configs, &["0:A:ubx:0"], &["1:A:ubx:0"], true, true);
    rig.radio.arm().expect("arm");
    assert!(rig.spies[0].names().iter().all(|n| !n.starts_with("replay_")), "{:?}", rig.spies[0].names());
    assert_eq!(rig.spies[1].count("replay_open"), 1);
}

#[test]
fn rp2b_md04d_asymmetric_transmit_counts_check_each_devices_own_plan() {
    // Neon m3: two TX channels on device 0, one on device 1. Device 0's shares are the smaller (two ports), device 1's larger: the profile declares device 0's, and device 1's larger share passes the check.
    let configs = vec![fake_config(Some(replay_config()), vec![]), fake_config(Some(replay_config()), vec![])];
    let mut rig = arm_rig_md(configs, &[], &["0:A:ubx:0", "0:B:ubx:0", "1:A:ubx:0"], true, false);
    rig.radio.prepared.as_mut().unwrap().tx[0].channels = Channels::first(2);
    assert_eq!(rig.core.description.repeat_max_samples, plan(&replay_config(), 2).repeat_max_samples());
    rig.radio.arm().expect("arm");
    assert_eq!(lock(rig.core.replay_block(0)).dram, Some(plan(&replay_config(), 2)));
    assert_eq!(lock(rig.core.replay_block(1)).dram, Some(plan(&replay_config(), 1)));
}

// ------------------------------------------------ RX-3d: the sweep, both directions, the deadlines and the rollback (rx3_d01 to rx3_d09)

/// Old words, and the samples of a left radio, told apart from the fake's own signal.
const OLD: [i16; 2] = [-7, -7];
/// The sweep's first window starts the receive wait's cap after the arm's `s`, and each is one packet at D = 2040 and the allowance: 23.73 ms.
const SETTLE: Wall = Wall::from_millis(100);
const WINDOW: Wall = Wall::from_nanos(23_726_400);

fn rx_config(replay: FakeReplayConfig, faults: Vec<FakeFault>) -> FakeConfig {
    fake_config(Some(replay), faults)
}

/// A rig of one device whose layout is `replay` = `(tx_replay, rx_replay)`.
/// The clock is held before the device exists: a radio left streaming starts with the device, and time that ran until the guard would move its packets against the sweep's looks.
fn rig_of(config: FakeConfig, rx: &[&str], tx: &[&str], replay: (bool, bool)) -> (ArmRig, crate::host::Driver) {
    let host = crate::host::HostClock::manual();
    let clock = clock_guard(&host);
    let fake = Arc::new(FakeDevice::on_clock(config.clone(), host));
    (arm_rig_on(vec![fake], vec![config], rx, tx, replay, true, false), clock)
}

const A_AND_B: [&str; 2] = ["0:A:ubx:0", "0:B:ubx:0"];
const A: [&str; 1] = ["0:A:ubx:0"];

/// The plan of the fake's registers for `tx` transmit and `rx` receive channels.
fn plan_of(config: &FakeReplayConfig, tx: u64, rx: u64) -> Dram {
    plan_dram(config.mem_bytes, u64::from(config.word_bytes), tx, rx, config.ports as u64).expect("a plan")
}

#[test]
fn rx3_d01_old_words_do_not_reach_the_next_record() {
    // O5: a radio the last process left streaming, a readout it left under way, and words still on their way to the input, arriving inside a sweep window and just before its end. After the arm the next record
    // is headed by new samples, however short, and neither a packet nor a report of before is left.
    let port_rx = |port: usize| ReplayRole::Rx { slot: port, frontend: 0, rx_channel: port };
    for late in [SETTLE + WINDOW / 2, SETTLE + super::arm::SWEEP_LAND + WINDOW - Wall::from_micros(50)] {
        for n in [2u64, 3 * 2_032] {
            let replay = FakeReplayConfig { left_recording: vec![LeftRecording { slot: 0, frontend: 0, port: 0, ratio: 200 }], ..replay_config() };
            let config = rx_config(replay, vec![FakeFault::ReplayRecvSequence(0)]);
            let old = Arc::new(FakeDevice::on_clock(config.clone(), crate::host::HostClock::manual()));
            let _clock = clock_guard(&old.host());
            old.host().sleep(Wall::from_millis(1));
            old.replay_open(&[port_rx(0)]).unwrap();
            old.replay_record(0, 0, 1 << 20).unwrap();
            old.replay_play(&ReplayPlay { port: 0, offset_bytes: 0, buffer_bytes: 1 << 20, num_samps: 1 << 18, at: Some(1), eob: true }).unwrap();
            // A late command of the last process leaves its report in the queue.
            old.replay_rx_start(0, 8, 1).unwrap();
            let new = Arc::new(FakeDevice::reopened(&old));
            let mut rig = arm_rig_on(vec![new.clone()], vec![config], &A, &[], (false, true), true, false);
            let fake = rig.fake.clone();
            // Old words reach the input at `late` after the arm's open; a report arrives during the sweep.
            let words = fake.clone();
            rig.spy.on_call("replay_open", move || words.arrive_old_words(0, late, vec![OLD; 2_032]));
            let reporter = fake.clone();
            rig.spy.on_call("replay_fullness", move || reporter.replay_rx_start(0, 8, 1).unwrap());
            rig.radio.arm().expect("arm");
            let what = format!("late {late:?}, {n} samples");
            assert_eq!(fake.replay_poll().unwrap().record, Vec::<i32>::new(), "{what}: no report of before");
            // Both late commands are in the record (UR-28): the one of the settle and the one of the sweep.
            let rows = format!("{:?}", lock(&rig.core.rec).written());
            assert_eq!(rows.matches("LateCommand").count(), 2, "{what}: {rows}");
            let mut buf = vec![[0i16; 2]; 1_996];
            assert_eq!(fake.replay_recv(0, &mut buf, Wall::from_millis(1)).unwrap(), ReplayRecv::Timeout, "{what}: no packet of before");
            let share = plan_of(&replay_config(), 0, 1).share_bytes;
            fake.replay_record(0, 0, share).unwrap();
            let at = fake.time_now().unwrap() + 200;
            fake.replay_rx_start(0, n * 200, at).unwrap();
            fake.host().sleep(Wall::from_millis(10));
            assert_eq!(fake.replay_fullness(0).unwrap(), n * 4, "{what}");
            let head = fake.replay_dram(0, n as usize);
            assert!(head.iter().all(|sample| sample.is_some_and(|sample| sample != OLD)), "{what}: {:?}", &head[..2]);
        }
    }
}

#[test]
fn rx3_d02_the_sweep_stays_in_the_used_shares() {
    // A marked DRAM: the sweep's only writes are the old words of a used port, into that port's share. A port with no role gets no call.
    let replay = FakeReplayConfig { mem_bytes: 1 << 20, ..FakeReplayConfig::default() };
    for (tx, moved) in [(&A[..], 1), (&[][..], 0)] {
        let (mut rig, _clock) = rig_of(rx_config(replay.clone(), vec![]), &A, tx, (true, true));
        let dram = plan_of(&replay, tx.len() as u64, 1);
        rig.fake.replay_fill(0, &vec![[9, 9]; (replay.mem_bytes / 4) as usize]);
        let fake = rig.fake.clone();
        rig.spy.on_call("replay_open", move || fake.arrive_old_words(moved, SETTLE + WINDOW / 2, vec![OLD; 100]));
        // Read as the arm's proving record is commanded: what is there is the sweep's.
        let (then, fake) = (Arc::new(std::sync::Mutex::new(Vec::new())), rig.fake.clone());
        let seen = then.clone();
        rig.spy.on_call("replay_rx_start", move || *seen.lock().unwrap() = fake.replay_dram(0, ((1u64 << 20) / 4) as usize));
        rig.radio.arm().expect("arm");
        let dram_then = then.lock().unwrap().clone();
        let old = dram.shares[moved].start..dram.shares[moved].start + 400;
        assert_eq!(dram_then[(old.start / 4) as usize..][..100], vec![Some(OLD); 100], "the old words went to their port's share");
        for byte in (0..replay.mem_bytes).step_by(4) {
            let expected = if old.contains(&byte) { OLD } else { [9, 9] };
            assert_eq!(dram_then[(byte / 4) as usize], Some(expected), "byte {byte}");
        }
        if tx.is_empty() {
            // Port 1 has no role.
            assert!(rig.spy.log().iter().filter(|line| line.starts_with("replay_record") || line.starts_with("replay_fullness")).all(|line| line.contains("port=0")), "{:?}", rig.spy.log());
        }
    }
}

#[test]
fn rx3_d03_every_restart_follows_a_record_of_its_port() {
    // A record sets the range: without one a port's restart writes the whole memory. In the arm and in the rollback, each port's first restart follows its own record, over its own share (the zero region on the
    // first transmit port alone).
    let dram = plan_of(&replay_config(), 1, 1);
    for fail in [false, true] {
        let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &A, (true, true));
        let fake = rig.fake.clone();
        rig.spy.on_call("replay_open", move || (0..2).for_each(|port| fake.arrive_old_words(port, SETTLE + WINDOW / 2, vec![OLD; 8])));
        if fail {
            rig.spy.fail_nth("replay_send", 0);
        }
        assert_eq!(rig.radio.arm().is_err(), fail);
        let log = rig.fake.replay_log();
        let mut ranged = BTreeSet::new();
        let mut restarts = 0;
        for event in &log {
            match *event {
                ReplayEvent::Record { port, offset, bytes } => {
                    let share = (dram.shares[port].start, dram.shares[port].len);
                    assert!((offset, bytes) == share || (port == 0 && (offset, bytes) == (dram.zero.start, dram.zero.len)), "port {port}: {offset}+{bytes}");
                    ranged.insert(port);
                }
                ReplayEvent::Restart { port } => {
                    assert!(ranged.contains(&port), "port {port} restarted with no range: {log:?}");
                    restarts += 1;
                }
                _ => {}
            }
        }
        // A record logs its own restart: 2 of the sweep, 2 of its second pass, the receive port's proving record, the zero write's, and the rollback's.
        assert_eq!(restarts, 2 + 2 + 1 + 1 + usize::from(fail), "{log:?}");
    }
}

#[test]
fn rx3_d04_zeros_follow_the_sweep_and_play_on_transmit_ports_only() {
    // O6: a receive-only process, then one that transmits and receives on the same hardware. The sweep of every port precedes the zero record, its upload and the plays, which are the transmit ports' alone.
    let config = rx_config(replay_config(), vec![]);
    let (mut first, _clock) = rig_of(config.clone(), &A_AND_B, &[], (false, true));
    // The sweep begins no earlier than the receive wait's cap after the open: words may still be on their way (with no transmit stream `W` is 0).
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    for call in ["replay_open", "replay_record"] {
        let (seen, fake) = (seen.clone(), first.fake.clone());
        first.spy.on_call(call, move || seen.lock().unwrap().push(fake.time_now().unwrap()));
    }
    first.radio.arm().expect("arm");
    let ticks = seen.lock().unwrap().clone();
    assert!(ticks[1] - ticks[0] >= first.core.ticks(SETTLE.as_nanos() as i64), "{ticks:?}");
    assert_eq!(first.spy.lines_of("replay_open"), ["replay_open [Rx { slot: 0, frontend: 0, rx_channel: 0 }, Rx { slot: 1, frontend: 0, rx_channel: 1 }]"]);
    assert_eq!((first.spy.count("replay_send"), first.spy.count("replay_play")), (0, 0), "{:?}", first.spy.log());
    let new = Arc::new(FakeDevice::reopened(&first.fake));
    // The first radio gives up its serial.
    drop(first);
    let mut second = arm_rig_on(vec![new], vec![config], &A, &A, (true, true), true, false);
    second.radio.arm().expect("arm");
    let dram = plan_of(&replay_config(), 1, 1);
    let log = second.spy.log();
    let zero = format!("replay_record port=0 offset={} bytes={}", dram.zero.start, dram.zero.len);
    let order: Vec<usize> =
        [zero.as_str(), "replay_send", "replay_play"].iter().map(|needle| log.iter().position(|line| line.starts_with(needle)).unwrap_or_else(|| panic!("no {needle}: {log:?}"))).collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{log:?}");
    let last_sweep = log.iter().rposition(|line| line.starts_with("replay_recv ")).expect("the readout drain");
    assert!(last_sweep < order[0], "the zeros follow the sweep: {log:?}");
    assert!(second.spy.lines_of("replay_play").iter().all(|line| line.starts_with("replay_play port=0 ")), "{log:?}");
    assert_eq!(second.fake.replay_dram(dram.zero.start, 8_192), vec![Some([0, 0]); 8_192]);
}

#[test]
fn rx3_d04b_the_sweep_waits_out_a_stop_window_longer_than_the_receive_wait() {
    // At 100 kS/s the transmit stream's Stop window is longer than the receive wait's cap, and the sweep's first record waits for it (#142).
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &A, (true, true));
    let handle = rig.core.clocks.declare_sample_clock(rig.core.stream_node(Dir::Tx, 0), rig.core.root, Rational::new(2_000, 1).unwrap()).unwrap();
    rig.radio.prepared.as_mut().unwrap().tx[0].handle = Some(handle);
    let w = super::stop_window(&rig.core, &rig.core.description.replay.unwrap(), 2_000);
    assert!(w > rig.core.ticks(SETTLE.as_nanos() as i64), "{w}");
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    for call in ["replay_open", "replay_record"] {
        let (seen, fake) = (seen.clone(), rig.fake.clone());
        rig.spy.on_call(call, move || seen.lock().unwrap().push(fake.time_now().unwrap()));
    }
    rig.radio.arm().expect("arm");
    let ticks = seen.lock().unwrap().clone();
    assert!(ticks[1] - ticks[0] >= w, "{ticks:?} {w}");
}

const STUCK: &str = "UR-13: Replay port 0 did not stop recording; the radio is not usable until the device is opened again";

/// A left radio that ignores its STOP: port 0 never quiets (a packet every 20.3 ms, under the window).
fn deaf() -> FakeConfig {
    let replay = FakeReplayConfig { left_recording: vec![LeftRecording { slot: 0, frontend: 0, port: 0, ratio: 2_000 }], ..replay_config() };
    rx_config(replay, vec![FakeFault::ReplayRadioStopIgnored(0, 0)])
}

#[test]
fn rx3_d05_a_port_that_never_quiets_refuses_the_arm() {
    // O7: eight passes and no more.
    let (mut rig, _clock) = rig_of(deaf(), &A, &[], (false, true));
    let error = rig.radio.arm().unwrap_err();
    assert_eq!(error.message, STUCK);
    assert_eq!((rig.spy.count("replay_fullness"), rig.spy.count("replay_record_restart")), (16, 7), "{:?}", rig.spy.log());
    assert!(rig.spy.lines_of("replay_rx_stop").contains(&"replay_rx_stop port=None".to_owned()), "the rollback STOPs the radios: {:?}", rig.spy.log());
    assert!(!rig.core.is_lost());
    // Words arriving in each of the first seven windows: the eighth is quiet. In each of eight: none is.
    for (windows, armed) in [(7u32, true), (8, false)] {
        let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &[], (false, true));
        let fake = rig.fake.clone();
        rig.spy.on_call("replay_open", move || (0..windows).for_each(|k| fake.arrive_old_words(0, SETTLE + WINDOW * k + WINDOW / 2, vec![OLD; 8])));
        assert_eq!(rig.radio.arm().is_ok(), armed, "{windows} windows");
    }
    // The second of the bound counts, not only the passes: slow calls end the sweep sooner.
    let (mut rig, _clock) = rig_of(deaf(), &A, &[], (false, true));
    let host = rig.fake.host();
    rig.spy.on_each_call(move |call| {
        if call == "replay_fullness" {
            host.sleep(Wall::from_millis(300));
        }
    });
    assert_eq!(rig.radio.arm().unwrap_err().message, STUCK);
    assert_eq!(rig.spy.count("replay_record_restart"), 2, "{:?}", rig.spy.log());
    // A window is never cut short: with less than one left the sweep ends, though the port reads empty.
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &[], (false, true));
    let host = rig.fake.host();
    rig.spy.on_call("replay_fullness", move || host.sleep(Wall::from_millis(990)));
    assert_eq!(rig.radio.arm().unwrap_err().message, STUCK);
    assert_eq!(rig.spy.count("replay_fullness"), 1, "{:?}", rig.spy.log());
    // A readout that does not end.
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &[], (false, true));
    rig.spy.endless_recv();
    assert_eq!(rig.radio.arm().unwrap_err().message, "UR-13: Replay port 0 did not stop reading out; the radio is not usable until the device is opened again");
    assert_eq!(rig.spy.count("replay_rx_stop"), 1, "{:?}", rig.spy.log());
    // A refusal on the second device names it and rolls back the first, its radios included.
    let configs = vec![rx_config(replay_config(), vec![]), deaf()];
    let host = crate::host::HostClock::manual();
    let _clock = clock_guard(&host);
    let fakes: Vec<Arc<FakeDevice>> = configs.iter().map(|config| Arc::new(FakeDevice::on_clock(config.clone(), host.clone()))).collect();
    let mut rig = arm_rig_on(fakes, configs, &["0:A:ubx:0", "1:A:ubx:0"], &[], (false, true), true, false);
    assert_eq!(rig.radio.arm().unwrap_err().message, STUCK.replace("UR-13: ", "UR-13: device 1: "));
    assert!(rig.spies[0].lines_of("replay_rx_stop").contains(&"replay_rx_stop port=None".to_owned()), "{:?}", rig.spies[0].log());
}

#[test]
fn rx3_d05b_a_device_whose_time_stands_still_does_not_hang_the_arm() {
    // Each wait on the device's time also ends on the host's clock: the first settle, the zero region's landing, the zero play's acknowledgement and the rollback's own settle.
    const STALLED: &str = "UR-13: the device's time did not advance";
    let rig = |prepare: &dyn Fn(&ArmRig)| {
        let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &A, (true, true));
        prepare(&rig);
        let error = rig.radio.arm().unwrap_err();
        assert!(!rig.core.is_lost(), "{}", error.message);
        (rig, error.message)
    };
    let freeze_at = |rig: &ArmRig, call: &'static str| {
        let spy = rig.spy.clone();
        rig.spy.on_call(call, move || spy.freeze_time());
    };
    let rollback_noted = |rig: &ArmRig| lock(&rig.core.rec).rejected.iter().any(|row| row["what"] == "replay_arm_rollback" && row["error"] == STALLED);
    let (frozen, message) = rig(&|rig| freeze_at(rig, "replay_open"));
    assert_eq!(message, STALLED);
    assert_eq!(frozen.spy.count("replay_record"), 0, "{:?}", frozen.spy.log());
    assert!(rollback_noted(&frozen), "the rollback's settle returned too");
    let (_, message) = rig(&|rig| {
        // From the zero write on: the proving records before it are read in full.
        let spy = rig.spy.clone();
        rig.spy.on_call("replay_send", move || {
            spy.short_fullness(8);
            spy.freeze_time();
        });
    });
    assert_eq!(message, STALLED, "the zero region's landing");
    let (_, message) = rig(&|rig| {
        rig.spy.withhold_acks();
        freeze_at(rig, "replay_play");
    });
    assert_eq!(message, STALLED, "the zero play's acknowledgement");
    let (rolled, message) = rig(&|rig| {
        rig.spy.fail_nth("replay_send", 0);
        freeze_at(rig, "replay_record_restart");
    });
    assert!(message.contains("scripted refusal"), "{message}");
    assert!(rollback_noted(&rolled), "the rollback's settle returned");
}

#[test]
fn rx3_d06_rates_of_each_direction_in_use() {
    // O14: only a Replay direction is compared by the arm with no streamer; the other opens its host streamer as before, and no host channel has a role or a zero play.
    let tx_role = "Tx { slot: 0, tx_channel: 0 }";
    let rx_role = "Rx { slot: 0, frontend: 0, rx_channel: 0 }";
    for (replay, roles, opens) in [((true, true), format!("[{tx_role}, {rx_role}]"), (0, 0)), ((false, true), format!("[{rx_role}]"), (0, 1)), ((true, false), format!("[{tx_role}]"), (1, 0))] {
        let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &A, replay);
        rig.radio.arm().expect("arm");
        assert_eq!(rig.spy.lines_of("replay_open"), [format!("replay_open {roles}")], "{replay:?}");
        assert_eq!((rig.spy.count("rx_open"), rig.spy.count("tx_open")), opens, "{replay:?}: {:?}", rig.spy.log());
        assert!(rig.core.rates_checked_of(0, Dir::Tx) && rig.core.rates_checked_of(0, Dir::Rx), "{replay:?}");
        assert_eq!(rig.spy.count("rates"), 2, "{replay:?}");
        assert_eq!(rig.spy.count("replay_play"), usize::from(replay.0), "{replay:?}");
    }
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &[], (false, true));
    rig.radio.arm().expect("arm");
    assert!(!rig.core.rates_checked_of(0, Dir::Tx) && rig.core.rates_checked_of(0, Dir::Rx));
    // At teardown a receive Replay radio with a thread still inside a call is kept, as a transmit one is (UR-29a).
    rig.radio.detached.insert("uhd-rx".to_owned());
    rig.radio.cleanup();
    assert_eq!(rig.spy.mark_losts(), 1);
    // The receive table is the second read of an arm of both directions.
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![FakeFault::RatesMismatch(1)]), &A, &A, (true, true));
    assert_eq!(rig.radio.arm().unwrap_err().message, "UR-13: the rx rates the device reports are not the profile's rate set");
    // Device 0 transmits and receives, device 1 receives: its receive channel is the layout's second and the device's first.
    let configs = vec![rx_config(replay_config(), vec![]), rx_config(replay_config(), vec![])];
    let host = crate::host::HostClock::manual();
    let _clock = clock_guard(&host);
    let fakes: Vec<Arc<FakeDevice>> = configs.iter().map(|config| Arc::new(FakeDevice::on_clock(config.clone(), host.clone()))).collect();
    let mut rig = arm_rig_on(fakes, configs, &["0:A:ubx:0", "1:A:ubx:0"], &["0:A:ubx:0"], (true, true), true, false);
    rig.radio.arm().expect("arm");
    assert_eq!(rig.spies[0].lines_of("replay_open"), [format!("replay_open [{tx_role}, {rx_role}]")]);
    assert_eq!(rig.spies[1].lines_of("replay_open"), [format!("replay_open [{rx_role}]")]);
    assert_eq!((rig.spies[1].count("replay_play"), rig.spies[1].count("replay_send")), (0, 0));
    assert!(rig.core.rates_checked_of(0, Dir::Tx) && rig.core.rates_checked_of(0, Dir::Rx) && rig.core.rates_checked_of(1, Dir::Rx));
}

#[test]
fn rx3_d07_the_plan_counts_both_directions() {
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &A, (true, true));
    rig.radio.arm().expect("arm");
    assert_eq!(lock(rig.core.replay_block(0)).dram, Some(plan_of(&replay_config(), 1, 1)));
    // The size the readout's buffers are made with is the device's own.
    assert_eq!(lock(rig.core.replay_block(0)).rx_recv_max, replay_config().rx_recv_max);
    // Each direction's declared minimum is its own devices': one transmit channel on device 0, two receive channels on device 1.
    let configs = vec![rx_config(replay_config(), vec![]), rx_config(replay_config(), vec![])];
    let host = crate::host::HostClock::manual();
    let fakes: Vec<Arc<FakeDevice>> = configs.iter().map(|config| Arc::new(FakeDevice::on_clock(config.clone(), host.clone()))).collect();
    let mut rig = arm_rig_on(fakes, configs, &["1:A:ubx:0", "1:B:ubx:0"], &["0:A:ubx:0"], (true, true), true, false);
    let _clock = clock_guard(&rig.fake.host());
    rig.radio.arm().expect("arm");
    assert_eq!(lock(rig.core.replay_block(1)).dram, Some(plan_of(&replay_config(), 0, 2)));
    // A share below the receive declaration, or another word, is refused (the description is the 1 GiB profile's).
    for replay in [replay_config(), FakeReplayConfig { word_bytes: 16, ..FakeReplayConfig::default() }] {
        let config = rx_config(replay, vec![]);
        let fake = Arc::new(FakeDevice::on_clock(config.clone(), crate::host::HostClock::manual()));
        let mut rig = arm_rig_on(vec![fake], vec![config], &A, &[], (false, true), false, false);
        let _clock = clock_guard(&rig.fake.host());
        let error = rig.radio.arm().unwrap_err();
        assert!(error.message.starts_with("UR-13: the device's DRAM plan"), "{}", error.message);
        assert_eq!(rig.spy.count("replay_record"), 0);
    }
    for (spp, armed) in [(2_034u32, false), (1_996, true)] {
        let (mut rig, _clock) = rig_of(rx_config(FakeReplayConfig { rx_spp: spp, ..replay_config() }, vec![]), &A, &[], (false, true));
        let result = rig.radio.arm();
        assert_eq!(result.is_ok(), armed, "spp {spp}");
        if let Err(error) = result {
            assert_eq!(error.message, "UR-13: the device's receive Replay packet of 2034 samples is longer than the 2032 the profile declares");
        }
    }
    // At several devices the refusal names the one with the long packet.
    let configs = vec![rx_config(replay_config(), vec![]), rx_config(FakeReplayConfig { rx_spp: 2_034, ..replay_config() }, vec![])];
    let host = crate::host::HostClock::manual();
    let _clock = clock_guard(&host);
    let fakes: Vec<Arc<FakeDevice>> = configs.iter().map(|config| Arc::new(FakeDevice::on_clock(config.clone(), host.clone()))).collect();
    let mut rig = arm_rig_on(fakes, configs, &["0:A:ubx:0", "1:A:ubx:0"], &[], (false, true), true, false);
    assert_eq!(rig.radio.arm().unwrap_err().message, "UR-13: device 1: the device's receive Replay packet of 2034 samples is longer than the 2032 the profile declares");
}

/// One device with one transmit and one receive channel whose ports each take old words in the first window, so that the sweep restarts them. The test thread holds the clock: the calls of an arm are fixed.
fn restarting_rig() -> (ArmRig, crate::host::Driver) {
    // The receive port loses a word of its first record: the arm proves it twice, so every call of a short attempt is here too.
    let (rig, clock) = rig_of(rx_config(replay_config(), vec![FakeFault::ReplayRecordHeadLoss(1, 2)]), &A, &A, (true, true));
    let fake = rig.fake.clone();
    rig.spy.on_call("replay_open", move || (0..2).for_each(|port| fake.arrive_old_words(port, SETTLE + WINDOW / 2, vec![OLD; 8])));
    (rig, clock)
}

/// The calls of the rig's arm from now on, in order.
fn record_calls(rig: &ArmRig) -> Arc<std::sync::Mutex<Vec<&'static str>>> {
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = calls.clone();
    rig.spy.on_each_call(move |call| seen.lock().unwrap().push(call));
    calls
}

/// Every call a healthy arm of `restarting_rig` makes, in order.
fn calls_of_an_arm() -> Vec<&'static str> {
    let (mut rig, _clock) = restarting_rig();
    let calls = record_calls(&rig);
    rig.radio.arm().expect("arm");
    let calls = calls.lock().unwrap().clone();
    for call in [
        "replay_open",
        "replay_record",
        "replay_fullness",
        "replay_recv",
        "replay_record_restart",
        "replay_send",
        "replay_play",
        "replay_poll",
        "time_now",
        "rates",
        "replay_rx_start",
        "replay_rx_stop",
    ] {
        assert!(calls.contains(&call), "{call}: {calls:?}");
    }
    calls
}

/// The `p`th call of `healthy` as its name and how many calls of that name precede it.
fn nth_call(healthy: &[&'static str], p: usize) -> (&'static str, usize) {
    (healthy[p], healthy[..p].iter().filter(|call| **call == healthy[p]).count())
}

#[test]
fn rx3_d08_a_loss_at_every_call_of_the_arm() {
    // O10: nothing is called after the lost call, and it is published once.
    let healthy = calls_of_an_arm();
    for p in 0..healthy.len() {
        let (name, n) = nth_call(&healthy, p);
        let (mut rig, _clock) = restarting_rig();
        rig.spy.lose_after(name, n);
        let calls = record_calls(&rig);
        assert!(rig.radio.arm().is_err() && rig.core.is_lost(), "{name} #{n}");
        assert_eq!(*calls.lock().unwrap(), healthy[..=p], "{name} #{n}");
        assert_eq!(lost_events(&rig), 1, "{name} #{n}");
    }
}

#[test]
fn rx3_d09_a_refusal_at_every_call_of_the_arm() {
    // A refusal that is not a loss rolls back at every point after the open: every radio and port STOPped, a begun zero record restarted.
    let healthy = calls_of_an_arm();
    // The zero record is begun from the call after its `replay_record` to the end of the landing wait, which the rate comparison follows.
    let sent = healthy.iter().position(|call| *call == "replay_send").unwrap();
    let zero = healthy[..sent].iter().rposition(|call| *call == "replay_record").unwrap();
    let rates = healthy.iter().position(|call| *call == "rates").unwrap();
    for p in 0..healthy.len() {
        let (name, n) = nth_call(&healthy, p);
        let (mut rig, _clock) = restarting_rig();
        rig.spy.fail_after(name, n);
        let calls = record_calls(&rig);
        assert!(rig.radio.arm().is_err(), "{name} #{n}");
        assert!(!rig.core.is_lost(), "{name} #{n}");
        let calls = calls.lock().unwrap();
        assert_eq!(calls[..=p], healthy[..=p], "{name} #{n}");
        let log = rig.spy.log();
        if name == "replay_open" {
            assert_eq!(rig.spy.names(), ["replay_open"], "nothing to roll back");
            continue;
        }
        assert_eq!(log.iter().filter(|line| *line == "replay_rx_stop port=None").count(), 1, "{name} #{n}: {log:?}");
        assert!((0..2).all(|port| log.contains(&format!("replay_stop port={port}"))), "{name} #{n}: {log:?}");
        assert!((0..2).all(|port| !rig.fake.replay_playing(port)), "{name} #{n}");
        assert_eq!(calls[p + 1..].contains(&"replay_record_restart"), p > zero && p < rates, "{name} #{n}: {calls:?}");
        assert_eq!(rig.fake.take_replay_unconfirmed(), None, "{name} #{n}");
    }
    // A STOP or restart of the rollback that fails without a loss leaves none of the others out.
    for failing in ["replay_rx_stop", "replay_record_restart", "replay_stop"] {
        let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &A, (true, true));
        rig.spy.fail_nth("replay_send", 0);
        rig.spy.fail_nth(failing, 0);
        assert!(rig.radio.arm().is_err());
        let log = rig.spy.log();
        for line in ["replay_rx_stop port=None", "replay_record_restart port=0", "replay_stop port=0", "replay_stop port=1"] {
            assert!(log.iter().any(|l| l == line), "{failing}, {line}: {log:?}");
        }
    }
}

#[test]
fn rx4_a02_the_sweep_takes_one_step_at_a_time_and_restarts_before_its_window_what_has_landed() {
    use super::arm::{SWEEP_LAND, Sweep, Swept};
    use super::call::ReplayCall;
    const PASSES: usize = 8;
    // Ports 0 and 1 are swept; `old` are the fullness calls (from the first) inside which old words reach port 1.
    // `late` are old words that reach port 1 that long after its record.
    let swept = |old: &[usize], late: Option<Wall>| -> (Vec<String>, usize, Swept) {
        let (rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &A, (true, true));
        if let Some(after) = late {
            let fake = rig.fake.clone();
            rig.spy.on_call_after("replay_record", 1, move || fake.arrive_old_words(1, after, vec![OLD; 8]));
        }
        for &n in old {
            let fake = rig.fake.clone();
            rig.spy.on_call_after("replay_fullness", n, move || fake.arrive_old_words(1, Wall::ZERO, vec![OLD; 8]));
        }
        let call = ReplayCall::new(&rig.core, 0);
        call.open(&rig.core.replay_roles(0)).expect("open");
        let dram = plan_of(&replay_config(), 1, 1);
        let host = rig.fake.host();
        let opened = rig.spy.log().len();
        let mut sweep = Sweep::new(dram.shares.iter().copied().enumerate().collect(), WINDOW, PASSES, Wall::from_secs(1));
        let mut waits = 0;
        let end = loop {
            match sweep.step(&call, &host).expect("a step") {
                Swept::Wait(until) => {
                    // A step before the window has passed says the same and calls nothing: it never sleeps.
                    let (before, calls) = (host.now(), rig.spy.log().len());
                    assert_eq!(sweep.step(&call, &host).expect("a step"), Swept::Wait(until));
                    assert_eq!((host.now(), rig.spy.log().len()), (before, calls), "{old:?}");
                    // The first wait is for the first look, each later one a window.
                    assert_eq!(until, before + if waits == 0 { SWEEP_LAND } else { WINDOW }, "{old:?}");
                    waits += 1;
                    host.sleep(until - before);
                }
                end => break end,
            }
        };
        let calls = rig.spy.log().split_off(opened).into_iter().map(|line| line.strip_prefix("replay_").expect("a replay call").split(" offset=").next().unwrap().to_owned()).collect();
        (calls, waits - 1, end)
    };
    let sweep = |old: &[usize]| swept(old, None);
    let both = |name: &str| [format!("{name} port=0"), format!("{name} port=1")];
    let start = [both("record"), both("fullness")].concat();
    let again = ["record_restart port=1".to_owned(), "fullness port=1".to_owned()];
    // Empty: the arm's sequence as it was.
    assert_eq!(sweep(&[]), ([start.clone(), both("fullness").to_vec()].concat(), 1, Swept::Quiet));
    // Port 1 holds words right after its record: restarted and read again before the one window.
    assert_eq!(sweep(&[1]), ([start.clone(), again.to_vec(), both("fullness").to_vec()].concat(), 1, Swept::Quiet));
    // Words that land 0.2 ms after the record, as an overrun's do: there at the first look, and one window.
    assert_eq!(swept(&[], Some(Wall::from_micros(200))), ([start.clone(), again.to_vec(), both("fullness").to_vec()].concat(), 1, Swept::Quiet));
    // And holds words again at the re-read: no second restart at once, the window and then an ordinary pass, which alone is left.
    let pass = [vec!["record_restart port=1".to_owned(), "fullness port=1".to_owned(), "fullness port=1".to_owned()]].concat();
    assert_eq!(sweep(&[1, 2]), ([start.clone(), again.to_vec(), both("fullness").to_vec(), pass.clone()].concat(), 2, Swept::Quiet));
    // Words at the first count of a later pass are not restarted at once: the first pass alone does that, so each takes its own window.
    assert_eq!(sweep(&[2, 4]), ([start.clone(), both("fullness").to_vec(), pass.clone(), pass.clone()].concat(), 3, Swept::Quiet));
    // The restart at once counts as a pass: a port that always holds words is restarted `PASSES - 1` times, over one window less.
    let (calls, windows, end) = sweep(&(1..40).collect::<Vec<_>>());
    assert_eq!((calls.iter().filter(|line| *line == "record_restart port=1").count(), windows, end), (PASSES - 1, PASSES - 1, Swept::Stuck(1)), "{calls:?}");
}

/// The samples of one of the arm's proving records: two radio packets.
const PRIME: u64 = 2 * 2_032;
const UNPROVED: &str = "UR-13: Replay port 1 did not record 4064 samples in full; the radio is not usable until the device is opened again";

fn number(line: &str, name: &str) -> i64 {
    line.split(name).nth(1).and_then(|rest| rest.split(' ').next()).unwrap().parse().unwrap()
}

#[test]
fn rx4_p02_a_port_that_never_records_in_full_refuses_the_arm_after_four() {
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![FakeFault::ReplayRecordHeadLoss(0, u64::MAX - 1)]), &A, &[], (false, true));
    let error = rig.radio.arm().unwrap_err();
    assert_eq!((error.message.as_str(), rig.core.is_lost()), (UNPROVED.replace("port 1", "port 0").as_str(), false));
    assert_eq!(rig.spy.count("replay_rx_start"), 4, "{:?}", rig.spy.log());
    assert_eq!(rig.spy.log().iter().filter(|line| *line == "replay_rx_stop port=None").count(), 1, "the rollback");
}

#[test]
fn rx4_p03_each_receive_port_is_proved_after_the_sweep_and_before_the_zeros() {
    let positions = |log: &[String], start: &str| log.iter().enumerate().filter(|(_, line)| line.starts_with(start)).map(|(i, _)| i).collect::<Vec<_>>();
    // Two receive ports, and port 1 alone loses a word: it is made again alone, after a STOP of its radio.
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![FakeFault::ReplayRecordHeadLoss(1, 2)]), &A_AND_B, &[], (false, true));
    rig.radio.arm().expect("arm");
    let log = rig.spy.log();
    assert_eq!(rig.spy.lines_of("replay_rx_start").iter().map(|line| number(line, "port=")).collect::<Vec<_>>(), [0, 1, 1], "{log:?}");
    assert_eq!(log.iter().filter(|line| line.starts_with("replay_rx_stop port=Some")).map(String::as_str).collect::<Vec<_>>(), ["replay_rx_stop port=Some(1)"]);
    // The sweep's record and the proving's for each port, and for port 1 a sweep and a proving again.
    assert_eq!([0, 1].map(|port| log.iter().filter(|line| line.starts_with(&format!("replay_record port={port} "))).count()), [2, 4], "{log:?}");
    for port in [0, 1] {
        let share = plan_of(&replay_config(), 0, 2).shares[port];
        let line = format!("replay_record port={port} offset={} bytes={}", share.start, share.len);
        assert!(log.contains(&line), "{line}: {log:?}");
    }
    // A transmit and receive radio: the sweep and the readout drain, the proving, then the zeros.
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &A, (true, true));
    rig.radio.arm().expect("arm");
    let log = rig.spy.log();
    let drain = *positions(&log, "replay_recv").last().expect("the readout drain");
    let zero = positions(&log, "replay_send")[0];
    let proving = positions(&log, "replay_rx_start");
    assert!(proving.len() == 1 && drain < proving[0] && proving[0] < zero, "{proving:?}: {log:?}");
}

#[test]
fn rx4_p04_a_transmit_replay_proves_nothing() {
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &A, (true, false));
    rig.radio.arm().expect("arm");
    assert!(!rig.spy.names().iter().any(|name| name.starts_with("replay_rx_")), "{:?}", rig.spy.names());
}

#[test]
fn rx4_p05_the_proving_command_is_the_record_s_length_at_the_streams_rate_and_ahead() {
    for n in [1u64, 10, 200, 2_040] {
        let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &[], (false, true));
        rig.fake.apply(Dir::Rx, 0, &crate::device::Settings { rate: Some(200e6 / n as f64), ..Default::default() }).unwrap();
        let handle = rig.core.clocks.declare_sample_clock(rig.core.stream_node(Dir::Rx, 0), rig.core.root, Rational::new(n, 1).unwrap()).unwrap();
        rig.radio.prepared.as_mut().unwrap().rx[0].handle = Some(handle);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (saw, fake) = (seen.clone(), rig.fake.clone());
        rig.spy.on_call("replay_rx_start", move || saw.lock().unwrap().push(fake.time_now().unwrap()));
        rig.radio.arm().unwrap_or_else(|error| panic!("D = {n}: {}", error.message));
        let lines = rig.spy.lines_of("replay_rx_start");
        assert_eq!(lines.len(), 1, "D = {n}: {lines:?}");
        assert_eq!(number(&lines[0], "n="), (PRIME * n) as i64, "D = {n}");
        assert!(number(&lines[0], "at=") > seen.lock().unwrap()[0], "D = {n}: {lines:?}");
    }
    // Two streams of one device at different rates, and the slower loses a word: each command is its own length.
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![FakeFault::ReplayRecordHeadLoss(1, 2)]), &A_AND_B, &[], (false, true));
    rig.fake.apply(Dir::Rx, 1, &crate::device::Settings { rate: Some(200e6 / 2_040.0), ..Default::default() }).unwrap();
    let handle = rig.core.clocks.declare_sample_clock(rig.core.stream_node(Dir::Rx, 1), rig.core.root, Rational::new(2_040, 1).unwrap()).unwrap();
    let rx = &mut rig.radio.prepared.as_mut().unwrap().rx;
    let mut slow = rx[0].clone();
    (slow.k, slow.handle, slow.channels) = (1, Some(handle), Channels::first(0).with(1));
    rx[0].channels = Channels::first(1);
    rx.truncate(1);
    rx.push(slow);
    rig.radio.arm().expect("arm");
    let starts: Vec<_> = rig.spy.lines_of("replay_rx_start").iter().map(|line| (number(line, "port="), number(line, "n="))).collect();
    assert_eq!(starts, [(0, (PRIME * 200) as i64), (1, (PRIME * 2_040) as i64), (1, (PRIME * 2_040) as i64)]);
}

#[test]
fn rx4_p06_a_device_whose_time_stands_still_does_not_hang_the_proving() {
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![FakeFault::ReplayRecordHeadLoss(0, u64::MAX - 1)]), &A, &[], (false, true));
    let spy = rig.spy.clone();
    rig.spy.on_call("replay_rx_start", move || spy.freeze_time());
    assert_eq!(rig.radio.arm().unwrap_err().message, "UR-13: the device's time did not advance");
}

#[test]
fn rx4_p08_a_port_still_recording_past_the_count_is_not_proved() {
    // The radio decimates by half what its rate says: the count passes the record's length while its command runs, and ends at twice it.
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![FakeFault::ReplayHalfDecimation]), &A, &[], (false, true));
    assert_eq!(rig.radio.arm().unwrap_err().message, UNPROVED.replace("port 1", "port 0"));
    let log = rig.spy.log();
    assert_eq!(rig.spy.lines_of("replay_rx_start").len(), 4, "{log:?}");
    let last = log.iter().rposition(|line| line.starts_with("replay_rx_start")).unwrap();
    assert!(log[last..].iter().any(|line| line == "replay_rx_stop port=None"), "{log:?}");
}

#[test]
fn rx4_p07_the_proving_s_reports_reach_nothing() {
    // The first command arrives after its time: one LATE_COMMAND on the record side, nothing recorded, and the second is whole. No row and no queued report is left.
    let (mut rig, _clock) = rig_of(rx_config(replay_config(), vec![]), &A, &A, (true, true));
    let host = rig.fake.host();
    rig.spy.on_call("replay_rx_start", move || host.sleep(Wall::from_millis(20)));
    rig.radio.arm().expect("arm");
    assert_eq!(rig.spy.count("replay_rx_start"), 2, "{:?}", rig.spy.log());
    assert_eq!(rig.fake.replay_poll().unwrap().record, Vec::<i32>::new());
    let written = format!("{:?}", lock(&rig.core.rec).written());
    assert!(!written.contains("LateCommand"), "{written}");
}
