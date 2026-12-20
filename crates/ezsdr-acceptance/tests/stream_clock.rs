//! Phase 10 stage D2 (spec 01 TM-13f, spec 02 SC-13): a component's output SampleClock and what a gate or a decimator reports of the samples it left out or lost. The reference producers are
//! `ezsdr_acceptance::stream_clock`'s: a scripted source in a clock of its own, a gate, a decimator and a tap. A Run is the Mini Reactive Radio's carrier without its PING: the MockRadio's receive
//! stream is only the trigger (one script step per receive block), the source's blocks are the stream, and the capture Sinks record what the producer publishes.
//!
//! The process-wide logs (`TAPPED`, `SUBMITTED`) make every test hold `trace_lock()`.

mod observe;
mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ezsdr_acceptance::stream_clock::{self, GapAccumulator, SUBMITTED, TAPPED, Tapped, decide};
use ezsdr_acceptance::{experiments, rig};
use ezsdr_kernel::contract::{DataContractId, PortRef};
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::manifest::{ArtifactRef, Manifest};
use ezsdr_kernel::run::{StopCause, Termination};
use ezsdr_kernel::spec::Ident;
use ezsdr_kernel::stream::{BlockFlags, BlockHeader, BufferRef, ChannelMask, ContinuityBuilder, ContinuityMap, DataLink, Direction, DropCarry, Gap, GapCause, PublishOutcome, SampleBlock};
use ezsdr_kernel::time::{ClockRegistry, TimePoint};
use observe::*;
use serde_json::{Value as Json, json};
use support::{T0, finish_at, root};

/// The source's clock starts here, a root tick past every instant of the Run's first milliseconds, at ratio 3 root ticks per sample.
const ORIGIN: i64 = 5_000_000_000;
/// The Run ends after the script's last step: one script step per 2 ms receive block.
const END: i64 = T0 + 40_000_000;

// ---- the carrier ----

/// Where the scripted source stands.
#[derive(Clone, Copy, PartialEq)]
enum Feed {
    /// The source is between the radio and the producer: the radio only triggers it.
    Via,
    /// The radio feeds the producer itself; the source, triggered by the radio, only submits Actions and has no output.
    Beside,
}

