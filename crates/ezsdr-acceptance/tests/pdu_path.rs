//! Phase 10 stage D1: the minimal PDU path (SC-34, Vision §58 #9's remainder) in the Simulation class. The Mini Reactive Radio of `reactive.rs` supplies the PING; its responder is rewritten by
//! `pdu_chain::chain` into a detector (cf32 to PDU) and an answering component (PDU to a timed PONG whose content follows the PDU's). Test components of this file stand beside them: a probe that logs every PDU it
//! receives, a defect that builds a block a constructor must refuse, and a scripted PDU source.
//!
//! The arithmetic is `reactive.rs`'s (its header): at 1 Msps a PING at transmit sample 10 000 reaches the responder's radio at receive sample 10 046, the block holding it is published at 12 000 µs, and a
//! 5 ms turnaround targets 15 046. Every Run of this file holds `trace_lock()`: the probes and the source write process-wide logs, because an `Implementation`'s `make` captures nothing.

mod observe;
mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use ezsdr_acceptance::{experiments, pdu_chain, responder, rig};
use ezsdr_exec_native::{Component, ComponentContext, Implementation, Out, Params};
use ezsdr_hostmem::HOST_MEMORY;
use ezsdr_kernel::contract::DataContractId;
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::manifest::{InputRef, Manifest};
use ezsdr_kernel::module_api::{Endpoint, Executor, ModuleError, StepOutcome};
use ezsdr_kernel::run::{Stage, StopCause, Termination};
use ezsdr_kernel::spec::{Ident, Scalar, Value};
use ezsdr_kernel::stream::{BlockFlags, BlockHeader, BlockRef, BurstEnd, BurstRecord, ChannelMask, DataLink, Direction, DropCarry, PublishOutcome, SampleBlock, StreamError};
use ezsdr_kernel::time::TimePoint;
use observe::*;
use serde_json::{Value as Json, json};
use support::{T0, finish_at, root, section};

/// The transmit clock starts at arm and the receive clock at T0, 2 s later, so transmit tick `2 000 000 + k` is receive sample `k` at 1 Msps.
const TX_AT_T0: i64 = 2_000_000;
const TURNAROUND_NS: i64 = 5_000_000;
/// With block-length jitter no block makes a 7 ms turnaround late (`reactive.rs`).
const JITTER_TURNAROUND_NS: i64 = 7_000_000;
/// The Run's end tick, past every exchange of these tests.
const END: i64 = T0 + 80_000_000;
/// A PING's amplitude at the transmitter; after the −6 dB coupling its power at the responder is about 0.063 (class 0) or 0.251 (class 1), either side of the detector's class threshold.
/// A PING's amplitude profile: the first `PING_HEAD` samples at `head`, the rest at `tail`.
#[derive(Clone, Copy)]
struct Ping {
    head: f32,
    tail: f32,
}

const PING_HEAD: usize = 10;
const LOW: Ping = Ping { head: 0.5, tail: 0.5 };
const HIGH: Ping = Ping { head: 1.0, tail: 1.0 };
/// The class follows the onset sample: these two differ from it after `PING_HEAD` samples.
const LOW_THEN_HIGH: Ping = Ping { head: 0.5, tail: 1.0 };
const HIGH_THEN_LOW: Ping = Ping { head: 1.0, tail: 0.5 };
const CLASS_THRESHOLD: f64 = 0.15;
const PDU: &str = "ezsdr.pdu.bytes";

// ---- the carrier ----

struct Carrier {
    spec: Json,
    profile: Json,
    inputs: BTreeMap<ContentHash, Vec<u8>>,
}

/// The class-0 PONG (500 samples of `0.5j`) and the class-1 PONG (700 samples of `1.0j`).
fn pongs() -> [(Vec<u8>, InputRef); 2] {
    let (bytes0, mut pong0) = experiments::waveform_of(&constant(500, (0.0, 0.5)));
    pong0.id = Ident::parse("pong").unwrap();
    let (bytes1, mut pong1) = experiments::waveform_of(&constant(700, (0.0, 1.0)));
    pong1.id = Ident::parse("pong1").unwrap();
    [(bytes0, pong0), (bytes1, pong1)]
}

/// The Mini Reactive Radio with its responder rewritten into the chain: `a` sends a PING of 1 000 samples at each `(transmit sample, amplitude)`, and `b`'s detector and answering component answer.
fn carrier(temp: &rig::TempDir, pings: &[(i64, Ping)], turnaround_ns: i64, late_policy: &str, jitter: bool, producer: Option<&Implementation>) -> Carrier {
    // Two amplitudes are two inputs of two names (KC-9).
    let waveform = |ping: Ping| {
        let samples: Vec<(f32, f32)> = (0..1_000).map(|k| (if k < PING_HEAD { ping.head } else { ping.tail }, 0.0)).collect();
        let (bytes, mut reference) = experiments::waveform_of(&samples);
        reference.id = Ident::parse(&format!("ping{}x{}", (ping.head * 10.0) as u32, (ping.tail * 10.0) as u32)).unwrap();
        (bytes, reference)
    };
    let [(bytes0, pong0), (bytes1, pong1)] = pongs();
    let hash = responder::impl_hash();
    let first = waveform(pings[0].1);
    let mut spec = experiments::ping_pong("a", "b", 1.0e6, &first.1, &pong0, pings[0].0, turnaround_ns, late_policy, 20_000, (responder::IMPL_ID, &hash));
    let mut inputs = BTreeMap::from([(pong0.hash.clone(), bytes0.clone()), (pong1.hash.clone(), bytes1)]);
    inputs.insert(first.1.hash.clone(), first.0);
    for (offset, amplitude) in &pings[1..] {
        let ping = waveform(*amplitude);
        let mut entry = spec["schedule"][0].clone();
        entry["at"]["offset_ticks"] = json!(offset);
        entry["action"]["waveform"] = serde_json::to_value(&ping.1).unwrap();
        spec["schedule"].as_array_mut().unwrap().push(entry);
        inputs.insert(ping.1.hash.clone(), ping.0);
    }
    let environment = json!({ "sim.seed": 0, "sim.channel": { "couplings": [
        { "tx": "a", "tx_channel": 0, "rx": "b", "rx_channel": 0, "gain_db": -6.0, "delay_ns": 1_000 },
        { "tx": "b", "tx_channel": 0, "rx": "a", "rx_channel": 0, "gain_db": -6.0, "delay_ns": 1_000 }
    ] } });
    let mut profile = rig::ping_pong_profile("x3xx", "a", "b", jitter, &temp.0, environment);
    pdu_chain::chain(&mut spec, &mut profile, [&pong0, &pong1], CLASS_THRESHOLD, producer);
    Carrier { spec, profile, inputs }
}

