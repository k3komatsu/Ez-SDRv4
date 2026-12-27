//! RM-27…RM-33: the layout builder's keys, layout, tree, coercion, full-duplex
//! constraint, throughput limit and per-channel RF envelope (design 33 D1…D9).

use std::collections::BTreeMap;
use std::sync::Arc;

use ezsdr_kernel::binding::{AdmissionCheckRegistry, CheckStage, Violation};
use ezsdr_kernel::id::{MemoryDomainId, ResourceId};
use ezsdr_kernel::module_api::{CoerceReport, ModuleRegistry, RejectedRequest, Requested, UpdateClass};
use ezsdr_kernel::policy::EventKindRegistry;
use ezsdr_kernel::spec::{CapabilityValue, CoercionPolicy, Constraint, Ident, Key, Namespace, Scalar, Value, ValueKind};
use ezsdr_radio::channels::{self, Description, Layout};
use ezsdr_radio::device::Grid;
use ezsdr_radio::x3xx::{self, FrontEnd, Image, Slot};
use ezsdr_radio::{RfEnvelopeCheck, keys};
use serde_json::{Value as JsonValue, json};

fn key(name: &str) -> Key {
    Key::parse(name).unwrap()
}

fn ident(name: &str) -> Ident {
    Ident::parse(name).unwrap()
}

fn num(value: f64) -> Scalar {
    Scalar::try_from(value).unwrap()
}

fn strings(values: &[&str]) -> Value {
    Value::List(values.iter().map(|value| Scalar::from(*value)).collect())
}

fn ints(values: &[i64]) -> Value {
    Value::List(values.iter().map(|value| Scalar::from(*value)).collect())
}

fn selector(pairs: &[(&str, Value)]) -> BTreeMap<Ident, Value> {
    pairs.iter().map(|(name, value)| (ident(name), value.clone())).collect()
}

/// A selector with the shared values of the owner's layout and the given directions.
fn layout_selector(rx: &[&str], tx: &[&str]) -> BTreeMap<Ident, Value> {
    selector(&[("master_clock_hz", ints(&[200_000_000])), ("image", strings(&["xg"])), ("links", ints(&[2])), ("link_gbps", ints(&[10])), ("rx", strings(rx)), ("tx", strings(tx))])
}

fn description_of(rx: &[&str], tx: &[&str]) -> Description {
    let layout = channels::from_selector(&layout_selector(rx, tx)).unwrap();
    Description::new(&layout, 2_000)
}

/// The owner's mixed layout: a UBX in slot A, two BasicRX channels and an LFTX in slot B.
fn owner_layout() -> Layout {
    channels::from_selector(&layout_selector(&["0:A:ubx:0", "0:B:basic_rx:0", "0:B:basic_rx:1"], &["0:A:ubx:0", "0:B:lf_tx:0"])).unwrap()
}

fn owner_description() -> Description {
    Description::new(&owner_layout(), 2_000)
}

fn eq_num(value: f64) -> Constraint {
    Constraint::Eq { value: num(value) }
}

fn eq_int(value: i64) -> Constraint {
    Constraint::Eq { value: Scalar::from(value) }
}

fn eq_str(value: &str) -> Constraint {
    Constraint::Eq { value: Scalar::from(value) }
}

fn request(pairs: &[(&str, Constraint)]) -> Requested {
    Requested { resource: ResourceId::parse("dev").unwrap(), constraints: pairs.iter().map(|(name, constraint)| (key(name), constraint.clone())).collect() }
}

/// Every configuration key a layout defines, in direction and channel order (RM-30).
fn configuration_keys(description: &Description) -> Vec<Key> {
    let mut configuration = Vec::new();
    for (direction, count) in [("rx", description.rx.len()), ("tx", description.tx.len())] {
        for number in 0..count {
            for leaf in ["frequency_hz", "gain_db", "antenna", "stream"] {
                configuration.push(key(&keys::channel(direction, number as u32, leaf)));
            }
        }
        for k in 0..count {
            configuration.push(key(&keys::stream(direction, k as u32)));
        }
    }
    configuration
}

fn present_all(description: &Description) -> Requested {
    Requested { resource: ResourceId::parse("dev").unwrap(), constraints: configuration_keys(description).into_iter().map(|key| (key, Constraint::Present {})).collect() }
}

/// One instance's whole configuration (RM-30): the defaults overlaid with `pairs`.
fn configuration(description: &Description, pairs: &[(&str, Value)]) -> BTreeMap<Key, Value> {
    let mut configuration = description.defaults();
    for (name, value) in pairs {
        configuration.insert(key(name), value.clone());
    }
    configuration
}

fn value_of(report: &CoerceReport, name: &str) -> Value {
    report.applied.get(&key(name)).unwrap_or_else(|| panic!("{name} is applied: {:?}", report.rejected)).clone()
}

fn rejection<'a>(report: &'a CoerceReport, name: &str) -> &'a RejectedRequest {
    report.rejected.iter().find(|rejection| rejection.key == key(name)).unwrap_or_else(|| panic!("{name} is refused: {:?}", report.rejected))
}

#[test]
fn rm_27_the_layout_builder_keys_are_declared() {
    let mut registry = ModuleRegistry::new();
    let mut checks = AdmissionCheckRegistry::new();
    let mut kinds = EventKindRegistry::new();
    ezsdr_radio::register(&mut registry, &mut checks, &mut kinds).unwrap();

    // The numbered declaration covers `c3`, and not its own spelling or an index with
    // a leading zero (SB-2a).
    let declaration = registry.key_decl(&key("radio.rx.c3.frequency_hz")).unwrap();
    assert_eq!(declaration.key.as_str(), "radio.rx.c.frequency_hz");
    assert_eq!(declaration.indexed, Some(2));
    assert!(registry.key_decl(&key("radio.rx.c.frequency_hz")).is_none());
    assert!(registry.key_decl(&key("radio.rx.c03.frequency_hz")).is_none());

    // The one place the concrete spellings are built.
    assert_eq!(keys::channel("rx", 3, "frequency_hz"), "radio.rx.c3.frequency_hz");
    assert_eq!(keys::channel("tx", 12, "stream"), "radio.tx.c12.stream");
    assert_eq!(keys::stream("tx", 2), "radio.tx.s2.sample_rate_hz");

    // Every declaration of RM-27's table, both directions.
    let rows = [
        ("frequency_hz", ValueKind::Num, true, CoercionPolicy::Reject, Some(UpdateClass::Cold)),
        ("gain_db", ValueKind::Num, true, CoercionPolicy::Warn, Some(UpdateClass::Cold)),
        ("antenna", ValueKind::Str, false, CoercionPolicy::Reject, Some(UpdateClass::Cold)),
        ("stream", ValueKind::Int, false, CoercionPolicy::Reject, None),
        ("frequency_step_hz", ValueKind::Num, false, CoercionPolicy::Reject, None),
        ("gain_step_db", ValueKind::Num, false, CoercionPolicy::Reject, None),
        ("phase_behavior_on_retune", ValueKind::Str, false, CoercionPolicy::Reject, None),
        ("path_delay_samples", ValueKind::Int, false, CoercionPolicy::Reject, None),
    ];
    let declarations = ezsdr_radio::vocabulary().keys;
    let find = |name: &str| declarations.iter().find(|declaration| declaration.key.as_str() == name).unwrap_or_else(|| panic!("{name} is declared"));
    for direction in ["rx", "tx"] {
        for (leaf, kind, coercible, coercion_default, update_class) in rows {
            let declaration = find(&format!("radio.{direction}.c.{leaf}"));
            assert_eq!(declaration.indexed, Some(2), "{direction} {leaf}");
            assert_eq!(declaration.kind, kind, "{direction} {leaf}");
            assert_eq!(declaration.coercible, coercible, "{direction} {leaf}");
            assert_eq!(declaration.coercion_default, coercion_default, "{direction} {leaf}");
            assert_eq!(declaration.update_class, update_class, "{direction} {leaf}");
        }
        let declaration = find(&format!("radio.{direction}.s.sample_rate_hz"));
        assert_eq!(declaration.indexed, Some(2), "{direction} sample rate");
        assert_eq!(declaration.kind, ValueKind::Num);
        assert!(declaration.coercible);
        assert_eq!(declaration.coercion_default, CoercionPolicy::Reject);
        assert_eq!(declaration.update_class, None);
    }
}

/// The name rule's cases, shared with the server's and Python's suites (RM-28, EA-10a).
fn name_cases() -> (Vec<String>, Vec<String>) {
    let cases: JsonValue = serde_json::from_str(include_str!("fixtures/names.json")).unwrap();
    let list = |key: &str| cases[key].as_array().unwrap().iter().map(|name| name.as_str().unwrap().to_owned()).collect::<Vec<_>>();
    (list("good"), list("bad"))
}

fn names(layout: &[Option<&str>]) -> Vec<Option<String>> {
    layout.iter().map(|name| name.map(str::to_owned)).collect()
}

