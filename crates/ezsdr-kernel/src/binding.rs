//! The BindingProfile, the generic matcher and the admission-check hook —
//! `03-spec-and-binding.md` SB-6…SB-8, SB-21…SB-35 (Vision §8, §31, §52).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::contract::PortRef;
use crate::id::ResourceId;
use crate::module_api::{IslandDecl, ModuleReq, ProfileReq};
use crate::spec::{CapabilityValue, Coercion, Constraint, Ident, Key, KeyDecl, Namespace, RejectedConstraint, Scalar, SpecError, Value, Warning, check_top_level, check_version};

/// Tests every candidate so a later kind mismatch is not hidden by an earlier hit (SB-6).
fn any_evaluating_all<'a>(mut values: impl Iterator<Item = &'a Scalar>, mut predicate: impl FnMut(&Scalar) -> Result<bool, SpecError>) -> Result<bool, SpecError> {
    values.try_fold(false, |found, value| Ok(predicate(value)? | found))
}

/// Which Provider serves a Spec resource, and how it is selected.
///
/// A `selector` is Provider content. Vision §8's simulation example writes
/// `instances: 2` under a Mock binding; that is selector content meaning one
/// Provider instance emulating two motherboards, exactly as the laboratory
/// example's `addrs: [a, b]` is one instance spanning two. It is not two Provider
/// instances, which SB-35 would then have to reconcile with the single-instance
/// rule.
///
/// Rule: SB-22, SB-23.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    /// The Module bound here: a Provider for a Spec resource, a Sink for an output
    /// id, an Executor for an Island's `executor` name, and the Authority for the name
    /// `authority` gives (SB-22b). Named `module` rather than `provider` because every
    /// role is bound through this one map; the Vision's §8 examples wrote `provider`
    /// until Step 5 corrected them (03 §9). It states a requirement, as
    /// `LinkPlacement` does: exactly one registered version satisfies it, and every
    /// bound instance declares that `ModuleRef` (a Provider's `instance()`, a Sink's
    /// `descriptor()`, an Executor's or the Authority's supplied descriptor), which
    /// admission compares (SB-22f, D78, D82, D98). One profile hash may run another
    /// compatible version later; the Manifest's `modules[]` says which one ran.
    pub module: ModuleReq,
    /// Namespaced content the Provider interprets (SB-23).
    #[serde(default)]
    pub selector: BTreeMap<Ident, Value>,
    /// The declared profile, when it has one (SB-22, Vision §33).
    pub profile: Option<ProfileReq>,
    /// For a **Sink** binding on a Session profile: the port it records and the
    /// drop-class policy and capacity of the link that feeds it. SB-22c makes it the
    /// implicit Spec's output. A Spec Run's `outputs[]` already declare their feeds,
    /// so a binding that carries one there is refused (SB-22g).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feed: Option<crate::spec::SinkFeed>,
}

/// Which versioned Link Module carries one data link, named by its two ends: a
/// graph link's `from` and `to`, or an output's feed port and `{output id, "in"}`.
/// Naming the ends rather than a position means reordering `graph.links` cannot
/// rebind a Link Module (SB-25, D76).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkPlacement {
    /// The Link Module (MA-27, MA-28).
    pub link: ModuleReq,
    /// The producer end (SB-25).
    pub from: PortRef,
    /// The consumer end (SB-25).
    pub to: PortRef,
}

/// The Island declarations — each listing the components it runs, each with its
/// memory domain — and the Link Module for each data link — graph link or output
/// feed. Every component of the Spec's graph appears in exactly one Island.
///
/// Rule: SB-25.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Placements {
    /// The Islands (MA-38).
    #[serde(default)]
    pub islands: Vec<IslandDecl>,
    /// One placement per data link — every graph link and every output feed —
    /// each naming the link by its endpoints (SB-25, D76).
    #[serde(default)]
    pub links: Vec<LinkPlacement>,
}

