//! Clock domains and the registry that allocates and relates them
//! (`01-time-model.md` TM-3, TM-9…TM-13, TM-21).

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::RwLock;

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};

use super::{Duration, ExactConversion, Rational, Rescaled, TimeError, TimePoint};
use crate::contract::PortRef;
use crate::id::{ClockDomainId, ResourceId};
use crate::spec::Namespace;

/// Largest numerator or denominator a `Root` tick rate or a `root_ticks_per_tick`
/// may carry. Without it a rate of 2^40 / (2^40 − 1) is legal under TM-2 and
/// TM-21's cross-product reaches 2^190 (TM-3).
pub const RATIO_TERM_CAP: u64 = 1 << 31;

/// What a domain's tick zero is anchored to (TM-3).
///
/// An epoch a consumer does not know gives it no timing guarantee (OV-12c).
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EpochRef {
    /// Tick zero is 1970-01-01T00:00:00Z.
    Utc1970 {},
    /// Tick zero is whatever set it; the string names the mechanism, for example
    /// `uhd.set_time_now` or `sim.run_start` (Vision §15, §50; OV-23a: a
    /// named example, not a Kernel dependency).
    Arbitrary {
        /// Namespaced name of whatever established the epoch.
        set_by: String,
    },
    /// Tick zero is the PPS edge at which `set_by` set the time, and the root is locked to
    /// the PPS's reference, so every whole second of the root is a PPS edge (TM-3).
    Pps {
        /// Namespaced name of whatever set the time at that edge.
        set_by: String,
    },
}

/// A domain is either a timekeeper of its own or an exact division of one (TM-3).
///
/// A `Derived` domain names a `Root` directly; there are no chains (decision T2).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClockDomainKind {
    /// A timekeeper: a tick rate and what tick zero means.
    Root {
        /// Ticks per second; neither term may exceed 2^31 (TM-3).
        tick_rate: Rational,
        /// What tick zero is anchored to.
        epoch: EpochRef,
    },
    /// An exact division of a root, such as a SampleClock (TM-10, TM-13a).
    Derived {
        /// The `Root` this divides; refused if unknown or itself `Derived` (TM-3).
        root: ClockDomainId,
        /// Root ticks per one tick here; neither term may exceed 2^31 (TM-3).
        root_ticks_per_tick: Rational,
        /// This domain's tick zero, expressed in root ticks (decision T2).
        origin: i64,
    },
}

/// A registered clock domain. Immutable once registered, except that `ended_at`
/// may be set once (TM-12).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClockDomain {
    /// Node-qualified identity (TM-11).
    pub id: ClockDomainId,
    /// Root or Derived, with its rate or ratio (TM-3).
    pub kind: ClockDomainKind,
    /// When the domain stopped advancing, in root ticks; set once, by a rate change (TM-13c).
    pub ended_at: Option<TimePoint>,
}

impl ClockDomain {
    /// A root timekeeper (TM-3).
    pub fn root(id: ClockDomainId, tick_rate: Rational, epoch: EpochRef) -> ClockDomain {
        ClockDomain { id, kind: ClockDomainKind::Root { tick_rate, epoch }, ended_at: None }
    }

    /// An exact division of a root (TM-3).
    pub fn derived(id: ClockDomainId, root: ClockDomainId, root_ticks_per_tick: Rational, origin: i64) -> ClockDomain {
        ClockDomain { id, kind: ClockDomainKind::Derived { root, root_ticks_per_tick, origin }, ended_at: None }
    }

    /// The root of this domain; a `Root` is its own root (TM-4).
    pub fn root_id(&self) -> ClockDomainId {
        match &self.kind {
            ClockDomainKind::Root { .. } => self.id,
            ClockDomainKind::Derived { root, .. } => *root,
        }
    }

