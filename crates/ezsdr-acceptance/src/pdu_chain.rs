//! Phase 10 stage D1's test components (Vision §58 #9's remainder): a detector that turns a PING into one PDU, and a component that answers a PDU with a timed PONG whose content follows the PDU's.
//! Both are application logic on the native Executor's component ABI and not shipped (the crate is `publish = false`). The answering component has two modes: choosing (the default: one of two declared inputs) and, since stage G,
//! generating (`generate` sets the base length: it makes the PONG's waveform from the PDU's class and `seq` and pushes it with its bytes, MA-14a, RS-44b).
//!
//! The detector reads a receive port of `ezsdr.stream.cf32` and, like the Phase 5 responder, hears a PING as the first sample whose power exceeds `threshold` after `rearm_samples` quiet ones. It
//! publishes a 2-octet PDU `[class, seq]` of `ezsdr.pdu.bytes` (SC-34) on every link of its `frames` port: `class` is 1 when that first sample's power is at least `class_threshold`, else 0; `seq`
//! counts detections modulo 256. The PDU refers to the PING's first sample, on the receive SampleClock, direction `Rx`. It counts the quiet in samples delivered, as the responder does (`responder.rs`), so a receive gap shortens nothing. It reads channel 0 only, and a block whose channel 0 is not valid fails the detector's step (it hears no PING in samples a Provider marked invalid). A `Full` link fails the detector's step, so the Run fails visibly: nothing here drops a PDU silently.
//!
//! The answering component reads a `frames` port and, for each PDU in link order, hands its Executor a `TxBurst` of the waveform its first octet selects (`waveform0` for class 0, `waveform1` for class 1), `turnaround_ns`
//! after the PDU's `first_sample_time`. Generating, it hands over `pong_bytes(class, seq, base_len)` instead. It applies no ordering, uniqueness or time arithmetic to the PDUs (SC-34).

use std::sync::Arc;

use ezsdr_exec_native::{Component, ComponentContext, Implementation, Out, Params};
use ezsdr_hostmem::HOST_MEMORY;
use ezsdr_kernel::contract::DataContractId;
use ezsdr_kernel::event::Target;
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::manifest::InputRef;
use ezsdr_kernel::module_api::{Endpoint, GeneratedWaveform, ModuleError, StepOutcome};
use ezsdr_kernel::spec::{Scalar, Value};
use ezsdr_kernel::stream::{BlockFlags, BlockHeader, ChannelMask, DataLink, Direction, LatePolicy, PublishOutcome, SampleBlock};
use ezsdr_kernel::time::{ClockRegistry, Duration, TimePoint};
use serde_json::{Value as Json, json};

/// The detector's implementation id.
pub const DETECT_ID: &str = "ezsdr.acceptance.pdu_detector";
/// The answering component's implementation id.
pub const ANSWER_ID: &str = "ezsdr.acceptance.pdu_answer";

/// The parameter keys, under the native Executor's `ext.` prefix (MA-34).
pub mod params {
    /// The detector: power above which a sample is a PING, `re² + im²` (num).
    pub const THRESHOLD: &str = "ext.ezsdr.exec.native.pdu.threshold";
    /// The detector: power from which a PING is class 1 (num).
    pub const CLASS_THRESHOLD: &str = "ext.ezsdr.exec.native.pdu.class_threshold";
    /// The detector: quiet samples after which the next PING is detected (int).
    pub const REARM_SAMPLES: &str = "ext.ezsdr.exec.native.pdu.rearm_samples";
    /// The answering component: from the PDU's instant to the PONG's target, in nanoseconds (int).
    pub const TURNAROUND_NS: &str = "ext.ezsdr.exec.native.pdu.turnaround_ns";
    /// The answering component: the transmit stream as a resource target, `<resource>/<path>` (str).
    pub const TARGET: &str = "ext.ezsdr.exec.native.pdu.target";
    /// The answering component: when present, the base length of the PONG it generates from the PDU instead of choosing a declared input (int, samples; see `generate`).
    pub const GENERATE_LEN: &str = "ext.ezsdr.exec.native.pdu.generate_len";
    /// The answering component: the class-0 PONG's content hash, one of the Spec's inputs (str).
    pub const WAVEFORM_0: &str = "ext.ezsdr.exec.native.pdu.waveform0";
    /// The answering component: the class-1 PONG's content hash, one of the Spec's inputs (str).
    pub const WAVEFORM_1: &str = "ext.ezsdr.exec.native.pdu.waveform1";
    /// The answering component: `send_asap_and_flag` or `drop_and_flag` (str).
    pub const LATE_POLICY: &str = "ext.ezsdr.exec.native.pdu.late_policy";
}

