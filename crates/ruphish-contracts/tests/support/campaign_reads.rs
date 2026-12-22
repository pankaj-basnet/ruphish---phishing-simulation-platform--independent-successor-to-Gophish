use super::*;
use serde_json::{Value, json};

fn snapshots() -> Value {
    serde_json::from_str(include_str!("../campaign-read-snapshots.json")).unwrap()
}

fn identified_events(results: &Results) -> &[ResultEvent] {
    match &results.rows {
        ResultRows::Identified { events, .. } => events,
        ResultRows::Pseudonymous { .. } => panic!("identified fixture"),
    }
}

/// The analysis fixture as a pseudonymous campaign reports it.
fn pseudonymous_analysis() -> Value {
    let mut value = snapshots()["analysis"].clone();
    let object = value.as_object_mut().unwrap();
    object.remove("recipients");
    object.insert("reporting_mode".into(), json!("pseudonymous"));
    let participant = json!({
        "reference": "0f3c9a1b2d4e5f60718293a4b5c6d7e8",
        "number": 1,
        "label": "participant-1@pseudonymous.invalid"
    });
    object.insert(
        "participants".into(),
        json!([{"participant": participant, "delivery": "accepted", "counts": {"accepted": 1, "opened": 1, "clicked": 0, "submitted": 0, "reported": 0}}]),
    );
    for event in object["events"].as_array_mut().unwrap() {
        let event = event.as_object_mut().unwrap();
        for identity in ["email", "recipient_id", "client"] {
            event.remove(identity);
        }
        event.insert("participant".into(), participant.clone());
    }
    value
}

#[test]
fn pseudonymous_results_carry_pseudonyms_and_never_identity_fields() {
    let decoded: Results = serde_json::from_value(pseudonymous_analysis()).unwrap();
    let ResultRows::Pseudonymous {
        participants,
        events,
    } = &decoded.rows
    else {
        panic!("pseudonymous rows");
    };
    assert_eq!(
        participants[0].participant.label,
        "participant-1@pseudonymous.invalid"
    );
    assert!(events.iter().all(|event| event.participant.is_some()));
    let encoded = serde_json::to_value(&decoded).unwrap();
    assert_eq!(encoded["reporting_mode"], "pseudonymous");
    for row in encoded["participants"].as_array().unwrap() {
        assert!(row.get("email").is_none() && row.get("name").is_none() && row.get("id").is_none());
    }
    for event in encoded["events"].as_array().unwrap() {
        for identity in ["email", "recipient_id", "client"] {
            assert!(event.get(identity).is_none(), "{identity}");
        }
    }
    // A pseudonymous page cannot be read as identified, nor carry recipients.
    let mut mixed = pseudonymous_analysis();
    mixed["reporting_mode"] = json!("identified");
    assert!(serde_json::from_value::<Results>(mixed).is_err());
    let mut untagged = pseudonymous_analysis();
    untagged.as_object_mut().unwrap().remove("reporting_mode");
    assert!(serde_json::from_value::<Results>(untagged).is_err());
}

#[test]
fn pseudonymous_campaign_details_have_no_place_for_identity() {
    use crate::campaign::details::Audience;
    let participant =
        json!({"reference":"a".repeat(32),"number":1,"label":"participant-1@pseudonymous.invalid"});
    let event = json!({"campaign_id":3,"participant":participant,"time":"2026-10-19T13:26:28Z","message":"Clicked Link","details":""});
    let details = json!({
        "reporting_mode":"pseudonymous",
        "participants":[{"participant":participant,"status":"Clicked Link","reported":false,"send_date":null,"modified_date":null}],
        "timeline":[event]
    });
    let decoded: Audience = serde_json::from_value(details.clone()).unwrap();
    assert_eq!(serde_json::to_value(&decoded).unwrap(), details);
    // Identity supplied beside the pseudonym is not retained by the contract.
    let mut leaking = details.clone();
    leaking["groups"] = json!([{"id":1}]);
    leaking["results"] = json!([{"id":"rid","email":"ada@example.test"}]);
    leaking["timeline"][0]["email"] = json!("ada@example.test");
    leaking["participants"][0]["email"] = json!("ada@example.test");
    let decoded: Audience = serde_json::from_value(leaking).unwrap();
    assert_eq!(serde_json::to_value(&decoded).unwrap(), details);
    let mut untagged = details;
    untagged.as_object_mut().unwrap().remove("reporting_mode");
    assert!(serde_json::from_value::<Audience>(untagged).is_err());
}

