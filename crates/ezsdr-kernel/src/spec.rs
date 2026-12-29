//! Identifiers, values, constraints and the ExperimentSpec envelope —
//! `03-spec-and-binding.md` SB-1…SB-20, SB-47 (Vision §8, §9, §10).

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::contract::PortRef;
use crate::event::{EventKind, Target};
use crate::id::ResourceId;
use crate::module_api::{ComponentDescriptor, ModuleRegistry, UpdateClass};
use crate::policy::Reaction;
use crate::stream::BackPressure;

/// A name inside one document, matching `^[a-z][a-z0-9_]*$`.
///
/// Names are compared as bytes; there is no case folding and no Unicode
/// normalisation, so the canonical form of OV-15 stays byte-comparable.
///
/// Rule: SB-1.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct Ident(String);

/// A dotted sequence of `Ident`s owned by a Vocabulary or a Module,
/// matching `^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$`.
///
/// Rule: SB-1.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct Namespace(String);

/// A `<vocabulary prefix><path>` or `ext.<module-id>.<path>` key: a Vocabulary key
/// matches `^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+$` and an Extension key
/// `^ext(\.[A-Za-z0-9_-]+){2,}$`; a key beginning `ext.` is read as an Extension key only.
///
/// The Kernel checks the prefix and the value's shape against the `KeyDecl` and
/// never interprets the meaning (audit Finding 7).
///
/// Rule: SB-1, SB-2, MA-34.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct Key(String);

fn parse_segment(seg: &str) -> bool {
    let mut chars = seg.chars();
    matches!(chars.next(), Some('a'..='z')) && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

impl Ident {
    /// Parses an identifier (SB-1).
    pub fn parse(s: &str) -> Result<Ident, SpecError> {
        if parse_segment(s) { Ok(Ident(s.to_owned())) } else { Err(SpecError::UnknownField { path: s.to_owned() }) }
    }

    /// The name as written (SB-1).
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Namespace {
    /// Parses a dotted namespace (SB-1).
    pub fn parse(s: &str) -> Result<Namespace, SpecError> {
        if s.split('.').all(parse_segment) { Ok(Namespace(s.to_owned())) } else { Err(SpecError::UnknownField { path: s.to_owned() }) }
    }

    /// The namespace as written (SB-1).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// True when `self` is `other` or lies under it, on segment boundaries (SB-2).
    pub fn is_under(&self, other: &Namespace) -> bool {
        self.0 == other.0 || self.0.strip_prefix(&other.0).is_some_and(|suffix| suffix.starts_with('.'))
    }
}

impl Key {
    /// Parses a key; at least two segments, since a bare prefix names no path (SB-2).
    pub fn parse(s: &str) -> Result<Key, SpecError> {
        let segments = s.split('.').count();
        // An `ext.` key carries a **Module id**, whose grammar (SB-1's table SB-T0) is laxer than a
        // Vocabulary prefix's: it admits `A-Z`, `-` and a leading digit. Holding an
        // `ext.` key to `Ident`'s grammar made MA-34's escape hatch unusable for every
        // Module whose id contains a dash or a capital — refused at `parse`, before
        // any rule could run (SB-1, SB-2, MA-34).
        let ok =
            if let Some(rest) = s.strip_prefix("ext.") { rest.split('.').count() >= 2 && rest.split('.').all(crate::id::is_module_segment) } else { segments >= 2 && s.split('.').all(parse_segment) };
        if ok { Ok(Key(s.to_owned())) } else { Err(SpecError::UnknownKey { key: s.to_owned(), reason: "SB-2: it is not a well-formed key".to_owned() }) }
    }

    /// The key as written (SB-2).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// True when the key sits under `prefix` (SB-2, MA-34).
    pub fn has_prefix(&self, prefix: &Namespace) -> bool {
        self.0.strip_prefix(prefix.as_str()).is_some_and(|suffix| suffix.starts_with('.'))
    }

    /// The `ext.<module-id>` escape prefix (MA-34).
    pub fn is_extension(&self) -> bool {
        self.0.starts_with("ext.")
    }
}

// SB-1 at the document boundary (D95): each name type deserialises through its own
// `parse`, so a document cannot carry a name a Rust caller could not have built.
impl<'de> Deserialize<'de> for Ident {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        crate::id::parsed(d, "an Ident", Ident::parse)
    }
}

impl<'de> Deserialize<'de> for Namespace {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        crate::id::parsed(d, "a Namespace", Namespace::parse)
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        crate::id::parsed(d, "a Key", Key::parse)
    }
}

macro_rules! display_newtype {
    ($($t:ty),*) => {$(
        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) }
        }
    )*};
}
display_newtype!(Ident, Namespace, Key);

/// A finite 64-bit float: NaN and the infinities are refused, so OV-15's
/// canonicaliser never meets one.
///
/// Rule: SB-4, OV-15.
// The field is private and `new` is the only way in, deserialising included.
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug, Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct Finite(f64);

impl Finite {
    /// `x`, unless it is NaN or an infinity (SB-4).
    pub fn new(x: f64) -> Option<Finite> {
        x.is_finite().then_some(Finite(x))
    }

    /// The float (SB-4).
    pub fn get(self) -> f64 {
        self.0
    }
}

impl<'de> Deserialize<'de> for Finite {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Finite::new(f64::deserialize(d)?).ok_or_else(|| serde::de::Error::custom("SB-4: a number must be finite"))
    }
}

/// The one scalar type: a `Value`'s scalar, a constraint's and a capability's value,
/// and a `DataContract` attribute (SB-4, SB-5, SC-2).
///
/// Carries no tag (OV-13's carve-out): a scalar is the value an author wrote, not a
/// two-field object wrapping it.
///
/// Rule: SB-4, SB-6, SC-2.
#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum Scalar {
    /// A boolean.
    Bool(bool),
    /// A signed 64-bit integer, written as an exact decimal by the canonicaliser (OV-15).
    Int(i64),
    /// A finite float (OV-15).
    Num(Finite),
    /// A string.
    Str(String),
}

