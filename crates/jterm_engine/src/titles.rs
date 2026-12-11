//! Profiled title ownership. Hosts sanitize incoming text before admitting it here;
//! application chrome policy and window geometry are deliberately not engine state.
use crate::semantics::{Effect, Effects};
use std::borrow::Cow;

pub const MAX_WINDOW_TITLE_CHARS: usize = 200;
pub const MAX_TITLE_STACK_DEPTH: usize = 16;

#[derive(Default, Clone, PartialEq, Eq)]
/// Shared bounded title storage and stack operations; no host ingest policy.
pub struct ProfiledTitleState<const LIMIT: usize> {
    pub window_title: String,
    pub icon_title: String,
    pub title_stack: Vec<(Option<String>, Option<String>)>,
}

/// Source-compatible Ember owner, including its existing query filtering.
pub type TitleState = ProfiledTitleState<MAX_WINDOW_TITLE_CHARS>;
/// Frost's 256-scalar storage owner. Admission and outbound sanitization remain
/// host-owned, as does the decision to retain this owner during RIS.
/// Ember query formatting is deliberately unavailable on this profile.
///
/// ```compile_fail
/// use jterm_engine::titles::FrostTitleState;
/// let mut titles = FrostTitleState::default();
/// titles.apply_window_op(&[21]);
/// ```
pub type FrostTitleState = ProfiledTitleState<256>;
// Preserve the original Ember Debug representation used by full-state oracles.
impl<const LIMIT: usize> std::fmt::Debug for ProfiledTitleState<LIMIT> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TitleState")
            .field("window_title", &self.window_title)
            .field("icon_title", &self.icon_title)
            .field("title_stack", &self.title_stack)
            .finish()
    }
}

impl<const LIMIT: usize> ProfiledTitleState<LIMIT> {
    /// Accept host-sanitized OSC 0/1/2 text, bounded by Unicode scalar count.
    /// The host retains its trusted-chrome sanitization policy.
    pub fn set_osc(&mut self, command: &str, sanitized: &str) {
        if !matches!(command, "0" | "1" | "2") {
            return;
        }
        let value = if sanitized.len() <= LIMIT {
            sanitized
        } else {
            let end = sanitized
                .char_indices()
                .nth(LIMIT)
                .map_or(sanitized.len(), |(offset, _)| offset);
            &sanitized[..end]
        };
        if command != "1" {
            value.clone_into(&mut self.window_title);
        }
        if command != "2" {
            self.icon_title = value.to_owned();
        }
    }

    /// 1 saves icon only, 2 window only, every other target saves both.
    pub fn save(&mut self, target: u16) {
        if self.title_stack.len() >= MAX_TITLE_STACK_DEPTH {
            self.title_stack.remove(0);
        }
        let fields = self.saved_fields(target);
        self.title_stack.push(fields);
    }

    fn saved_fields(&self, target: u16) -> (Option<String>, Option<String>) {
        match target {
            1 => (Some(self.icon_title.clone()), None),
            2 => (None, Some(self.window_title.clone())),
            _ => (
                Some(self.icon_title.clone()),
                Some(self.window_title.clone()),
            ),
        }
    }

    /// Pop is unconditional even if the selected field was not saved.
    pub fn restore(&mut self, target: u16) {
        let Some((icon, window)) = self.title_stack.pop() else {
            return;
        };
        if target != 2 {
            if let Some(icon) = icon {
                self.icon_title = icon;
            }
        }
        if target != 1 {
            if let Some(window) = window {
                self.window_title = window;
            }
        }
    }

    pub(crate) fn apply_title_window_op(
        &mut self,
        params: &[u16],
        report_title: impl FnOnce(&str) -> String,
    ) -> Option<Vec<u8>> {
        match params.first().copied()? {
            20 => {
                return Some(format!("\x1b]L{}\x1b\\", report_title(&self.icon_title)).into_bytes())
            }
            21 => {
                return Some(
                    format!("\x1b]l{}\x1b\\", report_title(&self.window_title)).into_bytes(),
                )
            }
            22 => self.save(params.get(1).copied().unwrap_or(0)),
            23 => self.restore(params.get(1).copied().unwrap_or(0)),
            _ => {}
        }
        None
    }
}

