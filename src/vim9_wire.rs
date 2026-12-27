//! Check the complete JSON event before decoding its typed payload. A derived
//! struct can skip unknown fields without checking number ranges, surrogate
//! pairs or the nesting limit. No generic object tree is needed here.

use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use std::fmt;

pub(super) fn event_name(json: &str) -> serde_json::Result<&str> {
    let mut decoder = serde_json::Deserializer::from_str(json);
    // deserialize_map excludes positional arrays accepted by derived structs.
    let name = decoder.deserialize_map(EventName)?;
    decoder.end()?;
    Ok(name)
}

// Escaped keys that cannot be borrowed and serde_json's special object
// representations go through the original Value decoder. In particular,
// raw_value can reinterpret a string as another object, even inside a run.
fn next_key<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Option<&'de str>, A::Error> {
    match map.next_key::<&str>()? {
        Some("$serde_json::private::RawValue" | "$serde_json::private::Number") => {
            Err(A::Error::custom("reserved JSON member"))
        }
        key => Ok(key),
    }
}

struct EventName;

impl<'de> Visitor<'de> for EventName {
    type Value = &'de str;

    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("a Vim event object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut event = None;
        while let Some(key) = next_key(&mut map)? {
            match key {
                "event" if event.is_some() => return Err(A::Error::duplicate_field("event")),
                "event" => event = Some(map.next_value()?),
                _ => {
                    map.next_value::<Checked>()?;
                }
            }
        }
        event.ok_or_else(|| A::Error::missing_field("event"))
    }
}

struct Checked;

impl<'de> Deserialize<'de> for Checked {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Checked)
    }
}

impl<'de> Visitor<'de> for Checked {
    type Value = Self;

    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("a JSON value")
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
        while next_key(&mut map)?.is_some() {
            map.next_value::<Self>()?;
        }
        Ok(self)
    }
}