/// How this requirement is met, at this site, for this run.
///
/// `environment` is the only place a channel model, a fault schedule, a virtual-time
/// setting, a clock distribution or a site limit may appear (SB-26).
///
/// Rule: SB-21…SB-27.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BindingProfile {
    /// Mandatory positive integer; this build supports exactly `{1}` (SB-21, SB-47).
    pub version: u32,
    /// Binding name to Binding: exactly one entry per role slot the two documents
    /// name, and no other (SB-22b, SB-22d, D89).
    #[serde(default)]
    pub bindings: BTreeMap<Ident, Binding>,
    /// Which binding keeps time: a resource the Authority rides on, or a binding of
    /// its own. Mandatory; nothing is inferred (SB-24, D97).
    pub authority: Ident,
    /// Islands, components and links (SB-25).
    #[serde(default)]
    pub placements: Placements,
    /// Namespaced opaque content, recorded in the Manifest as parsed (SB-26, SB-27, RS-45).
    #[serde(default)]
    pub environment: BTreeMap<Namespace, serde_json::Value>,
}

/// The fragment `island` is in a plan: `island_<local>` (SB-22a, SB-39). Its numeric local id always forms an `Ident`.
pub(crate) fn island_fragment(island: &IslandDecl) -> Ident {
    Ident::parse(&format!("island_{}", island.id.local)).expect("an Island's numeric local id forms an Ident")
}

/// An `ezsdr.arm_order` entry's `before` and `after`, or `None` when the entry does not name both as strings or carries another member: the one reading of the entry,
/// by `plan()` (SB-39, which refuses the entry) and by [`BindingProfile::for_child_run`] (which leaves such a section alone).
pub(crate) fn arm_order_entry(entry: &serde_json::Value) -> Option<(&str, &str)> {
    if entry.as_object()?.keys().any(|k| !matches!(k.as_str(), "before" | "after")) {
        return None;
    }
    Some((entry.get("before")?.as_str()?, entry.get("after")?.as_str()?))
}

/// Top-level fields a [`BindingProfile`] may carry (SB-21).
pub(crate) const BINDING_TOP_LEVEL: &[&str] = &["version", "bindings", "authority", "placements", "environment"];

/// The three `environment` sections the Kernel reads by name; every other section is
/// opaque to it (SB-26).
pub const KERNEL_SECTIONS: &[&str] = &["ezsdr.time", "ezsdr.arm_order", "ezsdr.events"];

impl BindingProfile {
    /// Parses and validates the envelope: the version (SB-47) and the closed
    /// top-level set (SB-21).
    pub fn from_json(doc: &serde_json::Value) -> Result<BindingProfile, SpecError> {
        check_version(doc, &[1])?;
        check_top_level(doc, BINDING_TOP_LEVEL)?;
        let read = serde_json::from_value(doc.clone()).map_err(|e| SpecError::Structural { reason: format!("SB-21: {e}") })?;
        static SCHEMA: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        crate::schema::check_types::<BindingProfile>(&SCHEMA, doc)?;
        Ok(read)
    }

    /// The Kernel's rule for the profile of a child Run of a Session whose profile this is (EA-14: the server's `run_child` applies it): the
    /// Session's, minus what only the Session's own Run uses. Every output `feed` goes (the child's Spec declares its own outputs), and so
    /// does every Island, with the binding of an Island's `executor`, every link placement that names a component an Island placed, at
    /// either end, and every `ezsdr.arm_order` entry that names an Island's fragment at either end, whatever its other end. Everything
    /// else, including every other `environment` section, is kept as it is. An `ezsdr.arm_order` whose shape is not an array of entries
    /// naming `before` and `after` as strings and nothing else is left alone, as is every identifier in it: the child's `plan` refuses it (SB-39). An order
    /// that held only through a removed Island is not kept.
    ///
    /// Rule: RS-25a.
    pub fn for_child_run(&self) -> BindingProfile {
        let mut child = self.clone();
        child.bindings.values_mut().for_each(|binding| binding.feed = None);
        let islands = std::mem::take(&mut child.placements.islands);
        let executors: BTreeSet<&Ident> = islands.iter().map(|island| &island.executor).collect();
        let components: BTreeSet<&Ident> = islands.iter().flat_map(|island| island.components.iter().map(|placed| &placed.component)).collect();
        let fragments: BTreeSet<String> = islands.iter().map(|island| island_fragment(island).to_string()).collect();
        child.bindings.retain(|name, _| !executors.contains(name));
        child.placements.links.retain(|link| !components.contains(&link.from.component) && !components.contains(&link.to.component));
        if let Some(serde_json::Value::Array(entries)) = Namespace::parse("ezsdr.arm_order").ok().and_then(|ns| child.environment.get_mut(&ns)) {
            if entries.iter().all(|entry| arm_order_entry(entry).is_some()) {
                entries.retain(|entry| arm_order_entry(entry).is_some_and(|(before, after)| !fragments.contains(before) && !fragments.contains(after)));
            }
        }
        child
    }