/// The bytes of the PONG a generating component makes for the PDU `[class, seq]`: `base_len + 200 * class` samples of one channel, every sample `((256 * class + seq + 1) / 1024, 0)` as little-endian f32 pairs. The
/// magnitude (the channel rotates the phase) tells the PDU, at most 0.5 for any `seq` (exactly 0.5 for class 1, seq 255), and two PDUs of one class differ. The tests write the expected bytes out themselves.
pub fn pong_bytes(class: u8, seq: u8, base_len: usize) -> Vec<u8> {
    let re = (256.0 * f32::from(class) + f32::from(seq) + 1.0) / 1024.0;
    let mut bytes = Vec::new();
    for _ in 0..base_len + 200 * usize::from(class) {
        bytes.extend_from_slice(&re.to_le_bytes());
        bytes.extend_from_slice(&0.0_f32.to_le_bytes());
    }
    bytes
}

/// The detector's implementation hash.
pub fn detector_hash() -> ContentHash {
    ContentHash::of_bytes(b"ezsdr.acceptance.pdu_detector 1.0.0")
}

/// The answering component's implementation hash.
pub fn answer_hash() -> ContentHash {
    ContentHash::of_bytes(b"ezsdr.acceptance.pdu_answer 1.0.0")
}

/// The compiled-in detector.
pub fn detector() -> Implementation {
    Implementation { id: DETECT_ID.to_owned(), hash: detector_hash(), make: || Box::new(Detector::default()) }
}

/// The compiled-in answering component.
pub fn answer() -> Implementation {
    Implementation { id: ANSWER_ID.to_owned(), hash: answer_hash(), make: || Box::new(Answer::default()) }
}

/// Both, for the rig's assembly of the native Executor.
pub fn implementations() -> Vec<Implementation> {
    vec![detector(), answer()]
}

fn param<'a>(ctx: &'a ComponentContext, key: &str) -> Result<&'a Value, ModuleError> {
    ctx.descriptor.params.iter().find(|p| p.key.as_str() == key).map(|p| &p.default).ok_or_else(|| ModuleError::rejected(format!("pdu chain: parameter {key} is missing")))
}

fn wrong(key: &str) -> ModuleError {
    ModuleError::rejected(format!("pdu chain: parameter {key} has the wrong kind"))
}

fn number(ctx: &ComponentContext, key: &str) -> Result<f64, ModuleError> {
    match param(ctx, key)? {
        Value::Scalar(Scalar::Num(v)) => Ok(v.get()),
        Value::Scalar(Scalar::Int(v)) => Ok(*v as f64),
        _ => Err(wrong(key)),
    }
}

fn int(ctx: &ComponentContext, key: &str) -> Result<i64, ModuleError> {
    match param(ctx, key)? {
        Value::Scalar(Scalar::Int(v)) => Ok(*v),
        _ => Err(wrong(key)),
    }
}

fn optional_int(ctx: &ComponentContext, key: &str) -> Result<Option<i64>, ModuleError> {
    ctx.descriptor.params.iter().any(|p| p.key.as_str() == key).then(|| int(ctx, key)).transpose()
}

fn text<'a>(ctx: &'a ComponentContext, key: &str) -> Result<&'a str, ModuleError> {
    match param(ctx, key)? {
        Value::Scalar(Scalar::Str(v)) => Ok(v),
        _ => Err(wrong(key)),
    }
}

// ---- the detector ----

#[derive(Default)]
struct Detector {
    rx: Option<Arc<dyn DataLink>>,
    frames: Vec<Arc<dyn DataLink>>,
    threshold: f64,
    class_threshold: f64,
    rearm: u64,
    /// Quiet samples since the last loud one: a PING is detected once, when this has reached `rearm`.
    quiet: u64,
    seq: u8,
}

