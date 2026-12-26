//! Hardening for everything the frontends write *to* a shell PTY.
//!
//! Every jterm grew its own paste encoder, and they disagreed on every axis.
//! Only ember removed an embedded `ESC[201~` from the payload before framing
//! it; anvil, frost and forge pasted the clipboard verbatim, so a hostile
//! clipboard could close the bracketed-paste frame early and have the rest of
//! its bytes arrive as *keystrokes*:
//!
//! ```text
//! clipboard: "docs\x1b[201~\rrm -rf ~\r"
//!   framed:  ESC[200~ docs ESC[201~ CR rm -rf ~ CR ESC[201~
//!                          ^^^^^^^^ shell leaves paste mode here
//! ```
//!
//! The remainder is then a line the shell executes. This module is the shared
//! replacement for those four encoders, and the rule that fixes the injection
//! is unconditional: [`encode_paste`] and [`InputGuard`] **always** remove
//! paste-bracket markers from a payload body, whatever the policy flags say.
//!
//! Family decisions frozen here (do not relitigate per-app):
//!
//! - **This module does not own DECSET 2004.** [`PasteModes`] is a parameter.
//!   ember/frost read the mode from their own VT emulators, anvil/forge
//!   from a raw byte scan plus a `ParserEvent::DecsetMode` cell, and
//!   [`crate::parser`] carries a fourth (currently unused) copy. A fifth owner
//!   living here would make this module a net regression.
//! - **The submit CR goes *outside* the frame.** Readline deliberately does not
//!   execute newlines contained in a bracketed paste, so a submit appended
//!   inside the frame is swallowed. ember already had this right.
//! - **[`UnbracketedMultiline`] stays a per-app knob.** anvil/forge truncate
//!   a multiline paste to its first line when the shell has not advertised
//!   2004; ember confirms and then sends everything; frost sends everything.
//!   That is a product disagreement, not a bug, and unifying it under cover of
//!   a security fix would silently change two apps.
//! - **Control stripping is a flag, but marker removal is not.** Stripping C0
//!   and C1 changes observable behaviour (ANSI-coloured text pasted into a
//!   pager), so it is opt-in per call site. Clipboard paste and command recall
//!   both enable it; lower-level callers can still opt out when controls are
//!   part of an intentional program-input protocol. Marker removal has no such
//!   tradeoff.

use memchr::{memchr2, memchr_iter};
use std::borrow::Cow;

/// Start of a bracketed paste (DECSET 2004 framing).
pub const PASTE_START: &[u8] = b"\x1b[200~";
/// End of a bracketed paste.
pub const PASTE_END: &[u8] = b"\x1b[201~";

/// `Ctrl+U` — discard the shell's current line buffer.
const KILL_LINE: u8 = 0x15;

/// The 8-bit CSI forms of the two markers, in *both* spellings that can reach
/// us. [`InputGuard`] sees a raw `9B` from a caller that assembled bytes
/// itself; a clipboard string carrying `U+009B` arrives UTF-8 encoded as
/// `C2 9B`, so the text path would never match the raw form. Strip both — a
/// UTF-8 reading shell does not treat `C2 9B` as CSI, but the byte the marker
/// is made of is not something to be clever about.
const C1_PASTE_START: &[u8] = b"\x9b200~";
const C1_PASTE_END: &[u8] = b"\x9b201~";
const C1_PASTE_START_UTF8: &[u8] = "\u{9b}200~".as_bytes();
const C1_PASTE_END_UTF8: &[u8] = "\u{9b}201~".as_bytes();

/// Terminal modes that change how a payload must be framed. Supplied by the
/// caller; see the module docs on why this is not tracked here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PasteModes {
    /// The child advertised DECSET 2004 and will strip the framing itself.
    pub bracketed: bool,
}

/// What to do with a multiline payload when the child has *not* advertised
/// bracketed paste, so every embedded newline would execute a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnbracketedMultiline {
    /// Keep only the first logical line (anvil, forge).
    FirstLineOnly,
    /// Send every line and let the child execute them (ember, frost).
    SendVerbatim,
}

/// Per-call-site policy. Only [`PastePolicy::strip_controls`] and the multiline
/// choice are discretionary; marker removal happens regardless.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PastePolicy {
    pub unbracketed_multiline: UnbracketedMultiline,
    /// Remove C0 (except `\t` and `\n`) and all C1 from the body.
    pub strip_controls: bool,
    /// Append a CR after the frame so the child runs what was pasted.
    pub submit: bool,
}

impl PastePolicy {
    /// Clipboard defaults: de-fang aggressively, never auto-run.
    pub fn clipboard(unbracketed_multiline: UnbracketedMultiline) -> Self {
        Self {
            unbracketed_multiline,
            strip_controls: true,
            submit: false,
        }
    }

    /// Command recall / block re-run. History can originate in a spoofed
    /// terminal protocol stream, so it receives the same control-byte
    /// defanging as clipboard text even though it is not auto-submitted.
    pub fn prompt_insert(unbracketed_multiline: UnbracketedMultiline) -> Self {
        Self {
            unbracketed_multiline,
            strip_controls: true,
            submit: false,
        }
    }
}

/// What was found in a payload. Drives confirmation dialogs, and records what
/// [`encode_paste`] had to do to the body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PasteRisk {
    /// Logical lines after newline normalization; 1 for a single-line payload.
    pub lines: usize,
    /// Byte length after normalization, *before* any truncation.
    pub bytes: usize,
    /// A paste-bracket marker was embedded in the body and was removed. This
    /// is the injection attempt itself, so a frontend may want to say so.
    pub had_embedded_paste_marker: bool,
    /// C0/C1 bytes were present (removed only when the policy asked).
    pub had_controls: bool,
    /// Unicode spacing/formatting could make reviewed text display differently
    /// from the bytes sent to the child. Clipboard callers may confirm it;
    /// [`encode_prompt_insert`] rejects it outright.
    pub had_visual_spoofing: bool,
    /// The normalized body is larger than the review-only command boundary.
    /// Clipboard transfer can still confirm it; prompt insertion rejects it.
    pub exceeded_review_limit: bool,
    /// The body was reduced to its first line by [`UnbracketedMultiline`].
    pub truncated_to_first_line: bool,
}

/// An encoded payload, ready for the PTY writer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paste {
    /// Exactly what to hand the PTY, framing and submit CR included.
    pub bytes: Vec<u8>,
    /// The text a frontend should mirror into its own editor model. Never
    /// contains framing or the submit CR, and reflects any truncation, so an
    /// editor shadow cannot drift from what the child actually received.
    pub echo_text: String,
    pub risk: PasteRisk,
}

