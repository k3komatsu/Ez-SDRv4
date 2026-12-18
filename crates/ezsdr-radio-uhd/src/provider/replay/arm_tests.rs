//! 8c-2b-2: the Replay radio's arm, the report router and the one-call loss helper, on the rig (the selector still refuses `replay`: a test builds the Provider for a host layout and
//! replaces its description, so the Replay code is reached without the public entry point).
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration as Wall;

use super::super::core::{Core, DeviceSet, lock, stream_key};
use super::super::mode::DescriptionExt;
use super::super::test_support::{ReplaySpy, rig_on_bundle_links};
use super::super::{Prepared, PreparedStream, UhdRadio};
use crate::Bundle;
use crate::device::{Device, Dir, FakeConfig, FakeDevice, FakeFault, FakeReplayConfig, LeftPlaying, TxCode};
use crate::host::ClockMode;
use crate::replay::{ReplayLink, ReplayPlay};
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

struct ArmRig {
    radio: UhdRadio,
    core: Arc<Core>,
    spy: Arc<ReplaySpy>,
    fake: Arc<FakeDevice>,
    /// Every device of the rig, the first being `fake` and `spy` (R3.1).
    fakes: Vec<Arc<FakeDevice>>,
    spies: Vec<Arc<ReplaySpy>>,
    events: Arc<EventCollector>,
    _time: Arc<ManualTimeAuthority>,
}

/// W3: a Provider for `rx` and `tx` elements whose description is the Replay radio's, its repeat limits taken from the plan of the **fake's** registers when `fit` (so that a 16 MiB fake and a
/// description that claims 1 GiB cannot disagree), prepared by hand: one transmit stream carries every transmit channel at 1 MS/s, and a receive stream with a link when `rx` has an element.
fn arm_rig(config: FakeConfig, rx: &[&str], tx: &[&str], fit: bool) -> ArmRig {
    arm_rig_md(vec![config], rx, tx, fit, false)
}

/// `arm_rig` on one Fake a configuration of `configs` (R3.1: they share a manual host clock, and the binding lists one `args` each); `per_device` gives each device that has a transmit channel its own transmit
/// stream (a stream lives on one device), else one stream carries every transmit channel. The fit is the smallest plan over the devices that have a transmit channel, as the profile declares.
fn arm_rig_md(configs: Vec<FakeConfig>, rx: &[&str], tx: &[&str], fit: bool, per_device: bool) -> ArmRig {
    let config = configs[0].clone();
    let host = crate::host::HostClock::manual();
    let fakes: Vec<Arc<FakeDevice>> = configs.iter().map(|config| Arc::new(FakeDevice::on_clock(config.clone(), host.clone()))).collect();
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
    let selector = BTreeMap::from([(Ident::parse("rx").unwrap(), list(rx)), (Ident::parse("tx").unwrap(), list(tx)), (Ident::parse("tx_replay").unwrap(), Value::Scalar(Scalar::from(true)))]);
    let layout = ezsdr_radio::channels::from_selector_with(&selector, configs.len()).unwrap();
    let mut description = ezsdr_radio::channels::Description::new(&layout, 2_000);
    assert!(description.replay.is_some(), "the layout is a Replay radio");
    if let (true, Some(registers)) = (fit, &config.replay) {
        let device_of = |name: &&str| name.split(':').next().and_then(|d| d.parse::<usize>().ok()).unwrap_or(0);
        let plan = (0..configs.len())
            .filter_map(|d| {
                let n = tx.iter().filter(|name| device_of(name) == d).count() as u64;
                let registers = configs[d].replay.as_ref().unwrap_or(registers);
                (n > 0).then(|| plan_dram(registers.mem_bytes, u64::from(registers.word_bytes), n, 0, registers.ports as u64).expect("the fake's plan"))
            })
            .min_by_key(|plan| plan.share_bytes)
            .expect("a device with a transmit channel");
        description.repeat_max_samples = plan.repeat_max_samples();
        description.repeat_align_samples = plan.repeat_align_samples();
    }
    radio.description = description.clone();
    let links = (0..description.stream_count(Dir::Rx)).map(|_| vec![Arc::new(NoLink) as Arc<dyn ezsdr_kernel::stream::DataLink>]).collect();
    let (core, time, events) = rig_on_bundle_links(bundle, links, description.clone());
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
    ArmRig { radio, core, spy, fake, fakes, spies, events, _time: time }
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
    // UR-13, 01-replay.md 10.3: a Replay arm opens the block and writes the zero region and connects the ports before the receive streamer opens, and opens no transmit streamer at all. The spy's one log
    // sees both APIs; the Fake's log shows the open's STOP of every port in port order.
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &["0:A:ubx:0"], &["0:A:ubx:0"], true);
    rig.radio.arm().expect("arm");
    let names = rig.spy.names();
    let first_rx = pos(&names, "rx_open");
    for graph in ["replay_open", "replay_record", "replay_send", "replay_connect"] {
        assert!(pos(&names, graph) < first_rx, "{graph} before the first rx_open: {names:?}");
    }
    assert!(pos(&names, "replay_open") < pos(&names, "replay_record") && pos(&names, "replay_record") < pos(&names, "replay_send") && pos(&names, "replay_send") < pos(&names, "replay_connect"));
    assert_eq!(names.iter().filter(|n| *n == "tx_open").count(), 0, "a Replay radio opens no transmit streamer: {names:?}");
    let log = rig.fake.replay_log();
    assert!(matches!(log[0], crate::device::fake_replay::ReplayEvent::Open), "{log:?}");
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
    assert_eq!(error.message, "UR-13: the device's FPGA image has no Replay block (selector tx_replay)");
    assert!(!rig.core.is_lost());
    assert_eq!(rig.spy.names().iter().filter(|n| n.starts_with("replay_")).collect::<Vec<_>>(), ["replay_open"], "only the open was tried");
    assert_eq!((rig.spy.count("tx_open"), rig.spy.count("rx_open")), (0, 0));
}