/// A scalar, or a list or map of scalars. One level is the type: nothing deeper can
/// be built or parsed.
///
/// A Spec is data, not a document tree: one level is what a structured parameter
/// such as a capture request needs, and more invites the schema-inside-a-schema
/// that Vision §9 rejects.
///
/// Rule: SB-4.
#[derive(Clone, PartialEq, Debug, Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum Value {
    /// A scalar.
    Scalar(Scalar),
    /// A list of scalars.
    List(Vec<Scalar>),
    /// A map of scalars. A key is any string: the Kernel imposes no grammar on it (SB-4).
    Map(BTreeMap<String, Scalar>),
}

/// Reads a `Scalar`, and with `nested` a `Value`. By hand: `untagged` would take an integer that `Int` cannot hold as the nearest float (SB-4).
struct ValueVisitor {
    nested: bool,
}

impl<'de> serde::de::Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.nested { "a boolean, a number, a string, or a list or map of them" } else { "a boolean, a number or a string" })
    }

    fn visit_bool<E: serde::de::Error>(self, x: bool) -> Result<Value, E> {
        Ok(Value::Scalar(Scalar::Bool(x)))
    }

    fn visit_i64<E: serde::de::Error>(self, x: i64) -> Result<Value, E> {
        Ok(Value::Scalar(Scalar::Int(x)))
    }

    fn visit_u64<E: serde::de::Error>(self, x: u64) -> Result<Value, E> {
        i64::try_from(x).map(|x| Value::Scalar(Scalar::Int(x))).map_err(|_| E::custom(format_args!("SB-4: the integer {x} is above {}, the largest one a value holds", i64::MAX)))
    }

    fn visit_f64<E: serde::de::Error>(self, x: f64) -> Result<Value, E> {
        Value::num(x).ok_or_else(|| E::custom("SB-4: a number must be finite"))
    }

    fn visit_str<E: serde::de::Error>(self, x: &str) -> Result<Value, E> {
        Ok(Value::Scalar(Scalar::Str(x.to_owned())))
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, list: A) -> Result<Value, A::Error> {
        if !self.nested {
            return Err(serde::de::Error::invalid_type(serde::de::Unexpected::Seq, &self));
        }
        Vec::deserialize(serde::de::value::SeqAccessDeserializer::new(list)).map(Value::List)
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Value, A::Error> {
        if !self.nested {
            return Err(serde::de::Error::invalid_type(serde::de::Unexpected::Map, &self));
        }
        BTreeMap::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Value::Map)
    }
}

impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match d.deserialize_any(ValueVisitor { nested: false })? {
            Value::Scalar(scalar) => Ok(scalar),
            Value::List(_) | Value::Map(_) => unreachable!("only a nested visitor builds one"),
        }
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(ValueVisitor { nested: true })
    }
}

/// The declared shape of a key's value (SB-2, MA-34).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum ValueKind {
    /// A boolean.
    Bool,
    /// An integer.
    Int,
    /// A float.
    Num,
    /// A string.
    Str,
    /// A list of scalars.
    List,
    /// A map of scalars.
    Map,
}

impl Scalar {
    /// The declared shape this scalar has (SB-2).
    pub fn kind(&self) -> ValueKind {
        match self {
            Scalar::Bool(_) => ValueKind::Bool,
            Scalar::Int(_) => ValueKind::Int,
            Scalar::Num(_) => ValueKind::Num,
            Scalar::Str(_) => ValueKind::Str,
        }
    }
}

/// Whether a declaration of `declared` accepts a found `found` (SB-2, SB-6): a `Num`
/// declaration accepts an `Int` scalar too, and every other pair is the same kind.
/// The two places a shape meets a declaration — a constraint's scalars at
/// `validate()`, and a `Value` at `validate()` or admission — share this one rule
/// (pre-freeze item 3).
pub(crate) fn kind_accepts(declared: ValueKind, found: ValueKind) -> bool {
    declared == found || (declared == ValueKind::Num && found == ValueKind::Int)
}

/// A value as a document writes it: `20.0`, `"RX2"`, `[1,2]`. For the reasons a user reads.
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&serde_json::to_string(self).map_err(|_| fmt::Error)?)
    }
}

impl fmt::Display for Scalar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&serde_json::to_string(self).map_err(|_| fmt::Error)?)
    }
}

impl fmt::Display for Constraint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Constraint::Eq { value } => write!(f, "{value}"),
            Constraint::Nearest { value, min: None, max: None } => write!(f, "nearest to {value}"),
            Constraint::Nearest { value, min, max } => write!(f, "nearest to {value}, {}", Constraint::Range { min: min.clone(), max: max.clone() }),
            Constraint::Range { min: Some(min), max: Some(max) } => write!(f, "between {min} and {max}"),
            Constraint::Range { min: Some(value), max: None } => write!(f, "at least {value}"),
            Constraint::Range { min: None, max: Some(value) } => write!(f, "at most {value}"),
            Constraint::Range { min: None, max: None } => f.write_str("any value"),
            Constraint::Present {} => f.write_str("present"),
            Constraint::Set { values } => write!(f, "one of {}", values.iter().map(Scalar::to_string).collect::<Vec<_>>().join(", ")),
        }
    }
}

impl fmt::Display for CapabilityValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CapabilityValue::One { value } => write!(f, "{value}"),
            CapabilityValue::Range { min, max } => write!(f, "{min} to {max}"),
            CapabilityValue::AnyOf { values } => write!(f, "one of {}", values.iter().map(Scalar::to_string).collect::<Vec<_>>().join(", ")),
        }
    }
}