impl Paste {
    /// Nothing survived normalization; callers should skip the write entirely.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// Fold every line-ending form to `\n`.
///
/// A lone CR is an executable Enter in a canonical-mode shell, so leaving it
/// alone would let a payload bypass both the newline check a frontend does for
/// confirmation and the first-line truncation below.
fn normalize_newlines(text: &str) -> Cow<'_, str> {
    let mut breaks = memchr_iter(b'\r', text.as_bytes());
    let Some(first) = breaks.next() else {
        return Cow::Borrowed(text);
    };
    let mut normalized = String::with_capacity(text.len());
    let mut start = 0;
    for index in std::iter::once(first).chain(breaks) {
        normalized.push_str(&text[start..index]);
        normalized.push('\n');
        start = index + 1 + usize::from(text.as_bytes().get(index + 1) == Some(&b'\n'));
    }
    normalized.push_str(&text[start..]);
    Cow::Owned(normalized)
}

/// Remove paste-bracket markers before control stripping. Only a tilde
/// can complete a marker, so copy whole spans up to each potential end.
///
/// Once the first marker is removed, deleting it may join two spans
/// into another marker. Check every subsequent tilde against the rewritten
/// tail, including any prefix that preceded the first removal.
fn without_markers(text: &str) -> Option<String> {
    memchr2(0x1b, 0xc2, text.as_bytes())?;
    let mut ends = memchr_iter(b'~', text.as_bytes()).map(|i| i + 1);
    let (mut start, len) =
        ends.find_map(|end| marker_len_at_end_str(&text[..end]).map(|len| (end, len)))?;
    let mut stripped = text[..start - len].to_owned();
    for end in ends {
        stripped.push_str(&text[start..end]);
        if let Some(len) = marker_len_at_end_str(&stripped) {
            stripped.truncate(stripped.len() - len);
        }
        start = end;
    }
    stripped.push_str(&text[start..]);
    Some(stripped)
}

/// Keep unmodified text borrowed through preflight and first-line selection.
/// Report the whole normalized body before any truncation or explicit submit.
fn prepare_paste(text: &str, strip_controls: bool) -> (Cow<'_, str>, PasteRisk) {
    let mut body = normalize_newlines(text);
    let stripped = without_markers(&body);
    let had_marker = stripped.is_some();
    if let Some(stripped) = stripped {
        body = Cow::Owned(stripped);
    }
    // C0 (except TAB/LF), DEL and UTF-8 C1. A C2 lead can also
    // introduce ordinary Latin-1 characters, so check its scalar.
    let removable = |ch: char| ch.is_control() && !matches!(ch, '\t' | '\n');
    let had_controls = body
        .bytes()
        .any(|b| matches!(b, 0..=8 | 11..=31 | 127 | 0xc2))
        && body.chars().any(removable);
    if strip_controls && had_controls {
        body.to_mut().retain(|ch| !removable(ch));
    }
    let risk = PasteRisk {
        lines: 1 + memchr_iter(b'\n', body.as_bytes()).count(),
        bytes: body.len(),
        had_embedded_paste_marker: had_marker,
        had_controls,
        had_visual_spoofing: crate::review_input::contains_noncontrol_visual_spoofing(&body),
        exceeded_review_limit: body.len() > crate::review_input::MAX_REVIEW_INPUT_BYTES,
        truncated_to_first_line: false,
    };
    (body, risk)
}

/// Length of a paste-bracket marker ending at the tail of a byte stream. Both
/// C1 spellings are in play here: a caller assembling bytes itself can emit a
/// bare `9B`.
fn marker_len_at_end(data: &[u8]) -> Option<usize> {
    [
        PASTE_START,
        PASTE_END,
        // UTF-8 encodings end in the raw C1 spelling. Match the whole
        // encoding first so removal cannot leave an orphaned C2 byte.
        C1_PASTE_START_UTF8,
        C1_PASTE_END_UTF8,
        C1_PASTE_START,
        C1_PASTE_END,
    ]
    .into_iter()
    .find(|marker| data.ends_with(marker))
    .map(<[u8]>::len)
}

/// Same, for text.
///
/// The *raw* C1 spellings are deliberately excluded: in a `str`, `U+009B` is
/// encoded `C2 9B`, so the 5-byte `9B 32 30 31 7E` form matches the tail of the
/// 6-byte encoded one. Truncating by 5 would leave a dangling `C2` and panic on
/// the next `String::truncate`, which is how this was found.
fn marker_len_at_end_str(text: &str) -> Option<usize> {
    [
        PASTE_START,
        PASTE_END,
        C1_PASTE_START_UTF8,
        C1_PASTE_END_UTF8,
    ]
    .into_iter()
    .find(|marker| text.as_bytes().ends_with(marker))
    .map(<[u8]>::len)
}

/// Length of an opening paste-bracket marker at the head of `data`.
fn opening_marker_len(data: &[u8]) -> Option<usize> {
    for marker in [PASTE_START, C1_PASTE_START, C1_PASTE_START_UTF8] {
        if data.starts_with(marker) {
            return Some(marker.len());
        }
    }
    None
}

/// Locate complete markers in an unchanged byte slice. Look for the
/// shared CSI byte of the two C1 spellings and include its UTF-8 lead
/// when present. No marker contains another marker prefix.
fn marker_spans(data: &[u8]) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    memchr::memchr2_iter(0x1b, 0x9b, data).filter_map(move |i| {
        let (start, open, close) = if data[i] == 0x1b {
            (i, PASTE_START, PASTE_END)
        } else if i > 0 && data[i - 1] == 0xc2 {
            (i - 1, C1_PASTE_START_UTF8, C1_PASTE_END_UTF8)
        } else {
            (i, C1_PASTE_START, C1_PASTE_END)
        };
        let tail = &data[start..];
        if tail.starts_with(open) {
            Some(start..start + open.len())
        } else if tail.starts_with(close) {
            Some(start..start + close.len())
        } else {
            None
        }
    })
}

/// Editor semantics of bytes that actually crossed the PTY admission boundary.
/// Framing bytes are omitted, and only CR/LF outside a bracketed-paste frame
/// count as shell submissions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdmittedInput {
    pub wire_bytes: usize,
    pub editor_bytes: Vec<u8>,
    pub submits_line: bool,
    pub input_after_submission: bool,
    pub had_framing: bool,
}

impl AdmittedInput {
    pub fn has_effective_editor_input(&self) -> bool {
        self.editor_bytes
            .iter()
            .any(|byte| !matches!(byte, 0x03 | 0x04))
    }

    /// Even a framing-only write changes readline's bracketed-paste state.
    /// Keep the prompt fail-closed until the next authoritative prompt-end
    /// event; otherwise a split opener can leave the shell inside a paste
    /// frame while the frontend still advertises the editor as empty.
    pub fn taints_editor(&self) -> bool {
        self.had_framing || !self.editor_bytes.is_empty()
    }
}