    /// `(n, d, origin)`: the root ratio and origin. A `Root` is `(1, 1, 0)` (TM-4).
    fn terms(&self) -> (u64, u64, i64) {
        match &self.kind {
            ClockDomainKind::Root { .. } => (1, 1, 0),
            ClockDomainKind::Derived { root_ticks_per_tick, origin, .. } => (root_ticks_per_tick.num(), root_ticks_per_tick.den(), *origin),
        }
    }
}

/// What owns a SampleClock: a Provider's stream or a component's out port (TM-13a).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SampleClockOwner {
    /// A stream, declared by its Provider through `declare_sample_clock`.
    Stream(ResourceId),
    /// A component's out port, declared by its Executor through `declare_port_clock`.
    Port(PortRef),
}

impl SampleClockOwner {
    /// The owning stream, or `None` for a port clock (TM-13a).
    pub fn stream(&self) -> Option<&ResourceId> {
        match self {
            Self::Stream(stream) => Some(stream),
            Self::Port(_) => None,
        }
    }

    /// The owning out port, or `None` for a stream clock (TM-13a).
    pub fn port(&self) -> Option<&PortRef> {
        match self {
            Self::Stream(_) => None,
            Self::Port(port) => Some(port),
        }
    }
}

/// How far a SampleClock's instants may lie from its device's: a record carries it exactly when the clock's instants are an estimate rather than its device's own count; a Provider writes a bound only when it holds at every start on the clock, and an absent bound is unknown (TM-13d).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClockEstimate {
    /// In root ticks, how far the true instant of a start's sample lies from its instant on the clock (TM-13d).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncertainty_ticks: Option<u64>,
    /// How much that distance grows for a later sample, in parts per 10^9 of `d`, the distance on the clock from the start's sample, rounded up (TM-13d).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift_uncertainty_ppb: Option<u64>,
}

// A derived Deserialize also reads a JSON array as the struct (serde_derive's visit_seq): accept only an object, and refuse unknown and duplicate fields.
impl<'de> Deserialize<'de> for ClockEstimate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        const FIELDS: &[&str] = &["uncertainty_ticks", "drift_uncertainty_ppb"];
        struct Fields;
        impl<'de> de::Visitor<'de> for Fields {
            type Value = ClockEstimate;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object of uncertainty_ticks and drift_uncertainty_ppb (TM-13d)")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<ClockEstimate, A::Error> {
                let (mut ticks, mut drift) = (None, None);
                while let Some(key) = map.next_key::<String>()? {
                    let (name, slot) = match key.as_str() {
                        "uncertainty_ticks" => (FIELDS[0], &mut ticks),
                        "drift_uncertainty_ppb" => (FIELDS[1], &mut drift),
                        _ => return Err(de::Error::unknown_field(&key, FIELDS)),
                    };
                    if slot.is_some() {
                        return Err(de::Error::duplicate_field(name));
                    }
                    *slot = Some(map.next_value::<Option<u64>>()?);
                }
                Ok(ClockEstimate { uncertainty_ticks: ticks.flatten(), drift_uncertainty_ppb: drift.flatten() })
            }
        }
        deserializer.deserialize_map(Fields)
    }
}

/// One SampleClock as the Manifest records it, one per clock, in order, per owner (TM-13d).
///
/// The JSON names exactly one owner: `stream` (a [`ResourceId`]) or `port` (a `{ component, port }`
/// pair); a document with both, neither or an unknown key is refused (TM-13a).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(from = "wire::SampleClockRecord", into = "wire::SampleClockRecord")]
#[schemars(with = "wire::SampleClockRecord")]
pub struct SampleClockRecord {
    /// The stream or out port that owns the clock (TM-13a).
    pub owner: SampleClockOwner,
    /// The SampleClock domain's id (TM-13a).
    pub domain: ClockDomainId,
    /// The root the clock divides (TM-3).
    pub root: ClockDomainId,
    /// Root ticks per sample (TM-13a).
    pub root_ticks_per_tick: Rational,
    /// The root tick of sample zero (TM-13b, TM-13e); an estimate when `estimate` is present (TM-13d).
    pub origin: TimePoint,
    /// The root tick at which the clock stopped: on a rate change (TM-13c), or where its Provider ended it to restart the stream (RM-25) or after a loss (SC-13), or, for a port clock, when its input's clock changed or ended or its component stopped (TM-13f).
    pub ended_at: Option<TimePoint>,
    /// Samples per second, derived by TM-10.
    pub nominal_rate: Rational,
    /// Present exactly when the clock's instants are an estimate (TM-13b, TM-13d, TM-13f).
    pub estimate: Option<ClockEstimate>,
    /// What the clock's owner says of everything on this clock, by namespace; the Kernel reads none of it (TM-13d).
    pub annotations: BTreeMap<Namespace, serde_json::Value>,
}