/// Adds the component `id` of `implementation` to the Spec and the Island, with its `ports`, `params` and the `(from component, from port, to port, policy, capacity)` of each link into or out of it.
fn attach(c: &mut Carrier, id: &str, implementation: &Implementation, ports: Json, params: &[(&str, Json, Option<&str>)], links: &[(&str, &str, &str, &str, u32)]) {
    let module = c.profile["placements"]["links"][0]["link"].clone();
    let mut component = component_json(id, implementation, params);
    component["ports"] = ports;
    c.spec["graph"]["components"][id] = component;
    c.profile["placements"]["islands"][0]["components"].as_array_mut().unwrap().push(json!({ "component": id, "memory_domain": { "node": 0, "local": 0 } }));
    for (from, from_port, to_port, policy, capacity) in links {
        c.spec["graph"]["links"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "from": { "component": from, "port": from_port }, "to": { "component": id, "port": to_port }, "policy": policy, "capacity": capacity }));
        c.profile["placements"]["links"].as_array_mut().unwrap().push(json!({ "link": module, "from": { "component": from, "port": from_port }, "to": { "component": id, "port": to_port } }));
    }
}

/// A `PduProbe` called `id` on a second link from `detect`'s `frames` port (SC-22).
fn add_probe(c: &mut Carrier, id: &str, policy: &str, capacity: u32) {
    attach(c, id, &probe(), json!([{ "name": "frames", "direction": "in", "contract": PDU }]), &[], &[("detect", "frames", "frames", policy, capacity)]);
}

/// Every test component of this file and the chain's, for `recording`.
fn implementations() -> Vec<Implementation> {
    let mut all = pdu_chain::implementations();
    all.extend([probe(), defect(), source(), gap_relay()]);
    all
}

/// Runs the Carrier to `END` with `executor` standing in for the profile's Executor.
fn run(c: &Carrier, executor: Box<dyn Executor>) -> Manifest {
    let mut assembly = rig::assemble(&c.profile, c.inputs.clone());
    assembly.executors.insert(Ident::parse("exec").unwrap(), executor);
    let run = ezsdr_kernel::coordinator::start_spec_run(&c.spec, &c.profile, assembly).expect("Spec Run starts");
    let clock = root(&run);
    finish_at(run, clock, END)
}

fn bursts(manifest: &Manifest, device: &str) -> Vec<BurstRecord> {
    serde_json::from_value(section(manifest, device, "ezsdr.radio.mock.bursts").clone()).unwrap()
}

/// A burst record without its clock domains: target, requested target, lateness, samples, end.
fn decision(record: &BurstRecord) -> (i64, Option<i64>, Option<i64>, u64, BurstEnd) {
    (
        record.target.ticks_in(record.target.domain()).unwrap(),
        record.requested_target.map(|t| t.ticks_in(t.domain()).unwrap()),
        record.late_by.map(|d| d.ticks_in(d.domain()).unwrap()),
        record.samples,
        record.end,
    )
}

fn clean_stop(manifest: &Manifest) {
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} });
    assert!(manifest.termination.also.is_empty(), "{:?}", manifest.termination.also);
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
}

fn failure(manifest: &Manifest) -> (Stage, &str) {
    match &manifest.termination.reason {
        Termination::Failed { stage, reason } => (*stage, reason),
        other => panic!("the Run did not fail: {other:?}"),
    }
}

/// The receive SampleClock of `b`'s radio.
fn rx_domain(manifest: &Manifest) -> ClockDomainId {
    manifest.clocks.sample_clocks.iter().find(|record| record.stream().is_some_and(|s| s.path() == "dev_b/rx/s0")).expect("dev_b's receive SampleClock").domain
}

// ---- the probe ----

/// One PDU a probe received: which probe, the block's header, its bytes and the carry that came with it.
#[derive(Clone, PartialEq, Debug)]
struct Probed {
    who: String,
    header: BlockHeader,
    bytes: Vec<u8>,
    carry: DropCarry,
}

static PDUS: Mutex<Vec<Probed>> = Mutex::new(Vec::new());
/// The first sample time of the first receive block `PduSource` took.
static SOURCE_FIRST: Mutex<Option<TimePoint>> = Mutex::new(None);
/// When set, `PduSource` publishes these PDUs, 1 500 samples apart from F + 1 000, instead of `SCRIPT`.
static SOURCE_BYTES: Mutex<Option<Vec<Vec<u8>>>> = Mutex::new(None);

/// Holds `trace_lock()` and clears this file's logs: one Run at a time.
fn guard() -> MutexGuard<'static, ()> {
    let guard = trace_lock();
    PDUS.lock().unwrap().clear();
    *SOURCE_FIRST.lock().unwrap() = None;
    *SOURCE_BYTES.lock().unwrap() = None;
    GAPS.lock().unwrap().clear();
    *INVALID_AT.lock().unwrap() = None;
    guard
}

fn probed(who: &str) -> Vec<Probed> {
    PDUS.lock().unwrap().iter().filter(|p| p.who == who).cloned().collect()
}

/// The PDUs of every probe, in the order they were received.
fn all_probed() -> Vec<Probed> {
    PDUS.lock().unwrap().clone()
}

fn link_in(ctx: &ComponentContext, port: &str) -> Option<Arc<dyn DataLink>> {
    ctx.links.iter().find_map(|attached| match &attached.endpoint {
        Endpoint::StreamIn(link) if attached.port.as_str() == port => Some(link.clone()),
        _ => None,
    })
}

/// A component with one PDU port, `frames`: it writes every PDU it receives, with its header, bytes and carry, into `PDUS`.
#[derive(Default)]
struct PduProbe {
    who: String,
    link: Option<Arc<dyn DataLink>>,
}

impl Component for PduProbe {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.who = ctx.descriptor.id.to_string();
        self.link = link_in(&ctx, "frames");
        self.link.as_ref().map(|_| ()).ok_or_else(|| ModuleError::rejected("pduprobe: port frames is not linked"))
    }
    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let mut progressed = false;
        while let Some((block, carry)) = self.link.as_ref().expect("prepared").receive() {
            progressed = true;
            PDUS.lock().unwrap().push(Probed { who: self.who.clone(), header: block.header().clone(), bytes: block.host_bytes().expect("host bytes").to_vec(), carry });
        }
        Ok(StepOutcome { progressed })
    }
    fn cleanup(&mut self) {
        self.link = None;
    }
}

fn probe() -> Implementation {
    Implementation { id: "ezsdr.acceptance.test_pdu_probe".to_owned(), hash: ContentHash::of_bytes(b"ezsdr.acceptance.test_pdu_probe 1.0.0"), make: || Box::new(PduProbe::default()) }
}

// ---- the defect ----

const DEFECT_KIND: &str = "ext.ezsdr.exec.native.defect.kind";

/// A PDU block of `first`, `len` octets over `bytes`, with `flags` and `lost`: built through the constructor, Rx, one channel.
fn pdu_block(first: TimePoint, len: u32, bytes: &[u8], flags: BlockFlags, lost: Option<u64>) -> Result<SampleBlock, StreamError> {
    let header = BlockHeader { first_sample_time: first, len, channels: 1, direction: Direction::Rx, valid: ChannelMask::full(1), flags, lost, contract: DataContractId::parse(PDU).unwrap() };
    SampleBlock::new_host(header, HOST_MEMORY, bytes.into(), 1)
}

