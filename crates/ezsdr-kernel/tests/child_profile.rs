//! Phase 10 stage C′-3: the default child profile of a Session (EA-14, RS-25a). Pure on `BindingProfile`: no Run, no thread, no clock.

use ezsdr_kernel::binding::BindingProfile;
use serde_json::{Value, json};

fn module(id: &str) -> Value {
    json!({ "id": id, "version": { "major": 1, "minor": 0, "patch": 0 } })
}

fn binding(id: &str) -> Value {
    json!({ "module": module(id), "selector": {}, "profile": null })
}

fn link(from: (&str, &str), to: (&str, &str)) -> Value {
    json!({ "link": module("ezsdr.test.link"), "from": { "component": from.0, "port": from.1 }, "to": { "component": to.0, "port": to.1 } })
}

fn island(local: u32, executor: &str, components: &[&str]) -> Value {
    json!({ "id": { "node": 0, "local": local }, "executor": executor, "components": components.iter().map(|c| json!({ "component": c, "memory_domain": { "node": 0, "local": 0 } })).collect::<Vec<_>>() })
}

fn edge(before: &str, after: &str) -> Value {
    json!({ "before": before, "after": after })
}

/// A Session profile as stage C′ makes one: a Provider `a`, the recorder `rec` fed from it, two Islands on `exec` placing `c1` and `c2`, a third on a second executor `exec2` placing `c3`,
/// a link `b.rx0 -> c1.rx` (the removed component at the consumer end), a link `c2.out -> a.tx0` (at the producer end), the feed link `a.rx0 -> rec.in`,
/// and an order `a -> island_0`, `a -> island_1` twice, `a -> island_2`, `a -> rec`.
fn session_profile() -> Value {
    json!({
        "version": 1,
        "bindings": {
            "a": binding("test.device"),
            "b": binding("test.device"),
            "rec": { "module": module("test.capture"), "selector": {}, "profile": null, "feed": { "port": { "component": "a", "port": "rx0" }, "policy": "drop_oldest", "capacity": 4 } },
            "exec": binding("ezsdr.exec.native"),
            "exec2": binding("ezsdr.exec.native")
        },
        "authority": "a",
        "placements": {
            "islands": [island(0, "exec", &["c1"]), island(1, "exec", &["c2"]), island(2, "exec2", &["c3"])],
            "links": [link(("b", "rx0"), ("c1", "rx")), link(("c2", "out"), ("a", "tx0")), link(("a", "rx0"), ("rec", "in"))]
        },
        "environment": {
            "ezsdr.arm_order": [edge("a", "island_0"), edge("a", "island_1"), edge("a", "island_1"), edge("a", "island_2"), edge("a", "rec")],
            "ext.test.opaque": { "kept": [1, 2, 3], "as": "is" }
        }
    })
}

fn parse(doc: &Value) -> BindingProfile {
    BindingProfile::from_json(doc).expect("a profile")
}

fn child_of(doc: &Value) -> Value {
    serde_json::to_value(parse(doc).for_child_run()).unwrap()
}

#[test]
fn ea_14_the_default_child_profile_drops_what_only_a_session_places() {
    let doc = session_profile();
    let child = child_of(&doc);
    // No feed, no Island, no executor binding, no link naming a component an Island placed.
    assert!(child["bindings"].as_object().unwrap().values().all(|b| b.get("feed").is_none()), "{child}");
    assert_eq!(child["placements"]["islands"], json!([]));
    assert!(child["bindings"].get("exec").is_none() && child["bindings"].get("exec2").is_none(), "every executor binding goes with its Islands");
    assert_eq!(child["placements"]["links"], json!([link(("a", "rx0"), ("rec", "in"))]), "the link to the output stays; the ones naming a placed component go, at either end");
    // The Providers, the Sink and the Authority stay, and so does what the profile says about them.
    assert_eq!(child["bindings"]["a"], doc["bindings"]["a"]);
    assert_eq!(child["bindings"]["b"], doc["bindings"]["b"]);
    assert_eq!(child["bindings"]["rec"], binding("test.capture"));
    assert_eq!(child["authority"], doc["authority"]);
    // The order keeps what the child still has, and no other section is touched.
    assert_eq!(child["environment"]["ezsdr.arm_order"], json!([edge("a", "rec")]), "every copy of an edge naming an Island goes");
    assert_eq!(child["environment"]["ext.test.opaque"], doc["environment"]["ext.test.opaque"]);
    // Idempotent.
    assert_eq!(serde_json::to_value(parse(&child).for_child_run()).unwrap(), child);
}

#[test]
fn ea_14_the_default_child_profile_edges_of_an_island_go_whichever_end_names_it() {
    let mut doc = session_profile();
    doc["environment"]["ezsdr.arm_order"] = json!([edge("island_0", "rec"), edge("a", "island_1"), edge("a", "b"), edge("island_1", "island_0")]);
    assert_eq!(child_of(&doc)["environment"]["ezsdr.arm_order"], json!([edge("a", "b")]), "an edge goes when its `before` or its `after` names an Island, and no order is inferred through it");
    // `a -> island_0 -> b` held an order of `a` before `b` only through the Island: the child does not get it (RS-25a).
    doc["environment"]["ezsdr.arm_order"] = json!([edge("a", "island_0"), edge("island_0", "b")]);
    assert_eq!(child_of(&doc)["environment"]["ezsdr.arm_order"], json!([]));
    // A profile whose entries all named Islands keeps the section, empty: neither removed nor null.
    doc["environment"]["ezsdr.arm_order"] = json!([edge("a", "island_0"), edge("island_1", "rec")]);
    assert_eq!(child_of(&doc)["environment"]["ezsdr.arm_order"], json!([]));
}

#[test]
fn ea_14_a_malformed_arm_order_is_left_for_the_childs_plan_to_refuse() {
    // SB-39: the child's `plan` refuses it with its own text; `for_child_run` neither panics nor repairs it.
    let malformed = [
        json!("a -> b"),
        json!({ "before": "a" }),
        json!([edge("a", "island_0"), { "before": "a", "after": 3 }]),
        json!([edge("a", "island_0"), 7]),
        json!([edge("a", "island_0"), { "before": "a", "after": "rec", "x": 1 }]),
    ];
    for section in malformed {
        let mut doc = session_profile();
        doc["environment"]["ezsdr.arm_order"] = section.clone();
        assert_eq!(child_of(&doc)["environment"]["ezsdr.arm_order"], section, "{section}");
    }
}

#[test]
fn ea_14_a_profile_without_an_island_loses_its_feeds_only() {
    let mut doc = session_profile();
    doc["placements"] = json!({ "islands": [], "links": [link(("a", "rx0"), ("rec", "in"))] });
    doc["bindings"].as_object_mut().unwrap().remove("exec");
    doc["environment"]["ezsdr.arm_order"] = json!([edge("a", "rec")]);
    let mut stripped = doc.clone();
    stripped["bindings"]["rec"].as_object_mut().unwrap().remove("feed");
    assert_eq!(child_of(&doc), serde_json::to_value(parse(&stripped)).unwrap());
}
