//! `connect`'s `session_spec` and `inputs` (Phase 10 stage F2, spec 16 EA-4, EA-10, EA-10c): the request's own documents are parsed before the Session
//! directory is made and any device opens; what the Kernel's validator refuses is a Run that ended with a Manifest.

use super::*;

/// A `connect` of the default profile on one radio's receive stream.
fn connect_spec(server: &mut Server, session_spec: Option<serde_json::Value>, inputs: Vec<u64>, body: Vec<u8>) -> Handled {
    handle(server, Request::Connect { profile: None, initial: rx0(), session_spec, inputs, capture_memory_bytes: None }, body)
}

/// A `connect` on the UHD profile of a tracked opener, so that a device opened is counted.
fn connect_uhd(server: &mut Server, dir: &Path, session_spec: Option<serde_json::Value>, inputs: Vec<u64>, body: Vec<u8>) -> Handled {
    handle(server, Request::Connect { profile: Some(uhd_profile(dir)), initial: rx0(), session_spec, inputs, capture_memory_bytes: None }, body)
}

/// Whether the runs directory holds nothing: no Session directory was made.
fn runs_is_empty(runs: &Path) -> bool {
    !runs.exists() || std::fs::read_dir(runs).unwrap().next().is_none()
}

fn an_input(id: &str, bytes: &[u8]) -> serde_json::Value {
    let hash = ezsdr_kernel::hash::ContentHash::of_bytes(bytes);
    json!({ "id": id, "kind": "ezsdr.input", "uri": format!("mem:{hash}"), "hash": hash, "size_bytes": bytes.len() })
}

#[test]
fn connect_without_session_spec_is_byte_identical_to_today() {
    // The Manifest's spec hash of a `connect` that names no `session_spec` is the one the server made before stage F (golden taken at cdcfede6, and again when `ResourceReq.needs`, pre-freeze A9, and `ResourceReq.extensions`, D13, left the Spec); an empty fragment adds nothing either.
    let hash_of = |session_spec: Option<serde_json::Value>| {
        let temp = TempDir::new("spec-golden");
        let mut server = greeted(&temp.0);
        assert!(matches!(ok(connect_spec(&mut server, session_spec, Vec::new(), Vec::new())), Response::Connected { .. }));
        let (manifest, _) = finish(&mut server);
        manifest.spec.hash.to_string()
    };
    let absent = hash_of(None);
    assert_eq!(absent, GOLDEN_IMPLICIT_SPEC_HASH);
    assert_eq!(hash_of(Some(json!({ "version": 1 }))), absent);
}

/// The implicit Spec's hash of `connect` with the default profile and `rx0()`.
const GOLDEN_IMPLICIT_SPEC_HASH: &str = "sha256:752f37d4126d54cdd99e403e7970e5c10aad1067542ea9550de19ba3c97088c7";

#[test]
fn connect_with_a_broken_session_spec_is_refused_before_any_device_is_opened() {
    let broken = [
        ("no version", json!({})),
        ("an unknown key", json!({ "version": 1, "bogus": 1 })),
        ("outputs", json!({ "version": 1, "outputs": [] })),
        ("version zero", json!({ "version": 0 })),
        ("a placement in a component", json!({ "version": 1, "graph": { "components": { "c": { "placement": {} } } } })),
    ];
    for (what, document) in broken {
        let temp = TempDir::new("broken-session-spec");
        let runs = temp.0.join("runs");
        let (config, opens) = spec_run::tracked(&runs);
        let mut server = Server::new(config);
        ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
        let handled = connect_uhd(&mut server, &temp.0, Some(document), Vec::new(), Vec::new());
        assert!(handled.exit, "{what}: a refused connect ends the server (EA-10c)");
        assert_eq!(err(handled).kind, ErrorKind::Refused, "{what}");
        assert_eq!(opens.count(), 0, "{what}: no device was opened");
        assert!(runs_is_empty(&runs), "{what}: no Session directory was made");
    }
}