#[test]
fn delivery_rows_state_whether_they_name_a_participant() {
    let mut value = snapshots()["delivery"].clone();
    value["items"][0]["participant"] = json!(null);
    let delivery: Delivery = serde_json::from_value(value.clone()).unwrap();
    assert!(delivery.items[0].participant.is_none());
    value["items"][0]
        .as_object_mut()
        .unwrap()
        .remove("participant");
    assert!(serde_json::from_value::<Delivery>(value).is_err());
}

#[test]
fn incomplete_campaign_snapshots_are_errors_instead_of_empty_lists_or_zero_metrics() {
    let fixture = snapshots();
    assert_eq!(
        serde_json::from_value::<Directory>(fixture["directory"].clone())
            .unwrap()
            .items
            .len(),
        4
    );
    assert_eq!(
        serde_json::from_value::<Results>(fixture["analysis"].clone())
            .unwrap()
            .summary
            .progression
            .values(),
        [1, 1, 1, 1, 0]
    );
    for kind in ["directory", "delivery", "analysis"] {
        for key in fixture[kind].as_object().unwrap().keys() {
            let mut broken = fixture[kind].clone();
            broken.as_object_mut().unwrap().remove(key);
            let rejected = match kind {
                "directory" => serde_json::from_value::<Directory>(broken).is_err(),
                "delivery" => serde_json::from_value::<Delivery>(broken).is_err(),
                _ => serde_json::from_value::<Results>(broken).is_err(),
            };
            assert!(rejected, "{kind}.{key}");
        }
    }
    let mut broken = fixture["analysis"].clone();
    broken["progression"] = json!([1, 1]);
    assert!(serde_json::from_value::<Results>(broken).is_err());
    let mut broken = fixture["analysis"].clone();
    broken["recipients"][0]
        .as_object_mut()
        .unwrap()
        .remove("counts");
    assert!(serde_json::from_value::<Results>(broken).is_err());
}

#[test]
fn sparse_counts_and_explicit_empty_pages_remain_valid() {
    let fixture = snapshots();
    let delivery: Delivery = serde_json::from_value(fixture["delivery"].clone()).unwrap();
    assert_eq!(
        delivery
            .counts
            .get(&ruphish_domain::campaign::DeliveryState::Accepted),
        Some(&1)
    );
    assert!(
        !delivery
            .counts
            .contains_key(&ruphish_domain::campaign::DeliveryState::Failed)
    );
    let empty: Directory = serde_json::from_value(json!({"items":[],"next_after":null})).unwrap();
    assert!(empty.items.is_empty());
    assert!(empty.next_after.is_none());
    let mut value = fixture["analysis"].clone();
    value["progression"] = json!({"accepted":0,"opened":0,"clicked":0,"submitted":0,"reported":0});
    assert_eq!(
        serde_json::from_value::<Results>(value)
            .unwrap()
            .summary
            .progression
            .values(),
        [0; 5]
    );
}

#[test]
fn draft_null_selections_are_distinct_from_missing_read_fields() {
    let value = json!({"created_at":null,"created_by":null,"edited_by":null,"edited_at":null,"id":1, "revision":1,"step":0,"created":null,"modified":null,"campaign_id":null,"status":"draft", "configuration":{"name":"","url":"","selection":{"groups":[],"template":{"id":0},"page":{"id":0},"smtp":{"id":0}},"policy":null,"launch_local":null,"send_by_local":null}});
    assert!(serde_json::from_value::<Draft>(value.clone()).is_ok());
    for key in [
        "name",
        "url",
        "selection",
        "policy",
        "launch_local",
        "send_by_local",
    ] {
        let mut broken = value.clone();
        broken["configuration"].as_object_mut().unwrap().remove(key);
        assert!(serde_json::from_value::<Draft>(broken).is_err(), "{key}");
    }
}

