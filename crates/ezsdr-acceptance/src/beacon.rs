//! A timer-driven transmitter, the test component of Phase 10 stage C: it has no ports and
//! hears nothing, so its only input is the timers its Spec and itself set (NX-12).
//!
//! A scheduled `set_timer` starts it. Each `on_timer(token, at)` hands its Executor a `TxBurst`
//! of its waveform at `at` plus a lead (plus the stagger for each token after the first), and, while
//! `token < count`, a `SetTimer` for itself at `at` plus the period, with `token + 1`. The instants
//! are derived from `at`; the period's value is the one in effect at the step's `until` (UC-5). Lead,
//! stagger and period are whole microseconds in the tests, so admission's conversion onto the
//! transmit clock is exact.

use std::sync::Arc;

use ezsdr_exec_native::{Component, ComponentContext, Implementation, Out, Params};
use ezsdr_kernel::event::{Action, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::manifest::ArtifactRef;
use ezsdr_kernel::module_api::{ModuleError, StepOutcome};
use ezsdr_kernel::spec::{Ident, Namespace, Scalar, Value};
use ezsdr_kernel::stream::LatePolicy;
use ezsdr_kernel::time::{AbsoluteDeadline, ClockRegistry, Duration, Rescaled, TimePoint};

/// The implementation id a Spec's `impl.id` names.
pub const IMPL_ID: &str = "ezsdr.acceptance.beacon";

/// The implementation hash a Spec's `impl.hash` names.
pub fn impl_hash() -> ContentHash {
    ContentHash::of_bytes(b"ezsdr.acceptance.beacon 1.0.0")
}

/// The compiled-in implementation, for [`ezsdr_exec_native::NativeExecutor::new`].
pub fn implementation() -> Implementation {
    Implementation { id: IMPL_ID.to_owned(), hash: impl_hash(), make: || Box::new(Beacon::default()) }
}

/// The parameter keys, under the native Executor's `ext.` prefix (MA-34).
pub mod params {
    /// The transmit stream as a resource target, `<resource>/<path>` (str, fixed).
    pub const TARGET: &str = "ext.ezsdr.exec.native.beacon.target";
    /// The burst waveform's content hash, one of the Spec's inputs (str, fixed).
    pub const WAVEFORM: &str = "ext.ezsdr.exec.native.beacon.waveform";
    /// The last token that sets a further timer (int, fixed).
    pub const COUNT: &str = "ext.ezsdr.exec.native.beacon.count";
    /// From a timer's instant to its burst's target, in nanoseconds (int, fixed).
    pub const LEAD_NS: &str = "ext.ezsdr.exec.native.beacon.lead_ns";
    /// Added to the lead for each token after the first, in nanoseconds (int, fixed): two timers of one instant then book bursts that do not overlap.
    pub const STAGGER_NS: &str = "ext.ezsdr.exec.native.beacon.stagger_ns";
    /// From a timer's instant to the next one, in nanoseconds (int, `atomic_realtime`).
    pub const PERIOD_NS: &str = "ext.ezsdr.exec.native.beacon.period_ns";
}

#[derive(Default)]
struct Beacon {
    me: Option<Ident>,
    clocks: Option<Arc<ClockRegistry>>,
    target: Option<Target>,
    waveform: Option<ArtifactRef>,
    count: u64,
    lead_ns: i64,
    stagger_ns: i64,
}

fn param<'a>(ctx: &'a ComponentContext, key: &str) -> Result<&'a Value, ModuleError> {
    ctx.descriptor.params.iter().find(|p| p.key.as_str() == key).map(|p| &p.default).ok_or_else(|| ModuleError::rejected(format!("beacon: parameter {key} is missing")))
}

fn wrong(key: &str) -> ModuleError {
    ModuleError::rejected(format!("beacon: parameter {key} has the wrong kind"))
}

