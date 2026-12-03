//! Experimental, explicit Frost contraction coordinator. No ordinary/stable or
//! in-row-growth entrypoint calls this module. Host ownership is a capability,
//! never reconstructed from the post-wide grid. Typed refusals are not writes.
use crate::{
    frost_csi::FrostCsiHost,
    graphic_write::{GraphicProfile, GraphicStep, GraphicWrite},
    grid::PrintCheckpoint,
    native_graphemes::{Admission, AdmissionError, Extension, NativeGraphemeInput, WidthChange},
    native_terminal::{NativeEffect, NativeTerminal, NativeTerminalHost},
    parser::{CaptureEnd, Event},
    screen::RowMutation,
    RawRowId, TerminalCell,
};
use std::{
    borrow::Cow,
    num::NonZeroU64,
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};
use unicode_width::UnicodeWidthChar;

pub const MAX_SOURCE_COLUMNS: usize = 4096;
pub const MAX_OWNER_ZONES: usize = 2;
pub const MAX_OWNER_ROWS: usize = 1;
pub const MAX_OWNER_CHECKPOINT_BYTES: usize = 1024;
static NEXT_PRINT: AtomicU64 = AtomicU64::new(1);
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrintTicket {
    scope: NonZeroU64,
    serial: NonZeroU64,
    row_id: RawRowId,
    row: usize,
    columns: Range<usize>,
}
impl PrintTicket {
    pub fn scope(&self) -> NonZeroU64 {
        self.scope
    }
    pub fn serial(&self) -> NonZeroU64 {
        self.serial
    }
    pub fn row_id(&self) -> RawRowId {
        self.row_id
    }
    pub fn row(&self) -> usize {
        self.row
    }
    pub fn columns(&self) -> Range<usize> {
        self.columns.clone()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Geometry,
    OwnerBudget,
    OwnerShape,
    SourceBudget,
    StaleSource,
    EpochExhausted,
    Unarmed,
}
#[derive(Debug)]
pub struct PlacementRefusal {
    pub reason: Refusal,
    pub extension: Extension,
}
#[must_use = "a refusal is not completed rich input; preserve original source"]
#[derive(Debug)]
pub enum Outcome {
    Scalar,
    Extended,
    NeedsPlacement(PlacementRefusal),
}

/// New optional host contract. Capture is BEFORE ObserveIdle; sealing is AFTER
/// the ordinary Written callback. Neither read-only hook may change the VT.
/// Implementations must impose the declared one-row/two-owner/1KiB bounds.
/// Checkpoint and prepared delta are move-only capabilities, not public tokens.
pub trait RetractionHost: NativeTerminalHost + FrostCsiHost {
    type Checkpoint;
    type Prepared;
    type Owners<'a>: OwnerCommit<Self::Prepared>
    where
        Self: 'a;
    fn capture_before_idle(&self, ticket: &PrintTicket) -> Result<Self::Checkpoint, Refusal>;
    fn seal_after_written(
        &self,
        checkpoint: &mut Self::Checkpoint,
        ticket: &PrintTicket,
    ) -> Result<(), Refusal>;
    fn prepare_retraction(
        &self,
        checkpoint: Self::Checkpoint,
        ticket: &PrintTicket,
    ) -> Result<Self::Prepared, Refusal>;
    /// The returned owner view must borrow actual metadata/dirty/cache fields
    /// only; no VT or raw-capture references and no whole-host callbacks.
    fn split_commit(&mut self) -> (&mut NativeTerminal, Self::Owners<'_>);
}
/// Only bounded moves and ordinary idle/echo/provenance math after preflight.
/// No allocation failure, reentry, or user callback is allowed during commit.
/// Owner epochs must advance, never be restored from the checkpoint.
pub trait OwnerCommit<P> {
    fn validate(&self, plan: &P) -> bool;
    fn restore_and_observe_idle(&mut self, plan: &mut P, ticket: &PrintTicket, track: bool);
    fn finish_written(&mut self, plan: P, mutation: &RowMutation);
}

struct SourceGuard {
    row: usize,
    row_id: RawRowId,
    size: (usize, usize),
    revision: u64,
    cursor: (usize, usize, bool),
    wrapped: bool,
    columns: Range<usize>,
    wrap: bool,
    attrs: TerminalCell,
    repeat: Option<char>,
    source: PrintCheckpoint,
}
fn attrs(t: &NativeTerminal) -> TerminalCell {
    TerminalCell {
        character: '\0',
        foreground: t.screen.current_fg,
        background: t.screen.current_bg,
        flags: t.screen.current_flags,
        hyperlink_id: t.screen.current_hyperlink,
    }
}
impl SourceGuard {
    fn capture(t: &NativeTerminal) -> Self {
        let s = &t.screen;
        let row = s.cursor_row;
        Self {
            row,
            row_id: s.grid.raw_row_id(row).unwrap(),
            size: (s.grid.rows(), s.grid.cols()),
            revision: s.grid.identity_revision(),
            cursor: (s.cursor_row, s.cursor_col, s.pending_wrap),
            wrapped: s.grid.row_wrapped[row],
            columns: s.write_columns_for(s.cursor_col),
            wrap: t.protocol.modes().contains(&7),
            attrs: attrs(t),
            repeat: s.last_printed_char,
            source: s.grid.checkpoint_print(row, 0, s.grid.cols(), false),
        }
    }
    fn matches(&self, t: &NativeTerminal) -> bool {
        let s = &t.screen;
        t.is_frost_native()
            && !s.use_alt_buffer
            && !s.insert_mode
            && self.size == (s.grid.rows(), s.grid.cols())
            && self.revision == s.grid.identity_revision()
            && s.grid.raw_row_id(self.row) == Some(self.row_id)
            && self.cursor == (s.cursor_row, s.cursor_col, s.pending_wrap)
            && s.grid.row_wrapped.get(self.row) == Some(&self.wrapped)
            && self.columns == s.write_columns_for(self.cursor.1)
            && self.wrap == t.protocol.modes().contains(&7)
            && self.attrs == attrs(t)
            && self.repeat == s.last_printed_char
            && s.grid.print_checkpoint_matches(self.row, &self.source)
    }
}
#[allow(
    clippy::large_enum_variant,
    reason = "Each input retains only one rollback slot; keep its checkpoint inline instead of adding per-write boxing"
)]
enum Slot<C> {
    Ready {
        ticket: PrintTicket,
        checkpoint: C,
        source: SourceGuard,
    },
    Denied {
        reason: Refusal,
    },
}
/// Separate sidecar: old NativeGraphemeInput and public APIs are unchanged.
pub struct RetractionInput<C> {
    rich: NativeGraphemeInput,
    slot: Option<Slot<C>>,
}
impl<C> Default for RetractionInput<C> {
    fn default() -> Self {
        Self {
            rich: Default::default(),
            slot: None,
        }
    }
}
impl<C> RetractionInput<C> {
    pub fn invalidate(&mut self) {
        self.rich.invalidate();
        self.slot = None;
    }
}
fn refuse<C>(input: &mut RetractionInput<C>, extension: Extension, reason: Refusal) -> Outcome {
    input.slot = None;
    Outcome::NeedsPlacement(PlacementRefusal { reason, extension })
}

