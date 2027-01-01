//! Phase 1 tests for `01-time-model.md`. Each name begins with the rule it proves (OV-19).

use std::cmp::Ordering;
use std::sync::{Arc, Mutex};

use ezsdr_kernel::id::{ClockDomainId, NodeId, ResourceId};
use ezsdr_kernel::module_api::Pacing;
use ezsdr_kernel::time::{
    AbsoluteDeadline, ClockDomain, ClockEstimate, ClockRegistry, ClockRelation, Converted, Duration, EpochRef, ManualTimeAuthority, Rational, RelativeBudget, Rescaled, TimeAuthority, TimeError,
    TimePoint, Validity,
};

const GHZ: u64 = 1_000_000_000;
const MCLK: u64 = 200_000_000;

fn arbitrary(set_by: &str) -> EpochRef {
    EpochRef::Arbitrary { set_by: set_by.to_owned() }
}

fn rat(num: u64, den: u64) -> Rational {
    Rational::new(num, den).expect("valid rational")
}

/// A registry with a 200 MHz device root registered; returns it and the root id.
fn registry_with_device_root() -> (Arc<ClockRegistry>, ClockDomainId) {
    let reg = Arc::new(ClockRegistry::new());
    let root = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(root, rat(MCLK, 1), arbitrary("uhd.set_time_unknown_pps"))).expect("root registers");
    (reg, root)
}

/// Registers a derived domain with the given root ratio and origin.
fn derived(reg: &ClockRegistry, root: ClockDomainId, n: u64, d: u64, origin: i64) -> ClockDomainId {
    let id = reg.allocate_id().unwrap();
    reg.register(ClockDomain::derived(id, root, rat(n, d), origin)).expect("derived registers");
    id
}

fn stream(path: &str) -> ResourceId {
    ResourceId::parse(path).expect("valid resource path")
}

// ---------------------------------------------------------------- representation

#[test]
fn tm_02_rational_normalises_by_gcd() {
    assert_eq!(rat(MCLK, 10), rat(20_000_000, 1));
    assert_eq!(rat(6, 4), rat(3, 2));
    assert_eq!(rat(6, 4).num(), 3);
    assert_eq!(rat(6, 4).den(), 2);
}

#[test]
fn tm_02_rational_rejects_zero() {
    assert_eq!(Rational::new(0, 5), Err(TimeError::InvalidRational));
    assert_eq!(Rational::new(5, 0), Err(TimeError::InvalidRational));
}

#[test]
fn tm_02_rational_mul_div_use_wide_intermediates() {
    let huge = rat(u64::MAX, 1);
    assert_eq!(huge.checked_mul(rat(1, u64::MAX)), Ok(Rational::ONE));
    let p = 1u64 << 40;
    assert_eq!(rat(p, 3).checked_mul(rat(3, p)), Ok(Rational::ONE));
    assert_eq!(rat(p, 3).checked_div(rat(p, 3)), Ok(Rational::ONE));
    // A reduced result that no longer fits in 64 bits is an error, not a wrap.
    assert_eq!(rat(u64::MAX, 1).checked_mul(rat(u64::MAX, 1)), Err(TimeError::Overflow));
}

#[test]
fn tm_02_rational_cmp_cross_multiplies() {
    assert!(rat(1, 3) < rat(2, 5));
    assert!(rat(u64::MAX, 1) > rat(u64::MAX - 1, 1));
    assert!(rat(1, u64::MAX) < rat(1, u64::MAX - 1));
}

// ---------------------------------------------------------------- exact conversion

#[test]
fn tm_04_derived_to_root_exact() {
    let (reg, root) = registry_with_device_root();
    let a = derived(&reg, root, 10, 1, 1_000_000_003);
    let got = reg.convert(TimePoint::new(a, 7), root).expect("same root converts");
    assert_eq!(got, Converted::Exact { point: TimePoint::new(root, 1_000_000_073) });
}

#[test]
fn tm_04_sibling_20_25_msps_exact() {
    let (reg, root) = registry_with_device_root();
    let a = derived(&reg, root, 10, 1, 0); // 20 Msps
    let b = derived(&reg, root, 8, 1, 0); // 25 Msps
    assert_eq!(reg.convert(TimePoint::new(a, 4), b), Ok(Converted::Exact { point: TimePoint::new(b, 5) }));
    assert_eq!(reg.convert(TimePoint::new(a, 1_000_000_000_000), b), Ok(Converted::Exact { point: TimePoint::new(b, 1_250_000_000_000) }));
}

#[test]
fn tm_04_sibling_20_25_msps_inexact() {
    let (reg, root) = registry_with_device_root();
    let a = derived(&reg, root, 10, 1, 0);
    let b = derived(&reg, root, 8, 1, 0);
    let conv = reg.conversion(a, b).expect("same root");
    assert_eq!(conv.apply(TimePoint::new(a, 7)), Ok(Converted::Inexact { floor: TimePoint::new(b, 8), remainder: rat(3, 4) }));
    assert_eq!(conv.try_exact(TimePoint::new(a, 7)), Err(TimeError::Inexact { floor: TimePoint::new(b, 8) }));
}

#[test]
fn tm_04_disjoint_grids_never_exact() {
    let (reg, root) = registry_with_device_root();
    let a = derived(&reg, root, 10, 1, 1_000_000_003);
    let b = derived(&reg, root, 8, 1, 1_000_000_000);
    let conv = reg.conversion(a, b).expect("same root");
    for t in 0..1000 {
        let got = conv.apply(TimePoint::new(a, t)).expect("in range");
        assert!(matches!(got, Converted::Inexact { .. }), "t={t} landed on a shared instant");
    }
}

#[test]
fn tm_08_conversion_overflow_is_error() {
    let (reg, root) = registry_with_device_root();
    let big = 1u64 << 31;
    let slow = derived(&reg, root, big, 1, 0); // one tick = 2^31 root ticks
    let fast = derived(&reg, root, 1, big, 0); // 2^31 ticks per root tick
    let t = TimePoint::new(slow, 1i64 << 62);
    assert_eq!(reg.convert(t, root), Err(TimeError::Overflow));
    assert_eq!(reg.convert(t, fast), Err(TimeError::Overflow));
    // The shrinking direction stays in range, which is what makes the two above a
    // magnitude check rather than a blanket refusal.
    assert!(reg.convert(TimePoint::new(root, 1i64 << 62), slow).is_ok());
}

#[test]
fn tm_03_a_pps_epoch_is_its_own_kind() {
    // TM-3: `pps` names a PPS edge; an `arbitrary` document keeps its meaning even when its
    // `set_by` names a PPS mechanism (invariant 39).
    let pps: EpochRef = serde_json::from_value(serde_json::json!({ "kind": "pps", "set_by": "uhd.set_time_unknown_pps" })).unwrap();
    assert_eq!(pps, EpochRef::Pps { set_by: "uhd.set_time_unknown_pps".to_owned() });
    assert_eq!(serde_json::to_value(&pps).unwrap()["kind"], "pps");
    let old: EpochRef = serde_json::from_value(serde_json::json!({ "kind": "arbitrary", "set_by": "uhd.set_time_unknown_pps" })).unwrap();
    assert_eq!(old, arbitrary("uhd.set_time_unknown_pps"));
}

#[test]
fn tm_03_registration_limits() {
    let (reg, root) = registry_with_device_root();
    let over = (1u64 << 31) + 1;
    let id = reg.allocate_id().unwrap();
    assert_eq!(reg.register(ClockDomain::derived(id, root, rat(over, 1), 0)), Err(TimeError::LimitExceeded));

    let mid = derived(&reg, root, 10, 1, 0);
    let id = reg.allocate_id().unwrap();
    assert!(matches!(reg.register(ClockDomain::derived(id, mid, rat(2, 1), 0)), Err(TimeError::Unrelated { .. })));

    let ghost = ClockDomainId::local(9_999);
    let id = reg.allocate_id().unwrap();
    assert_eq!(reg.register(ClockDomain::derived(id, ghost, rat(2, 1), 0)), Err(TimeError::UnknownDomain { id: ghost }));
}

#[test]
fn tm_03_root_tick_rate_capped() {
    let reg = ClockRegistry::new();
    let id = reg.allocate_id().unwrap();
    let p = 1u64 << 40;
    assert_eq!(reg.register(ClockDomain::root(id, rat(p, p - 1), arbitrary("test"))), Err(TimeError::LimitExceeded));
}

#[test]
fn tm_05_unrelated_roots_need_relation() {
    let (reg, root) = registry_with_device_root();
    assert!(matches!(reg.conversion(root, ClockDomainId::UTC), Err(TimeError::Unrelated { .. })));
}

// ---------------------------------------------------------------- arithmetic

#[test]
fn tm_06_cross_domain_cmp_is_error() {
    let (reg, root) = registry_with_device_root();
    let a = derived(&reg, root, 10, 1, 0);
    let pa = TimePoint::new(a, 5);
    let pr = TimePoint::new(root, 5);
    assert!(matches!(pa.try_cmp(pr), Err(TimeError::DomainMismatch { .. })));
    assert!(matches!(pa.checked_sub(pr), Err(TimeError::DomainMismatch { .. })));
    assert!(matches!(pa.ticks_in(root), Err(TimeError::DomainMismatch { .. })));
    assert_eq!(pa.try_cmp(TimePoint::new(a, 6)), Ok(Ordering::Less));
    assert_eq!(pa.checked_sub(TimePoint::new(a, 2)), Ok(Duration::new(a, 3)));
    assert_eq!(pa.ticks_in(a), Ok(5));
}

#[test]
fn tm_07_duration_add_checks_domain() {
    let (reg, root) = registry_with_device_root();
    let a = derived(&reg, root, 10, 1, 0);
    let pa = TimePoint::new(a, 100);
    assert!(matches!(pa.checked_add(Duration::new(root, 10)), Err(TimeError::DomainMismatch { .. })));
    assert_eq!(pa.checked_add(Duration::new(a, 10)), Ok(TimePoint::new(a, 110)));
    assert!(matches!(pa.checked_sub_duration(Duration::new(root, 10)), Err(TimeError::DomainMismatch { .. })));
    assert_eq!(pa.checked_sub_duration(Duration::new(a, 10)), Ok(TimePoint::new(a, 90)));
}

#[test]
fn tm_08_tick_add_overflow_is_error() {
    let d = ClockDomainId::HOST_MONOTONIC;
    assert_eq!(TimePoint::new(d, i64::MAX).checked_add(Duration::new(d, 1)), Err(TimeError::Overflow));
    assert_eq!(TimePoint::new(d, i64::MIN).checked_sub(TimePoint::new(d, 1)), Err(TimeError::Overflow));
}

#[test]
fn tm_09_duration_nominal_rescale() {
    let (reg, root) = registry_with_device_root();
    let msps20 = derived(&reg, root, 10, 1, 0);
    assert_eq!(reg.rescale(Duration::new(msps20, 1000), ClockDomainId::HOST_MONOTONIC), Ok(Rescaled::Exact { duration: Duration::new(ClockDomainId::HOST_MONOTONIC, 50_000) }));

    let hz3 = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(hz3, rat(3, 1), arbitrary("test"))).expect("root");
    assert_eq!(reg.rescale(Duration::new(hz3, 1), ClockDomainId::HOST_MONOTONIC), Ok(Rescaled::Inexact { floor: Duration::new(ClockDomainId::HOST_MONOTONIC, 333_333_333), remainder: rat(1, 3) }));
}