#[test]
fn rp2b_a03_zero_region_written_every_open() {
    // The zero region (the top 8 192 samples of DRAM) is written with zeros at every arm, over whatever was there, and before any port connects.
    let config = replay_config();
    let zero = plan(&config, 1).zero;
    let mut rig = arm_rig(fake_config(Some(config), vec![]), &[], &["0:A:ubx:0"], true);
    // a previous owner left non-zero samples there
    rig.fake.replay_open().unwrap();
    rig.fake.replay_record(0, zero.start, zero.len).unwrap();
    rig.fake.replay_send(0, &vec![[7, 7]; (zero.len / 4) as usize], Wall::from_secs(1)).unwrap();
    assert!(rig.fake.replay_dram(zero.start, 8192).iter().all(|iq| *iq == Some([7, 7])));
    rig.radio.arm().expect("arm");
    assert!(rig.fake.replay_dram(zero.start, 8192).iter().all(|iq| *iq == Some([0, 0])), "the zero region reads zero");
    let names = rig.spy.names();
    assert!(pos(&names, "replay_record") < pos(&names, "replay_connect"));
    assert!(rig.spy.log().iter().any(|l| *l == format!("replay_record port=0 offset={} bytes={}", zero.start, zero.len)), "{:?}", rig.spy.log());
}

