//! The documentation audit's D3: from one selector, MockRadio and the UHD Module describe
//! one device alike, because both build their description with `ezsdr_radio::channels`
//! (design 33 D5). Board-derived values and every comparable value, the repeat pair included: since 8c-1b both Providers declare a host radio's repeat limits (RM-29).

use std::collections::{BTreeMap, BTreeSet};

use ezsdr_kernel::binding::Binding;
use ezsdr_kernel::id::{ModuleId, ResourceId};
use ezsdr_kernel::module_api::{ModuleRef, ProfileRef, Provider, Requested, Version};
use ezsdr_kernel::spec::{CapabilityValue, Constraint, Ident, Key, Scalar, Value};
use ezsdr_mock_radio::MockRadio;
use ezsdr_radio::channels::{self, Description};
use ezsdr_radio::measurement::{self, Rule};
use std::sync::Arc;

use ezsdr_radio_uhd::{ClockMode, FakeConfig, FakeDevice, UhdRadio};

fn mock_binding(selector: BTreeMap<Ident, Value>) -> Binding {
    Binding {
        module: ModuleRef { id: ModuleId::parse("ezsdr.radio.mock").unwrap(), version: Version::new(2, 0, 0) }.into(),
        selector,
        profile: Some(ProfileRef { name: "x3xx".to_owned(), version: Version::new(0, 1, 0) }.into()),
        feed: None,
    }
}

fn uhd_binding(mut selector: BTreeMap<Ident, Value>) -> Binding {
    selector.insert(Ident::parse("args").unwrap(), Value::List(vec![Scalar::from("type=fake")]));
    Binding {
        module: ModuleRef { id: ModuleId::parse("ezsdr.radio.uhd").unwrap(), version: Version::new(0, 4, 0) }.into(),
        selector,
        profile: Some(ProfileRef { name: "x3xx".to_owned(), version: Version::new(0, 1, 0) }.into()),
        feed: None,
    }
}

/// The capability keys that come from the layout's board: the ones D3 asks about.
const BOARD_KEYS: [&str; 19] = [
    "radio.rx.c0.frequency_hz",
    "radio.tx.c0.frequency_hz",
    "radio.rx.s0.sample_rate_hz",
    "radio.tx.s0.sample_rate_hz",
    "radio.rx.c0.frequency_step_hz",
    "radio.tx.c0.frequency_step_hz",
    "radio.rx.c0.gain_db",
    "radio.tx.c0.gain_db",
    "radio.rx.c0.gain_step_db",
    "radio.tx.c0.gain_step_db",
    "radio.rx.c0.antenna",
    "radio.tx.c0.antenna",
    "radio.rx.c0.phase_behavior_on_retune",
    "radio.tx.c0.phase_behavior_on_retune",
    "radio.rx.c0.path_delay_samples",
    "radio.tx.c0.path_delay_samples",
    "radio.full_duplex",
    "radio.hardware_time",
    "radio.rx.block_len",
];

/// A provider's `coerce` answer for one `Present` constraint, which is its default.
fn default_of(provider: &dyn Provider, key: &str) -> Value {
    let id = provider.instance().id.clone();
    let request = Requested { resource: id, constraints: BTreeMap::from([(Key::parse(key).unwrap(), Constraint::Present {})]) };
    let report = provider.coerce(&request).expect("a Present constraint is coercible");
    report.applied[&Key::parse(key).unwrap()].clone()
}

#[test]
fn s1a_d4_the_uhd_provider_answers_the_path_delay_alike() {
    let elements = vec!["0:A:ubx:0".to_owned()];
    let selector = ezsdr_acceptance::layout::x3xx_selector(&elements, &elements);
    let mock = MockRadio::from_binding(&mock_binding(selector.clone())).unwrap();
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, front_ends: vec!["UBX"], ..FakeConfig::default() })) as Arc<dyn ezsdr_radio_uhd::Device>;
    let uhd = UhdRadio::from_binding(&uhd_binding(selector), ezsdr_radio_uhd::Bundle::one(device)).unwrap();
    let key = Key::parse("radio.tx.c0.path_delay_samples").unwrap();
    let ask = |provider: &dyn Provider, value: i64| {
        let request = Requested { resource: provider.instance().id.clone(), constraints: BTreeMap::from([(key.clone(), Constraint::Eq { value: Scalar::Int(value) })]) };
        provider.coerce(&request).unwrap()
    };
    for provider in [&mock as &dyn Provider, &uhd as &dyn Provider] {
        let rejected = ask(provider, 44);
        assert_eq!(rejected.rejected.len(), 1, "44 is judged against the declared 45: {rejected:?}");
        assert!(!rejected.applied.contains_key(&key));
        let admitted = ask(provider, 45);
        assert!(admitted.rejected.is_empty(), "45 is the declared delay: {admitted:?}");
        assert_eq!(admitted.applied[&key], Value::from(45));
    }
    let reasons = |provider: &dyn Provider| ask(provider, 44).rejected.iter().map(|refusal| (refusal.key.clone(), refusal.reason.clone())).collect::<Vec<_>>();
    assert_eq!(reasons(&mock), reasons(&uhd), "the two Providers answer the path delay constraint alike");
}