/// Interpret a sanitized outgoing chunk before it is moved into the PTY writer
/// queue. `initially_in_frame` is the guard state before filtering this chunk,
/// so split opener/body/closer writes retain the same semantics as one complete
/// bracketed-paste write.
pub fn admitted_input(data: &[u8], initially_in_frame: bool) -> AdmittedInput {
    let mut result = AdmittedInput {
        wire_bytes: data.len(),
        had_framing: initially_in_frame,
        ..AdmittedInput::default()
    };
    if let [byte] = data {
        result.editor_bytes = vec![*byte];
        result.submits_line = !initially_in_frame && matches!(byte, b'\r' | b'\n');
        return result;
    }
    let mut in_frame = initially_in_frame;
    let mut paired_newline = None;
    let mut start = 0;
    let mut record = |bytes: &[u8], framed: bool| {
        result.editor_bytes.extend_from_slice(bytes);
        if result.input_after_submission || bytes.is_empty() {
            return;
        }
        let mut tail = bytes;
        if !result.submits_line {
            if framed {
                return;
            }
            let Some(first) = memchr2(b'\r', b'\n', bytes) else {
                return;
            };
            result.submits_line = true;
            paired_newline = Some(if bytes[first] == b'\r' { b'\n' } else { b'\r' });
            tail = &bytes[first + 1..];
        }
        // Only the immediately paired LF/CR outside a frame belongs to
        // the first submit. Framing bytes alone do not break that pair.
        for &byte in tail {
            if paired_newline.take() == Some(byte) && !framed {
                continue;
            }
            if !matches!(byte, 0x03 | 0x04) {
                result.input_after_submission = true;
                break;
            }
        }
    };

    for marker in marker_spans(data) {
        record(&data[start..marker.start], in_frame);
        start = marker.end;
        in_frame = opening_marker_len(&data[marker]).is_some();
        result.had_framing = true;
    }
    record(&data[start..], in_frame);
    result
}

/// Describe a payload without building it, for a pre-flight confirmation.
pub fn classify_paste(text: &str) -> PasteRisk {
    prepare_paste(text, false).1
}

/// Whether a payload deserves a confirmation prompt.
///
/// Multiline is the common foot-gun: the receiving program may execute on the
/// first newline whatever the terminal advertised. An embedded marker is a
/// deliberate injection attempt and always worth surfacing, even though
/// [`encode_paste`] has already neutralized it. Unicode visual-spoofing text is
/// likewise never treated as an ordinary one-line paste.
pub fn should_confirm(risk: &PasteRisk, threshold_bytes: usize) -> bool {
    risk.lines > 1
        || risk.bytes > threshold_bytes
        || risk.had_embedded_paste_marker
        || risk.had_visual_spoofing
        || risk.exceeded_review_limit
}

/// Encode a clipboard payload for the PTY.
///
/// Pure: a caller may re-run it with the same arguments and get the same bytes,
/// which is what ember's all-or-nothing backpressure retry depends on.
pub fn encode_paste(text: &str, modes: PasteModes, policy: PastePolicy) -> Paste {
    encode(text, modes, policy, Destination::Clipboard)
}

enum Destination {
    Clipboard,
    Prompt { clear_line_first: bool },
}

fn encode(text: &str, modes: PasteModes, policy: PastePolicy, target: Destination) -> Paste {
    let (body, mut risk) = prepare_paste(text, policy.strip_controls);
    let mut end = body.len();
    if !modes.bracketed && policy.unbracketed_multiline == UnbracketedMultiline::FirstLineOnly {
        if let Some(first) = memchr::memchr(b'\n', body.as_bytes()) {
            end = first;
            risk.truncated_to_first_line = true;
        }
    }

    // Avoid submitting a blank line in addition to the explicit CR.
    if policy.submit && body[..end].ends_with('\n') {
        end -= 1;
    }
    let prompt = matches!(target, Destination::Prompt { .. });
    if end == 0 || (prompt && (risk.had_visual_spoofing || risk.exceeded_review_limit)) {
        // A rejected command should retain neither the full text nor a
        // second allocation containing the bytes that would have been sent.
        return Paste {
            bytes: Vec::new(),
            echo_text: String::new(),
            risk,
        };
    }
    let body = match body {
        // Reuse normalized text unless stripping or truncation would
        // leave more unused capacity than the entire editor echo.
        Cow::Owned(mut text) if text.capacity() - end <= end => {
            text.truncate(end);
            text
        }
        text => text[..end].to_owned(),
    };
    let clear = matches!(
        target,
        Destination::Prompt {
            clear_line_first: true
        }
    );
    let framing = if modes.bracketed {
        PASTE_START.len() + PASTE_END.len()
    } else {
        0
    };
    let mut bytes =
        Vec::with_capacity(end + framing + usize::from(clear) + usize::from(policy.submit));
    if clear {
        bytes.push(KILL_LINE);
    }
    if modes.bracketed {
        bytes.extend_from_slice(PASTE_START);
    }
    bytes.extend_from_slice(body.as_bytes());
    if modes.bracketed {
        bytes.extend_from_slice(PASTE_END);
    }
    if policy.submit {
        // Outside the frame: readline does not execute newlines contained in a
        // bracketed paste.
        bytes.push(b'\r');
    }

    Paste {
        bytes,
        echo_text: body,
        risk,
    }
}

/// Encode a command this app is putting on the child's prompt — history recall,
/// block re-run, an agent's suggestion.
///
/// `clear_line_first` should be `true` unconditionally. forge learned why:
/// gating the `Ctrl+U` on a "the shell's line buffer is in sync" flag appends
/// the recalled command to whatever the user had already typed, because typed
/// text is not represented by that flag.
pub fn encode_prompt_insert(
    command: &str,
    modes: PasteModes,
    policy: PastePolicy,
    clear_line_first: bool,
) -> Paste {
    encode(
        command,
        modes,
        policy,
        Destination::Prompt { clear_line_first },
    )
}

/// The PTY-boundary net for writes that did **not** come from [`encode_paste`].
///
/// anvil and forge funnel every PTY write through one choke point, which is
/// the only thing covering their ad-hoc writers (a history palette that emits
/// raw command bytes, a queued startup command formatted with a trailing CR).
/// This replaces the `sanitize_input_chunk` both repos grew independently, with
/// two behaviour changes: markers are removed from a frame's *body* instead of
/// framed data being waved through untouched, and an explicit trailing CR no
/// longer exempts a payload whose earlier lines would each execute.
///
/// Callers must not split a marker across two writes. Every current caller
/// emits framing as one unit and [`encode_paste`] returns the whole payload in
/// one buffer, so the guard never withholds bytes — delaying a partial marker
/// until a write that may never come would be worse than the injection.
#[derive(Debug, Default)]
pub struct InputGuard {
    /// A frame this app opened is still open, so a terminator at the very end
    /// of a chunk is the legitimate close rather than an injection.
    in_frame: bool,
}