#[test]
fn rm_28_a_selector_name_does_not_change_the_layout() {
    // Each pair is one layout written plain and written with names; the names are the positions' own.
    type Case<'a> = (&'a [&'a str], &'a [&'a str], &'a [&'a str], &'a [&'a str], &'a [Option<&'a str>], &'a [Option<&'a str>]);
    let cases: [Case; 4] = [
        (
            &["0:A:ubx:0", "0:B:basic_rx:0", "0:B:basic_rx:1"],
            &["0:A:ubx:0", "0:B:lf_tx:0"],
            &["0:A:ubx:0#loop-rx", "0:B:basic_rx:0", "0:B:basic_rx:1#aux"],
            &["0:A:ubx:0", "0:B:lf_tx:0#lf"],
            &[Some("loop-rx"), None, Some("aux")],
            &[None, Some("lf")],
        ),
        (&["0:B:basic_rx:1", "0:B:basic_rx:0"], &[], &["0:B:basic_rx:1#second", "0:B:basic_rx:0#first"], &[], &[Some("second"), Some("first")], &[]),
        (&["0:A:obx:0"], &["0:A:obx:0"], &["0:A:obx:0#in"], &["0:A:obx:0#out"], &[Some("in")], &[Some("out")]),
        (&["0:B:cbx:0", "0:A:cbx:0"], &["0:B:cbx:0"], &["0:B:cbx:0", "0:A:cbx:0#a"], &["0:B:cbx:0"], &[None, Some("a")], &[None]),
    ];
    for (rx, tx, named_rx, named_tx, rx_names, tx_names) in cases {
        let plain = channels::from_selector(&layout_selector(rx, tx)).unwrap();
        let named = channels::from_selector(&layout_selector(named_rx, named_tx)).unwrap();
        assert_eq!(plain, named, "a name is no part of the layout: {named_rx:?}");
        assert_eq!(Description::new(&plain, 2_000), Description::new(&named, 2_000));
        let read = channels::names_of(&layout_selector(named_rx, named_tx)).unwrap();
        assert_eq!((read.rx, read.tx), (names(rx_names), names(tx_names)), "the number of a name is its position among all the entries");
        assert_eq!(channels::names_of(&layout_selector(rx, tx)).unwrap().rx, vec![None; rx.len()]);
    }
    // `ideal` counts name nothing.
    assert_eq!(channels::names_of(&selector(&[("rx", Value::from(2_i64)), ("tx", Value::from(1_i64))])).unwrap(), channels::ChannelNames::default());
}

#[test]
fn rm_28_the_name_rule_cases() {
    let (good, bad) = name_cases();
    for name in &good {
        assert_eq!(channels::name_error(name), None, "{name:?}");
        assert!(channels::from_selector(&layout_selector(&[&format!("0:A:ubx:0#{name}")], &[])).is_ok(), "{name:?} is a selector name");
    }
    for name in &bad {
        assert!(channels::name_error(name).is_some(), "{name:?}");
        let error = channels::from_selector(&layout_selector(&[&format!("0:A:ubx:0#{name}")], &[])).unwrap_err();
        assert!(error.contains("`rx` element at position 0") && error.contains("has the name"), "{name:?}: {error}");
    }
    // A second `#` is part of the name, which the rule refuses; the position and the whole entry are named.
    let error = channels::from_selector(&layout_selector(&["0:A:ubx:0", "0:B:ubx:0#a#b"], &[])).unwrap_err();
    assert!(error.contains("position 1 `0:B:ubx:0#a#b`"), "{error}");
}

#[test]
fn rm_28_a_name_is_used_once_in_a_radio() {
    for (rx, tx) in [(&["0:A:ubx:0#a", "0:B:ubx:0#a"][..], &[][..]), (&[][..], &["0:A:ubx:0#a", "0:B:ubx:0#a"][..]), (&["0:A:ubx:0#a"][..], &["0:A:ubx:0#a"][..])] {
        let error = channels::from_selector(&layout_selector(rx, tx)).unwrap_err();
        assert!(error.contains("repeats the name `a`"), "{rx:?} {tx:?}: {error}");
    }
    assert!(channels::from_selector(&layout_selector(&["0:A:ubx:0#a"], &["0:A:ubx:0#b"])).is_ok(), "a duplex front end carries two names");
}

#[test]
fn rm_28_a_number_is_a_canonical_ascii_decimal() {
    for (text, number) in [("0", Some(0)), ("7", Some(7)), ("10", Some(10)), ("4294967295", Some(4_294_967_295))] {
        assert_eq!(channels::canonical_number(text), number, "{text}");
    }
    for text in ["", "+0", "-0", "00", "01", "\u{ff11}", "4294967296", "1.0", " 1", "a"] {
        assert_eq!(channels::canonical_number(text), None, "{text:?}");
    }
}

#[test]
fn rm_28_the_layout_analysis_cases() {
    let Layout::X3xx { master_clock_hz, image, links, link_gbps, replay, rx_replay, rx, tx } = owner_layout() else { panic!("an x3xx layout") };
    assert_eq!((master_clock_hz, image, links, link_gbps, replay, rx_replay), (200_000_000, Image::Xg, 2, 10, false, false));
    assert_eq!(rx.len(), 3);
    assert_eq!(tx.len(), 2);
    assert_eq!((rx[0].slot, rx[0].front_end, rx[0].frontend), (Slot::A, FrontEnd::Ubx, 0));
    assert_eq!((rx[1].slot, rx[1].front_end, rx[1].frontend), (Slot::B, FrontEnd::BasicRx, 0));
    assert_eq!((rx[2].slot, rx[2].front_end, rx[2].frontend), (Slot::B, FrontEnd::BasicRx, 1));
    assert_eq!((tx[0].slot, tx[0].front_end), (Slot::A, FrontEnd::Ubx));
    assert_eq!((tx[1].slot, tx[1].front_end), (Slot::B, FrontEnd::LfTx));

    // A layout of slot B only, and one whose receive order is not UHD's default order,
    // are both admitted: this analysis has no prefix rule.
    assert!(channels::from_selector(&layout_selector(&["0:B:basic_rx:0"], &[])).is_ok());
    assert!(channels::from_selector(&layout_selector(&["0:B:basic_rx:1", "0:B:basic_rx:0"], &[])).is_ok());

    for (rx, tx, needle) in [
        (&["0:B:sbx:0"][..], &[][..], "does not describe"),
        (&[][..], &["0:B:basic_rx:0"][..], "does not transmit"),
        (&[][..], &["0:B:basic_tx:1"][..], "front end 1"),
        (&["0:B:ubx:1"][..], &[][..], "front end 1"),
        (&["0:B:basic_rx:0", "0:B:lf_rx:0"][..], &[][..], "already carries"),
        (&["0:B:ubx:0"][..], &["0:B:lf_tx:0"][..], "duplex board"),
        (&["0:B:basic_rx:0", "0:B:basic_rx:0"][..], &[][..], "repeats"),
        (&["1:B:basic_rx:0"][..], &[][..], "timekeeper"),
        (&["0:C:basic_rx:0"][..], &[][..], "slot"),
        (&[][..], &[][..], "names no front end"),
    ] {
        let error = channels::from_selector(&layout_selector(rx, tx)).unwrap_err();
        assert!(error.contains(needle), "`{error}` names {needle}");
    }
    // Each element's refusal names its position and value: the selector's own spelling
    // of the element where its parse refuses it, and the element's board, front end and
    // slot where the layout's own checks do (RM-28).
    for (rx, tx, position, value) in [
        (&["0:B:sbx:0"][..], &[][..], 0, "0:B:sbx:0"),
        (&[][..], &["0:B:basic_rx:0"][..], 0, "0:B:basic_rx:0"),
        (&[][..], &["0:B:basic_tx:1"][..], 0, "0:B:basic_tx:1"),
        (&["0:B:ubx:1"][..], &[][..], 0, "0:B:ubx:1"),
        (&["0:B:basic_rx:0", "0:B:lf_rx:0"][..], &[][..], 1, "`lf_rx` front end 0"),
        (&["0:B:basic_rx:0", "0:B:basic_rx:0"][..], &[][..], 1, "basic_rx"),
        (&["1:B:basic_rx:0"][..], &[][..], 0, "1:B:basic_rx:0"),
        (&["0:C:basic_rx:0"][..], &[][..], 0, "0:C:basic_rx:0"),
    ] {
        let error = channels::from_selector(&layout_selector(rx, tx)).unwrap_err();
        assert!(error.contains(&format!("position {position}")) && error.contains(value), "`{error}` names position {position} and {value}");
    }
    // The layout's own checks name the element's board, front end and slot.
    for (rx, needles) in
        [(&["0:B:basic_rx:0", "0:B:lf_rx:0"][..], ["`lf_rx` front end 0", "slot B", "`basic_rx`"]), (&["0:B:basic_rx:0", "0:B:basic_rx:0"][..], ["`basic_rx` front end 0", "slot B", "position 1"])]
    {
        let error = channels::from_selector(&layout_selector(rx, &[])).unwrap_err();
        for needle in needles {
            assert!(error.contains(needle), "`{error}` names {needle}");
        }
    }
    // A slot's refusal names the slot and both boards.
    let error = channels::from_selector(&layout_selector(&["0:B:ubx:0"], &["0:B:lf_tx:0"])).unwrap_err();
    assert!(error.contains("position 0") && error.contains("slot B") && error.contains("ubx") && error.contains("lf_tx"), "{error}");

    // The other two duplex boards parse, and the clock-compatibility table admits them
    // and the Basic/LF boards; it is consulted for every pair of different board kinds on
    // one timekeeper, so the owner's mixed layout above (a UBX in slot A with a BasicRX
    // and an LFTX in slot B) is admitted through it.
    for board in ["obx", "cbx"] {
        let element = format!("0:A:{board}:0");
        assert!(channels::from_selector(&layout_selector(&[element.as_str()], &[element.as_str()])).is_ok(), "{board}");
    }
    assert!(x3xx::boards_compatible(FrontEnd::Ubx, FrontEnd::LfTx));
    assert!(x3xx::boards_compatible(FrontEnd::Cbx, FrontEnd::Cbx));

    // The shared lists have one entry per timekeeper.
    let mut shared = layout_selector(&["0:B:basic_rx:0"], &[]);
    shared.insert(ident("master_clock_hz"), ints(&[200_000_000, 200_000_000]));
    assert_eq!(channels::from_selector(&shared).unwrap_err(), "the layout's `master_clock_hz` has 2 entries; this binding has 1 timekeepers, one entry each");
    let mut shared = layout_selector(&["0:B:basic_rx:0"], &[]);
    shared.insert(ident("links"), ints(&[1, 2]));
    assert_eq!(channels::from_selector(&shared).unwrap_err(), "the layout's `links` has 2 entries; this binding has 1 timekeepers, one entry each");

    // An absent `link_gbps` follows the image: the HG's port 0 is 1 GbE, the XG's 10.
    let minimal = selector(&[("rx", strings(&["0:B:basic_rx:0"])), ("tx", strings(&[]))]);
    let description = Description::new(&channels::from_selector(&minimal).unwrap(), 2_000);
    assert_eq!(description.performance.rx_bytes_per_s, 100_000_000);
    let mut xg = minimal.clone();
    xg.insert(ident("image"), strings(&["xg"]));
    let description = Description::new(&channels::from_selector(&xg).unwrap(), 2_000);
    assert_eq!(description.performance.rx_bytes_per_s, 800_000_000);

    // The `ideal` layout: channel counts, 1 receive and 0 transmit by default.
    let ideal = channels::ideal_from_selector(&selector(&[("rx", Value::from(3_i64)), ("tx", Value::from(1_i64))]));
    assert_eq!(ideal, Ok(Layout::Ideal { rx: 3, tx: 1 }));
    assert_eq!(channels::ideal_from_selector(&selector(&[])), Ok(Layout::Ideal { rx: 1, tx: 0 }));
    assert!(channels::ideal_from_selector(&selector(&[("rx", Value::from(65_i64))])).is_err());
    assert!(channels::ideal_from_selector(&selector(&[("tx", Value::from(-1_i64))])).is_err());
}

/// A selector for `rx` and `tx` over several timekeepers, its shared lists as given.
fn many(rx: &[&str], tx: &[&str], shared: &[(&str, Value)]) -> BTreeMap<Ident, Value> {
    let mut selector = selector(&[("rx", strings(rx)), ("tx", strings(tx))]);
    selector.extend(shared.iter().map(|(name, value)| (ident(name), value.clone())));
    selector
}

#[test]
fn rm_28_the_parser_takes_the_timekeeper_count() {
    let two = many(&["0:A:ubx:0", "1:A:ubx:0"], &[], &[]);
    assert!(channels::from_selector_with(&two, 2).is_ok());
    // One timekeeper, MockRadio's count, still refuses timekeeper 1: `from_selector` is `from_selector_with(.., 1)`.
    let refusal = "the layout's `rx` element at position 1 `1:A:ubx:0` names timekeeper 1; this binding has 1 device(s), numbered 0 to 0";
    assert_eq!(channels::from_selector(&two).unwrap_err(), refusal);
    assert_eq!(channels::from_selector_with(&two, 1).unwrap_err(), refusal);
    // The count is exclusive: timekeeper 2 needs three.
    let three = many(&["0:A:ubx:0", "2:A:ubx:0"], &[], &[]);
    assert_eq!(channels::from_selector_with(&three, 2).unwrap_err(), "the layout's `rx` element at position 1 `2:A:ubx:0` names timekeeper 2; this binding has 2 device(s), numbered 0 to 1");
    assert!(channels::from_selector_with(&three, 3).is_ok());
}

#[test]
fn rm_28_shared_lists_have_one_entry_per_timekeeper() {
    let with = |shared: &[(&str, Value)]| channels::from_selector_with(&many(&["0:A:ubx:0", "1:A:ubx:0"], &[], shared), 2);
    // Absent, or one valid entry each.
    assert!(with(&[]).is_ok());
    let valid = [("master_clock_hz", ints(&[200_000_000, 200_000_000])), ("image", strings(&["hg", "xg"])), ("links", ints(&[1, 2])), ("link_gbps", ints(&[10, 1]))];
    assert!(with(&valid).is_ok());
    // One entry, or three, is no entry per timekeeper.
    for (name, one, three) in [
        ("master_clock_hz", ints(&[200_000_000]), ints(&[200_000_000; 3])),
        ("image", strings(&["hg"]), strings(&["hg", "hg", "hg"])),
        ("links", ints(&[1]), ints(&[1, 1, 1])),
        ("link_gbps", ints(&[10]), ints(&[10, 10, 10])),
    ] {
        let Value::List(entries) = &one else { unreachable!() };
        assert_eq!(with(&[(name, one.clone())]).unwrap_err(), format!("the layout's `{name}` has {} entries; this binding has 2 timekeepers, one entry each", entries.len()));
        let Value::List(entries) = &three else { unreachable!() };
        assert_eq!(with(&[(name, three.clone())]).unwrap_err(), format!("the layout's `{name}` has {} entries; this binding has 2 timekeepers, one entry each", entries.len()));
    }
    // A bad later entry is refused naming its timekeeper.
    for (shared, refusal) in [
        (("master_clock_hz", ints(&[200_000_000, 184_320_000])), "the layout's `master_clock_hz` at timekeeper 1 must be one of [200000000], not 184320000"),
        (("image", strings(&["hg", "zz"])), "`zz` is not an FPGA image at timekeeper 1; `hg` or `xg`"),
        (("links", ints(&[1, 3])), "the layout's `links` at timekeeper 1 must be one of [1, 2], not 3"),
        (("link_gbps", ints(&[10, 7])), "the layout's `link_gbps` at timekeeper 1 must be one of [1, 10], not 7"),
    ] {
        assert_eq!(with(&[shared]).unwrap_err(), refusal);
    }
    // A bad first entry is refused too, so the list is read whole and not by its first entry.
    assert_eq!(with(&[("links", ints(&[3, 1]))]).unwrap_err(), "the layout's `links` at timekeeper 0 must be one of [1, 2], not 3");
}

#[test]
fn rm_28_slot_and_front_end_rules_are_per_timekeeper() {
    let at = |rx: &[&str], tx: &[&str], count: usize| channels::from_selector_with(&many(rx, tx, &[]), count);
    // The same slot and front end on two timekeepers is two front ends, and a slot may hold another board kind on another timekeeper.
    assert!(at(&["0:A:ubx:0", "1:A:ubx:0"], &[], 2).is_ok());
    assert!(at(&["0:A:ubx:0", "1:A:obx:0"], &[], 2).is_ok());
    assert!(at(&["0:B:basic_rx:0", "1:B:lf_rx:0"], &[], 2).is_ok());
    // A repeat on one timekeeper is refused, and the refusal names the timekeeper when there are several.
    assert_eq!(at(&["0:A:ubx:0", "0:A:ubx:0"], &[], 2).unwrap_err(), "the layout's `rx` element at position 1 repeats `ubx` front end 0 in slot A of timekeeper 0");
    assert_eq!(at(&["0:A:ubx:0", "0:A:ubx:0"], &[], 1).unwrap_err(), "the layout's `rx` element at position 1 repeats `ubx` front end 0 in slot A");
    // A slot's board kind conflict inside one timekeeper.
    assert!(at(&["1:B:basic_rx:0", "1:B:lf_rx:0"], &[], 2).unwrap_err().contains("sits in slot B of timekeeper 1, which already carries `basic_rx`"));
    // The same-device duplex conflict stays refused, at every count; on two devices the slots are two.
    for count in [1, 2] {
        assert!(at(&["0:A:ubx:0"], &["0:A:obx:0"], count).unwrap_err().contains("duplex board"), "{count}");
    }
    assert!(at(&["0:A:ubx:0"], &["1:A:obx:0"], 2).is_ok());
    assert!(at(&["1:A:ubx:0"], &["1:A:obx:0"], 2).unwrap_err().contains("timekeeper 1, slot A"));
}

#[test]
fn rm_28_a_direction_holds_at_most_64_channels() {
    // 32 timekeepers of two slots are 64 channels; the 65th needs a 33rd timekeeper.
    let layout = |count: usize| -> Vec<String> { (0..count).map(|number| format!("{}:{}:ubx:0", number / 2, if number % 2 == 0 { "A" } else { "B" })).collect() };
    let (full, over) = (layout(64), layout(65));
    let (full, over): (Vec<&str>, Vec<&str>) = (full.iter().map(String::as_str).collect(), over.iter().map(String::as_str).collect());
    assert_eq!(channels::from_selector_with(&many(&full, &[], &[]), 33).map(|_| ()), Ok(()));
    assert_eq!(channels::from_selector_with(&many(&over, &[], &[]), 33).unwrap_err(), "the layout's `rx` lists 65 channels; at most 64 are numbered");
    assert_eq!(channels::from_selector_with(&many(&[], &full, &[]), 33).map(|_| ()), Ok(()));
    assert_eq!(channels::from_selector_with(&many(&[], &over, &[]), 33).unwrap_err(), "the layout's `tx` lists 65 channels; at most 64 are numbered");
}

/// The description of a layout over two timekeepers with the shared lists given.
fn description_over_two(rx: &[&str], tx: &[&str], shared: &[(&str, Value)]) -> Description {
    Description::new(&channels::from_selector_with(&many(rx, tx, shared), 2).unwrap(), 2_000)
}

#[test]
fn rm_32_the_instance_link_is_the_slowest() {
    let rx_cap = |shared: &[(&str, Value)]| description_over_two(&["0:A:ubx:0", "1:A:ubx:0"], &[], shared).performance.rx_bytes_per_s;
    assert_eq!(rx_cap(&[("link_gbps", ints(&[10, 1]))]), 100_000_000);
    assert_eq!(rx_cap(&[("link_gbps", ints(&[1, 10]))]), 100_000_000);
    assert_eq!(rx_cap(&[("link_gbps", ints(&[10, 10]))]), 800_000_000);
    // With no `link_gbps` each timekeeper's image gives its own default, and the least wins.
    assert_eq!(rx_cap(&[("image", strings(&["hg", "xg"]))]), 100_000_000);
    assert_eq!(rx_cap(&[("image", strings(&["xg", "hg"]))]), 100_000_000);
    assert_eq!(rx_cap(&[("image", strings(&["xg", "xg"]))]), 800_000_000);
    assert_eq!(rx_cap(&[]), 100_000_000);
}

#[test]
fn rm_32_a_throughput_boundary_across_two_1gbe_links() {
    let id = ResourceId::parse("dev").unwrap();
    let streams = |description: &Description, members: &[(&str, i64)], rates: &[(&str, f64)]| {
        let pairs: Vec<(&str, Constraint)> = members.iter().map(|(name, stream)| (*name, eq_int(*stream))).chain(rates.iter().map(|(name, rate)| (*name, eq_num(*rate)))).collect();
        description.coerce(&id, &request(&pairs)).unwrap()
    };
    let slow = description_over_two(&["0:A:ubx:0", "1:A:ubx:0"], &[], &[("link_gbps", ints(&[1, 1]))]);
    // Two streams of 20 MS/s, one on each device, are 160 MB/s against the one link's 100 MB/s (the limit is not per device).
    let report = streams(&slow, &[("radio.rx.c0.stream", 0), ("radio.rx.c1.stream", 1)], &[("radio.rx.s0.sample_rate_hz", 20e6), ("radio.rx.s1.sample_rate_hz", 20e6)]);
    assert!(rejection(&report, "radio.rx.s0.sample_rate_hz").reason.starts_with("RM-32: rx needs 160000000"), "{:?}", report.rejected);
    // Each alone is 80 MB/s.
    for (member, rate) in [("radio.rx.c0.stream", "radio.rx.s0.sample_rate_hz"), ("radio.rx.c1.stream", "radio.rx.s0.sample_rate_hz")] {
        let report = streams(&slow, &[(member, 0)], &[(rate, 20e6)]);
        assert!(report.rejected.is_empty(), "{member}: {:?}", report.rejected);
    }
    // A mixed bundle's limit is its slower link: 50 MS/s on the 10 GbE device is 200 MB/s and refused.
    let mixed = description_over_two(&["0:A:ubx:0", "1:A:ubx:0"], &[], &[("link_gbps", ints(&[1, 10]))]);
    let report = streams(&mixed, &[("radio.rx.c1.stream", 0)], &[("radio.rx.s0.sample_rate_hz", 50e6)]);
    assert!(rejection(&report, "radio.rx.s0.sample_rate_hz").reason.starts_with("RM-32: rx needs 200000000 B/s, one link carries 100000000"), "{:?}", report.rejected);
}

#[test]
fn rm_39_violations_name_the_mixed_stream() {
    // c0 and c1 are on timekeeper 0, c2 on timekeeper 1.
    let description = description_over_two(&["0:A:ubx:0", "0:B:ubx:0", "1:A:ubx:0"], &[], &[]);
    let streams = |members: &[(&str, i64)]| description.violations(&configuration(&description, &members.iter().map(|(name, stream)| (*name, Value::from(*stream))).collect::<Vec<_>>()));
    let mixed = streams(&[("radio.rx.c0.stream", 0), ("radio.rx.c2.stream", 0)]);
    assert_eq!(mixed, [(key("radio.rx.c2.stream"), "RM-39: rx stream s0 holds channel c0 of timekeeper 0 and channel c2 of timekeeper 1; a stream lives on one device".to_owned())]);
    // Two channels of one device, and a channel of the other device alone in its stream, are valid.
    assert!(streams(&[("radio.rx.c0.stream", 0), ("radio.rx.c1.stream", 0)]).is_empty());
    assert!(streams(&[("radio.rx.c0.stream", 0), ("radio.rx.c1.stream", 0), ("radio.rx.c2.stream", 1)]).is_empty());
    assert!(streams(&[]).is_empty());
    // The key is the lowest-numbered channel on another timekeeper than the stream's first channel, not the first channel.
    let leading = description_over_two(&["1:A:ubx:0", "0:A:ubx:0", "0:B:ubx:0"], &[], &[]);
    let violations =
        leading.violations(&configuration(&leading, &[("radio.rx.c0.stream", Value::from(0_i64)), ("radio.rx.c1.stream", Value::from(0_i64)), ("radio.rx.c2.stream", Value::from(0_i64))]));
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].0, key("radio.rx.c1.stream"));
    assert!(violations[0].1.starts_with("RM-39: rx stream s0 holds channel c0 of timekeeper 1 and channel c1 of timekeeper 0;"), "{}", violations[0].1);
    // The transmit direction is judged the same way.
    let transmitting = description_over_two(&[], &["0:A:ubx:0", "1:A:ubx:0"], &[]);
    let violations = transmitting.violations(&configuration(&transmitting, &[("radio.tx.c0.stream", Value::from(1_i64)), ("radio.tx.c1.stream", Value::from(1_i64))]));
    assert_eq!(violations.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>(), [key("radio.tx.c1.stream")]);
    assert!(violations[0].1.starts_with("RM-39: tx stream s1 holds channel c0 of timekeeper 0 and channel c1 of timekeeper 1;"), "{}", violations[0].1);
    // At one timekeeper it never fires.
    let one = description_of(&["0:A:ubx:0", "0:B:ubx:0"], &[]);
    assert!(one.violations(&configuration(&one, &[("radio.rx.c0.stream", Value::from(0_i64)), ("radio.rx.c1.stream", Value::from(0_i64))])).is_empty());
}

#[test]
fn rm_39_coerce_charges_the_named_key() {
    let description = description_over_two(&["0:A:ubx:0", "0:B:ubx:0", "1:A:ubx:0"], &[], &[]);
    let id = ResourceId::parse("dev").unwrap();
    // A request that names both members is refused on the key of the member on the other timekeeper; the other member's key is applied.
    let report = description.coerce(&id, &request(&[("radio.rx.c0.stream", eq_int(0)), ("radio.rx.c2.stream", eq_int(0))])).unwrap();
    assert!(rejection(&report, "radio.rx.c2.stream").reason.starts_with("RM-39: rx stream s0 holds channel c0 of timekeeper 0 and channel c2 of timekeeper 1"), "{:?}", report.rejected);
    assert_eq!(report.rejected.len(), 1, "{:?}", report.rejected);
    assert_eq!(value_of(&report, "radio.rx.c0.stream"), Value::from(0_i64));
    assert!(!report.applied.contains_key(&key("radio.rx.c2.stream")));
    // A member of the other device alone in its stream, with a rate, violates nothing: the omitted members default to no stream.
    let report = description.coerce(&id, &request(&[("radio.rx.c2.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(1e6))])).unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
}

#[test]
fn rm_29_the_layout_description_builds_the_stream_tree() {
    let description = owner_description();
    let id = ResourceId::parse("dev").unwrap();
    let domain = MemoryDomainId::local(41);
    let tree = description.tree(&id, domain);

    let children: Vec<(String, String)> = tree.children.iter().map(|child| (child.id.path().to_owned(), child.kind.to_string())).collect();
    assert_eq!(
        children,
        [("dev/rx/s0", "radio.rx_stream"), ("dev/rx/s1", "radio.rx_stream"), ("dev/rx/s2", "radio.rx_stream"), ("dev/tx/s0", "radio.tx_stream"), ("dev/tx/s1", "radio.tx_stream"),]
            .map(|(id, kind)| (id.to_owned(), kind.to_owned()))
    );
    let ports: Vec<&str> = tree.ports.iter().map(|port| port.name.as_str()).collect();
    assert_eq!(ports, ["rx0", "rx0_sc16", "rx1", "rx1_sc16", "rx2", "rx2_sc16"]);
    assert_eq!(
        tree.ports.iter().map(|port| port.contract.as_str()).collect::<Vec<_>>(),
        ["ezsdr.stream.cf32", "ezsdr.stream.sc16", "ezsdr.stream.cf32", "ezsdr.stream.sc16", "ezsdr.stream.cf32", "ezsdr.stream.sc16"]
    );
    assert!(tree.children.iter().all(|child| child.capabilities.is_empty() && child.ports.is_empty() && !child.shareable));
    assert!(tree.children.iter().all(|child| child.memory_domains.is_empty()));
    assert_eq!(tree.memory_domains, [domain]);
    // No channel node and no timekeeper node (RM-29).
    assert!(!tree.children.iter().any(|child| child.id.path() == "dev/rx/c0"));
    assert!(!tree.children.iter().any(|child| child.id.path() == "dev/t0"));
    assert!(!tree.capabilities.contains_key(&key("radio.rx.channels")));
    assert!(!tree.capabilities.contains_key(&key("radio.rx.coherent")));

    let capability = |name: &str| tree.capabilities.get(&key(name)).unwrap_or_else(|| panic!("{name}"));
    let range = |min: Scalar, max: Scalar| CapabilityValue::Range { min, max };
    let one = |value: Scalar| CapabilityValue::One { value };
    let names = |names: &[&str]| CapabilityValue::AnyOf { values: names.iter().map(|name| Scalar::from(*name)).collect() };
    // The UBX: RM-9's values.
    assert_eq!(capability("radio.rx.c0.frequency_hz"), &range(num(10_000_000.0), num(6_000_000_000.0)));
    assert_eq!(capability("radio.rx.c0.gain_db"), &range(num(0.0), num(31.5)));
    assert_eq!(capability("radio.rx.c0.antenna"), &names(&["RX2", "TX/RX"]));
    assert_eq!(capability("radio.tx.c0.antenna"), &names(&["TX/RX"]));
    // The BasicRX rows: 0…100 MHz, `{0}` dB, four antenna modes.
    assert_eq!(capability("radio.rx.c1.frequency_hz"), &range(num(0.0), num(100_000_000.0)));
    assert_eq!(capability("radio.rx.c1.gain_db"), &range(num(0.0), num(0.0)));
    assert_eq!(capability("radio.rx.c1.antenna"), &names(&["A", "B", "AB", "BA"]));
    assert_eq!(capability("radio.rx.c2.antenna"), &names(&["A", "B", "AB", "BA"]));
    // The LFTX row: 0…32 MHz.
    assert_eq!(capability("radio.tx.c1.frequency_hz"), &range(num(0.0), num(32_000_000.0)));
    // Per-channel membership, step, phase and path delay.
    assert_eq!(capability("radio.rx.c0.stream"), &range(Scalar::Int(-1), Scalar::Int(2)));
    assert_eq!(capability("radio.tx.c1.stream"), &range(Scalar::Int(-1), Scalar::Int(1)));
    assert_eq!(capability("radio.rx.c0.phase_behavior_on_retune"), &one(Scalar::from("random_unless_timed_tune")));
    assert_eq!(capability("radio.tx.c0.path_delay_samples"), &one(Scalar::Int(45)));
    assert_eq!(capability("radio.rx.c0.path_delay_samples"), &one(Scalar::Int(0)));
    assert_eq!(capability("radio.tx.c1.path_delay_samples"), &one(Scalar::Int(45)));
    assert_eq!(capability("radio.rx.c0.frequency_step_hz"), &one(num(1.0)));
    assert_eq!(capability("radio.rx.c0.gain_step_db"), &one(num(0.5)));
    assert_eq!(capability("radio.rx.c1.gain_step_db"), &one(num(0.0)));
    // A stream's rate grid is the DDC's, descending in the capability.
    let CapabilityValue::AnyOf { values } = capability("radio.rx.s0.sample_rate_hz") else { panic!("a rate grid is AnyOf") };
    let rates = x3xx::rates(200_000_000);
    assert_eq!(values.len(), rates.len());
    assert_eq!(values[0], num(200_000_000.0));
    assert_eq!(values[values.len() - 1], num(200_000_000.0 / 2040.0));
    // Transmit starts at 1 MS/s (KL-40): its capability is the 200 values N = 200 down to 1, descending like the receive one.
    let CapabilityValue::AnyOf { values: tx_values } = capability("radio.tx.s1.sample_rate_hz") else { panic!("a rate grid is AnyOf") };
    assert_eq!(tx_values.len(), 200);
    assert_eq!(tx_values[0], num(200_000_000.0));
    assert_eq!(tx_values[tx_values.len() - 1], num(1_000_000.0));
    assert_eq!(tx_values[..], values[..200], "the transmit grid is the top of the device grid");

    // The other two duplex boards keep their own rows: the OBX reaches 8.4 GHz, and the
    // CBX starts at 1.2 GHz, redraws its phase on every tune and defaults to 2.45 GHz.
    let obx = description_of(&["0:A:obx:0"], &[]);
    assert_eq!(obx.rx[0].frequency.min(), 10_000_000.0);
    assert_eq!(obx.rx[0].frequency.max(), 8_400_000_000.0);
    assert_eq!(obx.rx[0].default_frequency_hz, 1_000_000_000.0);
    let cbx = description_of(&["0:A:cbx:0"], &[]);
    assert_eq!(cbx.rx[0].frequency.min(), 1_200_000_000.0);
    assert_eq!(cbx.rx[0].frequency.max(), 6_000_000_000.0);
    assert_eq!(cbx.rx[0].phase_behavior_on_retune, "random");
    assert_eq!(cbx.rx[0].default_frequency_hz, 2_450_000_000.0);
}

#[test]
fn rm_29_the_ideal_layout_builds_its_tree_and_defaults() {
    let layout = channels::ideal_from_selector(&selector(&[("rx", Value::from(3_i64)), ("tx", Value::from(1_i64))])).unwrap();
    let description = Description::new(&layout, 2_000);
    let id = ResourceId::parse("dev").unwrap();
    let tree = description.tree(&id, MemoryDomainId::local(7));

    let children: Vec<&str> = tree.children.iter().map(|child| child.id.path()).collect();
    assert_eq!(children, ["dev/rx/s0", "dev/rx/s1", "dev/rx/s2", "dev/tx/s0"]);
    let ports: Vec<&str> = tree.ports.iter().map(|port| port.name.as_str()).collect();
    assert_eq!(ports, ["rx0", "rx0_sc16", "rx1", "rx1_sc16", "rx2", "rx2_sc16"]);
    assert_eq!(description.profile.name, "ideal");
    let capability = |name: &str| tree.capabilities.get(&key(name)).unwrap_or_else(|| panic!("{name}"));
    // No grid, and every integer hertz.
    assert_eq!(capability("radio.rx.c0.frequency_hz"), &CapabilityValue::Range { min: num(0.0), max: num(1_000_000_000_000.0) });
    assert_eq!(capability("radio.rx.s0.sample_rate_hz"), &CapabilityValue::Range { min: Scalar::Int(1), max: Scalar::Int(1_000_000_000) });
    assert_eq!(capability("radio.rx.c0.phase_behavior_on_retune"), &CapabilityValue::One { value: Scalar::from("deterministic") });
    assert_eq!(capability("radio.rx.c0.path_delay_samples"), &CapabilityValue::One { value: Scalar::Int(0) });
    assert_eq!(capability("radio.rx.c0.frequency_step_hz"), &CapabilityValue::One { value: num(0.0) });
    assert_eq!(capability("radio.rx.c0.gain_step_db"), &CapabilityValue::One { value: num(0.0) });
    // Its timing and throughput are the `ideal` profile's values (RM-29).
    assert_eq!(description.timing.min_timed_command_lead_ns, 0);
    assert_eq!(description.timing.startup_latency_ns, 0);
    assert_eq!(description.timing.rx_start_lead_ns, 0);
    assert_eq!(description.timing.tx_in_flight_ns, 0);
    assert_eq!(description.performance.rx_bytes_per_s, 1_i64 << 62);
    assert_eq!(description.performance.tx_bytes_per_s, 1_i64 << 62);
    assert_eq!(description.performance.wire_bytes_per_sample, 8);

    // RM-30's defaults for every configuration key.
    let report = description.coerce(&id, &present_all(&description)).unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    assert_eq!(report.applied.len(), configuration_keys(&description).len());
    assert_eq!(value_of(&report, "radio.rx.c0.stream"), Value::from(-1_i64));
    assert_eq!(value_of(&report, "radio.rx.c1.stream"), Value::from(-1_i64));
    assert_eq!(value_of(&report, "radio.rx.c2.stream"), Value::from(-1_i64));
    assert_eq!(value_of(&report, "radio.tx.c0.stream"), Value::from(-1_i64));
    assert_eq!(value_of(&report, "radio.rx.c0.frequency_hz"), Value::from(num(1_000_000_000.0)));
    assert_eq!(value_of(&report, "radio.rx.c0.antenna"), Value::from("RX2"));
    assert_eq!(value_of(&report, "radio.tx.c0.antenna"), Value::from("TX/RX"));
    for name in ["radio.rx.s0.sample_rate_hz", "radio.rx.s1.sample_rate_hz", "radio.rx.s2.sample_rate_hz", "radio.tx.s0.sample_rate_hz"] {
        assert_eq!(value_of(&report, name), Value::from(num(1_000_000.0)), "{name}");
    }
}

#[test]
fn rm_08_coerce_takes_a_value_within_the_tolerance_for_its_grid_value() {
    // RM-8, SB-6a: a value computed in double precision is its grid value: applied exactly, no coercion; 1e-9 off is a coercion; bounds and `Set` read the same relation.
    let description = owner_description();
    let id = ResourceId::parse("dev").unwrap();
    let coerce = |pairs: &[(&str, Constraint)]| description.coerce(&id, &request(pairs)).unwrap();
    let applied = |report: &CoerceReport, name: &str| match value_of(report, name) {
        Value::Scalar(Scalar::Num(x)) => x.get(),
        other => panic!("{name}: {other:?}"),
    };
    let exact = |pairs: &[(&str, Constraint)], name: &str, want: f64| {
        let report = coerce(pairs);
        assert!(report.rejected.is_empty() && report.coercions.is_empty(), "{name}: {report:?}");
        assert_eq!(applied(&report, name).to_bits(), want.to_bits(), "{name}");
    };
    // Rates, both ulp directions, receive and transmit.
    for n in [3.0, 11.0] {
        let (computed, grid) = (1.0 / (n / 200e6), 200e6 / n);
        assert_ne!(computed, grid, "N = {n}: the request is not the grid value");
        exact(&[("radio.rx.s0.sample_rate_hz", eq_num(computed))], "radio.rx.s0.sample_rate_hz", grid);
        exact(&[("radio.tx.s0.sample_rate_hz", eq_num(computed))], "radio.tx.s0.sample_rate_hz", grid);
        // 1e-9 off is a coercion to the same grid value.
        let report = coerce(&[("radio.rx.s0.sample_rate_hz", eq_num(grid * (1.0 + 1e-9)))]);
        assert_eq!(applied(&report, "radio.rx.s0.sample_rate_hz").to_bits(), grid.to_bits());
        assert_eq!(report.coercions.len(), 1, "{report:?}");
        assert_eq!(report.coercions[0].requested, Value::from(num(grid * (1.0 + 1e-9))));
    }
    // A stepped frequency and gain.
    exact(&[("radio.rx.c0.frequency_hz", eq_num(0.1 * 3.0 * 1e9))], "radio.rx.c0.frequency_hz", 3e8);
    exact(&[("radio.tx.c0.gain_db", eq_num(3.0 * 0.1 * 10.0))], "radio.tx.c0.gain_db", 3.0);
    assert_eq!(coerce(&[("radio.rx.c0.frequency_hz", eq_num(1e9 + 0.25))]).coercions.len(), 1, "a quarter hertz is 2.5e-10 off");
    // Near 0 the floor decides: a gain of 0.3 − 0.1 − 0.2 is 0, applied as +0.0.
    exact(&[("radio.tx.c0.gain_db", eq_num(0.3 - 0.1 - 0.2))], "radio.tx.c0.gain_db", 0.0);
    // `Eq(Int)` is another value: a grid value within the tolerance of the integer is applied, and the change is recorded.
    let mut near_integer = owner_description();
    near_integer.rates = Grid::Values(vec![500_000.0, 1_000_000.000_000_1, 2_000_000.0]);
    let report = near_integer.coerce(&id, &request(&[("radio.rx.s0.sample_rate_hz", eq_int(1_000_000))])).unwrap();
    assert_eq!(applied(&report, "radio.rx.s0.sample_rate_hz"), 1_000_000.000_000_1);
    assert_eq!(report.coercions.len(), 1, "an integer asked is exact: {report:?}");
    // An `Int` upper bound is exact too: the grid value 1 000 000.000 000 1 is above `Int(1_000_000)`, so no tolerance admits it.
    let report = near_integer.coerce(&id, &request(&[("radio.rx.s0.sample_rate_hz", Constraint::Range { min: Some(num(1_000_000.000_000_1)), max: Some(Scalar::from(1_000_000_i64)) })])).unwrap();
    assert_eq!(report.rejected.len(), 1, "an integer bound is exact: {report:?}");
    let report = near_integer.coerce(&id, &request(&[("radio.rx.s0.sample_rate_hz", Constraint::Range { min: Some(num(1_000_000.000_000_1)), max: Some(num(1_000_000.0)) })])).unwrap();
    assert!(report.rejected.is_empty(), "a `Num` bound within the tolerance admits it: {report:?}");
    // `ideal` takes whole hertz: a rate a hair off one is that hertz, half a hertz and 1e-9 off are refused.
    let ideal = Description::new(&Layout::Ideal { rx: 1, tx: 1 }, 2_000);
    let ask = |value: f64| ideal.coerce(&id, &request(&[("radio.rx.s0.sample_rate_hz", eq_num(value))])).unwrap();
    let report = ask(1_000_000.0 * (1.0 + 1e-13));
    assert!(report.rejected.is_empty() && report.coercions.is_empty(), "{report:?}");
    assert_eq!(applied(&report, "radio.rx.s0.sample_rate_hz").to_bits(), 1_000_000.0f64.to_bits());
    for refused in [1_000_000.5, 1_000_000.0 * (1.0 + 1e-9)] {
        let report = ask(refused);
        assert!(report.rejected.len() == 1 && report.rejected[0].reason.contains("whole hertz"), "{refused}: {report:?}");
    }
    // Bounds and `Set` (RM-8): a bound within the tolerance of a grid value names it. A lower bound one ulp above 200e6/3 is 200e6/3 (not 100 MS/s); an upper bound one ulp below 200e6/11 is 200e6/11 (not 200e6/12); a range with both ends one ulp from the same value, from either side, is it.
    let key_rate = "radio.rx.s0.sample_rate_hz";
    exact(&[(key_rate, Constraint::Range { min: Some(num(1.0 / (3.0 / 200e6))), max: Some(num(90e6)) })], key_rate, 200e6 / 3.0);
    exact(&[(key_rate, Constraint::Range { min: Some(num(17e6)), max: Some(num(1.0 / (11.0 / 200e6))) })], key_rate, 200e6 / 11.0);
    for n in [3.0, 11.0] {
        let v = num(1.0 / (n / 200e6));
        exact(&[(key_rate, Constraint::Range { min: Some(v.clone()), max: Some(v) })], key_rate, 200e6 / n);
    }
    exact(&[(key_rate, Constraint::Set { values: vec![num(1.0 / (11.0 / 200e6)), num(20e6)] })], key_rate, 200e6 / 11.0);
    exact(&[(key_rate, Constraint::Set { values: vec![num(19.5e6), num(20e6)] })], key_rate, 20e6);
    assert_eq!(coerce(&[(key_rate, Constraint::Set { values: vec![num(19.5e6)] })]).rejected.len(), 1, "no member is a grid value");
    // An `Int` bound or member is exact, as the Kernel's re-match reads it: on `ideal` (a continuous frequency to 1 THz) a `Set` of two integers selects the first that is in range, never the endpoint a tolerance would give the one a hair outside it.
    let frequency = |members: &[i64]| {
        let set = Constraint::Set { values: members.iter().map(|member| Scalar::from(*member)).collect() };
        ideal.coerce(&id, &request(&[("radio.rx.c0.frequency_hz", set)])).unwrap()
    };
    let report = frequency(&[1_000_000_000_001, 999_999_999_999]);
    assert!(report.rejected.is_empty() && report.coercions.is_empty(), "{report:?}");
    assert_eq!(applied(&report, "radio.rx.c0.frequency_hz").to_bits(), 999_999_999_999.0f64.to_bits());
    assert_eq!(frequency(&[1_000_000_000_001]).rejected.len(), 1, "an integer outside the range is no member");
    // 1e-9 off a bound keeps the grid's own answer.
    exact(&[(key_rate, Constraint::Range { min: Some(num(200e6 / 11.0 * (1.0 + 1e-9))), max: Some(num(21e6)) })], key_rate, 20e6);
    exact(&[(key_rate, Constraint::Range { min: Some(num(16e6)), max: Some(num(200e6 / 11.0 * (1.0 - 1e-9))) })], key_rate, 200e6 / 12.0);
}

#[test]
fn rm_30_coerce_cases() {
    let description = owner_description();
    let id = ResourceId::parse("dev").unwrap();
    let coerce = |pairs: &[(&str, Constraint)]| description.coerce(&id, &request(pairs)).unwrap();

    // RM-30's defaults: exactly the layout's configuration keys, every channel of both
    // directions in no stream, by the layout's own defaults and by `coerce`'s `Present`.
    let defaults = description.defaults();
    let memberships: Vec<_> = defaults.iter().filter(|(key, _)| key.as_str().ends_with(".stream")).collect();
    assert_eq!(memberships.len(), 5, "three receive and two transmit channels: {memberships:?}");
    assert!(memberships.iter().all(|(_, value)| **value == Value::from(-1_i64)), "{memberships:?}");
    let defaults_report = description.coerce(&id, &present_all(&description)).unwrap();
    assert!(defaults_report.rejected.is_empty(), "{:?}", defaults_report.rejected);
    assert_eq!(defaults_report.applied.len(), configuration_keys(&description).len());
    assert_eq!(value_of(&defaults_report, "radio.rx.c0.stream"), Value::from(-1_i64));
    assert_eq!(value_of(&defaults_report, "radio.rx.c1.stream"), Value::from(-1_i64));
    assert_eq!(value_of(&defaults_report, "radio.rx.c2.stream"), Value::from(-1_i64));
    assert_eq!(value_of(&defaults_report, "radio.tx.c0.stream"), Value::from(-1_i64));
    assert_eq!(value_of(&defaults_report, "radio.tx.c1.stream"), Value::from(-1_i64));
    assert_eq!(value_of(&defaults_report, "radio.rx.c0.frequency_hz"), Value::from(num(1_000_000_000.0)));
    assert_eq!(value_of(&defaults_report, "radio.rx.c1.frequency_hz"), Value::from(num(0.0)));
    assert_eq!(value_of(&defaults_report, "radio.tx.c1.frequency_hz"), Value::from(num(0.0)));
    assert_eq!(value_of(&defaults_report, "radio.rx.c0.gain_db"), Value::from(num(0.0)));
    assert_eq!(value_of(&defaults_report, "radio.rx.c0.antenna"), Value::from("RX2"));
    assert_eq!(value_of(&defaults_report, "radio.rx.c1.antenna"), Value::from("AB"));
    assert_eq!(value_of(&defaults_report, "radio.tx.c1.antenna"), Value::from("AB"));
    assert_eq!(value_of(&defaults_report, "radio.rx.s0.sample_rate_hz"), Value::from(num(1_000_000.0)));
    assert!(coerce(&[]).applied.is_empty());

    // A number the layout has no channel or stream for is refused by name.
    let report = coerce(&[("radio.rx.c3.frequency_hz", eq_num(10_000_000.0))]);
    assert_eq!(rejection(&report, "radio.rx.c3.frequency_hz").reason, "RM-4: no such channel c3");
    let report = coerce(&[("radio.tx.c2.frequency_hz", eq_num(2_400_000_000.0))]);
    assert_eq!(rejection(&report, "radio.tx.c2.frequency_hz").reason, "RM-4: no such channel c2");
    let report = coerce(&[("radio.tx.s3.sample_rate_hz", eq_num(1_000_000.0))]);
    assert_eq!(rejection(&report, "radio.tx.s3.sample_rate_hz").reason, "RM-4: no such stream s3");

    // The BasicRX's own range: 10 MHz is inside 0…100 MHz, 200 MHz is outside it.
    let report = coerce(&[("radio.rx.c1.frequency_hz", eq_num(10_000_000.0))]);
    assert_eq!(value_of(&report, "radio.rx.c1.frequency_hz"), Value::from(num(10_000_000.0)));
    let report = coerce(&[("radio.rx.c1.frequency_hz", eq_num(200_000_000.0))]);
    assert!(rejection(&report, "radio.rx.c1.frequency_hz").reason.starts_with("RM-8: "));
    assert!(!report.applied.contains_key(&key("radio.rx.c1.frequency_hz")));

    // A BasicRX has no gain stage: 10 dB is refused, never rounded to 0.
    let report = coerce(&[("radio.rx.c1.gain_db", eq_num(10.0))]);
    assert!(rejection(&report, "radio.rx.c1.gain_db").reason.starts_with("RM-8: "));
    assert!(!report.applied.contains_key(&key("radio.rx.c1.gain_db")));
    assert!(report.coercions.iter().all(|coercion| coercion.key != key("radio.rx.c1.gain_db")));

    // The UBX rate grid: N = 258 and N = 2040 exactly, and N = 257 off the grid, where
    // RM-8 coerces and records the coercion: a Spec Run's default policy (`reject`)
    // refuses the request, a Session (SB-45's `warn`) or an explicit `warn` applies the
    // grid value with a warning, and an explicit `accept` applies it without one.
    let report = coerce(&[("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0 / 258.0))]);
    assert_eq!(value_of(&report, "radio.rx.s0.sample_rate_hz"), Value::from(num(200_000_000.0 / 258.0)));
    assert!(report.coercions.is_empty());
    let report = coerce(&[("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0 / 2040.0))]);
    assert_eq!(value_of(&report, "radio.rx.s0.sample_rate_hz"), Value::from(num(200_000_000.0 / 2040.0)));
    assert!(report.coercions.is_empty());
    let report = coerce(&[("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0 / 257.0))]);
    assert_eq!(report.coercions.len(), 1, "{:?}", report.coercions);
    assert_eq!(report.coercions[0].key, key("radio.rx.s0.sample_rate_hz"));
    assert_ne!(report.coercions[0].applied, Value::from(num(200_000_000.0 / 257.0)));

    // 19.5 Msps is nearest to 20 Msps on the X3xx DDC grid.
    let report = coerce(&[("radio.rx.s0.sample_rate_hz", eq_num(19_500_000.0))]);
    assert_eq!(value_of(&report, "radio.rx.s0.sample_rate_hz"), Value::from(num(20_000_000.0)));
    assert_eq!(report.coercions.len(), 1, "{:?}", report.coercions);
    assert_eq!(report.coercions[0].key, key("radio.rx.s0.sample_rate_hz"));
    assert_eq!(report.coercions[0].reason, "RM-8: nearest grid value");

    // An off-grid gain rounds up when the requested value is nearer the upper step.
    let report = coerce(&[("radio.tx.c0.gain_db", eq_num(31.3))]);
    assert_eq!(value_of(&report, "radio.tx.c0.gain_db"), Value::from(num(31.5)));
    assert_eq!(report.coercions.len(), 1, "{:?}", report.coercions);
    assert_eq!(report.coercions[0].key, key("radio.tx.c0.gain_db"));

    // A Set skips unsupported antennas and selects the first available member.
    let report = coerce(&[("radio.rx.c0.antenna", Constraint::Set { values: vec![Scalar::from("LNA".to_owned()), Scalar::from("TX/RX".to_owned())] })]);
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    assert_eq!(value_of(&report, "radio.rx.c0.antenna"), Value::from("TX/RX"));
    assert!(report.coercions.is_empty());

    // Membership: an integer in -1…=channel count − 1, and a BasicRX antenna's names.
    let report = coerce(&[("radio.rx.c2.stream", eq_int(-1))]);
    assert_eq!(value_of(&report, "radio.rx.c2.stream"), Value::from(-1_i64));
    let report = coerce(&[("radio.rx.c2.stream", eq_int(2))]);
    assert_eq!(value_of(&report, "radio.rx.c2.stream"), Value::from(2_i64));
    let report = coerce(&[("radio.rx.c2.stream", eq_int(3))]);
    assert!(rejection(&report, "radio.rx.c2.stream").reason.starts_with("RM-8: "));
    let report = coerce(&[("radio.rx.c1.antenna", eq_str("A"))]);
    assert_eq!(value_of(&report, "radio.rx.c1.antenna"), Value::from("A"));
    let report = coerce(&[("radio.rx.c1.antenna", eq_str("RX2"))]);
    assert!(rejection(&report, "radio.rx.c1.antenna").reason.starts_with("RM-8: "));

    // A capability-only key is matched against the channel's own capability.
    let report = coerce(&[("radio.tx.c0.path_delay_samples", eq_int(45))]);
    assert_eq!(value_of(&report, "radio.tx.c0.path_delay_samples"), Value::from(45_i64));
    let report = coerce(&[("radio.tx.c0.path_delay_samples", eq_int(46))]);
    assert!(rejection(&report, "radio.tx.c0.path_delay_samples").reason.starts_with("RM-8: "));

    // One instance takes the layout builder's keys only: RM-4's configuration keys,
    // both directions, are not radio keys here.
    for direction in ["rx", "tx"] {
        for leaf in ["channels", "sample_rate_hz", "frequency_hz", "gain_db", "antenna"] {
            let name = format!("radio.{direction}.{leaf}");
            let report = coerce(&[(name.as_str(), Constraint::Present {})]);
            assert_eq!(rejection(&report, &name).reason, "RM-4: not a radio key", "{name}");
        }
    }
    // Its other keys are no radio keys either, and neither is an unknown one.
    for name in ["radio.rx.step_hz", "radio.rx.coherent", "radio.rx.path_delay_samples", "radio.rx.phase_behavior_on_retune"] {
        let report = coerce(&[(name, Constraint::Present {})]);
        assert_eq!(rejection(&report, name).reason, "RM-4: not a radio key", "{name}");
    }
    let report = coerce(&[("radio.rx.bogus", eq_int(1))]);
    assert_eq!(rejection(&report, "radio.rx.bogus").reason, "RM-4: not a radio key");
}

#[test]
fn rm_30_default_antennas_meet_rm_31_on_every_board() {
    // RM-30 puts no channel in a stream, and a Session that asks for a transmit channel in one keeps
    // every receive channel's default antenna: RX2 on a duplex board, so RM-31 is not in the way.
    for board in ["ubx", "obx", "cbx"] {
        let element = format!("0:A:{board}:0");
        let description = description_of(&[element.as_str()], &[element.as_str()]);
        let mut configuration = description.defaults();
        assert_eq!(configuration[&key("radio.rx.c0.antenna")], Value::from("RX2"), "{board}");
        assert!(description.violations(&configuration).is_empty(), "{board}: no stream, no violation");
        configuration.insert(key("radio.tx.c0.stream"), Value::from(0_i64));
        configuration.insert(key("radio.rx.c0.stream"), Value::from(0_i64));
        assert!(description.violations(&configuration).is_empty(), "{board}: {:?}", description.violations(&configuration));
    }
}

#[test]
fn rm_31_full_duplex_cases() {
    // A UBX in slot A and a BasicRX in slot B: only the UBX carries both directions.
    let description = description_of(&["0:A:ubx:0", "0:B:basic_rx:0"], &["0:A:ubx:0"]);
    let id = ResourceId::parse("dev").unwrap();
    let coerce = |pairs: &[(&str, Constraint)]| description.coerce(&id, &request(pairs)).unwrap();

    // While the UBX's transmit channel is in a stream, its receive antenna is RX2.
    let report = coerce(&[("radio.tx.c0.stream", eq_int(0)), ("radio.rx.c0.antenna", eq_str("TX/RX"))]);
    let refusal = rejection(&report, "radio.rx.c0.antenna");
    assert!(refusal.reason.contains("RM-31"), "{}", refusal.reason);
    assert!(refusal.reason.contains("ubx") && refusal.reason.contains("c0"), "{}", refusal.reason);
    assert!(!report.applied.contains_key(&key("radio.rx.c0.antenna")));
    assert!(coerce(&[("radio.tx.c0.stream", eq_int(0)), ("radio.rx.c0.antenna", eq_str("RX2")),]).rejected.is_empty());
    // No transmit channel in a stream: TX/RX is accepted, and a request that names only
    // the membership meets the default RX2.
    assert!(coerce(&[("radio.tx.c0.stream", eq_int(-1)), ("radio.rx.c0.antenna", eq_str("TX/RX")),]).rejected.is_empty());
    assert!(coerce(&[("radio.tx.c0.stream", eq_int(0))]).rejected.is_empty());

    // A different slot is a different board: no constraint.
    let other = description_of(&["0:A:ubx:0"], &["0:B:ubx:0"]);
    let report = other.coerce(&id, &request(&[("radio.tx.c0.stream", eq_int(0)), ("radio.rx.c0.antenna", eq_str("TX/RX"))])).unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);

    // Basic/LF boards carry one direction each: their antennas are unconstrained.
    let mixed = description_of(&["0:B:basic_rx:0"], &["0:B:lf_tx:0"]);
    let report = mixed.coerce(&id, &request(&[("radio.tx.c0.stream", eq_int(0)), ("radio.rx.c0.antenna", eq_str("A"))])).unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);

    // RM-31's judgement of a whole configuration needs no request: a transmit channel in
    // a stream beside a receive channel of the same board on another antenna is
    // inadmissible on its own, and so is the one-key update that lays `TX/RX` over a
    // configuration whose transmit channel already is in a stream.
    let both = configuration(&description, &[("radio.tx.c0.stream", Value::from(0_i64)), ("radio.rx.c0.antenna", Value::from("TX/RX"))]);
    let violations = description.violations(&both);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].0, key("radio.rx.c0.antenna"));
    assert!(violations[0].1.contains("RM-31") && violations[0].1.contains("ubx"), "{}", violations[0].1);
    let held = configuration(&description, &[("radio.tx.c0.stream", Value::from(0_i64))]);
    let mut updated = held.clone();
    updated.insert(key("radio.rx.c0.antenna"), Value::from("TX/RX"));
    assert_eq!(description.violations(&updated), violations);
    // The same configuration with `RX2`, and one whose transmit channel is in no stream,
    // are admissible.
    assert!(description.violations(&configuration(&description, &[("radio.tx.c0.stream", Value::from(0_i64)), ("radio.rx.c0.antenna", Value::from("RX2")),],)).is_empty());
    assert!(description.violations(&held).is_empty());
}

/// RM-6, RM-7, RM-20 (stage 4a): the values the bench decided, for both Providers (D1, D2, D3, D4).
#[test]
fn s4a_x3xx_values_are_the_measured_ones() {
    let timing = x3xx::timing();
    assert_eq!(
        (timing.min_timed_command_lead_ns, timing.startup_latency_ns, timing.overflow_restart_gap_ns, timing.rx_start_lead_ns, timing.tx_in_flight_ns),
        (5_000_000, 2_000_000_000, 140_000_000, 10_000_000, 10_000_000)
    );
    let (one, ten) = (x3xx::performance(1), x3xx::performance(10));
    assert_eq!((one.rx_bytes_per_s, one.tx_bytes_per_s, one.wire_bytes_per_sample), (100_000_000, 100_000_000, 4));
    assert_eq!((ten.rx_bytes_per_s, ten.tx_bytes_per_s, ten.wire_bytes_per_sample), (800_000_000, 800_000_000, 4));
    // The description carries them: the capability tree and the envelope read the same struct.
    let description = description_of(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    assert_eq!(description.timing, timing);
    assert_eq!(description.envelope().performance, ten);
    let tree = description.tree(&ResourceId::parse("dev").unwrap(), MemoryDomainId::local(7));
    let capability = |name: &str| tree.capabilities[&key(name)].clone();
    assert_eq!(capability("radio.timing.min_timed_command_lead_ns"), CapabilityValue::One { value: Scalar::Int(5_000_000) });
    assert_eq!(capability("radio.timing.rx_start_lead_ns"), CapabilityValue::One { value: Scalar::Int(10_000_000) });
    assert_eq!(capability("radio.perf.rx_bytes_per_s"), CapabilityValue::One { value: Scalar::Int(800_000_000) });
    assert_eq!(capability("radio.perf.tx_bytes_per_s"), CapabilityValue::One { value: Scalar::Int(800_000_000) });
}

#[test]
fn rm_32_throughput_cases() {
    // Two 10 GbE links do not raise the limit: one link's bytes per second is the cap.
    let description = description_of(&["0:A:ubx:0", "0:B:ubx:0"], &[]);
    let id = ResourceId::parse("dev").unwrap();
    let coerce = |pairs: &[(&str, Constraint)]| description.coerce(&id, &request(pairs)).unwrap();

    // One channel at 200 Msps is 800 MB/s: exactly the cap of a 10 GbE link.
    let report = coerce(&[("radio.rx.c0.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0))]);
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    // Two channels on the same stream are 1.6 GB/s: refused on the rate key, even
    // though the selector names two links.
    let report = coerce(&[("radio.rx.c0.stream", eq_int(0)), ("radio.rx.c1.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0))]);
    let refusal = rejection(&report, "radio.rx.s0.sample_rate_hz");
    assert!(refusal.reason.starts_with("RM-32: "), "{}", refusal.reason);
    assert!(!report.applied.contains_key(&key("radio.rx.s0.sample_rate_hz")));
    // A 1 GbE link carries 100 MB/s: one channel at 200 Msps is refused.
    let mut slow = description_of(&["0:A:ubx:0", "0:B:ubx:0"], &[]);
    slow.performance.rx_bytes_per_s = 100_000_000;
    let report = slow.coerce(&id, &request(&[("radio.rx.c0.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0))])).unwrap();
    assert!(rejection(&report, "radio.rx.s0.sample_rate_hz").reason.starts_with("RM-32: "));
    // The violation's own key goes first: only s1 holds a channel, and a request that
    // names both rates is refused on s1, not on the lower-numbered s0.
    let report = slow
        .coerce(
            &id,
            &request(&[
                ("radio.rx.c0.stream", eq_int(-1)),
                ("radio.rx.c1.stream", eq_int(1)),
                ("radio.rx.s0.sample_rate_hz", eq_num(20_000_000.0)),
                ("radio.rx.s1.sample_rate_hz", eq_num(200_000_000.0)),
            ]),
        )
        .unwrap();
    assert!(rejection(&report, "radio.rx.s1.sample_rate_hz").reason.starts_with("RM-32: "));
    assert!(report.rejected.iter().all(|refusal| refusal.key != key("radio.rx.s0.sample_rate_hz")));
    // The same link admits 20 Msps on one channel: 80 MB/s.
    assert!(slow.coerce(&id, &request(&[("radio.rx.c0.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(20_000_000.0)),]),).unwrap().rejected.is_empty());
    // A second channel at 20 Msps takes 160 MB/s: refused.
    let report = slow.coerce(&id, &request(&[("radio.rx.c0.stream", eq_int(0)), ("radio.rx.c1.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(20_000_000.0))])).unwrap();
    assert!(report.rejected.iter().any(|r| r.key == key("radio.rx.s0.sample_rate_hz")));

    // The sum over the streams decides, not each stream on its own: two streams of
    // 200 Msps are 1.6 GB/s against the one link the limit is.
    let report =
        coerce(&[("radio.rx.c0.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0)), ("radio.rx.c1.stream", eq_int(1)), ("radio.rx.s1.sample_rate_hz", eq_num(200_000_000.0))]);
    let refusal = rejection(&report, "radio.rx.s0.sample_rate_hz");
    assert!(refusal.reason.starts_with("RM-32: rx needs"), "{}", refusal.reason);
    // Rates of two different streams add up too: the 200 Msps that 800 MB/s at 4 wire bytes a
    // sample carries is taken by 200 alone or by 100 + 100; 200 + 100 and 200 + 50 are over it.
    for second in [100_000_000.0, 50_000_000.0] {
        let report =
            coerce(&[("radio.rx.c0.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0)), ("radio.rx.c1.stream", eq_int(1)), ("radio.rx.s1.sample_rate_hz", eq_num(second))]);
        assert!(rejection(&report, "radio.rx.s0.sample_rate_hz").reason.contains("one link carries 800000000"), "{:?}", report.rejected);
    }
    let report =
        coerce(&[("radio.rx.c0.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(100_000_000.0)), ("radio.rx.c1.stream", eq_int(1)), ("radio.rx.s1.sample_rate_hz", eq_num(100_000_000.0))]);
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    // Two channels of one stream at 100 Msps are the same 800 MB/s.
    let report = coerce(&[("radio.rx.c0.stream", eq_int(0)), ("radio.rx.c1.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(100_000_000.0))]);
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    // The transmit direction is judged the same way.
    let transmitting = description_of(&[], &["0:A:ubx:0", "0:B:ubx:0"]);
    let report = transmitting
        .coerce(
            &id,
            &request(&[
                ("radio.tx.c0.stream", eq_int(0)),
                ("radio.tx.s0.sample_rate_hz", eq_num(200_000_000.0)),
                ("radio.tx.c1.stream", eq_int(1)),
                ("radio.tx.s1.sample_rate_hz", eq_num(200_000_000.0)),
            ]),
        )
        .unwrap();
    assert!(rejection(&report, "radio.tx.s0.sample_rate_hz").reason.starts_with("RM-32: "));

    // RM-32's judgement of a whole configuration needs no request, and names the
    // direction's first stream that holds a channel.
    let over = configuration(
        &description,
        &[
            ("radio.rx.c0.stream", Value::from(0_i64)),
            ("radio.rx.s0.sample_rate_hz", Value::from(num(200_000_000.0))),
            ("radio.rx.c1.stream", Value::from(1_i64)),
            ("radio.rx.s1.sample_rate_hz", Value::from(num(200_000_000.0))),
        ],
    );
    let violations = description.violations(&over);
    assert_eq!(violations.len(), 1, "{violations:?}");
    assert_eq!(violations[0].0, key("radio.rx.s0.sample_rate_hz"));
    assert!(violations[0].1.starts_with("RM-32: rx needs"), "{}", violations[0].1);
    assert!(
        description
            .violations(&configuration(
                &description,
                &[
                    ("radio.rx.c0.stream", Value::from(0_i64)),
                    ("radio.rx.s0.sample_rate_hz", Value::from(num(100_000_000.0))),
                    ("radio.rx.c1.stream", Value::from(1_i64)),
                    ("radio.rx.s1.sample_rate_hz", Value::from(num(100_000_000.0))),
                ],
            ))
            .is_empty()
    );
    // 100 + 100 is exactly the cap; 200 + 50 is 1 GB/s: over it.
    assert_eq!(
        description
            .violations(&configuration(
                &description,
                &[
                    ("radio.rx.c0.stream", Value::from(0_i64)),
                    ("radio.rx.s0.sample_rate_hz", Value::from(num(200_000_000.0))),
                    ("radio.rx.c1.stream", Value::from(1_i64)),
                    ("radio.rx.s1.sample_rate_hz", Value::from(num(50_000_000.0))),
                ],
            ))
            .len(),
        1
    );

    // A change that names only a channel's membership is refused when the configuration
    // it joins is over the link: the rate is not in the request.
    let mut pinched = description_of(&["0:A:ubx:0", "0:B:ubx:0"], &[]);
    pinched.performance.rx_bytes_per_s = 4;
    let report = pinched.coerce(&id, &request(&[("radio.rx.c1.stream", eq_int(0))])).unwrap();
    assert!(rejection(&report, "radio.rx.c1.stream").reason.starts_with("RM-32: "));
    // A rate key comes before a membership key: the request's own rate key is the one
    // refused, though the violation's stream is another.
    let report = pinched.coerce(&id, &request(&[("radio.rx.c1.stream", eq_int(0)), ("radio.rx.s1.sample_rate_hz", eq_num(1_000_000.0))])).unwrap();
    assert!(rejection(&report, "radio.rx.s1.sample_rate_hz").reason.starts_with("RM-32: "));
    assert!(!report.applied.contains_key(&key("radio.rx.s1.sample_rate_hz")));
}

/// RM-32 (stage 4a): four receive channels of 50 MS/s on one stream, and three of 66.67 MS/s (decimation 3), are exactly the 800 MB/s of one
/// 10 GbE link; two transmit channels (the most a board layout has) of 100 MS/s are the same (the Providers share this description; the
/// acceptance test runs two channels on both).
#[test]
fn s4a_many_channels_on_one_stream_fill_one_10gbe_link_and_no_more() {
    let rx = ["0:A:basic_rx:0", "0:A:basic_rx:1", "0:B:basic_rx:0", "0:B:basic_rx:1"];
    let tx = ["0:A:basic_tx:0", "0:B:basic_tx:0"];
    let description = Description::new(&channels::from_selector(&layout_selector(&rx, &tx)).unwrap(), 2_000);
    let id = ResourceId::parse("dev").unwrap();
    let ask = |direction: &str, count: usize, rate: f64| {
        let mut pairs: Vec<(String, Constraint)> = (0..count).map(|c| (format!("radio.{direction}.c{c}.stream"), eq_int(0))).collect();
        pairs.push((format!("radio.{direction}.s0.sample_rate_hz"), eq_num(rate)));
        let pairs: Vec<(&str, Constraint)> = pairs.iter().map(|(name, constraint)| (name.as_str(), constraint.clone())).collect();
        description.coerce(&id, &request(&pairs)).unwrap().rejected
    };
    assert!(ask("rx", 4, 50_000_000.0).is_empty(), "4 x 50 MS/s");
    assert!(ask("rx", 3, 200e6 / 3.0).is_empty(), "3 x 66.67 MS/s");
    assert!(!ask("rx", 4, 200e6 / 3.0).is_empty(), "4 x 66.67 MS/s is over");
    assert!(ask("tx", 2, 100_000_000.0).is_empty(), "2 x 100 MS/s");
    assert!(!ask("tx", 2, 200_000_000.0).is_empty(), "2 x 200 MS/s is over");
}

/// RM-33's check over one fragment's configuration.
fn check(values: &[(String, Value)], envelope: JsonValue) -> Vec<Violation> {
    let effective = BTreeMap::from([(ident("radio"), values.iter().map(|(name, value)| (key(name), value.clone())).collect())]);
    let mut checks = AdmissionCheckRegistry::new();
    checks.register(Arc::new(RfEnvelopeCheck));
    checks.run(&BTreeMap::from([(Namespace::parse("radio.rf_envelope").unwrap(), envelope)]), &effective, &BTreeMap::new(), CheckStage::Validate)
}

fn setting(direction: &str, number: u32, leaf: &str, value: Value) -> (String, Value) {
    (keys::channel(direction, number, leaf), value)
}

fn violation_keys(violations: &[Violation]) -> Vec<&str> {
    violations.iter().map(|violation| violation.key.as_ref().unwrap().as_str()).collect()
}

#[test]
fn rm_33_rm_19_per_channel_cases() {
    let envelope = json!({
        "allowed_bands": [{"lo_hz": 2_400_000_000.0, "hi_hz": 2_500_000_000.0}],
        "max_gain_db": 20.0,
        "tx_enabled": [true, false],
        "antenna_ports": ["TX/RX", "RX2", "A", "AB"]
    });

    // `tx_enabled`'s index is the logical transmit channel: c1 in a stream alone is
    // channel 1, which `[true, false]` disables, even though it is its stream's first
    // channel.
    let values = vec![
        setting("tx", 0, "frequency_hz", Value::from(num(2_600_000_000.0))),
        setting("tx", 0, "gain_db", Value::from(num(10.0))),
        setting("tx", 0, "antenna", Value::from("TX/RX")),
        setting("tx", 0, "stream", Value::from(-1_i64)),
        setting("tx", 1, "frequency_hz", Value::from(num(2_450_000_000.0))),
        setting("tx", 1, "gain_db", Value::from(num(10.0))),
        setting("tx", 1, "antenna", Value::from("TX/RX")),
        setting("tx", 1, "stream", Value::from(0_i64)),
    ];
    let violations = check(&values, envelope.clone());
    assert_eq!(violation_keys(&violations), ["radio.tx.c1.stream"], "{violations:?}");
    assert_eq!(violations[0].reason, "RM-19: radio: transmit channel c1 is not enabled (its stream is 0)");
    // `[false, true]` enables c1 and says nothing about the idle c0.
    let mut enabled = envelope.clone();
    enabled["tx_enabled"] = json!([false, true]);
    assert!(check(&values, enabled).is_empty());

    // Every channel in a stream is judged on its own frequency, gain and antenna.
    let violations = check(
        &[
            setting("tx", 0, "frequency_hz", Value::from(num(2_600_000_000.0))),
            setting("tx", 0, "gain_db", Value::from(num(25.0))),
            setting("tx", 0, "antenna", Value::from("J1")),
            setting("tx", 0, "stream", Value::from(0_i64)),
        ],
        envelope.clone(),
    );
    assert_eq!(violation_keys(&violations), ["radio.tx.c0.frequency_hz", "radio.tx.c0.gain_db", "radio.tx.c0.antenna"], "{violations:?}");
    assert!(violations[0].reason.starts_with("RM-19: radio: "));

    // A channel in no stream is not judged.
    let violations = check(&[setting("tx", 0, "frequency_hz", Value::from(num(2_600_000_000.0))), setting("tx", 0, "stream", Value::from(-1_i64))], envelope.clone());
    assert!(violations.is_empty(), "{violations:?}");

    // Receive antennas are judged per channel, only while the channel is in a stream.
    let mut rx = vec![
        setting("rx", 0, "antenna", Value::from("RX2")),
        setting("rx", 0, "stream", Value::from(0_i64)),
        setting("rx", 1, "antenna", Value::from("J1")),
        setting("rx", 1, "stream", Value::from(0_i64)),
    ];
    let violations = check(&rx, envelope.clone());
    assert_eq!(violation_keys(&violations), ["radio.rx.c1.antenna"], "{violations:?}");
    rx[3].1 = Value::from(-1_i64);
    assert!(check(&rx, envelope.clone()).is_empty());

    // A channel value of another kind is its own violation.
    let violations = check(
        &[setting("tx", 0, "frequency_hz", Value::from("2.45 GHz")), setting("tx", 0, "stream", Value::from(0_i64))],
        json!({"allowed_bands": [{"lo_hz": 2_400_000_000.0, "hi_hz": 2_500_000_000.0}]}),
    );
    assert_eq!(violation_keys(&violations), ["radio.tx.c0.frequency_hz"]);
}

#[test]
fn rm_8_a_transmit_rate_below_one_msps_is_rejected_on_x3xx() {
    let description = owner_description();
    let id = ResourceId::parse("dev").unwrap();
    let coerce = |pairs: &[(&str, Constraint)]| description.coerce(&id, &request(pairs)).unwrap();
    let tx = "radio.tx.s0.sample_rate_hz";
    // 0.5 MS/s (N = 400) is on the device grid but outside the transmit grid: rejected, never coerced to 1 MS/s.
    let report = coerce(&[(tx, eq_num(500_000.0))]);
    assert!(rejection(&report, tx).reason.starts_with("RM-8: 500000 is outside 1000000..200000000"), "{}", rejection(&report, tx).reason);
    assert!(!report.applied.contains_key(&key(tx)) && report.coercions.is_empty());
    // A value just below the minimum is outside it too; 1 MS/s (N = 200) and 200 MS/s (N = 1) are applied exactly.
    assert!(coerce(&[(tx, eq_num(999_999.0))]).applied.is_empty());
    for exact in [1_000_000.0, 200_000_000.0] {
        let report = coerce(&[(tx, eq_num(exact))]);
        assert_eq!(value_of(&report, tx), Value::from(num(exact)));
        assert!(report.coercions.is_empty());
    }
    // Inside the range an off-grid value still coerces to the nearest grid value (RM-8).
    let report = coerce(&[(tx, eq_num(1_000_001.0))]);
    assert_eq!(value_of(&report, tx), Value::from(num(1_000_000.0)));
    assert_eq!(report.coercions.len(), 1);
    // A range takes the one grid value within it (the grid starts at 1 MS/s); a range below the grid is rejected.
    let report = coerce(&[(tx, Constraint::Range { min: Some(num(300_000.0)), max: Some(num(1_000_000.0)) })]);
    assert_eq!(value_of(&report, tx), Value::from(num(1_000_000.0)));
    assert!(report.coercions.is_empty());
    let report = coerce(&[(tx, Constraint::Range { min: None, max: Some(num(500_000.0)) })]);
    assert!(rejection(&report, tx).reason.starts_with("RM-8: no grid value satisfies"));
    // Receive keeps the whole device grid.
    let rx = "radio.rx.s0.sample_rate_hz";
    let report = coerce(&[(rx, eq_num(500_000.0))]);
    assert_eq!(value_of(&report, rx), Value::from(num(500_000.0)));
    assert!(report.coercions.is_empty());
    // `ideal` is unchanged: every integer hertz, transmit included.
    let ideal = Description::new(&Layout::Ideal { rx: 1, tx: 1 }, 2_000);
    let report = ideal.coerce(&id, &request(&[(tx, eq_num(500_000.0))])).unwrap();
    assert_eq!(value_of(&report, tx), Value::from(num(500_000.0)));
}

#[test]
fn rm_04_a_layout_s_counts_are_the_description_s_channels_in_each_direction() {
    // The server checks an `initial` against `Layout::counts` before a device opens; the Provider declares its streams from the Description built of the same layout.
    let owner = owner_layout();
    assert_eq!(owner.counts(), (3, 2));
    let description = Description::new(&owner, 2_000);
    assert_eq!((description.rx.len(), description.tx.len()), owner.counts());
    let ideal = Layout::Ideal { rx: 2, tx: 5 };
    assert_eq!(ideal.counts(), (2, 5));
    let description = Description::new(&ideal, 2_000);
    assert_eq!((description.rx.len(), description.tx.len()), ideal.counts());
}

#[test]
fn n74_s2_the_tree_declares_both_views() {
    // RM-2, RM-29: every receive stream has two ports in order, `rx<k>` (cf32) then `rx<k>_sc16` (sc16), all outbound; a layout with no receive stream has none; no stream child has a port.
    let layout = channels::ideal_from_selector(&selector(&[("rx", Value::from(3_i64)), ("tx", Value::from(1_i64))])).unwrap();
    let tree = Description::new(&layout, 2_000).tree(&ResourceId::parse("dev").unwrap(), MemoryDomainId::local(7));
    let ports: Vec<(&str, &str)> = tree.ports.iter().map(|port| (port.name.as_str(), port.contract.as_str())).collect();
    assert_eq!(
        ports,
        [
            ("rx0", "ezsdr.stream.cf32"),
            ("rx0_sc16", "ezsdr.stream.sc16"),
            ("rx1", "ezsdr.stream.cf32"),
            ("rx1_sc16", "ezsdr.stream.sc16"),
            ("rx2", "ezsdr.stream.cf32"),
            ("rx2_sc16", "ezsdr.stream.sc16"),
        ]
    );
    assert!(tree.ports.iter().all(|port| port.direction == ezsdr_kernel::contract::PortDirection::Out));
    assert!(tree.children.iter().all(|child| child.ports.is_empty()));
    let transmit_only = channels::ideal_from_selector(&selector(&[("rx", Value::from(0_i64)), ("tx", Value::from(2_i64))])).unwrap();
    assert!(Description::new(&transmit_only, 2_000).tree(&ResourceId::parse("dev").unwrap(), MemoryDomainId::local(7)).ports.is_empty());
}

#[test]
fn n74_s2_rx_port_names_map_to_stream_and_view() {
    // RM-2: a port name is exactly `rx<k>` or `rx<k>_sc16` with `k` canonical decimal and below the stream count; anything else is no view, and `rx_port` is its inverse.
    use channels::{RxView, rx_port, rx_view_of};
    assert_eq!(rx_view_of("rx2_sc16", 3), Some((2, RxView::Sc16)));
    assert_eq!(rx_view_of("rx2", 3), Some((2, RxView::Cf32)));
    assert_eq!(rx_view_of("rx0", 1), Some((0, RxView::Cf32)));
    for name in ["rx3", "rx3_sc16", "rx01", "rx01_sc16", "rx_sc16", "rx", "rx0_", "rx0_sc8", "rx0_SC16", "rx0_sc16x", "rx0_sc16_sc16", "rx+0", "rx 0", "RX0", "", "tx", "tx0", "rx-1"] {
        assert_eq!(rx_view_of(name, 3), None, "`{name}`");
    }
    assert_eq!(rx_view_of("rx1", 10), Some((1, RxView::Cf32)), "`rx1` is not `rx10`");
    assert_eq!(rx_view_of("rx10", 10), None);
    assert_eq!(rx_view_of("rx10", 11), Some((10, RxView::Cf32)));
    for k in 0..=12 {
        assert_eq!(rx_view_of(&rx_port(k, RxView::Cf32), 13), Some((k, RxView::Cf32)));
        assert_eq!(rx_view_of(&rx_port(k, RxView::Sc16), 13), Some((k, RxView::Sc16)));
        assert_eq!(rx_port(k, RxView::Sc16), format!("rx{k}_sc16"));
        assert_eq!(rx_view_of(&rx_port(k, RxView::Sc16), k), None, "k must be below the count");
    }
}

#[test]
fn n74_s2_each_view_has_its_contract_and_bytes_per_sample() {
    // RM-2, SC-4: the cf32 view is 8 B per sample and the sc16 view 4 B; both Providers size their pools and blocks from these two numbers, and the capture Sink reads a view at its contract's stride, so
    // a wrong number here shows in no file: only in the byte length of a block (which the Providers' tests bound from below).
    use channels::RxView;
    assert_eq!((RxView::Cf32.contract().as_str(), RxView::Cf32.bytes_per_sample()), ("ezsdr.stream.cf32", 8));
    assert_eq!((RxView::Sc16.contract().as_str(), RxView::Sc16.bytes_per_sample()), ("ezsdr.stream.sc16", 4));
}

// ---- 8c-1b: the Replay radio's description (RM-28, RM-29, RM-32, RM-40) ----

fn replay_on() -> (&'static str, Value) {
    ("tx_replay", Value::Scalar(Scalar::Bool(true)))
}

fn rx_replay_on() -> (&'static str, Value) {
    ("rx_replay", Value::Scalar(Scalar::Bool(true)))
}

/// One timekeeper's description with `tx_replay` on (10 GbE) or as given.
fn replay_description(rx: &[&str], tx: &[&str], shared: &[(&str, Value)]) -> Description {
    let mut all = vec![replay_on(), ("link_gbps", ints(&[10]))];
    all.extend(shared.iter().cloned());
    Description::new(&channels::from_selector(&many(rx, tx, &all)).unwrap(), 2_000)
}

fn capability_int(description: &Description, name: &str) -> Option<i64> {
    let tree = description.tree(&ResourceId::parse("dev").unwrap(), MemoryDomainId::local(7));
    match tree.capabilities.get(&key(name))? {
        CapabilityValue::One { value: Scalar::Int(value) } => Some(*value),
        other => panic!("{name}: {other:?}"),
    }
}

const REPLAY_KEYS: [&str; 5] = ["radio.perf.tx_upload_bytes_per_s", "radio.perf.tx_upload_fixed_ns", "radio.perf.tx_prepare_ns", "radio.timing.tx_stop_held_samples", "radio.timing.tx_issue_lead_ns"];

#[test]
fn rm_28_the_replay_selector_key() {
    let layout = |extra: &[(&str, Value)]| channels::from_selector(&many(&["0:A:ubx:0"], &["0:A:ubx:0"], extra));
    let replay = |layout: Layout| match layout {
        Layout::X3xx { replay, .. } => replay,
        other => panic!("{other:?}"),
    };
    assert!(!replay(layout(&[]).unwrap()), "absent is off");
    assert!(!replay(layout(&[("tx_replay", Value::Scalar(Scalar::Bool(false)))]).unwrap()));
    assert!(replay(layout(&[replay_on()]).unwrap()));
    // A non-Bool is refused naming the key; a list is not per timekeeper (the key is radio-wide).
    for bad in [Value::from("yes"), Value::from(1_i64), Value::List(vec![Scalar::Bool(true)])] {
        let refusal = layout(&[("tx_replay", bad.clone())]).unwrap_err();
        assert!(refusal.contains("`tx_replay`") && refusal.contains("Bool"), "{bad:?}: {refusal}");
    }
    let two = many(&["0:A:ubx:0", "1:A:ubx:0"], &["0:A:ubx:0", "1:A:ubx:0"], &[replay_on()]);
    assert!(replay(channels::from_selector_with(&two, 2).unwrap()));
}

#[test]
fn rm_29_a_replay_description_declares_its_share_and_values() {
    // One transmit channel: the whole share, 268_427_264 samples; its alignment is a DRAM word, 2.
    let one = replay_description(&["0:A:ubx:0"], &["0:A:ubx:0"], &[]);
    assert_eq!((one.repeat_max_samples, one.repeat_align_samples), (268_427_264, 2));
    assert_eq!(one.replay, Some(x3xx::replay_terms(10)));
    for (name, value) in REPLAY_KEYS.iter().zip([380_000_000, 10_000_000, 2_000_000, 74_752, 5_000_000]) {
        assert_eq!(capability_int(&one, name), Some(value), "{name}");
    }
    assert_eq!(capability_int(&one, "radio.tx.repeat_max_samples"), Some(268_427_264));
    assert_eq!(capability_int(&one, "radio.tx.repeat_align_samples"), Some(2));
    // The envelope carries the same five values, written by the key's field name (O2).
    let envelope = serde_json::to_value(one.envelope()).unwrap();
    assert_eq!(
        envelope["replay"],
        json!({"tx": {"tx_upload_bytes_per_s": 380_000_000, "tx_upload_fixed_ns": 10_000_000, "tx_stop_held_samples": 74_752, "tx_issue_lead_ns": 5_000_000, "tx_prepare_ns": 2_000_000}})
    );
    assert_eq!(one.timing, x3xx::timing(), "the five timing values and the performance are the host's");
    assert_eq!(one.performance, x3xx::performance(10));
    // Two transmit channels split the memory: 134_213_632 each.
    let two = replay_description(&["0:A:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"], &[]);
    assert_eq!(two.repeat_max_samples, 134_213_632);
    // Two timekeepers with one and two transmit channels: the minimum, one radio.
    let mixed = Description::new(&channels::from_selector_with(&many(&[], &["0:A:ubx:0", "1:A:ubx:0", "1:B:ubx:0"], &[replay_on()]), 2).unwrap(), 2_000);
    assert_eq!(mixed.repeat_max_samples, 134_213_632);
    // 1 GbE: the slower link's terms.
    let slow = replay_description(&["0:A:ubx:0"], &["0:A:ubx:0"], &[("link_gbps", ints(&[1]))]);
    assert_eq!(slow.replay, Some(x3xx::replay_terms(1)));
    assert_eq!(capability_int(&slow, "radio.perf.tx_upload_bytes_per_s"), Some(95_000_000));
    assert_eq!(capability_int(&slow, "radio.perf.tx_upload_fixed_ns"), Some(15_000_000));
    assert_eq!(capability_int(&slow, "radio.perf.tx_prepare_ns"), Some(2_000_000));

    // A host radio (replay off): 4_294_967_295 / 1 and none of the five keys, and its envelope has no `replay` member.
    let host = description_of(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    assert_eq!((host.repeat_max_samples, host.repeat_align_samples), (4_294_967_295, 1));
    assert_eq!(host.replay, None);
    for name in REPLAY_KEYS {
        assert_eq!(capability_int(&host, name), None, "{name}");
    }
    assert!(serde_json::to_value(host.envelope()).unwrap().get("replay").is_none());
    // `ideal` is unchanged.
    let ideal = Description::new(&Layout::Ideal { rx: 1, tx: 1 }, 2_000);
    assert_eq!((ideal.repeat_max_samples, ideal.repeat_align_samples, ideal.replay), (4_294_967_295, 1, None));
}

#[test]
fn rm_29_zero_tx_layouts() {
    let host = description_of(&["0:A:ubx:0"], &[]);
    // `tx_replay: true` with no transmit channel: no share, no keys, no refusal, a host radio's values.
    let rx_only = replay_description(&["0:A:ubx:0"], &[], &[]);
    assert_eq!(rx_only.replay, None);
    assert_eq!((rx_only.repeat_max_samples, rx_only.repeat_align_samples), (4_294_967_295, 1));
    for name in REPLAY_KEYS {
        assert_eq!(capability_int(&rx_only, name), None, "{name}");
    }
    assert_eq!(rx_only, host);
    // Two devices, transmit on one only: that device's share (one channel: 268_427_264; two: 134_213_632).
    let over_two = |rx: &[&str], tx: &[&str]| Description::new(&channels::from_selector_with(&many(rx, tx, &[replay_on()]), 2).unwrap(), 2_000);
    let one_side = over_two(&["0:A:ubx:0", "1:A:ubx:0"], &["1:A:ubx:0"]);
    assert_eq!((one_side.repeat_max_samples, one_side.replay.is_some()), (268_427_264, true));
    assert_eq!(over_two(&["0:A:ubx:0", "1:A:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]).repeat_max_samples, 134_213_632);
    // Two devices, transmit on neither: as RX-only.
    let neither = over_two(&["0:A:ubx:0", "1:A:ubx:0"], &[]);
    assert_eq!((neither.replay, neither.repeat_max_samples, neither.repeat_align_samples), (None, 4_294_967_295, 1));
}

#[test]
fn rm_32_a_replay_radios_transmit_is_not_counted_and_its_receive_is() {
    let id = ResourceId::parse("dev").unwrap();
    let both = ["0:A:ubx:0", "0:B:ubx:0"];
    let two_at_200 =
        [("radio.tx.c0.stream", eq_int(0)), ("radio.tx.c1.stream", eq_int(1)), ("radio.tx.s0.sample_rate_hz", eq_num(200_000_000.0)), ("radio.tx.s1.sample_rate_hz", eq_num(200_000_000.0))];
    let pairs = |p: &[(&str, Constraint)]| request(p);
    // Replay: two transmit streams at 200 MS/s are 1.6 GB/s and are admitted; the same host radio refuses them.
    let replay = replay_description(&both, &both, &[]);
    assert!(replay.coerce(&id, &pairs(&two_at_200)).unwrap().rejected.is_empty());
    let host = description_of(&both, &both);
    let report = host.coerce(&id, &pairs(&two_at_200)).unwrap();
    assert!(report.rejected.iter().any(|r| r.reason.starts_with("RM-32: ")), "{:?}", report.rejected);
    // Receive is still counted on a Replay radio: two receive streams at 200 MS/s are refused.
    let two_rx = [("radio.rx.c0.stream", eq_int(0)), ("radio.rx.c1.stream", eq_int(1)), ("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0)), ("radio.rx.s1.sample_rate_hz", eq_num(200_000_000.0))];
    for description in [&replay, &host] {
        assert!(description.coerce(&id, &pairs(&two_rx)).unwrap().rejected.iter().any(|r| r.reason.starts_with("RM-32: ")));
    }
    // 1 GbE Replay: transmit 2 x 200 MS/s admitted; receive over 25 MS/s refused (100 MB/s / 4 B).
    let slow = replay_description(&both, &both, &[("link_gbps", ints(&[1]))]);
    assert!(slow.coerce(&id, &pairs(&two_at_200)).unwrap().rejected.is_empty());
    let rx_at = |rate: f64| pairs(&[("radio.rx.c0.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(rate))]);
    assert!(slow.coerce(&id, &rx_at(25_000_000.0)).unwrap().rejected.is_empty());
    assert!(!slow.coerce(&id, &rx_at(50_000_000.0)).unwrap().rejected.is_empty());
}

#[test]
fn rm_28_rx_replay_is_a_radio_wide_bool() {
    let layout = |extra: &[(&str, Value)]| channels::from_selector(&many(&["0:A:ubx:0"], &["0:A:ubx:0"], extra));
    let flag = |layout: Layout| match layout {
        Layout::X3xx { rx_replay, .. } => rx_replay,
        other => panic!("{other:?}"),
    };
    assert!(!flag(layout(&[]).unwrap()), "absent is off");
    assert!(!flag(layout(&[("rx_replay", Value::Scalar(Scalar::Bool(false)))]).unwrap()));
    assert!(flag(layout(&[("rx_replay", Value::Scalar(Scalar::Bool(true)))]).unwrap()));
    // A non-Bool is refused naming the key; a list is not per timekeeper (the key is radio-wide).
    for bad in [Value::from(1_i64), Value::from("yes"), Value::List(vec![Scalar::Bool(true)])] {
        let refusal = layout(&[("rx_replay", bad.clone())]).unwrap_err();
        assert_eq!(refusal, "the layout's `rx_replay` must be a Bool", "{bad:?}");
    }
    let two = many(&["0:A:ubx:0", "1:A:ubx:0"], &["0:A:ubx:0", "1:A:ubx:0"], &[("rx_replay", Value::Scalar(Scalar::Bool(true)))]);
    assert!(flag(channels::from_selector_with(&two, 2).unwrap()));
}

#[test]
fn rm_40_receive_ports_count_against_the_replay_block() {
    let build = |rx: &[&str], tx: &[&str], devices: usize| {
        let shared = [replay_on(), rx_replay_on()];
        channels::from_selector_with(&many(rx, tx, &shared), devices).map(|_| ())
    };
    // One device with more than two counted channels needs more Replay ports than the block has.
    assert_eq!(build(&["0:A:basic_rx:0"], &["0:A:basic_tx:0", "0:B:basic_tx:0"], 1).unwrap_err(), "RM-40: device 0 needs 3 Replay ports (2 transmit, 1 receive channel); its Replay block has 2");
    assert_eq!(build(&["0:A:basic_rx:0", "0:B:basic_rx:0"], &["0:A:basic_tx:0"], 1).unwrap_err(), "RM-40: device 0 needs 3 Replay ports (1 transmit, 2 receive channels); its Replay block has 2");
    assert_eq!(build(&["0:A:ubx:0", "0:B:basic_rx:0", "0:B:basic_rx:1"], &[], 1).unwrap_err(), "RM-40: device 0 needs 3 Replay ports (0 transmit, 3 receive channels); its Replay block has 2");
    // Two channels fit: one of each, two receive, or two transmit.
    assert!(build(&["0:B:basic_rx:0"], &["0:A:basic_tx:0"], 1).is_ok());
    assert!(build(&["0:A:basic_rx:0", "0:B:basic_rx:0"], &[], 1).is_ok());
    assert!(build(&[], &["0:A:basic_tx:0", "0:B:basic_tx:0"], 1).is_ok());
    // Two devices, two transmit on device 0 and two receive on device 1: each has its own two ports.
    assert!(build(&["1:A:basic_rx:0", "1:B:basic_rx:0"], &["0:A:basic_tx:0", "0:B:basic_tx:0"], 2).is_ok());
}

#[test]
fn rm_40_the_receive_share_shrinks_the_transmit_share() {
    let build = |rx: &[&str], tx: &[&str], shared: &[(&str, Value)], devices: usize| Description::new(&channels::from_selector_with(&many(rx, tx, shared), devices).unwrap(), 2_000);
    let both = [replay_on(), rx_replay_on()];
    // One device with one transmit and one receive channel: both shares are 134 213 632 samples.
    let one = build(&["0:A:ubx:0"], &["0:A:ubx:0"], &both, 1);
    assert_eq!(one.repeat_max_samples, 134_213_632);
    assert_eq!(capability_int(&one, "radio.rx.record_max_samples"), Some(134_213_632));
    // Receive only, one channel: the whole share, 268 427 264, and the host's repeat limits.
    let rx_one = build(&["0:A:ubx:0"], &[], &[rx_replay_on()], 1);
    assert_eq!(capability_int(&rx_one, "radio.rx.record_max_samples"), Some(268_427_264));
    assert_eq!((rx_one.repeat_max_samples, rx_one.repeat_align_samples), (4_294_967_295, 1));
    // Two receive channels on one device: 134 213 632 each.
    let rx_two = build(&["0:A:ubx:0", "0:B:ubx:0"], &[], &[rx_replay_on()], 1);
    assert_eq!(capability_int(&rx_two, "radio.rx.record_max_samples"), Some(134_213_632));
    // Two devices, transmit on device 0 and receive on device 1: the transmit share does not shrink.
    let apart = build(&["1:A:ubx:0"], &["0:A:ubx:0"], &both, 2);
    assert_eq!(apart.repeat_max_samples, 268_427_264);
    assert_eq!(capability_int(&apart, "radio.rx.record_max_samples"), Some(268_427_264));
}

#[test]
fn rm_29_receive_replay_capabilities_only_on_a_receive_replay_radio() {
    let build = |rx: &[&str], tx: &[&str], shared: &[(&str, Value)]| {
        let mut all = vec![("link_gbps", ints(&[10]))];
        all.extend(shared.iter().cloned());
        Description::new(&channels::from_selector(&many(rx, tx, &all)).unwrap(), 2_000)
    };
    let rx_keys = ["radio.rx.record_max_samples", "radio.rx.record_align_samples", "radio.perf.rx_readout_bytes_per_s", "radio.perf.rx_readout_fixed_ns"];
    // A receive Replay radio with a receive channel declares the four receive keys and not the five transmit ones.
    let receive = build(&["0:A:ubx:0"], &[], &[rx_replay_on()]);
    for name in rx_keys {
        assert!(capability_int(&receive, name).is_some(), "{name}");
    }
    assert_eq!(capability_int(&receive, "radio.rx.record_align_samples"), Some(2));
    for name in REPLAY_KEYS {
        assert_eq!(capability_int(&receive, name), None, "{name}");
    }
    // Transmit Replay alone keeps its five keys and declares none of the receive ones.
    let transmit = replay_description(&["0:A:ubx:0"], &["0:A:ubx:0"], &[]);
    for name in rx_keys {
        assert_eq!(capability_int(&transmit, name), None, "{name}");
    }
    for name in REPLAY_KEYS {
        assert!(capability_int(&transmit, name).is_some(), "{name}");
    }
    // A host radio declares none of the nine.
    let host = description_of(&["0:A:ubx:0"], &["0:A:ubx:0"]);
    for name in rx_keys.iter().chain(REPLAY_KEYS.iter()) {
        assert_eq!(capability_int(&host, name), None, "{name}");
    }
    // `rx_replay: true` with no receive channel: no terms and no receive keys.
    let no_rx = build(&[], &["0:A:ubx:0"], &[rx_replay_on()]);
    for name in rx_keys {
        assert_eq!(capability_int(&no_rx, name), None, "{name}");
    }
    // Both directions on one device: all nine keys.
    let both = build(&["0:A:ubx:0"], &["0:A:ubx:0"], &[replay_on(), rx_replay_on()]);
    for name in rx_keys.iter().chain(REPLAY_KEYS.iter()) {
        assert!(capability_int(&both, name).is_some(), "{name}");
    }
}

#[test]
fn rm_32_receive_replay_is_outside_the_link_sum() {
    let id = ResourceId::parse("dev").unwrap();
    let build = |rx: &[&str], tx: &[&str], shared: &[(&str, Value)]| Description::new(&channels::from_selector(&many(rx, tx, shared)).unwrap(), 2_000);
    let two_rx = [("radio.rx.c0.stream", eq_int(0)), ("radio.rx.c1.stream", eq_int(1)), ("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0)), ("radio.rx.s1.sample_rate_hz", eq_num(200_000_000.0))];
    // 1 GbE, two channels at 200 MS/s: a receive Replay radio admits it; the host radio refuses it.
    let receive = build(&["0:A:ubx:0", "0:B:ubx:0"], &[], &[rx_replay_on(), ("link_gbps", ints(&[1]))]);
    let report = receive.coerce(&id, &request(&two_rx)).unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    let host = build(&["0:A:ubx:0", "0:B:ubx:0"], &[], &[("link_gbps", ints(&[1]))]);
    let report = host.coerce(&id, &request(&two_rx)).unwrap();
    assert!(report.rejected.iter().any(|rejection| rejection.reason.starts_with("RM-32: ")), "{:?}", report.rejected);
    // Receive Replay only: the transmit direction is still summed, so 1 GbE refuses a transmit over 25 MS/s.
    let rx_only = build(&["0:A:ubx:0"], &["0:A:ubx:0"], &[rx_replay_on(), ("link_gbps", ints(&[1]))]);
    let tx_at = |rate: f64| request(&[("radio.tx.c0.stream", eq_int(0)), ("radio.tx.s0.sample_rate_hz", eq_num(rate))]);
    let report = rx_only.coerce(&id, &tx_at(25_000_000.0)).unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    let report = rx_only.coerce(&id, &tx_at(50_000_000.0)).unwrap();
    assert!(report.rejected.iter().any(|rejection| rejection.reason.starts_with("RM-32: ")), "{:?}", report.rejected);
    // Both directions Replay, 1 GbE, two receive and two transmit streams at 200 MS/s on two devices: neither direction is summed.
    let shared = [replay_on(), rx_replay_on(), ("link_gbps", ints(&[1, 1]))];
    let both = Description::new(&channels::from_selector_with(&many(&["0:A:ubx:0", "1:A:ubx:0"], &["0:B:ubx:0", "1:B:ubx:0"], &shared), 2).unwrap(), 2_000);
    let pairs = [
        ("radio.rx.c0.stream", eq_int(0)),
        ("radio.rx.c1.stream", eq_int(1)),
        ("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0)),
        ("radio.rx.s1.sample_rate_hz", eq_num(200_000_000.0)),
        ("radio.tx.c0.stream", eq_int(0)),
        ("radio.tx.c1.stream", eq_int(1)),
        ("radio.tx.s0.sample_rate_hz", eq_num(200_000_000.0)),
        ("radio.tx.s1.sample_rate_hz", eq_num(200_000_000.0)),
    ];
    let report = both.coerce(&id, &request(&pairs)).unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
}

#[test]
fn rm40_the_readout_chunk_is_the_link_s_and_only_on_a_radio_that_receives_through_replay() {
    let chunk = |shared: &[(&str, Value)]| {
        let mut selector = layout_selector(&["0:A:ubx:0"], &["0:A:ubx:0"]);
        selector.extend(shared.iter().map(|(name, value)| (ident(name), value.clone())));
        Description::new(&channels::from_selector(&selector).unwrap(), 2_000).rx_readout_chunk_samples
    };
    let on = |name| (name, Value::Scalar(Scalar::Bool(true)));
    assert_eq!(chunk(&[on("rx_replay"), ("link_gbps", ints(&[1]))]), 65_536);
    assert_eq!(chunk(&[on("rx_replay")]), 262_144);
    assert_eq!(chunk(&[]), 0, "a host radio");
    assert_eq!(chunk(&[on("tx_replay")]), 0, "a transmit-only Replay");
}

#[test]
fn rm_30_the_configuration_keys_are_the_four_channel_settings_and_the_stream_rate() {
    for name in ["radio.rx.c0.frequency_hz", "radio.tx.c1.gain_db", "radio.rx.c0.antenna", "radio.tx.c0.stream", "radio.rx.s0.sample_rate_hz"] {
        assert!(channels::is_configuration(&key(name)), "{name}");
    }
    for name in ["radio.rx.c0.frequency_step_hz", "radio.tx.c0.gain_step_db", "radio.rx.c0.phase_behavior_on_retune", "radio.tx.c0.path_delay_samples", "radio.full_duplex"] {
        assert!(!channels::is_configuration(&key(name)), "{name}");
    }
}

#[test]
fn rm_30_a_stream_s_channels_are_those_whose_stream_is_its_number() {
    let description = owner_description();
    let configuration = configuration(&description, &[("radio.rx.c0.stream", Value::from(1_i64)), ("radio.rx.c2.stream", Value::from(1_i64))]);
    let none = description.stream_channels(&configuration, true, 0);
    let two = description.stream_channels(&configuration, true, 1);
    assert_eq!([0, 1, 2].map(|c| none.contains(c)), [false; 3]);
    assert_eq!([0, 1, 2].map(|c| two.contains(c)), [true, false, true]);
    assert!([0, 1].iter().all(|&stream| description.stream_channels(&std::collections::BTreeMap::new(), true, stream).is_empty()), "a channel with no `stream` value is in none");
}

#[test]
fn rm_08_a_channel_s_stream_is_selected_by_every_constraint() {
    // Three receive channels: `stream` is an integer in -1..=2 (RM-30).
    let description = owner_description();
    let id = ResourceId::parse("dev").unwrap();
    let int = |value: i64| Scalar::from(value);
    let range = |min: Option<i64>, max: Option<i64>| Constraint::Range { min: min.map(int), max: max.map(int) };
    let set = |values: &[i64]| Constraint::Set { values: values.iter().copied().map(int).collect() };
    let nearest = |value: i64, min: Option<i64>, max: Option<i64>| Constraint::Nearest { value: int(value), min: min.map(int), max: max.map(int) };
    for (constraint, want) in [
        (nearest(2, None, None), Some(2)),
        (nearest(0, Some(1), None), Some(1)),
        (nearest(2, None, Some(0)), Some(0)),
        (nearest(3, None, None), None),
        (nearest(-2, None, None), None),
        (nearest(0, Some(3), None), None),
        (range(None, Some(-1)), Some(-1)),
        (range(None, Some(2)), None),
        (range(Some(0), Some(2)), None),
        (range(Some(2), Some(2)), Some(2)),
        (range(Some(2), None), Some(2)),
        (range(Some(1), None), None),
        (range(Some(2), Some(1)), None),
        (range(Some(3), None), None),
        (range(None, Some(-2)), None),
        (set(&[0]), Some(0)),
        (set(&[-1]), Some(-1)),
        (set(&[5, 1]), Some(1)),
        (set(&[-2, 0]), Some(0)),
        (set(&[3, -2]), None),
    ] {
        let report = description.coerce(&id, &request(&[("radio.rx.c0.stream", constraint.clone())])).unwrap();
        match want {
            Some(want) => assert_eq!(value_of(&report, "radio.rx.c0.stream"), Value::from(want), "{constraint}"),
            None => assert!(rejection(&report, "radio.rx.c0.stream").reason.starts_with("RM-8: "), "{constraint}: {report:?}"),
        }
    }
}

#[test]
fn rm_32_a_rate_held_as_an_integer_is_counted() {
    let description = description_of(&["0:A:ubx:0", "0:B:ubx:0"], &[]);
    let over = configuration(&description, &[("radio.rx.c0.stream", Value::from(0_i64)), ("radio.rx.c1.stream", Value::from(0_i64)), ("radio.rx.s0.sample_rate_hz", Value::from(200_000_000_i64))]);
    assert_eq!(description.violations(&over).len(), 1);
}

#[test]
fn rm_30_an_instance_wide_refusal_stands_beside_another_key_s() {
    let description = description_of(&["0:A:ubx:0", "0:B:ubx:0"], &[]);
    let pairs = [("radio.rx.bogus", eq_int(1)), ("radio.rx.c0.stream", eq_int(0)), ("radio.rx.c1.stream", eq_int(0)), ("radio.rx.s0.sample_rate_hz", eq_num(200_000_000.0))];
    let report = description.coerce(&ResourceId::parse("dev").unwrap(), &request(&pairs)).unwrap();
    rejection(&report, "radio.rx.bogus");
    assert!(rejection(&report, "radio.rx.s0.sample_rate_hz").reason.starts_with("RM-32: "));
}

#[test]
fn rm_29_a_channel_s_step_and_phase_keys_are_matched_against_their_own_values() {
    let description = owner_description();
    let id = ResourceId::parse("dev").unwrap();
    for (name, constraint) in [("radio.rx.c0.frequency_step_hz", eq_num(1.0)), ("radio.rx.c0.gain_step_db", eq_num(0.5)), ("radio.rx.c0.phase_behavior_on_retune", eq_str("random_unless_timed_tune"))]
    {
        let report = description.coerce(&id, &request(&[(name, constraint)])).unwrap();
        assert!(report.rejected.is_empty(), "{name}: {:?}", report.rejected);
    }
}

#[test]
fn rm_31_every_duplex_board_s_receive_channel_is_reported() {
    let description = description_of(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let both = ["radio.tx.c0.stream", "radio.tx.c1.stream"].map(|name| (name, Value::from(0_i64)));
    let antennas = ["radio.rx.c0.antenna", "radio.rx.c1.antenna"].map(|name| (name, Value::from("TX/RX")));
    let violations = description.violations(&configuration(&description, &[both, antennas].concat()));
    assert_eq!(violations.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>(), [key("radio.rx.c0.antenna"), key("radio.rx.c1.antenna")]);
}

#[test]
fn rm_31_a_default_receive_antenna_is_charged_to_the_board_s_transmit_stream() {
    // No described board has this default; a board whose receive antenna defaults to the duplex port would.
    let mut description = description_of(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    description.rx[1].default_antenna = "TX/RX".to_owned();
    let id = ResourceId::parse("dev").unwrap();
    let report = description.coerce(&id, &request(&[("radio.tx.c0.stream", eq_int(0)), ("radio.tx.c1.stream", eq_int(0))])).unwrap();
    assert_eq!(report.rejected.iter().map(|row| row.key.clone()).collect::<Vec<_>>(), [key("radio.tx.c1.stream")], "{report:?}");
}

#[test]
fn rm_29_the_ideal_gain_is_minus_200_to_200_db_inclusive() {
    let ideal = Description::new(&Layout::Ideal { rx: 1, tx: 1 }, 2_000);
    let id = ResourceId::parse("dev").unwrap();
    for (gain, admitted) in [(-200.0, true), (-10.0, true), (200.0, true), (-200.5, false), (200.5, false)] {
        let report = ideal.coerce(&id, &request(&[("radio.rx.c0.gain_db", eq_num(gain))])).unwrap();
        assert_eq!(report.rejected.is_empty(), admitted, "{gain}: {report:?}");
    }
}

fn near(value: f64, min: Option<f64>, max: Option<f64>) -> Constraint {
    Constraint::Nearest { value: num(value), min: min.map(num), max: max.map(num) }
}

fn between(min: Option<f64>, max: Option<f64>) -> Constraint {
    Constraint::Range { min: min.map(num), max: max.map(num) }
}

/// One key's coercion on `description`: the applied number, or the refusal's text. Never a coercion report.
fn chosen(description: &Description, key_name: &str, constraint: Constraint) -> Result<f64, String> {
    let report = description.coerce(&ResourceId::parse("dev").unwrap(), &request(&[(key_name, constraint)])).unwrap();
    assert!(report.coercions.is_empty(), "rounding that was asked for is no coercion: {report:?}");
    match report.rejected.first() {
        Some(refused) => {
            assert!(!report.applied.contains_key(&key(key_name)));
            Err(refused.reason.clone())
        }
        None => Ok(match report.applied[&key(key_name)].as_scalar().unwrap() {
            Scalar::Int(x) => *x as f64,
            Scalar::Num(x) => x.get(),
            other => panic!("{other:?}"),
        }),
    }
}

#[test]
fn rm_08_nearest_takes_the_grid_value_within_the_bounds_nearest_to_the_asked_one() {
    let mut grid = owner_description();
    grid.rates = Grid::Values(vec![1e6, 2e6, 3e6, 5e6]);
    let rate = |constraint| chosen(&grid, "radio.rx.s0.sample_rate_hz", constraint);
    for (constraint, want) in [
        (near(1.9e6, None, None), 2e6),
        (near(2.1e6, None, None), 2e6),
        (near(2.5e6, None, None), 2e6),
        (near(4e6, None, None), 3e6),
        // The bounds exclude the nearest value.
        (near(2.1e6, Some(2.5e6), None), 3e6),
        (near(4.9e6, None, Some(4e6)), 3e6),
        (near(1e6, Some(2.5e6), Some(5e6)), 3e6),
        (near(5e6, Some(1.5e6), Some(2.5e6)), 2e6),
        // A tie within bounds that keep both goes to the lower, and to the upper when the lower is excluded.
        (near(2.5e6, Some(2e6), Some(3e6)), 2e6),
        (near(2.5e6, Some(2.1e6), None), 3e6),
        // A bound a hair off a grid value names it (SB-6a).
        (near(1e6, Some(3e6 * (1.0 + 1e-13)), None), 3e6),
    ] {
        assert_eq!(rate(constraint.clone()), Ok(want), "{constraint}");
    }
    let none = rate(near(3e6, Some(3.5e6), Some(4.5e6))).unwrap_err();
    assert_eq!(none, "RM-8: no grid value satisfies nearest to 3000000.0, between 3500000.0 and 4500000.0");
    assert!(rate(near(2e6, Some(3e6), Some(2e6))).unwrap_err().starts_with("RM-8: no grid value satisfies"), "bounds in the wrong order");
    for outside in [0.5e6, 6e6] {
        assert_eq!(rate(near(outside, None, None)).unwrap_err(), format!("RM-8: {outside} is outside 1000000..5000000"));
        assert!(rate(near(outside, Some(1e6), Some(5e6))).unwrap_err().contains("is outside"), "bounds do not admit a value outside the range");
    }
    assert!(rate(Constraint::Nearest { value: Scalar::from("fast"), min: None, max: None }).unwrap_err().starts_with("RM-4: "));
    assert!(rate(Constraint::Nearest { value: num(2e6), min: Some(Scalar::from("low")), max: None }).unwrap_err().starts_with("RM-4: "));
    // `ideal`'s whole-hertz grid rounds what `eq` refuses, the lower of two equally near.
    let ideal = Description::new(&Layout::Ideal { rx: 1, tx: 1 }, 2_000);
    for (asked, want) in [(1_000_000.5, 1e6), (1_000_000.6, 1_000_001.0), (1_000_000.4, 1e6)] {
        assert_eq!(chosen(&ideal, "radio.rx.s0.sample_rate_hz", near(asked, None, None)), Ok(want), "{asked}");
    }
    // Around zero and past 2^52, where half a hertz is lost to rounding.
    grid.rates = Grid::Integer { lo: -1, hi: 1 << 53 };
    let odd = (1_i64 << 52) + 1;
    for (value, want) in [(num(0.4), 0.0), (num(-0.4), 0.0), (num(-0.499_999_999_999_999_94), 0.0), (num(-0.5), -1.0), (Scalar::from(odd), odd as f64)] {
        let got = chosen(&grid, "radio.rx.s0.sample_rate_hz", Constraint::Nearest { value: value.clone(), min: None, max: None }).unwrap();
        assert_eq!(got.to_bits(), f64::to_bits(want), "{value}: {got}");
    }
    // Frequency and gain: the step grids.
    let owner = owner_description();
    assert_eq!(chosen(&owner, "radio.rx.c0.gain_db", near(20.25, None, None)), Ok(20.0));
    assert_eq!(chosen(&owner, "radio.rx.c0.gain_db", near(20.25, Some(20.1), None)), Ok(20.5));
    assert_eq!(chosen(&owner, "radio.rx.c0.frequency_hz", near(2.45e9, None, Some(2.4e9))), Ok(2.4e9));
}

#[test]
fn rm_08_range_filters_and_never_chooses() {
    let mut grid = owner_description();
    grid.rates = Grid::Values(vec![1e6, 2e6, 3e6, 5e6]);
    let rate = |constraint| chosen(&grid, "radio.rx.s0.sample_rate_hz", constraint);
    assert_eq!(rate(between(Some(2.5e6), Some(4e6))), Ok(3e6));
    assert_eq!(rate(between(Some(4e6), None)), Ok(5e6));
    assert_eq!(rate(between(None, Some(1e6))), Ok(1e6));
    assert_eq!(rate(between(Some(2e6), Some(3e6))).unwrap_err(), "RM-8: `range` only filters, and the device can take several values there, 2000000 to 3000000: ask `nearest` to choose one");
    for several in [between(Some(2e6), None), between(None, Some(5e6)), between(None, None)] {
        assert!(rate(several.clone()).unwrap_err().contains("`nearest`"), "{several}");
    }
    for empty in [between(Some(3.5e6), Some(4e6)), between(Some(3e6), Some(2e6)), between(Some(9e6), None)] {
        assert!(rate(empty.clone()).unwrap_err().starts_with("RM-8: no grid value satisfies"), "{empty}");
    }
    // A continuous grid holds one value only when the bounds meet.
    let ideal = Description::new(&Layout::Ideal { rx: 1, tx: 1 }, 2_000);
    assert_eq!(chosen(&ideal, "radio.rx.c0.gain_db", between(Some(3.0), Some(3.0))), Ok(3.0));
    assert!(chosen(&ideal, "radio.rx.c0.gain_db", between(Some(3.0), Some(3.5))).unwrap_err().contains("`nearest`"));
    // A key the device declares with one value.
    assert!(owner_description().coerce(&ResourceId::parse("dev").unwrap(), &request(&[("radio.full_duplex", Constraint::Present {})])).unwrap().rejected.is_empty());
}

#[test]
fn rm_08_a_stream_s_bounds_are_integers() {
    let description = owner_description();
    for constraint in [near(0.5, None, None), between(Some(0.0), Some(0.0)), Constraint::Nearest { value: Scalar::Int(0), min: Some(num(0.0)), max: None }] {
        let report = description.coerce(&ResourceId::parse("dev").unwrap(), &request(&[("radio.rx.c0.stream", constraint.clone())])).unwrap();
        assert_eq!(rejection(&report, "radio.rx.c0.stream").reason, "RM-4: a channel's stream must be an integer", "{constraint}");
    }
}