#[test]
fn d3_the_two_providers_describe_one_layout_alike() {
    // The front end name UHD reports for each board (UR-5's comparison).
    for (board, front) in [("ubx", "UBX"), ("obx", "OBX"), ("cbx", "CBX-120")] {
        let elements = vec![format!("0:A:{board}:0"), format!("0:B:{board}:0")];
        let selector = ezsdr_acceptance::layout::x3xx_selector(&elements, &elements);
        let mock = MockRadio::from_binding(&mock_binding(selector.clone())).unwrap();
        let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, front_ends: vec![front, front], ..FakeConfig::default() })) as Arc<dyn ezsdr_radio_uhd::Device>;
        let uhd = UhdRadio::from_binding(&uhd_binding(selector), ezsdr_radio_uhd::Bundle::one(device)).unwrap();
        let mock_capabilities = &mock.instance().tree.capabilities;
        let uhd_capabilities = &uhd.instance().tree.capabilities;
        for name in BOARD_KEYS {
            let key = Key::parse(name).unwrap();
            assert_eq!(mock_capabilities.get(&key), uhd_capabilities.get(&key), "{board}: `{name}` differs between MockRadio and the UHD Module",);
        }
        // The board's default frequency reaches both directions, the same on both
        // Providers (RM-5, design 33 D12).
        for key in ["radio.rx.c0.frequency_hz", "radio.tx.c0.frequency_hz"] {
            assert_eq!(default_of(&mock, key), default_of(&uhd, key), "{board}: the default `{key}` differs");
        }
        if board == "cbx" {
            assert_eq!(default_of(&mock, "radio.rx.c0.frequency_hz"), Value::num(2_450_000_000.0).unwrap());
            assert_eq!(mock_capabilities[&Key::parse("radio.rx.c0.phase_behavior_on_retune").unwrap()], CapabilityValue::One { value: Scalar::from("random".to_owned()) },);
        } else {
            assert_eq!(default_of(&mock, "radio.rx.c0.frequency_hz"), Value::num(1_000_000_000.0).unwrap());
        }
    }
}

#[test]
fn d3_the_two_providers_refuse_a_transmit_rate_below_one_msps_alike() {
    // KL-40: both Providers build their grid from the layout, so a transmit stream below 1 MS/s on `x3xx` is declared and refused alike:
    // the capability is the 200 rates 1 to 200 MS/s, 0.5 MS/s is rejected with the same reason on both and never coerced to 1 MS/s, and a
    // receive stream keeps 0.5 MS/s.
    let elements = vec!["0:A:ubx:0".to_owned(), "0:B:ubx:0".to_owned()];
    let selector = ezsdr_acceptance::layout::x3xx_selector(&elements, &elements);
    let mock = MockRadio::from_binding(&mock_binding(selector.clone())).unwrap();
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, front_ends: vec!["UBX", "UBX"], ..FakeConfig::default() })) as Arc<dyn ezsdr_radio_uhd::Device>;
    let uhd = UhdRadio::from_binding(&uhd_binding(selector), ezsdr_radio_uhd::Bundle::one(device)).unwrap();
    let tx = Key::parse("radio.tx.s0.sample_rate_hz").unwrap();
    for provider in [&mock as &dyn Provider, &uhd as &dyn Provider] {
        let CapabilityValue::AnyOf { values } = &provider.instance().tree.capabilities[&tx] else { panic!("a rate grid is AnyOf") };
        assert_eq!(values.len(), 200);
        assert_eq!((values[0].clone(), values[values.len() - 1].clone()), (Scalar::try_from(200e6).unwrap(), Scalar::try_from(1e6).unwrap()));
        let id = provider.instance().id.clone();
        let ask = |key: &str, rate: f64| Requested { resource: id.clone(), constraints: BTreeMap::from([(Key::parse(key).unwrap(), Constraint::Eq { value: Scalar::try_from(rate).unwrap() })]) };
        let low = provider.coerce(&ask("radio.tx.s0.sample_rate_hz", 500_000.0)).unwrap();
        assert_eq!(low.rejected.len(), 1, "{:?}", low.rejected);
        assert!(low.rejected[0].reason.starts_with("RM-8: 500000 is outside 1000000..200000000"), "{}", low.rejected[0].reason);
        assert!(low.coercions.is_empty() && !low.applied.contains_key(&tx));
        let rx = provider.coerce(&ask("radio.rx.s0.sample_rate_hz", 500_000.0)).unwrap();
        assert!(rx.rejected.is_empty() && rx.coercions.is_empty(), "receive keeps 0.5 MS/s: {rx:?}");
    }
    let (m, u) = (&mock as &dyn Provider, &uhd as &dyn Provider);
    assert_eq!(m.instance().tree.capabilities[&tx], u.instance().tree.capabilities[&tx], "the two Providers declare one transmit grid");
}

