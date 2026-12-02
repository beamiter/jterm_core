# Organism event contract

`organism_contracts` owns the cross-repository envelope. Each producing subsystem owns its payload types and state transitions. The crate is transport-independent and has no execution or persistence behavior.

Version 1 is the first shared envelope. `schema_version` is an integer major version. Additive fields and event types can be introduced within version 1. Consumers preserve unknown fields and can route an unknown event type without interpreting its payload. Incompatible identity, timestamp or payload semantics require a new major version and an explicit migration. Unsupported versions fail validation.

`timestamp` is Unix time in milliseconds. `event_id` identifies one immutable event. `operation_id` identifies the existing operation across its events. `correlation_id` links the existing request or execution chain. `causation_id`, when present, identifies the triggering event. Scope fields are optional because lifecycle or memory events can exist outside a session or task. Identifiers are opaque nonblank strings without control characters.

Producers retain their owner IDs and timestamp across retries and replay. A replay consumer still needs durable deduplication and transactional handling in its runtime. Envelope validation does not provide exactly-once execution. Adapters wrapping old journals derive IDs deterministically from complete owner identity, retain the original payload and never generate missing execution identity.

Use `EventEnvelope::new`, set available scope fields, call `validate`, then serialize. Consumers use `decode_event` or deserialize the typed `EventEnvelope<OwnerPayload>` and call `validate`. Reserved envelope names are excluded from extensions. Decoding requires each top-level field name to be unique. Omitted optional scopes and explicit null scopes both decode to `None` and serialize canonically as omitted fields.

`migrate_event` validates and normalizes a supported envelope. Because no preceding shared envelope version exists, it rejects unversioned data and future versions. Existing owner journal formats require their explicit adapter. Migration preserves identity, timestamp, owner payload and extension values.

The machine-readable envelope schema is `schemas/v1/event.schema.json`. The Rust validator and schema cover the envelope, while payload validation belongs to the owner. The versioned golden fixture covers an existing shell-operation shape. Run conformance checks with

```sh
cargo test --locked --manifest-path crates/organism_contracts/Cargo.toml
```