impl fmt::Display for RejectedConstraint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} ({}): {}", self.resource, self.key, self.constraint, self.reason)
    }
}

impl Value {
    /// The declared shape this value has (SB-2).
    pub fn kind(&self) -> ValueKind {
        match self {
            Value::Scalar(s) => s.kind(),
            Value::List(_) => ValueKind::List,
            Value::Map(_) => ValueKind::Map,
        }
    }

    /// The scalar, if this value is one (SB-4).
    pub fn as_scalar(&self) -> Option<&Scalar> {
        match self {
            Value::Scalar(s) => Some(s),
            _ => None,
        }
    }

    /// A float value, unless `x` is NaN or an infinity (SB-4).
    pub fn num(x: f64) -> Option<Value> {
        Finite::new(x).map(|x| Value::Scalar(Scalar::Num(x)))
    }
}

impl From<i64> for Scalar {
    fn from(x: i64) -> Scalar {
        Scalar::Int(x)
    }
}

impl From<bool> for Scalar {
    fn from(x: bool) -> Scalar {
        Scalar::Bool(x)
    }
}

impl From<&str> for Scalar {
    fn from(x: &str) -> Scalar {
        Scalar::Str(x.to_owned())
    }
}

impl From<String> for Scalar {
    fn from(x: String) -> Scalar {
        Scalar::Str(x)
    }
}

impl<T: Into<Scalar>> From<T> for Value {
    fn from(x: T) -> Value {
        Value::Scalar(x.into())
    }
}

impl TryFrom<f64> for Scalar {
    type Error = ();
    fn try_from(x: f64) -> Result<Scalar, ()> {
        Finite::new(x).map(Scalar::Num).ok_or(())
    }
}

impl TryFrom<f64> for Value {
    type Error = ();
    fn try_from(x: f64) -> Result<Value, ()> {
        Value::num(x).ok_or(())
    }
}

/// Equality crosses `Int` and `Num` exactly: two scalars are one value iff they are
/// numerically equal, the `Equal` case of the one order [`cmp_int_num`] defines, so
/// `PartialEq`, SB-6's `Eq`, `Nearest`, `Set`, `Range` and SC-2's "identical" all
/// decide by one relation and cannot disagree (finding D24, D50). `1` and `1.0` are
/// one value and share one canonical form and one hash under OV-15a.
///
/// Rule: SB-6, SC-2, OV-15, OV-15a.
impl PartialEq for Scalar {
    fn eq(&self, other: &Scalar) -> bool {
        self.partial_cmp(other) == Some(std::cmp::Ordering::Equal)
    }
}

/// Orders two scalars of one kind, and an `Int` against a `Num` exactly; `None` across
/// other kinds, which SB-6 reports as `KeyShape`.
///
/// Rule: SB-6.
impl PartialOrd for Scalar {
    fn partial_cmp(&self, other: &Scalar) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (Scalar::Int(a), Scalar::Int(b)) => Some(a.cmp(b)),
            (Scalar::Num(a), Scalar::Num(b)) => a.partial_cmp(b),
            // Exactly, in 128-bit arithmetic, never through `as f64`: above 2^53 that
            // cast made two different numbers equal and equality non-transitive, so
            // `ContractRegistry::register` took a different definition for an
            // identical re-registration (SC-2) and a capability match was inexact.
            (Scalar::Int(a), Scalar::Num(b)) => Some(cmp_int_num(*a, *b)),
            (Scalar::Num(a), Scalar::Int(b)) => Some(cmp_int_num(*b, *a).reverse()),
            (Scalar::Str(a), Scalar::Str(b)) => Some(a.cmp(b)),
            (Scalar::Bool(a), Scalar::Bool(b)) => Some(a.cmp(b)),
            _ => None,
        }
    }
}

/// How near two numbers are when a value a Module applied meets the value asked, relative to the larger and at least this much in absolute terms (SB-6a).
const APPLIED_TOLERANCE: f64 = 1e-12;

/// Whether `applied` is the value `asked` under SB-6a: `|asked − applied| ≤ max(1e-12 · max(|asked|, |applied|), 1e-12)`, `Python`'s `math.isclose(asked, applied, rel_tol=1e-12, abs_tol=1e-12)`. The one definition: not an equivalence (two values each within it of a third need not be within it of each other), so it is used only where an applied value meets a request, never for keys, hashes or `PartialEq`.
///
/// Rule: SB-6a.
pub fn close(asked: f64, applied: f64) -> bool {
    (asked - applied).abs() <= (APPLIED_TOLERANCE * asked.abs().max(applied.abs())).max(APPLIED_TOLERANCE)
}

impl Scalar {
    /// [`PartialOrd::partial_cmp`], except that two `Num`s that are [`close`] are `Equal`: the order an applied value is compared with a request by (SB-6a). `Int` against anything stays exact.
    ///
    /// Rule: SB-6a.
    pub fn cmp_applied(&self, applied: &Scalar) -> Option<std::cmp::Ordering> {
        match (self, applied) {
            (Scalar::Num(a), Scalar::Num(b)) if close(a.get(), b.get()) => Some(std::cmp::Ordering::Equal),
            _ => self.partial_cmp(applied),
        }
    }
}