pub fn write<H: RetractionHost>(
    host: &mut H,
    input: &mut RetractionInput<H::Checkpoint>,
    scope: NonZeroU64,
    ch: char,
    track: bool,
) -> Result<Outcome, AdmissionError> {
    let translated = {
        let t = host.native_terminal();
        if !t.is_frost_native() {
            return Err(AdmissionError::InvalidWrite);
        }
        t.screen.translate_graphic(ch)
    };
    let admission = input
        .rich
        .admit(scope, &host.native_terminal().screen, translated);
    match admission {
        Admission::Rejected(e) => {
            input.invalidate();
            return Err(e);
        }
        Admission::Extension(extension) => {
            if extension.width_change() == WidthChange::Unchanged {
                input.slot = None;
                let mutation = input.rich.commit_unchanged(
                    scope,
                    &mut host.native_terminal().screen,
                    &extension,
                )?;
                host.native_effect(NativeEffect::Graphic(GraphicStep::Composed(mutation)));
                return Ok(Outcome::Extended);
            }
            if extension.width_change() != WidthChange::Contract
                || translated != '\u{fe0e}'
                || extension.text().chars().count() != 2
            {
                return Ok(refuse(input, extension, Refusal::Geometry));
            }
            let slot = input.slot.take();
            let Some(Slot::Ready {
                ticket,
                checkpoint,
                source,
            }) = slot
            else {
                let reason = match slot {
                    Some(Slot::Denied { reason }) => reason,
                    _ => Refusal::Unarmed,
                };
                return Ok(refuse(input, extension, reason));
            };
            if ticket.scope != scope
                || !source.matches(host.native_terminal())
                || input
                    .rich
                    .contraction_columns(scope, &host.native_terminal().screen, &extension)?
                    .is_none()
            {
                return Ok(refuse(input, extension, Refusal::StaleSource));
            }
            let plan = match host.prepare_retraction(checkpoint, &ticket) {
                Ok(p) => p,
                Err(reason) => return Ok(refuse(input, extension, reason)),
            };
            let (terminal, mut owners) = host.split_commit();
            if !source.matches(terminal) || !owners.validate(&plan) {
                return Ok(refuse(input, extension, Refusal::StaleSource));
            }
            // Unique VT + owner-only view: no callback can touch the source now.
            // ObserveIdle's real Frost math uses explicit row/columns, not cells,
            // so it commutes with physical undo. Both still precede narrow write.
            let mut plan = plan;
            owners.restore_and_observe_idle(&mut plan, &ticket, track);
            let mutation = input
                .rich
                .contract_frost_in_row(scope, &mut terminal.screen, &extension, source.wrap)
                .expect("unchanged contraction preflight")
                .expect("armed contraction");
            owners.finish_written(plan, &mutation);
            return Ok(Outcome::Extended);
        }
        Admission::Scalar => {}
    }
    input.slot = None;
    let t = host.native_terminal();
    let width = <H as FrostCsiHost>::graphic_width(translated);
    if !matches!(width, 1 | 2) || translated.width() != Some(width) || t.screen.grid.cols() < width
    {
        return Err(AdmissionError::InvalidWrite);
    }
    let core_checkpoint = input
        .rich
        .checkpoint_contraction(scope, &t.screen, translated, width);
    let eligible = core_checkpoint.is_some()
        && !t.screen.use_alt_buffer
        && !t.screen.pending_wrap
        && !t.screen.insert_mode
        && t.screen.cursor_col + 2 < t.screen.write_columns_for(t.screen.cursor_col).end
        && t.screen.write_columns_for(t.screen.cursor_col) == (0..t.screen.grid.cols());
    let mut owner_checkpoint = None;
    let mut denied = None;
    let mut ticket = None;
    if eligible {
        if t.screen.grid.cols() > MAX_SOURCE_COLUMNS {
            denied = Some(Refusal::SourceBudget)
        } else {
            #[allow(
                deprecated,
                reason = "fetch_update preserves the Rust 1.86 MSRV; try_update requires a newer compiler"
            )]
            let n = NEXT_PRINT
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .ok()
                .and_then(NonZeroU64::new);
            if let Some(serial) = n {
                let key = PrintTicket {
                    scope,
                    serial,
                    row_id: t.screen.grid.raw_row_id(t.screen.cursor_row).unwrap(),
                    row: t.screen.cursor_row,
                    columns: t.screen.cursor_col..t.screen.cursor_col + 2,
                };
                let before = SourceGuard::capture(t);
                match host.capture_before_idle(&key) {
                    Ok(c) => owner_checkpoint = Some(c),
                    Err(r) => denied = Some(r),
                };
                if !before.matches(host.native_terminal()) {
                    input.invalidate();
                    return Err(AdmissionError::StaleAnchor);
                }
                ticket = Some(key);
            } else {
                denied = Some(Refusal::EpochExhausted)
            }
        }
    } else {
        denied = Some(Refusal::Geometry)
    }
    let wrap = host.native_terminal().protocol.modes().contains(&7);
    let mut op = GraphicWrite::new_translated(
        GraphicProfile::FrostLegacy,
        ch,
        translated,
        wrap,
        track,
        |_| width,
    );
    let mut anchored = false;
    let mut error = None;
    while let Some(effect) = op.step(&mut host.native_terminal().screen) {
        let written = match &effect {
            GraphicStep::Written { mutation, .. } => Some(mutation.clone()),
            _ => None,
        };
        host.native_effect(NativeEffect::Graphic(effect));
        if let Some(w) = written {
            match input
                .rich
                .observe_written(scope, &host.native_terminal().screen, &w)
            {
                Ok(()) => anchored = true,
                Err(e) => error = Some(e),
            }
        }
    }
    if let Some(e) = error {
        input.invalidate();
        return Err(e);
    }
    if !anchored {
        input.invalidate();
        return Err(AdmissionError::InvalidWrite);
    }
    input.rich.retain_contraction(core_checkpoint);
    if let (Some(mut checkpoint), Some(ticket)) = (owner_checkpoint, ticket) {
        match host.seal_after_written(&mut checkpoint, &ticket) {
            Ok(()) => {
                input.slot = Some(Slot::Ready {
                    ticket,
                    checkpoint,
                    source: SourceGuard::capture(host.native_terminal()),
                })
            }
            Err(reason) => input.slot = Some(Slot::Denied { reason }),
        }
    } else if let Some(reason) = denied {
        input.slot = Some(Slot::Denied { reason })
    }
    Ok(Outcome::Scalar)
}