    /// One `environment` section, or `None`. The Kernel reads the three of
    /// [`KERNEL_SECTIONS`] and nothing else (SB-26).
    pub fn section(&self, ns: &str) -> Option<&serde_json::Value> {
        // SB-26 fixes the sections the Kernel reads, and this is the only reader, so
        // the list is enforced here rather than being a constant nothing consults: a
        // Kernel read of an unlisted section is a Kernel that learned a Vocabulary
        // word (OV-21).
        if !KERNEL_SECTIONS.contains(&ns) {
            return None;
        }
        Namespace::parse(ns).ok().and_then(|n| self.environment.get(&n))
    }
}

/// `ezsdr.time.start_lead_ns`: the lead between the end of `arm` and the Run's start
/// instant, in nanoseconds; absent means 0. The one reader of the field, used by
/// `plan()` and by the coordinator (MA-41, KC-15, KA-8).
pub fn start_lead_ns(environment: &BTreeMap<Namespace, serde_json::Value>) -> Result<u64, SpecError> {
    let Some(section) = Namespace::parse("ezsdr.time").ok().and_then(|n| environment.get(&n)) else {
        return Ok(0);
    };
    match section.get("start_lead_ns") {
        None => Ok(0),
        Some(v) => v.as_u64().filter(|n| *n <= 1u64 << 62).ok_or_else(|| SpecError::Structural { reason: format!("MA-41: ezsdr.time.start_lead_ns must be an integer in 0..=2^62, not {v}") }),
    }
}

/// `ezsdr.events.delivered_per_source_kind`: N, how many bodies of one counter row the Run
/// delivers (RS-34a). An absent section is [`DEFAULT_EVENTS_BOUND`]; a section that is not an
/// object, has no such key or carries any other member is refused rather than defaulted, as
/// MA-41 refuses a misspelled `ezsdr.time` (a misspelling must not become the default). Read by
/// `plan()`, which refuses before `prepare`, and by the coordinator.
pub(crate) fn events_bound(profile: &BindingProfile) -> Result<u64, SpecError> {
    const KEY: &str = "delivered_per_source_kind";
    let refuse = |what: String| SpecError::Structural { reason: format!("RS-34a: ezsdr.events {what}") };
    let Some(section) = profile.section("ezsdr.events") else {
        return Ok(DEFAULT_EVENTS_BOUND);
    };
    let object = section.as_object().ok_or_else(|| refuse(format!("must be an object with `{KEY}`, not {section}")))?;
    if let Some(extra) = object.keys().find(|k| k.as_str() != KEY) {
        return Err(refuse(format!("carries the member `{extra}`, which is not {KEY}")));
    }
    let value = object.get(KEY).ok_or_else(|| refuse(format!("is present and declares no `{KEY}`")))?;
    value.as_u64().filter(|n| (1..=MAX_EVENTS_BOUND).contains(n)).ok_or_else(|| refuse(format!("{KEY} must be an integer in 1..={MAX_EVENTS_BOUND}, not {value}")))
}

/// N when the profile says nothing (RS-34a).
const DEFAULT_EVENTS_BOUND: u64 = 1_000;
/// The largest N a profile may ask for: memory is rows × N × about 3.7 KB (KL-48).
pub(crate) const MAX_EVENTS_BOUND: u64 = 100_000;

// ---------------------------------------------------------------- the matcher

/// Whether a constraint is satisfied by a declared capability.
///
/// `Eq(v)` by `One(v)`, by a `Range` containing `v`, or by an `AnyOf` containing
/// `v`. `Range{min,max}` by a `One` inside it, by an overlapping `Range`, or by an
/// `AnyOf` with a member inside it. `Set(s)` by any capability value whose possible
/// values intersect `s`. `Nearest` by a capability whose ends hold `value` and that
/// has a value within the bounds. `Present` by the key being declared at all.
///
/// The matcher is generic: no Kernel item names a radio, a channel, a sample rate,
/// a gain or a frequency (SB-8).
///
/// Rule: SB-6.
pub fn satisfies(c: &Constraint, cap: &CapabilityValue) -> Result<bool, SpecError> {
    satisfies_by(c, cap, Scalar::partial_cmp)
}

