use super::*;
use serde_json::{Value, json};

const V1: &str = include_str!("fixtures/v1.json");

#[test]
fn v1_records_round_trip_before_their_references_arrive() {
    let records: [Record; 5] = serde_json::from_str(V1).unwrap();
    assert_eq!(
        serde_json::to_value(&records).unwrap(),
        serde_json::from_str::<Value>(V1).unwrap()
    );

    let [restore, forget, correction, first, second] = records.each_ref().map(Record::entry);
    assert_eq!(first.capture.activity_id, second.capture.activity_id);
    let Operation::Remember { supersedes, .. } = &correction.operation else {
        panic!()
    };
    assert_eq!(supersedes, &BTreeSet::from([first.id, second.id]));
    assert_eq!(forget.operation, Operation::Forget { memory: second.id });
    let Operation::Restore { forgets } = &restore.operation else {
        panic!()
    };
    assert!(forgets.contains(&forget.id));
    assert_eq!(forgets.len(), 2);
}

#[test]
fn captures_are_independent_and_retries_keep_their_identity() {
    let capture = Capture {
        activity_id: ActivityId(NonNilUuid::new_v4()),
        captured_at_ms: 1700000000000,
        authorization: Authorization::Autonomous,
        sources: vec![],
    };
    let remember = |markdown: &str| {
        Record::new(
            capture.clone(),
            Operation::Remember {
                markdown: markdown.into(),
                author: Author::AgentInference,
                scope: Scope::Global,
                supersedes: BTreeSet::new(),
            },
        )
    };
    assert!(remember("  ").is_err());
    let first = remember("Prefer concise replies.").unwrap();
    let second = remember("Prefer concise replies.").unwrap();
    assert_ne!(first.entry().id, second.entry().id);
    let wire = serde_json::to_value(&first).unwrap();
    assert_eq!(wire["capture"]["authorization"], "autonomous");
    let retry: Record = serde_json::from_value(wire).unwrap();
    assert_eq!(retry, first);
}

#[test]
fn reject_invalid_records_and_unknown_semantics() {
    let records: Value = serde_json::from_str(V1).unwrap();
    let base = &records[2];
    let id = &base["id"];
    for (path, invalid) in [
        ("/version", json!("v2")),
        ("/id", json!("")),
        ("/capture/activity_id", json!(null)),
        ("/capture/authorization", json!("implicit")),
        ("/capture/sources", json!([{}])),
        ("/capture/sources", json!([{"model":" "} ])),
        ("/capture/sources", json!([{"reference": ""}])),
        (
            "/capture/sources",
            json!([{"item_id": "example-item", "reference": " \t"}]),
        ),
        ("/operation", json!({"erase": {"memory": records[4]["id"]}})),
        ("/operation", json!({"forget":{"memory":id}})),
        ("/operation", json!({"restore":{"forgets":[id]}})),
        ("/operation", json!({"restore":{"forgets":[]}})),
        ("/operation/remember/markdown", json!(" \n\t")),
        ("/operation/remember/supersedes", json!([id])),
        ("/operation/remember/scope", json!("private")),
        ("/operation/remember/scope/projects", json!([])),
        ("/operation/remember/scope/projects", json!(["valid", " "])),
    ] {
        let mut value = base.clone();
        *value.pointer_mut(path).unwrap() = invalid;
        assert!(
            serde_json::from_value::<Record>(value.clone()).is_err(),
            "accepted {value}"
        );
    }
    for path in ["", "/capture", "/operation/remember"] {
        let mut value = base.clone();
        value.pointer_mut(path).unwrap()["hidden"] = json!(true);
        assert!(
            serde_json::from_value::<Record>(value).is_err(),
            "ignored unknown field at {path}"
        );
    }
    let mut unversioned = base.clone();
    unversioned.as_object_mut().unwrap().remove("version");
    assert!(serde_json::from_value::<Record>(unversioned).is_err());
}
