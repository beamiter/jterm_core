//! Terminal wire version 3 as used by the native bridge and browser receiver.

use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;

pub const VERSION: u8 = 3;
pub const MAX_ROWS: usize = 128;
pub const MAX_COLUMNS: usize = 256;
pub const MAX_CELLS: usize = 32_768;
pub const MAX_HISTORY_SNAPSHOT_BYTES: usize = 131_200;
pub const RENDITION_CONCEALED: u8 = 1;
pub const RENDITION_OVERLINE: u8 = 2;

fn default_rendition(value: &u8) -> bool {
    *value == 0
}

/// The session ID names a PTY during its lifetime. The generation names
/// the receiver's current attachment to that PTY.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub session: String,
    pub epoch: u32,
    pub generation: u32,
}

/// Names the retained PTY independently of any writable view generation.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSelector {
    pub session: String,
    pub epoch: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorShape {
    Block,
    Underline,
    Beam,
}

/// Compact RGB paint value serialized as a CSS `#RRGGBB` string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RgbColor(pub u8, pub u8, pub u8);

// Share the component lookup with the owned CSS strings used by v3.
pub(crate) static HEX_PAIRS: [[u8; 2]; 256] = {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut pairs = [[0; 2]; 256];
    let mut index = 0;
    while index < pairs.len() {
        pairs[index] = [HEX[index >> 4], HEX[index & 15]];
        index += 1;
    }
    pairs
};

impl RgbColor {
    pub(crate) const fn hex_bytes(self) -> [u8; 7] {
        let [r1, r2] = HEX_PAIRS[self.0 as usize];
        let [g1, g2] = HEX_PAIRS[self.1 as usize];
        let [b1, b2] = HEX_PAIRS[self.2 as usize];
        [b'#', r1, r2, g1, g2, b1, b2]
    }
}

impl From<(u8, u8, u8)> for RgbColor {
    fn from((red, green, blue): (u8, u8, u8)) -> Self {
        Self(red, green, blue)
    }
}

impl Serialize for RgbColor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let bytes = self.hex_bytes();
        serializer.serialize_str(std::str::from_utf8(&bytes).expect("hex colors are ASCII"))
    }
}

impl<'de> Deserialize<'de> for RgbColor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct HexColor;

        impl de::Visitor<'_> for HexColor {
            type Value = RgbColor;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a six-digit RGB color")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<RgbColor, E> {
                // Parse the borrowed token directly. Check the first digit
                // explicitly because from_str_radix also accepts a leading +.
                let rgb = value
                    .strip_prefix('#')
                    .filter(|digits| digits.len() == 6 && digits.as_bytes()[0].is_ascii_hexdigit())
                    .and_then(|digits| u32::from_str_radix(digits, 16).ok())
                    .ok_or_else(|| E::custom("expected a six-digit RGB color"))?;
                let [_, red, green, blue] = rgb.to_be_bytes();
                Ok(RgbColor(red, green, blue))
            }
        }

        deserializer.deserialize_str(HexColor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireCell {
    pub text: String,
    pub foreground: String,
    pub background: String,
    pub width: u8,
    /// bold=1, italic=2, underline=4, strike=8, dim=16.
    pub style: u8,
    /// Optional display attributes for compatible version-3 readers.
    pub rendition: u8,
}

// Keep v3's scalar text compatible with existing readers. New readers recover
// the complete head through the additive grapheme field, without changing the
// public Rust cell representation or the scalar-only JSON shape.
#[derive(Serialize, Deserialize)]
struct EncodedCell<'a, T> {
    // For extended cells this compatibility scalar is only compared, never retained.
    #[serde(borrow)]
    text: Cow<'a, str>,
    foreground: T,
    background: T,
    width: u8,
    style: u8,
    #[serde(default, skip_serializing_if = "default_rendition")]
    rendition: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grapheme: Option<T>,
}