/// Orders an integer against a float without rounding either.
///
/// This is the **one** relation SB-6 names: `Eq`, `Nearest`, `Set`, `Range` and
/// SC-2's "identical" all decide by it, and `PartialEq` agrees with it by
/// construction. Deciding equality by the canonical form instead was wrong in the
/// direction that matters most: above 2^53 a float's canonical text is the shortest
/// decimal that *names the `f64`*, not the number's exact decimal, so
/// `Int(1152921504606847000)` and `Num(2^60)` share one form and are two different
/// numbers — and `ContractRegistry::register` took one for an identical
/// re-registration of the other, which is SC-2's own named harm (finding D50).
///
/// Rule: SB-6, OV-15.
fn cmp_int_num(a: i64, b: Finite) -> std::cmp::Ordering {
    let b = b.get();
    let floor = b.floor();
    // `floor` is integral and finite; outside `i64` the comparison is decided by sign.
    if floor >= 9_223_372_036_854_775_808.0 {
        return std::cmp::Ordering::Less;
    }
    if floor < -9_223_372_036_854_775_808.0 {
        return std::cmp::Ordering::Greater;
    }
    let whole = floor as i64;
    a.cmp(&whole).then(if b == floor {
        std::cmp::Ordering::Equal
    } else {
        // `b` sits strictly between `whole` and `whole + 1`, so any integer equal to
        // `whole` is below it.
        std::cmp::Ordering::Less
    })
}

/// What a Spec requires of a key. Its value is a [`Scalar`]: a constraint over a
/// list or a map cannot be written, because the matcher would then need the
/// Vocabulary's semantics to compare them.
///
/// Rule: SB-5, decision B1.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Constraint {
    /// Exactly this value.
    Eq {
        /// The value.
        value: Scalar,
    },
    /// Of the values the resource can take within the bounds, the one nearest to
    /// `value`, the lower of two equally near. The one kind that asks a Provider to choose.
    Nearest {
        /// The value to come nearest to, a number.
        value: Scalar,
        /// Lower bound, inclusive.
        min: Option<Scalar>,
        /// Upper bound, inclusive.
        max: Option<Scalar>,
    },
    /// Within these bounds, either of which may be absent. It only filters.
    Range {
        /// Lower bound, inclusive.
        min: Option<Scalar>,
        /// Upper bound, inclusive.
        max: Option<Scalar>,
    },
    /// Any of these values.
    Set {
        /// The permitted values.
        values: Vec<Scalar>,
    },
    /// The key is declared at all.
    Present {},
}

impl Constraint {
    /// Every scalar this constraint mentions (SB-5).
    pub fn values(&self) -> Vec<&Scalar> {
        match self {
            Constraint::Eq { value } => vec![value],
            Constraint::Nearest { value, min, max } => std::iter::once(value).chain(min).chain(max).collect(),
            Constraint::Range { min, max } => min.iter().chain(max.iter()).collect(),
            Constraint::Set { values } => values.iter().collect(),
            Constraint::Present {} => Vec::new(),
        }
    }
}

/// What a Provider declares it can do for a key (spec 05 `ProviderInstance`).
///
/// Rule: SB-6.
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CapabilityValue {
    /// Exactly this value.
    One {
        /// The value.
        value: Scalar,
    },
    /// A continuous range, inclusive.
    Range {
        /// Lower bound.
        min: Scalar,
        /// Upper bound.
        max: Scalar,
    },
    /// A discrete set.
    AnyOf {
        /// The declared values.
        values: Vec<Scalar>,
    },
}

/// What a Vocabulary declares about one key (spec 05, MA-35).
///
/// Rule: SB-2, SB-2a, SB-7, SB-45.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyDecl {
    /// The key this declares (SB-2).
    pub key: Key,
    /// The zero-based position of the declaration's one numbered segment, when it has
    /// one: the declaration then stands for every key of the same length whose
    /// segments equal `key`'s except there, where `key`'s segment — a word of
    /// `[a-z]+` — is followed by a decimal index. Absent declares `key` alone, and
    /// then that spelling **is** a key; with a numbered segment the declaration does
    /// not cover its own spelling (SB-2a).
    #[serde(default)]
    pub indexed: Option<u8>,
    /// The shape its value takes (SB-2).
    pub kind: ValueKind,
    /// Whether a constraint the capability does not satisfy directly may be
    /// offered to the Provider's `coerce` (SB-7).
    pub coercible: bool,
    /// The Vocabulary's default coercion policy for this key (SB-45).
    pub coercion_default: CoercionPolicy,
    /// The update class this key may be changed under during a Run; absent means it
    /// is not changeable during a Run. This is where a **Provider** parameter's
    /// class is declared: §27's own examples of runtime mutation — TX gain, antenna
    /// beam, MCS — and Vision §3's `sdr.rx.gain = 20` all target a Provider, whose
    /// parameters are Vocabulary keys and not `ComponentDescriptor.params`, so
    /// without this RS-17 has nothing to consult for them (SB-2, RS-17, MA-35).
    #[serde(default)]
    pub update_class: Option<crate::module_api::UpdateClass>,
}

/// Whether `s` is the decimal index a numbered segment carries (SB-2a): one to nine
/// ASCII digits, and no leading zero (`0` itself is an index).
fn is_index(s: &str) -> bool {
    !s.is_empty() && s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit()) && (s.len() == 1 || !s.starts_with('0'))
}

/// Whether `word` followed by an index spells `concrete` (SB-2a).
fn is_index_of(concrete: &str, word: &str) -> bool {
    concrete.strip_prefix(word).is_some_and(is_index)
}

impl KeyDecl {
    /// A key that no Run may change: `update_class` is absent. `indexed` is the numbered segment, when the key has one (SB-2, SB-2a).
    pub fn new(key: Key, kind: ValueKind, coercible: bool, coercion_default: CoercionPolicy, indexed: Option<u8>) -> Self {
        Self { key, indexed, kind, coercible, coercion_default, update_class: None }
    }

    /// The declaration's segments (SB-2a).
    fn segments(&self) -> Vec<&str> {
        self.key.as_str().split('.').collect()
    }