/// Whether the value a Module applied meets a constraint of the Spec (SB-6a): the table of [`satisfies`] over `One(applied)`, with two `Num`s that are `close` one value when `tolerant` (a coercible key). Used where an applied value meets the request (MA-12's re-match) and nowhere that two Modules' declarations meet or a capability is matched.
///
/// Rule: SB-6a, MA-12.
pub(crate) fn satisfies_applied(c: &Constraint, applied: &Scalar, tolerant: bool) -> Result<bool, SpecError> {
    // An applied value of `nearest` need not be `value`, whatever the key: it has to lie within the bounds.
    if let Constraint::Nearest { min, max, .. } = c {
        return satisfies_applied(&Constraint::Range { min: min.clone(), max: max.clone() }, applied, tolerant);
    }
    satisfies_by(c, &CapabilityValue::One { value: applied.clone() }, if tolerant { Scalar::cmp_applied } else { Scalar::partial_cmp })
}

pub(crate) fn satisfies_by(c: &Constraint, cap: &CapabilityValue, order: fn(&Scalar, &Scalar) -> Option<std::cmp::Ordering>) -> Result<bool, SpecError> {
    use std::cmp::Ordering::*;
    let cmp = |a: &Scalar, b: &Scalar| -> Result<std::cmp::Ordering, SpecError> {
        order(a, b).ok_or_else(|| SpecError::KeyShape { key: String::new(), expected: format!("{:?}", a.kind()), found: format!("{:?}", b.kind()) })
    };
    // `Eq` and set membership ask whether two values are **one value**, and SB-6 knows
    // one relation for that: exact numeric comparison, the `Equal` case of the ordering
    // below. `PartialEq` decides the same way, so the two never disagree. Deciding it
    // by the canonical form instead equated two *different* numbers above 2^53, because
    // a float's canonical text is the shortest decimal that names the `f64` and not the
    // number's exact decimal (finding D50). The kind check still runs through `cmp`,
    // because a capability declared in the wrong kind is malformed rather than unequal.
    let same = |a: &Scalar, b: &Scalar| -> Result<bool, SpecError> { Ok(cmp(a, b)? == Equal) };
    let within = |v: &Scalar, lo: Option<&Scalar>, hi: Option<&Scalar>| -> Result<bool, SpecError> {
        // Both bounds are read, so a second one in the wrong kind is told.
        let above = lo.map(|lo| cmp(v, lo)).transpose()? != Some(Less);
        let below = hi.map(|hi| cmp(v, hi)).transpose()? != Some(Greater);
        Ok(above && below)
    };
    Ok(match (c, cap) {
        (Constraint::Present {}, _) => true,

        (Constraint::Eq { value: v }, CapabilityValue::One { value: x }) => same(v, x)?,
        (Constraint::Eq { value: v }, CapabilityValue::Range { min, max }) => within(v, Some(min), Some(max))?,
        (Constraint::Eq { value: v }, CapabilityValue::AnyOf { values: xs }) => any_evaluating_all(xs.iter(), |x| same(v, x))?,

        // `nearest`: `value` lies within what is declared and some declared value lies within the bounds. Which one is the Provider's to say.
        (Constraint::Nearest { value, min, max }, CapabilityValue::One { value: x }) => same(value, x)? & within(x, min.as_ref(), max.as_ref())?,
        (Constraint::Nearest { value, min, max }, CapabilityValue::Range { min: cmin, max: cmax }) => {
            within(value, Some(cmin), Some(cmax))? & satisfies_by(&Constraint::Range { min: min.clone(), max: max.clone() }, cap, order)?
        }
        (Constraint::Nearest { value, min, max }, CapabilityValue::AnyOf { values: xs }) => {
            let above = any_evaluating_all(xs.iter(), |x| Ok(cmp(x, value)? != Greater))?;
            let below = any_evaluating_all(xs.iter(), |x| Ok(cmp(x, value)? != Less))?;
            any_evaluating_all(xs.iter(), |x| within(x, min.as_ref(), max.as_ref()))? && above && below
        }

        (Constraint::Range { min, max }, CapabilityValue::One { value: x }) => within(x, min.as_ref(), max.as_ref())?,
        (Constraint::Range { min, max }, CapabilityValue::Range { min: cmin, max: cmax }) => {
            // Propagated, not swallowed: a capability declared in the wrong kind is
            // malformed, not merely unsatisfiable (SB-6).
            let above = match min {
                Some(lo) => cmp(cmax, lo)? != Less,
                None => true,
            };
            let below = match max {
                Some(hi) => cmp(cmin, hi)? != Greater,
                None => true,
            };
            // Bounds in the wrong order hold no value, on either side.
            let declared = cmp(cmin, cmax)? != Greater;
            let ordered = match (min, max) {
                (Some(lo), Some(hi)) => cmp(lo, hi)? != Greater,
                _ => true,
            };
            above && below && ordered && declared
        }
        (Constraint::Range { min, max }, CapabilityValue::AnyOf { values: xs }) => any_evaluating_all(xs.iter(), |x| within(x, min.as_ref(), max.as_ref()))?,

        (Constraint::Set { values: s }, CapabilityValue::One { value: x }) => any_evaluating_all(s.iter(), |v| same(v, x))?,
        (Constraint::Set { values: s }, CapabilityValue::Range { min, max }) => any_evaluating_all(s.iter(), |v| within(v, Some(min), Some(max)))?,
        (Constraint::Set { values: s }, CapabilityValue::AnyOf { values: xs }) => any_evaluating_all(s.iter(), |v| any_evaluating_all(xs.iter(), |x| same(v, x)))?,
    })
}

