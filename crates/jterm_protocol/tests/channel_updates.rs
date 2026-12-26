//! Channel receivers must accept the same inputs before and after the
//! kind-first optimization. Include legacy positional forms at each layer.
use jterm_protocol::terminal_v4::{PackedRow, Update, UpdateRows};
use serde_json::json;

const STAMP: &str = r#"{"version":4,"session":"a","epoch":"1","revision":"2","layout":"1","screen":"primary","resource_generation":"1","cursor_row":0,"cursor_col":0,"cursor_visible":true,"cursor_shape":"beam","pending_wrap":false}"#;
const ROW: &str = r##"[false,[["é","#abcdef","#123456",1,0]]]"##;

#[test]
fn snapshots_and_deltas_support_reordered_keys_and_positional_rows() {
    for (kind, field, value, rows) in [
        ("snapshot", "cols", "1", format!("[{ROW}]")),
        ("delta", "base_revision", r#""1""#, format!("[[0,{ROW}]]")),
    ] {
        let tag = format!(r#""kind":"{kind}""#);
        let fields = format!(r#""stamp":{STAMP},"{field}":{value},"rows":{rows}"#);
        let wire = format!("{{{tag},{fields}}}");
        let expected: Update = serde_json::from_str(&wire).unwrap();
        let canonical = serde_json::to_string(&expected).unwrap();
        assert!(canonical.starts_with(&format!("{{{tag},")));
        for input in [
            wire,
            canonical.clone(),
            format!("{{{fields},{tag}}}"),
            format!(r#"{{"rows":{rows},{tag},"stamp":{STAMP},"{field}":{value}}}"#),
            format!(r#"["{kind}",{STAMP},{value},{rows}]"#),
            format!(r#"["{kind}",{STAMP},{value},{rows},[],[]]"#),
        ] {
            let update: Update = serde_json::from_slice(input.as_bytes()).unwrap();
            assert_eq!(update, expected);
            assert_eq!(serde_json::to_string(&update).unwrap(), canonical);
            assert_eq!(
                serde_json::from_reader::<_, Update>(input.as_bytes()).unwrap(),
                expected
            );
        }
    }
}

#[test]
fn standard_and_reordered_updates_reject_invalid_fields_and_tags() {
    let fields = format!(r#""stamp":{STAMP},"cols":1,"rows":[{ROW}]"#);
    for tag in [
        "0",
        "1",
        "null",
        "false",
        r#""unknown""#,
        r#"{"snapshot":null}"#,
    ] {
        for input in [
            format!(r#"{{"kind":{tag},{fields}}}"#),
            format!(r#"{{{fields},"kind":{tag}}}"#),
        ] {
            assert!(serde_json::from_str::<Update>(&input).is_err(), "{input}");
        }
    }
    for invalid in [
        format!(r#"{fields},"kind":"snapshot""#),
        format!(r#"{fields},"kind":"delta""#),
        format!(r#"{fields},"rows":[]"#),
        format!(r#"{fields},"moves":[]"#),
        format!(r#"{fields},"extension":0"#),
        fields.replace(r#""cols":1"#, r#""cols":1e400"#),
        fields.replace(r#""cols":1"#, r#""cols":18446744073709551616"#),
        fields.replace(r#""session":"a""#, r#""session":"\ud800""#),
        fields.replace(r#""session":"a""#, r#""session":"a","other":0"#),
        fields.replace(ROW, r#"[false,[],[],0]"#),
    ] {
        for input in [
            format!(r#"{{"kind":"snapshot",{invalid}}}"#),
            format!(r#"{{{invalid},"kind":"snapshot"}}"#),
        ] {
            assert!(serde_json::from_str::<Update>(&input).is_err(), "{input}");
        }
    }
    let extra = format!(r#"["snapshot",{STAMP},1,[],[],[],0]"#);
    assert!(serde_json::from_str::<Update>(&extra).is_err());
}

#[test]
fn packed_deltas_keep_optional_tables_across_key_orders() {
    type PackedUpdate = UpdateRows<PackedRow<String, String>>;
    let mut stamp: serde_json::Value = serde_json::from_str(STAMP).unwrap();
    stamp["version"] = json!(8);
    let packed = json!({
        "kind":"delta", "stamp":stamp, "base_revision":"1",
        "rows":[{"index":0,"row":{"wrapped":false,"columns":3,
            "styles":[{"foreground":"#abcdef","background":"#123456","style":0,"underline":"curly"}],
            "runs":[[0,"a"],[0,"文",2]],
            "image_slices":[{"column":1,"id":"1","slice":0}]
        }}],
        "moves":[{"from":1,"to":2,"count":1}],
        "hyperlinks":[{"id":1,"target":"https://example.org"}],
        "images":[{"id":"1","width":1,"height":1,"columns":1,"rows":1,"rgba":"AAAAAA=="}]
    });
    let expected: PackedUpdate = serde_json::from_value(packed.clone()).unwrap();
    let encoded = serde_json::to_vec(&expected).unwrap();
    let streamed: PackedUpdate = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(streamed, expected);
    assert_eq!(serde_json::to_value(streamed).unwrap(), packed);
    let encoded = String::from_utf8(encoded).unwrap();
    let alias = encoded.replace(r#""curly""#, r#"{"curly":{}}"#);
    assert_ne!(alias, encoded);
    let parsed: PackedUpdate = serde_json::from_str(&alias).unwrap();
    assert_eq!(serde_json::to_string(&parsed).unwrap(), encoded);
    let invalid = encoded.replace(r#""curly""#, r#"{"curly":{"extra":false}}"#);
    assert!(serde_json::from_str::<PackedUpdate>(&invalid).is_err());
}

#[test]
fn unit_variant_aliases_are_independent_of_key_order() {
    let rows = r##"[[false,[["x","#112233","#445566",1,0,"dotted"]]]]"##;
    let fields = format!(r#""stamp":{STAMP},"cols":1,"rows":{rows}"#);
    let canonical = format!(r#"{{"kind":"snapshot",{fields}}}"#);
    let expected = serde_json::from_str::<Update>(&canonical).unwrap();
    for variant in ["primary", "beam", "dotted"] {
        let name = format!(r#""{variant}""#);
        for payload in [
            "null",
            "{}",
            "[]",
            "false",
            r#"{"extra":0}"#,
            "null,\"extra\":null",
        ] {
            let alternate = fields.replace(&name, &format!("{{{name}:{payload}}}"));
            for input in [
                format!(r#"{{"kind":"snapshot",{alternate}}}"#),
                format!(r#"{{{alternate},"kind":"snapshot"}}"#),
            ] {
                let result = serde_json::from_str::<Update>(&input);
                if matches!(payload, "null" | "{}") {
                    assert_eq!(result.unwrap(), expected, "{input}");
                } else {
                    assert!(result.is_err(), "{input}");
                }
            }
        }
    }
}