#[test]
fn d3_a_named_selector_gives_each_provider_its_unnamed_description() {
    // RM-28: within each Provider the named selector builds the tree of the plain one; across Providers
    // only the board-derived surfaces are compared, as D3 does (the Providers differ in command lead).
    for (board, front) in [("ubx", "UBX"), ("obx", "OBX"), ("cbx", "CBX-120")] {
        let plain = vec![format!("0:A:{board}:0"), format!("0:B:{board}:0")];
        let named = vec![format!("0:A:{board}:0#in"), format!("0:B:{board}:0#aux")];
        let named_out = vec![format!("0:A:{board}:0#out"), format!("0:B:{board}:0")];
        let device = || Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, front_ends: vec![front, front], ..FakeConfig::default() })) as Arc<dyn ezsdr_radio_uhd::Device>;
        let mock = |rx: &[String], tx: &[String]| MockRadio::from_binding(&mock_binding(ezsdr_acceptance::layout::x3xx_selector(rx, tx))).unwrap();
        let uhd = |rx: &[String], tx: &[String]| UhdRadio::from_binding(&uhd_binding(ezsdr_acceptance::layout::x3xx_selector(rx, tx)), ezsdr_radio_uhd::Bundle::one(device())).unwrap();
        let (plain_mock, named_mock) = (mock(&plain, &plain), mock(&named, &named_out));
        let (plain_uhd, named_uhd) = (uhd(&plain, &plain), uhd(&named, &named_out));
        assert_eq!(plain_mock.instance().tree, named_mock.instance().tree, "{board}: MockRadio's tree");
        assert_eq!(plain_uhd.instance().tree, named_uhd.instance().tree, "{board}: the UHD Module's tree");
        for name in BOARD_KEYS {
            let key = Key::parse(name).unwrap();
            assert_eq!(named_mock.instance().tree.capabilities.get(&key), named_uhd.instance().tree.capabilities.get(&key), "{board}: `{name}`");
        }
        for key in ["radio.rx.c0.frequency_hz", "radio.tx.c0.frequency_hz"] {
            assert_eq!(default_of(&named_mock, key), default_of(&named_uhd, key), "{board}: the default `{key}`");
        }
    }
}

#[test]
fn d3_the_layout_decides_the_channels_on_both_providers() {
    // Asymmetric layouts: the length of each direction's list is its channel count, and
    // the rate grid does not depend on the layout at all.
    let selector = ezsdr_acceptance::layout::x3xx_selector(&["0:A:ubx:0".to_owned()], &["0:A:ubx:0".to_owned(), "0:B:ubx:0".to_owned()]);
    let mock = MockRadio::from_binding(&mock_binding(selector.clone())).unwrap();
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() })) as Arc<dyn ezsdr_radio_uhd::Device>;
    let uhd = UhdRadio::from_binding(&uhd_binding(selector), ezsdr_radio_uhd::Bundle::one(device)).unwrap();
    let range = |min, max| CapabilityValue::Range { min, max };
    for provider in [&mock as &dyn Provider, &uhd as &dyn Provider] {
        let capabilities = &provider.instance().tree.capabilities;
        assert_eq!(capabilities[&Key::parse("radio.rx.c0.stream").unwrap()], range(Scalar::from(-1), Scalar::from(0)));
        for key in ["radio.tx.c0.stream", "radio.tx.c1.stream"] {
            assert_eq!(capabilities[&Key::parse(key).unwrap()], range(Scalar::from(-1), Scalar::from(1)));
        }
    }
    let rates = |provider: &dyn Provider| provider.instance().tree.capabilities[&Key::parse("radio.rx.s0.sample_rate_hz").unwrap()].clone();
    assert_eq!(rates(&mock), rates(&uhd));
    let CapabilityValue::AnyOf { values } = rates(&mock) else { panic!("a Values grid is an AnyOf capability") };
    assert_eq!(values.len(), 639);
}

#[test]
fn d3_the_two_providers_default_every_channel_to_no_stream() {
    // RM-30: no channel of either direction is in a stream by default, on both Providers alike.
    let selector = ezsdr_acceptance::layout::x3xx_selector(&["0:A:ubx:0", "0:B:ubx:0"], &["0:A:ubx:0", "0:B:ubx:0"]);
    let mock = MockRadio::from_binding(&mock_binding(selector.clone())).unwrap();
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() })) as Arc<dyn ezsdr_radio_uhd::Device>;
    let uhd = UhdRadio::from_binding(&uhd_binding(selector), ezsdr_radio_uhd::Bundle::one(device)).unwrap();
    for provider in [&mock as &dyn Provider, &uhd as &dyn Provider] {
        for direction in ["rx", "tx"] {
            for channel in 0..2 {
                assert_eq!(default_of(provider, &format!("radio.{direction}.c{channel}.stream")), Value::from(-1), "{direction} c{channel}");
            }
        }
    }
}

#[test]
fn d3_a_layout_without_receive_channels_requests_none_on_both_providers() {
    // An empty receive layout has no receive channel or stream keys.
    let selector = ezsdr_acceptance::layout::x3xx_selector(&[] as &[&str], &["0:A:ubx:0"]);
    let mock = MockRadio::from_binding(&mock_binding(selector.clone())).unwrap();
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() })) as Arc<dyn ezsdr_radio_uhd::Device>;
    let uhd = UhdRadio::from_binding(&uhd_binding(selector), ezsdr_radio_uhd::Bundle::one(device)).unwrap();
    for provider in [&mock as &dyn Provider, &uhd as &dyn Provider] {
        let capabilities = &provider.instance().tree.capabilities;
        assert!(!capabilities.keys().any(|key| key.as_str().starts_with("radio.rx.c") || key.as_str().starts_with("radio.rx.s")));
        assert!(capabilities.contains_key(&Key::parse("radio.tx.c0.stream").unwrap()));
        assert_eq!(default_of(provider, "radio.tx.c0.stream"), Value::from(-1));
    }
}