#[test]
fn rp2b_a04_each_port_connects_to_its_slot() {
    // Port p is the p-th transmit channel of the device; its slot is that channel's board.
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:B:ubx:0", "0:A:ubx:0"], true);
    rig.fake.set_subdev_spec(Dir::Tx, "B:0 A:0").unwrap();
    rig.radio.arm().expect("arm");
    let connects: Vec<_> = rig.spy.log().into_iter().filter(|l| l.starts_with("replay_connect")).collect();
    assert_eq!(connects, ["replay_connect port=0 slot=1 tx_channel=0", "replay_connect port=1 slot=0 tx_channel=1"]);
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
    assert!(plays(&rest).is_empty() && rig.spy.count("replay_connect") == 0, "(a) {rest:?}");
    clean(&rig);
    // (b) the plan check refuses: STOP only
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &two, false);
    assert!(rig.radio.arm().is_err());
    let rest = after(&rig, "replay_open");
    assert!(rest.contains(&"replay_stop port=0".to_owned()) && rest.contains(&"replay_stop port=1".to_owned()), "(b) {rest:?}");
    assert!(plays(&rest).is_empty() && rig.spy.count("replay_record") == 0, "(b) {rest:?}");
    clean(&rig);
    // (c) the second port's connect fails: port 0 is zero-closed, port 1 only STOPped
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &two, true);
    rig.spy.fail_nth("replay_connect", 1);
    assert!(rig.radio.arm().is_err());
    let rest = after(&rig, "replay_connect port=1");
    assert!(rest.contains(&"replay_stop port=0".to_owned()) && rest.contains(&"replay_stop port=1".to_owned()), "(c) {rest:?}");
    let zero = plan(&replay_config(), 2).zero;
    assert_eq!(plays(&rest), [format!("replay_play port=0 offset={} bytes=32768 num=8192 at=None eob=true", zero.start)], "(c)");
    clean(&rig);
    // (d) the rate comparison refuses: both ports are zero-closed
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![FakeFault::RatesMismatch(0)]), &[], &two, true);
    let error = rig.radio.arm().unwrap_err();
    assert!(error.message.starts_with("UR-13:") && error.message.contains("rates"), "{}", error.message);
    let rest = after(&rig, "rates");
    assert_eq!(plays(&rest).len(), 2, "(d) {rest:?}");
    clean(&rig);
    // (e) a loss at the second connect: the Provider publishes it once and makes no call after it
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![FakeFault::LostOnCall("replay_connect", 1)]), &[], &two, true);
    assert!(rig.radio.arm().is_err());
    assert!(rig.core.is_lost());
    assert_eq!(rig.spy.log().last().map(String::as_str), Some("replay_connect port=1 slot=1 tx_channel=1"), "no call after the loss: {:?}", rig.spy.log());
    assert_eq!(lost_events(&rig), 1);
    rig.fake.take_replay_unconfirmed();
}

#[test]
fn rp2b_a07a_the_rate_set_is_compared_after_connect() {
    // A7: UR-13's set comparison (`check_rates`) is made after the ports connect, and its outcome is the Manifest's `rates_checked`.
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0"], true);
    assert!(!rig.core.rates_checked_of(0, Dir::Tx));
    rig.radio.arm().expect("arm");
    assert!(rig.core.rates_checked_of(0, Dir::Tx));
    let names = rig.spy.names();
    assert!(pos(&names, "replay_connect") < pos(&names, "rates"), "{names:?}");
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
    call.open().unwrap();
    let before = rig.spy.names().len();
    rig.core.device_lost(Some(0), "test loss");
    let link = ReplayLink { port: 0, slot: 0, tx_channel: 0 };
    let play = ReplayPlay { port: 0, offset_bytes: 0, buffer_bytes: 8, num_samps: 2, at: None, eob: true };
    let lost = |e: Option<crate::device::DeviceError>| e.is_some_and(|e| e.lost);
    assert!(lost(call.open().err()) && lost(call.connect(&link).err()) && lost(call.record(0, 0, 8).err()) && lost(call.send(0, &[], Wall::ZERO).err()));
    assert!(lost(call.fullness(0).err()) && lost(call.restart(0).err()) && lost(call.play(&play).err()) && lost(call.stop(0).err()) && lost(call.poll().err()));
    assert_eq!(rig.spy.names().len(), before, "no call reached the device after the loss");
    // The Provider's own flag alone (the Bundle's admission stays open): the helper's check is what stops every call.
    let rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0"], true);
    let call = ReplayCall::new(&rig.core, 0);
    call.open().unwrap();
    let before = rig.spy.names().len();
    rig.core.set_lost_flag_only();
    assert!(lost(call.open().err()) && lost(call.connect(&link).err()) && lost(call.record(0, 0, 8).err()) && lost(call.send(0, &[], Wall::ZERO).err()));
    assert!(lost(call.fullness(0).err()) && lost(call.restart(0).err()) && lost(call.play(&play).err()) && lost(call.stop(0).err()) && lost(call.poll().err()));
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
                if ["replay_open(", "replay_connect(", "replay_record(", "replay_send(", "replay_fullness(", "replay_record_restart(", "replay_play(", "replay_stop(", "replay_poll("]
                    .iter()
                    .any(|m| line.contains(&format!(".{m}")))
                {
                    found.push(format!("{name}:{}", n + 1));
                }
            }
        }
    }
    assert!(found.is_empty(), "a Replay method called outside ReplayCall: {found:?}");
}