/// One Run: the scripted source, the producer, a tap and the capture Sinks.
struct Shape {
    /// The source's script, a JSON array of steps (`stream_clock.rs`).
    script: Json,
    /// `gate` or `decimator`.
    producer: &'static str,
    /// The producer's parameters (`stream_clock::params`).
    params: Vec<(&'static str, Json)>,
    /// The policy and capacity of the source-to-producer link.
    link: (&'static str, u32),
    /// The capture Sinks: the output's id and its `sink.capture_samples`, if any.
    sinks: Vec<(&'static str, Option<i64>)>,
    /// How the radio's receive stream reaches the producer.
    feed: Feed,
    /// A component standing in the producer's place (same ports), if any.
    custom: Option<ezsdr_exec_native::Implementation>,
}

impl Shape {
    fn new(script: Json, producer: &'static str, params: Vec<(&'static str, Json)>) -> Shape {
        Shape { script, producer, params, link: ("block", 64), sinks: vec![("own", Some(100_000))], feed: Feed::Via, custom: None }
    }
}

/// The Spec and the BindingProfile of `shape`: the receive stream of `radio` triggers `src`, which feeds `prod`, which feeds a tap and every Sink.
fn carrier(temp: &rig::TempDir, shape: &Shape) -> (Json, Json) {
    let mut spec = experiments::receive(1, 1.0e6, 1.0e9, None);
    let producer = shape.custom.clone().unwrap_or_else(|| if shape.producer == "gate" { stream_clock::gate() } else { stream_clock::decimator() });
    let ports = |ins: &[&str], outs: &[&str]| -> Json {
        let port = |name: &&str, direction: &str| json!({ "name": name, "direction": direction, "contract": "ezsdr.stream.cf32" });
        Json::Array(ins.iter().map(|n| port(n, "in")).chain(outs.iter().map(|n| port(n, "out"))).collect())
    };
    let mut profile = rig::spec_profile("x3xx", json!({ "id": "mock" }), &temp.0, json!({}));
    let recorder = profile["bindings"]["rec"].clone();
    profile["bindings"].as_object_mut().unwrap().remove("rec");
    let mut components = serde_json::Map::new();
    let mut add = |id: &str, implementation: &ezsdr_exec_native::Implementation, ports: Json, params: &[(&str, Json, Option<&str>)]| {
        let mut component = component_json(id, implementation, params);
        component["ports"] = ports;
        component["kind"] = json!("processor");
        components.insert(id.to_owned(), component);
    };
    let outs: &[&str] = if shape.feed == Feed::Via { &["out"] } else { &[] };
    add("src", &stream_clock::source(), ports(&["rx"], outs), &[(stream_clock::params::SCRIPT, json!(shape.script.to_string()), None)]);
    let producer_params: Vec<(&str, Json, Option<&str>)> = shape.params.iter().map(|(k, v)| (*k, v.clone(), None)).collect();
    add("prod", &producer, ports(&["rx"], &["out"]), &producer_params);
    add("tap", &stream_clock::tap(), ports(&["in"], &[]), &[]);
    let link = |from: (&str, &str), to: (&str, &str), policy: &str, capacity: u32| json!({ "from": { "component": from.0, "port": from.1 }, "to": { "component": to.0, "port": to.1 }, "policy": policy, "capacity": capacity });
    let mut links = vec![link(("prod", "out"), ("tap", "in"), "block", 64)];
    let module = profile["placements"]["links"][0]["link"].clone();
    let place = |from: (&str, &str), to: (&str, &str)| json!({ "link": module, "from": { "component": from.0, "port": from.1 }, "to": { "component": to.0, "port": to.1 } });
    let mut placed = vec![place(("prod", "out"), ("tap", "in"))];
    links.push(link(("radio", "rx0"), ("src", "rx"), "drop_oldest", 64));
    placed.push(place(("radio", "rx0"), ("src", "rx")));
    if shape.feed == Feed::Via {
        links.push(link(("src", "out"), ("prod", "rx"), shape.link.0, shape.link.1));
        placed.push(place(("src", "out"), ("prod", "rx")));
    } else {
        links.push(link(("radio", "rx0"), ("prod", "rx"), shape.link.0, shape.link.1));
        placed.push(place(("radio", "rx0"), ("prod", "rx")));
    }
    spec["graph"] = json!({ "components": components, "links": links });
    let mut outputs = Vec::new();
    for (id, samples) in &shape.sinks {
        let mut binding = recorder.clone();
        binding["selector"]["dir"] = json!(temp.0.join(id).to_string_lossy().to_string());
        profile["bindings"][id] = binding;
        outputs.push(json!({
            "id": id, "kind": "sink.capture", "params": samples.map_or(json!({}), |n| json!({ "sink.capture_samples": n })),
            "feed": { "port": { "component": "prod", "port": "out" }, "policy": "drop_oldest", "capacity": 64 }
        }));
        placed.push(place(("prod", "out"), (id, "in")));
    }
    spec["outputs"] = Json::Array(outputs);
    profile["bindings"]["exec"] = json!({ "module": { "id": "ezsdr.exec.native", "version": { "major": 1, "minor": 0, "patch": 0 } }, "selector": {} });
    let island: Vec<Json> = ["src", "prod", "tap"].into_iter().map(|id| json!({ "component": id, "memory_domain": { "node": 0, "local": 0 } })).collect();
    profile["placements"] = json!({ "islands": [{ "id": { "node": 0, "local": 0 }, "executor": "exec", "components": island }], "links": placed });
    (spec, profile)
}

/// Runs the carrier to `END` and returns the Manifest.
fn run(c: &(Json, Json)) -> Manifest {
    let assembly = rig::assemble(&c.1, BTreeMap::new());
    let run = ezsdr_kernel::coordinator::start_spec_run(&c.0, &c.1, assembly).expect("Spec Run starts");
    let clock = root(&run);
    finish_at(run, clock, END)
}

/// The capture directories of the Runs of the test that holds the guard: a capture is read after its Run, so its directory outlives `go`.
static KEEP: Mutex<Vec<rig::TempDir>> = Mutex::new(Vec::new());

/// Holds `trace_lock()` for the whole test and removes the capture directories it kept when the test ends.
struct Held(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl Drop for Held {
    fn drop(&mut self) {
        KEEP.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

fn guard() -> Held {
    let guard = trace_lock();
    TAPPED.lock().unwrap().clear();
    SUBMITTED.lock().unwrap().clear();
    Held(guard)
}

fn clean_stop(manifest: &Manifest) {
    assert_eq!(manifest.termination.reason, Termination::Stopped { cause: StopCause::Client {} }, "{:?}", manifest.termination);
    assert!(manifest.termination.also.is_empty(), "{:?}", manifest.termination.also);
    assert!(manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination.cleanup_failures);
}

fn tapped() -> Vec<Tapped> {
    TAPPED.lock().unwrap().clone()
}

/// The port clocks of `component`'s `out` port, in registration order.
fn port_records(manifest: &Manifest, component: &str) -> Vec<ezsdr_kernel::time::SampleClockRecord> {
    manifest.clocks.sample_clocks.iter().filter(|record| record.port().is_some_and(|p| p.component.as_str() == component && p.port.as_str() == "out")).cloned().collect()
}

fn ticks(t: TimePoint) -> i64 {
    t.ticks_in(t.domain()).unwrap()
}

fn artifact(manifest: &Manifest, output: &str) -> ArtifactRef {
    support::artifact(manifest, output, 0).clone()
}

/// A gap as `(start, len, lost, cause, link_dropped)`.
type GapRow = (i64, u64, Option<u64>, GapCause, u32);

fn gap_of(gap: &Gap) -> GapRow {
    (ticks(gap.start), gap.len, gap.lost, gap.cause, gap.link_dropped)
}

/// The capture's samples, as the values `i` the scripted source gave them.
fn values(artifact: &ArtifactRef) -> Vec<f32> {
    rig::read_capture(artifact, 1).remove(0).into_iter().map(|(re, _)| re).collect()
}

fn block(first: i64, len: i64) -> Json {
    json!({ "op": "block", "first": first, "len": len })
}

fn block_with(first: i64, len: i64, flags: &[&str], lost: Option<u64>) -> Json {
    json!({ "op": "block", "first": first, "len": len, "flags": flags, "lost": lost })
}

fn clock(origin: i64, num: u64) -> Json {
    json!({ "op": "clock", "origin": origin, "ratio": [num, 1] })
}

// ---- F22: a component-fed capture, a component-submitted request, Component::stop at the Run's end ----

#[test]
fn sc_13_f22_a_component_output_feeds_two_sinks_and_a_component_submits_a_timed_request() {
    let _guard = guard();
    let temp = rig::TempDir::new("f22");
    let script = json!([[clock(ORIGIN, 3), json!({ "op": "capture", "output": "timed", "samples": 30, "at": ORIGIN })], [block(0, 100)], [block(100, 100)]]);
    let mut shape = Shape::new(script, "gate", vec![]);
    shape.sinks = vec![("timed", None), ("own", Some(40))];
    let manifest = run(&carrier(&temp, &shape));
    clean_stop(&manifest);
    assert_eq!(SUBMITTED.lock().unwrap().clone(), vec![stream_clock::Submitted { output: "timed".into(), samples: 30, at: ORIGIN }]);
    // The request at the origin starts at output sample 0; the own capture takes the first 40 samples.
    assert_eq!(values(&artifact(&manifest, "timed")), (0..30).map(|i| i as f32).collect::<Vec<_>>());
    assert_eq!(values(&artifact(&manifest, "own")), (0..40).map(|i| i as f32).collect::<Vec<_>>());
    // The producer's clock is a port clock beside the radio's stream clock, and is ended when the Run ends (TM-13f at `Component::stop`).
    let records = port_records(&manifest, "prod");
    assert_eq!(records.len(), 1, "{:?}", manifest.clocks.sample_clocks);
    assert!(records[0].ended_at.is_some(), "{:?}", records[0]);
    assert_eq!(tapped().len(), 2);
    // The scripted source's own clock is ended at its stop too: no clock is left running after the Run.
    assert!(port_records(&manifest, "src").iter().all(|r| r.ended_at.is_some()), "{:?}", manifest.clocks.sample_clocks);
    // A closed window that is inverted is refused when the producer prepares.
    let temp = rig::TempDir::new("inverted");
    let manifest = run(&carrier(&temp, &Shape::new(json!([[clock(ORIGIN, 3)]]), "gate", closed(400, 100))));
    let Termination::Failed { reason, .. } = &manifest.termination.reason else { panic!("the Run did not fail: {:?}", manifest.termination.reason) };
    assert!(reason.contains("inverted"), "{reason}");
}

// ---- helpers of the cases below ----

const G: BlockFlags = BlockFlags::GAP_BEFORE;
const R: BlockFlags = BlockFlags::RESTARTED;
const OM: BlockFlags = BlockFlags::OMITTED;

/// A producer's parameters: the closed span of an input clock.
fn closed(from: i64, to: i64) -> Vec<(&'static str, Json)> {
    vec![(stream_clock::params::CLOSED_FROM, json!(from)), (stream_clock::params::CLOSED_TO, json!(to))]
}

/// Runs `steps` (one per receive block) through `producer` and returns the Manifest and what the tap saw.
fn go(steps: Vec<Vec<Json>>, producer: &'static str, params: Vec<(&'static str, Json)>, link: (&'static str, u32)) -> (Manifest, Vec<Tapped>) {
    TAPPED.lock().unwrap().clear();
    let temp = rig::TempDir::new("stream-clock");
    let mut shape = Shape::new(Json::Array(steps.into_iter().map(Json::Array).collect()), producer, params);
    shape.link = link;
    let manifest = run(&carrier(&temp, &shape));
    clean_stop(&manifest);
    KEEP.lock().unwrap().push(temp);
    (manifest, tapped())
}

/// What the tap saw as `(first sample, len, flags, lost)`.
fn heads(tapped: &[Tapped]) -> Vec<(i64, u32, BlockFlags, Option<u64>)> {
    tapped.iter().map(|t| (ticks(t.header.first_sample_time), t.header.len, t.header.flags, t.header.lost)).collect()
}

/// The `own` capture's continuity maps, as `(first, end, gaps)`.
fn maps(manifest: &Manifest) -> Vec<(i64, i64, Vec<GapRow>)> {
    artifact(manifest, "own").continuity.iter().map(|m| (ticks(m.first), ticks(m.end), m.gaps.iter().map(gap_of).collect())).collect()
}

fn header(first: i64, len: u32, flags: BlockFlags, lost: Option<u64>) -> BlockHeader {
    BlockHeader {
        first_sample_time: TimePoint::new(ClockDomainId::local(9), first),
        len,
        channels: 1,
        direction: Direction::Rx,
        valid: ChannelMask::full(1),
        flags,
        lost,
        contract: DataContractId::parse("ezsdr.stream.cf32").unwrap(),
    }
}

// ---- T3e ----

/// A is `[0, 100)`, the gate's closed span `[100, 400)`, the reopening block `[400, 500)`.
fn gate_case(steps: Vec<Vec<Json>>, link: (&'static str, u32)) -> (Manifest, Vec<Tapped>) {
    go(steps, "gate", closed(100, 400), link)
}

fn reopening(tapped: &[Tapped]) -> (i64, u32, BlockFlags, Option<u64>) {
    *heads(tapped).last().expect("the gate published")
}

/// The squelch (`example_server`'s component) between the scripted source and the tap: a sample's power is `i²`, so with the threshold 22 500 a block passes when it holds a sample above 150.
fn squelch_case(steps: Vec<Vec<Json>>) -> Vec<Tapped> {
    TAPPED.lock().unwrap().clear();
    let temp = rig::TempDir::new("stream-clock-squelch");
    let mut shape = Shape::new(Json::Array(steps.into_iter().map(Json::Array).collect()), "gate", vec![(ezsdr_acceptance::squelch::THRESHOLD, json!(22_500))]);
    shape.link = ("drop_oldest", 1);
    shape.custom = Some(ezsdr_acceptance::squelch::implementation());
    shape.sinks = Vec::new();
    let (spec, profile) = carrier(&temp, &shape);
    let mut assembly = rig::assemble(&profile, BTreeMap::new());
    let mut implementations = stream_clock::implementations();
    implementations.push(ezsdr_acceptance::squelch::implementation());
    assembly.executors.insert(Ident::parse("exec").unwrap(), recording(implementations).0);
    let run = ezsdr_kernel::coordinator::start_spec_run(&spec, &profile, assembly).expect("Spec Run starts");
    let clock = root(&run);
    clean_stop(&finish_at(run, clock, END));
    KEEP.lock().unwrap().push(temp);
    tapped()
}

#[test]
fn sc_13_the_squelch_reports_the_loss_its_input_carries_never_an_omission() {
    // SC-31 through `Squelch::step`: the carry of the dropped blocks reaches the output block. The link keeps one block, so two blocks published in one step leave the first one's loss in the carry.
    let _guard = guard();
    let start = vec![clock(ORIGIN, 3), block(0, 100)];
    // A quiet block `RESTARTED` is dropped by the loud one behind it: the carry says `RESTARTED`, the loud block's own header is plain.
    let tap = squelch_case(vec![start.clone(), vec![block_with(110, 40, &["gap", "restarted"], Some(10)), block(150, 250)]]);
    assert_eq!(heads(&tap), vec![(150, 250, G | R, Some(150))], "{tap:#?}");
    // A plain quiet block dropped the same way: the output reports loss, not `OMITTED`.
    let tap = squelch_case(vec![start, vec![block(100, 40), block(140, 260)]]);
    assert_eq!(tap.len(), 1, "{tap:#?}");
    assert!(tap[0].header.flags.contains(G) && !tap[0].header.flags.contains(OM), "{tap:#?}");
}

#[test]
fn sc_13_a_gate_closed_across_input_loss_reports_the_loss() {
    let _guard = guard();
    let start = vec![clock(ORIGIN, 3), block(0, 100)];
    // T3e-1: a restart inside the closed span. The reopening block says `RESTARTED` and the whole jump, not `OMITTED`, and not the input's own `lost`.
    let (manifest, tap) = gate_case(vec![start.clone(), vec![block_with(150, 100, &["gap", "restarted"], Some(50))], vec![block(250, 150)], vec![block(400, 100)]], ("block", 64));
    assert_eq!(reopening(&tap), (400, 100, G | R, Some(300)), "{tap:#?}");
    assert_eq!(maps(&manifest), vec![(0, 500, vec![(100, 300, Some(300), GapCause::OverflowRestart {}, 0)])]);
    // The restart before the closed span: the gate is open, the block passes with its own `lost` and no `OMITTED`; after the span reopens, the same.
    let (_, tap) = gate_case(vec![vec![clock(ORIGIN, 3), block(0, 50)], vec![block_with(60, 40, &["gap", "restarted"], Some(10))]], ("block", 64));
    assert_eq!(heads(&tap), vec![(0, 50, BlockFlags::NONE, None), (60, 40, G | R, Some(10))]);
    let (_, tap) = gate_case(vec![start.clone(), vec![block(100, 300)], vec![block(400, 50)], vec![block_with(460, 40, &["gap", "restarted"], Some(10))]], ("block", 64));
    assert_eq!(heads(&tap), vec![(0, 100, BlockFlags::NONE, None), (400, 50, G | OM, Some(300)), (460, 40, G | R, Some(10))]);
    // T3e-2: the reopening block arrives with the carry of two dropped blocks, one of them `RESTARTED`. Its own header is plain: only the carry says `RESTARTED`.
    let (manifest, tap) = gate_case(vec![start.clone(), vec![block_with(110, 40, &["gap", "restarted"], Some(10)), block(150, 250), block(400, 100)]], ("drop_oldest", 1));
    assert_eq!(tap.last().unwrap().header.flags, G | R, "{tap:#?}");
    assert_eq!(reopening(&tap), (400, 100, G | R, Some(300)));
    assert_eq!(maps(&manifest), vec![(0, 500, vec![(100, 300, Some(300), GapCause::OverflowRestart {}, 0)])]);
    // T3e-3: the carry is on a block the gate discards (inside the closed span); the later blocks arrive with empty carries.
    let (manifest, tap) = gate_case(vec![start.clone(), vec![block_with(110, 40, &["gap", "restarted"], Some(10)), block(150, 150)], vec![block(300, 100)], vec![block(400, 100)]], ("drop_oldest", 1));
    assert_eq!(reopening(&tap), (400, 100, G | R, Some(300)), "{tap:#?}");
    assert_eq!(maps(&manifest), vec![(0, 500, vec![(100, 300, Some(300), GapCause::OverflowRestart {}, 0)])]);
    // T3e-4: a plain `GAP_BEFORE` with no qualifier and no carry, a flagged jump of 40 inside the closed span.
    let (manifest, tap) = gate_case(vec![start.clone(), vec![block(100, 160), block_with(300, 100, &["gap"], Some(40)), block(400, 100)]], ("block", 64));
    assert_eq!(reopening(&tap), (400, 100, G, Some(300)));
    assert_eq!(maps(&manifest), vec![(0, 500, vec![(100, 300, Some(300), GapCause::Stream {}, 0)])]);
    // The control: clean input across the closed span is an omission, end to end.
    let (manifest, tap) = gate_case(vec![start, vec![block(100, 300)], vec![block(400, 100)]], ("block", 64));
    assert_eq!(reopening(&tap), (400, 100, G | OM, Some(300)));
    assert_eq!(maps(&manifest), vec![(0, 500, vec![(100, 300, Some(300), GapCause::Omitted {}, 0)])]);
}

#[test]
fn sc_13_the_gate_tells_each_kind_of_input_loss_from_an_omission() {
    // Each loss check alone, through the gate's pure decision (T3e-5); `expected` is the input sample the block should start at (0, the origin, for a clock's first block).
    let seen = |h: BlockHeader, carry: DropCarry, expected: i64| decide(&h, &carry, expected);
    let one = DropCarry { flags: BlockFlags::NONE, lost: None, blocks: 1 };
    let none = DropCarry::default();
    // (1) check (c) alone: a contiguous block with a non-empty carry.
    let s = seen(header(100, 10, BlockFlags::NONE, None), one, 100);
    assert!(s.carry && !s.gap && !s.jump && !s.omission && s.loss(), "{s:?}");
    // (2) check (g) alone: a flagged jump with no qualifier.
    let s = seen(header(150, 10, G, Some(50)), none, 100);
    assert!(s.gap && !s.carry && !s.jump && !s.omission && s.loss(), "{s:?}");
    // (3) check (j) alone: an unflagged jump.
    let s = seen(header(150, 10, BlockFlags::NONE, None), none, 100);
    assert!(s.jump && !s.carry && !s.gap && !s.omission && s.loss(), "{s:?}");
    // (4) an upstream omission.
    let s = seen(header(150, 10, G | OM, Some(50)), none, 100);
    assert!(s.omission && !s.loss() && s.qualifiers.is_empty(), "{s:?}");
    // (5) the same with `lost` below the jump, absent, beside a qualifier, and with a carry: each is loss.
    for (h, carry) in [
        (header(150, 10, G | OM, Some(49)), none),
        (header(150, 10, G | OM, None), none),
        (header(150, 10, G | OM, Some(51)), none),
        (header(150, 10, G | OM | R, Some(50)), none),
        (header(150, 10, G | OM, Some(50)), one),
    ] {
        let s = seen(h.clone(), carry, 100);
        assert!(!s.omission && s.loss(), "{h:?} {carry:?} {s:?}");
    }
    // (5b) a first block at 40 (expected 0): `lost` 10 leaves 30 samples unaccounted, which is loss; `lost` 40 with `OMITTED` is an omission.
    let s = seen(header(40, 10, G | OM, Some(10)), none, 0);
    assert!(!s.omission && s.gap && s.loss(), "{s:?}");
    let s = seen(header(40, 10, G | OM, Some(40)), none, 0);
    assert!(s.omission && !s.loss(), "{s:?}");
    // (6) clean contiguous input: neither loss nor omission.
    let s = seen(header(100, 10, BlockFlags::NONE, None), none, 100);
    assert!(!s.loss() && !s.omission && s.qualifiers.is_empty(), "{s:?}");
    // What the accumulator reports of each: loss dominates an omission.
    let mut acc = GapAccumulator::default();
    acc.omit();
    assert_eq!(acc.header_fields(300, false), (G | OM, Some(300)));
    acc.add(&seen(header(150, 10, BlockFlags::NONE, None), none, 100));
    assert_eq!(acc.header_fields(300, false), (G, Some(300)));
    // A first block with loss and no jump is `GAP_BEFORE` with no `lost`; the same with no loss is plain.
    assert_eq!(acc.header_fields(0, true), (G, None));
    assert_eq!(acc.header_fields(0, false), (BlockFlags::NONE, None));
}

// ---- T5e ----

/// The continuity map a builder derives from `tapped`'s headers (a lossless path, as the gate's link to the tap is).
fn map_of(tapped: &[Tapped]) -> ContinuityMap {
    let mut builder = ContinuityBuilder::new(tapped[0].header.first_sample_time.domain(), 1, true);
    for t in tapped {
        builder.push(&t.header, t.carry).unwrap();
    }
    builder.finish(DropCarry::default())
}

#[test]
fn sc_13_a_gate_opening_at_k_gives_the_first_block_its_gap() {
    let _guard = guard();
    // The source's clock: origin `ORIGIN`, 3 root ticks per sample. The gate is closed for input samples 0..40; the source submits a timed request at its origin, so `timed` starts there, while
    // `own` (a capture queued at prepare) starts at the first delivered sample and records no leading gap (HD-10).
    let temp = rig::TempDir::new("t5e");
    let script = json!([[clock(ORIGIN, 3), json!({ "op": "capture", "output": "timed", "samples": 60, "at": ORIGIN }), block(0, 100)], [block(100, 100)]]);
    let mut shape = Shape::new(script, "gate", closed(0, 40));
    shape.sinks = vec![("timed", None), ("own", Some(50))];
    let manifest = run(&carrier(&temp, &shape));
    clean_stop(&manifest);
    let tap = tapped();
    let out = tap[0].header.first_sample_time.domain();
    // In output-clock ticks.
    assert_eq!(heads(&tap)[..2], [(40, 60, G | OM, Some(40)), (100, 100, BlockFlags::NONE, None)]);
    let map = map_of(&tap[..1]);
    assert_eq!(map.first, TimePoint::new(out, 0));
    assert_eq!(map.gaps.iter().map(gap_of).collect::<Vec<_>>(), vec![(0, 40, Some(40), GapCause::Omitted {}, 0)]);
    // On the root: the port record's origin is the input record's, and sample 40 is `ORIGIN + 40 * 3`.
    let (output, input) = (port_records(&manifest, "prod"), port_records(&manifest, "src"));
    assert_eq!(output[0].origin, TimePoint::new(output[0].root, ORIGIN));
    assert_eq!(output[0].origin, input[0].origin);
    assert_eq!(output[0].domain, out);
    assert_eq!((output[0].root_ticks_per_tick.num(), output[0].root_ticks_per_tick.den()), (3, 1));
    assert_eq!(ticks(output[0].origin) + 40 * 3, ORIGIN + 120);
    // The artifacts, each Sink on its own: `timed` records the leading gap at output tick 0; `own` starts at 40 with no gap.
    assert_eq!(maps(&manifest), vec![(40, 90, vec![])]);
    let timed = artifact(&manifest, "timed");
    assert_eq!(timed.continuity.iter().map(|m| (ticks(m.first), timed_gaps(m))).collect::<Vec<_>>(), vec![(0, vec![(0, 40, Some(40), GapCause::Omitted {}, 0)])]);
    assert_eq!(values(&timed), (40..100).map(|i| i as f32).collect::<Vec<_>>());
    assert_eq!(values(&artifact(&manifest, "own")), (40..90).map(|i| i as f32).collect::<Vec<_>>());
    // k = 0: nothing is closed, the first block is plain and there is no gap.
    let (manifest, tap) = go(vec![vec![clock(ORIGIN, 3), block(0, 100)]], "gate", vec![], ("block", 64));
    assert_eq!(heads(&tap), vec![(0, 100, BlockFlags::NONE, None)]);
    assert_eq!(maps(&manifest), vec![(0, 100, vec![])]);
}

fn timed_gaps(map: &ContinuityMap) -> Vec<GapRow> {
    map.gaps.iter().map(gap_of).collect()
}

// ---- SC-13 / OD14: a first block's jump is measured from the clock's origin ----

/// Runs `script` through a decimator of factor 2 with the capture `timed` (a request at the origin is the script's) and returns the Manifest and what the tap saw.
fn timed_decimation(script: Json) -> (Manifest, Vec<Tapped>) {
    TAPPED.lock().unwrap().clear();
    let temp = rig::TempDir::new("origin");
    let mut shape = Shape::new(script, "decimator", vec![(stream_clock::params::FACTOR, json!(2))]);
    shape.sinks = vec![("timed", None)];
    let manifest = run(&carrier(&temp, &shape));
    clean_stop(&manifest);
    KEEP.lock().unwrap().push(temp);
    (manifest, tapped())
}

#[test]
fn sc_13_a_port_clocks_first_block_measures_its_jump_from_the_origin() {
    let _guard = guard();
    // Sequence 1: a gate's leading omission (the input's first block is at 40, `lost` 40) chained into a decimator, a timed capture at the origin: 20 output samples are omitted, and the capture says so.
    let capture = json!({ "op": "capture", "output": "timed", "samples": 60, "at": ORIGIN });
    let (manifest, tap) = timed_decimation(json!([[clock(ORIGIN, 3), capture, block_with(40, 60, &["gap", "omitted"], Some(40))], [block(100, 100)]]));
    assert_eq!(heads(&tap)[..2], [(20, 30, G | OM, Some(20)), (50, 50, BlockFlags::NONE, None)]);
    let timed = artifact(&manifest, "timed");
    assert_eq!(timed.continuity.iter().map(|m| (ticks(m.first), timed_gaps(m))).collect::<Vec<_>>(), vec![(0, vec![(0, 20, Some(20), GapCause::Omitted {}, 0)])]);
    assert_eq!(values(&timed), (0..60).map(|i| (40 + 2 * i) as f32).collect::<Vec<_>>());
    // Sequence 2: a late start (the first block is at 14, flagged, `lost` 14): 7 output samples are lost, a known count on a `Stream` gap from the origin.
    let capture = json!({ "op": "capture", "output": "timed", "samples": 5, "at": ORIGIN });
    let (manifest, tap) = timed_decimation(json!([[clock(ORIGIN, 3), capture, block_with(14, 10, &["gap"], Some(14))]]));
    assert_eq!(heads(&tap), vec![(7, 5, G, Some(7))]);
    let timed = artifact(&manifest, "timed");
    assert_eq!(timed.continuity.iter().map(|m| (ticks(m.first), timed_gaps(m))).collect::<Vec<_>>(), vec![(0, vec![(0, 7, Some(7), GapCause::Stream {}, 0)])]);
    // An unflagged first block past the origin is a jump the producer can only call loss.
    let (_, tap) = timed_decimation(json!([[clock(ORIGIN, 3), block(14, 10)]]));
    assert_eq!(heads(&tap), vec![(7, 5, G, Some(7))]);
}

// ---- T6e ----

/// `ceil(a / 2)`.
fn half_up(a: i64) -> i64 {
    (a + 1) / 2
}

/// Runs the decimator (D = 2) over blocks `(first, len, flags, lost)` of `steps`; returns the Manifest and the tap.
fn decimate(blocks: &[(i64, i64, &[&str], Option<u64>)], link: (&'static str, u32), sizes: &[usize]) -> (Manifest, Vec<Tapped>) {
    let mut steps: Vec<Vec<Json>> = vec![vec![clock(ORIGIN, 3)]];
    let mut rest = blocks;
    for size in sizes {
        let (chunk, tail) = rest.split_at(*size);
        steps.push(chunk.iter().map(|(first, len, flags, lost)| block_with(*first, *len, flags, *lost)).collect());
        rest = tail;
    }
    go(steps, "decimator", vec![(stream_clock::params::FACTOR, json!(2))], link)
}

fn evens(ranges: &[(i64, i64)]) -> Vec<f32> {
    ranges.iter().flat_map(|(from, to)| (*from..*to).filter(|i| i % 2 == 0).map(|i| i as f32)).collect()
}

#[test]
fn sc_13_a_decimator_counts_lost_on_its_output_grid() {
    let _guard = guard();
    // The expected jump is the formula `ceil(s / 2) - ceil(e / 2)`, not read from the producer.
    // (1) block ends at 20, the next starts at 121 (a gap of 101); (2) ends at 21, next 122; (3) a gap of 1 at 20; (4) a gap of 1 at 21: no output sample is missing.
    for (end, next, lost, ranges) in [(20, 121, 101, vec![(0, 20), (121, 131)]), (21, 122, 101, vec![(0, 21), (122, 132)]), (20, 21, 1, vec![(0, 20), (21, 31)]), (21, 22, 1, vec![(0, 21), (22, 32)])]
    {
        let jump = half_up(next) - half_up(end);
        let (manifest, tap) = decimate(&[(0, 10, &[], None), (10, end - 10, &[], None), (next, 10, &["gap"], Some(lost))], ("block", 64), &[3]);
        let last = *heads(&tap).last().unwrap();
        if jump > 0 {
            assert_eq!(last, (half_up(next), evens(&[(next, next + 10)]).len() as u32, G, Some(jump as u64)), "end {end} next {next}: {tap:#?}");
            assert_eq!(maps(&manifest), vec![(0, half_up(next + 10), vec![(half_up(end), jump as u64, Some(jump as u64), GapCause::Stream {}, 0)])], "end {end} next {next}");
        } else {
            assert_eq!(last.2, BlockFlags::NONE, "case ({end}, {next}): no output sample is missing, so no GAP_BEFORE");
            assert_eq!(maps(&manifest)[0].2, vec![]);
        }
        // The retained samples are exactly the multiples of D, in order: a phase reset per block would keep others.
        assert_eq!(values(&artifact(&manifest, "own")), evens(&ranges), "end {end} next {next}");
    }
    // Edge: a one-sample block at an odd index emits nothing; the restart it carries is reported by the block that emits.
    let (manifest, tap) = decimate(&[(0, 10, &[], None), (21, 1, &["gap", "restarted"], Some(11)), (22, 10, &[], None)], ("block", 64), &[3]);
    assert_eq!(heads(&tap), vec![(0, 5, BlockFlags::NONE, None), (11, 5, G | R, Some(6))]);
    assert_eq!(maps(&manifest), vec![(0, 16, vec![(5, 6, Some(6), GapCause::OverflowRestart {}, 0)])]);
    // Omission through a decimator: an upstream `OMITTED` gap with `lost` equal to the jump and nothing else passes as omission, on the output grid.
    let blocks = |flags: &'static [&'static str], lost| [(0, 10, &[][..], None), (10, 10, &[][..], None), (121, 10, flags, lost)];
    let (manifest, tap) = decimate(&blocks(&["gap", "omitted"], Some(101)), ("block", 64), &[3]);
    assert_eq!(heads(&tap).last().unwrap(), &(61, 5, G | OM, Some(51)));
    assert_eq!(maps(&manifest)[0].2, vec![(10, 51, Some(51), GapCause::Omitted {}, 0)]);
    // Each of these is loss: plain `GAP_BEFORE` and the whole output jump, never `OMITTED`.
    for (flags, lost, expected, cause) in [
        (&["gap", "omitted"][..], Some(50), G, GapCause::Stream {}),
        (&["gap", "omitted"][..], None, G, GapCause::Stream {}),
        (&["gap", "omitted", "restarted"][..], Some(101), G | R, GapCause::OverflowRestart {}),
        (&["gap"][..], Some(101), G, GapCause::Stream {}),
    ] {
        let (manifest, tap) = decimate(&blocks(flags, lost), ("block", 64), &[3]);
        let last = *heads(&tap).last().unwrap();
        assert_eq!((last.2, last.3), (expected, Some(51)), "{flags:?} {lost:?}: {tap:#?}");
        let gap = &maps(&manifest)[0].2;
        assert_eq!(gap.len(), 1);
        assert_eq!((gap[0].1, gap[0].3), (51, cause), "{flags:?} {lost:?}");
    }
    // A non-empty carry on the delivering block: the link evicted `[10, 20)`; the gap is plain loss.
    let (manifest, tap) = decimate(&blocks(&["gap", "omitted"], Some(101)), ("drop_oldest", 1), &[1, 2]);
    assert_eq!(tap.last().unwrap().header.flags, G, "{tap:#?}");
    assert_eq!(maps(&manifest)[0].2, vec![(5, 56, Some(56), GapCause::Stream {}, 0)]);
}

// ---- T7a: the producer's clock bookkeeping, without a Run ----

/// An output link that records, at every publish, what the registry says about the clocks: is the block's domain registered, and which port clocks are ended.
struct Spy {
    clocks: Arc<ClockRegistry>,
    seen: Mutex<Vec<Published>>,
}

#[derive(Clone, Debug)]
struct Published {
    header: BlockHeader,
    values: Vec<f32>,
    registered: bool,
    /// `ended_at` of each port record at that instant, in registration order.
    ended: Vec<Option<i64>>,
}

impl DataLink for Spy {
    fn publish(&self, b: ezsdr_kernel::stream::BlockRef) -> PublishOutcome {
        let header = b.header().clone();
        let values = b.host_bytes().unwrap().chunks(8).map(|c| f32::from_le_bytes(c[..4].try_into().unwrap())).collect();
        let ended = self.clocks.sample_clock_records().iter().filter(|r| r.port().is_some()).map(|r| r.ended_at.map(ticks)).collect();
        self.seen.lock().unwrap().push(Published { registered: self.clocks.is_registered(header.first_sample_time.domain()), header, values, ended });
        PublishOutcome::Accepted
    }
    fn receive(&self) -> Option<(ezsdr_kernel::stream::BlockRef, DropCarry)> {
        None
    }
    fn drops(&self) -> u64 {
        0
    }
    fn take_drop_carry(&self) -> DropCarry {
        DropCarry::default()
    }
    fn policy(&self) -> ezsdr_kernel::stream::BackPressure {
        ezsdr_kernel::stream::BackPressure::Block
    }
}

/// A registry with a root, a producer of `factor` on it, and the spy it publishes to.
struct Core {
    clocks: Arc<ClockRegistry>,
    root: ClockDomainId,
    producer: stream_clock::Producer,
    spy: Arc<Spy>,
}

impl Core {
    fn new(factor: i64) -> Core {
        let clocks = Arc::new(ClockRegistry::new());
        let root = clocks.allocate_id().unwrap();
        clocks
            .register(ezsdr_kernel::time::ClockDomain::root(root, ezsdr_kernel::time::Rational::new(1_000_000_000, 1).unwrap(), ezsdr_kernel::time::EpochRef::Arbitrary { set_by: "test".to_owned() }))
            .unwrap();
        let port = PortRef { component: Ident::parse("decim").unwrap(), port: Ident::parse("out").unwrap() };
        let spy = Arc::new(Spy { clocks: clocks.clone(), seen: Mutex::new(Vec::new()) });
        Core { producer: stream_clock::Producer::new(clocks.clone(), port, factor, None), clocks, root, spy }
    }

    /// An input clock of `num/den` root ticks per sample with its origin at root tick `origin`.
    fn input(&self, stream: &str, num: u64, den: u64, origin: i64) -> ClockDomainId {
        let handle = self.clocks.declare_sample_clock(ezsdr_kernel::id::ResourceId::parse(stream).unwrap(), self.root, ezsdr_kernel::time::Rational::new(num, den).unwrap()).unwrap();
        self.clocks.register_sample_clock(&handle, origin).unwrap()
    }

    /// Consumes a block of `domain` (value `i` at sample `i`).
    fn consume(&mut self, domain: ClockDomainId, first: i64, len: i64, flags: BlockFlags, lost: Option<u64>) {
        self.consume_with(domain, first, len, flags, lost, DropCarry::default());
    }

    fn consume_with(&mut self, domain: ClockDomainId, first: i64, len: i64, flags: BlockFlags, lost: Option<u64>, carry: DropCarry) {
        let mut h = header(first, len as u32, flags, lost);
        h.first_sample_time = TimePoint::new(domain, first);
        let bytes: Vec<u8> = (0..len).flat_map(|k| ((first + k) as f32).to_le_bytes().into_iter().chain(0f32.to_le_bytes())).collect();
        let block = SampleBlock::new_host(h, ezsdr_hostmem::HOST_MEMORY, bytes.into(), 8).unwrap();
        self.producer.consume(&block, carry, &[self.spy.clone() as Arc<dyn DataLink>]).unwrap();
    }

    fn ports(&self) -> Vec<ezsdr_kernel::time::SampleClockRecord> {
        self.clocks.sample_clock_records().into_iter().filter(|r| r.port().is_some()).collect()
    }

    fn published(&self) -> Vec<Published> {
        self.spy.seen.lock().unwrap().clone()
    }
}

#[test]
fn sc_13_a_carry_on_a_contiguous_block_survives_its_emission_to_the_next_output_gap() {
    // A contiguous block with a carry is loss (T3e-5 (1)); its open part is emitted with no jump and so reports nothing, and the closed part after it must not read as an omission.
    let mut core = Core::new(1);
    let port = PortRef { component: Ident::parse("decim").unwrap(), port: Ident::parse("out").unwrap() };
    core.producer = stream_clock::Producer::new(core.clocks.clone(), port, 1, Some((100, 400)));
    let input = core.input("rx", 1, 1, 0);
    core.consume(input, 0, 50, BlockFlags::NONE, None);
    let one = DropCarry { flags: BlockFlags::NONE, lost: None, blocks: 1 };
    core.consume_with(input, 50, 100, BlockFlags::NONE, None, one);
    core.consume(input, 400, 50, BlockFlags::GAP_BEFORE | BlockFlags::OMITTED, Some(250));
    let last = core.published().last().unwrap().header.clone();
    assert_eq!((ticks(last.first_sample_time), last.flags), (400, BlockFlags::GAP_BEFORE), "the loss reaches the reopening block, not OMITTED");
}

#[test]
fn tm_13f_a_first_block_whose_end_overflows_registers_no_output_clock() {
    let mut core = Core::new(1);
    let input = core.input("rx", 1, 1, 0);
    let mut h = header(i64::MAX - 1, 10, BlockFlags::NONE, None);
    h.first_sample_time = TimePoint::new(input, i64::MAX - 1);
    let block = SampleBlock::new_host(h, ezsdr_hostmem::HOST_MEMORY, vec![0u8; 80].into(), 8).unwrap();
    assert!(core.producer.consume(&block, DropCarry::default(), &[core.spy.clone() as Arc<dyn DataLink>]).is_err(), "the overflow is returned");
    assert!(core.ports().is_empty(), "no port clock is left registered for stop to end: {:?}", core.ports());
    core.producer.stop().unwrap();
}

#[test]
fn tm_13f_a_non_host_first_block_registers_no_output_clock() {
    let mut core = Core::new(1);
    let input = core.input("rx", 1, 1, 0);
    let mut h = header(0, 10, BlockFlags::NONE, None);
    h.first_sample_time = TimePoint::new(input, 0);
    let buffer = BufferRef { memory_domain: ezsdr_hostmem::HOST_MEMORY, handle: 0, len_bytes: 80 };
    let block = SampleBlock::new(h, buffer, 8).unwrap();
    assert!(core.producer.consume(&block, DropCarry::default(), &[core.spy.clone() as Arc<dyn DataLink>]).is_err());
    assert!(core.ports().is_empty(), "no port clock is left registered: {:?}", core.ports());
}

#[test]
fn sc_14_the_reference_producer_keeps_a_one_channel_inputs_validity_and_refuses_other_shapes() {
    let mut core = Core::new(1);
    let input = core.input("rx", 1, 1, 0);
    let mut h = header(0, 10, BlockFlags::NONE, None);
    h.first_sample_time = TimePoint::new(input, 0);
    h.valid = ChannelMask::from_bits(0);
    let out = [core.spy.clone() as Arc<dyn DataLink>];
    let block = SampleBlock::new_host(h.clone(), ezsdr_hostmem::HOST_MEMORY, vec![0u8; 80].into(), 8).unwrap();
    core.producer.consume(&block, DropCarry::default(), &out).unwrap();
    assert!(!core.published()[0].header.valid.is_set(0), "an invalid input stretch stays invalid");
    h.channels = 2;
    h.valid = ChannelMask::from_bits(0b01); // one-channel-shaped: only the explicit refusal rejects it
    let block = SampleBlock::new_host(h, ezsdr_hostmem::HOST_MEMORY, vec![0u8; 160].into(), 8).unwrap();
    let error = core.producer.consume(&block, DropCarry::default(), &out).expect_err("a two-channel input is refused");
    assert!(error.message.contains("only a one-channel input"), "{}", error.message);
}

/// Where the first output clock ends when the input changes domain, for an input of `num/den` root ticks per sample at `origin`, the consumed `blocks` and, when the Provider cut the input, its `ended_at`.
fn end_of_first(num: u64, den: u64, origin: i64, blocks: &[(i64, i64)], cut: Option<i64>) -> Option<i64> {
    let mut core = Core::new(1);
    let x = core.input("radio/rx/s0", num, den, origin);
    for (first, len) in blocks {
        core.consume(x, *first, *len, BlockFlags::NONE, None);
    }
    if let Some(at) = cut {
        core.clocks.end(x, TimePoint::new(core.root, at)).unwrap();
    }
    let y = core.input("radio/rx/s0", num, den, 90_000);
    core.consume(y, 0, 10, BlockFlags::NONE, None);
    core.ports()[0].ended_at.map(ticks)
}

#[test]
fn tm_13f_a_new_input_domain_ends_the_output_clock_and_starts_one_before_its_first_block() {
    // (a) A same-rate replacement is a change: X (2 root ticks per sample, origin 1000) ends at the Provider's cut, Y has the same rate and origin 5000.
    let mut core = Core::new(2);
    let x = core.input("radio/rx/s0", 2, 1, 1_000);
    core.consume(x, 0, 10, BlockFlags::NONE, None);
    core.consume(x, 10, 10, BlockFlags::NONE, None);
    assert_eq!(core.ports().len(), 1);
    assert!(core.ports()[0].ended_at.is_none());
    core.clocks.end(x, TimePoint::new(core.root, 2_000)).unwrap();
    let y = core.input("radio/rx/s0", 2, 1, 5_000);
    core.consume(y, 0, 10, BlockFlags::NONE, None);
    let ports = core.ports();
    assert_eq!(ports.len(), 2);
    assert!(ports[0].domain < ports[1].domain);
    assert_eq!(ports.iter().map(|r| r.port().unwrap().to_owned()).collect::<Vec<_>>(), vec![PortRef { component: Ident::parse("decim").unwrap(), port: Ident::parse("out").unwrap() }; 2]);
    assert_eq!(ports[0].ended_at, Some(TimePoint::new(core.root, 2_000)));
    assert!(ports[1].ended_at.is_none());
    assert_eq!(ports[1].origin, TimePoint::new(core.root, 5_000));
    assert_eq!((ports[1].root_ticks_per_tick.num(), ports[1].root_ticks_per_tick.den()), (4, 1));
    // The spy saw the first Y block with its clock registered and the old clock ended; the block is plain (the expected-next index starts afresh).
    let seen = core.published();
    let last = seen.last().unwrap();
    assert_eq!(last.header.first_sample_time, TimePoint::new(ports[1].domain, 0));
    assert!(last.registered && last.ended == vec![Some(2_000), None], "{last:?}");
    assert_eq!(last.header.flags, BlockFlags::NONE);
    // (e) Y's output is Y's input at Y's multiples of D from Y's origin: the phase restarts with the domain.
    assert_eq!(last.values, vec![0.0, 2.0, 4.0, 6.0, 8.0]);
    // A change on the next domain, starting at an index other than 0 (an even one, then an odd one): the output clock's origin is the input's, so the first block's jump is measured from it. The unflagged
    // first input block at 14 is a jump of 14 input samples, that is loss: `GAP_BEFORE` and `lost` 7 output samples.
    let z = core.input("radio/rx/s0", 2, 1, 9_000);
    core.consume(z, 14, 10, BlockFlags::NONE, None);
    let last = core.published().pop().unwrap();
    assert_eq!(
        (last.header.first_sample_time.ticks_in(last.header.first_sample_time.domain()).unwrap(), last.header.flags, last.header.lost, last.values),
        (7, G, Some(7), vec![14.0, 16.0, 18.0, 20.0, 22.0])
    );
    assert_eq!(core.ports()[2].origin, TimePoint::new(core.root, 9_000), "the origin is the input's, not the first sample's");
    let w = core.input("radio/rx/s0", 2, 1, 11_000);
    core.consume(w, 5, 10, BlockFlags::NONE, None);
    let last = core.published().pop().unwrap();
    assert_eq!(
        (last.header.first_sample_time.ticks_in(last.header.first_sample_time.domain()).unwrap(), last.header.flags, last.header.lost, last.values),
        (3, G, Some(3), vec![6.0, 8.0, 10.0, 12.0, 14.0])
    );
    assert_eq!(core.ports()[3].origin, TimePoint::new(core.root, 11_000));
    // The expected input sample starts at the origin in each domain, not where the previous domain's last block ended (15): V's first block at 15 is a jump of 15 from V's origin, so an upstream omission of 15 stays
    // an omission; a first block at 16 with 1 lost is loss (killer of PD2-29, which keeps the previous domain's expected sample: that would read 15 as no jump and 1 as the jump 16 - 25).
    let first_of = |core: &mut Core, origin: i64, first: i64, flags: BlockFlags, lost: u64| {
        let c = core.input("radio/rx/s0", 2, 1, origin);
        core.consume(c, first, 10, flags, Some(lost));
        let last = core.published().pop().unwrap();
        (last.header.first_sample_time.ticks_in(last.header.first_sample_time.domain()).unwrap(), last.header.flags, last.header.lost)
    };
    assert_eq!(first_of(&mut core, 13_000, 15, G | OM, 15), (8, G | OM, Some(8)));
    assert_eq!(first_of(&mut core, 15_000, 16, G | OM, 1), (8, G, Some(8)));

    // (b) The first block of Y emits nothing (one sample at an odd index, D = 2): the swap has happened after that step, before anything is published.
    let mut core = Core::new(2);
    let x = core.input("radio/rx/s0", 2, 1, 1_000);
    core.consume(x, 0, 10, BlockFlags::NONE, None);
    core.clocks.end(x, TimePoint::new(core.root, 2_000)).unwrap();
    let published = core.published().len();
    let y = core.input("radio/rx/s0", 2, 1, 5_000);
    core.consume(y, 1, 1, BlockFlags::NONE, None);
    let ports = core.ports();
    assert_eq!(core.published().len(), published, "the silent block published nothing");
    assert_eq!(ports.len(), 2);
    assert_eq!(ports[0].ended_at, Some(TimePoint::new(core.root, 2_000)));
    assert_eq!(ports[1].origin, TimePoint::new(core.root, 5_000));
    assert!(core.clocks.is_registered(ports[1].domain));

    // (c) The end with no `ended_at` on the input: the end of the last consumed block on the root, rounded up. 3/2 root ticks per sample, origin 100.
    assert_eq!(end_of_first(3, 2, 100, &[(0, 1)], None), Some(102), "101.5 rounds up");
    assert_eq!(end_of_first(3, 2, 100, &[(0, 2)], None), Some(103), "an exact end is not rounded up");
    assert_eq!(end_of_first(3, 2, 100, &[(0, 3)], None), Some(105), "104.5 rounds up");
    assert_eq!(end_of_first(3, 2, 100, &[(0, 2), (10, 2)], None), Some(118), "the end of the last block, not a count of samples");
    assert_eq!(end_of_first(3, 2, 100, &[(0, 2), (10, 2)], Some(120)), Some(120), "the input's own end wins");

    // (d) One end, one declaration and one registration per change; no growth over 50 blocks of one domain.
    let mut core = Core::new(2);
    let x = core.input("radio/rx/s0", 2, 1, 1_000);
    let count =
        |core: &Core| (core.clocks.declared_sample_clocks().len(), core.clocks.sample_clock_records().len(), core.clocks.domains().len(), core.ports().iter().filter(|r| r.ended_at.is_some()).count());
    core.consume(x, 0, 10, BlockFlags::NONE, None);
    let before = count(&core);
    for k in 1..50 {
        core.consume(x, k * 10, 10, BlockFlags::NONE, None);
    }
    assert_eq!(count(&core), before, "no registry growth within a domain");
    let y = core.input("radio/rx/s0", 2, 1, 9_000);
    let with_y = count(&core);
    core.consume(y, 0, 10, BlockFlags::NONE, None);
    let after = count(&core);
    assert_eq!((after.0 - with_y.0, after.1 - with_y.1, after.2 - with_y.2, after.3 - with_y.3), (1, 1, 1, 1));
    // With the input unchanged, exactly one output clock exists.
    assert_eq!(before.3, 0);
    assert_eq!(core.ports().len(), 2);
}

// ---- T7c, T7d: a drop carried at a domain change, and after the last block ----

/// How many blocks the Run's link from `from` to `to` dropped, as the Manifest counts them.
fn drops_of(manifest: &Manifest, from: &str, to: &str) -> Option<u64> {
    let id = manifest.plan.as_ref().expect("a plan").links.iter().find(|l| l.from.component.as_str() == from && l.to.component.as_str() == to).expect("the link is in the plan").id;
    manifest.links.iter().find(|l| l.link == id).expect("the link has a record").drops
}

/// The source's steps for a change of its own clock after `last` (the end of the old clock's last block): the old clock ends at its end, a new one starts at `ORIGIN + 1000`.
fn change(last: i64) -> Vec<Json> {
    vec![json!({ "op": "end", "at": ORIGIN + last * 3 }), clock(ORIGIN + 1_000, 3)]
}

#[test]
fn tm_13f_a_drop_carried_at_a_domain_change_is_reported_on_the_new_clock() {
    let _guard = guard();
    let first_step = || vec![clock(ORIGIN, 3), block(0, 10)];
    let decimator = |steps: Vec<Vec<Json>>, link| go(steps, "decimator", vec![(stream_clock::params::FACTOR, json!(2))], link);
    // (a) Xn is evicted by the link, so Y0 arrives with a carry of one plain block: the first Y block reports it as a zero-extent gap, `lost` absent.
    let mut step = vec![block(10, 10)];
    step.extend(change(20));
    step.push(block(0, 10));
    let (manifest, tap) = decimator(vec![first_step(), step], ("drop_oldest", 1));
    assert_eq!(heads(&tap), vec![(0, 5, BlockFlags::NONE, None), (0, 5, G, None)]);
    let records = port_records(&manifest, "prod");
    assert_eq!(records.len(), 2);
    assert_eq!(tap[1].header.first_sample_time.domain(), records[1].domain);
    let maps = artifact(&manifest, "own").continuity;
    assert_eq!(
        maps.iter().map(|m| (m.domain, ticks(m.first), ticks(m.end), m.gaps.iter().map(gap_of).collect::<Vec<_>>())).collect::<Vec<_>>(),
        vec![(records[0].domain, 0, 5, vec![]), (records[1].domain, 0, 5, vec![(0, 0, None, GapCause::Unknown {}, 0)]),]
    );
    assert_eq!(drops_of(&manifest, "src", "prod"), Some(1), "links[].drops stays the exact count");
    // (b) Xn was `RESTARTED`: the same with the qualifier.
    let mut step = vec![block_with(13, 7, &["gap", "restarted"], Some(3))];
    step.extend(change(20));
    step.push(block(0, 10));
    let (manifest, tap) = decimator(vec![first_step(), step], ("drop_oldest", 1));
    assert_eq!(heads(&tap)[1], (0, 5, G | R, None));
    assert_eq!(artifact(&manifest, "own").continuity[1].gaps.iter().map(gap_of).collect::<Vec<_>>(), vec![(0, 0, None, GapCause::OverflowRestart {}, 0)]);
    // (c) The control: no drop, no pending loss, a plain first Y block and no gap.
    let mut step = vec![block(10, 10)];
    step.extend(change(20));
    step.push(block(0, 10));
    let (manifest, tap) = decimator(vec![first_step(), step], ("block", 64));
    assert_eq!(heads(&tap), vec![(0, 5, BlockFlags::NONE, None), (5, 5, BlockFlags::NONE, None), (0, 5, BlockFlags::NONE, None)]);
    assert!(artifact(&manifest, "own").continuity.iter().all(|m| m.gaps.is_empty()));
    // (d) A gate closed over X's samples with a `RESTARTED` input pending, then Y's first five samples closed: loss persists across the change, and `OMITTED` is not claimed.
    let mut step = change(3);
    step.push(block(0, 10));
    let (manifest, tap) = go(vec![vec![clock(ORIGIN, 3), block_with(0, 3, &["gap", "restarted"], None)], step], "gate", closed(0, 5), ("block", 64));
    assert_eq!(heads(&tap), vec![(5, 5, G | R, Some(5))]);
    // The `own` capture starts at its first delivered sample and clips a leading gap (HD-10): the loss is on the tapped header, which a builder over it turns into an `OverflowRestart` gap.
    assert_eq!(map_of(&tap).gaps.iter().map(gap_of).collect::<Vec<_>>(), vec![(0, 5, Some(5), GapCause::OverflowRestart {}, 0)]);
    assert!(artifact(&manifest, "own").continuity.iter().all(|m| m.gaps.is_empty()));
    assert_eq!(port_records(&manifest, "prod").len(), 2, "X's output clock was registered although it published nothing");
}

#[test]
fn tm_13f_a_drop_after_the_last_block_is_counted_but_not_in_the_continuity() {
    let _guard = guard();
    // The last block's successor is refused by a full `drop_newest` link, so the link's tail carry is a block no consumer ever sees: the Run completes, the capture ends at the last delivered block with no
    // trailing gap, and the drop is in `links[].drops` and nowhere else (KNOWN_LIMITATIONS).
    // The expected end (ORIGIN + 60, not `src`'s ORIGIN + 90) relies on the Executor stopping components in name order: `prod` before `src` (exec-native's BTreeMap).
    let (manifest, tap) = go(vec![vec![clock(ORIGIN, 3), block(0, 10)], vec![block(10, 10), block(20, 10)]], "decimator", vec![(stream_clock::params::FACTOR, json!(2))], ("drop_newest", 1));
    assert_eq!(heads(&tap), vec![(0, 5, BlockFlags::NONE, None), (5, 5, BlockFlags::NONE, None)]);
    assert_eq!(maps(&manifest), vec![(0, 10, vec![])]);
    assert_eq!(drops_of(&manifest, "src", "prod"), Some(1));
    let records = port_records(&manifest, "prod");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].ended_at, Some(TimePoint::new(records[0].root, ORIGIN + 60)), "ended at the stop, at the end of the last consumed block");
}

// ---- T11: a port clock copies its input's estimate ----

fn clock_with_estimate(origin: i64, num: u64, estimate: Option<Json>) -> Json {
    let mut op = clock(origin, num);
    if let Some(estimate) = estimate {
        op["estimate"] = estimate;
    }
    op
}

#[test]
fn tm_13f_a_port_clock_copies_its_input_estimate() {
    let _guard = guard();
    let c_origin = ORIGIN + 2_000;
    let steps = || {
        vec![
            vec![
                clock_with_estimate(ORIGIN, 3, Some(json!({ "uncertainty_ticks": 7 }))),
                block(0, 10),
                json!({ "op": "end", "at": ORIGIN + 30 }),
                clock_with_estimate(ORIGIN + 1_000, 3, Some(json!({}))),
                block(0, 10),
            ],
            vec![json!({ "op": "end", "at": ORIGIN + 1_030 }), clock_with_estimate(c_origin, 3, None), block(0, 10)],
        ]
    };
    let want_estimates = vec![Some(ezsdr_kernel::time::ClockEstimate { uncertainty_ticks: Some(7), drift_uncertainty_ppb: None }), Some(ezsdr_kernel::time::ClockEstimate::default()), None];
    for producer in ["gate", "decimator"] {
        let (manifest, _) = go(steps(), producer, vec![], ("block", 64));
        let records = port_records(&manifest, "prod");
        assert_eq!(records.len(), 3, "{producer}: three input clocks, three port clocks: {records:?}");
        let estimates: Vec<_> = records.iter().map(|r| r.estimate).collect();
        assert_eq!(estimates, want_estimates, "{producer}: a port record copies its input's estimate");
        let origins: Vec<i64> = records.iter().map(|r| ticks(r.origin)).collect();
        assert_eq!(origins, vec![ORIGIN, ORIGIN + 1_000, c_origin], "{producer}: the origin is still the input's");
        // Premise: B's record is already written when prod reads A's block, so taking the last record would copy B's `{}` instead.
        let src = port_records(&manifest, "src");
        assert_eq!(src.len(), 3, "{producer}: source clocks: {src:?}");
        assert_eq!(src[1].estimate, Some(ezsdr_kernel::time::ClockEstimate::default()), "{producer}: B's record carries `{{}}`");
        let position = |domain| manifest.clocks.sample_clocks.iter().position(|r| r.domain == domain).expect("record in the Manifest");
        assert!(position(src[1].domain) < position(records[0].domain), "{producer}: B's record precedes prod's record for A: {:?}", manifest.clocks.sample_clocks);
    }
}

// ---- T12(b): a port clock downstream of a restart tells the same loss as the restart's own first block ----

#[test]
fn sc_13_a_port_clock_downstream_of_a_restart_tells_the_same_loss() {
    let _guard = guard();
    let u = || Some(json!({ "uncertainty_ticks": 7 }));
    let restart = ["gap", "restarted"];
    // A two-step script: A (8-sample blocks, 3 root ticks per sample) publishes [0, 8) and [8, 16); the next step ends A at its end and registers B, which publishes `after`.
    let script = |estimate: Option<Json>, after: Json| {
        vec![vec![clock_with_estimate(ORIGIN, 3, estimate.clone()), block(0, 8), block(8, 8)], vec![json!({ "op": "end", "at": ORIGIN + 48 }), clock_with_estimate(ORIGIN + 1_000, 3, estimate), after]]
    };
    // What the tap saw of B's first block, as (flags, lost): the last header.
    let last = |tap: &[Tapped]| tap.last().map(|t| (t.header.flags, t.header.lost));
    for (case, after, producer, params, want) in [
        ("(i) B starts at its origin: gate", block_with(0, 8, &restart, None), "gate", vec![], (G | R, None)),
        ("(i) B starts at its origin: decimator", block_with(0, 8, &restart, None), "decimator", vec![(stream_clock::params::FACTOR, json!(4))], (G | R, None)),
        ("(ii) B starts 12 samples after its origin: gate", block_with(12, 8, &restart, Some(12)), "gate", vec![], (G | R, Some(12))),
        ("(ii) B starts 12 samples after its origin: decimator", block_with(12, 8, &restart, Some(12)), "decimator", vec![(stream_clock::params::FACTOR, json!(4))], (G | R, Some(3))),
    ] {
        let mut seen = Vec::new();
        for estimate in [u(), None] {
            let (_, tap) = go(script(estimate.clone(), after.clone()), producer, params.clone(), ("block", 64));
            assert_eq!(tap.len(), 3, "{case} {estimate:?}: A's two blocks and B's first: {:?}", heads(&tap));
            assert_eq!(last(&tap), Some(want), "{case} {estimate:?}: B's first block");
            seen.push(heads(&tap));
        }
        assert_eq!(seen[0], seen[1], "{case}: the estimate and its plain twin publish the same headers");
    }
    // (iii) A gate closed over A's samples with a `RESTARTED` input pending, then B's first five samples closed: the loss persists across the change.
    let mut seen = Vec::new();
    for estimate in [u(), None] {
        let steps = vec![
            vec![clock_with_estimate(ORIGIN, 3, estimate.clone()), block_with(0, 3, &restart, None)],
            vec![json!({ "op": "end", "at": ORIGIN + 9 }), clock_with_estimate(ORIGIN + 1_000, 3, estimate.clone()), block(0, 10)],
        ];
        let (_, tap) = go(steps, "gate", closed(0, 5), ("block", 64));
        assert_eq!(heads(&tap), vec![(5, 5, G | R, Some(5))], "(iii) {estimate:?}");
        seen.push(heads(&tap));
    }
    assert_eq!(seen[0], seen[1], "(iii): the same headers as the plain twin");
}

// ---- T7b: a MockRadio receive stream stopped and restarted under a decimator ----

/// The Provider's receive clock records of `radio`, in order.
fn stream_records(manifest: &Manifest) -> Vec<ezsdr_kernel::time::SampleClockRecord> {
    manifest.clocks.sample_clocks.iter().filter(|r| r.stream().is_some_and(|s| s.path() == "mock/rx/s0")).cloned().collect()
}

fn ratio_of(record: &ezsdr_kernel::time::SampleClockRecord) -> i64 {
    i64::try_from(record.root_ticks_per_tick.num()).unwrap()
}

#[test]
fn hd_10_a_capture_across_a_component_clock_change_has_two_maps() {
    let _guard = guard();
    // The radio's receive stream is the decimator's input and the source, triggered by it, submits the Actions: a `Stop` of the stream at its second block, and a timer of its own, 4 ms later, whose turn
    // starts the stream again; the Stop itself comes from a first timer 501 us after the first block, so the first segment is 2 501 samples, an odd count (a stopped stream sends no more blocks, and a Spec Run with nothing booked completes).
    let stop = json!({ "op": "stop", "target": "radio/rx/s0" });
    let run_with = |script: Json| {
        let temp = rig::TempDir::new("t7b");
        let mut shape = Shape::new(script, "decimator", vec![(stream_clock::params::FACTOR, json!(2))]);
        shape.feed = Feed::Beside;
        shape.link = ("drop_oldest", 64);
        TAPPED.lock().unwrap().clear();
        let manifest = run(&carrier(&temp, &shape));
        assert!(matches!(manifest.termination.reason, Termination::Completed {} | Termination::Stopped { cause: StopCause::Client {} }), "{:?}", manifest.termination);
        assert!(manifest.termination.also.is_empty() && manifest.termination.cleanup_failures.is_empty(), "{:?}", manifest.termination);
        KEEP.lock().unwrap().push(temp);
        manifest
    };
    let manifest = run_with(json!([[{ "op": "timer", "after": 501_000 }], [stop, { "op": "timer", "after": 4_000_000 }], [{ "op": "start_rx", "target": "radio/rx/s0" }]]));
    let (provider, ports) = (stream_records(&manifest), port_records(&manifest, "prod"));
    assert_eq!((provider.len(), ports.len()), (2, 2), "{:?}", manifest.clocks.sample_clocks);
    // Two continuity maps, on the two port clocks in order; the Manifest holds all four domains.
    let maps = artifact(&manifest, "own").continuity;
    assert_eq!(maps.iter().map(|m| m.domain).collect::<Vec<_>>(), ports.iter().map(|r| r.domain).collect::<Vec<_>>());
    for record in provider.iter().chain(&ports) {
        assert!(manifest.clocks.domains.iter().any(|d| d.id == record.domain), "{record:?}");
        assert!(record.ended_at.is_some(), "no clock is left running after the Run: {record:?}");
    }
    // The first output clock ends where the Provider cut its input, after an odd number of samples.
    assert_eq!(ports[0].ended_at, provider[0].ended_at);
    assert_eq!((ticks(provider[0].ended_at.unwrap()) - ticks(provider[0].origin)) / (ratio_of(&provider[0])) % 2, 1, "{provider:?}");
    // The second ends at the component's stop: at the Provider's end when that was set first, else at the end of the last consumed block, which the second map's end recomputes (an odd last block ends one input
    // sample before twice the last output index).
    let (origin, ratio) = (ticks(ports[1].origin), i64::try_from(ports[1].root_ticks_per_tick.num()).unwrap() / 2);
    let (last_out, end) = (ticks(maps[1].end), ticks(ports[1].ended_at.unwrap()));
    match provider[1].ended_at {
        Some(provider_end) => assert_eq!(end, ticks(provider_end)),
        None => assert!(end == origin + ratio * 2 * last_out || end == origin + ratio * (2 * last_out - 1), "ended at {end} ({maps:?})"),
    }
    // A stop and a start are a change of clock and not a loss: no gap in either map.
    assert!(maps.iter().all(|m| m.gaps.is_empty()), "{maps:?}");
    // Second variant: a stop with no restart, the Run ending later. The port clock is ended at the Provider's cut.
    let manifest = run_with(json!([[], [stop, { "op": "timer", "after": 10_000_000 }], []]));
    let (provider, ports) = (stream_records(&manifest), port_records(&manifest, "prod"));
    assert_eq!((provider.len(), ports.len()), (1, 1));
    assert_eq!(ports[0].ended_at, provider[0].ended_at);
    assert!(ports[0].ended_at.is_some());
}

// ---- T9e: an illegal OMITTED block fails the Run ----

const DEFECT_KIND: &str = "ext.ezsdr.exec.native.omitted_defect.kind";

/// In the producer's place: at its first block tries to build the block its `kind` names (`tx`: a transmit block with `GAP_BEFORE | OMITTED`; `bare`: `OMITTED` alone; `pdu`: a PDU with `GAP_BEFORE | OMITTED`),
/// which the constructor refuses, and fails its step with the refusal. It publishes nothing.
#[derive(Default)]
struct OmittedDefect {
    kind: String,
    link: Option<Arc<dyn DataLink>>,
}

impl ezsdr_exec_native::Component for OmittedDefect {
    fn prepare(&mut self, ctx: ezsdr_exec_native::ComponentContext) -> Result<(), ezsdr_kernel::module_api::ModuleError> {
        let Some(ezsdr_kernel::spec::Value::Scalar(ezsdr_kernel::spec::Scalar::Str(kind))) = ctx.descriptor.params.iter().find(|p| p.key.as_str() == DEFECT_KIND).map(|p| p.default.clone()) else {
            return Err(ezsdr_kernel::module_api::ModuleError::rejected("omitted defect: no kind"));
        };
        self.kind = kind;
        self.link = ctx.links.iter().find_map(|a| if let (ezsdr_kernel::module_api::Endpoint::StreamIn(link), "rx") = (&a.endpoint, a.port.as_str()) { Some(link.clone()) } else { None });
        self.link.as_ref().map(|_| ()).ok_or_else(|| ezsdr_kernel::module_api::ModuleError::rejected("omitted defect: port rx is not linked"))
    }

    fn step(
        &mut self,
        _until: TimePoint,
        _params: &ezsdr_exec_native::Params<'_>,
        _out: &mut ezsdr_exec_native::Out,
    ) -> Result<ezsdr_kernel::module_api::StepOutcome, ezsdr_kernel::module_api::ModuleError> {
        let mut progressed = false;
        while let Some((block, _)) = self.link.as_ref().expect("prepared").receive() {
            progressed = true;
            let at = block.header().first_sample_time;
            let (direction, flags, contract, bytes): (Direction, BlockFlags, &str, Vec<u8>) = match self.kind.as_str() {
                "tx" => (Direction::Tx, G | OM, "ezsdr.stream.cf32", vec![0; 8]),
                "bare" => (Direction::Rx, OM, "ezsdr.stream.cf32", vec![0; 8]),
                "pdu" => (Direction::Rx, G | OM, "ezsdr.pdu.bytes", vec![1]),
                other => return Err(ezsdr_kernel::module_api::ModuleError::rejected(format!("omitted defect: no kind {other}"))),
            };
            let header = BlockHeader { first_sample_time: at, len: 1, channels: 1, direction, valid: ChannelMask::full(1), flags, lost: Some(5), contract: DataContractId::parse(contract).unwrap() };
            let bytes_per_sample = if contract == "ezsdr.pdu.bytes" { 1 } else { 8 };
            SampleBlock::new_host(header, ezsdr_hostmem::HOST_MEMORY, bytes.into(), bytes_per_sample)
                .map_err(|error| ezsdr_kernel::module_api::ModuleError::rejected(format!("omitted defect ({}): {error}", self.kind)))?;
        }
        Ok(ezsdr_kernel::module_api::StepOutcome { progressed })
    }

    fn cleanup(&mut self) {
        self.link = None;
    }
}

fn omitted_defect() -> ezsdr_exec_native::Implementation {
    ezsdr_exec_native::Implementation {
        id: "ezsdr.acceptance.test_omitted_defect".to_owned(),
        hash: ezsdr_kernel::hash::ContentHash::of_bytes(b"ezsdr.acceptance.test_omitted_defect 1.0.0"),
        make: || Box::new(OmittedDefect::default()),
    }
}

#[test]
fn sc_10_a_component_that_builds_an_illegal_omitted_block_fails_the_run() {
    let _guard = guard();
    for kind in ["tx", "bare", "pdu"] {
        let temp = rig::TempDir::new("t9e");
        let mut shape = Shape::new(json!([]), "gate", vec![(DEFECT_KIND, json!(kind))]);
        shape.feed = Feed::Beside;
        shape.link = ("drop_oldest", 64);
        shape.custom = Some(omitted_defect());
        TAPPED.lock().unwrap().clear();
        let (spec, profile) = carrier(&temp, &shape);
        let mut assembly = rig::assemble(&profile, BTreeMap::new());
        let mut implementations = stream_clock::implementations();
        implementations.push(omitted_defect());
        assembly.executors.insert(Ident::parse("exec").unwrap(), recording(implementations).0);
        let run = ezsdr_kernel::coordinator::start_spec_run(&spec, &profile, assembly).expect("Spec Run starts");
        let clock = root(&run);
        let manifest = finish_at(run, clock, END);
        let Termination::Failed { reason, .. } = &manifest.termination.reason else { panic!("{kind}: the Run did not fail: {:?}", manifest.termination.reason) };
        assert!(reason.contains("omitted defect") && reason.contains(kind) && reason.contains("invalid block"), "{kind}: {reason}");
        assert!(tapped().is_empty(), "{kind}: nothing reaches a link");
    }
    // A component that forwards an upstream gate's omission unchanged (a decimator of factor 1) keeps `Omitted` in the capture (MA-23's one-to-one forward).
    let (manifest, tap) = go(vec![vec![clock(ORIGIN, 3), block(0, 10), block_with(20, 10, &["gap", "omitted"], Some(10))]], "decimator", vec![], ("block", 64));
    assert_eq!(heads(&tap), vec![(0, 10, BlockFlags::NONE, None), (20, 10, G | OM, Some(10))]);
    assert_eq!(maps(&manifest)[0].2, vec![(10, 10, Some(10), GapCause::Omitted {}, 0)]);
}

// ---- T11a: determinism ----

#[test]
fn nx_09_a_simulation_gated_decimated_run_reproduces() {
    let _guard = guard();
    // The source's own clock, a timed request at its origin, an omitted leading span, an input gap and a change of clock; a decimator by 2 with two capture Sinks. Two Runs in one directory.
    let temp = rig::TempDir::new("t11a");
    let script = json!([
        [clock(ORIGIN, 3), json!({ "op": "capture", "output": "timed", "samples": 60, "at": ORIGIN }), block(0, 100)],
        [block(100, 50), block_with(160, 40, &["gap"], Some(10))],
        [json!({ "op": "end", "at": ORIGIN + 600 }), clock(ORIGIN + 3_000, 3), block(0, 60)],
    ]);
    let mut shape = Shape::new(script, "decimator", [closed(0, 40), vec![(stream_clock::params::FACTOR, json!(2))]].concat());
    shape.sinks = vec![("timed", None), ("own", Some(100_000))];
    let mut runs = Vec::new();
    for _ in 0..2 {
        TAPPED.lock().unwrap().clear();
        SUBMITTED.lock().unwrap().clear();
        let manifest = run(&carrier(&temp, &shape));
        clean_stop(&manifest);
        runs.push((manifest, SUBMITTED.lock().unwrap().clone(), heads(&tapped())));
    }
    let (first, second) = (&runs[0], &runs[1]);
    assert_eq!(rig::determinism_projection(&first.0), rig::determinism_projection(&second.0));
    // Not vacuous: two port clocks for the one change, one submitted request, one `CAPTURE_WRITTEN` per Sink and the one that answers the request names its Action; the expected gaps.
    for (manifest, submitted, tap) in &runs {
        assert_eq!(port_records(manifest, "prod").len(), 2);
        assert_eq!(submitted, &vec![stream_clock::Submitted { output: "timed".into(), samples: 60, at: ORIGIN }]);
        let written = support::delivered_of(manifest, "sink.CAPTURE_WRITTEN");
        assert_eq!(written.len(), 2);
        assert_eq!(written.iter().filter(|e| e.payload.get("action").is_some_and(|a| !a.is_null())).count(), 1, "{written:?}");
        // out: (20, 30 samples, G|OM, lost 20), (50, 25), (80, 20, G, lost 5), then Y's block, closed for its first 40 samples: (20, 10, omission).
        assert_eq!(tap.iter().map(|h| (h.0, h.1, h.2, h.3)).collect::<Vec<_>>(), vec![(20, 30, G | OM, Some(20)), (50, 25, BlockFlags::NONE, None), (80, 20, G, Some(5)), (20, 10, G | OM, Some(20))]);
        let timed = artifact(manifest, "timed");
        assert_eq!(
            timed.continuity.iter().map(|m| (ticks(m.first), m.gaps.iter().map(gap_of).collect::<Vec<_>>())).collect::<Vec<_>>(),
            vec![(0, vec![(0, 20, Some(20), GapCause::Omitted {}, 0), (75, 5, Some(5), GapCause::Stream {}, 0)])]
        );
    }
    assert_eq!(first.1, second.1, "the component-submitted request is the same in both Runs");
}