// ---------------------------------------------------------------- relations

/// `ClockRelation::new`'s arguments, so that a test can change one before building.
#[derive(Clone)]
struct Rel {
    source: ClockDomainId,
    target: ClockDomainId,
    measured_at: TimePoint,
    offset: TimePoint,
    drift: f64,
    drift_uncertainty: f64,
    uncertainty: Duration,
    valid: Validity,
}

impl Rel {
    fn build(self) -> Result<ClockRelation, TimeError> {
        ClockRelation::new(self.source, self.target, self.measured_at, self.offset, self.drift, self.drift_uncertainty, self.uncertainty, "test.poll".to_owned(), self.valid)
    }
}

fn device_to_utc_parts(dev: ClockDomainId, drift: f64, drift_uncertainty: f64) -> Rel {
    Rel {
        source: dev,
        target: ClockDomainId::UTC,
        measured_at: TimePoint::new(dev, 200_000_000),
        offset: TimePoint::new(ClockDomainId::UTC, 1_700_000_000_000_000_000),
        drift,
        drift_uncertainty,
        uncertainty: Duration::new(ClockDomainId::UTC, 50),
        valid: Validity { from: TimePoint::new(dev, 0), to: Some(TimePoint::new(dev, 1 << 40)) },
    }
}

fn device_to_utc(dev: ClockDomainId, drift: f64, drift_uncertainty: f64) -> ClockRelation {
    device_to_utc_parts(dev, drift, drift_uncertainty).build().expect("a well-formed relation")
}

fn malformed(field: &'static str, why: &'static str) -> Result<ClockRelation, TimeError> {
    Err(TimeError::Malformed { field, why })
}

#[test]
fn tm_14_new_refuses_each_malformed_field_by_name() {
    let (_reg, dev) = registry_with_device_root();
    let utc = ClockDomainId::UTC;
    let good = device_to_utc_parts(dev, 1e-6, 1e-8);
    let with = |f: &dyn Fn(&mut Rel)| {
        let mut rel = good.clone();
        f(&mut rel);
        rel.build()
    };
    let not_source = "is not in the source domain";
    let not_target = "is not in the target domain";
    let cases: Vec<(Result<ClockRelation, TimeError>, Result<ClockRelation, TimeError>)> = vec![
        (with(&|r| r.measured_at = TimePoint::new(utc, 0)), malformed("measured_at", not_source)),
        (with(&|r| r.valid.from = TimePoint::new(utc, 0)), malformed("valid.from", not_source)),
        (with(&|r| r.valid.to = Some(TimePoint::new(utc, 0))), malformed("valid.to", not_source)),
        (with(&|r| r.offset = TimePoint::new(dev, 0)), malformed("offset", not_target)),
        (with(&|r| r.uncertainty = Duration::new(dev, 50)), malformed("uncertainty", not_target)),
        (with(&|r| r.uncertainty = Duration::new(utc, -1)), malformed("uncertainty", "is negative")),
        (with(&|r| r.drift = f64::NAN), malformed("drift", "is not finite")),
        (with(&|r| r.drift = f64::INFINITY), malformed("drift", "is not finite")),
        (with(&|r| r.drift = f64::NEG_INFINITY), malformed("drift", "is not finite")),
        (with(&|r| r.drift_uncertainty = f64::NAN), malformed("drift_uncertainty", "is not finite")),
        (with(&|r| r.drift_uncertainty = f64::INFINITY), malformed("drift_uncertainty", "is not finite")),
        (with(&|r| r.drift_uncertainty = -1e-12), malformed("drift_uncertainty", "is negative")),
        (with(&|r| r.valid = Validity { from: TimePoint::new(dev, 10), to: Some(TimePoint::new(dev, 9)) }), malformed("valid.to", "precedes valid.from")),
    ];
    for (i, (got, want)) in cases.into_iter().enumerate() {
        assert_eq!(got, want, "case {i}");
    }
    // The boundaries are accepted: zero bounds, a negative zero, and a one-instant window.
    assert!(with(&|r| r.uncertainty = Duration::new(utc, 0)).is_ok());
    assert!(with(&|r| r.drift_uncertainty = -0.0).is_ok());
    assert!(with(&|r| r.valid = Validity { from: TimePoint::new(dev, 9), to: Some(TimePoint::new(dev, 9)) }).is_ok());
    assert!(with(&|r| r.valid.to = None).is_ok());
}

#[test]
fn tm_14_deserialising_goes_through_new() {
    let (_reg, dev) = registry_with_device_root();
    let good = serde_json::to_value(device_to_utc(dev, 1e-6, 1e-8)).expect("serialises");
    let back: ClockRelation = serde_json::from_value(good.clone()).expect("a well-formed relation");
    assert_eq!(back, device_to_utc(dev, 1e-6, 1e-8));
    let utc = serde_json::to_value(ClockDomainId::UTC).unwrap();
    let devj = serde_json::to_value(dev).unwrap();
    // JSON carries no NaN or infinity, so the non-finite cases are `new`'s alone.
    let cases = [
        ("`measured_at` is not in the source domain", "/measured_at/domain", utc.clone()),
        ("`valid.from` is not in the source domain", "/valid/from/domain", utc.clone()),
        ("`valid.to` is not in the source domain", "/valid/to/domain", utc),
        ("`offset` is not in the target domain", "/offset/domain", devj.clone()),
        ("`uncertainty` is not in the target domain", "/uncertainty/domain", devj),
        ("`uncertainty` is negative", "/uncertainty/ticks", (-1).into()),
        ("`drift_uncertainty` is negative", "/drift_uncertainty", (-1e-9).into()),
        ("`valid.to` precedes valid.from", "/valid/to/ticks", (-1).into()),
    ];
    for (want, at, value) in cases {
        let mut doc = good.clone();
        *doc.pointer_mut(at).expect(at) = value;
        let err = serde_json::from_value::<ClockRelation>(doc).expect_err(want).to_string();
        assert!(err.contains(want), "{err:?} does not name {want:?}");
    }
}

#[test]
fn tm_14_relation_converts_with_uncertainty() {
    let (reg, root) = registry_with_device_root();
    let rel = device_to_utc(root, 1e-6, 1e-8);
    let got = rel.convert(&reg, TimePoint::new(root, 400_000_000)).expect("inside validity");
    assert_eq!(got.nominal(), TimePoint::new(ClockDomainId::UTC, 1_700_000_001_000_001_000));
    assert_eq!(got.uncertainty(), Duration::new(ClockDomainId::UTC, 61));
}

#[test]
fn tm_14_relation_refuses_negative_measurement_bounds() {
    let (reg, root) = registry_with_device_root();
    for ticks in [-100, -1, 0, 50] {
        let mut parts = device_to_utc_parts(root, 0.0, 1e-8);
        parts.uncertainty = Duration::new(ClockDomainId::UTC, ticks);
        let rel = parts.build();
        if ticks < 0 {
            assert_eq!(rel, malformed("uncertainty", "is negative"));
            continue;
        }
        // Both the measurement and an instant whose drift error would mask -1.
        for at in [200_000_000, 400_000_000] {
            let got = rel.as_ref().unwrap().convert(&reg, TimePoint::new(root, at)).unwrap();
            assert!(got.uncertainty().ticks_in(ClockDomainId::UTC).unwrap() > ticks);
        }
    }
}

#[test]
fn tm_14_relation_outside_validity() {
    let (reg, root) = registry_with_device_root();
    let rel = device_to_utc(root, 1e-6, 1e-8);
    let beyond = TimePoint::new(root, (1i64 << 40) + 1);
    assert_eq!(rel.convert(&reg, beyond), Err(TimeError::OutsideValidity { at: beyond }));
    let before = TimePoint::new(root, -1);
    assert_eq!(rel.convert(&reg, before), Err(TimeError::OutsideValidity { at: before }));
}

#[test]
fn tm_14_uncertainty_grows_with_elapsed_time() {
    let (reg, root) = registry_with_device_root();
    let rel = device_to_utc(root, 0.0, 1e-8);
    // 600 s after measured_at, at 200 MHz.
    let t = TimePoint::new(root, 200_000_000 + 600 * 200_000_000);
    let got = rel.convert(&reg, t).expect("inside validity");
    // 600e9 ns * 1e-8 = 6000 ns, plus the stored 50 ns and the rounding tick.
    assert_eq!(got.uncertainty(), Duration::new(ClockDomainId::UTC, 50 + 6_000 + 1));
    assert!(got.uncertainty().ticks_in(ClockDomainId::UTC).unwrap() > 5_000, "the bound must grow, not stay near 51 ns");
}

#[test]
fn tm_14_zero_drift_uncertainty_is_constant() {
    let (reg, root) = registry_with_device_root();
    let rel = device_to_utc(root, 1e-6, 0.0);
    let near = rel.convert(&reg, TimePoint::new(root, 400_000_000)).expect("valid");
    let far = rel.convert(&reg, TimePoint::new(root, 200_000_000 + 600 * 200_000_000)).expect("valid");
    assert_eq!(near.uncertainty(), Duration::new(ClockDomainId::UTC, 51));
    assert_eq!(far.uncertainty(), near.uncertainty());
}

// ---------------------------------------------------------------- deadlines

#[test]
fn tm_15_budget_deadline_from_arrival() {
    let budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 500_000)).expect("host.monotonic budget");
    let arrival = TimePoint::new(ClockDomainId::HOST_MONOTONIC, 1_000);
    assert_eq!(budget.deadline_from(arrival), Ok(AbsoluteDeadline::new(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 501_000))));
    let deadline = AbsoluteDeadline::new(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 1_500));
    assert_eq!(deadline.remaining(arrival), Ok(Duration::new(ClockDomainId::HOST_MONOTONIC, 500)));
    assert_eq!(deadline.remaining(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 2_000)), Ok(Duration::new(ClockDomainId::HOST_MONOTONIC, -500)));
    assert!(matches!(deadline.remaining(TimePoint::new(ClockDomainId::UTC, 1_000)), Err(TimeError::DomainMismatch { .. })));
    let (reg, root) = registry_with_device_root();
    let _ = &reg;
    assert!(matches!(budget.deadline_from(TimePoint::new(root, 1_000)), Err(TimeError::DomainMismatch { .. })));
}

#[test]
fn tm_15_budget_rejects_non_host_domain() {
    let (reg, root) = registry_with_device_root();
    let sample_clock = derived(&reg, root, 10, 1, 0);
    assert!(matches!(RelativeBudget::new(Duration::new(sample_clock, 1_000)), Err(TimeError::DomainMismatch { .. })));
    assert!(matches!(RelativeBudget::new(Duration::new(ClockDomainId::UTC, 1_000)), Err(TimeError::DomainMismatch { .. })));
}