impl Component for Beacon {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        let Value::Scalar(Scalar::Str(target)) = param(&ctx, params::TARGET)? else { return Err(wrong(params::TARGET)) };
        let Value::Scalar(Scalar::Str(hash)) = param(&ctx, params::WAVEFORM)? else { return Err(wrong(params::WAVEFORM)) };
        let Value::Scalar(Scalar::Int(count)) = param(&ctx, params::COUNT)? else { return Err(wrong(params::COUNT)) };
        let Value::Scalar(Scalar::Int(lead)) = param(&ctx, params::LEAD_NS)? else { return Err(wrong(params::LEAD_NS)) };
        let Value::Scalar(Scalar::Int(stagger)) = param(&ctx, params::STAGGER_NS)? else { return Err(wrong(params::STAGGER_NS)) };
        if !matches!(param(&ctx, params::PERIOD_NS)?, Value::Scalar(Scalar::Int(_))) {
            return Err(wrong(params::PERIOD_NS));
        }
        if *count < 0 || *lead < 0 || *stagger < 0 {
            return Err(ModuleError::rejected("beacon: count, lead and stagger must be ≥ 0"));
        }
        let (resource, path) = target.split_once('/').unwrap_or((target, ""));
        let resource = Ident::parse(resource).map_err(|_| wrong(params::TARGET))?;
        self.target = Some(Target::Resource { resource, path: path.to_owned() });
        let hash: ContentHash = serde_json::from_value(serde_json::Value::String(hash.clone())).map_err(|_| wrong(params::WAVEFORM))?;
        let bytes = ctx.inputs.get(&hash).ok_or_else(|| ModuleError::rejected(format!("beacon: the waveform {hash} is not an input of this Run")))?;
        self.waveform = Some(ArtifactRef {
            id: Ident::parse("beacon").expect("a valid artifact id"),
            kind: Namespace::parse("ezsdr.input").expect("a valid artifact kind"),
            uri: format!("mem:{hash}"),
            hash: Some(hash),
            size_bytes: bytes.len() as u64,
            partial: false,
            marks: Vec::new(),
            continuity: Vec::new(),
        });
        self.me = Some(ctx.descriptor.id.clone());
        self.count = *count as u64;
        self.lead_ns = *lead;
        self.stagger_ns = *stagger;
        self.clocks = Some(ctx.clocks.clone());
        Ok(())
    }

    fn step(&mut self, _until: TimePoint, _params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        Ok(StepOutcome { progressed: false })
    }

    fn on_timer(&mut self, token: u64, at: TimePoint, until: TimePoint, params: &Params<'_>, out: &mut Out) -> Result<(), ModuleError> {
        out.push(Action::TxBurst {
            target: self.target.clone().expect("prepared"),
            waveform: self.waveform.clone().expect("prepared").into(),
            repeat: false,
            at: AbsoluteDeadline::new(self.after(at, self.lead_ns.saturating_add(self.stagger_ns.saturating_mul(token.saturating_sub(1) as i64)))?),
            requested_at: None,
            late_policy: LatePolicy::SendAsapAndFlag,
            metadata: Default::default(),
        });
        if token < self.count {
            let Value::Scalar(Scalar::Int(period)) = params.value(params::PERIOD_NS, until)? else { return Err(wrong(params::PERIOD_NS)) };
            out.push(Action::SetTimer { target: Target::Component { component: self.me.clone().expect("prepared") }, at: AbsoluteDeadline::new(self.after(at, *period)?), token: token + 1 });
        }
        Ok(())
    }

    fn cleanup(&mut self) {
        self.clocks = None;
    }
}

impl Beacon {
    /// `at` plus `ns` of host time, in `at`'s own domain, rounded up to a whole tick.
    fn after(&self, at: TimePoint, ns: i64) -> Result<TimePoint, ModuleError> {
        let rejected = |error| ModuleError::rejected(format!("beacon: {error}"));
        let clocks = self.clocks.as_ref().expect("prepared");
        let domain = at.domain();
        let step = match clocks.rescale(Duration::new(ClockDomainId::HOST_MONOTONIC, ns), domain).map_err(rejected)? {
            Rescaled::Exact { duration } => duration,
            Rescaled::Inexact { floor, .. } => floor.checked_add(Duration::new(domain, 1)).map_err(rejected)?,
        };
        at.checked_add(step).map_err(rejected)
    }
}