#[test]
fn saved_draft_structure_is_complete_even_when_values_are_unfinished() {
    use ruphish_domain::campaign::draft::Configuration as Input;
    // Incomplete writes are legitimate; confirmed reads must spell out their defaults.
    let input: Input = serde_json::from_value(json!({})).unwrap();
    assert!(serde_json::from_value::<draft::Configuration>(json!({})).is_err());
    assert_eq!(
        serde_json::to_value(draft::Configuration::from(&input)).unwrap(),
        json!({"name":"","url":"","selection":{"groups":[],"template":{"id":0},"page":{"id":0},"smtp":{"id":0}},"policy":null,"launch_local":null,"send_by_local":null})
    );
    let saved = json!({
        "name":"", "url":"", "selection":{"groups":[{"id":0}],"template":{"id":0},"page":{"id":0},"smtp":{"id":0}},
        "policy":{"track_opens":true,"redirect_url":"","learning_page_id":7},
        "launch_local":{"local":"","time_zone":"Europe/Berlin"},
        "send_by_local":{"local":"2035-01-02T12:00","time_zone":""}
    });
    let input: Input = serde_json::from_value(saved.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(draft::Configuration::from(&input)).unwrap(),
        saved
    );
    let confirmed: draft::Configuration = serde_json::from_value(saved.clone()).unwrap();
    // This is the editor boundary: complete reads remain usable as unfinished input.
    let reopened: Input = serde_json::from_value(serde_json::to_value(confirmed).unwrap()).unwrap();
    assert_eq!(reopened, input);
    let mut unresolved = saved.clone();
    unresolved["policy"] = json!({"track_opens":false,"redirect_url":null});
    let input: Input = serde_json::from_value(unresolved.clone()).unwrap();
    assert!(input.validate());
    let confirmed = serde_json::to_value(draft::Configuration::from(&input)).unwrap();
    assert_eq!(confirmed, unresolved);
    assert!(serde_json::from_value::<draft::Configuration>(confirmed).is_ok());
    for (object, field) in [
        ("/selection", "groups"),
        ("/selection", "template"),
        ("/selection", "page"),
        ("/selection", "smtp"),
        ("/selection/groups/0", "id"),
        ("/selection/template", "id"),
        ("/selection/page", "id"),
        ("/selection/smtp", "id"),
        ("/policy", "redirect_url"),
        ("/policy", "track_opens"),
        ("/launch_local", "local"),
        ("/launch_local", "time_zone"),
        ("/send_by_local", "local"),
        ("/send_by_local", "time_zone"),
    ] {
        let mut broken = saved.clone();
        broken
            .pointer_mut(object)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(
            serde_json::from_value::<draft::Configuration>(broken).is_err(),
            "{object}/{field}"
        );
    }
    for object in [
        "",
        "/selection",
        "/selection/groups/0",
        "/selection/template",
        "/policy",
        "/launch_local",
        "/send_by_local",
    ] {
        let mut broken = saved.clone();
        broken.pointer_mut(object).unwrap()["unexpected"] = json!(true);
        assert!(
            serde_json::from_value::<draft::Configuration>(broken).is_err(),
            "{object}"
        );
    }
}

