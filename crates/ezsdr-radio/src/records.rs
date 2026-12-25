//! The bound on a Provider's per-Run row lists (RM-42): the first N rows of each kind, the rest counted. `record_rows_per_kind` parses here so every
//! Provider reads the one selector key the same way.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;

use ezsdr_kernel::spec::{Ident, Scalar, Value};
use serde_json::Value as Json;

/// Rows of each kind a Run keeps by default (RM-42's `record_rows_per_kind`).
pub const DEFAULT_RECORD_ROWS: usize = 1_000;
/// Kinds a section tracks by name; the rest share `other` (a kind's budget is its own, `other`'s included).
pub const KIND_CAP: usize = 64;
/// The kind that holds every kind past [`KIND_CAP`].
pub const OTHER: &str = "other";

/// The budget a row is counted against.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RowKey {
    /// Counted against this kind's budget; it is one of at most [`KIND_CAP`] kinds a list tells apart.
    Kind(String),
    /// A kind the stream layout fixes (see [`RowKey::stream`]): counted against its own budget, outside the cap, never routed to `other`.
    Stream(String),
}

impl RowKey {
    /// A row of this kind.
    pub fn kind(kind: impl Into<String>) -> RowKey {
        RowKey::Kind(kind.into())
    }

    /// A row of transmit stream `k`: kind `s<k>`, or `<prefix>:s<k>`. The layout fixes the streams at prepare, so these kinds never count against
    /// [`KIND_CAP`] (RM-42).
    pub fn stream(prefix: Option<&str>, k: usize) -> RowKey {
        RowKey::Stream(match prefix {
            Some(prefix) => format!("{prefix}:s{k}"),
            None => format!("s{k}"),
        })
    }
}

/// Where a row was counted: the budget it went against, and whether it was kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    bucket: String,
    kept: bool,
}

impl Slot {
    /// Whether the row was kept (else it was only counted).
    pub fn is_kept(&self) -> bool {
        self.kept
    }
}

/// The count behind [`Bounded`]: the first `limit` rows of each kind are kept, the rest counted. A Provider that stores its rows itself asks it [`Budget::admit`].
#[derive(Clone, Debug)]
pub struct Budget {
    limit: usize,
    kept: BTreeMap<String, usize>,
    /// The kinds that came as [`RowKey::Stream`]: they are not among the named kinds the cap counts.
    streams: BTreeSet<String>,
    omitted: BTreeMap<String, u64>,
}

impl Budget {
    /// An empty budget keeping `limit` rows of each kind.
    pub fn new(limit: usize) -> Budget {
        Budget { limit, kept: BTreeMap::new(), streams: BTreeSet::new(), omitted: BTreeMap::new() }
    }

    /// Counts a row against its kind and says whether to keep it. A [`RowKey::Kind`] that arrives after [`KIND_CAP`] others goes to `other`.
    pub fn admit(&mut self, key: RowKey) -> Slot {
        let (kind, stream) = match key {
            RowKey::Kind(kind) => (kind, false),
            RowKey::Stream(kind) => (kind, true),
        };
        debug_assert!(!self.kept.contains_key(&kind) || self.streams.contains(&kind) == stream, "a plain kind and a stream kind must not share the name `{kind}`");
        let named = self.kept.keys().filter(|name| name.as_str() != OTHER && !self.streams.contains(*name)).count();
        let bucket = if stream || self.kept.contains_key(&kind) || named < KIND_CAP { kind } else { OTHER.to_owned() };
        if stream {
            self.streams.insert(bucket.clone());
        }
        let kept = self.kept.entry(bucket.clone()).or_default();
        let keep = *kept < self.limit;
        if keep {
            *kept += 1;
        } else {
            *self.omitted.entry(bucket.clone()).or_default() += 1;
        }
        Slot { bucket, kept: keep }
    }

    /// Takes back a row that no longer exists (a roll-back removed it): its budget, or its omission, is free again. A kind stays named at count 0 (it keeps its cap slot, as UHD never frees one).
    pub fn release(&mut self, slot: &Slot) {
        if slot.kept {
            if let Some(kept) = self.kept.get_mut(&slot.bucket) {
                *kept = kept.saturating_sub(1);
            }
        } else if let Some(omitted) = self.omitted.get_mut(&slot.bucket) {
            *omitted = omitted.saturating_sub(1);
            if *omitted == 0 {
                self.omitted.remove(&slot.bucket);
            }
        }
    }

    /// The rows left out, by kind.
    pub fn omitted(&self) -> &BTreeMap<String, u64> {
        &self.omitted
    }
}

/// A push-only list of rows that keeps the first `limit` of each kind and counts the rest. It derefs to the kept rows, so a reader sees one array.
#[derive(Clone, Debug)]
pub struct Bounded {
    rows: Vec<Json>,
    budget: Budget,
}

