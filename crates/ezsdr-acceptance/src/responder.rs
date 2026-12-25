//! The Mini Reactive Radio's Reactor (Vision §67 Phase 5, §58 #9): a component that
//! hears a PING on its receive port and answers with a timed PONG.
//!
//! It is application logic, so it speaks only the Kernel contract and the native
//! Executor's component ABI, and names no simulated device (§58 #10). It detects a PING as the
//! first sample whose power exceeds a threshold — the instant a packet detector would
//! report, `k` samples into a block whose first sample has a device time (Vision §23) —
//! and hands its Executor a `TxBurst` of its PONG waveform at that instant plus its
//! turnaround, in the receive stream's SampleClock, which the Executor submits (NX-6).
//! Admission converts the target onto the transmit clock (SC-23a), and the radio decides
//! the burst's lead (MA-14, SC-27). The turnaround is looked up once per block, at the
//! block's first sample, through `params`, so a Spec may declare it `block_boundary` and
//! schedule an update (NX-11, UC-4).
//!
//! What it does not do, being a Mini radio's detector: it reads channel 0 only and ignores
//! per-channel validity (SC-14), and it counts its rearm in samples delivered, so a gap
//! (`GAP_BEFORE`, SC-13) lengthens, in time, the quiet it waits for by the samples the gap
//! lost, and a PING wholly inside a gap is not heard.

use std::sync::Arc;

use ezsdr_exec_native::{Component, ComponentContext, Implementation, Out, Params};
use ezsdr_kernel::event::{Action, Target, WaveformRef};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::manifest::ArtifactRef;
use ezsdr_kernel::module_api::{Endpoint, ModuleError, StepOutcome};
use ezsdr_kernel::spec::{Ident, Namespace, Scalar, Value};
use ezsdr_kernel::stream::{DataLink, LatePolicy};
use ezsdr_kernel::time::{AbsoluteDeadline, ClockRegistry, Duration, TimePoint};

/// The implementation id a Spec's `impl.id` names.
pub const IMPL_ID: &str = "ezsdr.acceptance.ping_responder";

/// The implementation hash a Spec's `impl.hash` names.
pub fn impl_hash() -> ContentHash {
    ContentHash::of_bytes(b"ezsdr.acceptance.ping_responder 1.0.0")
}

/// The compiled-in implementation, for [`ezsdr_exec_native::NativeExecutor::new`].
pub fn implementation() -> Implementation {
    Implementation { id: IMPL_ID.to_owned(), hash: impl_hash(), make: || Box::new(PingResponder::default()) }
}

/// The parameter keys, under the native Executor's `ext.` prefix (MA-34).
pub mod params {
    /// Power above which a sample is a PING, `re² + im²` (num).
    pub const THRESHOLD: &str = "ext.ezsdr.exec.native.ping.threshold";
    /// From the PING's first sample to the PONG's target, in nanoseconds (int); looked up per block through `params` at the block's first sample, and may be `block_boundary`.
    pub const TURNAROUND_NS: &str = "ext.ezsdr.exec.native.ping.turnaround_ns";
    /// Quiet samples after which the next PING is answered (int).
    pub const REARM_SAMPLES: &str = "ext.ezsdr.exec.native.ping.rearm_samples";
    /// The transmit stream as a resource target, `<resource>/<path>` (str).
    pub const TARGET: &str = "ext.ezsdr.exec.native.ping.target";
    /// The PONG waveform's content hash, one of the Spec's inputs (str).
    pub const WAVEFORM: &str = "ext.ezsdr.exec.native.ping.waveform";
    /// `send_asap_and_flag` or `drop_and_flag` (str).
    pub const LATE_POLICY: &str = "ext.ezsdr.exec.native.ping.late_policy";
}

#[derive(Default)]
struct PingResponder {
    link: Option<Arc<dyn DataLink>>,
    clocks: Option<Arc<ClockRegistry>>,
    threshold: f64,
    rearm: u64,
    target: Option<Target>,
    waveform: Option<ArtifactRef>,
    late_policy: Option<LatePolicy>,
    /// Quiet samples seen since the last loud one; the responder answers only once this
    /// reaches `rearm`, so one PING is answered once.
    quiet: u64,
}

