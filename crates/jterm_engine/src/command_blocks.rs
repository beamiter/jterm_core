//! Bounded read-only records from opt-in observed PTY shell markers.
use crate::{
    archived_text::{ArchiveAnnotationBuilder, ArchiveAnnotations, ArchiveStyle},
    block_contract::{classify_completed, CompletedBlockOutcome, CompletionProvenance},
    parser::{Event, StringKind},
    shell_markers::{self, CommandMeta, ShellMarker},
};
use std::{collections::VecDeque, ops::Range};
use unicode_width::UnicodeWidthChar;

const RETAINED_BLOCKS: usize = 8;
/// Maximum retained UTF-8 text per observed command, excluding PTY controls.
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputUnavailable {
    ScreenOperation,
    /// Legacy observations that discarded all text on overflow.
    ByteLimit,
}

/// Original bytes between the accepted command-start and command-end marks.
/// The offsets are relative to this terminal's observed PTY stream. They
/// locate the source, even when presentation has omitted control sequences
/// or could not retain any text from that range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutputSource {
    pub bytes: Range<u64>,
    pub start_event: u64,
    pub end_event: u64,
    /// Columns and rows when the corresponding mark was consumed.
    pub start_size: (usize, usize),
    pub end_size: (usize, usize),
    pub resized: bool,
}

/// A marker's location in its source stream, independent of PTY read boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellMarkerPosition {
    sequence: u64,
    start: u64,
    end: u64,
}

impl ShellMarkerPosition {
    pub fn sequence(self) -> u64 {
        self.sequence
    }

    pub fn packet_bytes(self) -> Range<u64> {
        self.start..self.end
    }
}

/// Position clock for the shell marker observer owned by one PTY.
#[derive(Default)]
pub struct ShellMarkerClock {
    offset: u64,
    sequence: u64,
}

impl ShellMarkerClock {
    /// Advance the observed byte position and return this feed's starting offset.
    pub fn begin_feed(&mut self, len: usize) -> Option<u64> {
        let base = self.offset;
        self.offset = base.saturating_add(len as u64);
        (self.offset < u64::MAX).then_some(base)
    }

    /// Count one recognized OSC lifecycle marker at the exclusive packet end.
    pub fn osc(
        &mut self,
        end: Option<u64>,
        payload_len: usize,
        bel: bool,
    ) -> Option<ShellMarkerPosition> {
        let sequence = self.sequence.checked_add(1)?;
        self.sequence = sequence;
        let end = end.filter(|end| *end <= self.offset)?;
        // Both OSC terminators are accepted across input splits. The parser
        // provides the original, unmodified OSC payload.
        let framed_len = (payload_len as u64).checked_add(if bel { 3 } else { 4 })?;
        Some(ShellMarkerPosition {
            sequence,
            start: end.checked_sub(framed_len)?,
            end,
        })
    }
}

/// A report from the PTY stream. Every field is display data; the PTY does
/// not authenticate the sender of a marker or authorize any follow-up action.
#[derive(Clone, Debug)]
pub struct CommandBlock {
    pub sequence: u64,
    pub execution_id: String,
    pub shell_session: Option<String>,
    pub shell_sequence: Option<u64>,
    pub shell_started_at_ms: Option<u64>,
    pub command: String,
    pub cwd: Option<String>,
    pub outcome: CompletedBlockOutcome,
    pub provenance: CompletionProvenance,
    /// Display text. Each concealed UTF-8 byte is retained as a space.
    pub output: Result<String, OutputUnavailable>,
    /// Parsed UTF-8 bytes omitted from the start of a retained text capture.
    pub output_omitted_bytes: usize,
    pub output_annotations: Option<ArchiveAnnotations>,
    pub output_source: Option<CommandOutputSource>,
}

impl CommandBlock {
    /// Recover the metadata from this block's original Start marker.
    pub fn start_metadata(&self) -> CommandMeta {
        CommandMeta {
            id: Some(self.execution_id.clone()),
            session_id: self.shell_session.clone(),
            seq: self.shell_sequence,
            started_at_ms: self.shell_started_at_ms,
            command: Some(self.command.clone()),
            cwd: self.cwd.clone(),
            ..CommandMeta::default()
        }
    }
}

#[derive(Default)]
enum Prompt {
    #[default]
    None,
    Started,
    Ready,
}

