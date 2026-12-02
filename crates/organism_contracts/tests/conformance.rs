use organism_contracts::{decode_event, migrate_event, ContractError, EventEnvelope};
use serde_json::json;

const FIXTURE: &str = include_str!("fixtures/v1/command-completed.json");

#[test]
fn golden_round_trip_preserves_identity_payload_and_extensions() {
    let value: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
    let event = decode_event(FIXTURE).unwrap();
    assert_eq!(
        event.operation_id.as_deref(),
        Some("jsh:session-17:jsh-command-8:8:1796169600081")
    );
    assert_eq!(serde_json::to_value(&event).unwrap(), value);
    assert_eq!(migrate_event(FIXTURE).unwrap(), value);
    assert_eq!(
        decode_event(&serde_json::to_string(&event).unwrap()).unwrap(),
        event
    );
}

#[test]
fn additive_event_types_and_fields_round_trip() {
    let mut event = decode_event(FIXTURE).unwrap();
    event.event_type = "FutureObservedEvent".into();
    event.extensions.insert("future".into(), json!({"v": 3}));
    let encoded = serde_json::to_string(&event).unwrap();
    assert_eq!(decode_event(&encoded).unwrap(), event);
}

#[test]
fn unknown_versions_and_missing_identity_cannot_migrate() {
    let mut value: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
    value["schema_version"] = json!(2);
    assert_eq!(
        migrate_event(&value.to_string()),
        Err(ContractError::UnsupportedVersion(2))
    );
    value.as_object_mut().unwrap().remove("schema_version");
    assert!(matches!(
        migrate_event(&value.to_string()),
        Err(ContractError::InvalidJson(_))
    ));
    value["schema_version"] = json!(1);
    value["correlation_id"] = json!(" ");
    assert_eq!(
        decode_event(&value.to_string()),
        Err(ContractError::InvalidIdentity("correlation_id"))
    );
}

#[test]
fn duplicate_wire_identity_and_reserved_extensions_fail() {
    let duplicate = FIXTURE.replacen("\"event_id\":", "\"event_id\": \"other\", \"event_id\":", 1);
    assert!(matches!(
        decode_event(&duplicate),
        Err(ContractError::InvalidJson(_))
    ));
    let duplicate = FIXTURE.replace(
        "\"trace_sampled\": true",
        r#""trace_sampled": true, "trace\u005fsampled": false"#,
    );
    assert!(matches!(
        decode_event(&duplicate),
        Err(ContractError::InvalidJson(_))
    ));
    let mut event = decode_event(FIXTURE).unwrap();
    event
        .extensions
        .insert("operation_id".into(), json!("other"));
    assert_eq!(
        event.validate(),
        Err(ContractError::ReservedExtension("operation_id".into()))
    );
}

#[test]
fn native_owner_ids_and_unscoped_events_are_supported() {
    let mut event = EventEnvelope::new(
        "long:namespace:id".repeat(20),
        "MemoryUpdated".into(),
        0,
        "jcompanion".into(),
        "owner-correlation".into(),
        json!({"owner_revision": 1}),
    );
    assert!(event.validate().is_ok());
    event.session_id = Some("bad\nidentity".into());
    assert_eq!(
        event.validate(),
        Err(ContractError::InvalidIdentity("session_id"))
    );
}
