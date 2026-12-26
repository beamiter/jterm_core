//! Stream standard kind-first updates directly into the selected payload.
//! Serde's internally tagged derive otherwise buffers every cell of every
//! row before parsing the payload, even when the tag is already known.

use super::{ChangedRowWith, Counter, Hyperlink, ImageResource, RowMove, Stamp, UpdateRows};
use serde::{
    de::{
        self,
        value::{MapAccessDeserializer, SeqAccessDeserializer},
        DeserializeSeed, MapAccess, SeqAccess,
    },
    Deserialize, Deserializer,
};
use std::{fmt, marker::PhantomData};

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum FirstKey {
    Kind,
    Other(String),
}

#[derive(Deserialize)]
#[serde(variant_identifier, rename_all = "snake_case")]
enum Kind {
    Snapshot,
    Delta,
}

// Retain Serde's tagged decoder for reordered objects and sequence inputs.
// Both paths use the same strict payloads, including the optional tables.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Payload<R> {
    Snapshot(Snapshot<R>),
    Delta(Delta<R>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot<R> {
    stamp: Stamp,
    cols: u16,
    rows: Vec<R>,
    #[serde(default)]
    hyperlinks: Vec<Hyperlink>,
    #[serde(default)]
    images: Vec<ImageResource>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delta<R> {
    stamp: Stamp,
    base_revision: Counter,
    rows: Vec<ChangedRowWith<R>>,
    #[serde(default)]
    moves: Vec<RowMove>,
    #[serde(default)]
    hyperlinks: Vec<Hyperlink>,
    #[serde(default)]
    images: Vec<ImageResource>,
}

impl<'de, R: Deserialize<'de>> Deserialize<'de> for UpdateRows<R> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let payload = deserializer.deserialize_any(UpdateVisitor(PhantomData))?;
        Ok(match payload {
            Payload::Snapshot(Snapshot {
                stamp,
                cols,
                rows,
                hyperlinks,
                images,
            }) => Self::Snapshot {
                stamp,
                cols,
                rows,
                hyperlinks,
                images,
            },
            Payload::Delta(Delta {
                stamp,
                base_revision,
                rows,
                moves,
                hyperlinks,
                images,
            }) => Self::Delta {
                stamp,
                base_revision,
                rows,
                moves,
                hyperlinks,
                images,
            },
        })
    }
}

struct UpdateVisitor<R>(PhantomData<R>);

impl<'de, R: Deserialize<'de>> de::Visitor<'de> for UpdateVisitor<R> {
    type Value = Payload<R>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a terminal channel update")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        Payload::deserialize(SeqAccessDeserializer::new(seq))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        match map.next_key::<FirstKey>()? {
            Some(FirstKey::Kind) => {}
            Some(FirstKey::Other(key)) => {
                return Payload::deserialize(MapAccessDeserializer::new(ReplayKey {
                    key: Some(key),
                    map,
                }));
            }
            None => return Err(de::Error::missing_field("kind")),
        }
        let kind = map.next_value::<Kind>()?;
        let fields = MapAccessDeserializer::new(map);
        match kind {
            Kind::Snapshot => Snapshot::deserialize(fields).map(Payload::Snapshot),
            Kind::Delta => Delta::deserialize(fields).map(Payload::Delta),
        }
    }
}

// Supply the already-consumed first key to the regular internally tagged
// decoder without collecting the map or collapsing duplicate fields.
struct ReplayKey<A> {
    key: Option<String>,
    map: A,
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for ReplayKey<A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        match self.key.take() {
            Some(key) => seed
                .deserialize(de::value::StringDeserializer::new(key))
                .map(Some),
            None => self.map.next_key_seed(seed),
        }
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, A::Error> {
        self.map.next_value_seed(seed)
    }
}

// Serde's internally tagged decoder accepts a unit variant as its name,
// {name: null}, or {name: {}}. Direct JSON decoding rejects the last form.
// Keep these three representations independent of the update's key order.
pub(super) fn unit_variant<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: de::DeserializeOwned,
{
    struct UnitVariant<T>(PhantomData<T>);
    impl<'de, T: de::DeserializeOwned> de::Visitor<'de> for UnitVariant<T> {
        type Value = T;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a unit variant")
        }

        fn visit_str<E: de::Error>(self, name: &str) -> Result<T, E> {
            T::deserialize(de::value::StrDeserializer::new(name))
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<T, A::Error> {
            let variant = map
                .next_key::<T>()?
                .ok_or_else(|| de::Error::invalid_length(0, &self))?;
            // No key can decode, so reject a nonempty payload at its first key.
            #[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
            enum NoKey {}
            type EmptyObject = std::collections::BTreeMap<NoKey, de::IgnoredAny>;
            map.next_value::<Option<EmptyObject>>()?;
            if map.next_key::<de::IgnoredAny>()?.is_some() {
                return Err(de::Error::custom("invalid unit variant"));
            }
            Ok(variant)
        }
    }

    deserializer.deserialize_any(UnitVariant(PhantomData))
}

pub(super) fn optional_underline<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<super::Underline>, D::Error> {
    #[derive(Deserialize)]
    struct Variant(#[serde(deserialize_with = "unit_variant")] super::Underline);

    Option::<Variant>::deserialize(deserializer).map(|value| value.map(|v| v.0))
}