impl SampleClockRecord {
    /// The owning stream, or `None` for a port clock (TM-13a).
    pub fn stream(&self) -> Option<&ResourceId> {
        self.owner.stream()
    }

    /// The owning out port, or `None` for a stream clock (TM-13a).
    pub fn port(&self) -> Option<&PortRef> {
        self.owner.port()
    }
}

mod wire {
    use super::*;

    /// The wire form of a `SampleClockRecord`, named so that a decode error names the public record (TM-13d).
    ///
    /// The record is a stream's or a port's: exactly one owner key, and no other (TM-13a).
    #[derive(Serialize, Deserialize, schemars::JsonSchema)]
    #[serde(untagged)]
    pub(super) enum SampleClockRecord {
        Stream(#[serde(deserialize_with = "object_only")] StreamWire),
        Port(#[serde(deserialize_with = "object_only")] PortWire),
    }

    // A derived Deserialize also reads a JSON array as the struct (serde_derive's visit_seq), which the schema refuses: accept only an object, delegating to the derive so unknown and duplicate keys stay refused.
    fn object_only<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
        struct Object<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Object<T> {
            type Value = T;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object (TM-13d)")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map))
            }
        }
        deserializer.deserialize_map(Object(std::marker::PhantomData))
    }

    /// A record owned by a stream (TM-13a).
    #[derive(Serialize, Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[schemars(rename = "StreamClockRecord")]
    pub(super) struct StreamWire {
        /// The stream that owns the clock (TM-13a).
        stream: ResourceId,
        /// The SampleClock domain's id (TM-13a).
        domain: ClockDomainId,
        /// The root the clock divides (TM-3).
        root: ClockDomainId,
        /// Root ticks per sample (TM-13a).
        root_ticks_per_tick: Rational,
        /// The root tick of sample zero (TM-13b, TM-13e); an estimate when `estimate` is present (TM-13d).
        origin: TimePoint,
        /// The root tick at which the clock stopped: on a rate change (TM-13c), or where its Provider ended it to restart the stream (RM-25) or after a loss (SC-13).
        ended_at: Option<TimePoint>,
        /// Samples per second, derived by TM-10.
        nominal_rate: Rational,
        /// Present exactly when the clock's instants are an estimate (TM-13b, TM-13d, TM-13f).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        estimate: Option<ClockEstimate>,
        /// What the clock's owner says of everything on this clock, by namespace; the Kernel reads none of it (TM-13d).
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        annotations: BTreeMap<Namespace, serde_json::Value>,
    }

    /// A record owned by a component's out port (TM-13a).
    #[derive(Serialize, Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[schemars(rename = "PortClockRecord")]
    pub(super) struct PortWire {
        /// The out port that owns the clock (TM-13a).
        port: PortRef,
        /// The SampleClock domain's id (TM-13a).
        domain: ClockDomainId,
        /// The root the clock divides (TM-3).
        root: ClockDomainId,
        /// Root ticks per sample (TM-13a).
        root_ticks_per_tick: Rational,
        /// The root tick of sample zero, its input clock's origin (TM-13f); an estimate when `estimate` is present (TM-13d).
        origin: TimePoint,
        /// The root tick at which the clock stopped: when its input's clock changed or ended or its component stopped (TM-13f).
        ended_at: Option<TimePoint>,
        /// Samples per second, derived by TM-10.
        nominal_rate: Rational,
        /// Present exactly when the clock's instants are an estimate (TM-13b, TM-13d, TM-13f).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        estimate: Option<ClockEstimate>,
        /// What the clock's owner says of everything on this clock, by namespace; the Kernel reads none of it (TM-13d).
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        annotations: BTreeMap<Namespace, serde_json::Value>,
    }