    /// The declaration's segment that carries the index, when it has one (SB-2a).
    fn numbered(&self) -> Option<usize> {
        self.indexed.map(usize::from)
    }

    /// Whether this declaration declares `key` (SB-2a): the same number of segments,
    /// each equal to the declaration's except at the numbered segment, where it is
    /// the declaration's segment followed by an index.
    pub(crate) fn declares(&self, key: &Key) -> bool {
        let decl = self.segments();
        let segments: Vec<&str> = key.as_str().split('.').collect();
        let numbered = self.numbered();
        decl.len() == segments.len() && segments.iter().enumerate().all(|(j, s)| if numbered == Some(j) { is_index_of(s, decl[j]) } else { *s == decl[j] })
    }

    /// Whether two declarations cover one concrete key (SB-2a): the same number of
    /// segments, and at every position, where neither is numbered, the two segments
    /// equal, where exactly one is numbered, the other's segment is its word followed
    /// by an index, and where both are numbered, the two words equal.
    pub(crate) fn overlaps(&self, other: &KeyDecl) -> bool {
        let (a, b) = (self.segments(), other.segments());
        let (pa, pb) = (self.numbered(), other.numbered());
        a.len() == b.len()
            && (0..a.len()).all(|j| match (pa == Some(j), pb == Some(j)) {
                (true, false) => is_index_of(b[j], a[j]),
                (false, true) => is_index_of(a[j], b[j]),
                _ => a[j] == b[j],
            })
    }
}

/// What to do when a Provider coerces a requested value (SB-45, SB-46).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "snake_case")]
pub enum CoercionPolicy {
    /// Apply and record.
    Accept,
    /// Apply, record and warn.
    Warn,
    /// Fail the stage with `CoercionRejected`.
    Reject,
}

/// A value the Provider changed, with its reason (SB-44).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Coercion {
    /// The key that was coerced.
    pub key: Key,
    /// What the document asked for.
    pub requested: Value,
    /// What the Provider will apply.
    pub applied: Value,
    /// The Provider's reason, uninterpreted by the Kernel.
    pub reason: String,
}

impl Coercion {
    /// Whether this reports no change: a `Num` asked and a `Num` applied that are [`close`] (SB-6a). The Kernel refuses such a report on a coercible key, since it is the one judge of what a coercion is (SB-44).
    ///
    /// Rule: SB-6a, SB-44.
    pub fn is_no_change(&self) -> bool {
        matches!((self.requested.as_scalar(), self.applied.as_scalar()), (Some(Scalar::Num(asked)), Some(Scalar::Num(applied))) if close(asked.get(), applied.get()))
    }
}

/// A non-fatal note from a stage (SB-38, SB-41).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Warning {
    /// Where it came from.
    pub source: Namespace,
    /// What it says; uninterpreted by the Kernel.
    pub message: String,
}

/// A constraint the bound instance could not satisfy (SB-38).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RejectedConstraint {
    /// The Spec resource whose constraint failed.
    pub resource: Ident,
    /// The key.
    pub key: Key,
    /// What was asked.
    pub constraint: Constraint,
    /// Why it failed, uninterpreted.
    pub reason: String,
}

// ---------------------------------------------------------------- the envelope

/// What a Spec requires of one resource, and nothing about how it is met.
///
/// Direction-asymmetric requests are expressed as distinct keys under the
/// Vocabulary's prefix — `radio.rx.s0.sample_rate_hz`, `radio.tx.s0.sample_rate_hz` —
/// not as one shared value. The Kernel does not know that `rx` means anything.
///
/// Rule: SB-12, decision B2.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceReq {
    /// The kind of resource wanted (SB-12).
    pub kind: Namespace,
    /// Per-key constraints (SB-12).
    #[serde(default)]
    pub requires: BTreeMap<Key, Constraint>,
}

/// A link the Spec's graph declares. Both `policy` and `capacity` are mandatory:
/// SC-19 forbids a default, and SC-21's Sink rule is a statement about the policy.
///
/// Rule: SB-15.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkReq {
    /// The producing port.
    pub from: PortRef,
    /// The consuming port.
    pub to: PortRef,
    /// What happens at capacity (SC-19).
    pub policy: BackPressure,
    /// Queue depth in blocks (SC-19).
    pub capacity: u32,
}

/// A resource name plus an offset from the Run's start, in that resource's stream
/// clock. A Spec cannot name a `ClockDomainId`, because domains are allocated at
/// `prepare` (TM-13a) and fixed at `arm` for a transmit stream (TM-13e).
///
/// Rule: SB-16, decision B4.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpecTime {
    /// The Spec resource whose stream clock the offset counts in.
    pub clock: Ident,
    /// Ticks from the Run's start.
    pub offset_ticks: i64,
}

/// The link that feeds a Sink: the port the samples leave from and the drop-class
/// policy and capacity of the link itself. One shape serves both a Spec `outputs[]`
/// entry and a Session profile's Sink binding, because an output *is* the
/// declaration of that link (SB-17, SB-22, SC-19, SC-21).
///
/// Rule: SB-17, SB-22.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SinkFeed {
    /// The port the samples leave from: a component's port, or a port a bound
    /// resource declares (SB-15, MA-10).
    pub port: PortRef,
    /// What happens at capacity. SC-19 forbids a default, and SC-21 restricts a
    /// link into a Sink to the drop class, so `Block` is refused here.
    pub policy: crate::stream::BackPressure,
    /// Queue depth in blocks; mandatory and at least 1 (SC-19).
    pub capacity: u32,
}

