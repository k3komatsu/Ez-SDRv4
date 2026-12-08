//! A timer-driven transmitter of generated waveforms, the test component of Phase 10 stage E (RS-44b, MA-14a): like the Beacon it has no ports and its only input is the timers
//! its Spec and itself set, but each burst's waveform is made here, from a script, and pushed with its bytes (`Out::push_generated`) instead of named as an input.
//!
//! The script is a comma-separated list `<name>:<len>` and token `t` takes item `(t - 1) mod n`: the waveform has `len` samples on each of `channels` channels, every sample `(code, 0)`
//! where `code` is the item's name (equal names are equal bytes) or, for the name `seq`, the token (every burst differs). `mode` is `fresh` (a new `GeneratedWaveform` per token), `same` (one
//! waveform made at `prepare` from item 0 and pushed at every token: the `GeneratedWaveform` is shared) or `nan` (the first sample's real part is NaN: a size the Kernel admits and a Provider refuses).
//! A timer at `at` makes a burst at `at` plus the lead plus the stagger for each token after the first, as the Beacon does, and, while `token < count`, the next timer.

use std::sync::Arc;

use ezsdr_exec_native::{Component, ComponentContext, Implementation, Out, Params};
use ezsdr_kernel::event::{Action, Target};
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ClockDomainId;
use ezsdr_kernel::module_api::{GeneratedWaveform, ModuleError, StepOutcome};
use ezsdr_kernel::spec::{Ident, Scalar, Value};
use ezsdr_kernel::stream::LatePolicy;
use ezsdr_kernel::time::{AbsoluteDeadline, ClockRegistry, Duration, Rescaled, TimePoint};

/// The implementation id a Spec's `impl.id` names.
pub const IMPL_ID: &str = "ezsdr.acceptance.generator";

/// The implementation hash a Spec's `impl.hash` names.
pub fn impl_hash() -> ContentHash {
    ContentHash::of_bytes(b"ezsdr.acceptance.generator 1.0.0")
}

/// The compiled-in implementation, for [`ezsdr_exec_native::NativeExecutor::new`].
pub fn implementation() -> Implementation {
    Implementation { id: IMPL_ID.to_owned(), hash: impl_hash(), make: || Box::new(Generator::default()) }
}

/// The parameter keys, under the native Executor's `ext.` prefix (MA-34).
pub mod params {
    /// The transmit stream as a resource target, `<resource>/<path>` (str, fixed).
    pub const TARGET: &str = "ext.ezsdr.exec.native.generator.target";
    /// The script, `<name>:<len>,...` (str, fixed).
    pub const SCRIPT: &str = "ext.ezsdr.exec.native.generator.script";
    /// `fresh`, `same` or `nan` (str, fixed).
    pub const MODE: &str = "ext.ezsdr.exec.native.generator.mode";
    /// Channels of the transmit stream (int, fixed).
    pub const CHANNELS: &str = "ext.ezsdr.exec.native.generator.channels";
    /// The last token that sets a further timer (int, fixed).
    pub const COUNT: &str = "ext.ezsdr.exec.native.generator.count";
    /// From a timer's instant to its burst's target, in nanoseconds (int, fixed).
    pub const LEAD_NS: &str = "ext.ezsdr.exec.native.generator.lead_ns";
    /// Added to the lead for each token after the first, in nanoseconds (int, fixed).
    pub const STAGGER_NS: &str = "ext.ezsdr.exec.native.generator.stagger_ns";
    /// From a timer's instant to the next one, in nanoseconds (int, fixed).
    pub const PERIOD_NS: &str = "ext.ezsdr.exec.native.generator.period_ns";
}

/// The bytes of one script item for `token`: `len` samples on each of `channels` channels, each `(code, 0)` as little-endian f32 pairs. `nan` makes the first real part NaN. The test oracles call it too.
pub fn waveform_bytes(name: &str, len: usize, channels: usize, token: u64, nan: bool) -> Vec<u8> {
    let code = if name == "seq" { token as f32 } else { name.bytes().fold(1_u32, |acc, b| acc.wrapping_mul(31).wrapping_add(u32::from(b)) % 251) as f32 };
    let mut bytes = Vec::with_capacity(len * channels * 8);
    for sample in 0..len * channels {
        let re = if nan && sample == 0 { f32::NAN } else { code };
        bytes.extend_from_slice(&re.to_le_bytes());
        bytes.extend_from_slice(&0.0_f32.to_le_bytes());
    }
    bytes
}

#[derive(Default)]
struct Generator {
    me: Option<Ident>,
    clocks: Option<Arc<ClockRegistry>>,
    target: Option<Target>,
    script: Vec<(String, usize)>,
    mode: String,
    channels: usize,
    shared: Option<GeneratedWaveform>,
    count: u64,
    lead_ns: i64,
    stagger_ns: i64,
}