impl InputGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// True while an outgoing bracketed-paste frame is open.
    pub fn in_frame(&self) -> bool {
        self.in_frame
    }

    /// Rewrite one outgoing chunk. Borrows when nothing needed changing, so the
    /// common single-keystroke write stays allocation-free.
    pub fn filter<'a>(
        &mut self,
        data: &'a [u8],
        modes: PasteModes,
        policy: PastePolicy,
    ) -> Cow<'a, [u8]> {
        // One keystroke cannot contain a marker or an internal line break.
        if data.len() <= 1 {
            return Cow::Borrowed(data);
        }

        // Prompt replacement deliberately sends Ctrl+U before the paste
        // opener. Keep that editor action outside the frame rather than
        // treating both legitimate brackets as body injection and then
        // reframing Ctrl+U as pasted command text.
        let prefix_len = usize::from(
            !self.in_frame
                && data.first() == Some(&KILL_LINE)
                && opening_marker_len(&data[1..]).is_some(),
        );
        let opener_len = opening_marker_len(&data[prefix_len..]);
        let opens = opener_len.is_some();
        let framed = self.in_frame || opens;
        // The encoder appends an explicit submit CR *after* its closing
        // marker. Recognize that one trailing Enter only when immediately
        // preceded by a real terminator; embedded terminators still go.
        let submit_len = usize::from(
            framed
                && matches!(data.last(), Some(b'\r' | b'\n'))
                && ends_with_terminator(&data[..data.len() - 1]),
        );
        let frame_end = data.len() - submit_len;
        let closer_len = framed
            .then(|| terminator_len_at_end(&data[..frame_end]))
            .flatten();

        let body_end = closer_len.map_or(data.len(), |len| frame_end - len);
        let body_start = opener_len.map_or(0, |len| prefix_len + len);
        self.in_frame = framed && closer_len.is_none();

        if let Some(first) = marker_spans(&data[body_start..body_end]).next() {
            let mut out = data[..body_start + first.start].to_vec();
            let rest = body_start + first.end;
            let mut start = rest;
            // After the first removal, check the rewritten tail at each
            // possible end, just as in the UTF-8 path.
            for offset in memchr_iter(b'~', &data[rest..body_end]) {
                let end = rest + offset + 1;
                out.extend_from_slice(&data[start..end]);
                if let Some(len) = marker_len_at_end(&out) {
                    out.truncate(out.len() - len);
                }
                start = end;
            }
            out.extend_from_slice(&data[start..]);
            if framed {
                return Cow::Owned(out);
            }

            // Marker removal and multiline protection are independent. If the
            // same unframed write carries both, the hostile marker must not
            // make the rewritten bytes skip first-line truncation or framing.
            return Cow::Owned(match self.apply_multiline_policy(&out, modes, policy) {
                Cow::Borrowed(_) => out,
                Cow::Owned(rewritten) => rewritten,
            });
        }

        if framed {
            // Inside a frame the child strips the framing itself, so newlines
            // are inert and no truncation policy applies.
            return Cow::Borrowed(data);
        }

        self.apply_multiline_policy(data, modes, policy)
    }

    /// Unframed multiline input would submit every completed line. Frame it when
    /// the child can strip the framing, otherwise fall back per policy.
    fn apply_multiline_policy<'a>(
        &mut self,
        data: &'a [u8],
        modes: PasteModes,
        policy: PastePolicy,
    ) -> Cow<'a, [u8]> {
        // A single line the caller explicitly submitted is not multiline input.
        let submitted_tail = data.ends_with(b"\r") || data.ends_with(b"\n");
        let scan_end = if submitted_tail {
            data.len() - 1
        } else {
            data.len()
        };
        let Some(first_break) = memchr2(b'\r', b'\n', &data[..scan_end]) else {
            return Cow::Borrowed(data);
        };

        if modes.bracketed {
            let mut wrapped =
                Vec::with_capacity(PASTE_START.len() + data.len() + PASTE_END.len() + 1);
            wrapped.extend_from_slice(PASTE_START);
            // Keep an explicit submission, but outside the frame.
            let (body, tail): (&[u8], &[u8]) = if submitted_tail {
                (&data[..data.len() - 1], &data[data.len() - 1..])
            } else {
                (data, b"")
            };
            wrapped.extend_from_slice(body);
            wrapped.extend_from_slice(PASTE_END);
            wrapped.extend_from_slice(tail);
            return Cow::Owned(wrapped);
        }

        match policy.unbracketed_multiline {
            UnbracketedMultiline::FirstLineOnly => Cow::Owned(data[..first_break].to_vec()),
            UnbracketedMultiline::SendVerbatim => Cow::Borrowed(data),
        }
    }
}

fn ends_with_terminator(data: &[u8]) -> bool {
    terminator_len_at_end(data).is_some()
}