/// An artifact the Run must produce. A capture whose source has no placed Sink is
/// refused at `validate()`.
///
/// Rule: SB-17.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OutputReq {
    /// The artifact's name inside this document.
    pub id: Ident,
    /// The artifact kind; a Sink Module's namespace.
    pub kind: Namespace,
    /// The link that carries the samples to the bound Sink. The output is the
    /// declaration of that link, so SC-19's mandatory policy and capacity live
    /// here rather than in `graph.links` (SB-17).
    pub feed: SinkFeed,
    /// Sink parameters, uninterpreted by the Kernel.
    #[serde(default)]
    pub params: BTreeMap<Key, Value>,
}

/// The Vocabulary majors this Spec's keys belong to. It is the only content of
/// `requirements`; per-resource requirements live in `resources[].requires`, which
/// is the division that makes SB-2's prefix check possible.
///
/// Rule: SB-11.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Requirements {
    /// One entry per Vocabulary the Spec's keys draw on (SB-11).
    #[serde(default)]
    pub vocabularies: Vec<VocabularyReq>,
}

/// One Vocabulary this Spec requires, by namespace and major version (SB-11).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VocabularyReq {
    /// The Vocabulary's namespace, which is also its key prefix (SB-2).
    pub id: Namespace,
    /// The major version required (SB-11).
    pub major: u32,
}

/// The Spec's component graph (SB-15).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpecGraph {
    /// Components by name (SB-15).
    #[serde(default)]
    pub components: BTreeMap<Ident, ComponentDescriptor>,
    /// Links between their ports (SB-15).
    #[serde(default)]
    pub links: Vec<LinkReq>,
}

/// The Spec's failure and coercion tables (SB-18, SB-19).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpecPolicies {
    /// Registered event kinds mapped to reactions; an unregistered kind is refused
    /// at `validate()`, so a misspelling is an error rather than a silently
    /// ineffective entry (SB-18).
    #[serde(default)]
    pub failure: BTreeMap<EventKind, Reaction>,
    /// Per-key coercion policy; SB-45 gives the resolution order (SB-19).
    #[serde(default)]
    pub coercion: BTreeMap<Key, CoercionPolicy>,
    /// What a Run records of the waveforms its components generate; absent means `count`, and the
    /// parsed Spec always states it (SB-19a, RS-44c, RS-45).
    #[serde(default)]
    pub generated_waveforms: GeneratedWaveforms,
}

/// What a Run records of a generated waveform: `count` the admissions only, `hash` also each
/// waveform's hash, `keep` also its bytes (SB-19a, RS-44c, RS-44d).
///
/// Rule: SB-19a, RS-44c, RS-44d.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GeneratedWaveforms {
    /// Admissions are counted; nothing is hashed.
    #[default]
    Count,
    /// Each waveform is hashed once, and its Action carries the hash.
    Hash,
    /// Each waveform is hashed, and the Run's keeper writes the first ones to files (RS-44d).
    Keep,
}

/// One scheduled Action, held as a template because the Spec cannot name a
/// `ClockDomainId` (RS-49a, SB-16).
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleEntry {
    /// When, relative to the Run's start (SB-16).
    pub at: SpecTime,
    /// The Action without its time field (RS-49a).
    pub action: crate::event::ActionTemplate,
}

/// What an experiment requires: intent, portable, with nothing about placement or
/// environment in it.
///
/// Rule: SB-9…SB-20. Vision §8, §9, §10.
#[cfg_attr(not(feature = "testing"), non_exhaustive)]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExperimentSpec {
    /// Mandatory positive integer; this build supports exactly `{1}` (SB-10, SB-47).
    pub version: u32,
    /// The Vocabulary majors the keys belong to (SB-11).
    #[serde(default)]
    pub requirements: Requirements,
    /// Per-resource requirements (SB-12).
    #[serde(default)]
    pub resources: BTreeMap<Ident, ResourceReq>,
    /// Artifacts the Run consumes that no schedule entry carries, such as the waveform a
    /// component transmits: each is verified and stored like a scheduled waveform, so a
    /// Module can read it and name it in an Action (SB-20a, KC-9; Phase 5, KE-1).
    #[serde(default)]
    pub inputs: Vec<crate::manifest::InputRef>,
    /// Components and links (SB-15).
    #[serde(default)]
    pub graph: SpecGraph,
    /// Actions at relative times (SB-16).
    #[serde(default)]
    pub schedule: Vec<ScheduleEntry>,
    /// The artifacts the Run must produce (SB-17).
    #[serde(default)]
    pub outputs: Vec<OutputReq>,
    /// Failure and coercion tables (SB-18, SB-19).
    #[serde(default)]
    pub policies: SpecPolicies,
    /// Namespaced opaque content, copied into the Manifest and never interpreted (SB-20).
    #[serde(default)]
    pub extensions: BTreeMap<Namespace, serde_json::Value>,
}

/// Top-level fields an [`ExperimentSpec`] may carry. An unknown one is
/// `UnknownField`, not a warning: v3's configuration accreted keys nobody removed
/// (SB-9).
pub(crate) const SPEC_TOP_LEVEL: &[&str] = &["version", "requirements", "resources", "inputs", "graph", "schedule", "outputs", "policies", "extensions"];

