//! Bounded, content-free observations of the production Vim render bridge.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::Vim9RenderFrame;

/// Stable diagnostic categories. Unknown bridge messages share one counter,
/// so plugin exceptions and filenames never become diagnostic labels.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Vim9CompatibilityReason {
    InputMode,
    SpecialBuffer,
    Popup,
    DisplayOption,
    TextLayout,
    Decoration,
    ResourceBudget,
    SamplingChanged,
    Workbench,
    Other,
}

impl Vim9CompatibilityReason {
    fn classify(reason: &str) -> Self {
        // A split's numeric window prefix does not contribute a metric label.
        let reason = reason
            .strip_prefix("Window ")
            .and_then(|reason| reason.split_once(": ").map(|(_, reason)| reason))
            .unwrap_or(reason);
        if reason.contains("budget") {
            Self::ResourceBudget
        } else if reason.contains("workbench plugin") {
            Self::Workbench
        } else if reason.contains("command, prompt or terminal input") {
            Self::InputMode
        } else if reason.contains("special Vim buffer") {
            Self::SpecialBuffer
        } else if reason.contains("popup") || reason.contains("completion") {
            Self::Popup
        } else if reason.contains("changed") && reason.contains("sampling") {
            Self::SamplingChanged
        } else if reason.contains("display option") || reason.contains("cpoptions") {
            Self::DisplayOption
        } else if [
            "glyph",
            "wrapped",
            "smoothscroll",
            "text columns",
            "too small",
        ]
        .iter()
        .any(|word| reason.contains(word))
        {
            Self::TextLayout
        } else if [
            "fold",
            "sign",
            "match",
            "highlight",
            "selection",
            "property",
            "virtual",
        ]
        .iter()
        .any(|word| reason.contains(word))
        {
            Self::Decoration
        } else {
            Self::Other
        }
    }
}

/// Lifetime counters for one Vim session. Counts refer to accepted bridge
/// publications and rejected protocol frames, without buffer text, paths,
/// plugin exception strings or presentation-time claims.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Vim9RenderDiagnostics {
    pub native_frames: u64,
    pub compatibility_frames: u64,
    pub compatibility_reasons: BTreeMap<Vim9CompatibilityReason, u64>,
    pub invalid_frames: u64,
    pub rejected_deltas: u64,
    pub obsolete_scroll_views: u64,
    pub recovery_requests: u64,
}

impl Vim9RenderDiagnostics {
    pub(super) fn observe(&mut self, frame: &Vim9RenderFrame) {
        if frame.supported {
            self.native_frames = self.native_frames.saturating_add(1);
        } else {
            self.compatibility_frames = self.compatibility_frames.saturating_add(1);
            let counter = self
                .compatibility_reasons
                .entry(Vim9CompatibilityReason::classify(&frame.fallback_reason))
                .or_default();
            *counter = counter.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbitrary_fallback_text_has_bounded_content_free_labels() {
        let mut diagnostics = Vim9RenderDiagnostics::default();
        for index in 0..1000 {
            diagnostics.observe(&Vim9RenderFrame {
                fallback_reason: format!("PRIVATE_FILE_{index}: plugin exception"),
                ..Default::default()
            });
        }
        assert_eq!(diagnostics.compatibility_reasons.len(), 1);
        assert_eq!(
            diagnostics.compatibility_reasons[&Vim9CompatibilityReason::Other],
            1000
        );
        let encoded = serde_json::to_string(&diagnostics).unwrap();
        assert!(!encoded.contains("PRIVATE"));
        assert!(encoded.len() < 256);
        assert_eq!(
            Vim9CompatibilityReason::classify(
                "Window 1001: Vim command, prompt or terminal input uses the compatibility view"
            ),
            Vim9CompatibilityReason::InputMode
        );
    }
}