#[test]
fn tm_15_deserialized_budget_preserves_the_host_domain_constraint() {
    let budget = RelativeBudget::new(Duration::new(ClockDomainId::HOST_MONOTONIC, 1_000)).expect("host budget");
    let mut doc = serde_json::to_value(budget).expect("serialises");
    let decoded: RelativeBudget = serde_json::from_value(doc.clone()).expect("host budget");
    assert_eq!(decoded, budget);
    assert_eq!(decoded.deadline_from(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 20)), Ok(AbsoluteDeadline::new(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 1_020))));
    for domain in [ClockDomainId::UTC, ClockDomainId::local(17)] {
        doc["duration"]["domain"] = serde_json::to_value(domain).expect("domain");
        assert!(serde_json::from_value::<RelativeBudget>(doc.clone()).is_err());
    }
}

#[test]
fn tm_15_budget_must_be_positive() {
    let host = ClockDomainId::HOST_MONOTONIC;
    let refused = Err(TimeError::Malformed { field: "duration", why: "is not positive" });
    for ticks in [0, -1, i64::MIN] {
        assert_eq!(RelativeBudget::new(Duration::new(host, ticks)), refused, "{ticks} ticks");
        let doc = serde_json::json!({ "duration": Duration::new(host, ticks) });
        let err = serde_json::from_value::<RelativeBudget>(doc).expect_err("not positive");
        assert!(err.to_string().contains("`duration` is not positive"), "{err}");
    }
    assert!(RelativeBudget::new(Duration::new(host, 1)).is_ok());
}

/// Every place `x.ticks_in(x.domain())` appears in a crate's `src/`, outside the time
/// model itself, on a line without `// own domain: <why>` (TM-6, T3).
fn own_domain_reads(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut hits = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find(".ticks_in(").map(|i| i + from) {
        from = i + 1;
        // The receiver: back over identifiers, dots, balanced brackets, and the
        // whitespace of a `.` continuation.
        let mut j = i;
        let mut depth = 0;
        while j > 0 {
            let c = bytes[j - 1] as char;
            match c {
                ')' | ']' => depth += 1,
                '(' | '[' if depth > 0 => depth -= 1,
                _ if depth > 0 => {}
                c if c.is_alphanumeric() || c == '_' || c == '.' => {}
                c if c.is_whitespace() && text[j - 1..].trim_start().starts_with('.') => {}
                _ => break,
            }
            j -= 1;
        }
        // The argument: up to the matching `)`.
        let start = i + ".ticks_in(".len();
        let mut depth = 1;
        let mut k = start;
        while k < bytes.len() && depth > 0 {
            match bytes[k] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            k += 1;
        }
        let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let receiver = squash(&text[j..i]);
        let argument = squash(&text[start..k.saturating_sub(1)]);
        let line_start = text[..i].rfind('\n').map_or(0, |n| n + 1);
        let line_end = text[i..].find('\n').map_or(text.len(), |n| n + i);
        let marked = text[line_start..line_end].contains("// own domain: ");
        if !receiver.is_empty() && argument == format!("{receiver}.domain()") && !marked {
            hits.push(text[..i].matches('\n').count() + 1);
        }
    }
    hits
}

#[test]
fn tm_06_the_own_domain_detector_sees_the_pattern() {
    assert_eq!(own_domain_reads("let t = x.ticks_in(x.domain());"), vec![1]);
    assert_eq!(own_domain_reads("\nh.first.ticks_in( h.first.domain() )?"), vec![2]);
    assert_eq!(own_domain_reads("now().ticks_in(now().domain())"), vec![1]);
    assert_eq!(own_domain_reads("self.a\n    .ticks_in(self.a.domain())"), vec![2]);
    assert!(own_domain_reads("x.ticks_in(root)").is_empty());
    assert!(own_domain_reads("x.ticks_in(y.domain())").is_empty());
    assert!(own_domain_reads("x.ticks_in(x.domain()); // own domain: a reason").is_empty());
}

#[test]
fn tm_06_no_crate_reads_ticks_in_their_own_domain() {
    // TM-6 and T3: a reader names the domain it expects; reading it off the value
    // makes the check a ritual (issue #31). `time/` is the model itself.
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    let mut dirs: Vec<_> = std::fs::read_dir(&crates).unwrap().map(|e| e.unwrap().path().join("src")).filter(|p| p.is_dir()).collect();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
    }
    let time_dir = crates.join("ezsdr-kernel").join("src").join("time");
    let mut found = Vec::new();
    for path in files.iter().filter(|p| !p.starts_with(&time_dir)) {
        let text = std::fs::read_to_string(path).unwrap();
        for line in own_domain_reads(&text) {
            found.push(format!("{}:{line}", path.display()));
        }
    }
    assert!(files.len() > 50, "the scan found the crates' sources");
    assert!(found.is_empty(), "TM-6: ticks read in their own domain: {found:#?}");
}

// ---------------------------------------------------------------- registry and SampleClocks

#[test]
fn tm_08_relation_rounding_does_not_saturate_at_two_to_the_63() {
    // `i64::MAX as f64` rounds *up* to 2^63, so a guard written against it lets
    // 2^63 through and the cast then saturates to `i64::MAX` — a silently wrong
    // instant where TM-2 and TM-8 require an error.
    let (reg, root) = registry_with_device_root();
    let mut parts = device_to_utc_parts(root, 9_223_372_036_854_775_808.0, 0.0);
    parts.offset = TimePoint::new(ClockDomainId::UTC, -100);
    parts.measured_at = TimePoint::new(root, 0);
    parts.uncertainty = Duration::new(ClockDomainId::UTC, 0);
    let rel = parts.build().unwrap();
    assert_eq!(rel.convert(&reg, TimePoint::new(root, 1)), Err(TimeError::Overflow));

    // The uncertainty term has the same boundary.
    let mut parts = device_to_utc_parts(root, 0.0, 9_223_372_036_854_775_808.0);
    parts.measured_at = TimePoint::new(root, 0);
    let rel = parts.build().unwrap();
    assert_eq!(rel.convert(&reg, TimePoint::new(root, 1)), Err(TimeError::Overflow));
}

#[test]
fn tm_11_registration_at_the_id_ceiling_does_not_wrap() {
    // TM-11: ids are strictly increasing and never reused. A plain `+ 1` on the top
    // id panics in debug and wraps to the reserved id 0 in release, so the registry
    // refuses it outright rather than leaving itself unable to allocate.
    let reg = ClockRegistry::new();
    let top = ClockDomainId::local(u32::MAX);
    assert_eq!(reg.register(ClockDomain::root(top, rat(3, 1), arbitrary("test"))), Err(TimeError::LimitExceeded));
    let a = reg.allocate_id().unwrap();
    let b = reg.allocate_id().unwrap();
    assert!(a.local < b.local, "still strictly increasing");
    assert_ne!(a, ClockDomainId::UTC);
    assert_ne!(a, ClockDomainId::HOST_MONOTONIC);
}

#[test]
fn tm_11_sparse_high_ids_exhaust_without_reuse_or_partial_declarations() {
    for high in [u32::MAX - 2, u32::MAX - 1] {
        let reg = ClockRegistry::new();
        let root = ClockDomainId::local(high);
        reg.register(ClockDomain::root(root, rat(3, 1), arbitrary("test"))).unwrap();
        if high == u32::MAX - 2 {
            let last = reg.allocate_id().expect("one usable id remains");
            assert_eq!(last, ClockDomainId::local(u32::MAX - 1));
            reg.register(ClockDomain::derived(last, root, Rational::ONE, 0)).unwrap();
        }
        let domains = reg.domains();
        for _ in 0..2 {
            assert_eq!(reg.allocate_id(), Err(TimeError::LimitExceeded));
        }
        assert_eq!(reg.domains(), domains);
        assert_eq!(reg.declare_sample_clock(ResourceId::parse("radio/rx").unwrap(), root, Rational::ONE), Err(TimeError::LimitExceeded));
        assert!(reg.declared_sample_clocks().is_empty());
        assert!(reg.sample_clock_records().is_empty());
    }
}

#[test]
fn tm_16a_host_monotonic_accepts_a_callback_in_every_class() {
    // TM-16a makes `host.monotonic` governed in every class, so `governs`, `now`,
    // `wait_until` and `schedule` must agree about it. TM-16a1 decides only who
    // drives it.
    let host = ClockDomainId::HOST_MONOTONIC;
    for pacing in [Pacing::FreeRunning, Pacing::WallPaced, Pacing::Device] {
        let (reg, root) = registry_with_device_root();
        let auth = ManualTimeAuthority::new(reg, root, &[], pacing).expect("authority");
        assert!(auth.governs(host), "{pacing:?}");
        let now = auth.now(host).expect("always governed");
        assert!(auth.schedule(TimePoint::new(host, now.ticks_in(host).unwrap() + 1_000_000_000), Box::new(|_| ())).is_ok(), "{pacing:?}: governs() says yes, so schedule must not say NotGoverned");
    }
}

#[test]
fn tm_16c_schedule_and_now_agree_on_host_monotonic() {
    // TM-16c: "`schedule(t, f)` requires `t` in a governed domain at or after
    // `now`". Outside the Simulation class `now(host)` is the real clock, so the
    // past check has to read the same value.
    let host = ClockDomainId::HOST_MONOTONIC;
    let (reg, root) = registry_with_device_root();
    let auth = ManualTimeAuthority::new(reg, root, &[], Pacing::Device).expect("authority");
    std::thread::sleep(std::time::Duration::from_millis(5));
    let now = auth.now(host).expect("always governed").ticks_in(host).unwrap();
    assert!(now > 0, "the real clock has moved");
    assert!(matches!(auth.schedule(TimePoint::new(host, 0), Box::new(|_| ())), Err(TimeError::InPast { .. })));
    assert!(auth.schedule(TimePoint::new(host, now + 1_000_000_000), Box::new(|_| ())).is_ok());
}

#[test]
fn tm_11_reserved_domains_present() {
    let reg = ClockRegistry::new();
    let utc = reg.get(ClockDomainId::UTC).expect("utc is reserved");
    let host = reg.get(ClockDomainId::HOST_MONOTONIC).expect("host.monotonic is reserved");
    assert_eq!(reg.nominal_rate(utc.id), Ok(rat(GHZ, 1)));
    assert_eq!(reg.nominal_rate(host.id), Ok(rat(GHZ, 1)));
    assert_eq!(utc.root_id(), utc.id);
    assert!(matches!(reg.get(ClockDomainId::UTC).map(|d| d.kind), Ok(ezsdr_kernel::time::ClockDomainKind::Root { epoch: EpochRef::Utc1970 {}, .. })));
}

#[test]
fn tm_11_registry_allocates_monotonic_unique() {
    let reg = ClockRegistry::new();
    let ids: Vec<_> = (0..3).map(|_| reg.allocate_id().unwrap()).collect();
    assert!(ids.windows(2).all(|w| w[0].local < w[1].local));
    assert!(ids.iter().all(|id| id.node == NodeId::LOCAL));
    assert!(ids[0].local >= ClockDomainId::FIRST_ALLOCATABLE);
}

#[test]
fn tm_12_register_refuses_an_ended_domain() {
    // TM-11 / TM-12: `end` is the only way to end a domain, so a domain handed in
    // already ended is refused and the registry does not learn it.
    let (reg, root) = registry_with_device_root();
    let id = reg.allocate_id().unwrap();
    let mut domain = ClockDomain::derived(id, root, rat(10, 1), 0);
    domain.ended_at = Some(TimePoint::new(root, 5));
    assert_eq!(reg.register(domain.clone()), Err(TimeError::Stopped));
    assert!(!reg.is_registered(id));
    domain.ended_at = None;
    assert_eq!(reg.register(domain), Ok(()));
}