#[test]
fn named_metrics_and_classified_observations_reject_missing_or_unknown_values() {
    let fixture = snapshots()["analysis"].clone();
    let decoded: Results = serde_json::from_value(fixture.clone()).unwrap();
    let observed = [
        Some(1792415923),
        Some(1792416283),
        Some(1792416388),
        Some(1792416549),
        None,
    ];
    assert_eq!(decoded.summary.first_observed.values(), observed);
    assert_eq!(decoded.summary.last_observed.values(), observed);
    for field in ["accepted", "opened", "clicked", "submitted", "reported"] {
        let mut broken = fixture.clone();
        broken["totals"].as_object_mut().unwrap().remove(field);
        assert!(
            serde_json::from_value::<Results>(broken).is_err(),
            "missing {field}"
        );
        for times in ["first_observed", "last_observed"] {
            let mut broken = fixture.clone();
            broken[times].as_object_mut().unwrap().remove(field);
            assert!(
                serde_json::from_value::<Results>(broken).is_err(),
                "missing {times}.{field}"
            );
        }
    }
    for pointer in [
        "/status",
        "/recipients/0/delivery",
        "/events/0/source",
        "/events/0/kind/value",
    ] {
        let mut broken = fixture.clone();
        *broken.pointer_mut(pointer).unwrap() = json!("unrecognized");
        assert!(
            serde_json::from_value::<Results>(broken).is_err(),
            "{pointer}"
        );
    }
    let mut missing_edited = fixture.clone();
    missing_edited["events"][0]
        .as_object_mut()
        .unwrap()
        .remove("edited");
    assert!(serde_json::from_value::<Results>(missing_edited).is_err());
    for edited in [json!(false), json!(true)] {
        let mut value = fixture.clone();
        value["events"][0]["edited"] = edited.clone();
        let decoded: Results = serde_json::from_value(value).unwrap();
        assert_eq!(json!(identified_events(&decoded)[0].edited), edited);
    }
    for invalid in [Value::Null, json!(0), json!("false")] {
        let mut value = fixture.clone();
        value["events"][0]["edited"] = invalid;
        assert!(serde_json::from_value::<Results>(value).is_err());
    }
    for present in [Value::Null, json!(false), json!(true)] {
        let mut value = fixture.clone();
        value["events"][0]["username_present"] = present.clone();
        let decoded: Results = serde_json::from_value(value).unwrap();
        assert_eq!(
            json!(identified_events(&decoded)[0].username_present),
            present
        );
    }
    for invalid in [json!("entered-user"), json!(1), json!({"value":"private"})] {
        let mut value = fixture.clone();
        value["events"][0]["username_present"] = invalid;
        assert!(serde_json::from_value::<Results>(value).is_err());
    }
    let mut imported = fixture;
    imported["events"][0]["kind"] = json!({"type":"historical","value":"Proxied request"});
    let value: Results = serde_json::from_value(imported).unwrap();
    assert_eq!(
        identified_events(&value)[0].kind,
        ruphish_domain::events::RecordedKind::Historical("Proxied request".into())
    );
}

#[test]
fn lifecycle_transport_and_history_states_cannot_be_interchanged() {
    let fixture = snapshots();
    for (pointer, invalid) in [
        ("/campaign/status", "draft"),
        ("/campaign/status", "accepted"),
        ("/items/0/state", "Completed"),
        ("/items/0/state", "historical"),
        ("/items/0/state", "abandoned"),
    ] {
        let mut value = fixture["delivery"].clone();
        *value.pointer_mut(pointer).unwrap() = json!(invalid);
        assert!(
            serde_json::from_value::<Delivery>(value).is_err(),
            "{pointer}: {invalid}"
        );
    }
    let mut value = fixture["delivery"].clone();
    value["counts"]["invented"] = json!(1);
    assert!(serde_json::from_value::<Delivery>(value).is_err());
    for (kind, status, valid) in [
        ("draft", "draft", true),
        ("draft", "launched", true),
        ("campaign", "Completed", true),
        ("campaign", "Emails Sent", true),
        ("draft", "Completed", false),
        ("draft", "Draft", false),
        ("draft", "Launched", false),
        ("campaign", "draft", false),
        ("invented", "draft", false),
    ] {
        let mut value = fixture["directory"]["items"][0].clone();
        value["kind"] = json!(kind);
        value["status"] = json!(status);
        assert_eq!(
            serde_json::from_value::<DirectoryRow>(value).is_ok(),
            valid,
            "{kind}: {status}"
        );
    }
    use ruphish_domain::campaign::AttemptState;
    assert_eq!(
        serde_json::from_value::<AttemptState>(json!("abandoned")).unwrap(),
        AttemptState::Abandoned
    );
    assert!(serde_json::from_value::<AttemptState>(json!("ready")).is_err());
    // Every recipient has a delivery state; neither null nor absence is accepted.
    let mut value = fixture["analysis"].clone();
    let mut null = value.clone();
    null["recipients"][0]["delivery"] = Value::Null;
    assert!(serde_json::from_value::<Results>(null).is_err());
    value["recipients"][0]
        .as_object_mut()
        .unwrap()
        .remove("delivery");
    assert!(serde_json::from_value::<Results>(value).is_err());
}