/// Refuses a constraint whose scalars are not of the `KeyDecl`'s kind (SB-6). The
/// refusal names `key`, the concrete key the document wrote; for a numbered
/// declaration, which does not cover its own spelling, that is the only key a reader
/// could act on (SB-2a).
pub(crate) fn check_constraint_kind(decl: &KeyDecl, key: &Key, c: &Constraint) -> Result<(), SpecError> {
    let refuse = |expected: String, found: String| Err(SpecError::KeyShape { key: key.to_string(), expected, found });
    // `nearest` is an order of numbers; a string or a flag has none to come near.
    if matches!(c, Constraint::Nearest { .. }) && !matches!(decl.kind, crate::spec::ValueKind::Int | crate::spec::ValueKind::Num) {
        return refuse("a number for `nearest`".to_owned(), format!("{:?}", decl.kind));
    }
    for v in c.values() {
        if !crate::spec::kind_accepts(decl.kind, v.kind()) {
            return refuse(format!("{:?}", decl.kind), format!("{:?}", v.kind()));
        }
    }
    Ok(())
}

/// Refuses a `Value` that is not of the `KeyDecl`'s kind (SB-2, SB-6). One rule,
/// shared by the positions a `Value` meets a declaration at `validate()` — an
/// output's `params` and a schedule update; admission joins in 3b, with KC-24's
/// requested and coerced values (pre-freeze item 3). The refusal names `key`, the
/// concrete key the document wrote (SB-2a).
pub(crate) fn check_value_kind(decl: &KeyDecl, key: &Key, value: &Value) -> Result<(), SpecError> {
    if crate::spec::kind_accepts(decl.kind, value.kind()) {
        return Ok(());
    }
    Err(SpecError::KeyShape { key: key.to_string(), expected: format!("{:?}", decl.kind), found: format!("{:?}", value.kind()) })
}

// ---------------------------------------------------------------- admission checks

/// When an admission check runs (SB-29, SB-30).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum CheckStage {
    /// Against the requested configuration (SB-30).
    Validate,
    /// Against the applied configuration each Provider returned. Not redundant: a
    /// coercion can move an applied value outside a limit that the requested value
    /// respected (SB-30, Vision §52).
    Prepare,
    /// Against every Session Action before dispatch, with the Action's key and
    /// value as `proposed` (SB-30, RS-16).
    Runtime,
}

/// What an admission check refused (SB-29).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Violation {
    /// Which check (SB-29).
    pub check: Namespace,
    /// Which key, when the violation names one.
    pub key: Option<Key>,
    /// What was asked.
    pub requested: Option<Value>,
    /// Why, uninterpreted by the Kernel.
    pub reason: String,
}

impl Violation {
    /// A violation that names no key and no requested value (SB-29).
    pub fn new(check: Namespace, reason: String) -> Self {
        Self { check, key: None, requested: None, reason }
    }
}