#[test]
fn tm_12_duplicate_registration_is_error() {
    let (reg, root) = registry_with_device_root();
    assert_eq!(reg.register(ClockDomain::root(root, rat(MCLK, 1), arbitrary("again"))), Err(TimeError::DuplicateDomain { id: root }));
}

#[test]
fn tm_13a_sample_clock_declared_before_its_origin_exists() {
    let (reg, root) = registry_with_device_root();
    let handle = reg.declare_sample_clock(stream("dev0/rx/0"), root, rat(10, 1)).expect("declared at prepare");
    // TM-13a: the id and the ratio exist now; the origin does not.
    assert!(!reg.is_registered(handle.id()));
    assert_eq!(handle.root_ticks_per_tick(), rat(10, 1));
    reg.register_sample_clock(&handle, 1_000_000_003).expect("registered before the first block");
    assert_eq!(reg.nominal_rate(handle.id()), Ok(rat(20_000_000, 1)));
    // A SampleClock hangs off a Root; naming a Derived domain is `NotARoot`.
    let not_a_root = derived(&reg, root, 10, 1, 0);
    assert_eq!(reg.declare_sample_clock(stream("dev0/rx/1"), not_a_root, rat(10, 1)).map(|_| ()), Err(TimeError::NotARoot { id: not_a_root }));
}

#[test]
fn tm_12_a_clock_ended_as_it_is_registered_is_ended_in_its_record() {
    // Another thread, already spinning, ends the clock the moment its domain is visible: the domain and its record agree, whichever came first.
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
    let (reg, root) = registry_with_device_root();
    let (sender, ids) = std::sync::mpsc::channel();
    let ready = AtomicU32::new(0);
    std::thread::scope(|threads| {
        let ender = threads.spawn(|| {
            for (id, at) in ids {
                ready.fetch_add(1, SeqCst);
                while !reg.is_registered(id) {
                    std::hint::spin_loop();
                }
                reg.end(id, at).expect("ended once");
                ready.fetch_add(1, SeqCst);
            }
        });
        for i in 0..5_000_u32 {
            let wait = |count| {
                while ready.load(SeqCst) < count && !ender.is_finished() {
                    std::hint::spin_loop();
                }
            };
            let (handle, at) = (reg.declare_sample_clock(stream("dev0/rx/0"), root, rat(10, 1)).expect("declared"), TimePoint::new(root, i64::from(i) + 1));
            sender.send((handle.id(), at)).expect("the other thread runs");
            wait(2 * i + 1);
            reg.register_sample_clock(&handle, i64::from(i)).expect("registered");
            wait(2 * i + 2);
            assert_eq!(reg.sample_clock_record(handle.id()).expect("a record").ended_at, Some(at), "round {i}");
        }
        drop(sender);
    });
}

#[test]
fn tm_13b_first_block_is_tick_zero() {
    let (reg, root) = registry_with_device_root();
    let handle = reg.declare_sample_clock(stream("dev0/rx/0"), root, rat(10, 1)).expect("declared");
    let first_sample_root_tick = 1_000_000_003;
    let domain = reg.register_sample_clock(&handle, first_sample_root_tick).expect("registered");
    assert_eq!(reg.convert(TimePoint::new(root, first_sample_root_tick), domain), Ok(Converted::Exact { point: TimePoint::new(domain, 0) }));
    // TM-12: a domain that was never registered cannot be named by anything leaving
    // its producer. The Kernel enforces that at the registry, which is the only
    // seam it has: an unregistered domain has no rate and no conversion, so no
    // consumer can place a block that names one. (The refusal of the block itself
    // is a producer obligation — see finding D16.)
    let ghost = ClockDomainId::local(9_999);
    assert!(!reg.is_registered(ghost));
    assert_eq!(reg.get(ghost), Err(TimeError::UnknownDomain { id: ghost }));
    assert_eq!(reg.nominal_rate(ghost), Err(TimeError::UnknownDomain { id: ghost }));
    assert_eq!(reg.conversion(ghost, root), Err(TimeError::UnknownDomain { id: ghost }), "nothing can convert a block time in an unregistered domain");
    assert!(matches!(reg.convert(TimePoint::new(ghost, 0), domain), Err(TimeError::UnknownDomain { .. })));
}

#[test]
fn tm_13c_sample_clock_new_id_on_rate_change() {
    let (reg, root) = registry_with_device_root();
    let s = stream("dev0/rx/0");
    let a = reg.declare_sample_clock(s.clone(), root, rat(10, 1)).expect("declared");
    reg.register_sample_clock(&a, 0).expect("registered");

    // A cold rate change: end the current clock and allocate a new id.
    reg.end(a.id(), TimePoint::new(root, 500)).expect("ends once");
    let b = reg.declare_sample_clock(s, root, rat(8, 1)).expect("declared");
    reg.register_sample_clock(&b, 500).expect("registered");

    assert_ne!(a.id(), b.id());
    assert_eq!(reg.get(a.id()).expect("a").ended_at, Some(TimePoint::new(root, 500)));
    assert_eq!(reg.get(b.id()).expect("b").ended_at, None);
    assert_eq!(reg.end(a.id(), TimePoint::new(root, 600)), Err(TimeError::Stopped));

    let records = reg.sample_clock_records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].domain, a.id());
    assert_eq!(records[0].ended_at, Some(TimePoint::new(root, 500)));
    assert_eq!(records[0].origin, TimePoint::new(root, 0));
    assert_eq!(records[1].domain, b.id());
    assert_eq!(records[1].origin, TimePoint::new(root, 500));
    assert_eq!(records[1].nominal_rate, rat(25_000_000, 1));
}

#[test]
fn tm_13d_end_marks_only_its_own_record_among_many() {
    let (reg, root) = registry_with_device_root();
    let handles: Vec<_> = (0..50)
        .map(|i| {
            let handle = reg.declare_sample_clock(stream(&format!("dev0/rx/{i}")), root, rat(10, 1)).expect("declared");
            reg.register_sample_clock(&handle, i * 1_000).expect("registered");
            handle
        })
        .collect();
    let before: Vec<_> = reg.sample_clock_records().iter().map(|r| r.domain).collect();
    let at = TimePoint::new(root, 12_345);
    reg.end(handles[24].id(), at).expect("ends once");
    let records = reg.sample_clock_records();
    assert_eq!(records.len(), 50);
    let after: Vec<_> = records.iter().map(|r| r.domain).collect();
    assert_eq!(after, before, "record order is registration order");
    assert_eq!(after, handles.iter().map(|h| h.id()).collect::<Vec<_>>());
    for (i, record) in records.iter().enumerate() {
        if i == 24 {
            assert_eq!(record.ended_at, Some(at), "the ended clock's record is marked");
        } else {
            assert_eq!(record.ended_at, None, "record {i} is untouched");
        }
    }
    let snapshot = records.clone();
    assert_eq!(reg.end(handles[24].id(), at), Err(TimeError::Stopped));
    assert_eq!(reg.sample_clock_records(), snapshot, "a refused end changes nothing");
}

/// The Provider record's JSON as the Manifest wrote it before the owner was typed (D2 S2: byte for byte).
const PROVIDER_RECORD_JSON: &str = "{\"stream\":{\"node\":0,\"path\":\"radio/rx/s0\"},\"domain\":{\"node\":0,\"local\":3},\"root\":{\"node\":0,\"local\":2},\"root_ticks_per_tick\":{\"num\":10,\"den\":1},\"origin\":{\"domain\":{\"node\":0,\"local\":2},\"ticks\":1000},\"ended_at\":{\"domain\":{\"node\":0,\"local\":2},\"ticks\":5000},\"nominal_rate\":{\"num\":20000000,\"den\":1}}";

#[test]
fn tm_13d_a_provider_clock_record_serializes_as_before() {
    let (reg, root) = registry_with_device_root();
    let handle = reg.declare_sample_clock(stream("radio/rx/s0"), root, rat(10, 1)).expect("declared");
    reg.register_sample_clock(&handle, 1_000).expect("registered");
    reg.end(handle.id(), TimePoint::new(root, 5_000)).expect("ended");
    let record = reg.sample_clock_records().remove(0);
    let json = serde_json::to_string(&record).expect("serializes");
    assert_eq!(json, PROVIDER_RECORD_JSON);
    let back: ezsdr_kernel::time::SampleClockRecord = serde_json::from_str(&json).expect("round-trips");
    assert_eq!(back, record);
    // The same literal inside a Manifest's `clocks` section.
    let section: ezsdr_kernel::manifest::ClocksSection = serde_json::from_str(&format!("{{\"sample_clocks\":[{json}]}}")).expect("a clocks section");
    assert_eq!(section.sample_clocks, vec![record]);
}