impl Component for Detector {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.threshold = number(&ctx, params::THRESHOLD)?;
        self.class_threshold = number(&ctx, params::CLASS_THRESHOLD)?;
        let rearm = int(&ctx, params::REARM_SAMPLES)?;
        if rearm < 1 {
            return Err(ModuleError::rejected("detector: rearm must be ≥ 1"));
        }
        self.rearm = rearm as u64;
        self.quiet = self.rearm;
        for attached in &ctx.links {
            match (&attached.endpoint, attached.port.as_str()) {
                (Endpoint::StreamIn(link), "rx") => self.rx = Some(link.clone()),
                (Endpoint::StreamOut(link), "frames") => self.frames.push(link.clone()),
                _ => return Err(ModuleError::rejected(format!("detector: unexpected link end on port {}", attached.port))),
            }
        }
        if self.rx.is_none() || self.frames.is_empty() {
            return Err(ModuleError::rejected("detector: port rx or port frames is not linked"));
        }
        Ok(())
    }

    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let rx = self.rx.clone().expect("prepared");
        let mut progressed = false;
        while let Some((block, _)) = rx.receive() {
            progressed = true;
            let header = block.header();
            let bytes = block.host_bytes().ok_or_else(|| ModuleError::rejected("detector: a block is not in host memory"))?;
            // The detector reads channel 0 only, so a block whose channel 0 is not valid is not data it can read: the step fails rather than hear a PING in samples a Provider marked invalid.
            if !header.valid.is_set(0) {
                return Err(ModuleError::rejected("detector: channel 0 of a block is not valid"));
            }
            let first = header.first_sample_time;
            for k in 0..header.len as usize {
                // Channel 0 of SC-4's planar cf32 layout.
                let at = k * 8;
                let re = f64::from(f32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes")));
                let im = f64::from(f32::from_le_bytes(bytes[at + 4..at + 8].try_into().expect("four bytes")));
                let power = re.powi(2) + im.powi(2);
                if power <= self.threshold {
                    self.quiet = self.quiet.saturating_add(1);
                    continue;
                }
                if self.quiet >= self.rearm {
                    let heard = first.checked_add(Duration::new(first.domain(), k as i64)).map_err(|error| ModuleError::rejected(format!("detector: {error}")))?;
                    self.emit(heard, u8::from(power >= self.class_threshold))?;
                }
                self.quiet = 0;
            }
        }
        Ok(StepOutcome { progressed })
    }

    fn cleanup(&mut self) {
        self.rx = None;
        self.frames.clear();
    }
}

impl Detector {
    /// Publishes the PDU `[class, seq]` referring to `heard`, on every `frames` link; a link that refuses it as full fails the step, a visible Run failure.
    fn emit(&mut self, heard: TimePoint, class: u8) -> Result<(), ModuleError> {
        let header = BlockHeader {
            first_sample_time: heard,
            len: 2,
            channels: 1,
            direction: Direction::Rx,
            valid: ChannelMask::full(1),
            flags: BlockFlags::NONE,
            lost: None,
            contract: DataContractId::parse("ezsdr.pdu.bytes").expect("a valid contract id"),
        };
        let bytes: Arc<[u8]> = vec![class, self.seq].into();
        self.seq = self.seq.wrapping_add(1);
        let block = Arc::new(SampleBlock::new_host(header, HOST_MEMORY, bytes, 1).map_err(|error| ModuleError::rejected(format!("detector: {error}")))?);
        for link in &self.frames {
            if link.publish(block.clone()) == PublishOutcome::Full {
                return Err(ModuleError::rejected("detector: the PDU link is full (SC-20a)"));
            }
        }
        Ok(())
    }
}

// ---- the answering component ----

#[derive(Default)]
struct Answer {
    frames: Option<Arc<dyn DataLink>>,
    clocks: Option<Arc<ClockRegistry>>,
    turnaround_ns: i64,
    target: Option<Target>,
    waveforms: Vec<InputRef>,
    /// The base length of the generated PONG; `None` chooses among `waveforms`.
    generate: Option<usize>,
    late_policy: Option<LatePolicy>,
}