/// A fake with its block open and both ports connected, and a core to route reports through; two finite plays are started so that each port ends with an UNDERFLOW.
fn two_ports_dry() -> ArmRig {
    let rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0", "0:B:ubx:0"], true);
    let call = super::call::ReplayCall::new(&rig.core, 0);
    call.open().unwrap();
    call.connect(&ReplayLink { port: 0, slot: 0, tx_channel: 0 }).unwrap();
    call.connect(&ReplayLink { port: 1, slot: 1, tx_channel: 1 }).unwrap();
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
    ReplayCall::new(&core, 0).open().unwrap();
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
    // UR-13d: the zero region's upload landed in full (`replay_fullness` equals its bytes) before the ports connect and play it; a short one refuses arm, rolled back, with no zero play.
    let mut rig = arm_rig(fake_config(Some(replay_config()), vec![]), &[], &["0:A:ubx:0"], true);
    rig.spy.short_fullness(8);
    let error = rig.radio.arm().unwrap_err();
    assert!(error.message.starts_with("UR-13:") && error.message.contains("zero region"), "{}", error.message);
    assert!(rig.spy.log().contains(&"replay_record_restart port=0".to_owned()), "the begun record is restarted: {:?}", rig.spy.log());
    assert_eq!(rig.spy.count("replay_play"), 0, "nothing played the zero region");
    assert_eq!(rig.spy.count("replay_connect"), 0, "nothing connected on a short upload");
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
    assert!(rig.spy.count("replay_fullness") >= 2, "the count was read again after the short answer");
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
        assert_eq!((spy.count("replay_connect"), spy.count("replay_record"), spy.count("replay_send")), (1, 1, 1), "device {device}: {names:?}");
        let zero = plan(registers, 1).zero;
        assert!(
            spy.lines_of("replay_record").iter().all(|line| line.contains(&format!("offset={} bytes={}", zero.start, zero.len))),
            "device {device}'s zero region is at its own memory's top: {:?}",
            spy.lines_of("replay_record")
        );
        assert_eq!(lock(rig.core.replay_block(device)).dram, Some(plan(registers, 1)), "device {device}'s plan is of its own registers");
        assert!(spy.lines_of("replay_connect").iter().all(|line| line.contains("port=0 slot=0 tx_channel=0")), "device {device}'s only port is its port 0: {:?}", spy.lines_of("replay_connect"));
    }
    assert_eq!(rig.spies[2].count("replay_open"), 0, "a device with no transmit channel is not opened as a Replay device");
    assert!(rig.spies[2].names().iter().all(|n| !n.starts_with("replay_")), "{:?}", rig.spies[2].names());
}

#[test]
fn rp2b_md05_an_arm_refusal_on_the_second_device_rolls_back_the_first() {
    // R3.1: device 1 has no Replay block; its open is refused before anything on it changed, and device 0, armed before it, is STOPped again on every port and its connected port zero-closed again.
    let configs = vec![fake_config(Some(replay_config()), vec![]), fake_config(None, vec![])];
    let mut rig = arm_rig_md(configs, &[], &["0:A:ubx:0", "1:A:ubx:0"], true, true);
    let error = rig.radio.arm().unwrap_err();
    assert!(error.message.contains("has no Replay block"), "{}", error.message);
    assert_eq!(rig.spies[1].names().iter().filter(|n| n.starts_with("replay_")).collect::<Vec<_>>(), vec!["replay_open"], "device 1 saw only the refused open");
    let log = rig.fakes[0].replay_log();
    let connects = log.iter().position(|event| matches!(event, crate::device::fake_replay::ReplayEvent::Connect { .. })).expect("device 0 was armed");
    let after = &log[connects..];
    let stops: Vec<usize> = after.iter().filter_map(|event| if let crate::device::fake_replay::ReplayEvent::Stop { port, .. } = event { Some(*port) } else { None }).collect();
    assert_eq!(stops, vec![0, 1], "device 0's ports are STOPped again by the rollback: {after:?}");
    let zero_plays = after.iter().filter(|event| matches!(event, crate::device::fake_replay::ReplayEvent::Play { num_samps: 8192, .. })).count();
    assert_eq!(zero_plays, 2, "the connected port was zero-closed by the arm and again by the rollback");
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