impl ProfiledTitleState<200> {
    /// Only title-related XTWINOPS are handled. Geometry remains host-owned.
    /// Reports always use ST, independent of the most recent OSC terminator.
    pub fn apply_window_op(&mut self, params: &[u16]) -> Effects {
        let mut effects = Effects::new();
        if let Some(reply) = self.apply_title_window_op(params, Self::reportable_title) {
            effects.push(Effect::Reply(reply));
        }
        effects
    }

    /// Preserve Ember's reply-framing filter, not the host's ingest policy.
    pub fn reportable_title(title: &str) -> String {
        title.chars().filter(|&ch| !ch.is_control() && !matches!(ch,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )).take(MAX_WINDOW_TITLE_CHARS).collect()
    }
}

const HOSTED_TITLE_SLOTS: usize = 10;
const SET_HEX_TITLE: u8 = 1;
const QUERY_HEX_TITLE: u8 = 1 << 1;
const MAX_HEX_TITLE_BYTES: usize = 1_000;

#[derive(Default)]
pub(crate) struct HostedTitleProtocol {
    modes: u8,
    next_slot: u8,
}

impl HostedTitleProtocol {
    pub(crate) fn change_modes(&mut self, set: bool, raw: &[u8], params: &[u16]) {
        // Distinguish omitted fields from explicit mode zero.
        for (field, &mode) in raw.split(|&byte| byte == b';').zip(params) {
            if !field.is_empty() && mode < 4 {
                let mask = 1 << mode;
                if set {
                    self.modes |= mask;
                } else {
                    self.modes &= !mask;
                }
            }
        }
    }

    pub(crate) fn reset_modes(&mut self) {
        self.modes = 0;
    }

    pub(crate) fn report_modes(&self, selector: &[u8]) -> Option<Vec<u8>> {
        let fields = selector.strip_prefix(b">")?.strip_suffix(b"t")?;
        if !fields
            .iter()
            .all(|&byte| byte.is_ascii_digit() || byte == b';')
        {
            return None;
        }
        let first = fields.split(|&byte| byte == b';').next()?;
        let bit = |mode: u8| b'0' + ((self.modes >> mode) & 1);
        let mut reply = b"\x1bP1$r>".to_vec();
        if first.is_empty() {
            reply.extend_from_slice(&[bit(0), b';', bit(1), b';', bit(2), b';', bit(3)]);
        } else {
            let mode = first.iter().fold(0u8, |mode, &byte| {
                mode.saturating_mul(10).saturating_add(byte - b'0')
            });
            if mode >= 4 {
                return None;
            }
            reply.push(bit(mode));
        }
        reply.extend_from_slice(b"t\x1b\\");
        Some(reply)
    }

    pub(crate) fn report_position(&self) -> Vec<u8> {
        format!("\x1b[{};{HOSTED_TITLE_SLOTS}#S", self.next_slot).into_bytes()
    }

    #[inline(never)]
    pub(crate) fn set_title(
        &self,
        titles: &mut TitleState,
        command: &str,
        value: &[u8],
    ) -> Option<bool> {
        let title = if self.modes & SET_HEX_TITLE == 0 {
            Self::plain_title(value)?
        } else {
            let value = std::str::from_utf8(value).ok()?;
            if value.is_empty() || value.len() > MAX_HEX_TITLE_BYTES {
                return Some(false);
            }
            let Some(title) = Self::hex_title(value) else {
                return Some(false);
            };
            Cow::Owned(title)
        };
        let changed = command != "1" && title.as_ref() != titles.window_title;
        titles.set_osc(command, &title);
        Some(changed)
    }