/// A component with a receive port `rx` that, at the first block it takes, tries to build the PDU its `kind` names (`ok`, `gap_before`, `zero_len`, `empty_bytes`) and fails its step with the constructor's error
/// when it is refused. It publishes nothing.
#[derive(Default)]
struct PduDefect {
    kind: String,
    link: Option<Arc<dyn DataLink>>,
    done: bool,
}

impl Component for PduDefect {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        let Some(Value::Scalar(Scalar::Str(kind))) = ctx.descriptor.params.iter().find(|p| p.key.as_str() == DEFECT_KIND).map(|p| p.default.clone()) else {
            return Err(ModuleError::rejected("pdudefect: no kind"));
        };
        self.kind = kind;
        self.link = link_in(&ctx, "rx");
        self.link.as_ref().map(|_| ()).ok_or_else(|| ModuleError::rejected("pdudefect: port rx is not linked"))
    }
    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let mut progressed = false;
        while let Some((block, _)) = self.link.as_ref().expect("prepared").receive() {
            progressed = true;
            if std::mem::replace(&mut self.done, true) {
                continue;
            }
            let first = block.header().first_sample_time;
            let built = match self.kind.as_str() {
                "ok" => pdu_block(first, 2, &[1, 2], BlockFlags::NONE, None),
                "gap_before" => pdu_block(first, 2, &[1, 2], BlockFlags::GAP_BEFORE, Some(5)),
                "zero_len" => pdu_block(first, 0, &[], BlockFlags::NONE, None),
                "empty_bytes" => pdu_block(first, 1, &[], BlockFlags::NONE, None),
                other => return Err(ModuleError::rejected(format!("pdudefect: no kind {other}"))),
            };
            built.map_err(|error| ModuleError::rejected(format!("pdudefect: {error}")))?;
        }
        Ok(StepOutcome { progressed })
    }
    fn cleanup(&mut self) {
        self.link = None;
    }
}

fn defect() -> Implementation {
    Implementation { id: "ezsdr.acceptance.test_pdu_defect".to_owned(), hash: ContentHash::of_bytes(b"ezsdr.acceptance.test_pdu_defect 1.0.0"), make: || Box::new(PduDefect::default()) }
}

// ---- the scripted source ----

/// `(class, len, offset from F)` of each PDU `PduSource` publishes: an instant with a PDU of 8 octets then one a sample later (an overlap if a PDU were a span of `len` ticks), the same instant again, an
/// instant before the first, and one far ahead. Octet 0 is the class, the rest zeros.
const SCRIPT: [(u8, u32, i64); 5] = [(0, 8, 1_000), (1, 1, 1_001), (0, 8, 1_001), (1, 1, 999), (1, 8, 60_000)];

/// In `detect`'s place (ports `rx` and `frames`): at the first receive block, learns F, its first sample time, and publishes `SCRIPT` to every `frames` link in one step.
#[derive(Default)]
struct PduSource {
    rx: Option<Arc<dyn DataLink>>,
    frames: Vec<Arc<dyn DataLink>>,
    done: bool,
}

impl Component for PduSource {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.rx = link_in(&ctx, "rx");
        self.frames = ctx.links.iter().filter_map(|a| if let (Endpoint::StreamOut(link), "frames") = (&a.endpoint, a.port.as_str()) { Some(link.clone()) } else { None }).collect();
        if self.rx.is_none() || self.frames.is_empty() {
            return Err(ModuleError::rejected("pdusource: port rx or port frames is not linked"));
        }
        Ok(())
    }
    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let mut progressed = false;
        while let Some((block, _)) = self.rx.as_ref().expect("prepared").receive() {
            progressed = true;
            if std::mem::replace(&mut self.done, true) {
                continue;
            }
            let first = block.header().first_sample_time;
            *SOURCE_FIRST.lock().unwrap() = Some(first);
            let scripted: Vec<(Vec<u8>, i64)> = match SOURCE_BYTES.lock().unwrap().as_ref() {
                Some(pdus) => pdus.iter().enumerate().map(|(i, bytes)| (bytes.clone(), 1_000 + 1_500 * i as i64)).collect(),
                None => SCRIPT
                    .iter()
                    .map(|&(class, len, offset)| {
                        let mut bytes = vec![0; len as usize];
                        bytes[0] = class;
                        (bytes, offset)
                    })
                    .collect(),
            };
            for (bytes, offset) in scripted {
                let at = TimePoint::new(first.domain(), ticks(first) + offset);
                let pdu: BlockRef = Arc::new(pdu_block(at, bytes.len() as u32, &bytes, BlockFlags::NONE, None).map_err(|error| ModuleError::rejected(format!("pdusource: {error}")))?);
                for link in &self.frames {
                    if link.publish(pdu.clone()) == PublishOutcome::Full {
                        return Err(ModuleError::rejected("pdusource: the PDU link is full"));
                    }
                }
            }
        }
        Ok(StepOutcome { progressed })
    }
    fn cleanup(&mut self) {
        self.rx = None;
        self.frames.clear();
    }
}

fn source() -> Implementation {
    Implementation { id: "ezsdr.acceptance.test_pdu_source".to_owned(), hash: ContentHash::of_bytes(b"ezsdr.acceptance.test_pdu_source 1.0.0"), make: || Box::new(PduSource::default()) }
}

// ---- the gap relay ----

/// The receive blocks `GapRelay` drops: those whose first sample is in `[GAP_FROM, GAP_TO)` of the receive SampleClock.
const GAP_FROM: i64 = 12_000;
const GAP_TO: i64 = 14_000;
/// `(first sample, lost)` of each block `GapRelay` republished with `GAP_BEFORE`.
static GAPS: Mutex<Vec<(i64, u64)>> = Mutex::new(Vec::new());
/// When set, `GapRelay` republishes the block whose first sample is this one with no channel valid (the detector reads channel 0 only, so it must refuse such a block).
static INVALID_AT: Mutex<Option<i64>> = Mutex::new(None);

/// Between the radio and `detect` (ports `rx` and `out`): republishes every receive block but those in the window, and gives the first block after it `GAP_BEFORE` and `lost` the samples dropped (SC-13).
#[derive(Default)]
struct GapRelay {
    rx: Option<Arc<dyn DataLink>>,
    out: Option<Arc<dyn DataLink>>,
    lost: u64,
}