#[test]
fn connect_inputs_framing() {
    // A size list that does not add up to the body is a protocol error, not a refusal, and it comes before the directory (`split_inputs` is the same function `run` uses).
    let cases: Vec<(&str, Vec<u64>, Vec<u8>)> = vec![
        ("sizes longer than the body", vec![4, 4], vec![0; 7]),
        ("sizes shorter than the body", vec![4], vec![0; 5]),
        ("an overflowing sum", vec![u64::MAX, 2], vec![0; 1]),
        ("inputs and no body", vec![3], Vec::new()),
        ("a body and no inputs", Vec::new(), vec![0; 3]),
    ];
    for (what, sizes, body) in cases {
        let temp = TempDir::new("connect-framing");
        let runs = temp.0.join("runs");
        let (config, opens) = spec_run::tracked(&runs);
        let mut server = Server::new(config);
        ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
        let handled = connect_uhd(&mut server, &temp.0, Some(json!({ "version": 1 })), sizes, body);
        assert!(handled.exit, "{what}");
        let error = err(handled);
        assert_eq!(error.kind, ErrorKind::Protocol, "{what}: {}", error.message);
        assert_eq!(opens.count(), 0, "{what}");
        assert!(runs_is_empty(&runs), "{what}: no Session directory was made");
    }
    // A zero-length slice is allowed when the sizes add up (`split_inputs` takes it).
    let temp = TempDir::new("connect-framing-zero");
    let mut server = greeted(&temp.0);
    let session_spec = json!({ "version": 1, "inputs": [an_input("w", b"abc")] });
    assert!(matches!(ok(connect_spec(&mut server, Some(session_spec), vec![0, 3], b"abc".to_vec())), Response::Connected { .. }));
}

#[test]
fn connect_inputs_two_unequal_payloads_and_a_wrong_payload() {
    let (first, second) = (vec![1u8; 6], vec![2u8; 10]);
    let session_spec = json!({ "version": 1, "inputs": [an_input("one", &first), an_input("two", &second)] });
    let temp = TempDir::new("connect-two-inputs");
    let mut server = greeted(&temp.0);
    let body = [first.clone(), second.clone()].concat();
    assert!(matches!(ok(connect_spec(&mut server, Some(session_spec.clone()), vec![6, 10], body)), Response::Connected { .. }));
    let (manifest, _) = finish(&mut server);
    let refs: Vec<_> = manifest.inputs.iter().map(|input| (input.id.to_string(), input.hash.clone(), input.size_bytes)).collect();
    use ezsdr_kernel::hash::ContentHash;
    assert_eq!(refs, vec![("one".to_owned(), ContentHash::of_bytes(&first), 6), ("two".to_owned(), ContentHash::of_bytes(&second), 10)]);
    // The right length with other bytes: KC-9 ends the Run, with a Manifest.
    let temp = TempDir::new("connect-wrong-payload");
    let mut server = greeted(&temp.0);
    let body = [first, vec![3u8; 10]].concat();
    let handled = connect_spec(&mut server, Some(session_spec), vec![6, 10], body);
    assert!(handled.exit);
    let error = err(handled);
    assert_eq!(error.kind, ErrorKind::Ended, "{}", error.message);
    assert!(matches!(&error.termination, Some(Termination::Failed { reason, .. }) if reason.contains("KC-9")), "{:?}", error.termination);
    assert!(server.dir().unwrap().join("manifest.json").exists());
}

#[test]
fn connect_needs_a_body_only_when_it_declares_inputs() {
    // No body, no `inputs`: as before.
    let temp = TempDir::new("connect-body-plain");
    let mut server = greeted(&temp.0);
    assert!(matches!(ok(connect_spec(&mut server, None, Vec::new(), Vec::new())), Response::Connected { .. }));
    // A body without `inputs` is `protocol`, as for `run_child`.
    let temp = TempDir::new("connect-body-stray");
    let mut server = greeted(&temp.0);
    assert_eq!(err(connect_spec(&mut server, None, Vec::new(), vec![1, 2, 3])).kind, ErrorKind::Protocol);
}