struct Active {
    execution_id: String,
    shell_session: Option<String>,
    shell_sequence: Option<u64>,
    shell_started_at_ms: Option<u64>,
    command: String,
    cwd: Option<String>,
    output: Result<VecDeque<u8>, OutputUnavailable>,
    output_omitted_bytes: usize,
    output_annotations: ArchiveAnnotationBuilder,
    carriage_return: bool,
    suspended_alternate: bool,
    start_position: Option<ShellMarkerPosition>,
    start_size: (usize, usize),
    resized: bool,
}

impl Active {
    fn append(&mut self, text: &str, style: ArchiveStyle, target: Option<&str>) {
        let Ok(output) = &mut self.output else {
            return;
        };
        // Evict before appending, even for a single oversized ASCII run. A
        // ring avoids copying the entire capture on each subsequent scalar.
        let excess = (output.len() + text.len()).saturating_sub(MAX_OUTPUT_BYTES);
        let evicted = excess.min(output.len());
        if excess != 0 {
            if self.output_omitted_bytes == 0 {
                // These offsets can no longer be published. Drop the owned
                // link targets now, even if this command runs indefinitely.
                self.output_annotations = ArchiveAnnotationBuilder::default();
            }
            output.drain(..evicted);
            self.output_omitted_bytes = self.output_omitted_bytes.saturating_add(excess);
        }
        let start = output.len();
        let retained = &text.as_bytes()[excess - evicted..];
        // A non-power-of-two first run can make the last doubling almost
        // twice the text limit. Completed blocks keep this buffer as well.
        if start + retained.len() > output.capacity() && output.capacity() > MAX_OUTPUT_BYTES / 2 {
            output.reserve_exact(MAX_OUTPUT_BYTES - start);
        }
        // SGR 8 bytes must stay hidden even after a truncated capture or
        // a fragmented style stream loses the optional annotations. Keep
        // one space per byte so offsets and the eviction budget still
        // describe the original UTF-8 stream. Newlines use default style.
        let target = if style.flags.concealed() {
            output.resize(start + retained.len(), b' ');
            None
        } else {
            output.extend(retained);
            target
        };
        // Spans and links use absolute offsets in the original text.
        if self.output_omitted_bytes == 0 {
            self.output_annotations
                .push(start..output.len(), style, target);
        }
    }

    fn unavailable(&mut self) {
        if self.output.is_ok() {
            self.output = Err(OutputUnavailable::ScreenOperation);
            self.output_annotations = ArchiveAnnotationBuilder::default();
            self.output_omitted_bytes = 0;
        }
    }

    fn observe_output(&mut self, event: &Event<'_>, style: ArchiveStyle, target: Option<&str>) {
        if self.output.is_err() {
            return;
        }
        match event {
            Event::Ascii(bytes) if !self.carriage_return => {
                self.append(
                    std::str::from_utf8(bytes).expect("ASCII parser run"),
                    style,
                    target,
                );
            }
            Event::Print(ch) if !self.carriage_return && matches!(ch.width(), Some(1 | 2)) => {
                self.append(ch.encode_utf8(&mut [0; 4]), style, target);
            }
            Event::Control(b'\t') if !self.carriage_return => self.append("\t", style, target),
            Event::Control(b'\n') => {
                self.append("\n", ArchiveStyle::default(), None);
                self.carriage_return = false;
            }
            Event::Control(b'\r') => {
                if self
                    .output
                    .as_ref()
                    .is_ok_and(|text| !text.is_empty() && text.back() != Some(&b'\n'))
                {
                    self.carriage_return = true;
                }
            }
            Event::Boundary | Event::Control(0 | 7) => {}
            Event::Csi {
                private_prefix: None,
                intermediates,
                final_byte: b'm',
                ..
            } if intermediates.is_empty() => {}
            Event::String {
                kind: StringKind::Osc,
                payload,
                ..
            } if payload.starts_with(b"1337;CurrentDir=")
                || [b"0;", b"1;", b"2;", b"7;", b"8;"]
                    .iter()
                    .any(|prefix| payload.starts_with(*prefix)) => {}
            // Cursor visibility, keyboard protocol and title-stack cleanup
            // emitted after Vim leaves 1049 do not rewrite main-screen text.
            Event::Csi {
                private_prefix: Some(b'?'),
                params,
                intermediates,
                final_byte: b'h' | b'l',
                ..
            } if intermediates.is_empty() && params.as_slice() == [25] => {}
            Event::Csi {
                private_prefix: Some(b'>'),
                params,
                intermediates,
                final_byte: b'm',
                ..
            } if intermediates.is_empty()
                && params.first() == Some(&4)
                && params.len() <= 2
                && params.get(1).copied().unwrap_or(0) <= 2 => {}
            Event::Csi {
                private_prefix: None,
                params,
                intermediates,
                final_byte: b't',
                ..
            } if intermediates.is_empty() && matches!(params.as_slice(), [22 | 23, 0, 0]) => {}
            // Cursor edits, graphics, fullscreen and other operations cannot
            // be represented faithfully by this line-oriented output view.
            _ => self.unavailable(),
        }
    }
}