impl Component for GapRelay {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.rx = link_in(&ctx, "rx");
        self.out = ctx.links.iter().find_map(|a| if let (Endpoint::StreamOut(link), "out") = (&a.endpoint, a.port.as_str()) { Some(link.clone()) } else { None });
        if self.rx.is_none() || self.out.is_none() {
            return Err(ModuleError::rejected("gaprelay: port rx or port out is not linked"));
        }
        Ok(())
    }
    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let mut progressed = false;
        while let Some((block, _)) = self.rx.as_ref().expect("prepared").receive() {
            progressed = true;
            let mut header = block.header().clone();
            if (GAP_FROM..GAP_TO).contains(&ticks(header.first_sample_time)) {
                self.lost += u64::from(header.len);
                continue;
            }
            if self.lost > 0 {
                GAPS.lock().unwrap().push((ticks(header.first_sample_time), self.lost));
                header.flags = header.flags | BlockFlags::GAP_BEFORE;
                header.lost = Some(std::mem::take(&mut self.lost));
            }
            if *INVALID_AT.lock().unwrap() == Some(ticks(header.first_sample_time)) {
                header.valid = ChannelMask::from_bits(0);
            }
            let bytes: Arc<[u8]> = block.host_bytes().expect("host bytes").into();
            let relayed = SampleBlock::new_host(header, HOST_MEMORY, bytes, 8).map_err(|error| ModuleError::rejected(format!("gaprelay: {error}")))?;
            if self.out.as_ref().expect("prepared").publish(Arc::new(relayed)) == PublishOutcome::Full {
                return Err(ModuleError::rejected("gaprelay: the link is full"));
            }
        }
        Ok(StepOutcome { progressed })
    }
    fn cleanup(&mut self) {
        self.rx = None;
        self.out = None;
    }
}

fn gap_relay() -> Implementation {
    Implementation { id: "ezsdr.acceptance.test_gap_relay".to_owned(), hash: ContentHash::of_bytes(b"ezsdr.acceptance.test_gap_relay 1.0.0"), make: || Box::new(GapRelay::default()) }
}

/// Puts `GapRelay` between the responder radio's receive port and `detect`.
fn add_gap(c: &mut Carrier) {
    c.spec["graph"]["links"].as_array_mut().unwrap().retain(|link| link["to"]["component"] != "detect");
    let placements = c.profile["placements"]["links"].as_array_mut().unwrap();
    let module = placements.iter().find(|link| link["to"]["component"] == "detect").unwrap()["link"].clone();
    placements.retain(|link| link["to"]["component"] != "detect");
    attach(
        c,
        "gap",
        &gap_relay(),
        json!([{ "name": "rx", "direction": "in", "contract": "ezsdr.stream.cf32" }, { "name": "out", "direction": "out", "contract": "ezsdr.stream.cf32" }]),
        &[],
        &[("b", "rx0", "rx", "drop_oldest", 64)],
    );
    c.spec["graph"]["links"].as_array_mut().unwrap().push(json!({ "from": { "component": "gap", "port": "out" }, "to": { "component": "detect", "port": "rx" }, "policy": "block", "capacity": 64 }));
    c.profile["placements"]["links"].as_array_mut().unwrap().push(json!({ "link": module, "from": { "component": "gap", "port": "out" }, "to": { "component": "detect", "port": "rx" } }));
}

// ---- T1: the detector emits one PDU per detection ----

/// The three PINGs of T1a: classes 0, 1, 0, 4 000 samples apart so that each PONG (5 ms later, 500 or 700 samples) ends before the next begins.
const THREE: [(i64, Ping); 3] = [(10_000, LOW), (14_000, HIGH), (18_000, LOW)];

/// What `header` of the PDU `[class, seq]` at receive sample `sample` of `domain` must be (SC-34).
fn expected_header(domain: ClockDomainId, sample: i64) -> BlockHeader {
    BlockHeader {
        first_sample_time: TimePoint::new(domain, sample),
        len: 2,
        channels: 1,
        direction: Direction::Rx,
        valid: ChannelMask::full(1),
        flags: BlockFlags::NONE,
        lost: None,
        contract: DataContractId::parse(PDU).unwrap(),
    }
}

#[test]
fn sc_34_the_responder_receives_exactly_the_detectors_pdus_in_order() {
    let _guard = guard();
    let temp = rig::TempDir::new("sc-34-order");
    let mut c = carrier(&temp, &THREE, TURNAROUND_NS, "drop_and_flag", false, None);
    add_probe(&mut c, "probe", "block", 16);
    let (executor, log) = recording(implementations());
    let manifest = run(&c, executor);
    clean_stop(&manifest);

    // The probe beside the answering component: exactly three PDUs, in order, each as SC-34 says; the instants are the PINGs' first received samples, in b's receive SampleClock.
    let domain = rx_domain(&manifest);
    let got = probed("probe");
    assert_eq!(got.len(), 3, "{got:#?}");
    for (k, ((class, sample), pdu)) in [(0u8, 10_046), (1, 14_046), (0, 18_046)].into_iter().zip(&got).enumerate() {
        assert_eq!(pdu.header, expected_header(domain, sample), "PDU {k}");
        assert_eq!(pdu.bytes, vec![class, k as u8], "PDU {k}");
        assert_eq!(pdu.carry, DropCarry::default(), "PDU {k}");
    }
    // The answering component received the same three: one burst each, 500, 700 and 500 samples, at the PDU's instant plus the turnaround.
    let answered = bursts(&manifest, "dev_b");
    assert_eq!(answered.iter().map(|b| (b.target.ticks_in(b.target.domain()).unwrap() - TX_AT_T0, b.samples)).collect::<Vec<_>>(), vec![(15_046, 500), (19_046, 700), (23_046, 500)]);
    assert_eq!(submitted(&log).len(), 3, "{:?}", submitted(&log));
}

#[test]
fn v58_12_the_pdu_instants_do_not_depend_on_the_block_lengths() {
    let _guard = guard();
    let pdus = |jitter: bool, name: &str| {
        PDUS.lock().unwrap().clear();
        let temp = rig::TempDir::new(name);
        let mut c = carrier(&temp, &THREE, JITTER_TURNAROUND_NS, "drop_and_flag", jitter, None);
        add_probe(&mut c, "probe", "block", 16);
        let manifest = run(&c, recording(implementations()).0);
        clean_stop(&manifest);
        let blocks = section(&manifest, "dev_b", "ezsdr.radio.mock.stats")["rx_blocks"].clone();
        (probed("probe").into_iter().map(|p| (p.header, p.bytes)).collect::<Vec<_>>(), blocks)
    };
    let (plain, plain_blocks) = pdus(false, "v58-12-pdu-plain");
    let (jittered, jittered_blocks) = pdus(true, "v58-12-pdu-jitter");
    assert_eq!(plain.len(), 3, "{plain:#?}");
    // §58 #12 for a PDU: where the receive blocks were cut moves neither a PDU's instant nor its bytes …
    assert_eq!(plain, jittered);
    // … and the blocks really differed, or the equality proves nothing.
    assert_ne!(plain_blocks, jittered_blocks);
}

// ---- T1c, T1d: the detector's rearm counts delivered quiet samples, across a block boundary and across a gap ----

/// (instant, bytes) of each PDU, and (target, samples) of each PONG burst.
type Pdus = Vec<(i64, Vec<u8>)>;
type Bursts = Vec<(i64, u64)>;