/// Why a document was refused (SB-9…SB-12, SB-47).
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug)]
pub enum SpecError {
    /// The version is not one Phase 1 supports; it is never interpreted under a
    /// newer version's defaults (SB-47).
    UnsupportedVersion {
        /// What the document declared.
        found: u32,
        /// What this build supports.
        supported: Vec<u32>,
    },
    /// A field outside the closed envelope, or a malformed identifier (SB-9, SB-1).
    UnknownField {
        /// Dotted path to the offending field.
        path: String,
    },
    /// The key is not one the document may use (SB-2, MA-34).
    UnknownKey {
        /// The key.
        key: String,
        /// Why it is not known.
        reason: String,
    },
    /// The value's shape does not match the `KeyDecl`, or two scalars of different
    /// kinds were compared (SB-6).
    KeyShape {
        /// The key or path.
        key: String,
        /// What was wanted.
        expected: String,
        /// What was there.
        found: String,
    },
    /// A Spec resource has no binding (SB-22d).
    UnboundResource {
        /// The resource name.
        name: Ident,
    },
    /// No single instance satisfies the requirement; the Core never assembles a
    /// capability across instances (SB-35).
    NoSingleInstance {
        /// The resource name.
        name: Ident,
        /// The constraint that could not be met by one instance.
        constraint: String,
    },
    /// Two names of SB-22a's one namespace collide — resource names, graph component
    /// names, output ids, Island executor names, Island fragment ids and the `authority`
    /// name — or a name is the reserved `sink` (SB-22a, D83, D96).
    DuplicateBindingName {
        /// The colliding name.
        name: Ident,
        /// Which two sets it is in.
        sets: String,
    },
    /// A binding names a Module that does not hold the role its slot requires
    /// (SB-22e, MA-1).
    WrongBindingRole {
        /// The bound name.
        name: Ident,
        /// The role its name requires.
        expected: String,
        /// The Module bound to it.
        module: String,
    },
    /// Two Spec resources bound to one node the Provider did not declare shareable
    /// (SB-34, MA-10).
    NodeAlreadyBound {
        /// The node both wanted.
        node: String,
        /// The resource that took it.
        first: Ident,
        /// The resource that then asked for it.
        second: Ident,
    },
    /// The arm-order edges form a cycle (SB-39).
    ArmCycle {
        /// The cycle, as a dotted path.
        path: String,
    },
    /// An admission check refused the stage (SB-30).
    Violation(crate::binding::Violation),
    /// A coercion was refused under the `reject` policy (SB-46).
    CoercionRejected(Coercion),
    /// A structural rule of a neighbouring spec failed; the message names it.
    Structural {
        /// What was wrong, naming the rule.
        reason: String,
    },
}

impl fmt::Display for SpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpecError::UnsupportedVersion { found, supported } => {
                write!(f, "document version {found} is not supported (supported: {supported:?})")
            }
            SpecError::UnknownField { path } => write!(f, "unknown field {path:?}"),
            SpecError::UnknownKey { key, reason } => write!(f, "key {key:?} is not known: {reason}"),
            SpecError::KeyShape { key, expected, found } => {
                write!(f, "key {key:?} wanted {expected} and found {found}")
            }
            SpecError::UnboundResource { name } => write!(f, "resource {name} has no binding"),
            SpecError::DuplicateBindingName { name, sets } => {
                write!(f, "SB-22a: {name} collides as {sets}; resource, component, output, Island executor, Island fragment and `authority` names form one namespace")
            }
            SpecError::WrongBindingRole { name, expected, module } => {
                write!(f, "SB-22e: {name} needs a Module holding the {expected} role; {module} does not")
            }
            SpecError::NodeAlreadyBound { node, first, second } => {
                write!(
                    f,
                    "SB-34: {second} wants node {node}, which {first} already binds and which \
                     the Provider does not declare shareable"
                )
            }
            SpecError::NoSingleInstance { name, constraint } => {
                write!(f, "no single instance satisfies {constraint} for {name}")
            }
            SpecError::ArmCycle { path } => write!(f, "arm order has a cycle: {path}"),
            SpecError::Violation(v) => write!(f, "admission violation: {v}"),
            SpecError::CoercionRejected(c) => {
                write!(f, "coercion of {} to {} was rejected", c.key, c.applied)
            }
            SpecError::Structural { reason } => f.write_str(reason),
        }
    }
}

impl std::error::Error for SpecError {}

/// Checks a document's `version` against the versions its own type supports (SB-10, SB-47).
pub(crate) fn check_version(doc: &serde_json::Value, supported: &[u32]) -> Result<u32, SpecError> {
    let found = doc.get("version").and_then(|v| v.as_u64()).ok_or_else(|| SpecError::UnknownField { path: "version".to_owned() })?;
    let found = u32::try_from(found).unwrap_or(u32::MAX);
    if found == 0 || !supported.contains(&found) {
        return Err(SpecError::UnsupportedVersion { found, supported: supported.to_vec() });
    }
    Ok(found)
}

/// Refuses a top-level field outside `allowed` (SB-9, SB-21).
pub(crate) fn check_top_level(doc: &serde_json::Value, allowed: &[&str]) -> Result<(), SpecError> {
    let map = doc.as_object().ok_or_else(|| SpecError::UnknownField { path: "$".to_owned() })?;
    match map.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(SpecError::UnknownField { path: k.clone() }),
        None => Ok(()),
    }
}

impl ExperimentSpec {
    /// Parses and validates a Spec envelope: the version (SB-10, SB-47), the closed
    /// top-level set (SB-9), and then the shapes, which the types hold (SB-4, SB-5)
    /// and which refuse every unknown member.
    ///
    /// v3's `CONSTANTS` and `!COMPUTE(...)` are refused here — by SB-9 as unknown
    /// fields and by SB-4 as values that are not scalars. There is no evaluation
    /// pass; parametrisation is the client-side builder of Vision §9 (SB-14).
    pub fn from_json(doc: &serde_json::Value) -> Result<ExperimentSpec, SpecError> {
        check_version(doc, &[1])?;
        check_top_level(doc, SPEC_TOP_LEVEL)?;
        let read = serde_json::from_value(doc.clone()).map_err(|e| SpecError::Structural { reason: format!("SB-9: {e}") })?;
        static SCHEMA: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
        crate::schema::check_types::<ExperimentSpec>(&SCHEMA, doc)?;
        Ok(read)
    }