#[test]
fn d3_a_cbx_layout_is_not_coherent_on_either_provider() {
    // A layout describes the board's per-channel phase behavior instead of a direction-wide
    // `radio.rx.coherent` capability (design 33 D13).
    let elements = |board: &str| vec![format!("0:A:{board}:0"), format!("0:B:{board}:0")];
    for (board, front, coherent) in [("cbx", "CBX-120", false), ("ubx", "UBX", true)] {
        let channels = elements(board);
        let selector = ezsdr_acceptance::layout::x3xx_selector(&channels, &channels);
        let mock = MockRadio::from_binding(&mock_binding(selector.clone())).unwrap();
        let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, front_ends: vec![front, front], ..FakeConfig::default() })) as Arc<dyn ezsdr_radio_uhd::Device>;
        let uhd = UhdRadio::from_binding(&uhd_binding(selector), ezsdr_radio_uhd::Bundle::one(device)).unwrap();
        for provider in [&mock as &dyn Provider, &uhd as &dyn Provider] {
            let phase = if coherent { "random_unless_timed_tune" } else { "random" };
            assert_eq!(default_of(provider, "radio.rx.c0.phase_behavior_on_retune"), Value::from(phase), "{board}");
            let request =
                Requested { resource: provider.instance().id.clone(), constraints: BTreeMap::from([(Key::parse("radio.rx.coherent").unwrap(), Constraint::Eq { value: Scalar::from(true) })]) };
            let report = provider.coerce(&request).unwrap();
            assert!(report.applied.is_empty(), "{board}");
            assert_eq!(report.rejected.len(), 1, "{board}");
            assert!(report.rejected[0].reason.contains("RM-4: not a radio key"), "{board}: {:?}", report.rejected);
        }
    }
}

#[test]
fn d3_the_layout_is_a_node_id_of_neither_provider() {
    // The layout names front ends, not nodes: the tree keeps one device and its two
    // stream children on both Providers (RM-2).
    let selector = ezsdr_acceptance::layout::x3xx_selector(&["0:A:ubx:0".to_owned()], &["0:A:ubx:0".to_owned()]);
    let mock = MockRadio::from_binding(&mock_binding(selector.clone())).unwrap();
    let uhd = UhdRadio::from_binding(
        &uhd_binding(selector),
        ezsdr_radio_uhd::Bundle::one(Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() })) as Arc<dyn ezsdr_radio_uhd::Device>),
    )
    .unwrap();
    for (provider, id) in [(&mock as &dyn Provider, "mock"), (&uhd as &dyn Provider, "usrp")] {
        let tree = &provider.instance().tree;
        assert_eq!(tree.id, ResourceId::parse(id).unwrap());
        let children: Vec<_> = tree.children.iter().map(|child| child.id.path()).collect();
        assert_eq!(children, [format!("{id}/rx/s0"), format!("{id}/tx/s0")]);
    }
}

/// Stage 4a (proposal §6.3): the Vocabulary's one set of values reaches both Providers. For every selector and every key whose measurement rule
/// compares it, the two Providers' profile values are equal, the repeat pair and, for a Replay selector, the four Replay keys included. A Replay selector pins the equal key
/// sets only: both Providers build the description from the one layout, and real parity of a Replay radio is 8c-2c's.
#[test]
fn d3_the_two_providers_share_every_comparable_value() {
    let elements = |board: &str| vec![format!("0:A:{board}:0"), format!("0:B:{board}:0")];
    let with = |mut selector: BTreeMap<Ident, Value>, extra: &[(&str, Value)]| {
        for (key, value) in extra {
            selector.insert(Ident::parse(key).unwrap(), value.clone());
        }
        selector
    };
    let ubx = elements("ubx");
    let selectors = [
        ezsdr_acceptance::layout::x3xx_selector(&ubx, &ubx),
        with(ezsdr_acceptance::layout::x3xx_selector(&ubx, &ubx), &[("link_gbps", Value::List(vec![Scalar::Int(10)]))]),
        with(ezsdr_acceptance::layout::x3xx_selector(&ubx, &ubx), &[("image", Value::List(vec![Scalar::from("xg")]))]),
        ezsdr_acceptance::layout::x3xx_selector(&elements("cbx")[..1], &elements("cbx")[..1]),
        with(ezsdr_acceptance::layout::x3xx_selector(&ubx, &ubx), &[("tx_replay", Value::Scalar(Scalar::Bool(true)))]),
    ];
    for selector in selectors {
        let layout = channels::from_selector(&selector).unwrap();
        let mock = Description::new(&layout, ezsdr_mock_radio::BLOCK_LEN);
        let uhd = Description::new(&layout, ezsdr_radio_uhd::profile::DEFAULT_BLOCK_LEN);
        let (mock, uhd) = (measurement::profile_values(&mock), measurement::profile_values(&uhd));
        assert_eq!(mock.keys().collect::<Vec<_>>(), uhd.keys().collect::<Vec<_>>());
        let differing: Vec<_> = mock.iter().filter(|(key, value)| measurement::rule(key.as_str()) != Some(Rule::NotCompared) && uhd[*key] != **value).map(|(key, _)| key.as_str().to_owned()).collect();
        assert!(differing.is_empty(), "{selector:?}: {differing:?}");
    }
}