/// The refusal in one line: the check, the key and what was asked when it names them, and the reason as written.
impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: ", self.check)?;
        match (&self.key, &self.requested) {
            (Some(key), Some(requested)) => write!(f, "{key} = {requested}: ")?,
            (Some(key), None) => write!(f, "{key}: ")?,
            (None, Some(requested)) => write!(f, "{requested}: ")?,
            (None, None) => {}
        }
        f.write_str(&self.reason)
    }
}

/// Several refusals as a Run's `Failed` reason gives them.
pub(crate) fn listed<T: std::fmt::Display>(items: &[T]) -> String {
    items.iter().map(T::to_string).collect::<Vec<_>>().join("; ")
}

/// A Vocabulary's own enforcement, registered against an `environment` section.
///
/// This is how Vision §52's demand that the Kernel enforce the RF safety envelope
/// is reconciled with audit Finding 17's ruling that the envelope's schema belongs
/// to the Radio Model. The Kernel guarantees that the check runs; the Vocabulary
/// owns what it means. No radio word enters the Kernel, and no Vocabulary can be
/// bypassed.
///
/// A registered check must be pure and must not require hardware, so that
/// `validate()` is a true dry run.
///
/// Rule: SB-29, SB-31, decision B5.
pub trait AdmissionCheck: Send + Sync {
    /// The `environment` section this check reads; asked once, at registration (SB-29).
    fn section(&self) -> &Namespace;
    /// The stages at which it runs; asked once, at registration (SB-29).
    fn stages(&self) -> &[CheckStage];
    /// Evaluates the effective configuration overlaid with `proposed`. `proposed`
    /// is empty at `validate` and `prepare`; at the runtime stage it carries the
    /// Action's key and value, because "before dispatch" means the value has not
    /// been applied and a check given only the current effective configuration
    /// could not see what it is being asked to admit (SB-30).
    fn check(&self, section: &serde_json::Value, effective: &BTreeMap<Ident, BTreeMap<Key, Value>>, proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>, stage: CheckStage) -> Vec<Violation>;
}

/// The checks a runtime registered. The Kernel runs every registered check whose
/// section is present, at the three points of SB-30; a non-empty violation list
/// fails the stage, and nothing transmits until every check at every applicable
/// stage has passed (Vision invariant 42).
///
/// Rule: SB-29, SB-30.
#[derive(Default, Clone)]
pub struct AdmissionCheckRegistry {
    /// Each check beside its section and its stages, read once as it is registered.
    checks: Vec<(Namespace, Vec<CheckStage>, Arc<dyn AdmissionCheck>)>,
}

impl AdmissionCheckRegistry {
    /// An empty registry (SB-29).
    pub fn new() -> AdmissionCheckRegistry {
        AdmissionCheckRegistry::default()
    }

    /// Registers a check (SB-29).
    ///
    /// # Panics
    ///
    /// Panics when the check's section is `ezsdr` or under it (SB-26's names are the Kernel's): a registration is code, not a document, so a refusal there is a programming error (SB-29).
    pub fn register(&mut self, check: Arc<dyn AdmissionCheck>) {
        let section = check.section().clone();
        assert!(!section.is_under(&Namespace::parse("ezsdr").expect("a valid literal")), "SB-29: a check cannot be registered against the Kernel's section {section}");
        self.checks.push((section, check.stages().to_vec(), check));
    }

    /// The sections of every registered check (SB-31).
    pub(crate) fn sections(&self) -> impl Iterator<Item = &Namespace> {
        self.checks.iter().map(|(section, ..)| section)
    }

    /// The sections read by the registered checks that judge a running Session's
    /// Actions (SB-29, SB-30's runtime stage; KC-37a).
    pub(crate) fn runtime_sections(&self) -> impl Iterator<Item = &Namespace> {
        self.checks.iter().filter(|(_, stages, _)| stages.contains(&CheckStage::Runtime)).map(|(section, ..)| section)
    }