    impl From<super::SampleClockRecord> for SampleClockRecord {
        fn from(r: super::SampleClockRecord) -> Self {
            let super::SampleClockRecord { owner, domain, root, root_ticks_per_tick, origin, ended_at, nominal_rate, estimate, annotations } = r;
            match owner {
                super::SampleClockOwner::Stream(stream) => Self::Stream(StreamWire { stream, domain, root, root_ticks_per_tick, origin, ended_at, nominal_rate, estimate, annotations }),
                super::SampleClockOwner::Port(port) => Self::Port(PortWire { port, domain, root, root_ticks_per_tick, origin, ended_at, nominal_rate, estimate, annotations }),
            }
        }
    }

    impl From<SampleClockRecord> for super::SampleClockRecord {
        fn from(w: SampleClockRecord) -> Self {
            match w {
                SampleClockRecord::Stream(StreamWire { stream, domain, root, root_ticks_per_tick, origin, ended_at, nominal_rate, estimate, annotations }) => {
                    Self { owner: super::SampleClockOwner::Stream(stream), domain, root, root_ticks_per_tick, origin, ended_at, nominal_rate, estimate, annotations }
                }
                SampleClockRecord::Port(PortWire { port, domain, root, root_ticks_per_tick, origin, ended_at, nominal_rate, estimate, annotations }) => {
                    Self { owner: super::SampleClockOwner::Port(port), domain, root, root_ticks_per_tick, origin, ended_at, nominal_rate, estimate, annotations }
                }
            }
        }
    }
}

/// A SampleClock whose id and ratio are fixed but whose origin is not yet known.
///
/// TM-13a allocates both from the effective post-coercion rate: at `prepare` for the
/// first clock of a stream that exists then, and for a later one when its Provider
/// declares it. TM-13b fixes a receive clock's origin at its first sample, TM-13e a
/// transmit clock's, at `arm` for the first one.
/// Only [`ClockRegistry::declare_sample_clock`] (a stream's) and [`ClockRegistry::declare_port_clock`] (a component's out port) produce one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SampleClockHandle {
    id: ClockDomainId,
    root: ClockDomainId,
    root_ticks_per_tick: Rational,
    owner: SampleClockOwner,
    annotations: BTreeMap<Namespace, serde_json::Value>,
}

impl SampleClockHandle {
    /// The handle with the owner's `value` under `namespace`, which its registration records (TM-13d). It replaces an earlier one.
    pub fn annotated(mut self, namespace: Namespace, value: serde_json::Value) -> SampleClockHandle {
        self.annotations.insert(namespace, value);
        self
    }

    /// The allocated domain id (TM-13a).
    pub fn id(&self) -> ClockDomainId {
        self.id
    }

    /// The root this clock will divide (TM-13a).
    pub fn root(&self) -> ClockDomainId {
        self.root
    }

    /// Root ticks per sample (TM-13a).
    pub fn root_ticks_per_tick(&self) -> Rational {
        self.root_ticks_per_tick
    }

    /// The stream or out port that owns the clock (TM-13a).
    pub fn owner(&self) -> &SampleClockOwner {
        &self.owner
    }

    /// The owning stream, or `None` for a port clock (TM-13a).
    pub fn stream(&self) -> Option<&ResourceId> {
        self.owner.stream()
    }

    /// The owning out port, or `None` for a stream clock (TM-13a).
    pub fn port(&self) -> Option<&PortRef> {
        self.owner.port()
    }
}