    fn plain_title(value: &[u8]) -> Option<Cow<'_, str>> {
        let end = value.len().min(MAX_WINDOW_TITLE_CHARS);
        let (prefix, tail) = value.split_at(end);
        if crate::parser::printable_ascii_prefix(prefix) == end {
            if !tail.is_empty() {
                std::str::from_utf8(tail).ok()?;
            }
            // SAFETY: The retained prefix has been checked for printable ASCII.
            return Some(Cow::Borrowed(unsafe {
                std::str::from_utf8_unchecked(prefix)
            }));
        }
        Some(Cow::Owned(TitleState::reportable_title(
            std::str::from_utf8(value).ok()?,
        )))
    }

    fn hex_title(value: &str) -> Option<String> {
        if value.len() % 2 != 0 {
            return None;
        }
        let bytes: Option<Vec<_>> = value
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| {
                let high = char::from(pair[0]).to_digit(16)? as u8;
                let low = char::from(pair[1]).to_digit(16)? as u8;
                Some(high * 16 + low)
            })
            .collect();
        let bytes = bytes?;
        // A decoded C0 byte ends the XTerm label. Validate all hex pairs first.
        let label = bytes.split(|&byte| byte < b' ').next()?;
        // Normalize explicit hex writes to the same UTF-8 label as plain OSC.
        Some(match std::str::from_utf8(label) {
            Ok(text) => TitleState::reportable_title(text),
            Err(_) => {
                let text: String = label.iter().map(|&byte| char::from(byte)).collect();
                TitleState::reportable_title(&text)
            }
        })
    }

    pub(crate) fn report_title(&self, titles: &TitleState, operation: u16) -> Vec<u8> {
        let (kind, label) = if operation == 20 {
            (b'L', &titles.icon_title)
        } else {
            (b'l', &titles.window_title)
        };
        let title = TitleState::reportable_title(label);
        let mut reply = vec![0x1b, b']', kind];
        if self.modes & QUERY_HEX_TITLE == 0 {
            reply.extend_from_slice(title.as_bytes());
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            reply.reserve(title.len() * 2 + 2);
            for byte in title.bytes() {
                reply
                    .extend_from_slice(&[HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]]);
            }
        }
        reply.extend_from_slice(b"\x1b\\");
        reply
    }

    pub(crate) fn save(&mut self, titles: &mut TitleState, target: u16, slot: u16) {
        let index = Self::explicit_slot(slot).unwrap_or_else(|| {
            let index = usize::from(self.next_slot);
            self.next_slot = ((index + 1) % HOSTED_TITLE_SLOTS) as u8;
            index
        });
        let saved = match target {
            0..=2 => titles.saved_fields(target),
            _ => (None, None),
        };
        if index >= titles.title_stack.len() {
            titles.title_stack.resize_with(index + 1, Default::default);
        }
        titles.title_stack[index] = saved;
    }

    pub(crate) fn restore(&mut self, titles: &mut TitleState, target: u16, slot: u16) -> bool {
        let explicit = Self::explicit_slot(slot);
        let index = match explicit {
            Some(index) => index,
            None if self.next_slot > 0 => {
                self.next_slot -= 1;
                usize::from(self.next_slot)
            }
            None => return false,
        };
        let saved = titles.title_stack.get_mut(index).map(|saved| {
            if explicit.is_some() {
                saved.clone()
            } else {
                std::mem::take(saved)
            }
        });
        let (icon, window) = saved.unwrap_or_default();
        let mut previous = (1..HOSTED_TITLE_SLOTS).filter_map(|offset| {
            titles
                .title_stack
                .get((index + HOSTED_TITLE_SLOTS - offset) % HOSTED_TITLE_SLOTS)
        });
        if matches!(target, 0 | 1) {
            let icon = icon.or_else(|| previous.clone().find_map(|saved| saved.0.clone()));
            if let Some(icon) = self.restored_title(icon) {
                titles.icon_title = icon;
            }
        }
        if matches!(target, 0 | 2) {
            let window = window.or_else(|| previous.find_map(|saved| saved.1.clone()));
            if let Some(window) = self.restored_title(window) {
                let changed = titles.window_title != window;
                titles.window_title = window;
                return changed;
            }
        }
        false
    }

    fn restored_title(&self, title: Option<String>) -> Option<String> {
        let title = title?;
        if self.modes & SET_HEX_TITLE != 0 {
            Self::hex_title(&title)
        } else {
            Some(title)
        }
    }

    fn explicit_slot(slot: u16) -> Option<usize> {
        slot.checked_sub(1)
            .map(|index| usize::from(index) % HOSTED_TITLE_SLOTS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn seeded() -> TitleState {
        TitleState {
            icon_title: "icon".into(),
            window_title: "window".into(),
            ..Default::default()
        }
    }
    #[test]
    fn osc_targets_and_scalar_limit() {
        for (command, icon, window) in [
            ("0", "new", "new"),
            ("1", "new", "window"),
            ("2", "icon", "new"),
            ("3", "icon", "window"),
            ("00", "icon", "window"),
            ("", "icon", "window"),
        ] {
            let mut s = seeded();
            s.set_osc(command, "new");
            assert_eq!((&*s.icon_title, &*s.window_title), (icon, window));
        }
        for n in [0, 1, 199, 200, 201, 400] {
            let mut s = seeded();
            let input: String = "界🦀".chars().cycle().take(n).collect();
            s.set_osc("0", &input);
            assert_eq!(s.window_title.chars().count(), n.min(200));
            assert_eq!(s.icon_title, s.window_title);
        }
    }
    #[test]
    fn all_u16_targets_match_ember_and_pop_consumes_mismatches() {
        for target in 0..=u16::MAX {
            let mut s = seeded();
            s.save(target);
            assert_eq!(
                s.title_stack[0],
                (
                    (target != 2).then(|| "icon".into()),
                    (target != 1).then(|| "window".into())
                )
            );
            s.set_osc("0", "changed");
            s.restore(target);
            assert!(s.title_stack.is_empty());
            assert_eq!(s.icon_title, if target == 2 { "changed" } else { "icon" });
            assert_eq!(
                s.window_title,
                if target == 1 { "changed" } else { "window" }
            );
        }
        for saved in [0, 1, 2, 3, u16::MAX] {
            for restored in [0, 1, 2, 3, u16::MAX] {
                let mut s = seeded();
                s.save(saved);
                s.set_osc("0", "changed");
                s.restore(restored);
                assert!(s.title_stack.is_empty());
                assert_eq!(
                    s.icon_title,
                    if saved != 2 && restored != 2 {
                        "icon"
                    } else {
                        "changed"
                    }
                );
                assert_eq!(
                    s.window_title,
                    if saved != 1 && restored != 1 {
                        "window"
                    } else {
                        "changed"
                    }
                );
                let before = s.clone();
                s.restore(restored);
                assert_eq!(s, before);
            }
        }
    }
    #[test]
    fn stack_is_fifo_eviction_lifo_restore_bounded_at_sixteen() {
        let mut s = TitleState::default();
        for n in 0..40 {
            s.set_osc("0", &n.to_string());
            s.save(0);
            assert_eq!(s.title_stack.len(), (n + 1).min(16));
        }
        for n in (24..40).rev() {
            s.restore(0);
            assert_eq!(s.window_title, n.to_string());
            assert_eq!(s.icon_title, s.window_title);
        }
        assert!(s.title_stack.is_empty());
    }
    #[test]
    fn reports_filter_controls_and_bidi_then_cap_scalars() {
        let controls: String = (0..=0x9f)
            .filter_map(char::from_u32)
            .filter(|c| c.is_control())
            .collect();
        let bidi = "\u{061c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}";
        let input = format!("{controls}{bidi}{}", "界🦀".repeat(150));
        assert_eq!(TitleState::reportable_title(&input), "界🦀".repeat(100));
        // Non-bidi format characters are preserved by the original report filter.
        assert_eq!(
            TitleState::reportable_title("a\u{200b}\u{200d}\u{feff}b"),
            "a\u{200b}\u{200d}\u{feff}b"
        );
        let mut s = seeded();
        s.icon_title = input;
        s.window_title = "x\x1b\\\x07\n\u{202e}y".into();
        assert_eq!(
            s.apply_window_op(&[20]).as_slice(),
            &[Effect::Reply(
                format!("\x1b]L{}\x1b\\", "界🦀".repeat(100)).into_bytes()
            )]
        );
        assert_eq!(
            s.apply_window_op(&[21]).as_slice(),
            &[Effect::Reply(b"\x1b]lx\\y\x1b\\".to_vec())]
        );
    }
    #[test]
    fn window_ops_default_targets_and_non_title_ops() {
        let mut s = seeded();
        assert!(s.apply_window_op(&[22]).is_empty());
        s.set_osc("0", "changed");
        assert!(s.apply_window_op(&[23]).is_empty());
        assert_eq!(s, seeded());
        for op in [0, 1, 2, 11, 13, 14, 16, 18, 19, 24, u16::MAX] {
            let before = s.clone();
            assert!(s.apply_window_op(&[op, 1, 2]).is_empty());
            assert_eq!(s, before);
        }
        assert!(s.apply_window_op(&[]).is_empty());
    }
    #[test]
    fn ingest_is_explicitly_host_sanitized_not_new_engine_policy() {
        let mut s = seeded();
        let text = "host\u{fffd}界";
        s.set_osc("0", text);
        assert_eq!(s.window_title, text);
        assert_eq!(s.icon_title, text);
        // The owner does not silently invent a second ingest sanitizer.
        s.set_osc("2", "\u{200b}");
        assert_eq!(s.window_title, "\u{200b}");
        assert_eq!(format!("{:?}", s.title_stack), "[]");
    }
}