/// `tx_replay` is a selector key of the Vocabulary's layout reader (RM-28) and both Providers take it (MR-2, MR-43; UR-5, the UHD Module since 8c-2b-5): over a device with a Replay block the two build from the
/// same selector and give the same stream children. (A device without the block is refused later, at the arm, UR-2b; not at the build.)
#[test]
fn d3_both_providers_take_the_replay_key() {
    let elements = vec!["0:A:ubx:0".to_owned()];
    let mut selector = ezsdr_acceptance::layout::x3xx_selector(&elements, &elements);
    selector.insert(Ident::parse("tx_replay").unwrap(), Value::Scalar(Scalar::Bool(true)));
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, front_ends: vec!["UBX"], replay: Some(ezsdr_radio_uhd::FakeReplayConfig::default()), ..FakeConfig::default() }))
        as Arc<dyn ezsdr_radio_uhd::Device>;
    let mock = MockRadio::from_binding(&mock_binding(selector.clone())).expect("MockRadio takes `tx_replay`");
    let uhd = UhdRadio::from_binding(&uhd_binding(selector), ezsdr_radio_uhd::Bundle::one(device)).expect("the UHD Module takes `tx_replay`");
    let children = |provider: &dyn Provider| provider.instance().tree.children.iter().map(|child| child.id.path().rsplit('/').take(2).collect::<Vec<_>>().join("/")).collect::<Vec<_>>();
    assert_eq!(children(&mock), children(&uhd));
}

/// Stage 4a: one 10 GbE link carries 800 MB/s a direction on both Providers: one channel at 200 MS/s and two of 100 MS/s are admitted, and
/// 200 + 100 and 200 + 50 MS/s are refused alike, in both directions (RM-32), with the limit in the reason; a 1 GbE link (the default selector) carries 25 MS/s.
#[test]
fn s4a_both_providers_admit_what_one_10gbe_link_carries_and_refuse_the_rest_alike() {
    let elements = vec!["0:A:ubx:0".to_owned(), "0:B:ubx:0".to_owned()];
    let mut ten = ezsdr_acceptance::layout::x3xx_selector(&elements, &elements);
    ten.insert(Ident::parse("link_gbps").unwrap(), Value::List(vec![Scalar::Int(10)]));
    let one = ezsdr_acceptance::layout::x3xx_selector(&elements, &elements);
    let device = || Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, front_ends: vec!["UBX", "UBX"], ..FakeConfig::default() })) as Arc<dyn ezsdr_radio_uhd::Device>;
    for (selector, cases) in
        [(ten, vec![(200e6, None, true), (100e6, Some(100e6), true), (200e6, Some(100e6), false), (200e6, Some(50e6), false)]), (one, vec![(25e6, None, true), (30e6, None, false)])]
    {
        let mock = MockRadio::from_binding(&mock_binding(selector.clone())).unwrap();
        let uhd = UhdRadio::from_binding(&uhd_binding(selector), ezsdr_radio_uhd::Bundle::one(device())).unwrap();
        for (direction, (first, second, admitted)) in ["rx", "tx"].into_iter().flat_map(|direction| cases.iter().map(move |case| (direction, *case))) {
            let mut reports = Vec::new();
            for provider in [&mock as &dyn Provider, &uhd as &dyn Provider] {
                let key = |name: String| Key::parse(&format!("radio.{direction}.{name}")).unwrap();
                let mut constraints = BTreeMap::from([
                    (key("c0.stream".into()), Constraint::Eq { value: Scalar::Int(0) }),
                    (key("s0.sample_rate_hz".into()), Constraint::Eq { value: Scalar::try_from(first).unwrap() }),
                ]);
                if let Some(second) = second {
                    constraints.insert(key("c1.stream".into()), Constraint::Eq { value: Scalar::Int(1) });
                    constraints.insert(key("s1.sample_rate_hz".into()), Constraint::Eq { value: Scalar::try_from(second).unwrap() });
                }
                let report = provider.coerce(&Requested { resource: provider.instance().id.clone(), constraints }).unwrap();
                assert_eq!(report.rejected.is_empty(), admitted, "{direction} {first} + {second:?}: {:?}", report.rejected);
                if !admitted {
                    assert!(report.rejected.iter().any(|refusal| refusal.reason.starts_with(&format!("RM-32: {direction} needs"))), "{:?}", report.rejected);
                }
                reports.push(report.rejected.iter().map(|refusal| (refusal.key.clone(), refusal.reason.clone())).collect::<Vec<_>>());
            }
            assert_eq!(reports[0], reports[1], "{direction} {first} + {second:?}: the Providers refuse alike");
        }
    }
}

// ------------------------------------------------ N = 2: MockRadio's `devices: 2` against the UHD Module over two fakes (8b-5b)