struct Inner {
    domains: BTreeMap<ClockDomainId, ClockDomain>,
    records: Vec<SampleClockRecord>,
    /// Position of each SampleClock's record in `records` (#152: `end` finds it without a scan).
    record_positions: BTreeMap<ClockDomainId, usize>,
    declared: Vec<SampleClockHandle>,
    next_local: u32,
}

/// The node's registry of clock domains: it allocates ids, enforces TM-3's caps,
/// and is the only place an exact conversion can be built (TM-11, TM-12).
pub struct ClockRegistry {
    inner: RwLock<Inner>,
}

impl Default for ClockRegistry {
    fn default() -> Self {
        ClockRegistry::new()
    }
}

impl ClockRegistry {
    /// A registry holding only the reserved domains: `utc` and `host.monotonic`,
    /// both `Root` at 1 GHz, with epochs `Utc1970` and `Arbitrary` (TM-11).
    pub fn new() -> ClockRegistry {
        let ghz = Rational::new(1_000_000_000, 1).expect("1 GHz is a valid rational");
        let mut domains = BTreeMap::new();
        domains.insert(ClockDomainId::UTC, ClockDomain::root(ClockDomainId::UTC, ghz, EpochRef::Utc1970 {}));
        domains.insert(ClockDomainId::HOST_MONOTONIC, ClockDomain::root(ClockDomainId::HOST_MONOTONIC, ghz, EpochRef::Arbitrary { set_by: "host.monotonic".to_owned() }));
        ClockRegistry { inner: RwLock::new(Inner { domains, records: Vec::new(), record_positions: BTreeMap::new(), declared: Vec::new(), next_local: ClockDomainId::FIRST_ALLOCATABLE }) }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Allocates a fresh, strictly increasing, never-reused local id (TM-11).
    ///
    /// Fails with `LimitExceeded` when the id space is exhausted, without changing
    /// the allocator. `u32::MAX` is the exhaustion sentinel, never a usable id.
    pub fn allocate_id(&self) -> Result<ClockDomainId, TimeError> {
        let mut inner = self.write();
        let local = inner.next_local;
        inner.next_local = local.checked_add(1).ok_or(TimeError::LimitExceeded)?;
        Ok(ClockDomainId::local(local))
    }

    /// Registers a domain. Fails with `DuplicateDomain` on a known id, `UnknownDomain`
    /// when a `Derived` domain's root is not registered, `Unrelated` when that root is
    /// itself `Derived`, `LimitExceeded` when a ratio or rate term exceeds
    /// [`RATIO_TERM_CAP`], and `Stopped` when the domain is already ended: [`end`](Self::end)
    /// is the only way to end one (TM-3, TM-11, TM-12).
    pub fn register(&self, domain: ClockDomain) -> Result<(), TimeError> {
        Self::insert(&mut self.write(), domain)
    }

    fn insert(inner: &mut Inner, domain: ClockDomain) -> Result<(), TimeError> {
        if domain.ended_at.is_some() {
            return Err(TimeError::Stopped);
        }
        if domain.id.local == u32::MAX {
            // TM-11: the top id is reserved as the allocation-exhaustion sentinel.
            return Err(TimeError::LimitExceeded);
        }
        if inner.domains.contains_key(&domain.id) {
            return Err(TimeError::DuplicateDomain { id: domain.id });
        }
        match &domain.kind {
            ClockDomainKind::Root { tick_rate, .. } => {
                if tick_rate.exceeds(RATIO_TERM_CAP) {
                    return Err(TimeError::LimitExceeded);
                }
            }
            ClockDomainKind::Derived { root, root_ticks_per_tick, .. } => {
                if root_ticks_per_tick.exceeds(RATIO_TERM_CAP) {
                    return Err(TimeError::LimitExceeded);
                }
                match inner.domains.get(root) {
                    None => return Err(TimeError::UnknownDomain { id: *root }),
                    Some(r) if !matches!(r.kind, ClockDomainKind::Root { .. }) => {
                        // TM-3: a Derived domain names a Root directly; no chains.
                        return Err(TimeError::Unrelated { a: domain.id, b: *root });
                    }
                    Some(_) => {}
                }
            }
        }
        if inner.next_local <= domain.id.local {
            // MAX was refused above, so the next value can be the sentinel but
            // never wraps or reuses an id. allocate_id reports exhaustion there.
            inner.next_local = domain.id.local + 1;
        }
        inner.domains.insert(domain.id, domain);
        Ok(())
    }

    /// The registered domain, or `UnknownDomain` (TM-12).
    pub fn get(&self, id: ClockDomainId) -> Result<ClockDomain, TimeError> {
        self.read().domains.get(&id).cloned().ok_or(TimeError::UnknownDomain { id })
    }

    /// True when the id is registered (TM-12).
    pub fn is_registered(&self, id: ClockDomainId) -> bool {
        self.read().domains.contains_key(&id)
    }

    /// Marks a domain as no longer advancing, in root ticks. Setting it twice fails
    /// with `Stopped`; a domain is otherwise immutable (TM-12, TM-13c).
    pub fn end(&self, id: ClockDomainId, at: TimePoint) -> Result<(), TimeError> {
        let mut inner = self.write();
        let root = inner.domains.get(&id).ok_or(TimeError::UnknownDomain { id })?.root_id();
        if at.domain != root {
            return Err(TimeError::DomainMismatch { expected: root, found: at.domain });
        }
        let domain = inner.domains.get_mut(&id).ok_or(TimeError::UnknownDomain { id })?;
        if domain.ended_at.is_some() {
            return Err(TimeError::Stopped);
        }
        domain.ended_at = Some(at);
        if let Some(&position) = inner.record_positions.get(&id) {
            inner.records[position].ended_at = Some(at);
        }
        Ok(())
    }

    /// Allocates a SampleClock's id and ratio from the effective post-coercion rate.
    /// The origin is not known yet: TM-13b fixes it at the first sample, TM-13e at `arm` for a
    /// stream's first transmit clock; a later clock's origin is the one its Vocabulary places.
    ///
    /// Rule: TM-13a.
    pub fn declare_sample_clock(&self, stream: ResourceId, root: ClockDomainId, root_ticks_per_tick: Rational) -> Result<SampleClockHandle, TimeError> {
        self.declare(SampleClockOwner::Stream(stream), root, root_ticks_per_tick)
    }

    /// Allocates a component out port's SampleClock: the same declaration as
    /// [`Self::declare_sample_clock`] for a port owner. The Kernel never counts it in a lattice
    /// or resolves a `SpecTime` on it (KC-15, KC-16).
    ///
    /// Rule: TM-13a.
    pub fn declare_port_clock(&self, port: PortRef, root: ClockDomainId, root_ticks_per_tick: Rational) -> Result<SampleClockHandle, TimeError> {
        self.declare(SampleClockOwner::Port(port), root, root_ticks_per_tick)
    }

    fn declare(&self, owner: SampleClockOwner, root: ClockDomainId, root_ticks_per_tick: Rational) -> Result<SampleClockHandle, TimeError> {
        if root_ticks_per_tick.exceeds(RATIO_TERM_CAP) {
            return Err(TimeError::LimitExceeded);
        }
        match self.get(root)?.kind {
            ClockDomainKind::Root { .. } => {}
            ClockDomainKind::Derived { .. } => {
                // `Unrelated { a: root, b: root }` named one domain twice and said
                // "different roots" of a single domain. A SampleClock hangs off a
                // Root (TM-13a); naming a Derived one is that, and nothing else.
                return Err(TimeError::NotARoot { id: root });
            }
        }
        let handle = SampleClockHandle { id: self.allocate_id()?, root, root_ticks_per_tick, owner, annotations: BTreeMap::new() };
        // TM-12 (KA-2): the declaration is recorded, so that a SpecTime can resolve
        // against a receive clock that is registered only at its first sample.
        self.write().declared.push(handle.clone());
        Ok(handle)
    }

    /// Every declared SampleClock, registered or not, in declaration order (TM-12, KA-2).
    pub fn declared_sample_clocks(&self) -> Vec<SampleClockHandle> {
        self.read().declared.clone()
    }

    /// Every registered domain, in id order: what the Manifest's `clocks.domains`
    /// records (TM-12, RS-38, KA-2).
    pub fn domains(&self) -> Vec<ClockDomain> {
        self.read().domains.values().cloned().collect()
    }

    /// Registers a declared SampleClock once its origin is known, and records it for
    /// the Manifest. `origin` is a root tick (TM-13b, TM-13d, TM-13e).
    pub fn register_sample_clock(&self, handle: &SampleClockHandle, origin: i64) -> Result<ClockDomainId, TimeError> {
        self.register_record(handle, origin, None)
    }

    /// Registers a declared SampleClock whose instants are an estimate, recording `estimate` with its origin (TM-13a, TM-13d).
    pub fn register_estimated_sample_clock(&self, handle: &SampleClockHandle, origin: i64, estimate: ClockEstimate) -> Result<ClockDomainId, TimeError> {
        self.register_record(handle, origin, Some(estimate))
    }

    fn register_record(&self, handle: &SampleClockHandle, origin: i64, estimate: Option<ClockEstimate>) -> Result<ClockDomainId, TimeError> {
        // One hold of the lock: an `end` between the domain and its record would leave the record running (TM-12, TM-13d).
        let mut inner = self.write();
        Self::insert(&mut inner, ClockDomain::derived(handle.id, handle.root, handle.root_ticks_per_tick, origin))?;
        let nominal_rate = Self::rate_in(&inner, handle.id)?;
        let position = inner.records.len();
        inner.records.push(SampleClockRecord {
            owner: handle.owner.clone(),
            domain: handle.id,
            root: handle.root,
            root_ticks_per_tick: handle.root_ticks_per_tick,
            origin: TimePoint::new(handle.root, origin),
            ended_at: None,
            nominal_rate,
            estimate,
            annotations: handle.annotations.clone(),
        });
        inner.record_positions.insert(handle.id, position);
        Ok(handle.id)
    }

    /// The record of one registered SampleClock, by its domain's id (TM-13d).
    pub fn sample_clock_record(&self, id: ClockDomainId) -> Option<SampleClockRecord> {
        let inner = self.read();
        let position = *inner.record_positions.get(&id)?;
        inner.records.get(position).cloned()
    }

    /// [`domains`](Self::domains) and [`sample_clock_records`](Self::sample_clock_records) of one instant, for the Manifest (KC-45).
    pub(crate) fn snapshot(&self) -> (Vec<ClockDomain>, Vec<SampleClockRecord>) {
        let inner = self.read();
        (inner.domains.values().cloned().collect(), inner.records.clone())
    }

    /// Every SampleClock the registry has seen, in registration order (TM-13d).
    pub fn sample_clock_records(&self) -> Vec<SampleClockRecord> {
        self.read().records.clone()
    }

    /// Ticks per second. A `Derived` domain's rate is its root's divided by
    /// `root_ticks_per_tick` (TM-10).
    pub fn nominal_rate(&self, id: ClockDomainId) -> Result<Rational, TimeError> {
        Self::rate_in(&self.read(), id)
    }

    fn rate_in(inner: &Inner, id: ClockDomainId) -> Result<Rational, TimeError> {
        let domain = inner.domains.get(&id).ok_or(TimeError::UnknownDomain { id })?;
        match &domain.kind {
            ClockDomainKind::Root { tick_rate, .. } => Ok(*tick_rate),
            ClockDomainKind::Derived { root, root_ticks_per_tick, .. } => {
                let root = inner.domains.get(root).ok_or(TimeError::UnknownDomain { id: *root })?;
                let ClockDomainKind::Root { tick_rate, .. } = root.kind else {
                    return Err(TimeError::Unrelated { a: id, b: root.id });
                };
                tick_rate.checked_div(*root_ticks_per_tick)
            }
        }
    }

    /// Builds the conversion between two exactly related domains, that is, two
    /// domains with the same root. Different roots fail with `Unrelated`: the only
    /// path between them is a [`ClockRelation`](super::ClockRelation) (TM-4, TM-5).
    pub fn conversion(&self, from: ClockDomainId, to: ClockDomainId) -> Result<ExactConversion, TimeError> {
        let inner = self.read();
        let a = inner.domains.get(&from).ok_or(TimeError::UnknownDomain { id: from })?;
        let b = inner.domains.get(&to).ok_or(TimeError::UnknownDomain { id: to })?;
        if a.root_id() != b.root_id() {
            return Err(TimeError::Unrelated { a: from, b: to });
        }
        ExactConversion::build(from, to, a.terms(), b.terms())
    }

    /// Converts an instant between exactly related domains (TM-4).
    pub fn convert(&self, t: TimePoint, to: ClockDomainId) -> Result<super::Converted, TimeError> {
        self.conversion(t.domain, to)?.apply(t)
    }

    /// Rescales a duration by the ratio of two nominal tick rates. Drift is ignored
    /// and no uncertainty is produced: this is for budgets, admission arithmetic and
    /// display, and it must not be used to place a `TimePoint` in another domain,
    /// which is TM-4 and TM-5.
    ///
    /// Rule: TM-9.
    pub fn rescale(&self, d: Duration, to: ClockDomainId) -> Result<Rescaled, TimeError> {
        if d.domain == to {
            return Ok(Rescaled::Exact { duration: d });
        }
        let from_rate = self.nominal_rate(d.domain)?;
        let to_rate = self.nominal_rate(to)?;
        // ticks_to = ticks · (num_to/den_to) / (num_from/den_from)
        let numerator = (d.ticks as i128).checked_mul(to_rate.num() as i128).and_then(|v| v.checked_mul(from_rate.den() as i128)).ok_or(TimeError::Overflow)?;
        let denominator = (to_rate.den() as i128).checked_mul(from_rate.num() as i128).ok_or(TimeError::Overflow)?;
        let floor_ticks = i64::try_from(numerator.div_euclid(denominator)).map_err(|_| TimeError::Overflow)?;
        let rem = numerator.rem_euclid(denominator);
        let floor = Duration::new(to, floor_ticks);
        if rem == 0 { Ok(Rescaled::Exact { duration: floor }) } else { Ok(Rescaled::Inexact { floor, remainder: super::rational_from_u128(rem as u128, denominator as u128)? }) }
    }

    /// Orders two durations exactly, across domains if need be, by cross-multiplying
    /// against their nominal tick rates: `a` is at least `b` exactly when
    /// `a.ticks · num_b · den_a ≥ b.ticks · num_a · den_b`. Nothing is rescaled and
    /// nothing is rounded, so no direction has to be chosen and no resolution is
    /// lost. Products are checked; `Overflow` rather than a wrap.
    ///
    /// Rule: TM-21.
    pub fn compare_durations(&self, a: Duration, b: Duration) -> Result<Ordering, TimeError> {
        if a.domain == b.domain {
            return Ok(a.ticks.cmp(&b.ticks));
        }
        let ra = self.nominal_rate(a.domain)?;
        let rb = self.nominal_rate(b.domain)?;
        let lhs = (a.ticks as i128).checked_mul(rb.num() as i128).and_then(|v| v.checked_mul(ra.den() as i128)).ok_or(TimeError::Overflow)?;
        let rhs = (b.ticks as i128).checked_mul(ra.num() as i128).and_then(|v| v.checked_mul(rb.den() as i128)).ok_or(TimeError::Overflow)?;
        Ok(lhs.cmp(&rhs))
    }
}