#[must_use = "nondefault report is not whole-input completion; preserve source"]
#[derive(Default, Debug)]
pub struct FeedReport {
    pub refused: usize,
    pub unsupported: usize,
    pub scope_exhausted: bool,
    pub first_refusal: Option<PlacementRefusal>,
    pub first_error: Option<AdmissionError>,
}
pub fn feed<H: RetractionHost>(
    host: &mut H,
    bytes: &[u8],
    stream_start: Option<u64>,
    input: &mut RetractionInput<H::Checkpoint>,
    scope: &mut NonZeroU64,
) -> FeedReport {
    let mut report = FeedReport::default();
    let mut capture_active = false;
    NativeTerminal::drive(
        host,
        bytes,
        |host| host.native_terminal(),
        |host, step| {
            if step.abandoned_apc {
                input.invalidate();
                host.native_effect(NativeEffect::AbandonApc);
            }
            if step.rejected_resource {
                input.invalidate();
                host.native_terminal().screen.current_hyperlink = crate::HyperlinkId::NONE;
            }
            if step.capture.as_ref().is_some_and(|capture| capture.started) {
                capture_active = host.idle_capture_active();
            }
            if let Some(event) = step.event {
                let mut accept =
                    |host: &mut H, character| match write(host, input, *scope, character, true) {
                        Ok(Outcome::NeedsPlacement(refusal)) => {
                            report.refused += 1;
                            if report.first_refusal.is_none() {
                                report.first_refusal = Some(refusal);
                            }
                        }
                        Err(error) => {
                            report.unsupported += 1;
                            if report.first_error.is_none() {
                                report.first_error = Some(error);
                            }
                        }
                        _ => {}
                    };
                match &event {
                    Event::Boundary => {}
                    Event::Print(character) => accept(host, *character),
                    Event::Ascii(ascii) => {
                        for &byte in *ascii {
                            accept(host, char::from(byte));
                        }
                    }
                    control => {
                        input.invalidate();
                        if matches!(control, Event::Escape { intermediates, final_byte: b'c' }
                            if intermediates.is_empty())
                        {
                            if let Some(fresh) = NativeGraphemeInput::fresh_scope() {
                                *scope = fresh;
                            } else {
                                report.scope_exhausted = true;
                            }
                        }
                        NativeTerminal::dispatch_frost(
                            host,
                            control,
                            stream_start.map(|start| start + step.end_offset as u64),
                        );
                    }
                }
                host.native_terminal().parser.recycle_csi(event);
            }
            if let Some(end) = step.capture.and_then(|capture| capture.end) {
                if let CaptureEnd::Complete { token, escape } = end {
                    if escape {
                        host.native_effect(NativeEffect::ObserveTakeover);
                    }
                    if capture_active && host.idle_capture_active() {
                        if let Some(token) = token {
                            let raw = if token.prefix.is_empty() {
                                Cow::Borrowed(&bytes[token.input_range])
                            } else {
                                let mut raw = token.prefix;
                                raw.extend_from_slice(&bytes[token.input_range]);
                                Cow::Owned(raw)
                            };
                            host.native_effect(NativeEffect::CaptureBytes(raw));
                        }
                    }
                }
                capture_active = false;
            }
            Ok::<_, std::convert::Infallible>(())
        },
    )
    .expect("scanner progress");
    report
}