#[test]
fn tm_13d_an_estimated_clock_is_recorded_with_its_bounds() {
    let reg = ClockRegistry::new();
    let root = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(root, rat(GHZ, 1), arbitrary("test.ghz"))).expect("root registers");
    let u = ClockEstimate { uncertainty_ticks: Some(2_000_000), drift_uncertainty_ppb: None };
    let p = ClockEstimate { uncertainty_ticks: Some(2_000_000), drift_uncertainty_ppb: Some(20_000) };
    let rx = reg.declare_sample_clock(stream("radio/rx"), root, rat(50, 1)).expect("declared");
    let tx = reg.declare_sample_clock(stream("radio/tx"), root, rat(50, 1)).expect("declared");
    let plain = reg.declare_sample_clock(stream("radio/aux"), root, rat(50, 1)).expect("declared");
    let gp = reg.declare_port_clock(port("g", "out"), root, rat(100, 1)).expect("declared");
    let dp = reg.declare_port_clock(port("d", "out"), root, rat(200, 1)).expect("declared");
    let rx_id = reg.register_estimated_sample_clock(&rx, 1_000, u).expect("rx registered");
    let tx_id = reg.register_estimated_sample_clock(&tx, 0, ClockEstimate::default()).expect("tx registered");
    let plain_id = reg.register_sample_clock(&plain, 0).expect("plain registered");
    let gp_id = reg.register_estimated_sample_clock(&gp, 1_000, p).expect("port registered");
    let dp_id = reg.register_sample_clock(&dp, 1_000).expect("port2 registered");

    // (1) The estimate column, in registration order.
    let records = reg.sample_clock_records();
    let estimates: Vec<_> = records.iter().map(|r| r.estimate).collect();
    assert_eq!(estimates, vec![Some(u), Some(ClockEstimate::default()), None, Some(p), None], "(1) estimate column");

    // (2) JSON writes the bounds that are present, keeps `{}`, and leaves plain records without the key.
    let json_of = |id| serde_json::to_string(&reg.sample_clock_record(id).expect("a record")).expect("serializes");
    let (rx_json, tx_json, plain_json, gp_json, dp_json) = (json_of(rx_id), json_of(tx_id), json_of(plain_id), json_of(gp_id), json_of(dp_id));
    assert!(rx_json.contains("\"estimate\":{\"uncertainty_ticks\":2000000}"), "(2) rx JSON: {rx_json}");
    assert!(tx_json.contains("\"estimate\":{}"), "(2) tx JSON: {tx_json}");
    assert!(gp_json.contains("\"estimate\":{\"uncertainty_ticks\":2000000,\"drift_uncertainty_ppb\":20000}"), "(2) port JSON: {gp_json}");
    assert!(!plain_json.contains("\"estimate\""), "(2) plain JSON: {plain_json}");
    assert!(!dp_json.contains("\"estimate\""), "(2) port2 JSON: {dp_json}");
    for (name, id, text) in [("rx", rx_id, &rx_json), ("tx", tx_id, &tx_json), ("plain", plain_id, &plain_json), ("port", gp_id, &gp_json), ("port2", dp_id, &dp_json)] {
        let back: ezsdr_kernel::time::SampleClockRecord = serde_json::from_str(text).unwrap_or_else(|e| panic!("(2) {name} decode: {e}"));
        assert_eq!(Some(back), reg.sample_clock_record(id), "(2) {name} round trip");
    }

    // (3) Looking up a record by id finds each one, including a record that is not the last.
    assert_eq!(records.len(), 5, "(3) record count");
    assert_eq!(records.last().map(|r| r.domain), Some(dp_id), "(3) port2 is the last record, not rx");
    for (body, id) in [("rx", rx_id), ("tx", tx_id), ("plain", plain_id), ("port", gp_id), ("port2", dp_id)] {
        assert_eq!(reg.sample_clock_record(id), Some(reg.sample_clock_records().into_iter().find(|r| r.domain == id).expect("record")), "(3) {body} by id");
    }
    assert_eq!(reg.sample_clock_record(rx_id), records.first().cloned(), "(3) rx is the first record, not the last");
    let declared_only = reg.declare_sample_clock(stream("radio/aux2"), root, rat(50, 1)).expect("declared");
    assert_eq!(reg.sample_clock_record(declared_only.id()), None, "(3) a declaration without a registration has no record");
    assert_eq!(reg.sample_clock_record(root), None, "(3) the root has no record");

    // (4) Ending a clock keeps its estimate.
    reg.end(rx_id, TimePoint::new(root, 9_000)).expect("ends once");
    let ended = reg.sample_clock_record(rx_id).expect("a record");
    assert_eq!(ended.estimate, Some(u), "(4) the estimate survives end");
    assert_eq!(ended.ended_at, Some(TimePoint::new(root, 9_000)), "(4) ended_at");

    // (5) A second registration of the same handle is refused and records nothing.
    assert!(matches!(reg.register_estimated_sample_clock(&rx, 1_000, u), Err(TimeError::DuplicateDomain { id }) if id == rx_id), "(5) a duplicate registration is refused");
    assert_eq!(reg.sample_clock_records().len(), 5, "(5) a refused registration adds no record");
}

#[test]
fn tm_13d_an_estimate_s_shape_is_closed() {
    use serde_json::{Value, json};
    let (reg, root) = registry_with_device_root();
    let stream_handle = reg.declare_sample_clock(stream("radio/rx/s0"), root, rat(10, 1)).expect("declared");
    reg.register_sample_clock(&stream_handle, 1_000).expect("registered");
    let stream_record = reg.sample_clock_record(stream_handle.id()).expect("a record");
    let port_handle = reg.declare_port_clock(port("decim", "out"), root, rat(10, 1)).expect("declared");
    reg.register_sample_clock(&port_handle, 1_000).expect("registered");
    let port_record = reg.sample_clock_record(port_handle.id()).expect("a record");
    let stream_json = serde_json::to_value(&stream_record).unwrap();
    let port_json = serde_json::to_value(&port_record).unwrap();
    let with_estimate = |base: &Value, estimate: Value| {
        let mut doc = base.clone();
        doc["estimate"] = estimate;
        doc
    };
    let schema_text = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/sample_clock_record.v1.json")).expect("a committed schema");
    let schema: Value = serde_json::from_str(&schema_text).expect("a JSON schema");

    let accepted: [(&str, Value, Option<ClockEstimate>, Option<Value>); 6] = [
        ("empty object", json!({}), Some(ClockEstimate::default()), Some(json!({}))),
        ("uncertainty only", json!({ "uncertainty_ticks": 5 }), Some(ClockEstimate { uncertainty_ticks: Some(5), drift_uncertainty_ppb: None }), Some(json!({ "uncertainty_ticks": 5 }))),
        ("drift zero", json!({ "drift_uncertainty_ppb": 0 }), Some(ClockEstimate { uncertainty_ticks: None, drift_uncertainty_ppb: Some(0) }), Some(json!({ "drift_uncertainty_ppb": 0 }))),
        (
            "max uncertainty",
            json!({ "uncertainty_ticks": u64::MAX }),
            Some(ClockEstimate { uncertainty_ticks: Some(u64::MAX), drift_uncertainty_ppb: None }),
            Some(json!({ "uncertainty_ticks": u64::MAX })),
        ),
        ("null estimate", Value::Null, None, None),
        ("null field", json!({ "uncertainty_ticks": null }), Some(ClockEstimate::default()), Some(json!({}))),
    ];
    for (name, estimate, expected, written) in &accepted {
        for (owner, base) in [("stream", &stream_json), ("port", &port_json)] {
            let doc = with_estimate(base, estimate.clone());
            let decoded = serde_json::from_value::<ezsdr_kernel::time::SampleClockRecord>(doc.clone());
            let record = match decoded {
                Ok(record) => record,
                Err(error) => panic!("(accepted {name}, {owner}) decoder refused: {error}"),
            };
            assert_eq!(record.estimate, *expected, "(accepted {name}, {owner}) estimate");
            assert!(schema_accepts(&schema, &schema, &doc), "(accepted {name}, {owner}) schema refused");
            let back = serde_json::to_value(&record).unwrap();
            match written {
                Some(value) => assert_eq!(&back["estimate"], value, "(accepted {name}, {owner}) write-back"),
                None => assert!(back.get("estimate").is_none(), "(accepted {name}, {owner}) write-back still has estimate: {back}"),
            }
        }
    }

    let refused: [(&str, Value); 10] = [
        ("array empty", json!([])),
        ("array one", json!([5])),
        ("array two", json!([5, 20])),
        ("array nulls", json!([null, null])),
        ("unknown field", json!({ "uncertainty": 5 })),
        ("negative", json!({ "uncertainty_ticks": -1 })),
        ("fraction", json!({ "uncertainty_ticks": 1.5 })),
        ("string", json!({ "uncertainty_ticks": "5" })),
        ("too large", json!({ "uncertainty_ticks": 18_446_744_073_709_551_616.0f64 })),
        ("non-object", json!(5)),
    ];
    for (name, estimate) in &refused {
        for (owner, base) in [("stream", &stream_json), ("port", &port_json)] {
            let doc = with_estimate(base, estimate.clone());
            let decoded = serde_json::from_value::<ezsdr_kernel::time::SampleClockRecord>(doc.clone());
            let schema_says = schema_accepts(&schema, &schema, &doc);
            assert_eq!(decoded.is_ok(), schema_says, "(refused {name}, {owner}) decoder and schema disagree");
            assert!(!decoded.is_ok(), "(refused {name}, {owner}) decoder accepted");
            assert!(!schema_says, "(refused {name}, {owner}) schema accepted");
        }
    }

    // The string path can carry duplicate keys and a literal 2^64; the decoder refuses both in a record and directly.
    let with_raw = |base: &Value, raw: &str| {
        let text = serde_json::to_string(base).unwrap();
        format!("{},\"estimate\":{raw}}}", &text[..text.len() - 1])
    };
    for raw in [
        r#"{"uncertainty_ticks":1,"uncertainty_ticks":2}"#,
        r#"{"uncertainty_ticks":null,"uncertainty_ticks":1}"#,
        r#"{"drift_uncertainty_ppb":1,"drift_uncertainty_ppb":2}"#,
        r#"{"uncertainty_ticks":18446744073709551616}"#,
    ] {
        for (owner, base) in [("stream", &stream_json), ("port", &port_json)] {
            let text = with_raw(base, raw);
            assert!(serde_json::from_str::<ezsdr_kernel::time::SampleClockRecord>(&text).is_err(), "({owner}) record string accepted: {raw}");
        }
        assert!(serde_json::from_str::<ClockEstimate>(raw).is_err(), "direct ClockEstimate accepted: {raw}");
    }
    assert!(serde_json::from_str::<ClockEstimate>("[]").is_err(), "direct ClockEstimate accepted an array");
    assert!(serde_json::from_str::<ClockEstimate>("[5,20]").is_err(), "direct ClockEstimate accepted an array");
    assert_eq!(serde_json::from_str::<ClockEstimate>("{}").expect("direct empty object"), ClockEstimate::default());

    // The committed schema's shape: a closed object with two optional nullable uint64 bounds (no maximum, no default).
    let estimate_schema = &schema["$defs"]["ClockEstimate"];
    assert_eq!(estimate_schema["type"], json!("object"), "ClockEstimate type");
    assert_eq!(estimate_schema["additionalProperties"], json!(false), "ClockEstimate additionalProperties");
    for field in ["uncertainty_ticks", "drift_uncertainty_ppb"] {
        let prop = estimate_schema["properties"].get(field).unwrap_or_else(|| panic!("ClockEstimate.properties.{field} is missing"));
        let types: Vec<&str> = prop["type"].as_array().expect("a type array").iter().map(|t| t.as_str().expect("a type name")).collect();
        assert!(types.len() == 2 && types.contains(&"integer") && types.contains(&"null"), "ClockEstimate.{field} type: {types:?}");
        assert_eq!(prop["format"], json!("uint64"), "ClockEstimate.{field} format");
        assert_eq!(prop["minimum"], json!(0), "ClockEstimate.{field} minimum");
        assert!(prop.get("maximum").is_none(), "ClockEstimate.{field} carries maximum");
        assert!(prop.get("default").is_none(), "ClockEstimate.{field} carries default");
        let required = estimate_schema.get("required").and_then(|r| r.as_array());
        assert!(!required.is_some_and(|r| r.iter().any(|n| n.as_str() == Some(field))), "ClockEstimate.{field} is required");
    }
    for def in ["StreamClockRecord", "PortClockRecord"] {
        let record = &schema["$defs"][def];
        assert!(record["properties"].get("estimate").is_some(), "{def}.properties.estimate is missing");
        let required = record.get("required").and_then(|r| r.as_array());
        assert!(!required.is_some_and(|r| r.iter().any(|n| n.as_str() == Some("estimate"))), "{def}.estimate is required");
    }
}