    /// Refuses a key whose owner is not a Vocabulary this Spec declares in `requirements`,
    /// with `UnknownKey` (SB-2, MA-34). The owner is the registered Vocabulary that
    /// declares the key ([`ModuleRegistry::vocabulary_of`]), not any declared id the key
    /// happens to start with: ids may differ from prefixes and prefixes nest and are shared. One scan
    /// ([`keyed_entries`](Self::keyed_entries)) covers every key position, so this
    /// check and `validate`'s declaration check cannot see different positions
    /// (pre-freeze item 3).
    pub fn check_key_prefixes(&self, registry: &crate::module_api::ModuleRegistry) -> Result<(), SpecError> {
        for entry in self.keyed_entries() {
            let key = match &entry {
                KeyedEntry::Constraint { key, .. } | KeyedEntry::Output { key, .. } | KeyedEntry::Coercion { key } => *key,
                // A component's parameter key is owned by the component that declares
                // it: no Vocabulary prefix is required (pre-freeze item 3).
                KeyedEntry::ScheduledUpdate { target, key, .. } => {
                    if matches!(target, Target::Component { .. }) {
                        continue;
                    }
                    key
                }
            };
            let declared = |id: &Namespace| self.requirements.vocabularies.iter().any(|r| r.id == *id);
            let owned = match registry.vocabulary_of(key) {
                Some(owner) => declared(&owner.id),
                // No registered Vocabulary declares it: `validate`'s declaration check names that
                // (SB-2a), so here only a declared id it starts with lets it pass.
                None => self.requirements.vocabularies.iter().any(|r| key.has_prefix(&r.id)),
            };
            if !key.is_extension() && !owned {
                return Err(SpecError::UnknownKey { key: key.to_string(), reason: "SB-2: no Vocabulary the Spec declares owns it".to_owned() });
            }
        }
        Ok(())
    }

    /// Refuses a target the Spec does not declare in its own role (SB-16, KC-23): a
    /// `{resource}` name, whose sub-path also keeps SB-1's grammar; an `{output}`
    /// name; a `{component}` in the graph. `validate()` is the one caller: KC-23's
    /// runtime resolution reads the routing built from that validated plan, so it
    /// cannot name another role (review P2-4).
    pub(crate) fn classify_target(&self, target: &Target) -> Result<(), String> {
        match target {
            Target::Resource { resource, path } => {
                if !self.resources.contains_key(resource) {
                    return Err(format!("{target} is not declared by this Spec"));
                }
                if !path.is_empty() {
                    ResourceId::parse(path).map_err(|error| format!("{target}: {error}"))?;
                }
                Ok(())
            }
            Target::Output { output } => {
                if self.outputs.iter().any(|o| &o.id == output) {
                    Ok(())
                } else {
                    Err(format!("{target} is not declared by this Spec"))
                }
            }
            Target::Component { component } => {
                if self.graph.components.contains_key(component) {
                    Ok(())
                } else {
                    Err(format!("{target} is not declared by this Spec"))
                }
            }
        }
    }

    /// The update class a key is declared under for `target` (RS-52, SB-2): a
    /// `{resource}` or `{output}` target's key comes from its Vocabulary `KeyDecl`;
    /// a `{component}` target's key from that component's own `ParamDecl`, with **no**
    /// fallback to a `KeyDecl` when the declaration is missing or fixed. `None` means
    /// no class is declared, and every caller refuses it. This is the one reference
    /// to a declared update class, shared by `validate()` and admission (pre-freeze
    /// item 3).
    pub(crate) fn declared_class(&self, target: &Target, key: &Key, registry: &ModuleRegistry) -> Option<UpdateClass> {
        match target {
            Target::Component { component } => self.graph.components.get(component)?.params.iter().find(|p| &p.key == key)?.update_class,
            Target::Resource { .. } | Target::Output { .. } => registry.key_decl(key)?.update_class,
        }
    }

    /// Every key position of this Spec, with the context its checks read (SB-2,
    /// SB-6, SB-16, RS-52). One iterator feeds the prefix check and `validate`'s
    /// declaration check, so a position the one looks at the other cannot miss
    /// (pre-freeze item 3).
    pub(crate) fn keyed_entries(&self) -> impl Iterator<Item = KeyedEntry<'_>> {
        let resources = self.resources.values().flat_map(|req| req.requires.iter().map(|(key, constraint)| KeyedEntry::Constraint { key, constraint }));
        let outputs = self.outputs.iter().flat_map(|output| output.params.iter().map(|(key, value)| KeyedEntry::Output { key, value }));
        let coercion = self.policies.coercion.keys().map(|key| KeyedEntry::Coercion { key });
        let schedule = self.schedule.iter().filter_map(|entry| match &entry.action {
            crate::event::ActionTemplate::UpdateParameter { target, key, value, .. } => Some(KeyedEntry::ScheduledUpdate { target, key, value }),
            _ => None,
        });
        resources.chain(outputs).chain(coercion).chain(schedule)
    }
}

/// One key position of a Spec (pre-freeze item 3).
#[derive(Clone, Copy, Debug)]
pub(crate) enum KeyedEntry<'a> {
    /// A resource's `requires` (SB-12).
    Constraint {
        /// The key.
        key: &'a Key,
        /// The constraint the key states.
        constraint: &'a Constraint,
    },
    /// An output's `params` (SB-17).
    Output {
        /// The key.
        key: &'a Key,
        /// The value the output states.
        value: &'a Value,
    },
    /// A `policies.coercion` key (SB-19).
    Coercion {
        /// The key.
        key: &'a Key,
    },
    /// A schedule entry's `UpdateParameter`, whose target may be a component
    /// (SB-16, RS-52).
    ScheduledUpdate {
        /// The target it updates.
        target: &'a Target,
        /// The key.
        key: &'a Key,
        /// The value it sets.
        value: &'a Value,
    },
}