impl Component for Answer {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.turnaround_ns = int(&ctx, params::TURNAROUND_NS)?;
        if self.turnaround_ns < 0 {
            return Err(ModuleError::rejected("answer: turnaround must be ≥ 0"));
        }
        self.target = Some(crate::responder::target_of(text(&ctx, params::TARGET)?).ok_or_else(|| wrong(params::TARGET))?);
        self.late_policy = Some(crate::responder::late_policy_of(text(&ctx, params::LATE_POLICY)?).ok_or_else(|| wrong(params::LATE_POLICY))?);
        self.generate = match optional_int(&ctx, params::GENERATE_LEN)? {
            Some(len) if len >= 1 => Some(len as usize),
            Some(_) => return Err(ModuleError::rejected("answer: generate_len must be ≥ 1")),
            None => None,
        };
        for (key, id) in [(params::WAVEFORM_0, "pong0"), (params::WAVEFORM_1, "pong1")].into_iter().filter(|_| self.generate.is_none()) {
            let hash = crate::responder::content_hash(text(&ctx, key)?).ok_or_else(|| wrong(key))?;
            self.waveforms.push(crate::responder::input_ref(&ctx, hash, id).map_err(|reason| ModuleError::rejected(format!("answer: {reason}")))?);
        }
        for attached in &ctx.links {
            match (&attached.endpoint, attached.port.as_str()) {
                (Endpoint::StreamIn(link), "frames") => self.frames = Some(link.clone()),
                _ => return Err(ModuleError::rejected(format!("answer: unexpected link end on port {}", attached.port))),
            }
        }
        if self.frames.is_none() {
            return Err(ModuleError::rejected("answer: port frames is not linked"));
        }
        self.clocks = Some(ctx.clocks.clone());
        Ok(())
    }

    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let frames = self.frames.clone().expect("prepared");
        let clocks = self.clocks.clone().expect("prepared");
        let mut progressed = false;
        while let Some((block, _)) = frames.receive() {
            progressed = true;
            let bytes = block.host_bytes().ok_or_else(|| ModuleError::rejected("answer: a PDU is not in host memory"))?;
            let class = bytes[0] as usize;
            // Generating, the PONG is made here from the PDU and pushed with its bytes; choosing, it is the declared input the class names.
            let (waveform, generated) = match self.generate {
                Some(base_len) => {
                    if bytes.len() != 2 || bytes[0] > 1 {
                        return Err(ModuleError::rejected(format!("answer: a PDU is not [class, seq] with class 0 or 1 (generating): {bytes:?}")));
                    }
                    let made = GeneratedWaveform::new(pong_bytes(bytes[0], bytes[1], base_len));
                    (made.reference(), Some(made))
                }
                None => (self.waveforms.get(class).ok_or_else(|| ModuleError::rejected(format!("answer: no PONG for class {class}")))?.clone().into(), None),
            };
            let burst = crate::responder::timed_burst(
                "answer",
                &clocks,
                block.header().first_sample_time,
                self.turnaround_ns,
                self.target.as_ref().expect("prepared"),
                waveform,
                self.late_policy.expect("prepared"),
            )?;
            match generated {
                Some(made) => out.push_generated(burst, &made),
                None => out.push(burst),
            }
        }
        Ok(StepOutcome { progressed })
    }

    fn cleanup(&mut self) {
        self.frames = None;
        self.clocks = None;
    }
}

// ---- the carrier rewrite ----