/// A first PING whose last loud sample, 11 995, is four samples before the receive block boundary 12 000 (transmit 10 950: onset 10 996, 1 000 samples), then a second PING at transmit sample `second`
/// (its onset is 46 later), with `GapRelay` in front of the detector when `gap`. Returns the PDUs the probe took as (instant, bytes), the PONG bursts as (target, samples) and the number of Actions the answering component submitted.
fn two_pings(name: &str, second: i64, gap: bool) -> (Pdus, Bursts, usize) {
    PDUS.lock().unwrap().clear();
    let temp = rig::TempDir::new(name);
    let mut c = carrier(&temp, &[(10_950, LOW), (second, LOW)], TURNAROUND_NS, "drop_and_flag", false, None);
    add_probe(&mut c, "probe", "block", 16);
    if gap {
        add_gap(&mut c);
    }
    let (executor, log) = recording(implementations());
    let manifest = run(&c, executor);
    clean_stop(&manifest);
    let pdus = probed("probe").into_iter().map(|p| (ticks(p.header.first_sample_time), p.bytes)).collect();
    let answered = bursts(&manifest, "dev_b").iter().map(|b| (b.target.ticks_in(b.target.domain()).unwrap() - TX_AT_T0, b.samples)).collect();
    (pdus, answered, submitted(&log).len())
}

#[test]
fn sc_34_the_detectors_rearm_survives_a_block_boundary() {
    let _guard = guard();
    // The quiet between the PINGs is the four samples before the boundary and the 50 after it, 54 of the 100 the rearm needs: the second PING is part of the first one's tail, and there is one PDU and one PONG.
    // A detector that re-arms at each block boundary hears the second PING too.
    let (pdus, answered, submissions) = two_pings("sc-34-boundary-short", 12_004, false);
    assert_eq!(pdus, vec![(10_996, vec![0, 0])]);
    assert_eq!((answered, submissions), (vec![(15_996, 500)], 1));
    // The control: 154 quiet samples across the same boundary, and the second PING is heard (so the first result is the rearm, not a PING that never arrived).
    let (pdus, answered, submissions) = two_pings("sc-34-boundary-long", 12_104, false);
    assert_eq!(pdus, vec![(10_996, vec![0, 0]), (12_150, vec![0, 1])]);
    assert_eq!((answered, submissions), (vec![(15_996, 500), (17_150, 500)], 2));
}

#[test]
fn sc_34_the_detector_counts_quiet_in_delivered_samples_across_a_receive_gap() {
    let _guard = guard();
    // `GapRelay` drops the receive block [12 000, 14 000): 2 000 samples, 2 000 µs, are missing between the PINGs. The quiet the detector saw is the four samples before the gap and the 50 after it (the second
    // PING's onset is 14 050): 54 of 100, though 2 054 samples of time passed; the rule is the responder's (`responder.rs`), the delivered samples. A detector that counts elapsed time, or re-arms at a gap, hears
    // the second PING.
    let (pdus, answered, submissions) = two_pings("sc-34-gap-short", 14_004, true);
    assert_eq!(*GAPS.lock().unwrap(), vec![(14_000, 2_000)], "the gap reached the detector");
    assert_eq!(pdus, vec![(10_996, vec![0, 0])]);
    assert_eq!((answered, submissions), (vec![(15_996, 500)], 1));
    // The control: onset 14 150, 154 delivered quiet samples, and the PING after the gap is heard at its own sample.
    GAPS.lock().unwrap().clear();
    let (pdus, answered, submissions) = two_pings("sc-34-gap-long", 14_104, true);
    assert_eq!(*GAPS.lock().unwrap(), vec![(14_000, 2_000)], "the gap reached the detector");
    assert_eq!(pdus, vec![(10_996, vec![0, 0]), (14_150, vec![0, 1])]);
    assert_eq!((answered, submissions), (vec![(15_996, 500), (19_150, 500)], 2));
}

// ---- T4: §58 #9 end to end ----

/// Class 0 then class 1, each PING's later samples on the other side of the class threshold from its first.
const TWO: [(i64, Ping); 2] = [(10_000, LOW_THEN_HIGH), (12_500, HIGH_THEN_LOW)];

fn magnitude((re, im): (f32, f32)) -> f64 {
    (f64::from(re).powi(2) + f64::from(im).powi(2)).sqrt()
}

#[test]
fn v58_09_a_pdu_responder_answers_a_ping_with_a_pong_whose_content_follows_the_pdu() {
    let _guard = guard();
    let temp = rig::TempDir::new("v58-09-pdu");
    let c = carrier(&temp, &TWO, TURNAROUND_NS, "drop_and_flag", false, None);
    let (executor, _) = recording(implementations());
    let manifest = run(&c, executor);
    clean_stop(&manifest);
    assert!(!serde_json::to_string(&manifest.spec.body).unwrap().contains("sim."), "the Spec carries no channel");

    // The decisions, as the responder's radio recorded them: each PONG at the PDU's instant (10 046, 12 546) plus 5 000, on time, not moved; the class-0 PING is answered with the 500-sample PONG and the
    // class-1 PING with the 700-sample one. The PINGs' later samples (from the eleventh) are on the other side of the class threshold, so the class is the onset sample's.
    let answered = bursts(&manifest, "dev_b");
    assert_eq!(answered.iter().map(decision).collect::<Vec<_>>(), vec![(TX_AT_T0 + 15_046, None, None, 500, BurstEnd::Eob), (TX_AT_T0 + 17_546, None, None, 700, BurstEnd::Eob)]);
    assert!(support::delivered_of(&manifest, ezsdr_radio::kinds::TIME_ERROR).is_empty());

    // The pinger hears the class-0 PONG (amplitude 0.5) from 15 092 for 500 samples and the class-1 PONG (amplitude 1.0) from 17 592 for 700, each at −6 dB: two PINGs of different content, two different PONGs.
    let recorded = support::artifact(&manifest, "rec", 0);
    let map = &recorded.continuity;
    assert!(map.len() == 1 && map[0].gaps.is_empty() && map[0].channel_gaps.is_empty(), "the capture has a gap, so an index is not a time: {map:?}");
    let capture = rig::read_capture(recorded, 1).remove(0);
    // The loop below must see the whole second PONG: a capture that ends before it would pass on what it has.
    assert!(capture.len() >= 18_292, "the capture ({} samples) ends before the second PONG's end, sample 18 292", capture.len());
    // The sent amplitudes are codes 16384 (0.5) and 32767 (1.0), D(code) = code * fl32(1/32767) written out here (not taken from `ezsdr_hostmem`); the receive quantization moves each component by at
    // most half a step, h = 0.5 / 32767, so the magnitude by at most sqrt(2) h = 2.16e-5 (2.2e-5 with float slack), and each received component is on the grid (RM-2).
    let scale = f32::from_bits(0x3800_0100);
    let (quiet, loud0, loud1) = (0.0, f64::from(16_384.0f32 * scale) * 10f64.powf(-6.0 / 20.0), f64::from(32_767.0f32 * scale) * 10f64.powf(-6.0 / 20.0));
    for (k, sample) in capture.iter().enumerate() {
        let expected = match k {
            15_092..15_592 => loud0,
            17_592..18_292 => loud1,
            _ => quiet,
        };
        assert!((magnitude(*sample) - expected).abs() < 2.2e-5, "sample {k}: {}", magnitude(*sample));
        for component in [sample.0, sample.1] {
            assert_eq!(component.to_bits(), ((component / scale).round() * scale).to_bits(), "sample {k}: {component} is off the grid");
        }
    }

    // Provenance: both PONGs are Run inputs, and the components' implementation hashes are recorded (KC-45).
    let [(_, pong0), (_, pong1)] = pongs();
    assert!(manifest.inputs.contains(&pong0) && manifest.inputs.contains(&pong1), "{:?}", manifest.inputs);
    assert_eq!(manifest.components.get(&Ident::parse("detect").unwrap()), Some(&pdu_chain::detector_hash()));
    assert_eq!(manifest.components.get(&Ident::parse("answer").unwrap()), Some(&pdu_chain::answer_hash()));
}