    /// Runs every check whose section is present in `environment` and whose stages
    /// include `stage`. It runs nothing for a section with no registered check; which
    /// of those names `validate` refuses is SB-31's (SB-30). A check that panics refuses: it has not said that the values are safe.
    pub fn run(
        &self,
        environment: &BTreeMap<Namespace, serde_json::Value>,
        effective: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        proposed: &BTreeMap<Ident, BTreeMap<Key, Value>>,
        stage: CheckStage,
    ) -> Vec<Violation> {
        let mut out = Vec::new();
        for (name, stages, check) in &self.checks {
            if !stages.contains(&stage) {
                continue;
            }
            if let Some(section) = environment.get(name) {
                let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check.check(section, effective, proposed, stage)));
                out.extend(found.unwrap_or_else(|_| {
                    vec![Violation { check: name.clone(), key: None, requested: None, reason: "SB-30: the check panicked, so the values are not known to be allowed".to_owned() }]
                }));
            }
        }
        out
    }
}

/// A coercion the Kernel previewed by calling one Provider's `coerce`, together with
/// the Spec resource whose request produced it.
///
/// A `Coercion` names a key and two values and nothing else, because a Provider
/// answers about the request it was handed. The Kernel's own record has to say more:
/// two resources may constrain one key on two different devices, and one of them
/// coercing says nothing about the other. Keyed on the key alone, `prepare`'s SB-44
/// check charged one resource's coercion to every resource naming that key and
/// refused a value `coerce` was never asked about — so the resource name is part of
/// the record, as it already is in `RejectedConstraint`.
///
/// Rule: SB-7, SB-38, SB-44.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewedCoercion {
    /// The Spec resource whose `requires` map was coerced (SB-44).
    pub resource: Ident,
    /// What that resource's Provider said it would change (SB-7).
    pub coercion: Coercion,
}

/// What `validate(spec, binding, registry)` returns. It touches no hardware.
///
/// Rule: SB-38.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdmissionResult {
    /// Spec resource name to the node it was matched to (SB-34).
    #[serde(default)]
    pub matched: BTreeMap<Ident, ResourceId>,
    /// Constraints the bound instance could not satisfy (SB-38).
    #[serde(default)]
    pub rejected: Vec<RejectedConstraint>,
    /// What the registered checks refused (SB-30).
    #[serde(default)]
    pub violations: Vec<Violation>,
    /// What the Providers said they would change (SB-7, SB-44).
    #[serde(default)]
    pub coercions_preview: Vec<PreviewedCoercion>,
    /// Non-fatal notes (SB-38).
    #[serde(default)]
    pub warnings: Vec<Warning>,
}

impl AdmissionResult {
    /// True when nothing was rejected and no check was violated (SB-38).
    pub fn is_admitted(&self) -> bool {
        self.rejected.is_empty() && self.violations.is_empty()
    }

