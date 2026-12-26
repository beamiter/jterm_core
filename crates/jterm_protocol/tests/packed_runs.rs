//! Packed run readers choose the text type by tuple length, including
//! generic cell text types and input borrowed by the receiver.
use jterm_protocol::terminal_v4::PackedRun;
use serde::{Deserialize, Serialize};

#[test]
fn packed_runs_keep_arity_and_string_borrowing() {
    let wire = r#"[[0,"ascii"],[65535,"👩‍💻",2],[3," ",0],[2,"é",1]]"#;
    let runs: Vec<PackedRun<&str>> = serde_json::from_str(wire).unwrap();
    assert_eq!(
        runs,
        [
            PackedRun::Scalars(0, "ascii".into()),
            PackedRun::Cell(u16::MAX, "👩‍💻", 2),
            PackedRun::Cell(3, " ", 0),
            PackedRun::Cell(2, "é", 1),
        ]
    );
    assert_eq!(serde_json::to_string(&runs).unwrap(), wire);
    let escaped = r#"[1,"\ud83d\udc0d",255]"#;
    let run: PackedRun<Option<String>> = serde_json::from_reader(escaped.as_bytes()).unwrap();
    assert_eq!(run, PackedRun::Cell(1, Some("🐍".to_owned()), 255));
    assert!(serde_json::from_str::<PackedRun<&str>>(escaped).is_err());
    assert_eq!(
        serde_json::from_str::<PackedRun<Option<&str>>>(r#"[1,"x",1]"#).unwrap(),
        PackedRun::Cell(1, Some("x"), 1)
    );
}

#[test]
fn packed_runs_match_the_original_untagged_decoder() {
    #[derive(Deserialize, Serialize)]
    #[serde(untagged)]
    enum Original<T> {
        Scalars(u16, String),
        Cell(u16, T, u8),
    }
    fn compare<T: serde::de::DeserializeOwned + Serialize>(wire: &str) {
        let before = serde_json::from_str::<Original<T>>(wire)
            .map(|run| serde_json::to_string(&run).unwrap())
            .ok();
        let after = serde_json::from_str::<PackedRun<T>>(wire)
            .map(|run| serde_json::to_string(&run).unwrap())
            .ok();
        assert_eq!(before, after, "{wire}");
    }
    for text in [
        r#""x""#,
        r#""\u754c""#,
        r#""\ud800""#,
        "null",
        "0",
        "[]",
        "[42]",
        r#"{"label":"x"}"#,
    ] {
        for width in ["", ",0", ",255", ",256", ",null", ",-1", ",1.0", ",1,2"] {
            let wire = format!("[7,{text}{width}]");
            compare::<String>(&wire);
            compare::<Option<String>>(&wire);
            compare::<serde_json::Value>(&wire);
            compare::<Vec<u8>>(&wire);
        }
    }
    for invalid in [
        "[]",
        "[1]",
        r#"[65536,"x"]"#,
        r#"[-1,"x",1]"#,
        r#"[0,"x",1e400]"#,
        "null",
        "{}",
    ] {
        compare::<String>(invalid);
        assert!(serde_json::from_str::<PackedRun<String>>(invalid).is_err());
    }
}