/// Three PINGs, classes 0, 0 and 1: the PDUs are `[0, 0]`, `[0, 1]` and `[1, 2]`. A generated PONG is `GENERATED_BASE` samples plus 200 per class.
const GENERATED_PINGS: [(i64, Ping); 3] = [(10_000, LOW), (11_500, LOW), (13_000, HIGH)];
const GENERATED_BASE: usize = 100;

/// The PONG the generating component is specified to make for `[class, seq]`, written out from its description (spec of `pdu_chain::pong_bytes`, not by calling it): `base + 200 * class` samples of one
/// channel, each the little-endian f32 pair (`(256 * class + seq + 1) / 1024`, 0).
fn expected_pong(class: u8, seq: u8, base: usize) -> Vec<u8> {
    let magnitude = (256.0 * f32::from(class) + f32::from(seq) + 1.0) / 1024.0;
    (0..base + 200 * usize::from(class)).flat_map(|_| magnitude.to_le_bytes().into_iter().chain(0.0_f32.to_le_bytes())).collect()
}

/// The Carrier with its component `answer` generating the PONG from the PDU (A1) and the Spec keeping the generated waveforms' hashes (RS-44c).
fn generating_carrier(temp: &rig::TempDir) -> Carrier {
    let mut c = carrier(temp, &GENERATED_PINGS, TURNAROUND_NS, "drop_and_flag", false, None);
    pdu_chain::generate(&mut c.spec, GENERATED_BASE as i64);
    c.spec["policies"] = json!({ "generated_waveforms": "hash" });
    c
}

#[test]
fn v58_09_a_generating_responder_makes_each_pong_from_its_pdu() {
    let _guard = guard();
    let temp = rig::TempDir::new("v58-09-pdu-generated");
    let c = generating_carrier(&temp);
    let (executor, _) = recording(implementations());
    let manifest = run(&c, executor);
    clean_stop(&manifest);
    assert!(support::delivered_of(&manifest, ezsdr_radio::kinds::TIME_ERROR).is_empty());

    // The PDUs are `[class, seq]`: (0, 0), (0, 1), (1, 2). Each PONG is `GENERATED_BASE + 200 * class` samples, of magnitude `(256 * class + seq + 1) / 1024` (the channel rotates the phase), at the PDU's instant plus 5 000.
    let pdus: [(u8, u8, i64); 3] = [(0, 0, 10_000), (0, 1, 11_500), (1, 2, 13_000)];
    let lens: Vec<usize> = pdus.iter().map(|(class, _, _)| GENERATED_BASE + 200 * usize::from(*class)).collect();
    let answered = bursts(&manifest, "dev_b");
    let expected_decisions: Vec<_> = pdus.iter().zip(&lens).map(|((_, _, at), len)| (TX_AT_T0 + at + 5_046, None, None, *len as u64, BurstEnd::Eob)).collect();
    assert_eq!(answered.iter().map(decision).collect::<Vec<_>>(), expected_decisions);

    // The record of what was generated (RS-44c): the length and the hash of each burst's own bytes; the two class-0 PONGs differ because their `seq` does.
    let hashes: Vec<ContentHash> = pdus.iter().map(|(class, seq, _)| ContentHash::of_bytes(&expected_pong(*class, *seq, GENERATED_BASE))).collect();
    assert_ne!(hashes[0], hashes[1], "two PDUs of one class give different content");
    for (i, record) in answered.iter().enumerate() {
        assert_eq!((record.waveform_len, record.waveform_hash.clone()), (Some(lens[i] as u32), Some(hashes[i].clone())), "burst {i}");
    }
    let section = &manifest.generated_waveforms;
    assert_eq!((section.admitted, section.kept.len(), section.not_kept), (3, 0, 3));

    // The pinger hears each PONG at −6 dB, sample by sample, from the PDU it answered: 15 092, 16 592 and 18 092, one PING's offset plus 5 092 each.
    let recorded = support::artifact(&manifest, "rec", 0);
    let map = &recorded.continuity;
    assert!(map.len() == 1 && map[0].gaps.is_empty() && map[0].channel_gaps.is_empty(), "the capture has a gap, so an index is not a time: {map:?}");
    let capture = rig::read_capture(recorded, 1).remove(0);
    assert!(capture.len() >= 18_392, "the capture ({} samples) ends before the last PONG's end, sample 20 392", capture.len());
    let gain = 10f64.powf(-6.0 / 20.0);
    // Each component is quantized once on the way out and once on the way in, half a step of 1 / 32767 per component (the magnitude moves by at most that, twice over): 4e-5 holds both and is far below the 1e-3 between two `seq`s at the gain.
    for (k, sample) in capture.iter().enumerate() {
        let want = pdus
            .iter()
            .zip(&lens)
            .find(|((_, _, at), len)| (*at + 5_092..*at + 5_092 + **len as i64).contains(&(k as i64)))
            .map_or(0.0, |((class, seq, _), _)| (256.0 * f64::from(*class) + f64::from(*seq) + 1.0) / 1024.0);
        assert!((magnitude(*sample) - want * gain).abs() < 4e-5, "sample {k}: {sample:?} for {want}");
    }

    // The component that generated them is the answering component, recorded by its implementation hash (KC-45).
    assert_eq!(manifest.components.get(&Ident::parse("answer").unwrap()), Some(&pdu_chain::answer_hash()));
}

#[test]
fn v58_09_a_generating_responder_reads_the_pdu_s_own_octets() {
    let _guard = guard();
    // `PduSource` publishes `[1, 7]`, `[0, 7]` and `[0, 200]`: the same seq in both classes, and seqs that are not the PDUs' arrival order (a counter local to the answering component would send 0, 1, 2).
    let pdus: [(u8, u8); 3] = [(1, 7), (0, 7), (0, 200)];
    *SOURCE_BYTES.lock().unwrap() = Some(pdus.iter().map(|(class, seq)| vec![*class, *seq]).collect());
    let temp = rig::TempDir::new("v58-09-pdu-octets");
    let source = source();
    let mut c = carrier(&temp, &[(10_000, LOW)], TURNAROUND_NS, "send_asap_and_flag", false, Some(&source));
    pdu_chain::generate(&mut c.spec, GENERATED_BASE as i64);
    c.spec["policies"] = json!({ "generated_waveforms": "hash" });
    let manifest = run(&c, recording(implementations()).0);
    clean_stop(&manifest);
    let answered = bursts(&manifest, "dev_b");
    let got: Vec<_> = answered.iter().map(|r| (r.waveform_len, r.waveform_hash.clone())).collect();
    let want: Vec<_> = pdus.iter().map(|(class, seq)| (Some((GENERATED_BASE + 200 * usize::from(*class)) as u32), Some(ContentHash::of_bytes(&expected_pong(*class, *seq, GENERATED_BASE))))).collect();
    assert_eq!(got, want);
}