/// Rewrites a `ping_pong` Spec and its BindingProfile (or a carrier of the same shape): the component `responder` becomes the pair `detect` (`rx` in, `frames` out) and `answer` (`frames` in), joined by a
/// `block` link of capacity 16, and the receive link that fed `responder` feeds `detect`. `pongs` are the class-0 and class-1 PONG waveforms (both become Spec inputs, their bytes the caller's); the
/// detector keeps the responder's `threshold` and `rearm_samples`, the answering component its `turnaround_ns`, `target` and `late_policy`. `producer` stands in for the detector when given: a test component with
/// the same two ports (it reads the same parameters or none).
pub fn chain(spec: &mut Json, profile: &mut Json, pongs: [&InputRef; 2], class_threshold: f64, producer: Option<&Implementation>) {
    let responder = spec["graph"]["components"].as_object_mut().expect("a graph").remove("responder").expect("the Spec has a responder");
    let default_of = |key: &str| responder["params"].as_array().unwrap().iter().find(|p| p["key"] == key).unwrap_or_else(|| panic!("the responder has no parameter {key}"))["default"].clone();
    let declare = |key: &str, default: Json| json!({ "key": key, "schema": {}, "default": default });
    let (producer_id, producer_hash) = producer.map_or((DETECT_ID.to_owned(), detector_hash()), |p| (p.id.clone(), p.hash.clone()));
    // The detector transforms samples into PDUs and submits no Action; the responder submits Actions (MA-36).
    let component = |id: &str, ports: Json, params: Vec<Json>, implementation: (&str, &ContentHash)| {
        json!({
            "id": id, "ports": ports, "params": params, "timing": {},
            "requires": { "executor_kind": "ezsdr.exec.native" },
            "impl": { "kind": "ezsdr.impl.native", "id": implementation.0, "hash": implementation.1 }
        })
    };
    spec["graph"]["components"]["detect"] = component(
        "detect",
        json!([{ "name": "rx", "direction": "in", "contract": "ezsdr.stream.cf32" }, { "name": "frames", "direction": "out", "contract": "ezsdr.pdu.bytes" }]),
        vec![
            declare(params::THRESHOLD, default_of("ext.ezsdr.exec.native.ping.threshold")),
            declare(params::CLASS_THRESHOLD, json!(class_threshold)),
            declare(params::REARM_SAMPLES, default_of("ext.ezsdr.exec.native.ping.rearm_samples")),
        ],
        (&producer_id, &producer_hash),
    );
    spec["graph"]["components"]["answer"] = component(
        "answer",
        json!([{ "name": "frames", "direction": "in", "contract": "ezsdr.pdu.bytes" }]),
        vec![
            declare(params::TURNAROUND_NS, default_of("ext.ezsdr.exec.native.ping.turnaround_ns")),
            declare(params::TARGET, default_of("ext.ezsdr.exec.native.ping.target")),
            declare(params::WAVEFORM_0, json!(pongs[0].hash)),
            declare(params::WAVEFORM_1, json!(pongs[1].hash)),
            declare(params::LATE_POLICY, default_of("ext.ezsdr.exec.native.ping.late_policy")),
        ],
        (ANSWER_ID, &answer_hash()),
    );
    // The receive link of the responder now ends at `detect`; the PDU link joins the pair.
    let links = spec["graph"]["links"].as_array_mut().expect("graph links");
    let fed = links.iter_mut().find(|link| link["to"]["component"] == "responder").expect("a link into the responder");
    fed["to"] = json!({ "component": "detect", "port": "rx" });
    links.push(json!({ "from": { "component": "detect", "port": "frames" }, "to": { "component": "answer", "port": "frames" }, "policy": "block", "capacity": 16 }));
    let inputs = spec["inputs"].as_array_mut().expect("Spec inputs");
    for pong in pongs {
        if !inputs.iter().any(|input| input["hash"] == json!(pong.hash)) {
            inputs.push(serde_json::to_value(pong).expect("an InputRef serialises"));
        }
    }
    // The profile: the same two components in the Island, and a placement for each of the two links.
    let placements = &mut profile["placements"];
    let components = placements["islands"][0]["components"].as_array_mut().expect("an Island");
    let entry = components.iter().position(|c| c["component"] == "responder").expect("the responder is placed");
    let domain = components.remove(entry)["memory_domain"].clone();
    for id in ["detect", "answer"] {
        components.push(json!({ "component": id, "memory_domain": domain }));
    }
    let links = placements["links"].as_array_mut().expect("link placements");
    let fed = links.iter_mut().find(|link| link["to"]["component"] == "responder").expect("a placement into the responder");
    fed["to"] = json!({ "component": "detect", "port": "rx" });
    let module = fed["link"].clone();
    links.push(json!({ "link": module, "from": { "component": "detect", "port": "frames" }, "to": { "component": "answer", "port": "frames" } }));
}

/// Makes the answering component of a chained Spec generate its PONG from the PDU (`pong_bytes`, `base_len` samples for class 0) instead of choosing a declared input.
pub fn generate(spec: &mut Json, base_len: i64) {
    spec["graph"]["components"]["answer"]["params"].as_array_mut().expect("the chain's answering component").push(json!({ "key": params::GENERATE_LEN, "schema": {}, "default": base_len }));
}