#[derive(Default)]
pub(crate) struct CommandBlocks {
    prompt: Prompt,
    prompt_generation: u64,
    input_submitted: bool,
    active: Option<Active>,
    completed: VecDeque<CommandBlock>,
    sequence: u64,
    markers: ShellMarkerClock,
}

impl CommandBlocks {
    pub(crate) fn prompt_ready(&self) -> bool {
        matches!(self.prompt, Prompt::Ready) && !self.input_submitted && self.active.is_none()
    }

    pub(crate) fn prompt_generation(&self) -> Option<u64> {
        (self.prompt_ready() && self.prompt_generation < u64::MAX).then_some(self.prompt_generation)
    }

    pub(crate) fn command_running(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn input_submitted(&mut self) {
        self.input_submitted = true;
    }

    pub(crate) fn completed(&self) -> &VecDeque<CommandBlock> {
        &self.completed
    }

    pub(crate) fn resized(&mut self) {
        if let Some(active) = &mut self.active {
            active.resized = true;
            active.unavailable();
        }
    }

    pub(crate) fn begin_feed(&mut self, len: usize) -> Option<u64> {
        self.markers.begin_feed(len)
    }

    pub(crate) fn reset_live(&mut self) {
        self.prompt = Prompt::None;
        self.input_submitted = false;
        self.active = None;
    }

    /// Ordinary SGR leaves output alone. Alternate-screen transitions still
    /// need the observer to update its prompt and active output state.
    pub(crate) fn can_skip_sgr_observation(&self, alternate: bool) -> bool {
        !alternate
            && self
                .active
                .as_ref()
                .is_none_or(|active| !active.suspended_alternate)
    }

    /// A cursor motion or EL invalidates live line capture. In a saved alternate
    /// excursion it leaves the suspended primary capture intact, but the
    /// first event may still have to retire a prompt.
    pub(crate) fn can_skip_edit_observation(&self, alternate: bool) -> bool {
        if alternate {
            matches!(self.prompt, Prompt::None)
                && self
                    .active
                    .as_ref()
                    .is_none_or(|active| active.suspended_alternate || active.output.is_err())
        } else {
            self.can_skip_text_line()
        }
    }

    /// A complete primary-screen text line without shell markers can only
    /// affect a live output capture or a pending alternate-screen return.
    pub(crate) fn can_skip_text_line(&self) -> bool {
        self.active
            .as_ref()
            .is_none_or(|active| active.output.is_err() && !active.suspended_alternate)
    }

    /// Append complete primary-screen lines in the default rendition. The
    /// caller has checked every byte and the CRLF pair at each logical end.
    /// A pending CR or alternate-screen transition still needs ordinary events.
    pub(crate) fn observe_plain_lines(&mut self, first: &[u8], following: &[u8]) -> bool {
        let Some(active) = &mut self.active else {
            return true;
        };
        if active.suspended_alternate || active.carriage_return {
            return false;
        }
        let first = std::str::from_utf8(first).expect("ASCII parser run");
        let following = simdutf8::basic::from_utf8(following).expect("ASCII parser runs");
        for line in std::iter::once(first).chain(following.lines()) {
            if active.output.is_err() {
                break;
            }
            active.append(line, ArchiveStyle::default(), None);
            active.append("\n", ArchiveStyle::default(), None);
        }
        true
    }

    /// Return true when the view consumed a lifecycle packet.
    pub(crate) fn observe(
        &mut self,
        event: &Event<'_>,
        alternate: bool,
        event_end: Option<u64>,
        size: (usize, usize),
        style: ArchiveStyle,
        target: Option<&str>,
    ) -> bool {
        // Only the cursor-saving 1049 excursion is a lossless boundary for
        // this main-screen line archive. Alternate bytes (including forged
        // lifecycle OSCs) never belong to the completed command output.
        let excursion = match event {
            Event::Csi {
                private_prefix: Some(b'?'),
                params,
                intermediates,
                final_byte,
                ..
            } if intermediates.is_empty() && params.as_slice() == [1049] => Some(*final_byte),
            _ => None,
        };
        if alternate {
            self.prompt = Prompt::None;
            if let Some(active) = &mut self.active {
                if !active.suspended_alternate {
                    active.unavailable();
                } else if excursion == Some(b'l') {
                    active.suspended_alternate = false;
                }
            }
            return false;
        }
        if let Some(active) = &mut self.active {
            if active.suspended_alternate {
                // The terminal returned through an unsupported switch/reset.
                active.suspended_alternate = false;
                active.unavailable();
            }
            if excursion == Some(b'h') {
                active.suspended_alternate = true;
                return false;
            }
        }
        if let Event::String {
            kind: StringKind::Osc,
            payload,
            bel_terminated,
        } = event
        {
            if let Some(marker) = shell_markers::decode(payload, hidden_label_character) {
                let position = self.markers.osc(event_end, payload.len(), *bel_terminated);
                self.observe_marker(marker, position, size);
                return true;
            }
        }
        if let Some(active) = &mut self.active {
            active.observe_output(event, style, target);
        }
        false
    }

    fn observe_marker(
        &mut self,
        marker: ShellMarker,
        position: Option<ShellMarkerPosition>,
        size: (usize, usize),
    ) {
        match marker {
            ShellMarker::PromptStart => {
                self.active = None;
                self.prompt = Prompt::Started;
            }
            ShellMarker::PromptEnd => {
                if matches!(self.prompt, Prompt::Started) {
                    self.prompt = Prompt::Ready;
                    self.prompt_generation = self.prompt_generation.saturating_add(1);
                    self.input_submitted = false;
                }
            }
            ShellMarker::CommandStart(meta) => {
                self.active = None;
                if matches!(std::mem::take(&mut self.prompt), Prompt::Ready) {
                    if let (Some(execution_id), Some(command)) = (meta.id, meta.command) {
                        if !command.trim().is_empty() {
                            self.active = Some(Active {
                                execution_id,
                                shell_session: meta.session_id,
                                shell_sequence: meta.seq,
                                shell_started_at_ms: meta.started_at_ms,
                                command,
                                cwd: meta.cwd,
                                output: Ok(VecDeque::new()),
                                output_omitted_bytes: 0,
                                output_annotations: ArchiveAnnotationBuilder::default(),
                                carriage_return: false,
                                suspended_alternate: false,
                                start_position: position,
                                start_size: size,
                                resized: false,
                            });
                        }
                    }
                }
            }
            ShellMarker::CommandEnd { exit, meta } => {
                self.prompt = Prompt::None;
                let Some(active) = self.active.take() else {
                    return;
                };
                if meta.id.as_deref() != Some(active.execution_id.as_str()) {
                    return;
                }
                let Some(sequence) = self.sequence.checked_add(1) else {
                    return;
                };
                self.sequence = sequence;
                if self.completed.len() >= RETAINED_BLOCKS {
                    self.completed.pop_front();
                }
                let output_source = active
                    .start_position
                    .zip(position)
                    .filter(|(start, end)| start.end <= end.start && start.sequence < end.sequence)
                    .map(|(start, end)| CommandOutputSource {
                        bytes: start.end..end.start,
                        start_event: start.sequence,
                        end_event: end.sequence,
                        start_size: active.start_size,
                        end_size: size,
                        resized: active.resized,
                    });
                let mut output_omitted_bytes = active.output_omitted_bytes;
                let output = active.output.map(|mut bytes| {
                    // The ring can start within a scalar, but every append
                    // ends on a UTF-8 boundary. Trim only once at completion.
                    while bytes.front().is_some_and(|b| b & 0xc0 == 0x80) {
                        bytes.pop_front();
                        output_omitted_bytes = output_omitted_bytes.saturating_add(1);
                    }
                    String::from_utf8(bytes.into()).expect("complete command output scalars")
                });
                self.completed.push_back(CommandBlock {
                    sequence,
                    execution_id: active.execution_id,
                    shell_session: active.shell_session,
                    shell_sequence: active.shell_sequence,
                    shell_started_at_ms: active.shell_started_at_ms,
                    outcome: classify_completed(Some(&active.command), exit),
                    command: active.command,
                    cwd: active.cwd,
                    provenance: CompletionProvenance::ShellReported,
                    output_annotations: (output.is_ok() && output_omitted_bytes == 0)
                        .then(|| active.output_annotations.finish())
                        .flatten(),
                    output_omitted_bytes,
                    output,
                    output_source,
                });
            }
        }
    }
}

fn hidden_label_character(ch: char) -> bool {
    // The standalone renderer cannot display multiple scalars in one cell.
    // Omit ambiguous packet labels rather than rendering a partial command.
    ch != ' ' && (ch.is_whitespace() || !matches!(ch.width(), Some(1 | 2)))
}