#[test]
fn v58_09_a_generating_responder_refuses_a_pdu_that_is_not_class_and_seq() {
    let _guard = guard();
    let source = source();
    for bad in [vec![1], vec![2, 0], vec![0, 0, 0]] {
        *SOURCE_BYTES.lock().unwrap() = Some(vec![bad.clone()]);
        let temp = rig::TempDir::new("v58-09-pdu-malformed");
        let mut c = carrier(&temp, &[(10_000, LOW)], TURNAROUND_NS, "send_asap_and_flag", false, Some(&source));
        pdu_chain::generate(&mut c.spec, GENERATED_BASE as i64);
        let manifest = run(&c, recording(implementations()).0);
        let (stage, reason) = failure(&manifest);
        assert_eq!(stage, Stage::Run, "{bad:?}: {reason}");
        assert!(reason.contains("answer: a PDU is not [class, seq] with class 0 or 1"), "{bad:?}: {reason}");
    }
}

#[test]
fn v58_09_a_generating_responder_refuses_a_base_length_below_one() {
    let _guard = guard();
    let temp = rig::TempDir::new("v58-09-pdu-generated-zero");
    let mut c = carrier(&temp, &GENERATED_PINGS, TURNAROUND_NS, "drop_and_flag", false, None);
    pdu_chain::generate(&mut c.spec, 0);
    let manifest = run(&c, recording(implementations()).0);
    let (_, reason) = failure(&manifest);
    assert!(reason.contains("answer: generate_len must be"), "{reason}");
}

#[test]
fn nx_09_a_simulation_run_of_generated_pdu_pongs_reproduces() {
    let _guard = guard();
    let temp = rig::TempDir::new("nx-09-pdu-generated");
    let once = || {
        let c = generating_carrier(&temp);
        let (executor, log) = recording(implementations());
        let manifest = run(&c, executor);
        clean_stop(&manifest);
        let rows: Vec<_> = bursts(&manifest, "dev_b").iter().map(|r| (decision(r), r.waveform_len, r.waveform_hash.clone())).collect();
        let actions = log.lock().unwrap().clone();
        (rig::determinism_projection(&manifest), rows, manifest.generated_waveforms.clone(), actions)
    };
    let (first, second) = (once(), once());
    assert_eq!(first.1.len(), 3);
    assert_eq!(first, second);
}

#[test]
fn v58_09_a_pdu_pong_short_of_the_lead_is_late_as_with_the_single_component() {
    let _guard = guard();
    // 1 ms turnaround: the target 11 046 is before the device's 14 000, so the PONG is dropped and flagged: the numbers of `v58_09_a_pong_short_of_the_lead_is_late_as_on_hardware`, so the PDU hop took no
    // virtual time (the detector and the answering component run in the instant the block is delivered).
    let temp = rig::TempDir::new("v58-09-pdu-late");
    let c = carrier(&temp, &[(10_000, LOW)], 1_000_000, "drop_and_flag", false, None);
    let manifest = run(&c, recording(implementations()).0);
    clean_stop(&manifest);
    assert!(bursts(&manifest, "dev_b").is_empty());
    let errors: Vec<_> = support::delivered_of(&manifest, ezsdr_radio::kinds::TIME_ERROR).iter().map(|e| e.payload.clone()).collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!((errors[0]["cause"].as_str(), errors[0]["outcome"].as_str()), (Some("late"), Some("drop")));
    assert_eq!(errors[0]["late_by_ns"], json!(2_954_000));
    assert_eq!(errors[0]["target"]["ticks"], json!(TX_AT_T0 + 11_046));
}

#[test]
fn nx_09_a_simulation_pdu_chain_run_reproduces() {
    let _guard = guard();
    // The profile records the capture directory, so both Runs share it.
    let temp = rig::TempDir::new("nx-09-pdu");
    let once = || {
        PDUS.lock().unwrap().clear();
        let mut c = carrier(&temp, &TWO, TURNAROUND_NS, "drop_and_flag", false, None);
        let (executor, log) = recording(implementations());
        add_probe(&mut c, "probe", "block", 16);
        let manifest = run(&c, executor);
        clean_stop(&manifest);
        let actions = log.lock().unwrap().clone();
        (rig::determinism_projection(&manifest), all_probed(), actions)
    };
    let (first, first_probed, first_log) = once();
    let (second, second_probed, second_log) = once();
    assert_eq!(first, second);
    assert_eq!(first_probed, second_probed);
    // The recording Executor's whole Action log, ids and order: a component that iterates a HashMap or reads a clock cannot hide in a projection that leaves the ids out.
    assert_eq!(first_log, second_log);
    // Exactly one PDU and one PONG per PING: a detector that re-fires or an answering component that replies to a PDU twice fails here even though the two Runs agree.
    assert_eq!(first_probed.len(), 2, "{first_probed:#?}");
    let texts: Vec<_> = first_log.iter().filter_map(|(seen, _)| if let Seen::Submitted(Some(_), text) = seen { Some(text.as_str()) } else { None }).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts.iter().all(|text| text.starts_with("tx b/tx/s0 ")), "{texts:?}");
}

// ---- T3: a drop link under PDUs, and an answering component under unordered instants ----