fn param<'a>(ctx: &'a ComponentContext, key: &str) -> Result<&'a Value, ModuleError> {
    ctx.descriptor.params.iter().find(|p| p.key.as_str() == key).map(|p| &p.default).ok_or_else(|| ModuleError::rejected(format!("generator: parameter {key} is missing")))
}

fn wrong(key: &str) -> ModuleError {
    ModuleError::rejected(format!("generator: parameter {key} has the wrong kind"))
}

impl Component for Generator {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        let Value::Scalar(Scalar::Str(target)) = param(&ctx, params::TARGET)? else { return Err(wrong(params::TARGET)) };
        let Value::Scalar(Scalar::Str(script)) = param(&ctx, params::SCRIPT)? else { return Err(wrong(params::SCRIPT)) };
        let Value::Scalar(Scalar::Str(mode)) = param(&ctx, params::MODE)? else { return Err(wrong(params::MODE)) };
        let Value::Scalar(Scalar::Int(channels)) = param(&ctx, params::CHANNELS)? else { return Err(wrong(params::CHANNELS)) };
        let Value::Scalar(Scalar::Int(count)) = param(&ctx, params::COUNT)? else { return Err(wrong(params::COUNT)) };
        let Value::Scalar(Scalar::Int(lead)) = param(&ctx, params::LEAD_NS)? else { return Err(wrong(params::LEAD_NS)) };
        let Value::Scalar(Scalar::Int(stagger)) = param(&ctx, params::STAGGER_NS)? else { return Err(wrong(params::STAGGER_NS)) };
        let Value::Scalar(Scalar::Int(period)) = param(&ctx, params::PERIOD_NS)? else { return Err(wrong(params::PERIOD_NS)) };
        if *count < 0 || *lead < 0 || *stagger < 0 || *period < 0 || *channels < 1 || !["fresh", "same", "nan"].contains(&mode.as_str()) {
            return Err(ModuleError::rejected("generator: count, lead, stagger and period must be >= 0, channels >= 1 and mode fresh, same or nan"));
        }
        let (resource, path) = target.split_once('/').unwrap_or((target, ""));
        self.target = Some(Target::Resource { resource: Ident::parse(resource).map_err(|_| wrong(params::TARGET))?, path: path.to_owned() });
        self.script = script
            .split(',')
            .map(|item| item.split_once(':').and_then(|(name, len)| len.parse::<usize>().ok().map(|len| (name.to_owned(), len))).ok_or_else(|| wrong(params::SCRIPT)))
            .collect::<Result<_, _>>()?;
        self.mode = mode.clone();
        self.channels = *channels as usize;
        self.shared = (self.mode == "same").then(|| GeneratedWaveform::new(waveform_bytes(&self.script[0].0, self.script[0].1, self.channels, 1, false)));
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
        if token == 0 {
            return Err(ModuleError::rejected("generator: timer tokens start at 1"));
        }
        let waveform = match &self.shared {
            Some(shared) => shared.clone(),
            None => {
                let (name, len) = &self.script[(token as usize - 1) % self.script.len()];
                GeneratedWaveform::new(waveform_bytes(name, *len, self.channels, token, self.mode == "nan"))
            }
        };
        let burst = Action::TxBurst {
            target: self.target.clone().expect("prepared"),
            waveform: waveform.reference(),
            repeat: false,
            at: AbsoluteDeadline::new(self.after(at, self.lead_ns.saturating_add(self.stagger_ns.saturating_mul(token.saturating_sub(1) as i64)))?),
            requested_at: None,
            late_policy: LatePolicy::SendAsapAndFlag,
            metadata: Default::default(),
        };
        out.push_generated(burst, &waveform);
        if token < self.count {
            let Value::Scalar(Scalar::Int(period)) = params.value(params::PERIOD_NS, until)? else { return Err(wrong(params::PERIOD_NS)) };
            out.push(Action::SetTimer { target: Target::Component { component: self.me.clone().expect("prepared") }, at: AbsoluteDeadline::new(self.after(at, *period)?), token: token + 1 });
        }
        Ok(())
    }

    fn cleanup(&mut self) {
        self.clocks = None;
        self.shared = None;
    }
}

impl Generator {
    /// `at` plus `ns` of host time, in `at`'s own domain, rounded up to a whole tick.
    fn after(&self, at: TimePoint, ns: i64) -> Result<TimePoint, ModuleError> {
        let rejected = |error| ModuleError::rejected(format!("generator: {error}"));
        let clocks = self.clocks.as_ref().expect("prepared");
        let domain = at.domain();
        let step = match clocks.rescale(Duration::new(ClockDomainId::HOST_MONOTONIC, ns), domain).map_err(rejected)? {
            Rescaled::Exact { duration } => duration,
            Rescaled::Inexact { floor, .. } => floor.checked_add(Duration::new(domain, 1)).map_err(rejected)?,
        };
        at.checked_add(step).map_err(rejected)
    }
}