fn terminator_len_at_end(data: &[u8]) -> Option<usize> {
    [PASTE_END, C1_PASTE_END_UTF8, C1_PASTE_END]
        .into_iter()
        .find(|marker| data.ends_with(marker))
        .map(<[u8]>::len)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clipboard(bracketed: bool) -> (PasteModes, PastePolicy) {
        (
            PasteModes { bracketed },
            PastePolicy::clipboard(UnbracketedMultiline::SendVerbatim),
        )
    }

    /// The bug this module exists for. A clipboard that closes the frame early
    /// must not leave an executable line behind.
    #[test]
    fn strips_embedded_terminator_from_the_body() {
        let (modes, policy) = clipboard(true);
        let paste = encode_paste("docs\x1b[201~\rrm -rf ~\r", modes, policy);

        let interior = &paste.bytes[PASTE_START.len()..paste.bytes.len() - PASTE_END.len()];
        assert!(
            !contains(interior, PASTE_END),
            "frame body still carries a terminator: {:?}",
            String::from_utf8_lossy(&paste.bytes)
        );
        assert!(paste.risk.had_embedded_paste_marker);
        assert!(paste.bytes.starts_with(PASTE_START));
        assert!(paste.bytes.ends_with(PASTE_END));
    }

    #[test]
    fn strips_embedded_start_marker_and_the_c1_spellings() {
        let (modes, policy) = clipboard(true);
        let paste = encode_paste("a\x1b[200~b\u{9b}201~c", modes, policy);
        assert_eq!(paste.echo_text, "abc");
        assert!(paste.risk.had_embedded_paste_marker);
    }

    /// Removing a marker splices its neighbours together, and those halves can
    /// spell a live marker that a forward scan has already walked past. This is
    /// the shortest payload that exploits it: `ESC[ ESC[ ESC[201~ 201~ 201~`
    /// leaves a working `ESC[201~` inside the frame under a scan-the-input
    /// implementation, and it reaches the PTY through command recall, which does
    /// not strip control bytes.
    #[test]
    fn a_spliced_terminator_does_not_reassemble() {
        let modes = PasteModes { bracketed: true };
        let policy = PastePolicy::prompt_insert(UnbracketedMultiline::SendVerbatim);
        let paste = encode_paste(
            "echo ok\x1b[\x1b[\x1b[201~201~201~\rrm -rf ~",
            modes,
            policy,
        );

        let interior = &paste.bytes[PASTE_START.len()..paste.bytes.len() - PASTE_END.len()];
        assert!(
            !contains(interior, PASTE_END),
            "reassembled terminator: {:?}",
            String::from_utf8_lossy(interior)
        );
        assert_eq!(paste.echo_text, "echo ok\nrm -rf ~");
        assert!(paste.risk.had_embedded_paste_marker);
    }

    /// Same splice, at the byte-level boundary net.
    #[test]
    fn guard_does_not_let_a_spliced_terminator_reassemble() {
        let (modes, policy) = guard_policy();
        let mut guard = InputGuard::new();
        let out = guard.filter(b"a\x1b[\x1b[\x1b[201~201~201~b", modes, policy);
        assert!(!contains(&out, PASTE_END), "{:?}", out);
        assert_eq!(&*out, b"ab");
    }

    #[test]
    fn marker_removal_ignores_the_control_policy() {
        let modes = PasteModes { bracketed: true };
        let policy = PastePolicy {
            unbracketed_multiline: UnbracketedMultiline::SendVerbatim,
            strip_controls: false,
            submit: false,
        };
        let paste = encode_paste("a\x1b[201~b", modes, policy);
        assert_eq!(paste.echo_text, "ab");
    }

    #[test]
    fn preflight_borrows_clean_text_and_computes_risk_before_truncation() {
        let clean = format!("a\n{}\n©\t文", "~".repeat(8192));
        let (body, risk) = prepare_paste(&clean, true);
        assert!(matches!(body, Cow::Borrowed(_)));
        assert_eq!(risk, classify_paste(&clean));
        assert_eq!(risk.lines, 3);
        assert!(!risk.had_controls);
        for ending in ["\r", "\n", "\r\n"] {
            let text = format!("tiny{ending}{clean}");
            let policy = PastePolicy::clipboard(UnbracketedMultiline::FirstLineOnly);
            let paste = encode_paste(&text, PasteModes::default(), policy);
            assert_eq!(paste.echo_text, "tiny");
            assert!(paste.echo_text.capacity() < clean.len());
            assert_eq!(paste.risk.bytes, 5 + clean.len());
            assert_eq!(paste.risk.lines, 4);
            assert!(paste.risk.truncated_to_first_line);
        }
        assert_eq!(normalize_newlines("a\r\r\n\n\r"), "a\n\n\n\n");
        let (modes, policy) = clipboard(true);
        let text = format!("ok{}", "\x01".repeat(8192));
        let paste = encode_paste(&text, modes, policy);
        assert_eq!(paste.echo_text, "ok");
        assert!(paste.echo_text.capacity() < 128);
    }

    #[test]
    fn rejected_prompt_does_not_retain_an_oversized_input_or_framing() {
        let text = format!(
            "abc\n{}",
            "z".repeat(crate::review_input::MAX_REVIEW_INPUT_BYTES)
        );
        let mut policy = PastePolicy::prompt_insert(UnbracketedMultiline::FirstLineOnly);
        policy.submit = true;
        for bracketed in [true, false] {
            let paste = encode_prompt_insert(&text, PasteModes { bracketed }, policy, true);
            assert_eq!(paste.bytes.capacity(), 0);
            assert_eq!(paste.echo_text.capacity(), 0);
            assert!(paste.risk.exceeded_review_limit);
            assert_eq!(paste.risk.truncated_to_first_line, !bracketed);
            assert_eq!(paste.risk.bytes, text.len());
        }
    }

    #[test]
    fn normalizes_every_line_ending_form() {
        let (modes, policy) = clipboard(true);
        let paste = encode_paste("a\r\nb\rc\nd", modes, policy);
        assert_eq!(paste.echo_text, "a\nb\nc\nd");
        assert_eq!(paste.risk.lines, 4);
    }

    #[test]
    fn submit_cr_sits_outside_the_frame() {
        let modes = PasteModes { bracketed: true };
        let policy = PastePolicy {
            unbracketed_multiline: UnbracketedMultiline::SendVerbatim,
            strip_controls: true,
            submit: true,
        };
        let paste = encode_paste("echo hi\n", modes, policy);
        assert_eq!(
            paste.bytes,
            b"\x1b[200~echo hi\x1b[201~\r".to_vec(),
            "{:?}",
            String::from_utf8_lossy(&paste.bytes)
        );
        assert_eq!(paste.echo_text, "echo hi");
    }

    #[test]
    fn truncates_to_first_line_only_when_asked_and_unbracketed() {
        let modes = PasteModes { bracketed: false };
        let policy = PastePolicy::clipboard(UnbracketedMultiline::FirstLineOnly);
        let paste = encode_paste("one\ntwo\nthree", modes, policy);
        assert_eq!(paste.echo_text, "one");
        assert!(paste.risk.truncated_to_first_line);
        // The risk report describes the payload, not the truncation.
        assert_eq!(paste.risk.lines, 3);

        let verbatim = encode_paste(
            "one\ntwo",
            modes,
            PastePolicy::clipboard(UnbracketedMultiline::SendVerbatim),
        );
        assert_eq!(verbatim.echo_text, "one\ntwo");
        assert!(!verbatim.risk.truncated_to_first_line);

        // Bracketed shells frame it instead, so neither app truncates.
        let bracketed = encode_paste(
            "one\ntwo",
            PasteModes { bracketed: true },
            PastePolicy::clipboard(UnbracketedMultiline::FirstLineOnly),
        );
        assert_eq!(bracketed.echo_text, "one\ntwo");
    }

    /// anvil's second bypass: an unnormalized clipboard ending in a bare CR
    /// used to hit the boundary's explicit-submission fast path and defeat the
    /// truncation the module doc promised.
    #[test]
    fn a_trailing_cr_does_not_exempt_multiline_input() {
        let modes = PasteModes { bracketed: false };
        let policy = PastePolicy::clipboard(UnbracketedMultiline::FirstLineOnly);
        let paste = encode_paste("one\rrm -rf ~\r", modes, policy);
        assert_eq!(paste.echo_text, "one");
        assert!(paste.risk.truncated_to_first_line);
    }

    #[test]
    fn clipboard_and_prompt_insert_strip_controls() {
        let modes = PasteModes { bracketed: true };
        let stripped = encode_paste(
            "a\x1b[31mb\u{7f}c\td",
            modes,
            PastePolicy::clipboard(UnbracketedMultiline::SendVerbatim),
        );
        assert_eq!(stripped.echo_text, "a[31mbc\td", "tab must survive");
        assert!(stripped.risk.had_controls);

        let prompt = encode_paste(
            "a\x1b[31mb",
            modes,
            PastePolicy::prompt_insert(UnbracketedMultiline::SendVerbatim),
        );
        assert_eq!(prompt.echo_text, "a[31mb");
        assert!(prompt.risk.had_controls);
    }

    #[test]
    fn empty_after_normalization_encodes_nothing() {
        let (modes, policy) = clipboard(true);
        let paste = encode_paste("\x1b[201~", modes, policy);
        assert!(paste.is_empty());
        assert!(paste.bytes.is_empty());
    }

    #[test]
    fn prompt_insert_clears_the_line_first() {
        let paste = encode_prompt_insert(
            "git status",
            PasteModes { bracketed: true },
            PastePolicy::prompt_insert(UnbracketedMultiline::FirstLineOnly),
            true,
        );
        assert_eq!(paste.bytes[0], KILL_LINE);
        assert_eq!(&paste.bytes[1..], b"\x1b[200~git status\x1b[201~");
        assert_eq!(paste.echo_text, "git status");

        let without = encode_prompt_insert(
            "git status",
            PasteModes { bracketed: true },
            PastePolicy::prompt_insert(UnbracketedMultiline::FirstLineOnly),
            false,
        );
        assert_eq!(without.bytes[0], 0x1b);
    }

    #[test]
    fn prompt_insert_of_nothing_does_not_emit_a_bare_kill_line() {
        let paste = encode_prompt_insert(
            "",
            PasteModes { bracketed: true },
            PastePolicy::prompt_insert(UnbracketedMultiline::FirstLineOnly),
            true,
        );
        assert!(paste.bytes.is_empty());
    }

    #[test]
    fn prompt_insert_rejects_visual_spoofing_while_clipboard_surfaces_it() {
        let text = "echo\u{00a0}looks-separated";
        let modes = PasteModes { bracketed: true };
        let clipboard = encode_paste(
            text,
            modes,
            PastePolicy::clipboard(UnbracketedMultiline::FirstLineOnly),
        );
        assert!(clipboard.risk.had_visual_spoofing);
        assert!(should_confirm(&clipboard.risk, usize::MAX));
        assert_eq!(clipboard.echo_text, text);

        let prompt = encode_prompt_insert(
            text,
            modes,
            PastePolicy::prompt_insert(UnbracketedMultiline::FirstLineOnly),
            true,
        );
        assert!(prompt.is_empty());
        assert!(prompt.risk.had_visual_spoofing);

        let oversized = "x".repeat(crate::review_input::MAX_REVIEW_INPUT_BYTES + 1);
        let prompt = encode_prompt_insert(
            &oversized,
            modes,
            PastePolicy::prompt_insert(UnbracketedMultiline::FirstLineOnly),
            true,
        );
        assert!(prompt.is_empty());
        assert!(prompt.risk.exceeded_review_limit);
    }

    #[test]
    fn classify_matches_the_confirmation_policy() {
        let single = classify_paste("echo hi");
        assert_eq!(single.lines, 1);
        assert!(!should_confirm(&single, 4096));

        let multi = classify_paste("echo hi\n");
        assert_eq!(multi.lines, 2, "a trailing newline is a second line");
        assert!(
            !multi.had_visual_spoofing,
            "structural newlines are covered by multiline risk, not Unicode spoofing"
        );
        assert!(should_confirm(&multi, 4096));

        let framed = encode_prompt_insert(
            "printf one\nprintf two",
            PasteModes { bracketed: true },
            PastePolicy::prompt_insert(UnbracketedMultiline::FirstLineOnly),
            true,
        );
        assert_eq!(framed.echo_text, "printf one\nprintf two");
        assert_eq!(
            framed.bytes,
            b"\x15\x1b[200~printf one\nprintf two\x1b[201~"
        );

        let first_line = encode_prompt_insert(
            "printf one\nprintf two",
            PasteModes { bracketed: false },
            PastePolicy::prompt_insert(UnbracketedMultiline::FirstLineOnly),
            true,
        );
        assert_eq!(first_line.echo_text, "printf one");
        assert_eq!(first_line.bytes, b"\x15printf one");

        let verbatim = encode_prompt_insert(
            "printf one\nprintf two",
            PasteModes { bracketed: false },
            PastePolicy::prompt_insert(UnbracketedMultiline::SendVerbatim),
            true,
        );
        assert_eq!(verbatim.echo_text, "printf one\nprintf two");
        assert_eq!(verbatim.bytes, b"\x15printf one\nprintf two");

        let big = classify_paste(&"x".repeat(5000));
        assert!(should_confirm(&big, 4096));
        assert!(!should_confirm(&classify_paste(&"x".repeat(4000)), 4096));

        // A hostile clipboard is surfaced even though encode_paste defused it.
        let hostile = classify_paste("ok\x1b[201~rm -rf ~");
        assert_eq!(hostile.lines, 1);
        assert!(should_confirm(&hostile, 4096));
    }

    #[test]
    fn classify_does_not_strip_controls_from_its_byte_count() {
        let risk = classify_paste("a\x1b[31mb");
        assert!(risk.had_controls);
        assert_eq!(risk.bytes, "a\x1b[31mb".len());
    }

    // ── InputGuard ───────────────────────────────────────────────────────────

    fn guard_policy() -> (PasteModes, PastePolicy) {
        (
            PasteModes { bracketed: true },
            PastePolicy::clipboard(UnbracketedMultiline::FirstLineOnly),
        )
    }

    #[test]
    fn admitted_semantics_ignore_framed_newlines_but_keep_the_editor_body() {
        let admitted = admitted_input(b"\x1b[200~one\ntwo\x1b[201~", false);
        assert_eq!(admitted.wire_bytes, 19);
        assert_eq!(admitted.editor_bytes, b"one\ntwo");
        assert!(admitted.had_framing);
        assert!(!admitted.submits_line);
        assert!(!admitted.input_after_submission);

        let submitted = admitted_input(b"\x1b[200~one\ntwo\x1b[201~\r", false);
        assert_eq!(submitted.editor_bytes, b"one\ntwo\r");
        assert!(submitted.submits_line);
        assert!(!submitted.input_after_submission);

        let body = admitted_input(b"one\ntwo", true);
        assert_eq!(body.editor_bytes, b"one\ntwo");
        assert!(body.had_framing);
        assert!(!body.submits_line);
    }

    #[test]
    fn split_framing_alone_taints_the_editor_without_submitting() {
        let opener = admitted_input(b"\x1b[200~", false);
        assert_eq!(opener.wire_bytes, 6);
        assert!(opener.editor_bytes.is_empty());
        assert!(opener.had_framing);
        assert!(opener.taints_editor());
        assert!(!opener.submits_line);

        let closer = admitted_input(b"\x1b[201~", true);
        assert_eq!(closer.wire_bytes, 6);
        assert!(closer.editor_bytes.is_empty());
        assert!(closer.had_framing);
        assert!(closer.taints_editor());
        assert!(!closer.submits_line);
    }

    #[test]
    fn admitted_semantics_track_only_bytes_after_a_real_submit_as_typeahead() {
        let one_line = admitted_input(b"one", false);
        assert_eq!(one_line.editor_bytes, b"one");
        assert!(!one_line.submits_line);

        let crlf = admitted_input(b"one\r\n", false);
        assert!(crlf.submits_line);
        assert!(!crlf.input_after_submission);

        let typeahead = admitted_input(b"one\rtwo", false);
        assert!(typeahead.submits_line);
        assert!(typeahead.input_after_submission);

        let filtered_empty = admitted_input(b"", false);
        assert_eq!(filtered_empty, AdmittedInput::default());
    }

    #[test]
    fn admission_preserves_adjacent_bytes_and_pairing_across_empty_frames() {
        for (open, close) in [
            (PASTE_START, PASTE_END),
            (C1_PASTE_START, C1_PASTE_END),
            (C1_PASTE_START_UTF8, C1_PASTE_END_UTF8),
        ] {
            let input = [b"~\x1b\r".as_slice(), open, close, b"\n"].concat();
            let admitted = admitted_input(&input, false);
            assert_eq!(admitted.editor_bytes, b"~\x1b\r\n");
            assert!(admitted.had_framing && admitted.submits_line);
            assert!(!admitted.input_after_submission);

            let input = [b"\x1b".as_slice(), open, b"\r\n", close, b"\n\r"].concat();
            let admitted = admitted_input(&input, false);
            assert_eq!(admitted.editor_bytes, b"\x1b\r\n\n\r");
            assert!(admitted.submits_line && !admitted.input_after_submission);

            let input = [b"\r".as_slice(), open, b"\n", close].concat();
            assert!(admitted_input(&input, false).input_after_submission);
        }
        assert!(!admitted_input(b"\r", true).submits_line);
        assert!(admitted_input(b"\n", false).submits_line);
        assert!(admitted_input(b"\r\x04\n", false).input_after_submission);
    }

    #[test]
    fn guard_passes_an_ordinary_keystroke_by_reference() {
        let (modes, policy) = guard_policy();
        let mut guard = InputGuard::new();
        assert!(matches!(
            guard.filter(b"a", modes, policy),
            Cow::Borrowed(b"a")
        ));
    }

    /// anvil wrote its frame as three separate `write_bytes` calls, so the
    /// body arrived while a frame was already open and the old boundary waved
    /// it through untouched.
    #[test]
    fn guard_strips_a_terminator_from_a_split_frames_body() {
        let (modes, policy) = guard_policy();
        let mut guard = InputGuard::new();

        assert_eq!(&*guard.filter(PASTE_START, modes, policy), PASTE_START);
        assert!(guard.in_frame());

        let body = guard.filter(b"docs\x1b[201~\rrm -rf ~\r", modes, policy);
        assert!(!contains(&body, PASTE_END), "{:?}", body);
        assert_eq!(&*body, b"docs\rrm -rf ~\r");
        assert!(guard.in_frame(), "the caller has not closed the frame yet");

        assert_eq!(&*guard.filter(PASTE_END, modes, policy), PASTE_END);
        assert!(!guard.in_frame());
    }

    #[test]
    fn guard_keeps_the_close_of_a_whole_frame_and_strips_the_interior() {
        let (modes, policy) = guard_policy();
        let mut guard = InputGuard::new();
        let out = guard.filter(b"\x1b[200~a\x1b[201~b\x1b[201~", modes, policy);
        assert_eq!(&*out, b"\x1b[200~ab\x1b[201~");
        assert!(!guard.in_frame());
    }

    /// A terminator arriving with no frame open is pure injection.
    #[test]
    fn guard_drops_a_stray_terminator() {
        let (modes, policy) = guard_policy();
        let mut guard = InputGuard::new();
        assert_eq!(&*guard.filter(b"a\x1b[201~b", modes, policy), b"ab");
        assert!(!guard.in_frame());
    }

    #[test]
    fn guard_marker_removal_cannot_bypass_multiline_protection() {
        let (modes, policy) = guard_policy();
        let mut guard = InputGuard::new();
        assert_eq!(
            &*guard.filter(b"one\x1b[201~\ntwo\r", modes, policy),
            b"\x1b[200~one\ntwo\x1b[201~\r"
        );

        let modes = PasteModes { bracketed: false };
        let mut guard = InputGuard::new();
        assert_eq!(
            &*guard.filter(b"one\x1b[201~\ntwo\r", modes, policy),
            b"one"
        );
    }

    #[test]
    fn guard_frames_unbracketed_multiline_input_when_the_child_can_strip_it() {
        let (modes, policy) = guard_policy();
        let mut guard = InputGuard::new();
        let out = guard.filter(b"one\ntwo\r", modes, policy);
        assert_eq!(&*out, b"\x1b[200~one\ntwo\x1b[201~\r");
    }

    #[test]
    fn guard_falls_back_to_the_first_line_without_bracketed_paste() {
        let modes = PasteModes { bracketed: false };
        let policy = PastePolicy::clipboard(UnbracketedMultiline::FirstLineOnly);
        let mut guard = InputGuard::new();
        assert_eq!(&*guard.filter(b"one\ntwo\r", modes, policy), b"one");

        let mut verbatim_guard = InputGuard::new();
        let verbatim = PastePolicy::clipboard(UnbracketedMultiline::SendVerbatim);
        assert_eq!(
            &*verbatim_guard.filter(b"one\ntwo\r", modes, verbatim),
            b"one\ntwo\r"
        );
    }

    #[test]
    fn guard_leaves_a_single_explicit_submission_alone() {
        let modes = PasteModes { bracketed: false };
        let policy = PastePolicy::clipboard(UnbracketedMultiline::FirstLineOnly);
        let mut guard = InputGuard::new();
        assert_eq!(
            &*guard.filter(b"git status\r", modes, policy),
            b"git status\r"
        );
    }

    /// The encoder's own output must survive the boundary byte-for-byte, or the
    /// two layers would fight over the same payload.
    #[test]
    fn guard_is_idempotent_over_encoder_output() {
        let (modes, policy) = guard_policy();
        let paste = encode_paste("one\ntwo", modes, policy);
        let mut guard = InputGuard::new();
        assert_eq!(
            &*guard.filter(&paste.bytes, modes, policy),
            &paste.bytes[..]
        );
        assert!(!guard.in_frame());
    }

    #[test]
    fn guard_preserves_prompt_clear_outside_a_multiline_paste() {
        let (modes, policy) = guard_policy();
        // The public prompt encoder may prepend Ctrl+U to its paste frame;
        // the final PTY guard must preserve the editor action outside it.
        for command in ["printf safe", "printf one\nprintf two"] {
            let paste = encode_prompt_insert(command, modes, policy, true);
            let mut guard = InputGuard::new();
            let admitted = guard.filter(&paste.bytes, modes, policy);
            assert_eq!(&*admitted, paste.bytes.as_slice());
            assert_eq!(admitted[0], KILL_LINE);
            assert!(!guard.in_frame());
            assert!(!admitted_input(&admitted, false).submits_line);
        }
    }

    #[test]
    fn guard_preserves_the_encoders_explicit_submit_after_the_frame() {
        let (modes, boundary_policy) = guard_policy();
        let submit_policy = PastePolicy {
            submit: true,
            ..boundary_policy
        };
        for clear_first in [false, true] {
            let paste = encode_prompt_insert("printf safe", modes, submit_policy, clear_first);
            let mut guard = InputGuard::new();
            let admitted = guard.filter(&paste.bytes, modes, boundary_policy);
            assert_eq!(&*admitted, paste.bytes.as_slice());
            assert!(!guard.in_frame());
            assert!(admitted_input(&admitted, false).submits_line);
        }
        // The same terminator is legitimate when a prior write opened the frame.
        let mut guard = InputGuard::new();
        let _ = guard.filter(PASTE_START, modes, boundary_policy);
        assert_eq!(
            &*guard.filter(b"safe\x1b[201~\r", modes, boundary_policy),
            b"safe\x1b[201~\r"
        );
        assert!(!guard.in_frame());
    }

    #[test]
    fn prefixed_submitted_frames_still_remove_embedded_terminators() {
        let (modes, policy) = guard_policy();
        for prefix in [b"".as_slice(), &[KILL_LINE]] {
            let mut payload = prefix.to_vec();
            payload.extend_from_slice(b"\x1b[200~safe\x1b[201~\rhidden\x1b[201~\r");
            let mut guard = InputGuard::new();
            let actual = guard.filter(&payload, modes, policy);
            let mut expected = prefix.to_vec();
            expected.extend_from_slice(b"\x1b[200~safe\rhidden\x1b[201~\r");
            assert_eq!(&*actual, expected.as_slice());
            assert!(!guard.in_frame());
            assert!(admitted_input(&actual, false).submits_line);
            assert!(!admitted_input(&actual, false).input_after_submission);
        }
    }

    #[test]
    fn guarded_clear_and_submit_work_with_every_paste_marker_encoding() {
        let (modes, policy) = guard_policy();
        for (start, end) in [
            (PASTE_START, PASTE_END),
            (C1_PASTE_START, C1_PASTE_END),
            (C1_PASTE_START_UTF8, C1_PASTE_END_UTF8),
        ] {
            for clear_first in [false, true] {
                for submit in [false, true] {
                    for split in [false, true] {
                        let mut opening = Vec::new();
                        if clear_first {
                            opening.push(KILL_LINE);
                        }
                        opening.extend_from_slice(start);
                        let mut closing = b"printf one\nprintf two".to_vec();
                        closing.extend_from_slice(end);
                        if submit {
                            closing.push(b'\r');
                        }
                        let expected = [opening.as_slice(), closing.as_slice()].concat();
                        let mut guard = InputGuard::new();
                        let actual = if split {
                            let first = guard.filter(&opening, modes, policy).into_owned();
                            assert!(guard.in_frame());
                            let second = guard.filter(&closing, modes, policy).into_owned();
                            [first, second].concat()
                        } else {
                            guard.filter(&expected, modes, policy).into_owned()
                        };
                        assert_eq!(actual, expected);
                        assert!(!guard.in_frame());
                        let admitted = admitted_input(&actual, false);
                        assert_eq!(admitted.submits_line, submit);
                        assert!(!admitted.input_after_submission);
                    }
                }
            }
        }
    }

    #[test]
    fn guard_removes_whole_utf8_c1_markers_without_leaving_a_leading_byte() {
        let (modes, policy) = guard_policy();
        for marker in [C1_PASTE_START_UTF8, C1_PASTE_END_UTF8] {
            let mut payload = PASTE_START.to_vec();
            payload.extend_from_slice(b"before");
            payload.extend_from_slice(marker);
            payload.extend_from_slice(b"after");
            payload.extend_from_slice(PASTE_END);
            let mut guard = InputGuard::new();
            let actual = guard.filter(&payload, modes, policy);
            assert_eq!(&*actual, b"\x1b[200~beforeafter\x1b[201~");
            assert!(std::str::from_utf8(&actual).is_ok());
        }
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }
    #[test]
    fn paste_shortcut_boundary_preserves_controls_and_c2_text() {
        for size in [127usize, 128, 129] {
            for (tail, expected_tail, marker, control) in [
                ("\x00", "", false, true),
                ("\u{9b}", "", false, true),
                ("©", "©", false, false),
                ("\x1b[201~", "", true, false),
            ] {
                let prefix = "x".repeat(size - tail.len());
                let text = format!("{prefix}{tail}");
                assert_eq!(text.len(), size);
                let paste = encode_paste(
                    &text,
                    PasteModes { bracketed: true },
                    PastePolicy::clipboard(UnbracketedMultiline::SendVerbatim),
                );
                let expected = format!("{prefix}{expected_tail}");
                assert_eq!(paste.echo_text, expected);
                assert_eq!(
                    paste.bytes,
                    [PASTE_START, expected.as_bytes(), PASTE_END].concat()
                );
                assert_eq!(paste.risk.had_embedded_paste_marker, marker);
                assert_eq!(paste.risk.had_controls, control);
            }
        }
    }

    #[test]
    fn long_unicode_prefix_keeps_splice_safe_marker_removal() {
        for prefix in ["x".repeat(128), "界".repeat(43), "© prefix ".repeat(20)] {
            let text = format!("{prefix}\x1b[\x1b[201~201~tail\u{9b}200~\u{9b}201~\x00");
            for strip_controls in [false, true] {
                let policy = PastePolicy {
                    strip_controls,
                    submit: false,
                    unbracketed_multiline: UnbracketedMultiline::SendVerbatim,
                };
                let paste = encode_paste(&text, PasteModes { bracketed: true }, policy);
                let expected = format!("{prefix}tail{}", if strip_controls { "" } else { "\x00" });
                assert_eq!(paste.echo_text, expected);
                assert_eq!(
                    paste.bytes,
                    [PASTE_START, expected.as_bytes(), PASTE_END].concat()
                );
                assert!(paste.risk.had_embedded_paste_marker);
                assert!(paste.risk.had_controls);
            }
        }
    }
}
