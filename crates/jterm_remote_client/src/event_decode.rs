//! Read the tag without buffering the rest of the catalog in Serde's
//! intermediate representation. Parsing twice costs less than building
//! a generic value for each source and then replaying the complete tree.

use super::{io, Deserialize, Event};
use serde::de::{Error, MapAccess, SeqAccess, Visitor};

#[derive(Deserialize)]
#[serde(variant_identifier, rename_all = "snake_case")]
enum Kind {
    Snapshot,
    CommandResult,
}

// Replay just the tag through Serde's identifier decoder to preserve
// v1's numeric variant indices (0 for snapshot and 1 for command_result).
#[derive(Deserialize)]
#[serde(untagged)]
enum Tag {
    Kind(Kind),
}

struct Header(Kind);

impl<'de> Deserialize<'de> for Header {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Header;

            fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                out.write_str("a helper event")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Header, A::Error> {
                #[derive(Deserialize)]
                #[serde(field_identifier, rename_all = "snake_case")]
                enum Field {
                    Event,
                    #[serde(other)]
                    Other,
                }

                let mut event = None;
                while let Some(field) = map.next_key::<Field>()? {
                    match field {
                        Field::Event if event.is_some() => {
                            return Err(A::Error::duplicate_field("event"))
                        }
                        Field::Event => {
                            let Tag::Kind(kind) = map.next_value()?;
                            event = Some(Header(kind));
                        }
                        Field::Other => {
                            map.next_value::<Checked>()?;
                        }
                    }
                }
                event.ok_or_else(|| A::Error::missing_field("event"))
            }
        }
        // Positional arrays are not valid v1 envelopes.
        d.deserialize_map(Object)
    }
}

// Unlike deserialize_ignored_any, walk numbers, UTF-16 escapes and
// containers in unknown fields as strictly as the tagged decoder.
struct Checked;

impl<'de> Deserialize<'de> for Checked {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Checked)
    }
}

impl<'de> Visitor<'de> for Checked {
    type Value = Self;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self, A::Error> {
        while seq.next_element::<Self>()?.is_some() {}
        Ok(self)
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
        while map.next_entry::<Self, Self>()?.is_some() {}
        Ok(self)
    }
}

impl Event {
    pub(super) fn decode(bytes: &[u8]) -> io::Result<Self> {
        let decoded = match serde_json::from_slice::<Header>(bytes)?.0 {
            Kind::Snapshot => serde_json::from_slice(bytes).map(Self::Snapshot),
            Kind::CommandResult => serde_json::from_slice(bytes).map(Self::CommandResult),
        };
        let event = match decoded {
            // Some old unit-variant representations (such as {"active":{}})
            // are only accepted when replayed from a buffered map.
            Err(error) if error.is_data() => {
                #[derive(Deserialize)]
                struct Legacy {
                    #[serde(flatten)]
                    event: Event,
                }
                serde_json::from_slice::<Legacy>(bytes)?.event
            }
            result => result?,
        };
        let protocol = match &event {
            Self::Snapshot(snapshot) => snapshot.protocol,
            Self::CommandResult(result) => result.protocol,
        };
        if protocol != 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WaylandInput;

    #[test]
    fn legacy_unit_variants_survive_reordered_and_numeric_tags() {
        for tag in [r#""snap\u0073hot""#, "0"] {
            let event = format!(
                r#"{{"wayland_input":{{"active":{{}}}},"protocol":1,"state":"viewing","event":{tag}}}"#
            );
            let Event::Snapshot(snapshot) = Event::decode(event.as_bytes()).unwrap() else {
                panic!("expected a snapshot");
            };
            assert!(snapshot.wayland_input == Some(WaylandInput::Active));
        }
    }

    #[test]
    fn ignored_fields_are_still_checked_at_every_depth() {
        let nested = format!("{}1{}", "[".repeat(130), "]".repeat(130));
        for value in ["1e400", r#""\ud800""#, &nested] {
            for field in [
                format!(r#""future":[{{"value":{value}}}]"#),
                format!(r#""wayland_gestures":{{"future":{value}}}"#),
            ] {
                let event =
                    format!(r#"{{"event":"snapshot","protocol":1,"state":"viewing",{field}}}"#);
                assert!(Event::decode(event.as_bytes()).is_err(), "{event}");
            }
        }
    }
}