fn param<'a>(ctx: &'a ComponentContext, key: &str) -> Result<&'a Value, ModuleError> {
    ctx.descriptor.params.iter().find(|p| p.key.as_str() == key).map(|p| &p.default).ok_or_else(|| ModuleError::rejected(format!("responder: parameter {key} is missing")))
}

fn wrong(key: &str) -> ModuleError {
    ModuleError::rejected(format!("responder: parameter {key} has the wrong kind"))
}

impl Component for PingResponder {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        self.threshold = match param(&ctx, params::THRESHOLD)? {
            Value::Scalar(Scalar::Num(v)) => v.get(),
            Value::Scalar(Scalar::Int(v)) => *v as f64,
            _ => return Err(wrong(params::THRESHOLD)),
        };
        let Value::Scalar(Scalar::Int(turnaround)) = param(&ctx, params::TURNAROUND_NS)? else { return Err(wrong(params::TURNAROUND_NS)) };
        let Value::Scalar(Scalar::Int(rearm)) = param(&ctx, params::REARM_SAMPLES)? else { return Err(wrong(params::REARM_SAMPLES)) };
        let Value::Scalar(Scalar::Str(target)) = param(&ctx, params::TARGET)? else { return Err(wrong(params::TARGET)) };
        let Value::Scalar(Scalar::Str(hash)) = param(&ctx, params::WAVEFORM)? else { return Err(wrong(params::WAVEFORM)) };
        let Value::Scalar(Scalar::Str(policy)) = param(&ctx, params::LATE_POLICY)? else { return Err(wrong(params::LATE_POLICY)) };
        if *turnaround < 0 || *rearm < 1 {
            return Err(ModuleError::rejected("responder: turnaround must be ≥ 0 and rearm ≥ 1"));
        }
        self.rearm = *rearm as u64;
        self.quiet = self.rearm;
        self.target = Some(target_of(target).ok_or_else(|| wrong(params::TARGET))?);
        self.late_policy = Some(late_policy_of(policy).ok_or_else(|| wrong(params::LATE_POLICY))?);
        let hash = content_hash(hash).ok_or_else(|| wrong(params::WAVEFORM))?;
        self.waveform = Some(input_ref(&ctx, hash, "pong").map_err(|reason| ModuleError::rejected(format!("responder: {reason}")))?);
        for attached in &ctx.links {
            match (&attached.endpoint, attached.port.as_str()) {
                (Endpoint::StreamIn(link), "rx") => self.link = Some(link.clone()),
                _ => return Err(ModuleError::rejected(format!("responder: unexpected link end on port {}", attached.port))),
            }
        }
        if self.link.is_none() {
            return Err(ModuleError::rejected("responder: port rx is not linked"));
        }
        self.clocks = Some(ctx.clocks.clone());
        Ok(())
    }

    fn step(&mut self, _until: TimePoint, params: &Params<'_>, out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let Some(link) = self.link.clone() else { return Ok(StepOutcome { progressed: false }) };
        let mut progressed = false;
        while let Some((block, _)) = link.receive() {
            progressed = true;
            let header = block.header();
            let bytes = block.host_bytes().ok_or_else(|| ModuleError::rejected("responder: a block is not in host memory"))?;
            let first = header.first_sample_time;
            // One block, one turnaround: looked up at the block's first sample (UC-4), so an update never splits a block.
            let turnaround_ns = match params.value(params::TURNAROUND_NS, first)? {
                Value::Scalar(Scalar::Int(ns)) if *ns >= 0 => *ns,
                Value::Scalar(Scalar::Int(_)) => return Err(ModuleError::rejected("responder: turnaround must be ≥ 0")),
                _ => return Err(wrong(params::TURNAROUND_NS)),
            };
            for k in 0..header.len as usize {
                // Channel 0 of SC-4's planar cf32 layout.
                let at = k * 8;
                let re = f32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
                let im = f32::from_le_bytes(bytes[at + 4..at + 8].try_into().expect("four bytes"));
                let loud = f64::from(re).powi(2) + f64::from(im).powi(2) > self.threshold;
                if !loud {
                    self.quiet = self.quiet.saturating_add(1);
                    continue;
                }
                if self.quiet >= self.rearm {
                    let heard = first.checked_add(Duration::new(first.domain(), k as i64)).map_err(|error| ModuleError::rejected(format!("responder: {error}")))?;
                    out.push(self.answer(heard, turnaround_ns)?);
                }
                self.quiet = 0;
            }
        }
        Ok(StepOutcome { progressed })
    }

    fn cleanup(&mut self) {
        self.link = None;
        self.clocks = None;
    }
}