#[test]
fn connect_inputs_with_session_spec_absent_keeps_no_orphan_bytes() {
    // Bytes whose ref no `session_spec` declares are not a Run's inputs (KC-9: the store keeps only what the Spec declares), as for `run`: the Manifest lists none.
    let temp = TempDir::new("connect-orphan");
    let mut server = greeted(&temp.0);
    assert!(matches!(ok(connect_spec(&mut server, None, vec![3], b"abc".to_vec())), Response::Connected { .. }));
    let (manifest, _) = finish(&mut server);
    assert!(manifest.inputs.is_empty(), "{:?}", manifest.inputs);
}

#[test]
fn ea_06_the_connect_frame_names_session_spec_and_inputs_and_nothing_else() {
    let frame = json!({ "op": "connect", "session_spec": { "version": 1 }, "inputs": [] });
    assert!(matches!(serde_json::from_value::<Request>(frame), Ok(Request::Connect { session_spec: Some(_), .. })));
    let unknown = json!({ "op": "connect", "session_specs": {} });
    assert!(serde_json::from_value::<Request>(unknown).is_err(), "deny_unknown_fields");
    let schema = serde_json::to_string(&ezsdr_server::protocol::document_schemas()["request_frame"]).unwrap();
    assert!(schema.contains("session_spec") && schema.contains("inputs"));
}

#[test]
fn connect_does_not_change_the_response_shape() {
    let temp = TempDir::new("connect-shape");
    let mut server = greeted(&temp.0);
    let reply = ok(connect_spec(&mut server, Some(json!({ "version": 1 })), Vec::new(), Vec::new()));
    let keys: std::collections::BTreeSet<String> = serde_json::to_value(reply).unwrap().as_object().unwrap().keys().cloned().collect();
    let expected = ["op", "capture_memory_bytes", "channels", "dir", "effective", "envelopes", "event_kinds", "now", "profile", "root_epoch", "root_rate", "run", "start_instant", "streams"];
    assert_eq!(keys, expected.iter().map(|key| key.to_string()).collect());
}

#[test]
fn ea_10a_channels_out_of_order_are_refused_before_a_directory_or_a_device() {
    for (what, initial, wanted) in [
        (
            "numbers, rx",
            init_of("radio", vec![stream_of(0, vec![ChannelRef::Number(1), ChannelRef::Number(0)])], vec![]),
            ["rx stream 0 lists its channels as [1, 0], but", "write [0, 1].", "index the result (y[[1, 0]])"],
        ),
        (
            "names, rx",
            init_of("radio", vec![stream_of(0, vec![name_ref("side"), name_ref("loop-rx")])], vec![]),
            ["as ['side', 'loop-rx'] (channel numbers [1, 0])", "write ['loop-rx', 'side'].", "reorder the rx list"],
        ),
        (
            "mixed, tx",
            init_of("radio", vec![], vec![stream_of(0, vec![ChannelRef::Number(1), name_ref("loop-tx")])]),
            ["tx stream 0 lists its channels as [1, 'loop-tx']", "write ['loop-tx', 1].", "index the waveform (x[[1, 0]])"],
        ),
    ] {
        let temp = TempDir::new("order");
        let runs = temp.0.join("runs");
        let (config, opens) = spec_run::tracked(&runs);
        let mut server = Server::new(config);
        ok(handle(&mut server, Request::Hello { protocol: 2 }, Vec::new()));
        // A real radio's profile: a Mock opens no device, so its count would stay 0 whenever the refusal came.
        let mut profile = uhd_profile(&temp.0);
        profile["bindings"]["radio"]["selector"]["rx"] = json!(["0:A:ubx:0#loop-rx", "0:B:ubx:0#side"]);
        profile["bindings"]["radio"]["selector"]["tx"] = json!(["0:A:ubx:0#loop-tx", "0:B:ubx:0"]);
        let error = connect_refused(&mut server, profile, initial);
        assert_eq!(error.kind, ErrorKind::Refused, "{what}");
        for part in wanted {
            assert!(error.message.contains(part), "{what}: {}", error.message);
        }
        assert_eq!(opens.count(), 0, "{what}: no device was opened");
        assert!(runs_is_empty(&runs), "{what}: no Session directory was made");
    }
}