fn grapheme_head(text: &str, width: u8) -> Option<&str> {
    if !(2..=64).contains(&text.len()) || !matches!(width, 1 | 2) {
        return None;
    }
    let first = text.chars().next()?.len_utf8();
    (first < text.len() && !text.chars().any(char::is_control)).then_some(&text[..first])
}

impl Serialize for WireCell {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let head = grapheme_head(&self.text, self.width);
        EncodedCell {
            text: Cow::Borrowed(head.unwrap_or(&self.text)),
            foreground: self.foreground.as_str(),
            background: self.background.as_str(),
            width: self.width,
            style: self.style,
            rendition: self.rendition,
            grapheme: head.map(|_| self.text.as_str()),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WireCell {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let cell = EncodedCell::<String>::deserialize(deserializer)?;
        let text = if let Some(grapheme) = cell.grapheme {
            if grapheme_head(&grapheme, cell.width) != Some(cell.text.as_ref()) {
                return Err(de::Error::custom("invalid terminal cell grapheme"));
            }
            grapheme
        } else {
            cell.text.into_owned()
        };
        Ok(Self {
            text,
            foreground: cell.foreground,
            background: cell.background,
            width: cell.width,
            style: cell.style,
            rendition: cell.rendition,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    Primary,
    Alternate,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct WireFrame {
    pub version: u8,
    pub session: String,
    pub epoch: u32,
    pub revision: u32,
    pub layout: u32,
    /// Older v3 producers omit screen identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<Screen>,
    pub cols: usize,
    pub rows: Vec<Vec<WireCell>>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub cursor_visible: bool,
    pub cursor_shape: CursorShape,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_color: Option<RgbColor>,
    pub pending_wrap: bool,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Resume<F = WireFrame> {
    pub owner: Attachment,
    pub frame: F,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Update {
    Snapshot { frame: WireFrame },
    Delta { frame: WireDelta },
}

impl Update {
    pub fn revision(&self) -> u32 {
        match self {
            Self::Snapshot { frame } => frame.revision,
            Self::Delta { frame } => frame.revision,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct WireDelta {
    pub version: u8,
    pub session: String,
    pub epoch: u32,
    pub base_revision: u32,
    pub revision: u32,
    pub layout: u32,
    /// Older v3 producers omit screen identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<Screen>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub cursor_visible: bool,
    pub cursor_shape: CursorShape,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_color: Option<RgbColor>,
    pub pending_wrap: bool,
    pub rows: Vec<ChangedRow>,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ChangedRow {
    pub index: usize,
    pub cells: Vec<WireCell>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct SessionStatus {
    pub epoch: u32,
    pub exited: bool,
    pub drained: bool,
    pub write_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_output_notice: Option<String>,
    pub dropped_reply_bytes: String,
    pub unsupported: String,
    #[serde(default)]
    pub command_blocks_enabled: bool,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct HistorySnapshot {
    pub epoch: u32,
    pub revision: String,
    pub offset: usize,
    pub total_rows: usize,
    /// Number of physical rows in an ordinary page whose size may be limited by bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_count: Option<usize>,
    pub text: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CloseStatus {
    pub cleanup_pending: bool,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamEvent {
    Update {
        owner: Attachment,
        sequence: u32,
        frame: Option<Update>,
        #[serde(skip_serializing_if = "Option::is_none")]
        preview: Option<Box<PeerUpdate>>,
        status: SessionStatus,
    },
    Stopped {
        owner: Attachment,
        message: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObserverTarget {
    pub epoch: u32,
    pub layout: u32,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PeerUpdate {
    pub layout: u32,
    pub frame: WireFrame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub sequence: u32,
    pub revision: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn rgb_accepts_exact_hex_triplets_and_canonicalizes_case() {
        for n in 0..=u8::MAX {
            let rgb = RgbColor(n, n.reverse_bits(), !n);
            let wire = serde_json::to_string(&rgb).unwrap();
            assert_eq!(
                wire,
                format!("\"#{:02x}{:02x}{:02x}\"", rgb.0, rgb.1, rgb.2)
            );
            assert_eq!(
                serde_json::from_str::<RgbColor>(&wire.to_ascii_uppercase()).unwrap(),
                rgb
            );
            assert_eq!(
                serde_json::from_reader::<_, RgbColor>(wire.as_bytes()).unwrap(),
                rgb
            );
        }
        assert_eq!(
            serde_json::from_str::<RgbColor>(r##""#00\u0066F42""##).unwrap(),
            RgbColor(0, 255, 66)
        );
        for invalid in [
            "",
            "1234567",
            "#12345",
            "#1234567",
            "#+12345",
            "#１２３",
            "#00gF42",
            "#0a0b f",
        ] {
            assert!(
                serde_json::from_value::<RgbColor>(json!(invalid)).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn v3_graphemes_are_additive_and_scalar_cells_keep_their_json_shape() {
        let mut cell = WireCell {
            text: "A".into(),
            foreground: "#ffffff".into(),
            background: "#000000".into(),
            width: 1,
            style: 0,
            rendition: 0,
        };
        assert_eq!(
            serde_json::to_string(&cell).unwrap(),
            r##"{"text":"A","foreground":"#ffffff","background":"#000000","width":1,"style":0}"##
        );
        for text in ["e\u{301}", "❤️", "👩\u{200d}💻"] {
            cell.text = text.into();
            let encoded = serde_json::to_value(&cell).unwrap();
            assert_eq!(encoded["text"], text.chars().next().unwrap().to_string());
            assert_eq!(encoded["grapheme"], text);
            assert_eq!(serde_json::from_value::<WireCell>(encoded).unwrap(), cell);
        }
        cell.text = "🧪".into();
        assert!(serde_json::to_value(&cell)
            .unwrap()
            .get("grapheme")
            .is_none());
        cell.text = " ".into();
        cell.width = 0;
        cell.rendition = RENDITION_CONCEALED;
        let encoded = serde_json::to_value(&cell).unwrap();
        assert!(encoded.get("grapheme").is_none());
        assert_eq!(serde_json::from_value::<WireCell>(encoded).unwrap(), cell);
    }

    #[test]
    fn v3_grapheme_heads_borrow_when_possible_and_require_an_exact_scalar() {
        let grapheme = format!("👩{}", "\u{301}".repeat(30));
        assert_eq!(grapheme.len(), 64);
        let mut wire = json!({
            "text":"👩","foreground":"#ffffff","background":"#000000",
            "width":2,"style":0,"grapheme":grapheme
        });
        let json = wire.to_string();
        let encoded: EncodedCell<String> = serde_json::from_str(&json).unwrap();
        assert!(matches!(encoded.text, Cow::Borrowed("👩")));
        let cell: WireCell = serde_json::from_str(&json).unwrap();
        assert_eq!(cell.text, grapheme);
        assert_eq!(serde_json::to_value(&cell).unwrap(), wire);
        let escaped = json.replace('👩', r"\ud83d\udc69");
        assert_eq!(serde_json::from_str::<WireCell>(&escaped).unwrap(), cell);
        assert_eq!(
            serde_json::from_reader::<_, WireCell>(json.as_bytes()).unwrap(),
            cell
        );

        for text in ["", "👩\u{301}", "👨"] {
            wire["text"] = json!(text);
            assert!(serde_json::from_value::<WireCell>(wire.clone()).is_err());
        }
        wire["text"] = json!("👩");
        wire["grapheme"] = json!(format!("{grapheme}x"));
        assert!(serde_json::from_value::<WireCell>(wire).is_err());
    }

    #[test]
    fn v3_rejects_invalid_additive_graphemes_and_continuations() {
        let base =
            json!({"text":"e","foreground":"#ffffff","background":"#000000","width":1,"style":0});
        for grapheme in [
            "",
            "e",
            "x\u{301}",
            "e\n",
            "e\u{85}",
            &format!("e{}", "\u{301}".repeat(32)),
        ] {
            let mut invalid = base.clone();
            invalid["grapheme"] = json!(grapheme);
            assert!(
                serde_json::from_value::<WireCell>(invalid).is_err(),
                "{grapheme:?}"
            );
        }
        let mut invalid = base.clone();
        invalid["width"] = json!(0);
        invalid["text"] = json!(" ");
        invalid["grapheme"] = json!(" \u{301}");
        assert!(serde_json::from_value::<WireCell>(invalid).is_err());
        for text in ["", "ab", "\n"] {
            let mut invalid = base.clone();
            invalid["text"] = json!(text);
            assert_eq!(
                serde_json::from_value::<WireCell>(invalid).unwrap().text,
                text
            );
        }
        let cell = WireCell {
            text: "e\u{301}".into(),
            foreground: "#ffffff".into(),
            background: "#000000".into(),
            width: 0,
            style: 0,
            rendition: 0,
        };
        let encoded = serde_json::to_value(cell).unwrap();
        assert_eq!(encoded["text"], "e\u{301}");
        assert!(encoded.get("grapheme").is_none());
    }

    #[test]
    fn existing_stream_shape_round_trips_snapshot_delta_and_view_identity() {
        let owner = json!({"session": "a1", "epoch": 2, "generation": 7});
        let view = json!({
            "version": 3, "session": "a1", "epoch": 2, "revision": 12, "layout": 4,
            "cols": 2,
            "rows": [[
                {"text": "中", "foreground": "#ffffff", "background": "#000000", "width": 2, "style": 5},
                {"text": " ", "foreground": "#ffffff", "background": "#000000", "width": 0, "style": 0}
            ]],
            "cursor_row": 0, "cursor_col": 1, "cursor_visible": true,
            "cursor_shape": "beam", "pending_wrap": true
        });
        let status = json!({
            "epoch": 2, "exited": false, "drained": false, "write_error": null,
            "dropped_reply_bytes": "0", "unsupported": "0", "command_blocks_enabled": true
        });
        let snapshot = json!({
            "kind": "update", "owner": owner, "sequence": 5,
            "frame": {"kind": "snapshot", "frame": view},
            "status": status
        });
        let mut final_output = snapshot.clone();
        final_output["status"]["exited"] = json!(true);
        final_output["status"]["drained"] = json!(true);
        final_output["status"]["exit_output_notice"] =
            json!("Some final output may have been omitted.");
        let mut delta = snapshot.clone();
        delta["sequence"] = json!(6);
        delta["preview"] = json!({ "layout": 5, "frame": view });
        let rows = view["rows"][0].clone();
        let mut changed = view.clone();
        let fields = changed.as_object_mut().unwrap();
        fields.remove("cols");
        fields.insert("base_revision".into(), json!(12));
        fields.insert("revision".into(), json!(13));
        fields.insert("rows".into(), json!([{"index": 0, "cells": rows}]));
        delta["frame"] = json!({"kind": "delta", "frame": changed});
        for fixture in [snapshot, delta, final_output] {
            let parsed = serde_json::from_value::<StreamEvent>(fixture.clone()).unwrap();
            assert_eq!(serde_json::to_value(parsed).unwrap(), fixture);
        }
    }

    #[test]
    fn attachment_and_acknowledgement_keep_exact_v3_integer_bounds() {
        let fixture = json!({"session": "a1", "epoch": 4294967295u32, "generation": 3});
        assert_eq!(
            serde_json::to_value(serde_json::from_value::<Attachment>(fixture.clone()).unwrap())
                .unwrap(),
            fixture,
        );
        for invalid in [
            json!({"session": "a1", "epoch": 4294967296u64, "generation": 3}),
            json!({"session": "a1", "epoch": 1, "generation": 1.5}),
            json!({"session": "a1", "epoch": 1, "generation": 3, "owner": "other"}),
        ] {
            assert!(serde_json::from_value::<Attachment>(invalid).is_err());
        }
        let ack = Receipt {
            sequence: u32::MAX,
            revision: None,
        };
        assert_eq!(
            serde_json::to_value(ack).unwrap(),
            json!({"sequence": 4294967295u32, "revision": Value::Null}),
        );
    }
}