#[test]
fn sc_20_a_pdu_link_drop_is_counted_end_to_end() {
    let _guard = guard();
    // Two PINGs 1 100 samples apart: their onsets, 10 046 and 11 146, are in one 2 000-sample block, so the detector publishes both PDUs in one step. A second consumer on a capacity-1 `drop_oldest` link
    // loses the first; the answering component, on its `block` link of capacity 16, gets both.
    let temp = rig::TempDir::new("sc-20-pdu-drop");
    let mut c = carrier(&temp, &[(10_000, LOW), (11_100, LOW)], TURNAROUND_NS, "drop_and_flag", false, None);
    add_probe(&mut c, "probe_all", "block", 16);
    add_probe(&mut c, "probe_drop", "drop_oldest", 1);
    let (executor, log) = recording(implementations());
    let manifest = run(&c, executor);
    clean_stop(&manifest);

    let all = probed("probe_all");
    assert_eq!(all.iter().map(|p| (ticks(p.header.first_sample_time), p.bytes.clone())).collect::<Vec<_>>(), vec![(10_046, vec![0, 0]), (11_146, vec![0, 1])]);
    // The answering component replied to both PINGs, on time, and no gap or time error was delivered.
    assert_eq!(submitted(&log).len(), 2, "{:?}", submitted(&log));
    assert_eq!(bursts(&manifest, "dev_b").iter().map(decision).collect::<Vec<_>>(), vec![(TX_AT_T0 + 15_046, None, None, 500, BurstEnd::Eob), (TX_AT_T0 + 16_146, None, None, 500, BurstEnd::Eob)]);
    for kind in [ezsdr_radio::kinds::TIME_ERROR, ezsdr_radio::kinds::RX_OVERFLOW] {
        assert!(support::delivered_of(&manifest, kind).is_empty(), "{kind} was delivered");
    }
    // The lossy probe got only the second PDU, with the drop attributed as one block and no sample gap. (Both onsets are in one receive block, or the first PDU would have been consumed before the second
    // came and the probe would hold both.)
    let kept = probed("probe_drop");
    assert_eq!(kept.len(), 1, "{kept:#?}");
    assert_eq!((kept[0].header.first_sample_time, kept[0].bytes.clone()), (all[1].header.first_sample_time, vec![0, 1]));
    assert_eq!(kept[0].carry, DropCarry { flags: BlockFlags::NONE, lost: None, blocks: 1 });
    // The Manifest counts one drop on the probe's link and none on the answering component's or the probe_all's.
    let plan = manifest.plan.as_ref().unwrap();
    assert_eq!(plan.links.len(), manifest.links.len());
    let drops = |to: &str| {
        let at: Vec<usize> = plan.links.iter().enumerate().filter(|(_, link)| link.to.component.as_str() == to).map(|(k, _)| k).collect();
        assert_eq!(at.len(), 1, "one link into {to}");
        manifest.links[at[0]].drops
    };
    assert_eq!((drops("probe_drop"), drops("probe_all"), drops("answer")), (Some(1), Some(0), Some(0)));
}

#[test]
fn sc_34_the_responder_takes_pdus_at_equal_backward_and_overlapping_instants() {
    let _guard = guard();
    // `PduSource` replaces the detector and publishes SCRIPT in one step: [class 0, 8 octets] at F + 1 000, [1, 1] at F + 1 001, [0, 8] at F + 1 001, [1, 1] at F + 999, [1, 8] at F + 60 000 (an overlap if a PDU
    // were a span of its octets, an equal instant, a backward step and a far one). The answering component proposes one PONG per PDU, in link order, none lost, merged, reordered or turned into a gap; what the radio then
    // does with bookings that overlap each other is its timeline's rule and is not asserted.
    let temp = rig::TempDir::new("sc-34-unordered");
    let source = source();
    let c = carrier(&temp, &[(10_000, LOW)], TURNAROUND_NS, "send_asap_and_flag", false, Some(&source));
    let (executor, log) = recording(implementations());
    let manifest = run(&c, executor);
    clean_stop(&manifest);
    let f = ticks(SOURCE_FIRST.lock().unwrap().expect("the source took a receive block"));
    let expected: Vec<String> = [(500, 6_000), (700, 6_001), (500, 6_001), (700, 5_999), (700, 65_000)].iter().map(|(len, at)| format!("tx b/tx/s0 {len}smp @{}", f + at)).collect();
    assert_eq!(submitted(&log), expected);
}

#[test]
fn sc_20a_a_full_pdu_link_fails_the_detector_loudly() {
    let _guard = guard();
    // The detector publishes two PDUs in one step (T3b's offsets) to a `block` link of capacity 1: the second is `Full` (SC-20a), and the detector fails its step instead of dropping it.
    let temp = rig::TempDir::new("sc-20a-full");
    let mut c = carrier(&temp, &[(10_000, LOW), (11_100, LOW)], TURNAROUND_NS, "drop_and_flag", false, None);
    let link = c.spec["graph"]["links"].as_array_mut().unwrap().iter_mut().find(|link| link["to"]["component"] == "answer").unwrap();
    link["capacity"] = json!(1);
    let (executor, log) = recording(implementations());
    let manifest = run(&c, executor);
    let (stage, reason) = failure(&manifest);
    assert_eq!(stage, Stage::Run, "{reason}");
    assert!(reason.starts_with("KC-30: ") && reason.contains("detector: the PDU link is full (SC-20a)"), "{reason}");
    // Nothing was dropped silently: the answering component replied to at most the PDU that fitted, and not the one the detector could not publish.
    assert!(submitted(&log).len() <= 1, "{:?}", submitted(&log));
}

// ---- T2b and T7b: a producer defect, and what the Run sees ----

#[test]
fn sc_33_a_component_that_builds_a_refused_pdu_fails_the_run() {
    let _guard = guard();
    // A component beside the detector tries to build a PDU at its first block. `ok` is the control: a valid PDU builds and the Run stops cleanly, so a Run that fails for another reason cannot pass the
    // others. A gap flag (SC-33), a zero length and an empty byte slice for a length of 1 (SC-10, SC-10a) each fail the component's step with the constructor's error.
    let run_with = |kind: &str| {
        let temp = rig::TempDir::new("sc-33-defect");
        let mut c = carrier(&temp, &[(10_000, LOW)], TURNAROUND_NS, "drop_and_flag", false, None);
        attach(
            &mut c,
            "defect",
            &defect(),
            json!([{ "name": "rx", "direction": "in", "contract": "ezsdr.stream.cf32" }]),
            &[(DEFECT_KIND, json!(kind), None)],
            &[("b", "rx0", "rx", "drop_oldest", 64)],
        );
        run(&c, recording(implementations()).0)
    };
    clean_stop(&run_with("ok"));
    for (kind, clause) in [("gap_before", "SC-33"), ("zero_len", "len must be at least 1"), ("empty_bytes", "buffer.len_bytes is smaller")] {
        let manifest = run_with(kind);
        let (stage, reason) = failure(&manifest);
        assert_eq!(stage, Stage::Run, "{kind}: {reason}");
        assert!(reason.starts_with("KC-30: ") && reason.contains("pdudefect: invalid block") && reason.contains(clause), "{kind}: {reason}");
    }
}

#[test]
fn sc_34_the_detector_fails_its_step_on_a_block_whose_channel_0_is_not_valid() {
    let _guard = guard();
    // `GapRelay` republishes the block at receive sample 16 000, after the only PING's PDU, with no channel valid. The detector reads channel 0 only, so it refuses the block rather than read samples a Provider
    // marked invalid: the Run fails in the detector. (The control is `v58_09`'s Run, whose blocks are all valid.)
    let temp = rig::TempDir::new("sc-34-invalid-channel");
    let mut c = carrier(&temp, &[(10_000, LOW)], TURNAROUND_NS, "drop_and_flag", false, None);
    add_gap(&mut c);
    *INVALID_AT.lock().unwrap() = Some(16_000);
    let manifest = run(&c, recording(implementations()).0);
    let (stage, reason) = failure(&manifest);
    assert_eq!(stage, Stage::Run, "{reason}");
    assert!(reason.starts_with("KC-30: ") && reason.contains("detector: channel 0 of a block is not valid"), "{reason}");
}
