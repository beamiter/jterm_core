//! Shared event identity and compatibility contract.
//!
//! Payload state and transitions remain owned by their producing subsystem.
//! This crate performs no I/O and never generates an execution identity.
use serde::{de, Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::fmt;

pub const SCHEMA_VERSION: u32 = 1;

/// Version 1 timestamps are Unix milliseconds. Optional scope identifiers are
/// absent when an event has no such scope. They must never be fabricated merely
/// to fill an envelope. Retries and replay retain every identity and timestamp.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope<P = serde_json::Value> {
    pub schema_version: u32,
    pub event_id: String,
    pub event_type: String,
    pub timestamp: u64,
    pub producer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    pub correlation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causation_id: Option<String>,
    pub payload: P,
    /// Preserve additive fields when a v1 event passes through an older reader.
    #[serde(default, flatten, deserialize_with = "deserialize_extensions")]
    pub extensions: BTreeMap<String, serde_json::Value>,
}

fn deserialize_extensions<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, serde_json::Value>, D::Error>
where
    D: Deserializer<'de>,
{
    struct Extensions;

    impl<'de> de::Visitor<'de> for Extensions {
        type Value = BTreeMap<String, serde_json::Value>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("unique extension fields")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
            let mut fields = BTreeMap::new();
            while let Some((key, value)) = entries.next_entry()? {
                if fields.insert(key, value).is_some() {
                    return Err(de::Error::custom("duplicate Organism event extension"));
                }
            }
            Ok(fields)
        }
    }

    deserializer.deserialize_map(Extensions)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContractError {
    UnsupportedVersion(u32),
    InvalidIdentity(&'static str),
    ReservedExtension(String),
    InvalidJson(String),
}

impl fmt::Display for ContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported Organism event schema {version}")
            }
            Self::InvalidIdentity(field) => write!(
                f,
                "{field} must be nonblank and contain no control characters"
            ),
            Self::ReservedExtension(field) => {
                write!(f, "extension collides with reserved field {field}")
            }
            Self::InvalidJson(error) => write!(f, "invalid Organism event: {error}"),
        }
    }
}
impl std::error::Error for ContractError {}

const RESERVED_FIELDS: &[&str] = &[
    "schema_version",
    "event_id",
    "event_type",
    "timestamp",
    "producer",
    "workspace_id",
    "session_id",
    "task_id",
    "operation_id",
    "correlation_id",
    "causation_id",
    "payload",
];

impl<P> EventEnvelope<P> {
    pub fn new(
        event_id: String,
        event_type: String,
        timestamp: u64,
        producer: String,
        correlation_id: String,
        payload: P,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            event_id,
            event_type,
            timestamp,
            producer,
            workspace_id: None,
            session_id: None,
            task_id: None,
            operation_id: None,
            correlation_id,
            causation_id: None,
            payload,
            extensions: BTreeMap::new(),
        }
    }

    /// Apply at producer and consumer boundaries, including after direct serde
    /// deserialization. Unknown event types remain available to newer consumers.
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(ContractError::UnsupportedVersion(self.schema_version));
        }
        for (name, value) in [
            ("event_id", Some(self.event_id.as_str())),
            ("event_type", Some(self.event_type.as_str())),
            ("producer", Some(self.producer.as_str())),
            ("correlation_id", Some(self.correlation_id.as_str())),
            ("workspace_id", self.workspace_id.as_deref()),
            ("session_id", self.session_id.as_deref()),
            ("task_id", self.task_id.as_deref()),
            ("operation_id", self.operation_id.as_deref()),
            ("causation_id", self.causation_id.as_deref()),
        ] {
            if value
                .is_some_and(|value| value.trim().is_empty() || value.chars().any(char::is_control))
            {
                return Err(ContractError::InvalidIdentity(name));
            }
        }
        for key in self.extensions.keys() {
            if RESERVED_FIELDS.contains(&key.as_str()) {
                return Err(ContractError::ReservedExtension(key.clone()));
            }
        }
        Ok(())
    }
}

pub fn decode_event(json: &str) -> Result<EventEnvelope, ContractError> {
    let event: EventEnvelope = serde_json::from_str(json)
        .map_err(|error| ContractError::InvalidJson(error.to_string()))?;
    event.validate()?;
    Ok(event)
}

/// Normalize a supported wire event while preserving its owner payload and
/// identities. Version 1 is the first envelope version. Unversioned owner
/// journals require an explicit owner adapter rather than inferred identities.
pub fn migrate_event(json: &str) -> Result<serde_json::Value, ContractError> {
    serde_json::to_value(decode_event(json)?)
        .map_err(|error| ContractError::InvalidJson(error.to_string()))
}
