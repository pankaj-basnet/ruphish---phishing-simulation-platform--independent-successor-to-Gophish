//! Compatibility of partial preference writes and completeness of confirmed reads.
use ruphish_contracts::auth::{BrowserSession, PreferenceUpdate, Preferences};
use serde_json::json;

#[test]
fn preference_replacements_default_the_offset_only_when_omitted() {
    let omitted: PreferenceUpdate = serde_json::from_value(json!({"language": "de"})).unwrap();
    assert!(omitted.show_utc_offset);
    assert_eq!(omitted.time_zone, None);
    let hidden: PreferenceUpdate =
        serde_json::from_value(json!({"show_utc_offset": false})).unwrap();
    assert!(!hidden.show_utc_offset);
    for invalid in [json!(null), json!("false")] {
        assert!(
            serde_json::from_value::<PreferenceUpdate>(json!({"show_utc_offset": invalid}))
                .is_err()
        );
    }
}

#[test]
fn confirmed_preferences_require_each_field_in_standalone_and_session_reads() {
    let confirmed = json!({"language": null, "format_locale": null, "time_zone": null, "show_utc_offset": false});
    let mut session = json!({"csrf_token":"test", "user":null, "actor":null, "features":null});
    assert!(serde_json::from_value::<BrowserSession>(session.clone()).is_err());
    session["preferences"] = confirmed.clone();
    let prefs: Preferences = serde_json::from_value(confirmed.clone()).unwrap();
    assert_eq!(prefs.language, None);
    assert!(!prefs.show_utc_offset);
    assert_eq!(
        serde_json::from_value::<BrowserSession>(session.clone())
            .unwrap()
            .preferences,
        prefs
    );
    for field in ["language", "format_locale", "time_zone", "show_utc_offset"] {
        let mut incomplete = confirmed.clone();
        incomplete.as_object_mut().unwrap().remove(field);
        assert!(
            serde_json::from_value::<Preferences>(incomplete.clone()).is_err(),
            "{field}"
        );
        session["preferences"] = incomplete;
        assert!(
            serde_json::from_value::<BrowserSession>(session.clone()).is_err(),
            "{field}"
        );
    }
    assert!(serde_json::from_value::<Preferences>(json!({"language": "en", "format_locale": null, "time_zone": null, "show_utc_offset": "false"})).is_err());
}
