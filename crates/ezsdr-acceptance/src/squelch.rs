//! The example embedding server's component (spec 16 EA-7, Phase 10 stage F3): a **squelch** that passes the blocks of its one-channel `cf32` input in which some sample's power
//! `re² + im²` exceeds `threshold`, and leaves the others out. It publishes its own SampleClock as a port clock and reports what it left out as an omission (`GAP_BEFORE | OMITTED`,
//! SC-13), unless the input itself lost samples, which then dominates; both are `stream_clock::Producer`'s rules, which this shell reuses.
//!
//! The threshold is a parameter declared `block_boundary` (`ext.ezsdr.exec.native.squelch.threshold`, a number): a Session sets it with `SetParameter`, and a block reads it at its first sample.
//! It is a demonstration of a component a Session feeds a Sink from, not a product API (README). It decides per block, so a block with one loud sample passes whole.

use std::sync::Arc;

use ezsdr_exec_native::{Component, ComponentContext, Implementation, Out, Params};
use ezsdr_kernel::contract::PortRef;
use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::module_api::{Endpoint, ModuleError, StepOutcome, StopMode};
use ezsdr_kernel::spec::{Ident, Scalar, Value};
use ezsdr_kernel::stream::DataLink;
use ezsdr_kernel::time::TimePoint;

use crate::stream_clock::Producer;

/// The implementation id a `session_spec`'s `impl.id` names.
pub const IMPL_ID: &str = "ezsdr.acceptance.squelch";

/// The implementation hash a `session_spec`'s `impl.hash` names.
pub fn impl_hash() -> ContentHash {
    ContentHash::of_bytes(b"ezsdr.acceptance.squelch 1.0.0")
}

/// The threshold's key, under the native Executor's `ext.` prefix (MA-34): the power above which a sample opens its block (num).
pub const THRESHOLD: &str = "ext.ezsdr.exec.native.squelch.threshold";

/// The compiled-in implementation, for [`ezsdr_exec_native::NativeExecutor::new`].
pub fn implementation() -> Implementation {
    Implementation { id: IMPL_ID.to_owned(), hash: impl_hash(), make: || Box::new(Squelch::default()) }
}

#[derive(Default)]
struct Squelch {
    rx: Option<Arc<dyn DataLink>>,
    out: Vec<Arc<dyn DataLink>>,
    producer: Option<Producer>,
}

fn rejected(what: impl std::fmt::Display) -> ModuleError {
    ModuleError::rejected(format!("squelch: {what}"))
}

fn power_threshold(value: &Value) -> Result<f64, ModuleError> {
    match value {
        Value::Scalar(Scalar::Num(v)) => Ok(v.get()),
        Value::Scalar(Scalar::Int(v)) => Ok(*v as f64),
        _ => Err(rejected(format!("parameter {THRESHOLD} must be a number"))),
    }
}

impl Component for Squelch {
    fn prepare(&mut self, ctx: ComponentContext) -> Result<(), ModuleError> {
        let declared = ctx.descriptor.params.iter().find(|p| p.key.as_str() == THRESHOLD).ok_or_else(|| rejected(format!("parameter {THRESHOLD} is missing")))?;
        power_threshold(&declared.default)?;
        let rx = ctx.descriptor.ports.iter().find(|port| port.name.as_str() == "rx").ok_or_else(|| rejected("port rx is not declared"))?;
        if rx.contract.as_str() != "ezsdr.stream.cf32" {
            return Err(rejected(format!("port rx carries {}, and the squelch reads ezsdr.stream.cf32", rx.contract)));
        }
        for attached in &ctx.links {
            match (&attached.endpoint, attached.port.as_str()) {
                (Endpoint::StreamIn(link), "rx") => self.rx = Some(link.clone()),
                (Endpoint::StreamOut(link), "out") => self.out.push(link.clone()),
                _ => return Err(rejected(format!("unexpected link end on port {}", attached.port))),
            }
        }
        if self.rx.is_none() || self.out.is_empty() {
            return Err(rejected("port rx or port out is not linked"));
        }
        let port = PortRef { component: ctx.descriptor.id.clone(), port: Ident::parse("out").expect("a valid port name") };
        self.producer = Some(Producer::new(ctx.clocks.clone(), port, 1, None));
        Ok(())
    }

    fn step(&mut self, _until: TimePoint, params: &Params<'_>, _out: &mut Out) -> Result<StepOutcome, ModuleError> {
        let (rx, producer) = (self.rx.clone().expect("prepared"), self.producer.as_mut().expect("prepared"));
        let mut progressed = false;
        while let Some((block, carry)) = rx.receive() {
            progressed = true;
            let header = block.header();
            let bytes = block.host_bytes().ok_or_else(|| rejected("a block is not in host memory"))?;
            // One block, one threshold: read at the block's first sample (UC-4), so an update never splits a block.
            let threshold = power_threshold(params.value(THRESHOLD, header.first_sample_time)?)?;
            let open = bytes.chunks_exact(8).take(header.len as usize).any(|sample| {
                let re = f32::from_le_bytes(sample[..4].try_into().expect("four bytes"));
                let im = f32::from_le_bytes(sample[4..].try_into().expect("four bytes"));
                f64::from(re).powi(2) + f64::from(im).powi(2) > threshold
            });
            producer.consume_squelched(&block, carry, &self.out, open)?;
        }
        Ok(StepOutcome { progressed })
    }

    fn accepts(&self, key: &str, value: &Value) -> bool {
        key != THRESHOLD || power_threshold(value).is_ok()
    }

    fn stop(&mut self, _mode: StopMode) -> Result<(), ModuleError> {
        self.producer.as_mut().map_or(Ok(()), Producer::stop)
    }

    fn cleanup(&mut self) {
        self.rx = None;
        self.out.clear();
        self.producer = None;
    }
}