impl Bounded {
    /// An empty list keeping `limit` rows of each kind.
    pub fn new(limit: usize) -> Bounded {
        Bounded { rows: Vec::new(), budget: Budget::new(limit) }
    }

    /// Counts the row against its kind, then keeps it while the kind has budget.
    pub fn push(&mut self, key: RowKey, row: Json) {
        self.push_kept(key, row);
    }

    /// [`Bounded::push`], saying whether the row was kept.
    pub fn push_kept(&mut self, key: RowKey, row: Json) -> bool {
        let kept = self.budget.admit(key).kept;
        if kept {
            self.rows.push(row);
        }
        kept
    }

    /// The kept rows, to settle one in place (a row's counts cannot change).
    pub fn rows_mut(&mut self) -> &mut [Json] {
        &mut self.rows
    }

    /// The rows left out, by kind.
    pub fn omitted(&self) -> &BTreeMap<String, u64> {
        self.budget.omitted()
    }
}

impl Deref for Bounded {
    type Target = [Json];
    fn deref(&self) -> &[Json] {
        &self.rows
    }
}

/// `UR-22` of `UR-22: the rest`, the rule id a reason starts with, if it does.
pub fn rule_id(reason: &str) -> Option<&str> {
    let (id, _) = reason.split_once(':')?;
    let (letters, digits) = id.split_once('-')?;
    let numbers = digits.trim_end_matches(|c: char| c.is_ascii_lowercase());
    (!letters.is_empty() && letters.bytes().all(|b| b.is_ascii_uppercase()) && !numbers.is_empty() && numbers.bytes().all(|b| b.is_ascii_digit()) && digits.len() - numbers.len() <= 1).then_some(id)
}

/// The binding selector's `record_rows_per_kind`: an Int in 1..=100000, else [`DEFAULT_RECORD_ROWS`]. `rule` is the refusing Provider's rule id.
pub fn rows_per_kind(selector: &BTreeMap<Ident, Value>, rule: &str) -> Result<usize, String> {
    match selector.get(&Ident::parse("record_rows_per_kind").expect("a selector key")) {
        None => Ok(DEFAULT_RECORD_ROWS),
        Some(Value::Scalar(Scalar::Int(n))) if (1..=100_000).contains(n) => Ok(*n as usize),
        Some(_) => Err(format!("{rule}: selector `record_rows_per_kind` must be an Int in 1..=100000")),
    }
}

/// RM-41's default `tx_booked_bytes`: 1 GiB.
pub const DEFAULT_TX_BOOKED_BYTES: u64 = 1 << 30;

/// The binding selector's `tx_booked_bytes` (RM-41): an Int >= 1, else [`DEFAULT_TX_BOOKED_BYTES`]. `rule` is the refusing Provider's rule id.
pub fn tx_booked_bytes(selector: &BTreeMap<Ident, Value>, rule: &str) -> Result<u64, String> {
    match selector.get(&Ident::parse("tx_booked_bytes").expect("a selector key")) {
        None => Ok(DEFAULT_TX_BOOKED_BYTES),
        Some(Value::Scalar(Scalar::Int(n))) if *n >= 1 => Ok(*n as u64),
        Some(_) => Err(format!("{rule}: selector `tx_booked_bytes` must be an Int >= 1")),
    }
}