/// The selector both Providers read, over `rx` and `tx`, with the extra keys `extra`.
fn selector_of(rx: &[&str], tx: &[&str], extra: &[(&str, Value)]) -> BTreeMap<Ident, Value> {
    let mut selector = ezsdr_acceptance::layout::x3xx_selector(rx, tx);
    for (key, value) in extra {
        selector.insert(Ident::parse(key).unwrap(), value.clone());
    }
    selector
}

fn ints(list: &[i64]) -> Value {
    Value::List(list.iter().map(|n| Scalar::from(*n)).collect())
}

/// MockRadio's binding for `selector`, over two devices.
fn mock_two(mut selector: BTreeMap<Ident, Value>) -> Binding {
    selector.insert(Ident::parse("devices").unwrap(), Value::from(2));
    mock_binding(selector)
}

/// The UHD Module's binding for `selector` over two devices `a` and `b`; device 1 is a follower, so both sources name it `external` (D-4).
fn uhd_two(mut selector: BTreeMap<Ident, Value>) -> Binding {
    let list = |values: [&str; 2]| Value::List(values.iter().map(|value| Scalar::from(*value)).collect());
    selector.insert(Ident::parse("clock_source").unwrap(), list(["internal", "external"]));
    selector.insert(Ident::parse("time_source").unwrap(), list(["internal", "external"]));
    let mut binding = uhd_binding(selector);
    binding.selector.insert(Ident::parse("args").unwrap(), list(["a", "b"]));
    binding
}