    /// Turns a result that was not admitted into the error naming why: a rejected
    /// constraint is `NoSingleInstance`, because the Core never assembles a
    /// capability across instances (SB-35), and a check refusal is `Violation`.
    ///
    /// Rule: SB-30, SB-35, SB-38.
    pub fn into_result(self) -> Result<AdmissionResult, SpecError> {
        if let Some(r) = self.rejected.first() {
            return Err(SpecError::NoSingleInstance { name: r.resource.clone(), constraint: format!("{} on {}", r.constraint, r.key) });
        }
        if let Some(v) = self.violations.first() {
            return Err(SpecError::Violation(v.clone()));
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_reads_as_its_document_writes_it() {
        let int = Scalar::from(1_i64);
        for (constraint, text) in [
            (Constraint::Present {}, "present"),
            (Constraint::Eq { value: Scalar::from("a \"b\"") }, r#""a \"b\"""#),
            (Constraint::Range { min: Some(int.clone()), max: Some(Scalar::from(2_i64)) }, "between 1 and 2"),
            (Constraint::Range { min: Some(int.clone()), max: None }, "at least 1"),
            (Constraint::Range { min: None, max: Some(int.clone()) }, "at most 1"),
            (Constraint::Range { min: None, max: None }, "any value"),
            (Constraint::Set { values: vec![int.clone(), Scalar::from(true)] }, "one of 1, true"),
            (Constraint::Nearest { value: int.clone(), min: None, max: None }, "nearest to 1"),
            (Constraint::Nearest { value: int.clone(), min: Some(Scalar::from(0_i64)), max: None }, "nearest to 1, at least 0"),
            (Constraint::Nearest { value: int, min: Some(Scalar::from(0_i64)), max: Some(Scalar::from(2_i64)) }, "nearest to 1, between 0 and 2"),
        ] {
            assert_eq!(constraint.to_string(), text);
        }
        for (capability, text) in [
            (CapabilityValue::One { value: Scalar::from(2_i64) }, "2"),
            (CapabilityValue::Range { min: Scalar::from(1_i64), max: Scalar::from(2_i64) }, "1 to 2"),
            (CapabilityValue::AnyOf { values: vec![Scalar::from("A"), Scalar::from("B")] }, r#"one of "A", "B""#),
        ] {
            assert_eq!(capability.to_string(), text);
        }
        let failed = crate::run::Termination::Failed { stage: crate::run::Stage::Prepare, reason: "KC-12: \"x\"".to_owned() };
        assert_eq!(failed.to_string(), "failed at Prepare: KC-12: \"x\"");
        let stopped = |cause| crate::run::Termination::Stopped { cause }.to_string();
        assert_eq!(stopped(crate::run::StopCause::Policy { event: crate::event::EventKind::parse("test.LOST").unwrap() }), "stopped by the policy on test.LOST");
        assert_eq!(stopped(crate::run::StopCause::Abort { message: "a \"b\"".to_owned() }), "stopped by an abort: a \"b\"");
        let violation = |key: Option<&str>, requested| Violation {
            check: Namespace::parse("test.check").unwrap(),
            key: key.map(|key| Key::parse(key).unwrap()),
            requested,
            reason: "XX-1: not \"this\"".to_owned(),
        };
        let all = [violation(None, None), violation(Some("test.a"), None), violation(Some("test.a"), Some(Value::num(3.0).unwrap()))];
        assert_eq!(violation(None, Some(Value::num(3.0).unwrap())).to_string(), "test.check: 3.0: XX-1: not \"this\"");
        assert_eq!(listed(&all), "test.check: XX-1: not \"this\"; test.check: test.a: XX-1: not \"this\"; test.check: test.a = 3.0: XX-1: not \"this\"");
    }

    fn environment(section: Option<serde_json::Value>) -> BindingProfile {
        let environment = section.map(|value| (Namespace::parse("ezsdr.events").expect("a namespace"), value)).into_iter().collect();
        BindingProfile { version: 1, bindings: BTreeMap::new(), authority: Ident::parse("radio").expect("an ident"), placements: Placements::default(), environment }
    }

    #[test]
    fn rs_34a_the_events_section_reader() {
        let key = "delivered_per_source_kind";
        assert_eq!(events_bound(&environment(None)), Ok(1000), "an absent section is the default");
        assert_eq!(events_bound(&environment(Some(serde_json::json!({ key: 1 })))), Ok(1));
        assert_eq!(events_bound(&environment(Some(serde_json::json!({ key: 1000 })))), Ok(1000));
        assert_eq!(events_bound(&environment(Some(serde_json::json!({ key: 100_000 })))), Ok(100_000));
        let bad = [
            serde_json::json!({ key: 0 }),
            serde_json::json!({ key: -1 }),
            serde_json::json!({ key: 100_001 }),
            serde_json::json!({ key: 1.5 }),
            serde_json::json!({ key: 5.0 }),
            serde_json::json!({ key: "1000" }),
            serde_json::json!({ key: [1000] }),
            serde_json::json!({ key: true }),
            serde_json::json!({ key: null }),
            serde_json::json!({ key: 9_223_372_036_854_775_808u64 }),
            serde_json::json!({}),
            serde_json::json!({ "delivered_per_source": 5 }),
            serde_json::json!({ key: 5, "extra": 1 }),
            serde_json::json!([5]),
            serde_json::json!(5),
            serde_json::json!(null),
        ];
        for section in bad {
            let error = events_bound(&environment(Some(section.clone()))).expect_err(&format!("{section} is refused, not defaulted"));
            assert!(error.to_string().contains("RS-34a"), "{section}: {error}");
        }
    }

    #[test]
    fn rs_34a_the_kernel_reads_three_sections_and_serves_the_events_one() {
        assert_eq!(KERNEL_SECTIONS.len(), 3);
        let profile = environment(Some(serde_json::json!({ "delivered_per_source_kind": 7 })));
        assert_eq!(profile.section("ezsdr.events"), Some(&serde_json::json!({ "delivered_per_source_kind": 7 })));
    }
}