#[test]
fn tm_13d_a_record_is_read_only_from_an_object() {
    use serde_json::{Value, json};
    let (reg, root) = registry_with_device_root();
    let stream_handle = reg.declare_sample_clock(stream("radio/rx/s0"), root, rat(10, 1)).expect("declared");
    reg.register_sample_clock(&stream_handle, 1_000).expect("registered");
    let port_handle = reg.declare_port_clock(port("decim", "out"), root, rat(10, 1)).expect("declared");
    reg.register_sample_clock(&port_handle, 1_000).expect("registered");
    for (owner, handle, key) in [("stream", &stream_handle, "stream"), ("port", &port_handle, "port")] {
        let record = reg.sample_clock_record(handle.id()).expect("a record");
        let object = serde_json::to_value(&record).unwrap();
        assert!(serde_json::from_value::<ezsdr_kernel::time::SampleClockRecord>(object.clone()).is_ok(), "({owner}) the object form is read");
        // The fields in declaration order: a derived reader would take them as a sequence.
        let order = [key, "domain", "root", "root_ticks_per_tick", "origin", "ended_at", "nominal_rate"];
        let mut seven: Vec<Value> = order.iter().map(|k| object[*k].clone()).collect();
        assert_eq!(seven.len(), 7);
        let seven_text = serde_json::to_string(&seven).unwrap();
        seven.push(json!({}));
        let eight_text = serde_json::to_string(&seven).unwrap();
        for (count, text) in [(7, seven_text), (8, eight_text)] {
            assert!(serde_json::from_str::<ezsdr_kernel::time::SampleClockRecord>(&text).is_err(), "({owner}) a {count}-element array was read as a record");
        }
    }
}

fn port(component: &str, port: &str) -> ezsdr_kernel::contract::PortRef {
    ezsdr_kernel::contract::PortRef { component: ezsdr_kernel::spec::Ident::parse(component).unwrap(), port: ezsdr_kernel::spec::Ident::parse(port).unwrap() }
}

/// A test-local JSON Schema evaluator for the keywords `sample_clock_record` uses; a keyword it does not know is a failure,
/// never a pass (no validator crate is in the workspace).
fn schema_accepts(schema: &serde_json::Value, root: &serde_json::Value, doc: &serde_json::Value) -> bool {
    let object = schema.as_object().expect("a schema is an object");
    for key in object.keys() {
        assert!(
            ["type", "required", "properties", "additionalProperties", "$ref", "anyOf", "$defs", "$schema", "title", "description", "format", "minimum"].contains(&key.as_str()),
            "the test evaluator does not know the keyword {key}"
        );
    }
    if let Some(target) = object.get("$ref") {
        let name = target.as_str().and_then(|t| t.strip_prefix("#/$defs/")).expect("a local $ref");
        if !schema_accepts(&root["$defs"][name], root, doc) {
            return false;
        }
    }
    if let Some(branches) = object.get("anyOf") {
        if !branches.as_array().expect("anyOf is an array").iter().any(|branch| schema_accepts(branch, root, doc)) {
            return false;
        }
    }
    if let Some(types) = object.get("type") {
        let types: Vec<&str> = match types {
            serde_json::Value::String(t) => vec![t.as_str()],
            serde_json::Value::Array(all) => all.iter().map(|t| t.as_str().unwrap()).collect(),
            other => panic!("type {other}"),
        };
        let matches = |t: &str| match t {
            "object" => doc.is_object(),
            "null" => doc.is_null(),
            "string" => doc.is_string(),
            "integer" => doc.is_i64() || doc.is_u64(),
            other => panic!("the test evaluator does not know the type {other}"),
        };
        if !types.iter().any(|t| matches(t)) {
            return false;
        }
    }
    if let Some(minimum) = object.get("minimum") {
        let bound = minimum.as_number().expect("minimum is a number");
        if let Some(value) = doc.as_number() {
            let integer = |n: &serde_json::Number| n.as_i64().map(i128::from).or_else(|| n.as_u64().map(i128::from));
            let too_small = match (integer(value), integer(bound)) {
                (Some(value), Some(bound)) => value < bound,
                _ => value.as_f64().expect("a JSON number is representable") < bound.as_f64().expect("a JSON number is representable"),
            };
            if too_small {
                return false;
            }
        }
    }
    if let Some(map) = doc.as_object() {
        let required = object.get("required").and_then(|r| r.as_array()).into_iter().flatten();
        if required.into_iter().any(|key| !map.contains_key(key.as_str().unwrap())) {
            return false;
        }
        let properties = object.get("properties").and_then(|p| p.as_object());
        for (key, value) in map {
            match properties.and_then(|p| p.get(key)) {
                Some(property) => {
                    if !schema_accepts(property, root, value) {
                        return false;
                    }
                }
                None if object.get("additionalProperties") == Some(&serde_json::json!(false)) => return false,
                None => {}
            }
        }
    }
    true
}

fn port_record(reg: &ClockRegistry, root: ClockDomainId) -> ezsdr_kernel::time::SampleClockRecord {
    let handle = reg.declare_port_clock(port("decim", "out"), root, rat(10, 1)).expect("declared");
    reg.register_sample_clock(&handle, 1_000).expect("registered");
    reg.sample_clock_records().pop().expect("a record")
}

#[test]
fn tm_13a_a_record_names_exactly_one_owner() {
    use serde_json::{Value, json};
    let (reg, root) = registry_with_device_root();
    let handle = reg.declare_sample_clock(stream("radio/rx/s0"), root, rat(10, 1)).expect("declared");
    reg.register_sample_clock(&handle, 1_000).expect("registered");
    let stream_record = reg.sample_clock_records().remove(0);
    let port_record = port_record(&reg, root);
    let stream_json = serde_json::to_value(&stream_record).unwrap();
    let port_json = serde_json::to_value(&port_record).unwrap();
    // A port record has `port: { component, port }` and no `stream` key.
    assert_eq!(port_json["port"], json!({ "component": "decim", "port": "out" }));
    assert!(port_json.get("stream").is_none() && stream_json.get("port").is_none());
    assert_eq!((stream_record.stream(), stream_record.port()), (Some(&stream("radio/rx/s0")), None));
    assert_eq!((port_record.stream(), port_record.port()), (None, Some(&port("decim", "out"))));
    let with = |base: &Value, key: &str, value: Value| {
        let mut doc = base.clone();
        doc[key] = value;
        doc
    };
    let without = |base: &Value, key: &str| {
        let mut doc = base.clone();
        doc.as_object_mut().unwrap().remove(key);
        doc
    };
    let mut extra_in_port = port_json.clone();
    extra_in_port["port"]["extra"] = json!(1);
    let cases: [(&str, Value, bool); 9] = [
        ("valid stream", stream_json.clone(), true),
        ("valid port", port_json.clone(), true),
        ("both owners", with(&stream_json, "port", port_json["port"].clone()), false),
        ("neither owner", without(&stream_json, "stream"), false),
        ("stream null", with(&without(&stream_json, "stream"), "stream", Value::Null), false),
        ("port null", with(&without(&port_json, "port"), "port", Value::Null), false),
        ("stream and an unknown key", with(&stream_json, "extra", json!(1)), false),
        ("port and an unknown key", with(&port_json, "extra", json!(1)), false),
        ("an extra field in port", extra_in_port, false),
    ];
    let schema = ezsdr_kernel::schema::document_schemas().remove("sample_clock_record").expect("registered");
    // The schema says exactly one owner: an anyOf of two closed objects, each naming one owner key.
    let branches: Vec<&Value> = schema["anyOf"].as_array().expect("an anyOf").iter().map(|b| &schema["$defs"][b["$ref"].as_str().unwrap().trim_start_matches("#/$defs/")]).collect();
    assert_eq!(branches.len(), 2);
    for (branch, (own, other)) in branches.iter().zip([("stream", "port"), ("port", "stream")]) {
        assert_eq!(branch["additionalProperties"], json!(false));
        let required: Vec<&str> = branch["required"].as_array().unwrap().iter().map(|k| k.as_str().unwrap()).collect();
        assert!(required.contains(&own) && !required.contains(&other), "{required:?}");
        assert!(branch["properties"].get(own).is_some() && branch["properties"].get(other).is_none());
    }
    for (name, doc, accepted) in cases {
        let decoded = serde_json::from_value::<ezsdr_kernel::time::SampleClockRecord>(doc.clone());
        assert_eq!(decoded.is_ok(), accepted, "decoder: {name}");
        if let Err(error) = &decoded {
            assert!(!error.to_string().contains("Wire"), "{name}: the decode error names a private type: {error}");
        }
        assert_eq!(schema_accepts(&schema, &schema, &doc), accepted, "schema: {name}");
        if let Ok(record) = decoded {
            assert_eq!(serde_json::to_value(&record).unwrap(), doc, "{name}: round trip");
        }
    }
}

#[test]
fn tm_13a_the_published_schemas_name_no_private_wire_type() {
    // The record's wire types are private: no published `$defs` key or `title` contains `Wire`.
    for file in ["sample_clock_record.v1.json", "manifest.v1.json", "server/reply_frame.v1.json"] {
        let text = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas").join(file)).expect("a committed schema");
        let schema: serde_json::Value = serde_json::from_str(&text).expect("a JSON schema");
        let title = schema["title"].as_str().unwrap_or_default();
        assert!(!title.contains("Wire"), "{file}: title {title}");
        for key in ["$defs", "definitions"] {
            for name in schema.get(key).and_then(|defs| defs.as_object()).into_iter().flat_map(|defs| defs.keys()) {
                assert!(!name.contains("Wire"), "{file}: {key} names a private wire type {name}");
            }
        }
    }
}

#[test]
fn tm_13a_a_port_clock_hangs_off_a_root_like_any_other() {
    let (reg, root) = registry_with_device_root();
    let not_a_root = derived(&reg, root, 10, 1, 0);
    assert_eq!(reg.declare_port_clock(port("decim", "out"), not_a_root, rat(10, 1)).map(|_| ()), Err(TimeError::NotARoot { id: not_a_root }));
    assert_eq!(reg.declare_port_clock(port("decim", "out"), root, Rational::new((1 << 31) + 1, 1).unwrap()).map(|_| ()), Err(TimeError::LimitExceeded));
    assert!(reg.declared_sample_clocks().is_empty(), "a failed declaration records no handle");
    let a = reg.declare_sample_clock(stream("radio/rx/s0"), root, rat(10, 1)).expect("declared");
    let b = reg.declare_port_clock(port("decim", "out"), root, rat(5, 1)).expect("declared");
    let c = reg.declare_sample_clock(stream("radio/rx/s1"), root, rat(10, 1)).expect("declared");
    assert!(a.id() < b.id() && b.id() < c.id(), "ids across both entries strictly increase");
    assert_eq!(b.owner(), &ezsdr_kernel::time::SampleClockOwner::Port(port("decim", "out")));
    assert_eq!((b.stream(), b.port()), (None, Some(&port("decim", "out"))));
    assert_eq!(reg.declared_sample_clocks().len(), 3, "TM-12: a port clock's handle is listed too");
}

#[test]
fn tm_13c_a_port_clock_is_ended_like_a_stream_clock() {
    let (reg, root) = registry_with_device_root();
    let record = port_record(&reg, root);
    reg.end(record.domain, TimePoint::new(root, 5_000)).expect("ends once");
    let ended = reg.sample_clock_records().remove(0);
    assert_eq!(ended.ended_at, Some(TimePoint::new(root, 5_000)));
    assert_eq!(reg.get(ended.domain).unwrap().ended_at, Some(TimePoint::new(root, 5_000)));
    let json = serde_json::to_value(&ended).unwrap();
    assert!(json["ended_at"].is_object(), "the wire form keeps `ended_at` for a port record");
    assert_eq!(serde_json::from_value::<ezsdr_kernel::time::SampleClockRecord>(json).unwrap(), ended);
    assert_eq!(reg.end(ended.domain, TimePoint::new(root, 6_000)), Err(TimeError::Stopped));
    let off_root = reg.declare_port_clock(port("decim", "out"), root, rat(10, 1)).expect("declared");
    reg.register_sample_clock(&off_root, 7_000).expect("registered");
    assert_eq!(reg.end(off_root.id(), TimePoint::new(off_root.id(), 1)), Err(TimeError::DomainMismatch { expected: root, found: off_root.id() }));
}