/// The Provider section `<namespace>.limits` (RM-42): the effective values of the binding's two bounds, under their selector key names. Written once for both Providers.
pub fn limits_section(record_rows_per_kind: usize, tx_booked_bytes: u64) -> Json {
    serde_json::json!({ "record_rows_per_kind": record_rows_per_kind, "tx_booked_bytes": tx_booked_bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rows(n: usize) -> impl Iterator<Item = Json> {
        (0..n).map(|i| json!({ "i": i }))
    }

    fn kind(name: &str) -> RowKey {
        RowKey::kind(name)
    }

    fn omitted(bounded: &Bounded) -> BTreeMap<&str, u64> {
        bounded.omitted().iter().map(|(kind, n)| (kind.as_str(), *n)).collect()
    }

    // B1
    #[test]
    fn bound_a_kind_keeps_its_first_n_rows_and_counts_the_rest() {
        let mut bounded = Bounded::new(DEFAULT_RECORD_ROWS);
        for row in rows(1_001) {
            bounded.push(kind("k"), row);
        }
        assert_eq!(bounded.len(), 1_000);
        assert!(bounded.iter().enumerate().all(|(i, row)| row["i"] == i), "the first 1000, in order");
        assert_eq!(omitted(&bounded), BTreeMap::from([("k", 1)]));
        let mut exact = Bounded::new(DEFAULT_RECORD_ROWS);
        for row in rows(1_000) {
            exact.push(kind("k"), row);
        }
        assert_eq!((exact.len(), exact.omitted().len()), (1_000, 0), "a kind at its limit leaves nothing out");
    }

    // B2
    #[test]
    fn bound_two_kinds_keep_their_own_budgets() {
        let mut bounded = Bounded::new(1_000);
        for (i, row) in rows(1_510).enumerate() {
            bounded.push(kind(if i % 151 == 0 { "b" } else { "a" }), row);
        }
        assert_eq!(bounded.len(), 1_000 + 10, "a keeps 1000, b keeps its 10");
        assert_eq!(omitted(&bounded), BTreeMap::from([("a", 500)]));
    }

    // B3
    #[test]
    fn bound_a_one_off_after_a_flood_is_kept() {
        let mut bounded = Bounded::new(1_000);
        for row in rows(1_500) {
            bounded.push(kind("a"), row);
        }
        bounded.push(kind("b"), json!({ "one_off": true }));
        assert!(bounded.last().is_some_and(|row| row["one_off"] == true), "the one-off kind is kept");
        assert_eq!(omitted(&bounded), BTreeMap::from([("a", 500)]));
    }

    // B4
    #[test]
    fn bound_stream_kinds_are_outside_the_cap_and_keep_their_own_budget() {
        let mut bounded = Bounded::new(2);
        for k in 0..70 {
            for i in 0..3 {
                bounded.push(RowKey::stream(None, k), json!({ "s": k, "i": i }));
            }
        }
        assert_eq!(bounded.len(), 140, "70 streams keep their first two rows each: none spilled into `other`");
        assert_eq!(bounded.omitted().len(), 70);
        assert!(bounded.omitted().keys().all(|name| name.starts_with('s')) && bounded.omitted().values().all(|n| *n == 1));
        // The 65th and later plain kinds still share `other` (budget 2), whatever streams exist.
        for i in 0..64 {
            bounded.push(kind(&format!("k{i}")), json!({ "k": i }));
        }
        for i in 64..67 {
            bounded.push(kind(&format!("k{i}")), json!({ "k": i }));
        }
        assert_eq!(bounded.omitted().get(OTHER), Some(&1), "k64 and k65 fill `other`, k66 is counted");
        // A stream kind that first arrives after the 64 plain kinds exist is still its own kind with its own budget: `other` is untouched.
        for i in 0..3 {
            bounded.push(RowKey::stream(Some("BurstAck"), 70), json!({ "late": i }));
        }
        assert_eq!(bounded.omitted().get("BurstAck:s70"), Some(&1), "a late stream kind keeps its first two rows");
        assert_eq!(bounded.omitted().get(OTHER), Some(&1), "and none of it went to `other`");
        assert_eq!(RowKey::stream(Some("BurstAck"), 3), RowKey::Stream("BurstAck:s3".to_owned()));
        assert_eq!(RowKey::stream(None, 0), RowKey::Stream("s0".to_owned()));
    }

    // B5
    #[test]
    fn bound_the_65th_kind_goes_to_other() {
        let mut bounded = Bounded::new(1);
        for i in 0..64 {
            bounded.push(kind(&format!("k{i}")), json!({ "k": i }));
        }
        assert_eq!(bounded.len(), 64);
        bounded.push(kind("k64"), json!({ "k": 64 }));
        bounded.push(kind("k65"), json!({ "k": 65 }));
        assert_eq!(bounded.len(), 65, "k64 is kept under `other`");
        assert_eq!(omitted(&bounded), BTreeMap::from([("other", 1)]), "k65 shares the one row of `other`");
        bounded.push(kind("k0"), json!({ "k": "again" }));
        assert_eq!(omitted(&bounded), BTreeMap::from([("k0", 1), ("other", 1)]), "a kind keyed before the cap keeps its own budget");
    }

    // B6
    #[test]
    fn bound_counts_before_it_keeps() {
        let (limit, kinds, pushes) = (7_usize, 100_usize, 5_000_usize);
        let mut bounded = Bounded::new(limit);
        let mut seed = 12_345_u64;
        let mut named: Vec<usize> = Vec::new();
        let mut pushed: BTreeMap<String, usize> = BTreeMap::new();
        let mut kept_rows: BTreeMap<String, usize> = BTreeMap::new();
        for _ in 0..pushes {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let k = ((seed >> 33) as usize) % kinds;
            // The independent first-64 mapping: the first 64 distinct kinds in push order are their own buckets, later kinds land in `other`.
            if !named.contains(&k) && named.len() < KIND_CAP {
                named.push(k);
            }
            let bucket = if named.contains(&k) { format!("k{k}") } else { OTHER.to_owned() };
            *pushed.entry(bucket.clone()).or_default() += 1;
            let before = bounded.len();
            bounded.push(kind(&format!("k{k}")), json!({ "k": k }));
            if bounded.len() > before {
                *kept_rows.entry(bucket).or_default() += 1;
            }
        }
        for (bucket, pushes) in &pushed {
            let kept = kept_rows.get(bucket).copied().unwrap_or(0);
            let left_out = bounded.omitted().get(bucket).copied().unwrap_or(0) as usize;
            assert_eq!(kept + left_out, *pushes, "{bucket}: kept + omitted == pushed");
        }
        assert_eq!(kept_rows.values().sum::<usize>(), bounded.len());
        assert_eq!(bounded.len() + bounded.omitted().values().sum::<u64>() as usize, pushes);
    }

    // B7
    #[test]
    fn bound_derefs_to_the_rows_in_write_order() {
        let mut bounded = Bounded::new(2);
        for (i, name) in ["a", "b", "a", "c", "b", "a"].into_iter().enumerate() {
            bounded.push(kind(name), json!({ "i": i, "kind": name }));
        }
        let order: Vec<i64> = bounded.iter().map(|row| row["i"].as_i64().unwrap()).collect();
        assert_eq!(order, [0, 1, 2, 3, 4], "push order, not kind order");
        assert_eq!(bounded[3]["kind"], "c");
        assert_eq!(bounded.to_vec().len(), 5);
        assert_eq!(bounded.last().map(|row| row["i"].clone()), Some(json!(4)));
    }

    // B8
    #[test]
    fn bound_a_limit_of_one() {
        let mut bounded = Bounded::new(1);
        for name in ["a", "a", "b", "b", "b"] {
            bounded.push(kind(name), json!({ "kind": name }));
        }
        assert_eq!(bounded.iter().map(|row| row["kind"].as_str().unwrap()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(omitted(&bounded), BTreeMap::from([("a", 1), ("b", 2)]));
    }

    #[test]
    fn budget_release_frees_a_kept_row_and_an_omitted_one() {
        let mut budget = Budget::new(1);
        let (first, second) = (budget.admit(kind("k")), budget.admit(kind("k")));
        assert_eq!((first.is_kept(), second.is_kept(), budget.omitted().get("k").copied()), (true, false, Some(1)));
        budget.release(&second);
        assert!(budget.omitted().is_empty(), "an omitted row that no longer exists is no longer counted");
        assert!(!budget.admit(kind("k")).is_kept(), "the kept row still holds the budget");
        budget.release(&first);
        assert!(budget.admit(kind("k")).is_kept(), "a released kept row frees its place");
    }

    #[test]
    fn rm_41_tx_booked_bytes_is_an_int_from_1_and_defaults_to_1_gib() {
        let selector = |value: Option<Value>| value.into_iter().map(|value| (Ident::parse("tx_booked_bytes").unwrap(), value)).collect::<BTreeMap<_, _>>();
        assert_eq!(tx_booked_bytes(&selector(None), "XX-1"), Ok(1 << 30));
        for n in [1, 4096, 1 << 40] {
            assert_eq!(tx_booked_bytes(&selector(Some(Value::Scalar(Scalar::Int(n)))), "XX-1"), Ok(n as u64));
        }
        for bad in [Value::Scalar(Scalar::Int(0)), Value::Scalar(Scalar::Int(-1)), Value::num(1.5).unwrap(), Value::Scalar(Scalar::Str("1".into())), Value::Scalar(Scalar::Bool(true))] {
            assert_eq!(tx_booked_bytes(&selector(Some(bad)), "XX-1"), Err("XX-1: selector `tx_booked_bytes` must be an Int >= 1".to_owned()));
        }
    }

    #[test]
    fn rm_42_the_limits_section_names_both_bounds_by_their_selector_keys() {
        assert_eq!(limits_section(7, 4096), json!({ "record_rows_per_kind": 7, "tx_booked_bytes": 4096 }));
    }

    #[test]
    fn rm_42_rule_id_is_the_capitals_dash_number_prefix_of_a_reason() {
        for (reason, id) in [("UR-22: x", Some("UR-22")), ("UR-22b: x", Some("UR-22b"))] {
            assert_eq!(rule_id(reason), id, "{reason}");
        }
        for reason in ["UR-22 x", "-22: x", "ur-22: x", "UR-: x", "UR-1x2: x", "UR-22ab: x", "UR-222ab: x"] {
            assert_eq!(rule_id(reason), None, "{reason}");
        }
    }

    #[test]
    fn rm_42_a_kept_row_is_settled_in_place() {
        let mut bounded = Bounded::new(1);
        bounded.push(kind("k"), json!("pending"));
        bounded.rows_mut()[0] = json!("applied");
        assert_eq!(*bounded, [json!("applied")]);
    }
}