/// The UHD Module over two fakes on one manual host clock, whose boards are `front_ends` (one slot each).
fn uhd_radio(binding: &Binding, front_ends: [&'static str; 2]) -> Result<UhdRadio, ezsdr_kernel::module_api::ModuleError> {
    let configs = front_ends.map(|front_end| FakeConfig { front_ends: vec![front_end], ..FakeConfig::default() }).to_vec();
    let (_fakes, bundle) = FakeDevice::bundle_on(configs, &ezsdr_radio_uhd::HostClock::manual());
    UhdRadio::from_binding(binding, bundle)
}

fn key_of(name: &str) -> Key {
    Key::parse(name).unwrap()
}

/// The capability keys D3 compares, in the channel and stream forms of a layout with `channels` channels in each direction.
fn two_device_keys(channels: usize) -> Vec<String> {
    let mut keys: Vec<String> =
        BOARD_KEYS.iter().filter(|name| !name.contains(".s0.")).flat_map(|name| (0..channels).map(move |c| name.replace(".c0.", &format!(".c{c}.")))).collect::<BTreeSet<_>>().into_iter().collect();
    for c in 0..channels {
        keys.extend(["rx", "tx"].map(|direction| format!("radio.{direction}.s{c}.sample_rate_hz")));
        keys.extend(["rx", "tx"].map(|direction| format!("radio.{direction}.c{c}.stream")));
    }
    keys
}

/// Every key of `two_device_keys` is declared by both Providers, with one value; the children of the trees are equal but for the resource id.
fn assert_described_alike(mock: &MockRadio, uhd: &UhdRadio, channels: usize, what: &str) {
    for name in two_device_keys(channels) {
        let (m, u) = (mock.instance().tree.capabilities.get(&key_of(&name)), uhd.instance().tree.capabilities.get(&key_of(&name)));
        assert!(m.is_some() && u.is_some(), "{what}: `{name}` is declared by both Providers");
        assert_eq!(m, u, "{what}: `{name}` differs between MockRadio and the UHD Module");
    }
    let shape = |provider: &dyn Provider| {
        let tree = &provider.instance().tree;
        tree.children.iter().map(|child| (child.id.path().strip_prefix(tree.id.path()).unwrap().to_owned(), child.kind.clone())).collect::<Vec<_>>()
    };
    assert_eq!(shape(mock), shape(uhd), "{what}: the stream nodes");
}

#[test]
fn d3_two_devices_the_two_providers_describe_the_layout_alike() {
    // RM-28: a UBX on device 0 and a CBX on device 1, receive listed in the reverse of device order. The board makes the numbering observable: the list position is the channel number,
    // so receive c0 is device 1's CBX and c1 device 0's UBX, and transmit c0 is the UBX and c1 the CBX, on both Providers.
    let selector = selector_of(&["1:A:cbx:0", "0:A:ubx:0"], &["0:A:ubx:0", "1:A:cbx:0"], &[]);
    let mock = MockRadio::from_binding(&mock_two(selector.clone())).unwrap();
    let uhd = uhd_radio(&uhd_two(selector), ["UBX", "CBX-120"]).unwrap();
    assert_described_alike(&mock, &uhd, 2, "ubx + cbx");
    for provider in [&mock as &dyn Provider, &uhd as &dyn Provider] {
        let capabilities = &provider.instance().tree.capabilities;
        for (name, phase, hz) in [("rx.c0", "random", 2.45e9), ("rx.c1", "random_unless_timed_tune", 1e9), ("tx.c0", "random_unless_timed_tune", 1e9), ("tx.c1", "random", 2.45e9)] {
            assert_eq!(capabilities[&key_of(&format!("radio.{name}.phase_behavior_on_retune"))], CapabilityValue::One { value: Scalar::from(phase) }, "{name}");
            assert_eq!(default_of(provider, &format!("radio.{name}.frequency_hz")), Value::num(hz).unwrap(), "{name}");
        }
    }
    // S12: a device that no element names. A fresh device 1 holds a UBX (the CBX above would not match this layout), and the layout is a UBX on device 1 in both directions.
    let reference_only = selector_of(&["1:A:ubx:0"], &["1:A:ubx:0"], &[]);
    let mock = MockRadio::from_binding(&mock_two(reference_only.clone())).unwrap();
    let uhd = uhd_radio(&uhd_two(reference_only), ["UBX", "UBX"]).unwrap();
    assert_described_alike(&mock, &uhd, 1, "device 0 named by no element");
    for provider in [&mock as &dyn Provider, &uhd as &dyn Provider] {
        let capabilities = &provider.instance().tree.capabilities;
        assert!(capabilities.contains_key(&key_of("radio.rx.c0.stream")) && !capabilities.contains_key(&key_of("radio.rx.c1.stream")));
    }
}

/// `provider`'s `coerce` of `constraints`: the rejected `(key, reason)` pairs and the applied values.
fn coerced(provider: &dyn Provider, constraints: &[(&str, Constraint)]) -> (Vec<(Key, String)>, BTreeMap<Key, Value>) {
    let request = Requested { resource: provider.instance().id.clone(), constraints: constraints.iter().map(|(name, constraint)| (key_of(name), constraint.clone())).collect() };
    let report = provider.coerce(&request).unwrap();
    (report.rejected.iter().map(|refusal| (refusal.key.clone(), refusal.reason.clone())).collect(), report.applied)
}

fn is(value: Scalar) -> Constraint {
    Constraint::Eq { value }
}

fn rate(hz: f64) -> Constraint {
    is(Scalar::try_from(hz).unwrap())
}

#[test]
fn d3_two_devices_the_two_providers_refuse_and_admit_alike() {
    // RM-31, RM-32, RM-39 are one shared judgement, so equal answers alone would also pass a shared wrong one: each row names the expected rejections and applied values.
    // Receive is listed in the reverse of device order: receive c0 is device 1's, c1 device 0's; transmit c0 is device 0's, c1 device 1's. A pairing of receive and transmit by channel number
    // (rather than by device and slot) would give RM-31 the wrong answers below.
    let (rx, tx) = (["1:A:ubx:0", "0:A:ubx:0"], ["0:A:ubx:0", "1:A:ubx:0"]);
    let links = |gbps: &[i64]| selector_of(&rx, &tx, &[("link_gbps", ints(gbps))]);
    let both = |selector: BTreeMap<Ident, Value>| (MockRadio::from_binding(&mock_two(selector.clone())).unwrap(), uhd_radio(&uhd_two(selector), ["UBX", "UBX"]).unwrap());
    let (mock, uhd) = both(selector_of(&rx, &tx, &[]));
    let rm39 = "RM-39: rx stream s0 holds channel c0 of timekeeper 1 and channel c1 of timekeeper 0; a stream lives on one device";
    let rm31 = "RM-31: receive channel c0 of `ubx` cannot use antenna TX/RX while transmit channel c1 is in a stream";
    type Case = (&'static str, Vec<(&'static str, Constraint)>, Vec<(&'static str, &'static str)>, Vec<(&'static str, Value)>);
    let cases: Vec<Case> = vec![
        // (a) one stream across the devices: refused on the key of the channel on the other device; c0's stream is applied.
        ("a", vec![("radio.rx.c0.stream", is(Scalar::from(0))), ("radio.rx.c1.stream", is(Scalar::from(0)))], vec![("radio.rx.c1.stream", rm39)], vec![("radio.rx.c0.stream", Value::from(0))]),
        // (b) one stream on each device: admitted.
        (
            "b",
            vec![("radio.rx.c0.stream", is(Scalar::from(0))), ("radio.rx.c1.stream", is(Scalar::from(1)))],
            vec![],
            vec![("radio.rx.c0.stream", Value::from(0)), ("radio.rx.c1.stream", Value::from(1))],
        ),
        // (c) RM-31 on device 1 slot A: transmit c1 (device 1) in a stream, receive c0 (device 1) on `TX/RX`.
        ("c", vec![("radio.tx.c1.stream", is(Scalar::from(0))), ("radio.rx.c0.antenna", is(Scalar::from("TX/RX")))], vec![("radio.rx.c0.antenna", rm31)], vec![("radio.tx.c1.stream", Value::from(0))]),
        // (d) the same on device 0's receive channel c1: device 0's transmit is in no stream, so it is admitted (RM-31 is per device and slot).
        (
            "d",
            vec![("radio.tx.c1.stream", is(Scalar::from(0))), ("radio.rx.c1.antenna", is(Scalar::from("TX/RX")))],
            vec![],
            vec![("radio.tx.c1.stream", Value::from(0)), ("radio.rx.c1.antenna", Value::from("TX/RX"))],
        ),
    ];
    for (name, constraints, rejected, applied) in &cases {
        let (m, u) = (coerced(&mock, constraints), coerced(&uhd, constraints));
        assert_eq!(m, u, "{name}: the two Providers answer alike");
        let want_rejected: Vec<(Key, String)> = rejected.iter().map(|(k, r)| (key_of(k), (*r).to_owned())).collect();
        assert_eq!(m.0, want_rejected, "{name}: rejected");
        for (k, v) in applied {
            assert_eq!(m.1.get(&key_of(k)), Some(v), "{name}: applied `{k}`");
        }
        for (k, _) in rejected {
            assert!(!m.1.contains_key(&key_of(k)), "{name}: `{k}` is not applied");
        }
    }
    // (e) RM-32 over asymmetric links, both orders: the cap is the least link, 1 GbE = 100 MB/s. 20 MS/s on each of two streams is 160 MB/s; one stream alone is 80 MB/s.
    for gbps in [[1, 10], [10, 1]] {
        let (mock, uhd) = both(links(&gbps));
        let two_streams =
            [("radio.rx.c0.stream", is(Scalar::from(0))), ("radio.rx.c1.stream", is(Scalar::from(1))), ("radio.rx.s0.sample_rate_hz", rate(20e6)), ("radio.rx.s1.sample_rate_hz", rate(20e6))];
        let alone = [("radio.rx.c0.stream", is(Scalar::from(0))), ("radio.rx.s0.sample_rate_hz", rate(20e6))];
        for provider in [&mock as &dyn Provider, &uhd as &dyn Provider] {
            let (rejected, applied) = coerced(provider, &two_streams);
            assert_eq!(rejected, [(key_of("radio.rx.s0.sample_rate_hz"), "RM-32: rx needs 160000000 B/s, one link carries 100000000".to_owned())], "{gbps:?}");
            assert!(!applied.contains_key(&key_of("radio.rx.s0.sample_rate_hz")));
            let (rejected, applied) = coerced(provider, &alone);
            assert!(rejected.is_empty(), "{gbps:?}: {rejected:?}");
            assert_eq!(applied[&key_of("radio.rx.s0.sample_rate_hz")], Value::num(20e6).unwrap(), "{gbps:?}");
        }
        assert_eq!(coerced(&mock, &two_streams), coerced(&uhd, &two_streams), "{gbps:?}");
    }
}

#[test]
fn d3_two_devices_the_two_providers_refuse_a_layout_alike() {
    let layout = ["0:A:ubx:0", "1:A:ubx:0"];
    let strip = |message: String| message.strip_prefix("MR-2: ").or_else(|| message.strip_prefix("UR-5: ")).unwrap_or_else(|| panic!("{message}")).to_owned();
    let refusals = |selector: BTreeMap<Ident, Value>| {
        let mock = MockRadio::from_binding(&mock_two(selector.clone())).err().expect("MockRadio refuses").message;
        let uhd = uhd_radio(&uhd_two(selector), ["UBX", "UBX"]).err().expect("the UHD Module refuses").message;
        (strip(mock), strip(uhd))
    };
    // An element that names device 2, and a shared list of one entry: one text, the count named.
    let (mock, uhd) = refusals(selector_of(&["2:A:ubx:0"], &[], &[]));
    assert_eq!(mock, uhd);
    assert!(mock.contains("names timekeeper 2; this binding has 2 device(s), numbered 0 to 1"), "{mock}");
    let (mock, uhd) = refusals(selector_of(&layout, &layout, &[("link_gbps", ints(&[10]))]));
    assert_eq!(mock, uhd);
    assert_eq!(mock, "the layout's `link_gbps` has 1 entries; this binding has 2 timekeepers, one entry each");
    // The UHD Module has no `devices`: the device count is `args`.
    let with_devices = selector_of(&layout, &layout, &[("devices", Value::from(2))]);
    let message = uhd_radio(&uhd_two(with_devices), ["UBX", "UBX"]).err().expect("the UHD Module refuses `devices`").message;
    assert_eq!(message, "UR-5: unsupported selector key `devices`");
}

#[test]
fn d3_the_two_providers_choose_one_nearest_value() {
    let elements = vec!["0:A:ubx:0".to_owned()];
    let selector = ezsdr_acceptance::layout::x3xx_selector(&elements, &elements);
    let mock = MockRadio::from_binding(&mock_binding(selector.clone())).unwrap();
    let device = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, front_ends: vec!["UBX"], ..FakeConfig::default() })) as Arc<dyn ezsdr_radio_uhd::Device>;
    let uhd = UhdRadio::from_binding(&uhd_binding(selector), ezsdr_radio_uhd::Bundle::one(device)).unwrap();
    let num = |x: f64| Scalar::try_from(x).unwrap();
    for (name, value, max, want) in [("radio.rx.c0.gain_db", 20.25, None, 20.0), ("radio.rx.c0.gain_db", 20.4, Some(20.2), 20.0), ("radio.tx.c0.frequency_hz", 2.45e9, Some(2.4e9), 2.4e9)] {
        let key = Key::parse(name).unwrap();
        let constraint = Constraint::Nearest { value: num(value), min: None, max: max.map(num) };
        for provider in [&mock as &dyn Provider, &uhd as &dyn Provider] {
            let request = Requested { resource: provider.instance().id.clone(), constraints: BTreeMap::from([(key.clone(), constraint.clone())]) };
            let report = provider.coerce(&request).unwrap();
            assert!(report.rejected.is_empty() && report.coercions.is_empty(), "{report:?}");
            assert_eq!(report.applied[&key], Value::num(want).unwrap(), "{name}");
        }
    }
}