#[test]
fn tm_13e_tx_origin_fixed_at_arm() {
    let (reg, root) = registry_with_device_root();
    let handle = reg.declare_sample_clock(stream("dev0/tx/0"), root, rat(10, 1)).expect("declared at prepare");
    // TM-13e: prepare precedes arm, so no origin exists yet; a plan-time admission
    // check compares leads only, which needs the nominal rate and not the origin.
    assert!(!reg.is_registered(handle.id()));
    assert_eq!(handle.root_ticks_per_tick(), rat(10, 1));

    let arm_anchor = 4_000_000_000;
    let domain = reg.register_sample_clock(&handle, arm_anchor).expect("registered at arm");
    // The grid exists at the first admission point after arm: a burst target in root
    // ticks converts onto it (SC-23a).
    assert_eq!(reg.convert(TimePoint::new(root, arm_anchor + 25), domain), Ok(Converted::Inexact { floor: TimePoint::new(domain, 2), remainder: rat(1, 2) }));
    assert_eq!(reg.sample_clock_records()[0].origin, TimePoint::new(root, arm_anchor));
}

// ---------------------------------------------------------------- duration comparison

#[test]
fn tm_21_duration_cmp_same_domain() {
    let (reg, root) = registry_with_device_root();
    let sc = derived(&reg, root, 10, 1, 0);
    assert_eq!(reg.compare_durations(Duration::new(sc, 1_000), Duration::new(sc, 2_000)), Ok(Ordering::Less));
    assert_eq!(Duration::new(sc, 1_000).try_cmp(Duration::new(sc, 2_000)), Ok(Ordering::Less));
}

#[test]
fn tm_21_duration_cmp_across_domains_is_exact() {
    let (reg, root) = registry_with_device_root();
    let msps20 = derived(&reg, root, 10, 1, 0);
    let one_ms = Duration::new(ClockDomainId::HOST_MONOTONIC, 1_000_000);
    let thirty_k = Duration::new(msps20, 30_000); // 1.5 ms
    assert_eq!(reg.compare_durations(one_ms, thirty_k), Ok(Ordering::Less));
    assert_eq!(reg.compare_durations(thirty_k, one_ms), Ok(Ordering::Greater));
}

#[test]
fn tm_21_duration_cmp_survives_awkward_rates() {
    let reg = ClockRegistry::new();
    let hz3 = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(hz3, rat(3, 1), arbitrary("test"))).expect("root");
    let lte = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(lte, rat(30_720_000, 1), arbitrary("test"))).expect("root");

    let one_ms = Duration::new(ClockDomainId::HOST_MONOTONIC, 1_000_000);
    // One tick at 3 Hz is 333 ms: a rescale-and-round implementation reports this
    // 333 times too strict.
    assert_eq!(reg.compare_durations(one_ms, Duration::new(hz3, 1)), Ok(Ordering::Less));
    // One tick at 30.72 Msps is 3125/96 ns, which no rescale represents exactly.
    assert_eq!(reg.compare_durations(one_ms, Duration::new(lte, 1)), Ok(Ordering::Greater));
    assert_eq!(reg.compare_durations(Duration::new(lte, 30_720), one_ms), Ok(Ordering::Equal));
}

#[test]
fn tm_21_duration_cmp_overflow_is_error() {
    let reg = ClockRegistry::new();
    let cap = 1u64 << 31;
    let fast_root = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(fast_root, rat(cap, 1), arbitrary("test"))).expect("root");
    let slow_root = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(slow_root, rat(1, cap), arbitrary("test"))).expect("root");
    let fast = derived(&reg, fast_root, 1, cap, 0); // nominal 2^62 / 1
    let slow = derived(&reg, slow_root, cap, 1, 0); // nominal 1 / 2^62
    assert_eq!(reg.compare_durations(Duration::new(fast, i64::MAX), Duration::new(slow, i64::MAX)), Err(TimeError::Overflow));
}

// ---------------------------------------------------------------- the Authority

fn sim_authority() -> (Arc<ClockRegistry>, ClockDomainId, Arc<ManualTimeAuthority>) {
    let (reg, root) = registry_with_device_root();
    let auth = ManualTimeAuthority::new(reg.clone(), root, &[], Pacing::FreeRunning).expect("authority over a registered root");
    (reg, root, Arc::new(auth))
}

#[test]
fn tm_16_authority_order_and_now() {
    let (_reg, root, auth) = sim_authority();
    type Log = Arc<Mutex<Vec<(&'static str, i64, i64)>>>;
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    // Distinct markers: the two callbacks tied at 10 are otherwise indistinguishable, so
    // a tie order that is reversed (or drops the insertion ordinal) would pass unseen.
    for (marker, at) in [("late", 30i64), ("first", 10), ("second", 10)] {
        let log = log.clone();
        let auth2 = auth.clone();
        auth.schedule(
            TimePoint::new(root, at),
            Box::new(move |fired| {
                let now = auth2.now(root).expect("governed").ticks_in(root).unwrap();
                log.lock().expect("lock").push((marker, fired.ticks_in(root).unwrap(), now));
            }),
        )
        .expect("scheduled at or after now");
    }
    assert_eq!(auth.advance_to(TimePoint::new(root, 30)), Ok(3));
    // Ascending time, ties in insertion order; now() inside each equals its fire time.
    assert_eq!(*log.lock().expect("lock"), vec![("first", 10, 10), ("second", 10, 10), ("late", 30, 30)]);
    assert_eq!(auth.now(root), Ok(TimePoint::new(root, 30)));
}

#[test]
fn tm_17_authority_nested_schedule() {
    let (_reg, root, auth) = sim_authority();
    let log: Arc<Mutex<Vec<i64>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let (log, inner, weak) = (log.clone(), auth.clone(), auth.clone());
        auth.schedule(
            TimePoint::new(root, 10),
            Box::new(move |t| {
                log.lock().expect("lock").push(t.ticks_in(root).unwrap());
                let log = log.clone();
                inner.schedule(TimePoint::new(root, 20), Box::new(move |t| log.lock().expect("lock").push(t.ticks_in(root).unwrap()))).expect("scheduled from inside a callback");
                drop(weak);
            }),
        )
        .expect("scheduled");
    }
    {
        let log = log.clone();
        auth.schedule(TimePoint::new(root, 30), Box::new(move |t| log.lock().expect("lock").push(t.ticks_in(root).unwrap()))).expect("scheduled");
    }
    assert_eq!(auth.advance_to(TimePoint::new(root, 30)), Ok(3));
    assert_eq!(*log.lock().expect("lock"), vec![10, 20, 30]);
}

#[test]
fn tm_17_authority_cancel_and_in_past() {
    let (_reg, root, auth) = sim_authority();
    let h = auth.schedule(TimePoint::new(root, 10), Box::new(|_| unreachable!("cancelled"))).expect("scheduled");
    assert!(auth.cancel(h));
    assert!(!auth.cancel(h));
    assert_eq!(auth.advance_to(TimePoint::new(root, 20)), Ok(0));

    assert!(matches!(auth.schedule(TimePoint::new(root, 5), Box::new(|_| ())), Err(TimeError::InPast { .. })));
    assert!(matches!(auth.advance_to(TimePoint::new(root, 5)), Err(TimeError::InPast { .. })));
}

#[test]
fn tm_17b_advance_to_zero_delay_cap() {
    let (reg, root) = registry_with_device_root();
    let auth = Arc::new(ManualTimeAuthority::new(reg, root, &[], Pacing::FreeRunning).expect("authority").with_callback_cap(8));

    fn respawn(auth: Arc<ManualTimeAuthority>, root: ClockDomainId, at: i64) {
        let again = auth.clone();
        let _ = auth.schedule(TimePoint::new(root, at), Box::new(move |t| respawn(again, root, t.ticks_in(root).unwrap())));
    }
    respawn(auth.clone(), root, 10);
    assert_eq!(auth.advance_to(TimePoint::new(root, 20)), Err(TimeError::LimitExceeded));
}

#[test]
fn tm_17b_the_default_cap_is_one_thousand() {
    // TM-17b's cap exists so that a self-rescheduling callback fails rather than hangs;
    // a default far from 1 000 would hide the error instead of reporting it. The test
    // above sets the cap itself, so the default is only pinned here.
    assert_eq!(ManualTimeAuthority::DEFAULT_CALLBACK_CAP, 1_000);
    let (reg, root) = registry_with_device_root();
    let auth = Arc::new(ManualTimeAuthority::new(reg, root, &[], Pacing::FreeRunning).expect("auth"));
    let fired = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    fn respawn(auth: Arc<ManualTimeAuthority>, root: ClockDomainId, at: i64, fired: Arc<std::sync::atomic::AtomicUsize>) {
        let again = auth.clone();
        let count = fired.clone();
        let _ = auth.schedule(
            TimePoint::new(root, at),
            Box::new(move |t| {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                respawn(again, root, t.ticks_in(root).unwrap(), count);
            }),
        );
    }
    respawn(auth.clone(), root, 10, fired.clone());
    assert_eq!(auth.advance_to(TimePoint::new(root, 20)), Err(TimeError::LimitExceeded));
    // Exactly the default: 1 001 callbacks are due at one instant, the last is refused.
    assert_eq!(fired.load(std::sync::atomic::Ordering::SeqCst), 1_000);
}

#[test]
fn tm_16c_a_derived_instant_between_root_ticks_is_refused() {
    // A reading may round and a firing may not: two derived ticks per root tick, so an
    // odd tick lies between root ticks and is `Inexact` for all three entry points.
    let (reg, root, auth) = sim_authority();
    let fine = derived(&reg, root, 1, 2, 0);
    let between = TimePoint::new(fine, 3);
    assert!(matches!(auth.schedule(between, Box::new(|_| ())), Err(TimeError::Inexact { .. })));
    assert!(matches!(auth.wait_until(between), Err(TimeError::Inexact { .. })));
    assert!(matches!(auth.advance_to(between), Err(TimeError::Inexact { .. })));
    assert!(auth.schedule(TimePoint::new(fine, 4), Box::new(|_| ())).is_ok(), "a root tick is scheduled");
}

#[test]
fn tm_16_authority_now_in_derived_floors() {
    let (reg, root, auth) = sim_authority();
    let sc = derived(&reg, root, 10, 1, 3);
    auth.advance_to(TimePoint::new(root, 1_000_000_007)).expect("advances");
    assert_eq!(auth.now(sc), Ok(TimePoint::new(sc, 100_000_000)));
}

#[test]
fn tm_16_authority_wait_until_wakes() {
    let (_reg, root, auth) = sim_authority();
    let waiter = {
        let auth = auth.clone();
        std::thread::spawn(move || auth.wait_until(TimePoint::new(root, 50)))
    };
    // Advance in two steps so the waiter has to be woken by the second.
    auth.advance_to(TimePoint::new(root, 20)).expect("advances");
    auth.advance_to(TimePoint::new(root, 50)).expect("advances");
    assert_eq!(waiter.join().expect("thread"), Ok(()));
}