impl PingResponder {
    /// The PONG at `heard` plus the turnaround, both in the receive SampleClock.
    fn answer(&self, heard: TimePoint, turnaround_ns: i64) -> Result<Action, ModuleError> {
        timed_burst(
            "responder",
            self.clocks.as_ref().expect("prepared"),
            heard,
            turnaround_ns,
            self.target.as_ref().expect("prepared"),
            self.waveform.clone().expect("prepared").into(),
            self.late_policy.expect("prepared"),
        )
    }
}

/// A resource target, `<resource>/<path>`; `None` when the resource is not an id.
pub(crate) fn target_of(text: &str) -> Option<Target> {
    let (resource, path) = text.split_once('/').unwrap_or((text, ""));
    Some(Target::Resource { resource: Ident::parse(resource).ok()?, path: path.to_owned() })
}

/// `send_asap_and_flag` or `drop_and_flag`; `None` for anything else.
pub(crate) fn late_policy_of(text: &str) -> Option<LatePolicy> {
    match text {
        "send_asap_and_flag" => Some(LatePolicy::SendAsapAndFlag),
        "drop_and_flag" => Some(LatePolicy::DropAndFlag),
        _ => None,
    }
}

/// A content hash written as a string; `None` when it is not one.
pub(crate) fn content_hash(text: &str) -> Option<ContentHash> {
    serde_json::from_value(serde_json::Value::String(text.to_owned())).ok()
}

/// The Run input `hash` names, as an artifact reference called `id`; the error says why there is none.
pub(crate) fn input_ref(ctx: &ComponentContext, hash: ContentHash, id: &str) -> Result<ArtifactRef, String> {
    let bytes = ctx.inputs.get(&hash).ok_or_else(|| format!("the PONG waveform {hash} is not an input of this Run"))?;
    Ok(ArtifactRef {
        id: Ident::parse(id).expect("a valid artifact id"),
        kind: Namespace::parse("ezsdr.input").expect("a valid artifact kind"),
        uri: format!("mem:{hash}"),
        hash: Some(hash),
        size_bytes: bytes.len() as u64,
        partial: false,
        marks: Vec::new(),
        continuity: Vec::new(),
    })
}

/// A `TxBurst` of `waveform` at `target`, `turnaround_ns` after `heard`: the turnaround is rescaled from `host.monotonic` into `heard`'s clock and rounded up to a whole sample (the responder's rule; the
/// PDU chain's Reactor uses it too). `who` prefixes an error.
pub(crate) fn timed_burst(who: &str, clocks: &ClockRegistry, heard: TimePoint, turnaround_ns: i64, target: &Target, waveform: WaveformRef, late_policy: LatePolicy) -> Result<Action, ModuleError> {
    let rejected = |error| ModuleError::rejected(format!("{who}: {error}"));
    let clock = heard.domain();
    let turnaround = clocks.rescale(Duration::new(ClockDomainId::HOST_MONOTONIC, turnaround_ns), clock).map_err(rejected)?;
    let turnaround = match turnaround {
        ezsdr_kernel::time::Rescaled::Exact { duration } => duration,
        ezsdr_kernel::time::Rescaled::Inexact { floor, .. } => floor.checked_add(Duration::new(clock, 1)).map_err(rejected)?,
    };
    let at = heard.checked_add(turnaround).map_err(rejected)?;
    Ok(Action::TxBurst { target: target.clone(), waveform, repeat: false, at: AbsoluteDeadline::new(at), requested_at: None, late_policy, metadata: Default::default() })
}
