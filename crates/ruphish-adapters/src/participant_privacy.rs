//! Rebuild metadata through the closed observation representation.
use ruphish_domain::events::{DeliveryCode, Metadata, Resolution};
use serde_json::Value;

/// Unknown keys, malformed types and arbitrary payloads never cross this boundary.
pub(crate) fn details(source: &str) -> String {
    let Ok(Value::Object(value)) = serde_json::from_str(source) else {
        return String::new();
    };
    let action = value
        .get("action")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok());
    let actor = action
        .as_ref()
        .and_then(|_| value.get("actor").and_then(Value::as_u64));
    let safe = Metadata {
        username_present: value.get("username_present").and_then(Value::as_bool),
        password_present: value.get("password_present").and_then(Value::as_bool),
        code: value
            .get("code")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok()),
        action,
        actor,
    };
    encode(&safe).unwrap_or_default()
}

/// Stored form of closed metadata; an observation without fields is stored empty.
pub(crate) fn encode(metadata: &Metadata) -> Result<String, serde_json::Error> {
    let text = serde_json::to_string(metadata)?;
    Ok(if text == "{}" { String::new() } else { text })
}

/// Classify a stable delivery reason; reasons outside the closed schema are not recorded.
pub(crate) fn delivery_code(code: &str) -> Option<DeliveryCode> {
    serde_json::from_value(Value::String(code.to_owned())).ok()
}

/// Classify a validated reconciliation action for the closed schema.
pub(crate) fn resolution(action: &str) -> Option<Resolution> {
    serde_json::from_value(Value::String(action.to_owned())).ok()
}

/// Decode only the closed request categories, independently of editable event metadata.
pub(crate) fn client(
    source: Option<&str>,
) -> Result<Option<ruphish_domain::events::client_info::Info>, ruphish_application::resources::Error>
{
    source
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| ruphish_application::resources::Error::Internal)
}