#[test]
fn tm_16d_wait_until_non_governed() {
    let (reg, root, auth) = sim_authority();
    let _ = root;
    let other = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(other, rat(MCLK, 1), arbitrary("other"))).expect("root");
    assert_eq!(auth.wait_until(TimePoint::new(other, 5)), Err(TimeError::NotGoverned { id: other }));
}

#[test]
fn tm_16a_host_monotonic_always_governed() {
    let (reg, root) = registry_with_device_root();
    let device = ManualTimeAuthority::new(reg.clone(), root, &[], Pacing::Device).expect("auth");
    let virt_root = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(virt_root, rat(MCLK, 1), arbitrary("sim.run_start"))).expect("root");
    let sim = ManualTimeAuthority::new(reg, virt_root, &[], Pacing::FreeRunning).expect("auth");
    assert!(device.governs(ClockDomainId::HOST_MONOTONIC));
    assert!(sim.governs(ClockDomainId::HOST_MONOTONIC));
    assert!(device.now(ClockDomainId::HOST_MONOTONIC).is_ok());
    assert!(sim.now(ClockDomainId::HOST_MONOTONIC).is_ok());
}

#[test]
fn tm_16a1_host_monotonic_driven_only_in_simulation() {
    let (reg, root) = registry_with_device_root();
    let sim = ManualTimeAuthority::new(reg.clone(), root, &[], Pacing::FreeRunning).expect("auth");
    sim.advance_to(TimePoint::new(root, MCLK as i64)).expect("one simulated second");
    assert_eq!(sim.now(ClockDomainId::HOST_MONOTONIC), Ok(TimePoint::new(ClockDomainId::HOST_MONOTONIC, 1_000_000_000)));

    let (reg2, root2) = registry_with_device_root();
    let _ = &reg2;
    let rt = ManualTimeAuthority::new(reg2, root2, &[], Pacing::WallPaced).expect("auth");
    rt.advance_to(TimePoint::new(root2, MCLK as i64)).expect("one simulated second");
    let host = rt.now(ClockDomainId::HOST_MONOTONIC).expect("always governed").ticks_in(ClockDomainId::HOST_MONOTONIC).unwrap();
    assert!(host < 1_000_000_000, "wall-paced host.monotonic tracks the real clock, got {host}");
    let _ = &reg;
}

#[test]
fn tm_16b_engine_governs_a_drifting_virtual_device() {
    let reg = Arc::new(ClockRegistry::new());
    let primary = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(primary, rat(MCLK, 1), arbitrary("sim.run_start"))).expect("root");
    let second = reg.allocate_id().unwrap();
    // A second virtual device, drifting: a different rate and no exact relation.
    reg.register(ClockDomain::root(second, rat(199_999_997, 1), arbitrary("sim.run_start"))).expect("root");
    let auth = ManualTimeAuthority::new(reg.clone(), primary, &[second], Pacing::FreeRunning).expect("authority declares both roots");

    assert!(auth.governs(second));
    assert_eq!(auth.now(second), Ok(TimePoint::new(second, 0)));

    let order = |auth: &ManualTimeAuthority| {
        let log: Arc<Mutex<Vec<i64>>> = Arc::new(Mutex::new(Vec::new()));
        for at in [7i64, 3, 5] {
            let log = log.clone();
            auth.schedule(TimePoint::new(second, at), Box::new(move |t| log.lock().expect("lock").push(t.ticks_in(second).unwrap()))).expect("schedules on the second root");
        }
        auth.advance_to(TimePoint::new(second, 10)).expect("advances the second root");
        log.lock().expect("lock").clone()
    };
    let first_run = order(&auth);
    let auth2 = ManualTimeAuthority::new(reg, primary, &[second], Pacing::FreeRunning).expect("authority");
    assert_eq!(first_run, vec![3, 5, 7]);
    assert_eq!(first_run, order(&auth2), "the event order reproduces");
}

#[test]
fn tm_16b_ungoverned_root_is_not_answered() {
    let (reg, root, auth) = sim_authority();
    let foreign = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(foreign, rat(MCLK, 1), arbitrary("hackrf-like"))).expect("root");
    assert!(!auth.governs(foreign));
    assert_eq!(auth.now(foreign), Err(TimeError::NotGoverned { id: foreign }));

    // Governance settles who advances a clock, not what arithmetic is exact: the
    // relation still converts (TM-16b1).
    let rel = Rel {
        source: foreign,
        target: root,
        measured_at: TimePoint::new(foreign, 0),
        offset: TimePoint::new(root, 1_000),
        drift: 0.0,
        drift_uncertainty: 0.0,
        uncertainty: Duration::new(root, 2),
        valid: Validity { from: TimePoint::new(foreign, 0), to: None },
    }
    .build()
    .unwrap();
    let got = rel.convert(&reg, TimePoint::new(foreign, 400)).expect("converts");
    assert_eq!(got.nominal(), TimePoint::new(root, 1_400));
}

// ---------------------------------------------------------------- Phase 2 amendments

#[test]
fn tm_12_domains_lists_every_registered_domain() {
    // KA-2: the Manifest's `clocks.domains` is `domains()` verbatim (RS-38).
    let reg = ClockRegistry::new();
    let ids: Vec<ClockDomainId> = reg.domains().iter().map(|d| d.id).collect();
    assert_eq!(ids, vec![ClockDomainId::UTC, ClockDomainId::HOST_MONOTONIC]);
    let root = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(root, rat(MCLK, 1), arbitrary("test"))).expect("root");
    let child = derived(&reg, root, 10, 1, 0);
    let ids: Vec<ClockDomainId> = reg.domains().iter().map(|d| d.id).collect();
    assert_eq!(ids, vec![ClockDomainId::UTC, ClockDomainId::HOST_MONOTONIC, root, child]);
}

#[test]
fn tm_13a_declared_clocks_are_listed_before_registration() {
    // KA-2: a receive clock is declared at `prepare` and registered only at its first
    // sample; KC-16 resolves a SpecTime against it in between.
    let (reg, root) = registry_with_device_root();
    let rx = reg.declare_sample_clock(stream("dev/rx"), root, rat(50, 1)).expect("declared");
    let tx = reg.declare_sample_clock(stream("dev/tx"), root, rat(20, 1)).expect("declared");
    reg.register_sample_clock(&tx, 0).expect("registered");
    let declared = reg.declared_sample_clocks();
    assert_eq!(declared, vec![rx.clone(), tx.clone()], "both, in declaration order");
    let records = reg.sample_clock_records();
    assert_eq!(records.len(), 1, "only the registered one has a record");
    assert_eq!(records[0].domain, tx.id());
}

#[test]
fn tm_17_next_due_reports_without_advancing() {
    // KA-17: the earliest pending instant on the primary root, and `now` unchanged.
    let (_reg, root, auth) = sim_authority();
    assert_eq!(auth.next_due(), None, "nothing pending");
    auth.schedule(TimePoint::new(root, 30), Box::new(|_| {})).expect("scheduled");
    auth.schedule(TimePoint::new(root, 10), Box::new(|_| {})).expect("scheduled");
    assert_eq!(auth.next_due(), Some(TimePoint::new(root, 10)));
    assert_eq!(auth.now(root), Ok(TimePoint::new(root, 0)), "next_due does not advance");
    assert_eq!(auth.advance_to(TimePoint::new(root, 10)), Ok(1));
    assert_eq!(auth.next_due(), Some(TimePoint::new(root, 30)));
}

#[test]
fn tm_02_deserialization_enforces_rational_invariants() {
    for json in [r#"{"num":0,"den":1}"#, r#"{"num":1,"den":0}"#, r#"{"num":0,"den":0}"#, r#"{"num":1}"#, r#"{"num":1,"den":1,"extra":0}"#] {
        assert!(serde_json::from_str::<Rational>(json).is_err(), "{json}");
    }
    let reduced: Rational = serde_json::from_str(r#"{"num":2,"den":2}"#).unwrap();
    assert_eq!(reduced, Rational::ONE);
    assert_eq!(reduced.cmp(&Rational::ONE), Ordering::Equal);
    for rational in [Rational::ONE, Rational::new(3, 2).unwrap(), Rational::new(u64::MAX, 1).unwrap()] {
        let json = serde_json::to_string(&rational).unwrap();
        assert_eq!(serde_json::from_str::<Rational>(&json).unwrap(), rational);
    }
}

#[test]
fn tm_14_drift_uncertainty_is_validated_before_zero_elapsed_multiplication() {
    let (reg, root) = registry_with_device_root();
    let slow = reg.allocate_id().unwrap();
    reg.register(ClockDomain::root(slow, rat(1, 1), arbitrary("test.slow"))).unwrap();
    for target in [ClockDomainId::UTC, slow] {
        for bound in [-0.1, -1e-300, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.0, 0.0, 1e-8] {
            let mut parts = device_to_utc_parts(root, 0.0, bound);
            parts.target = target;
            parts.offset = TimePoint::new(target, 1_700_000_000_000_000_000);
            parts.uncertainty = Duration::new(target, 50);
            // `new` refuses the bound itself, so no later rounding or elapsed time can
            // hide its sign: at +1 device tick a 1 Hz target floors elapsed ticks to zero.
            let rel = match parts.build() {
                Err(e) => {
                    assert!(!bound.is_finite() || bound < 0.0, "bound {bound:?}: {e}");
                    assert!(matches!(e, TimeError::Malformed { field: "drift_uncertainty", .. }));
                    continue;
                }
                Ok(rel) => rel,
            };
            assert!(bound.is_finite() && bound >= 0.0, "bound {bound:?} accepted");
            for delta in [0, 1, MCLK as i64] {
                let t = rel.measured_at().checked_add(Duration::new(root, delta)).unwrap();
                let got = rel.convert(&reg, t).unwrap();
                assert!(got.uncertainty().ticks_in(target).unwrap() >= 51, "target {target:?}, delta {delta}");
            }
        }
    }
}

#[test]
fn tm_13d_a_record_keeps_its_owner_s_annotations() {
    let (reg, root) = registry_with_device_root();
    let ns = |name: &str| ezsdr_kernel::spec::Namespace::parse(name).unwrap();
    let plain = reg.declare_sample_clock(stream("radio/rx/s0"), root, rat(10, 1)).expect("declared");
    let noted = reg.declare_sample_clock(stream("radio/rx/s0"), root, rat(10, 1)).expect("declared");
    let noted = noted.annotated(ns("test.a"), serde_json::json!(1)).annotated(ns("test.a"), serde_json::json!({ "hz": [1.5] })).annotated(ns("test.b"), serde_json::json!("x"));
    reg.register_sample_clock(&plain, 0).expect("registered");
    reg.register_sample_clock(&noted, 10).expect("registered");
    let records: Vec<_> = reg.sample_clock_records().iter().map(|record| serde_json::to_value(record).unwrap()).collect();
    assert!(records[0].get("annotations").is_none(), "{}", records[0]);
    assert_eq!(records[1]["annotations"], serde_json::json!({ "test.a": { "hz": [1.5] }, "test.b": "x" }));
    for (json, record) in records.iter().zip(reg.sample_clock_records()) {
        assert_eq!(serde_json::from_value::<ezsdr_kernel::time::SampleClockRecord>(json.clone()).unwrap(), record);
    }
}
