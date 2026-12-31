//! Shared authoritative VT storage and scanner entrypoint for hosted and native
//! profiles. Reacquire it after callbacks: Ember RIS may replace the whole owner.
use crate::native_graphemes::early_wrap::EarlyWrap;
use crate::{
    ascii_write::{NativeAsciiStep, NativeAsciiWrite},
    ember_csi::EmberCsiHost,
    feed::{drive_feed, drive_feed_with, FeedError, FeedStep, FeedTail},
    frost_controls::{FrostStateCommand, FrostStateEffect},
    frost_csi::FrostCsiHost,
    graphic_write::{GraphicProfile, GraphicStep, GraphicWrite},
    parser::{CaptureEnd, Event, NativePrint, Parser, ParserProfile, RejectReason, StringKind},
    protocol_state::ProtocolState,
    screen::{ScreenState, VerticalMotion},
    semantics::{self, Dispatch, Effects},
    synchronized_output::{SyncProfile, SynchronizedOutput},
    HyperlinkId,
};
use std::borrow::Cow;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeProfile {
    Ember,
    FrostLegacy,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VtProfile {
    Hosted,
    Native(NativeProfile),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrostGraphemePlacement {
    Stable,
    InRowGrowth,
    ReversibleInRow,
    ReversibleWithWrap,
    PassiveObservers,
}

enum FrostWidthReplay {
    Grow,
    Contract,
    NoWrapGrowth,
}

pub struct VtState {
    profile: VtProfile,
    pub screen: ScreenState,
    pub protocol: ProtocolState,
    pub parser: Parser,
    pub sync_output: SynchronizedOutput,
}
pub enum NativeEffect<'a> {
    AbandonApc,
    Local(Effects),
    Graphic(GraphicStep),
    Ascii(NativeAsciiStep),
    Vertical(VerticalMotion),
    CursorReposition {
        non_linear: bool,
    },
    Reset,
    Alignment,
    FrostState(FrostStateEffect),
    Osc {
        payload: &'a [u8],
        bel_terminated: bool,
        packet_end: Option<u64>,
    },
    KittyApc(&'a [u8]),
    RejectApc {
        recovery: &'a [u8],
        reason: RejectReason,
    },
    ObserveTakeover,
    CaptureBytes(Cow<'a, [u8]>),
}
pub trait NativeTerminalHost {
    fn native_terminal(&mut self) -> &mut VtState;
    fn native_effect(&mut self, effect: NativeEffect<'_>);
    fn idle_capture_active(&self) -> bool {
        false
    }
    /// Can consume a single row's contiguous printable ASCII writes as one
    /// mutation with ordinary one-column widths. The host must not require
    /// per-cell observations or change the pen, screen, or modes mid-write.
    fn permits_grapheme_ascii_batch(&self) -> bool {
        false
    }
    /// The host permits a fixed-width Han prefix in one physical row.
    /// Individual graphic, takeover and capture effects are preserved.
    /// Callbacks must not replace the parser or mutate the screen, modes
    /// or pen during the span. Width queries must be pure.
    fn permits_grapheme_han_prefix(&self) -> bool {
        false
    }
    /// Certify that this row has no host-side print ownership to retract.
    /// Both native profiles also check this before an early wide wrap and
    /// again on the destination before undoing it for a narrow cluster.
    fn permits_frost_edge_growth(&self, _row: crate::RawRowId) -> bool {
        false
    }
    /// Opt into a synchronous late wrap on this host. The Wrap and idle
    /// effects must run the ordinary local operations without reentry or
    /// independent VT mutation between source restoration and the wide write.
    fn commit_frost_edge_growth(
        &mut self,
        _growth: FrostEdgeGrowth<'_>,
    ) -> Result<bool, crate::native_graphemes::AdmissionError> {
        Ok(false)
    }
}

/// A single-use late width change in Frost's explicit wrap profile.
pub struct FrostEdgeGrowth<'a> {
    input: &'a mut crate::native_graphemes::NativeGraphemeInput,
    scope: std::num::NonZeroU64,
    extension: &'a crate::native_graphemes::Extension,
    track: bool,
}

impl FrostEdgeGrowth<'_> {
    /// Preflight both rows, then run one ordinary Frost wrap and graphic
    /// write. A host outside the atomic contract cannot rewind completed
    /// history. A failed check after Wrap reports the interruption instead.
    pub fn commit<H: NativeTerminalHost>(
        self,
        host: &mut H,
    ) -> Result<bool, crate::native_graphemes::AdmissionError> {
        use crate::native_graphemes::{edge_destination_available, AdmissionError};
        use crate::screen::RowMutation;

        let context = |t: &VtState| {
            let s = &t.screen;
            (
                t.profile,
                (s.grid.rows(), s.grid.cols()),
                (s.use_alt_buffer, s.insert_mode, s.horizontal_margins()),
                (s.scroll_region_top, s.scroll_region_bottom),
                t.protocol.modes().contains(&7),
                (
                    s.current_fg,
                    s.current_bg,
                    s.current_flags,
                    s.current_hyperlink,
                    s.last_printed_char,
                ),
            )
        };
        let terminal = host.native_terminal();
        let screen = &terminal.screen;
        let column = screen.cursor_col;
        let source_row = screen.cursor_row;
        if terminal.profile != VtProfile::Native(NativeProfile::FrostLegacy)
            || !terminal.protocol.modes().contains(&7)
            || screen.has_partial_horizontal_margins()
            || screen.insert_mode
            || screen.grid.cols() < 2
            || column + 1 != screen.grid.cols()
        {
            return Ok(false);
        }
        let Some(source_id) = screen.grid.raw_row_id(source_row) else {
            return Ok(false);
        };
        let (row, scrolls) = screen.wrap_target();
        if !scrolls && row == source_row {
            return Ok(false);
        }
        if !self.input.validate_frost_edge_source(screen)? {
            return Ok(false);
        }
        let source_live = if scrolls {
            (source_row > screen.scroll_region_top).then(|| source_row - 1)
        } else {
            Some(source_row)
        };
        let target_id = screen.grid.raw_row_id(row);
        let target_before = (!scrolls).then(|| screen.grid.checkpoint_print(row, 0, 2, false));
        let expected = context(terminal);
        if !host.permits_frost_edge_growth(source_id) {
            return Ok(false);
        }
        let Some(head) = self.input.prepare_edge_growth(
            self.scope,
            &mut host.native_terminal().screen,
            self.extension,
            true,
        )?
        else {
            return Ok(false);
        };

        let mut op = GraphicWrite::new_translated(
            GraphicProfile::FrostLegacy,
            head,
            head,
            true,
            self.track,
            |_| 2,
        );
        let Some(wrap @ GraphicStep::Wrap) = op.step(&mut host.native_terminal().screen) else {
            unreachable!("preflighted Frost final-column wrap");
        };
        host.native_effect(NativeEffect::Graphic(wrap));

        let destination_is_current = |terminal: &VtState| {
            let screen = &terminal.screen;
            context(terminal) == expected
                && (screen.cursor_row, screen.cursor_col, screen.pending_wrap) == (row, 0, false)
                && edge_destination_available(screen, row, 0, self.extension.text().len())
        };
        let terminal = host.native_terminal();
        let screen = &terminal.screen;
        let dest_id = screen.grid.raw_row_id(row);
        let destination_changed = dest_id != target_id;
        if !destination_is_current(terminal)
            || dest_id.is_none()
            || destination_changed != scrolls
            || target_before
                .as_ref()
                .is_some_and(|before| !screen.grid.print_checkpoint_matches(row, before))
            || source_live.is_some_and(|r| screen.grid.raw_row_id(r) != Some(source_id))
        {
            return Err(AdmissionError::InterruptedAfterWrap);
        }

        let mut step = op.step(&mut terminal.screen);
        if matches!(step, Some(GraphicStep::ObserveIdle { .. })) {
            let before = terminal.screen.grid.checkpoint_print(row, 0, 2, false);
            host.native_effect(NativeEffect::Graphic(step.unwrap()));
            let terminal = host.native_terminal();
            if !destination_is_current(terminal)
                || terminal.screen.grid.raw_row_id(row) != dest_id
                || !terminal.screen.grid.print_checkpoint_matches(row, &before)
            {
                return Err(AdmissionError::InterruptedAfterWrap);
            }
            step = op.step(&mut terminal.screen);
        }
        let Some(GraphicStep::Written { mutation, columns }) = step else {
            unreachable!("preflighted Frost wide write");
        };
        self.input.finish_edge_growth(
            self.scope,
            &mut host.native_terminal().screen,
            &mutation,
            &self.extension,
        );
        host.native_effect(NativeEffect::Graphic(GraphicStep::Written {
            mutation,
            columns,
        }));
        if let Some(row) = source_live {
            if host.native_terminal().screen.grid.raw_row_id(row) == Some(source_id) {
                host.native_effect(NativeEffect::Graphic(GraphicStep::Composed(RowMutation {
                    row,
                    row_id: source_id,
                    changed: column..column + 1,
                    printed: None,
                })));
            }
        }
        Ok(true)
    }
}
impl VtState {
    pub(crate) fn is_frost_native(&self) -> bool {
        self.profile == VtProfile::Native(NativeProfile::FrostLegacy)
    }
    /// Adopt the already-profiled grids and parser without copying or creating
    /// a shadow. Allocator identity and parser limits remain explicit inputs.
    pub fn adopt(
        profile: NativeProfile,
        screen: ScreenState,
        protocol: ProtocolState,
        parser: Parser,
    ) -> Self {
        Self {
            profile: VtProfile::Native(profile),
            screen,
            protocol,
            parser: parser.for_terminal(),
            sync_output: SynchronizedOutput::new(match profile {
                NativeProfile::Ember => SyncProfile::Ember,
                NativeProfile::FrostLegacy => SyncProfile::FrostLegacy,
            }),
        }
    }
    /// Hosted and native consumers share the same physical parser/screen/mode
    /// storage. Unicode/history/reply policies remain their explicit consumers.
    pub fn adopt_hosted(screen: ScreenState, protocol: ProtocolState, parser: Parser) -> Self {
        Self {
            profile: VtProfile::Hosted,
            screen,
            protocol,
            parser: parser.for_terminal(),
            sync_output: SynchronizedOutput::new(SyncProfile::Hosted),
        }
    }
    /// One state-owned scanner entrypoint for all profiles. Reacquire the
    /// live owner between effects so RIS can replace it without a parser move.
    pub fn drive<H, E>(
        host: &mut H,
        input: &[u8],
        mut owner: impl for<'a> FnMut(&'a mut H) -> &'a mut Self,
        dispatch: impl FnMut(&mut H, FeedStep<'_>) -> Result<(), E>,
    ) -> Result<(), FeedError<E>> {
        let tail = match owner(host).profile {
            VtProfile::Hosted => FeedTail::InputConsumed,
            _ => FeedTail::DrainPending,
        };
        drive_feed(
            host,
            input,
            tail,
            |h| {
                let state = owner(h);
                Self::parser_for_step(state)
            },
            dispatch,
        )
    }

    #[inline]
    fn parser_for_step(state: &mut Self) -> &mut Parser {
        if state.profile == VtProfile::Native(NativeProfile::FrostLegacy) {
            let batch = state.screen.ascii_graphics() && !state.screen.insert_mode;
            state.parser.set_ascii_batching(batch);
        }
        &mut state.parser
    }

    pub fn feed_ember<H: NativeTerminalHost + EmberCsiHost>(
        host: &mut H,
        input: &[u8],
        stream_start: Option<u64>,
    ) {
        assert_eq!(
            host.native_terminal().profile,
            VtProfile::Native(NativeProfile::Ember)
        );
        drive_feed_with(
            host,
            input,
            FeedTail::DrainPending,
            |h| Self::parser_for_step(h.native_terminal()),
            |h, bytes, offset| {
                let vt = h.native_terminal();
                if !vt.screen.ascii_graphics() {
                    return 0;
                }
                let Some(token) = Self::parser_for_step(vt).take_native_print(
                    bytes,
                    offset,
                    ParserProfile::EmberV1,
                ) else {
                    return 0;
                };
                let len = match token {
                    NativePrint::Ascii(run) => {
                        Self::ascii_ember(h, run);
                        run.len()
                    }
                    NativePrint::Scalar(ch) => {
                        Self::write_ember(h, ch);
                        ch.len_utf8()
                    }
                };
                h.native_effect(NativeEffect::ObserveTakeover);
                len
            },
            |h, step| {
                if step.abandoned_apc {
                    h.native_effect(NativeEffect::AbandonApc);
                }
                if step.rejected_resource {
                    h.native_terminal().screen.current_hyperlink = HyperlinkId::NONE;
                }
                if let Some(event) = step.event {
                    Self::dispatch_ember(
                        h,
                        &event,
                        stream_start.map(|start| start + step.end_offset as u64),
                    );
                    h.native_terminal().parser.recycle_csi(event);
                }
                Ok::<_, std::convert::Infallible>(())
            },
        )
        .expect("terminal scanner must make progress");
    }
    // Both rich lanes share the same live parser and anchor scope across
    // the direct prefix and ordinary event handlers. A reset can replace the
    // parser and advance the scope before the very next byte.
    fn drive_rich<H: NativeTerminalHost>(
        host: &mut H,
        bytes: &[u8],
        input: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: &mut std::num::NonZeroU64,
        mut prefix: impl FnMut(
            &mut H,
            &mut crate::native_graphemes::NativeGraphemeInput,
            std::num::NonZeroU64,
            &[u8],
            usize,
        ) -> usize,
        mut dispatch: impl FnMut(
            &mut H,
            &mut crate::native_graphemes::NativeGraphemeInput,
            &mut std::num::NonZeroU64,
            &mut crate::native_graphemes::FeedReport,
            FeedStep<'_>,
        ),
    ) -> crate::native_graphemes::FeedReport {
        let mut state = (
            host,
            input,
            scope,
            crate::native_graphemes::FeedReport::default(),
        );
        drive_feed_with(
            &mut state,
            bytes,
            FeedTail::DrainPending,
            |(host, ..)| Self::parser_for_step(host.native_terminal()),
            |(host, input, scope, report), bytes, offset| {
                if report.scope_exhausted {
                    return 0;
                }
                prefix(host, input, **scope, bytes, offset)
            },
            |(host, input, scope, report), step| {
                dispatch(host, input, scope, report, step);
                Ok::<_, std::convert::Infallible>(())
            },
        )
        .expect("terminal scanner must make progress");
        state.3
    }

    fn han_prefix<H: NativeTerminalHost>(
        host: &mut H,
        bytes: &[u8],
        offset: usize,
        input: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: std::num::NonZeroU64,
        profile: ParserProfile,
        width: impl Fn(char) -> usize,
    ) -> usize {
        if !matches!(bytes.first(), Some(0xe4..=0xe9))
            || bytes.len() < 7
            || !host.permits_grapheme_han_prefix()
        {
            return 0;
        }
        let terminal = host.native_terminal();
        let screen = &terminal.screen;
        let room = screen.grid.cols().saturating_sub(screen.cursor_col);
        if room < 5 || screen.pending_wrap || screen.insert_mode {
            return 0;
        }
        // Bound the lookahead to 32 writes plus one boundary proof.
        // Never retire the head at the physical right edge.
        let mut chars = [' '; 33];
        let limit = room.div_ceil(2).min(chars.len());
        let count = terminal.parser.take_native_han_prefix(
            bytes,
            offset,
            profile,
            &mut chars[..limit],
            |heads| {
                heads.iter().all(|&ch| width(ch) == 2)
                    && input.retire_han_prefix(scope, screen, heads)
            },
        );
        if count == 0 {
            return 0;
        }
        // Leave per-scalar effects and Frost capture boundaries intact.
        // Only the intermediate anchor bookkeeping has been completed.
        let auto = terminal.protocol.modes().contains(&7);
        let frost = profile == ParserProfile::FrostLegacyV1;
        let graphic = if frost {
            GraphicProfile::FrostLegacy
        } else {
            GraphicProfile::Ember
        };
        for (&ch, triple) in chars.iter().zip(bytes[..count].chunks_exact(3)) {
            let capture = frost && host.idle_capture_active();
            Self::graphic(
                host,
                GraphicWrite::new_translated(graphic, ch, ch, auto, frost, |_| 2),
            );
            if !frost {
                host.native_effect(NativeEffect::ObserveTakeover);
            } else if capture && host.idle_capture_active() {
                host.native_effect(NativeEffect::CaptureBytes(Cow::Borrowed(triple)));
            }
        }
        count
    }

    /// One parser event, including any number of ordinary cells. The caller
    /// still owns capture and takeover at the original event boundary. Never
    /// batch the tail: a later scalar can change the last cell's width.
    fn grapheme_ascii<H: NativeTerminalHost>(
        host: &mut H,
        bytes: &[u8],
        input: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: std::num::NonZeroU64,
        batch: fn(&mut H, &[u8]),
        mut scalar: impl FnMut(&mut H, &mut crate::native_graphemes::NativeGraphemeInput, char),
    ) {
        let mut bytes = bytes;
        while bytes.len() >= 3 && host.permits_grapheme_ascii_batch() {
            let terminal = host.native_terminal();
            let screen = &terminal.screen;
            let room = screen.grid.cols().saturating_sub(screen.cursor_col);
            if screen.pending_wrap || room <= 2 {
                // Reach the next row with the ordinary scalar wrap and
                // history callbacks. No progress is possible in DECAWM-off
                // overwrite mode or on a grid too narrow to batch.
                if !terminal.protocol.modes().contains(&7) || screen.grid.cols() < 4 {
                    break;
                }
            } else {
                let count = bytes.len().min(room) - 1;
                let (prefix, tail) = bytes.split_at(count);
                if !input.retire_ascii_prefix(scope, screen, prefix) {
                    break;
                }
                batch(host, prefix);
                bytes = tail;
            }
            // Keep each right edge, wrap departure and final byte exact.
            scalar(host, input, char::from(bytes[0]));
            bytes = &bytes[1..];
        }
        for &byte in bytes {
            scalar(host, input, char::from(byte));
        }
    }

    /// Legacy Frost ASCII overwrites discard all row annotations. A rich
    /// prefix after a cluster instead owns only its verified columns. Keep
    /// Frost's REP and idle notification order before the bounded write.
    fn frost_grapheme_prefix<H: NativeTerminalHost + FrostCsiHost>(host: &mut H, bytes: &[u8]) {
        let terminal = host.native_terminal();
        let screen = &mut terminal.screen;
        if screen.grid.row_annotations(screen.cursor_row).is_none() {
            return Self::ascii_frost(host, bytes);
        }
        let columns = screen.cursor_col..screen.cursor_col + bytes.len();
        let wrap = terminal.protocol.modes().contains(&7);
        screen.last_printed_char = bytes.last().copied().map(char::from);
        host.native_effect(NativeEffect::Ascii(NativeAsciiStep::ObserveIdle {
            columns: columns.clone(),
            nonblank: bytes.iter().any(|byte| !byte.is_ascii_whitespace()),
        }));
        let (_, mutation) = host
            .native_terminal()
            .screen
            .write_ascii_in_row(bytes, wrap)
            .expect("verified non-empty grapheme prefix");
        host.native_effect(NativeEffect::Ascii(NativeAsciiStep::Written {
            mutation,
            columns,
        }));
    }

    /// Consume bytes through the opt-in Ember grapheme scanner. Control
    /// sequences use the ordinary Ember dispatcher. ASCII runs preserve the
    /// final head and its checkpoint independently of feed cuts.
    pub fn feed_ember_graphemes<H: NativeTerminalHost + EmberCsiHost>(
        host: &mut H,
        bytes: &[u8],
        stream_start: Option<u64>,
        input: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: &mut std::num::NonZeroU64,
    ) -> crate::native_graphemes::FeedReport {
        use crate::native_graphemes::{NativeGraphemeInput, WriteOutcome};
        assert_eq!(
            host.native_terminal().profile,
            VtProfile::Native(NativeProfile::Ember)
        );
        Self::drive_rich(
            host,
            bytes,
            input,
            scope,
            |host, input, scope, bytes, offset| {
                Self::han_prefix(
                    host,
                    bytes,
                    offset,
                    input,
                    scope,
                    ParserProfile::EmberV1,
                    <H as EmberCsiHost>::graphic_width,
                )
            },
            |host, input, scope, report, step| {
                if step.abandoned_apc {
                    input.invalidate();
                    host.native_effect(NativeEffect::AbandonApc);
                }
                if step.rejected_resource {
                    input.invalidate();
                    host.native_terminal().screen.current_hyperlink = HyperlinkId::NONE;
                }
                if let Some(event) = step.event {
                    let mut write = |host: &mut H, input: &mut NativeGraphemeInput, ch: char| {
                        match Self::write_ember_grapheme(host, input, *scope, ch) {
                            Ok(WriteOutcome::NeedsPlacement(_)) => {
                                report.needs_placement = report.needs_placement.saturating_add(1);
                            }
                            Ok(_) => {}
                            Err(_) => report.unsupported = report.unsupported.saturating_add(1),
                        }
                    };
                    match &event {
                        Event::Print(ch) => {
                            if report.scope_exhausted {
                                report.unsupported = report.unsupported.saturating_add(1);
                            } else {
                                write(host, input, *ch);
                            }
                            host.native_effect(NativeEffect::ObserveTakeover);
                        }
                        Event::Ascii(text) => {
                            if report.scope_exhausted {
                                report.unsupported = report.unsupported.saturating_add(text.len());
                            } else {
                                Self::grapheme_ascii(
                                    host,
                                    text,
                                    input,
                                    *scope,
                                    Self::ascii_ember,
                                    write,
                                );
                            }
                            host.native_effect(NativeEffect::ObserveTakeover);
                        }
                        _ => {
                            input.invalidate();
                            if matches!(&event, Event::Escape { intermediates, final_byte: b'c' }
                                if intermediates.is_empty())
                            {
                                if let Some(next) = NativeGraphemeInput::fresh_scope() {
                                    *scope = next;
                                } else {
                                    report.scope_exhausted = true;
                                }
                            }
                            Self::dispatch_ember(
                                host,
                                &event,
                                stream_start.map(|start| start + step.end_offset as u64),
                            );
                        }
                    }
                    host.native_terminal().parser.recycle_csi(event);
                }
            },
        )
    }

    fn dispatch_ember<H: NativeTerminalHost + EmberCsiHost>(
        h: &mut H,
        event: &Event<'_>,
        packet_end: Option<u64>,
    ) {
        let watch_wheel_profile = h.track_alternate_scroll_changes()
            && (matches!(event, Event::Csi { private_prefix: Some(b'=' | b'>' | b'<'), final_byte: b'u', intermediates, .. } if intermediates.is_empty())
                || matches!(event, Event::Csi { private_prefix: None, final_byte: b'p', intermediates, .. } if intermediates == b"!"));
        let terminal = h.native_terminal();
        let previous_wheel_profile = watch_wheel_profile.then(|| {
            crate::mode_mutation::native_alternate_scroll_profile(
                &terminal.screen,
                &terminal.protocol,
            )
        });
        if let Dispatch::Handled(effects) =
            semantics::dispatch_local(&mut terminal.screen, &mut terminal.protocol, event)
        {
            if previous_wheel_profile.is_some_and(|old| {
                let terminal = h.native_terminal();
                crate::mode_mutation::native_alternate_scroll_profile(
                    &terminal.screen,
                    &terminal.protocol,
                ) != old
            }) {
                h.csi_effect(crate::ember_csi::EmberCsiEffect::Transaction(
                    crate::csi_transaction::CsiTransactionEffect::Mode(
                        crate::mode_mutation::NativeModeEffect::MouseReportingChanged,
                    ),
                ));
            }
            h.native_effect(NativeEffect::Local(effects));
            h.native_effect(NativeEffect::ObserveTakeover);
            return;
        }
        match event {
            Event::Print(ch) => Self::write_ember(h, *ch),
            Event::Ascii(bytes) => {
                if h.native_terminal().screen.ascii_graphics() {
                    Self::ascii_ember(h, bytes);
                } else {
                    for &byte in *bytes {
                        Self::write_ember(h, byte as char);
                        h.native_effect(NativeEffect::ObserveTakeover);
                    }
                }
            }
            Event::Control(10..=12) => {
                h.native_effect(NativeEffect::Vertical(VerticalMotion::LineFeed))
            }
            Event::Control(_) | Event::Charset { .. } => {}
            Event::Boundary => return,
            Event::Escape {
                intermediates,
                final_byte,
            } => {
                if intermediates.is_empty() {
                    match *final_byte {
                        b'6' | b'9' => {
                            let terminal = h.native_terminal();
                            let screen = &mut terminal.screen;
                            let before =
                                (screen.cursor_row, screen.cursor_col, screen.pending_wrap);
                            if let Some(mut columns) = crate::column_edit::prepare_column_index(
                                screen,
                                *final_byte == b'6',
                                &terminal.protocol,
                            ) {
                                while let Some(mutation) =
                                    columns.step(&mut h.native_terminal().screen)
                                {
                                    h.csi_effect(crate::ember_csi::EmberCsiEffect::Transaction(
                                        crate::csi_transaction::CsiTransactionEffect::Erase(
                                            crate::display_erase::DisplayEraseStep::Mutations(
                                                smallvec::smallvec![mutation],
                                            ),
                                        ),
                                    ));
                                }
                            }
                            let screen = &h.native_terminal().screen;
                            if before != (screen.cursor_row, screen.cursor_col, screen.pending_wrap)
                            {
                                h.native_effect(NativeEffect::CursorReposition {
                                    non_linear: false,
                                });
                            }
                        }
                        b'Z' => {
                            if let Some(reply) =
                                semantics::legacy_device_attributes_reply(None, b"")
                            {
                                h.native_effect(NativeEffect::Local(smallvec::smallvec![
                                    semantics::Effect::Reply(reply.to_vec()),
                                ]));
                            }
                        }
                        b'c' => h.native_effect(NativeEffect::Reset),
                        b'M' => {
                            h.native_effect(NativeEffect::Vertical(VerticalMotion::ReverseIndex))
                        }
                        b'D' => h.native_effect(NativeEffect::Vertical(VerticalMotion::LineFeed)),
                        b'E' => {
                            h.native_terminal().screen.begin_next_line();
                            h.native_effect(NativeEffect::CursorReposition { non_linear: false });
                            h.native_effect(NativeEffect::Vertical(VerticalMotion::LineFeed));
                        }
                        _ => {}
                    }
                } else if intermediates == b"#" && *final_byte == b'8' {
                    h.native_effect(NativeEffect::Alignment);
                }
            }
            Event::Csi {
                params,
                raw_params,
                private_prefix,
                intermediates,
                final_byte,
                ..
            } => {
                let strict_parameters = (*private_prefix == Some(b'?')
                    && matches!(final_byte, b's' | b'r'))
                    || (private_prefix.is_none()
                        && intermediates == b"$"
                        && matches!(final_byte, b'z' | b'{' | b'x' | b'v' | b'r' | b't'))
                    || (private_prefix.is_none()
                        && intermediates == b"'"
                        && matches!(final_byte, b'}' | b'~'))
                    || (private_prefix.is_none()
                        && intermediates == b" "
                        && matches!(final_byte, b'@' | b'A'));
                if !strict_parameters || !raw_params.contains(&b':') {
                    crate::ember_csi::execute(
                        h,
                        params,
                        *final_byte as char,
                        *private_prefix,
                        intermediates,
                    );
                }
            }
            Event::String {
                kind,
                payload,
                bel_terminated,
            } => match kind {
                StringKind::Osc => h.native_effect(NativeEffect::Osc {
                    payload,
                    bel_terminated: *bel_terminated,
                    packet_end,
                }),
                StringKind::Apc => h.native_effect(NativeEffect::KittyApc(payload)),
                StringKind::Dcs | StringKind::Sos | StringKind::Pm => {}
            },
            Event::RejectApc { recovery, reason } => h.native_effect(NativeEffect::RejectApc {
                recovery,
                reason: *reason,
            }),
        }
        h.native_effect(NativeEffect::ObserveTakeover);
    }

    fn frost_sgr_prefix<H: NativeTerminalHost + FrostCsiHost>(
        host: &mut H,
        bytes: &[u8],
        offset: usize,
        input: Option<&mut crate::native_graphemes::NativeGraphemeInput>,
    ) -> usize {
        let mut params = [0; 12];
        let parser = Self::parser_for_step(host.native_terminal());
        let Some((raw, count)) = parser.take_frost_sgr(bytes, offset, &mut params) else {
            return 0;
        };
        // A complete, non-private SGR follows the scanner's escape
        // ordering. A rich feed must also retire the current anchor.
        let capturing = host.idle_capture_active();
        let len = raw.len() + 3;
        if let Some(input) = input {
            input.invalidate();
        }
        crate::frost_csi::execute(host, &params[..count], raw, 'm', None, b"");
        host.native_effect(NativeEffect::ObserveTakeover);
        if capturing && host.idle_capture_active() {
            host.native_effect(NativeEffect::CaptureBytes(Cow::Borrowed(&bytes[..len])));
        }
        len
    }

    pub fn feed_frost<H: NativeTerminalHost + FrostCsiHost>(
        host: &mut H,
        input: &[u8],
        stream_start: Option<u64>,
    ) {
        assert_eq!(
            host.native_terminal().profile,
            VtProfile::Native(NativeProfile::FrostLegacy)
        );
        let mut capture_active = false;
        drive_feed_with(
            host,
            input,
            FeedTail::DrainPending,
            |h| Self::parser_for_step(h.native_terminal()),
            |h, bytes, offset| {
                let parser = Self::parser_for_step(h.native_terminal());
                let Some(token) =
                    parser.take_native_print(bytes, offset, ParserProfile::FrostLegacyV1)
                else {
                    return Self::frost_sgr_prefix(h, bytes, offset, None);
                };
                let capturing = h.idle_capture_active();
                let len = match token {
                    NativePrint::Ascii(run) => {
                        Self::ascii_frost(h, run);
                        run.len()
                    }
                    NativePrint::Scalar(ch) => {
                        Self::write_frost(h, ch, true);
                        ch.len_utf8()
                    }
                };
                if capturing && h.idle_capture_active() {
                    h.native_effect(NativeEffect::CaptureBytes(Cow::Borrowed(&bytes[..len])));
                }
                len
            },
            |h, step| {
                if step.abandoned_apc {
                    h.native_effect(NativeEffect::AbandonApc);
                }
                if step.rejected_resource {
                    h.native_terminal().screen.current_hyperlink = HyperlinkId::NONE;
                }
                if step.capture.as_ref().is_some_and(|c| c.started) {
                    capture_active = h.idle_capture_active();
                }
                if let Some(event) = step.event {
                    Self::dispatch_frost(
                        h,
                        &event,
                        stream_start.map(|start| start + step.end_offset as u64),
                    );
                    h.native_terminal().parser.recycle_csi(event);
                }
                if let Some(end) = step.capture.and_then(|c| c.end) {
                    if let CaptureEnd::Complete { token, escape } = end {
                        if escape {
                            h.native_effect(NativeEffect::ObserveTakeover);
                        }
                        if capture_active && h.idle_capture_active() {
                            if let Some(token) = token {
                                let raw = if token.prefix.is_empty() {
                                    Cow::Borrowed(&input[token.input_range])
                                } else {
                                    let mut raw = token.prefix;
                                    raw.extend_from_slice(&input[token.input_range]);
                                    Cow::Owned(raw)
                                };
                                h.native_effect(NativeEffect::CaptureBytes(raw));
                            }
                        }
                    }
                    capture_active = false;
                }
                Ok::<_, std::convert::Infallible>(())
            },
        )
        .expect("terminal scanner must make progress");
    }
    pub fn feed_frost_graphemes<H: NativeTerminalHost + FrostCsiHost>(
        host: &mut H,
        input: &[u8],
        stream_start: Option<u64>,
        rich: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: &mut std::num::NonZeroU64,
    ) -> crate::native_graphemes::FeedReport {
        Self::feed_frost_graphemes_policy(
            host,
            input,
            stream_start,
            rich,
            scope,
            FrostGraphemePlacement::Stable,
        )
    }
    /// Explicit experimental in-row growth only; stable-width-v1 remains unchanged.
    pub fn feed_frost_graphemes_in_row_growth<H: NativeTerminalHost + FrostCsiHost>(
        host: &mut H,
        input: &[u8],
        stream_start: Option<u64>,
        rich: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: &mut std::num::NonZeroU64,
    ) -> crate::native_graphemes::FeedReport {
        Self::feed_frost_graphemes_policy(
            host,
            input,
            stream_start,
            rich,
            scope,
            FrostGraphemePlacement::InRowGrowth,
        )
    }

    /// Opt in to reversible same-row width changes, including a final-column
    /// print with DECAWM disabled when its left cell was unwritten. A change
    /// requiring a new physical wrap remains a placement proposal.
    pub fn feed_frost_graphemes_reversible_in_row<H: NativeTerminalHost + FrostCsiHost>(
        host: &mut H,
        input: &[u8],
        stream_start: Option<u64>,
        rich: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: &mut std::num::NonZeroU64,
    ) -> crate::native_graphemes::FeedReport {
        Self::feed_frost_graphemes_policy(
            host,
            input,
            stream_start,
            rich,
            scope,
            FrostGraphemePlacement::ReversibleInRow,
        )
    }
    /// Explicit reversible profile with a host-certified final-column wrap.
    /// Without the capability, the continuation remains a placement proposal.
    pub fn feed_frost_graphemes_reversible_with_wrap<H: NativeTerminalHost + FrostCsiHost>(
        host: &mut H,
        input: &[u8],
        stream_start: Option<u64>,
        rich: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: &mut std::num::NonZeroU64,
    ) -> crate::native_graphemes::FeedReport {
        Self::feed_frost_graphemes_policy(
            host,
            input,
            stream_start,
            rich,
            scope,
            FrostGraphemePlacement::ReversibleWithWrap,
        )
    }
    /// Same placement and effects as [Self::feed_frost_graphemes_reversible_with_wrap].
    /// The host guarantees that its GraphicStep::ObserveIdle and GraphicStep::Written
    /// callbacks are synchronous observers of the VT. They may update host-owned
    /// metadata, but must never replace, reenter or mutate the terminal. Hosts
    /// without this guarantee must use the checked entry point above.
    ///
    /// Only the transient copies across these two callbacks are elided. Placement
    /// checkpoints retained across input or Wrap callbacks are still validated.
    pub fn feed_frost_graphemes_with_passive_observers<H: NativeTerminalHost + FrostCsiHost>(
        host: &mut H,
        input: &[u8],
        stream_start: Option<u64>,
        rich: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: &mut std::num::NonZeroU64,
    ) -> crate::native_graphemes::FeedReport {
        Self::feed_frost_graphemes_policy(
            host,
            input,
            stream_start,
            rich,
            scope,
            FrostGraphemePlacement::PassiveObservers,
        )
    }

    fn feed_frost_graphemes_policy<H: NativeTerminalHost + FrostCsiHost>(
        host: &mut H,
        input: &[u8],
        stream_start: Option<u64>,
        rich: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: &mut std::num::NonZeroU64,
        placement: FrostGraphemePlacement,
    ) -> crate::native_graphemes::FeedReport {
        use crate::native_graphemes::{NativeGraphemeInput, WriteOutcome};
        assert_eq!(
            host.native_terminal().profile,
            VtProfile::Native(NativeProfile::FrostLegacy)
        );
        let mut capture_active = false;
        Self::drive_rich(
            host,
            input,
            rich,
            scope,
            |h, rich, scope, bytes, offset| {
                if bytes.first() == Some(&0x1b) {
                    return Self::frost_sgr_prefix(h, bytes, offset, Some(rich));
                }
                Self::han_prefix(
                    h,
                    bytes,
                    offset,
                    rich,
                    scope,
                    ParserProfile::FrostLegacyV1,
                    <H as FrostCsiHost>::graphic_width,
                )
            },
            |h, rich, scope, report, step| {
                if step.abandoned_apc {
                    rich.invalidate();
                    h.native_effect(NativeEffect::AbandonApc);
                }
                if step.rejected_resource {
                    rich.invalidate();
                    h.native_terminal().screen.current_hyperlink = HyperlinkId::NONE;
                }
                if step.capture.as_ref().is_some_and(|c| c.started) {
                    capture_active = h.idle_capture_active();
                }
                if let Some(event) = step.event {
                    let mut write = |h: &mut H, rich: &mut NativeGraphemeInput, ch: char| {
                        match Self::write_frost_grapheme_policy(
                            h, rich, *scope, ch, true, placement,
                        ) {
                            Ok(WriteOutcome::NeedsPlacement(_)) => report.needs_placement += 1,
                            Err(_) => report.unsupported += 1,
                            _ => {}
                        }
                    };
                    match &event {
                        Event::Boundary => {}
                        Event::Print(ch) => write(h, rich, *ch),
                        Event::Ascii(bytes) => {
                            Self::grapheme_ascii(
                                h,
                                bytes,
                                rich,
                                *scope,
                                Self::frost_grapheme_prefix,
                                write,
                            );
                        }
                        other => {
                            rich.invalidate();
                            if matches!(other, Event::Escape { intermediates, final_byte: b'c' }
                                if intermediates.is_empty())
                            {
                                if let Some(fresh) = NativeGraphemeInput::fresh_scope() {
                                    *scope = fresh;
                                } else {
                                    report.scope_exhausted = true;
                                }
                            }
                            Self::dispatch_frost(
                                h,
                                other,
                                stream_start.map(|start| start + step.end_offset as u64),
                            );
                        }
                    }
                    h.native_terminal().parser.recycle_csi(event);
                }
                if let Some(end) = step.capture.and_then(|c| c.end) {
                    if let CaptureEnd::Complete { token, escape } = end {
                        if escape {
                            h.native_effect(NativeEffect::ObserveTakeover);
                        }
                        if capture_active && h.idle_capture_active() {
                            if let Some(token) = token {
                                let raw = if token.prefix.is_empty() {
                                    Cow::Borrowed(&input[token.input_range])
                                } else {
                                    let mut raw = token.prefix;
                                    raw.extend_from_slice(&input[token.input_range]);
                                    Cow::Owned(raw)
                                };
                                h.native_effect(NativeEffect::CaptureBytes(raw));
                            }
                        }
                    }
                    capture_active = false;
                }
            },
        )
    }

    pub(crate) fn dispatch_frost<H: NativeTerminalHost + FrostCsiHost>(
        h: &mut H,
        event: &Event<'_>,
        packet_end: Option<u64>,
    ) {
        match event {
            Event::Boundary => {}
            Event::Print(ch) => Self::write_frost(h, *ch, true),
            Event::Ascii(bytes) => {
                let t = h.native_terminal();
                if t.screen.ascii_graphics() && !t.screen.insert_mode {
                    Self::ascii_frost(h, bytes);
                } else {
                    for &byte in *bytes {
                        Self::write_frost(h, byte as char, true);
                    }
                }
            }
            Event::Control(byte) => Self::frost_control(h, FrostStateCommand::control(*byte)),
            Event::Escape {
                intermediates,
                final_byte: b'Z',
            } if intermediates.is_empty() => {
                // Use Frost's primary DA transaction for the older DECID query.
                crate::frost_csi::execute(h, &[], &[], 'c', None, b"");
            }
            Event::Escape {
                intermediates,
                final_byte,
            } if intermediates.is_empty() && matches!(final_byte, b'6' | b'9') => {
                let terminal = h.native_terminal();
                let screen = &mut terminal.screen;
                if let Some(mut columns) = crate::column_edit::prepare_column_index(
                    screen,
                    *final_byte == b'6',
                    &terminal.protocol,
                ) {
                    while let Some(mutation) = columns.step(&mut h.native_terminal().screen) {
                        h.csi_effect(crate::frost_csi::FrostCsiEffect::Erase(
                            crate::display_erase::DisplayEraseStep::Mutations(smallvec::smallvec![
                                mutation
                            ]),
                        ));
                    }
                }
            }
            Event::Escape {
                intermediates,
                final_byte,
            } => Self::frost_control(h, FrostStateCommand::escape(intermediates, *final_byte)),
            Event::Charset { .. } => unreachable!("Frost uses the nF charset scanner"),
            Event::Csi {
                raw_params,
                params,
                private_prefix,
                intermediates,
                final_byte,
                ..
            } => crate::frost_csi::execute(
                h,
                params,
                raw_params,
                *final_byte as char,
                *private_prefix,
                intermediates,
            ),
            Event::String {
                kind,
                payload,
                bel_terminated,
            } => match kind {
                StringKind::Osc => h.native_effect(NativeEffect::Osc {
                    payload,
                    bel_terminated: *bel_terminated,
                    packet_end,
                }),
                StringKind::Apc if crate::kitty_graphics::is_graphics_payload(payload) => {
                    h.native_effect(NativeEffect::KittyApc(payload))
                }
                StringKind::Dcs if payload.starts_with(b"2$t") => {
                    crate::semantics::restore_tab_stops(h.csi_state().0, payload);
                }
                StringKind::Dcs if payload.starts_with(b"1$t") => {
                    crate::cursor_report::restore_cursor_information(
                        h.csi_state().0,
                        &payload[3..],
                    );
                }
                StringKind::Dcs if payload.starts_with(b"$q") => {
                    let (screen, protocol) = h.csi_state();
                    let reply = crate::semantics::restorable_decrqss_reply(
                        screen,
                        protocol,
                        &payload[2..],
                        None,
                        false,
                    );
                    h.csi_effect(crate::frost_csi::FrostCsiEffect::Reply(reply));
                }
                StringKind::Dcs if payload.starts_with(b"+q") => {
                    if let Some(reply) =
                        crate::termcap_query::termcap_query(payload, h.csi_state().1)
                    {
                        h.csi_effect(crate::frost_csi::FrostCsiEffect::Reply(reply.into_owned()));
                    }
                }
                StringKind::Apc | StringKind::Dcs | StringKind::Sos | StringKind::Pm => {}
            },
            Event::RejectApc { recovery, reason } => h.native_effect(NativeEffect::RejectApc {
                recovery,
                reason: *reason,
            }),
        }
    }
    pub fn frost_control<H: NativeTerminalHost>(h: &mut H, mut command: FrostStateCommand) {
        loop {
            let t = h.native_terminal();
            let Some(effect) = command.step(&mut t.screen, &mut t.protocol) else {
                break;
            };
            h.native_effect(NativeEffect::FrostState(effect));
        }
    }
    pub fn write_ember<H: NativeTerminalHost + EmberCsiHost>(h: &mut H, ch: char) {
        Self::write(
            h,
            ch,
            GraphicProfile::Ember,
            false,
            <H as EmberCsiHost>::graphic_width,
        );
    }
    /// Append a scalar to the opt-in native Ember grapheme path. Translate
    /// charset state once, in the same transaction as an ordinary write.
    /// The host invalidates `input` when control or ownership changes and
    /// consumes native effects synchronously. Each call consumes the scalar,
    /// including on error. A failed anchor still completes the effects and
    /// REP postamble of any write that has already completed.
    pub fn write_ember_grapheme<H: NativeTerminalHost + EmberCsiHost>(
        h: &mut H,
        input: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: std::num::NonZeroU64,
        ch: char,
    ) -> Result<crate::native_graphemes::WriteOutcome, crate::native_graphemes::AdmissionError>
    {
        use crate::native_graphemes::{Admission, AdmissionError, WidthChange, WriteOutcome};
        use unicode_width::UnicodeWidthChar;
        let terminal = h.native_terminal();
        assert_eq!(terminal.profile, VtProfile::Native(NativeProfile::Ember));
        let translated = terminal.screen.translate_graphic(ch);
        match input.admit(scope, &terminal.screen, translated) {
            Admission::Extension(extension) => {
                if extension.width_change() != WidthChange::Unchanged {
                    if extension.width_change() == WidthChange::Contract
                        && input.contract_early_wrap(h, scope, &extension, GraphicProfile::Ember)?
                    {
                        return Ok(WriteOutcome::Extended);
                    }
                    let terminal = h.native_terminal();
                    let wrap = terminal.protocol.modes().contains(&7);
                    if let Some(mutation) =
                        input.grow_in_row(scope, &mut terminal.screen, &extension, wrap)?
                    {
                        h.native_effect(NativeEffect::Graphic(GraphicStep::Composed(mutation)));
                        return Ok(WriteOutcome::Extended);
                    }
                    if let Some(head) =
                        input.prepare_edge_growth(scope, &mut terminal.screen, &extension, wrap)?
                    {
                        let repeat = terminal.screen.last_printed_char;
                        let mut op = GraphicWrite::new_translated(
                            GraphicProfile::Ember,
                            head,
                            head,
                            wrap,
                            false,
                            |_| 2,
                        );
                        let mut written = None;
                        while let Some(effect) = op.step(&mut h.native_terminal().screen) {
                            if let GraphicStep::Written { mutation, .. } = &effect {
                                input.finish_edge_growth(
                                    scope,
                                    &mut h.native_terminal().screen,
                                    mutation,
                                    &extension,
                                );
                                written = Some(mutation.clone());
                            }
                            h.native_effect(NativeEffect::Graphic(effect));
                        }
                        assert!(written.is_some(), "edge replay must place one wide print");
                        h.native_terminal().screen.last_printed_char = repeat;
                        return Ok(WriteOutcome::Extended);
                    }
                    if let Some(mutation) =
                        input.contract_in_row(scope, &mut terminal.screen, &extension, wrap)?
                    {
                        h.native_effect(NativeEffect::Graphic(GraphicStep::Composed(mutation)));
                        return Ok(WriteOutcome::Extended);
                    }
                    if let Some(mutation) = input.grow_nowrap(
                        scope,
                        &mut h.native_terminal().screen,
                        &extension,
                        wrap,
                    )? {
                        h.native_effect(NativeEffect::Graphic(GraphicStep::Composed(mutation)));
                        return Ok(WriteOutcome::Extended);
                    }
                    return Ok(WriteOutcome::NeedsPlacement(extension));
                }
                let mutation = input.commit_unchanged(scope, &mut terminal.screen, &extension)?;
                h.native_effect(NativeEffect::Graphic(GraphicStep::Composed(mutation)));
                return Ok(WriteOutcome::Extended);
            }
            Admission::Rejected(error) => return Err(error),
            Admission::Scalar => {}
        }
        let width = <H as EmberCsiHost>::graphic_width(translated);
        if !matches!(width, 1 | 2)
            || translated.width() != Some(width)
            || terminal.screen.grid.cols() < width
        {
            return Err(AdmissionError::InvalidWrite);
        }
        let op = GraphicWrite::new_translated(
            GraphicProfile::Ember,
            ch,
            translated,
            terminal.protocol.modes().contains(&7),
            false,
            |_| width,
        );
        // These heads can still take combining marks, but none of the
        // width-change checkpoints below can be populated for them.
        if crate::graphemes::is_fixed_wide_ideograph(translated)
            || !input.presentation_can_change(translated, width)
        {
            return Self::write_scalar_graphic(h, input, scope, op, None);
        }
        let contraction = input.checkpoint_contraction(scope, &terminal.screen, translated, width);
        let nowrap = input.checkpoint_nowrap(
            scope,
            &terminal.screen,
            translated,
            width,
            terminal.protocol.modes().contains(&7),
        );
        let provisional = input.checkpoint_growth(scope, &terminal.screen, translated, width);

        let early = (width == 2).then(|| EarlyWrap::capture(h)).flatten();
        let result = Self::write_scalar_graphic(h, input, scope, op, early);
        input.retain_growth(provisional, &h.native_terminal().screen);
        input.retain_nowrap(nowrap, &h.native_terminal().screen);
        input.retain_contraction(contraction);
        result
    }

    // Keep host wrap/idle/write effects in the original order. Observe the
    // mutation after host callbacks, which can move the row or invalidate it.
    // The resulting anchor also retires checkpoints from earlier scalars.
    fn write_scalar_graphic<H: NativeTerminalHost>(
        h: &mut H,
        input: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: std::num::NonZeroU64,
        mut op: GraphicWrite,
        mut early: Option<Box<EarlyWrap>>,
    ) -> Result<crate::native_graphemes::WriteOutcome, crate::native_graphemes::AdmissionError>
    {
        use crate::native_graphemes::{AdmissionError, WriteOutcome};
        let mut anchored = false;
        let mut error = None;
        while let Some(effect) = op.step(&mut h.native_terminal().screen) {
            let written = match &effect {
                GraphicStep::Written { mutation, .. } => Some(mutation.clone()),
                _ => None,
            };
            EarlyWrap::dispatch(&mut early, h, effect);
            if let Some(written) = written {
                match input.observe_written(scope, &h.native_terminal().screen, &written) {
                    Ok(()) => anchored = true,
                    Err(failure) => error = Some(failure),
                }
            }
        }
        if let Some(error) = error {
            return Err(error);
        }
        if !anchored {
            return Err(AdmissionError::InvalidWrite);
        }
        input.early_wrap = early;
        Ok(WriteOutcome::Scalar)
    }

    /// Explicit FrostLegacy stable-width original UTF8 admission. Ordinary
    /// Frost feed/write and its callback/REP order remain unchanged.
    pub fn write_frost_grapheme<H: NativeTerminalHost + FrostCsiHost>(
        h: &mut H,
        input: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: std::num::NonZeroU64,
        ch: char,
        track: bool,
    ) -> Result<crate::native_graphemes::WriteOutcome, crate::native_graphemes::AdmissionError>
    {
        Self::write_frost_grapheme_policy(
            h,
            input,
            scope,
            ch,
            track,
            FrostGraphemePlacement::Stable,
        )
    }
    /// Opt in only after the host handles ordinary Frost idle/echo callbacks.
    /// Edge motion, contraction, IRM and occupied neighbours remain proposals.
    pub fn write_frost_grapheme_in_row_growth<H: NativeTerminalHost + FrostCsiHost>(
        h: &mut H,
        input: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: std::num::NonZeroU64,
        ch: char,
        track: bool,
    ) -> Result<crate::native_graphemes::WriteOutcome, crate::native_graphemes::AdmissionError>
    {
        Self::write_frost_grapheme_policy(
            h,
            input,
            scope,
            ch,
            track,
            FrostGraphemePlacement::InRowGrowth,
        )
    }
    fn capture_frost_growth<H: NativeTerminalHost>(
        host: &mut H,
        input: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: std::num::NonZeroU64,
        translated: char,
        width: usize,
        edge: bool,
    ) -> Option<crate::native_graphemes::Provisional> {
        let terminal = host.native_terminal();
        let screen = &terminal.screen;
        let edge_row = if edge
            && width == 1
            && terminal.protocol.modes().contains(&7)
            // The post-print proof retains one complete source row.
            && screen.grid.cols() <= 4096
            && screen.cursor_col + 1 == screen.grid.cols()
            && !screen.has_partial_horizontal_margins()
        {
            screen.grid.raw_row_id(screen.cursor_row)
        } else {
            None
        };
        let allow_edge = edge_row.is_some_and(|row| host.permits_frost_edge_growth(row));
        input.checkpoint_frost_growth(
            scope,
            &host.native_terminal().screen,
            translated,
            width,
            allow_edge,
        )
    }
    fn write_frost_grapheme_policy<H: NativeTerminalHost + FrostCsiHost>(
        h: &mut H,
        input: &mut crate::native_graphemes::NativeGraphemeInput,
        scope: std::num::NonZeroU64,
        ch: char,
        track: bool,
        placement: FrostGraphemePlacement,
    ) -> Result<crate::native_graphemes::WriteOutcome, crate::native_graphemes::AdmissionError>
    {
        use crate::native_graphemes::{Admission, AdmissionError, WidthChange, WriteOutcome};
        use unicode_width::UnicodeWidthChar;
        let terminal = h.native_terminal();
        assert_eq!(
            terminal.profile,
            VtProfile::Native(NativeProfile::FrostLegacy)
        );
        let in_row_growth = placement != FrostGraphemePlacement::Stable;
        let passive = placement == FrostGraphemePlacement::PassiveObservers;
        let check_observer = !passive || cfg!(debug_assertions);
        let edge = passive || placement == FrostGraphemePlacement::ReversibleWithWrap;
        let reversible = edge || placement == FrostGraphemePlacement::ReversibleInRow;
        let translated = terminal.screen.translate_graphic(ch);
        match input.admit(scope, &terminal.screen, translated) {
            Admission::Extension(extension) => {
                if extension.width_change() != WidthChange::Unchanged {
                    if edge
                        && extension.width_change() == WidthChange::Contract
                        && input.contract_early_wrap(
                            h,
                            scope,
                            &extension,
                            GraphicProfile::FrostLegacy,
                        )?
                    {
                        return Ok(WriteOutcome::Extended);
                    }
                    if in_row_growth {
                        let terminal = h.native_terminal();
                        let wrap = terminal.protocol.modes().contains(&7);
                        let replay = match extension.width_change() {
                            WidthChange::Grow => {
                                if let Some(columns) = input.in_row_growth_columns(
                                    scope,
                                    &terminal.screen,
                                    &extension,
                                )? {
                                    Some((FrostWidthReplay::Grow, columns))
                                } else if reversible {
                                    input
                                        .nowrap_growth_columns(
                                            scope,
                                            &terminal.screen,
                                            &extension,
                                            wrap,
                                        )?
                                        .map(|columns| (FrostWidthReplay::NoWrapGrowth, columns))
                                } else {
                                    None
                                }
                            }
                            WidthChange::Contract if reversible => input
                                .contraction_columns(scope, &terminal.screen, &extension)?
                                .map(|columns| (FrostWidthReplay::Contract, columns)),
                            _ => None,
                        };
                        if let Some((replay, columns)) = replay {
                            let row = terminal.screen.cursor_row;
                            // This copy guards only ObserveIdle. The replay still
                            // validates its own checkpoint retained across feeds.
                            let source = check_observer.then(|| {
                                let grid = &terminal.screen.grid;
                                grid.checkpoint_print(row, 0, grid.cols(), false)
                            });
                            let context = (
                                terminal.screen.current_fg,
                                terminal.screen.current_bg,
                                terminal.screen.current_flags,
                                terminal.screen.current_hyperlink,
                                terminal.screen.last_printed_char,
                            );
                            if track {
                                h.native_effect(NativeEffect::Graphic(GraphicStep::ObserveIdle {
                                    columns: columns.clone(),
                                    nonblank: !extension
                                        .text()
                                        .chars()
                                        .next()
                                        .unwrap()
                                        .is_whitespace(),
                                }));
                            }
                            let terminal = h.native_terminal();
                            if terminal.profile != VtProfile::Native(NativeProfile::FrostLegacy)
                                || terminal.protocol.modes().contains(&7) != wrap
                                || source.as_ref().is_some_and(|source| {
                                    !terminal.screen.grid.print_checkpoint_matches(row, source)
                                })
                                || context
                                    != (
                                        terminal.screen.current_fg,
                                        terminal.screen.current_bg,
                                        terminal.screen.current_flags,
                                        terminal.screen.current_hyperlink,
                                        terminal.screen.last_printed_char,
                                    )
                            {
                                debug_assert!(
                                    !passive,
                                    "passive Frost observer modified the print row"
                                );
                                input.invalidate();
                                return Err(AdmissionError::StaleAnchor);
                            }
                            let screen = &mut terminal.screen;
                            let mutation = match replay {
                                FrostWidthReplay::Grow => {
                                    input.grow_frost_in_row(scope, screen, &extension, wrap)?
                                }
                                FrostWidthReplay::Contract => input.contract_in_row_profile(
                                    scope,
                                    screen,
                                    &extension,
                                    wrap,
                                    GraphicProfile::FrostLegacy,
                                )?,
                                FrostWidthReplay::NoWrapGrowth => input.grow_nowrap_profile(
                                    scope,
                                    screen,
                                    &extension,
                                    wrap,
                                    GraphicProfile::FrostLegacy,
                                )?,
                            };
                            if let Some(mutation) = mutation {
                                h.native_effect(NativeEffect::Graphic(GraphicStep::Written {
                                    mutation,
                                    columns,
                                }));
                                return Ok(WriteOutcome::Extended);
                            }
                        }
                    }
                    if edge
                        && extension.width_change() == WidthChange::Grow
                        && h.commit_frost_edge_growth(FrostEdgeGrowth {
                            input,
                            scope,
                            extension: &extension,
                            track,
                        })?
                    {
                        return Ok(WriteOutcome::Extended);
                    }
                    return Ok(WriteOutcome::NeedsPlacement(extension));
                }
                let mutation = input.commit_unchanged(scope, &mut terminal.screen, &extension)?;
                h.native_effect(NativeEffect::Graphic(GraphicStep::Composed(mutation)));
                return Ok(WriteOutcome::Extended);
            }
            Admission::Rejected(error) => return Err(error),
            Admission::Scalar => {}
        }
        let width = <H as FrostCsiHost>::graphic_width(translated);
        if !matches!(width, 1 | 2)
            || translated.width() != Some(width)
            || terminal.screen.grid.cols() < width
        {
            return Err(AdmissionError::InvalidWrite);
        }
        let autowrap = terminal.protocol.modes().contains(&7);
        let mut op = GraphicWrite::new_translated(
            GraphicProfile::FrostLegacy,
            ch,
            translated,
            autowrap,
            track,
            |_| width,
        );
        // A fixed-width scalar needs no reversible row snapshot. Preserve
        // the host's edge-permission queries even for one-cell heads which
        // cannot grow, including a possible second query after a wrap.
        if (width == 2
            || !edge
            || (!terminal.screen.pending_wrap
                && terminal.screen.cursor_col + 1 < terminal.screen.grid.cols()))
            && (crate::graphemes::is_fixed_wide_ideograph(translated)
                || !input.presentation_can_change(translated, width))
        {
            return Self::write_scalar_graphic(h, input, scope, op, None);
        }
        let capture_reversible = |input: &mut crate::native_graphemes::NativeGraphemeInput,
                                  terminal: &Self| {
            if reversible {
                (
                    input.checkpoint_contraction(scope, &terminal.screen, translated, width),
                    input.checkpoint_nowrap(
                        scope,
                        &terminal.screen,
                        translated,
                        width,
                        terminal.protocol.modes().contains(&7),
                    ),
                )
            } else {
                (None, None)
            }
        };
        let (mut contraction, mut nowrap) = capture_reversible(input, terminal);
        let mut provisional = if in_row_growth {
            Self::capture_frost_growth(h, input, scope, translated, width, edge)
        } else {
            None
        };
        let mut early = (edge && width == 2)
            .then(|| EarlyWrap::capture(h))
            .flatten();
        let mut anchored = false;
        let mut error = None;
        while let Some(effect) = op.step(&mut h.native_terminal().screen) {
            let wrapped = in_row_growth && matches!(&effect, GraphicStep::Wrap);
            let written = match &effect {
                GraphicStep::Written { mutation, .. } => Some(mutation.clone()),
                _ => None,
            };
            // Checking a callback that can edit an unrelated cell requires
            // copying and comparing the entire row. Keep that check for all
            // generic hosts, and audit the passive contract in debug builds.
            let checkpoint = if reversible
                && check_observer
                && (provisional.is_some() || contraction.is_some() || nowrap.is_some())
                && matches!(
                    &effect,
                    GraphicStep::ObserveIdle { .. } | GraphicStep::Written { .. }
                ) {
                let screen = &h.native_terminal().screen;
                let row = screen.cursor_row;
                Some((
                    row,
                    screen.grid.raw_row_id(row),
                    screen.grid.identity_revision(),
                    screen
                        .grid
                        .checkpoint_print(row, 0, screen.grid.cols(), false),
                ))
            } else {
                None
            };
            EarlyWrap::dispatch(&mut early, h, effect);
            if let Some((row, id, revision, source)) = checkpoint {
                let screen = &h.native_terminal().screen;
                if screen.cursor_row != row
                    || screen.grid.raw_row_id(row) != id
                    || screen.grid.identity_revision() != revision
                    || !screen.grid.print_checkpoint_matches(row, &source)
                {
                    debug_assert!(!passive, "passive Frost observer modified the print row");
                    provisional = None;
                    contraction = None;
                    nowrap = None;
                }
            }
            if wrapped {
                // The host has committed wrap/scroll and chosen the actual
                // destination. Snapshot it before the next idle/write step;
                // future growth may restore this row, never the completed scroll.
                provisional = Self::capture_frost_growth(h, input, scope, translated, width, edge);
                (contraction, nowrap) = capture_reversible(input, h.native_terminal());
            }
            if let Some(written) = written {
                match input.observe_written(scope, &h.native_terminal().screen, &written) {
                    Ok(()) => anchored = true,
                    Err(e) => error = Some(e),
                }
            }
        }
        if in_row_growth {
            input.retain_growth(provisional, &h.native_terminal().screen);
            if edge && anchored && error.is_none() {
                input.seal_frost_edge_source(&h.native_terminal().screen);
            }
        }
        if reversible && anchored && error.is_none() {
            input.retain_frost_reversible(contraction, nowrap, &h.native_terminal().screen);
        }
        if let Some(error) = error {
            return Err(error);
        }
        if !anchored {
            return Err(AdmissionError::InvalidWrite);
        }
        input.early_wrap = early;
        Ok(WriteOutcome::Scalar)
    }

    pub fn write_frost<H: NativeTerminalHost + FrostCsiHost>(h: &mut H, ch: char, track: bool) {
        Self::write(
            h,
            ch,
            GraphicProfile::FrostLegacy,
            track,
            <H as FrostCsiHost>::graphic_width,
        );
    }
    fn write<H: NativeTerminalHost>(
        h: &mut H,
        ch: char,
        profile: GraphicProfile,
        track: bool,
        width: fn(char) -> usize,
    ) {
        let t = h.native_terminal();
        let translated = t.screen.translate_graphic(ch);
        let op = GraphicWrite::new_translated(
            profile,
            ch,
            translated,
            t.protocol.modes().contains(&7),
            track,
            width,
        );
        Self::graphic(h, op);
    }
    pub fn graphic<H: NativeTerminalHost>(h: &mut H, mut op: GraphicWrite) {
        while let Some(effect) = op.step(&mut h.native_terminal().screen) {
            h.native_effect(NativeEffect::Graphic(effect));
        }
    }
    pub fn ascii_ember<H: NativeTerminalHost + EmberCsiHost>(h: &mut H, bytes: &[u8]) {
        Self::ascii(
            h,
            bytes,
            GraphicProfile::Ember,
            <H as EmberCsiHost>::graphic_width,
        );
    }
    pub fn ascii_frost<H: NativeTerminalHost + FrostCsiHost>(h: &mut H, bytes: &[u8]) {
        Self::ascii(
            h,
            bytes,
            GraphicProfile::FrostLegacy,
            <H as FrostCsiHost>::graphic_width,
        );
    }
    fn ascii<H: NativeTerminalHost>(
        h: &mut H,
        mut bytes: &[u8],
        profile: GraphicProfile,
        width: fn(char) -> usize,
    ) {
        if h.native_terminal().screen.single_shift_pending() {
            if let Some((&first, remaining)) = bytes.split_first() {
                let ember = profile == GraphicProfile::Ember;
                Self::write(h, char::from(first), profile, !ember, width);
                if ember {
                    h.native_effect(NativeEffect::ObserveTakeover);
                }
                bytes = remaining;
            }
        }
        let t = h.native_terminal();
        let wrap = t.protocol.modes().contains(&7);
        let mut op = NativeAsciiWrite::new(profile, &mut t.screen, bytes, wrap);
        loop {
            let t = h.native_terminal();
            let Some(effect) = op.step(&mut t.screen, t.protocol.modes().contains(&7), width)
            else {
                break;
            };
            match effect {
                NativeAsciiStep::Graphic(write) => Self::graphic(h, write),
                effect => h.native_effect(NativeEffect::Ascii(effect)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::Charset;
    use crate::{
        ember_csi::{EmberCsiEffect, EmberCsiHost},
        frost_csi::{FrostCsiEffect, FrostCsiHost},
        RawRowId,
    };

    #[test]
    fn over_budget_zwj_restarts_at_the_pictograph_across_native_feeds() {
        use crate::native_graphemes::{FeedReport, NativeGraphemeInput};
        use crate::native_rich_text::NativeRichRow;
        use NativeProfile::{Ember, FrostLegacy};

        type Feed = fn(
            &mut Host,
            &[u8],
            Option<u64>,
            &mut NativeGraphemeInput,
            &mut std::num::NonZeroU64,
        ) -> FeedReport;
        let feeds: [(_, _, Feed); 6] = [
            ("ember", Ember, VtState::feed_ember_graphemes),
            ("frost", FrostLegacy, VtState::feed_frost_graphemes),
            (
                "growth",
                FrostLegacy,
                VtState::feed_frost_graphemes_in_row_growth,
            ),
            (
                "reversible",
                FrostLegacy,
                VtState::feed_frost_graphemes_reversible_in_row,
            ),
            (
                "with_wrap",
                FrostLegacy,
                VtState::feed_frost_graphemes_reversible_with_wrap,
            ),
            (
                "passive",
                FrostLegacy,
                VtState::feed_frost_graphemes_with_passive_observers,
            ),
        ];

        // GB11 joins the next pictograph, but storing it with this prefix
        // would exceed 64 bytes. Its own ZWJ extension must find a fresh anchor.
        let prefix = "👩\u{200d}".repeat(9);
        let suffix = "💻\u{200d}🚀";
        assert_eq!(prefix.len(), 63);
        for (name, profile, feed) in feeds {
            for pad in ["", "abcd"] {
                let text = format!("{pad}{prefix}{suffix}!");
                let bytes = text.as_bytes();
                for cut in 0..=bytes.len() {
                    let mut host = Host::rich(profile, 6, true);
                    let mut input = NativeGraphemeInput::default();
                    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
                    for part in [&bytes[..cut], &bytes[cut..]] {
                        assert_eq!(
                            feed(&mut host, part, None, &mut input, &mut scope),
                            FeedReport::default(),
                            "{name} {pad:?} cut {cut}"
                        );
                    }
                    let s = &host.vt.screen;
                    let (row, col) = if pad.is_empty() { (0, 2) } else { (1, 0) };
                    assert_eq!(
                        NativeRichRow::live_cluster(&s.grid, 0, pad.len()),
                        Some(prefix.as_str())
                    );
                    assert_eq!(
                        NativeRichRow::live_cluster(&s.grid, row, col),
                        Some(suffix),
                        "{name} {pad:?} cut {cut}"
                    );
                    assert_eq!(s.grid[row][col].character, '💻');
                    assert!(s.grid[row][col].flags.wide());
                    assert!(s.grid[row][col + 1].flags.wide_continuation());
                    assert_eq!((s.cursor_row, s.cursor_col), (row, col + 3));
                    let mut copied = String::new();
                    for r in 0..=row {
                        let live = NativeRichRow::live(&s.grid, r, 6).unwrap();
                        let end = if r == row { s.cursor_col } else { 6 };
                        copied.push_str(&live.copy_columns(0..end, bytes.len()).unwrap());
                    }
                    assert_eq!(copied, text, "{name} {pad:?} cut {cut}");
                }
            }
        }
    }

    #[test]
    fn native_rendition_opt_in_preserves_attributes_across_scanner_boundaries() {
        let input = b"\x1b[8;53mAB\x1bP$qm\x1b\\\x1b[28mC\x1b[55mD";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for enabled in [false, true] {
                for split in 0..=input.len() {
                    let mut host = Host::new(profile);
                    if enabled {
                        host.vt.screen.enable_extended_rendition();
                    }
                    feed(&mut host, &input[..split], None);
                    feed(&mut host, &input[split..], None);
                    let row = &host.vt.screen.grid[0];
                    assert_eq!(
                        row[..4].iter().map(|c| c.character).collect::<String>(),
                        "ABCD"
                    );
                    for (index, cell) in row[..4].iter().enumerate() {
                        assert_eq!(cell.flags.concealed(), enabled && index < 2);
                        assert_eq!(cell.flags.overline(), enabled && index < 3);
                    }
                    let reply: &[u8] = match (profile, enabled) {
                        (_, false) => b"\x1bP1$r0m\x1b\\",
                        (NativeProfile::Ember, true) => b"\x1bP1$r8;53m\x1b\\",
                        (NativeProfile::FrostLegacy, true) => b"\x1bP1$r0;8;53m\x1b\\",
                    };
                    assert_eq!(host.replies, reply, "{profile:?} at {split}");
                }
            }
        }
    }

    struct Host {
        vt: VtState,
        next: u64,
        trace: Vec<String>,
        raw: Vec<u8>,
        replies: Vec<u8>,
        erased_rows: Vec<(usize, char)>,
        dirty_rows: Vec<usize>,
        apply_wrap: bool,
        edge_queries: std::cell::Cell<usize>,
        ascii_batch: bool,
        han_prefix: bool,
        record_graphics: bool,
        alternate_scroll_tracking: bool,
        wheel_retires: usize,
    }
    impl Host {
        fn new(profile: NativeProfile) -> Self {
            Self::with_screen(profile, ScreenState::new(3, 12))
        }

        fn with_screen(profile: NativeProfile, screen: ScreenState) -> Self {
            let parser = Parser::with_bounded_profile(
                crate::parser::ParserLimits {
                    pending_bytes: 4096,
                    kitty_recovery_bytes: 1024,
                },
                match profile {
                    NativeProfile::Ember => crate::parser::ParserProfile::EmberV1,
                    NativeProfile::FrostLegacy => crate::parser::ParserProfile::FrostLegacyV1,
                },
            )
            .unwrap();
            Self {
                vt: VtState::adopt(profile, screen, ProtocolState::default(), parser),
                next: 1,
                trace: vec![],
                raw: vec![],
                replies: vec![],
                erased_rows: vec![],
                dirty_rows: vec![],
                apply_wrap: false,
                edge_queries: std::cell::Cell::new(0),
                ascii_batch: false,
                han_prefix: false,
                record_graphics: false,
                alternate_scroll_tracking: false,
                wheel_retires: 0,
            }
        }

        fn rich(profile: NativeProfile, cols: usize, batch: bool) -> Self {
            let mut screen = match profile {
                NativeProfile::Ember => ScreenState::new(3, cols),
                NativeProfile::FrostLegacy => ScreenState::new_frost_legacy(3, cols),
            };
            for (row, id) in screen.grid.row_ids_mut().iter_mut().enumerate() {
                *id = RawRowId::new(row as u64 + 1);
            }
            let mut host = Host::with_screen(profile, screen);
            host.apply_wrap = true;
            host.ascii_batch = batch;
            host.vt.protocol.modes_mut().insert(7);
            host
        }

        fn move_vertical(&mut self, motion: VerticalMotion) {
            let screen = &mut self.vt.screen;
            if self.vt.profile == VtProfile::Native(NativeProfile::FrostLegacy) {
                if let Some(direction) = screen.frost_legacy_vertical_cursor_motion(motion) {
                    screen.scroll_region_one(
                        direction,
                        screen.scroll_region_top,
                        screen.scroll_region_bottom,
                        false,
                        RawRowId::allocate_process_unique,
                    );
                }
            } else {
                screen.vertical_motion(motion, false, RawRowId::allocate_process_unique);
            }
        }
    }
    impl NativeTerminalHost for Host {
        fn native_terminal(&mut self) -> &mut VtState {
            &mut self.vt
        }
        fn idle_capture_active(&self) -> bool {
            true
        }
        fn permits_grapheme_ascii_batch(&self) -> bool {
            self.ascii_batch
        }
        fn permits_grapheme_han_prefix(&self) -> bool {
            self.han_prefix
        }
        fn permits_frost_edge_growth(&self, _: RawRowId) -> bool {
            self.edge_queries.set(self.edge_queries.get() + 1);
            self.apply_wrap
        }
        fn commit_frost_edge_growth(
            &mut self,
            growth: FrostEdgeGrowth<'_>,
        ) -> Result<bool, crate::native_graphemes::AdmissionError> {
            growth.commit(self)
        }
        fn native_effect(&mut self, effect: NativeEffect<'_>) {
            if self.record_graphics {
                match &effect {
                    NativeEffect::Graphic(GraphicStep::Wrap) => self.trace.push("wrap".into()),
                    NativeEffect::Graphic(GraphicStep::ObserveIdle { columns, nonblank }) => {
                        self.trace.push(format!("idle {columns:?} {nonblank}"))
                    }
                    NativeEffect::Graphic(GraphicStep::Written { columns, .. }) => self.trace.push(
                        format!("written {columns:?} {:?}", self.vt.screen.last_printed_char),
                    ),
                    NativeEffect::CaptureBytes(bytes) => {
                        self.trace.push(format!("capture {bytes:?}"))
                    }
                    _ => {}
                }
            }
            match effect {
                NativeEffect::Reset => {
                    self.trace.push("reset".into());
                    self.vt = Self::new(NativeProfile::Ember).vt;
                }
                NativeEffect::CaptureBytes(bytes) => self.raw.extend_from_slice(&bytes),
                NativeEffect::ObserveTakeover => self.trace.push("observe".into()),
                NativeEffect::Graphic(step) => {
                    self.trace.push("graphic".into());
                    if self.apply_wrap && matches!(step, GraphicStep::Wrap) {
                        self.move_vertical(VerticalMotion::Wrap);
                    }
                }
                NativeEffect::Ascii(step) => {
                    self.trace.push("ascii".into());
                    if self.apply_wrap && matches!(step, NativeAsciiStep::Wrap) {
                        self.move_vertical(VerticalMotion::Wrap);
                    }
                }
                NativeEffect::Local(effects) => {
                    assert_eq!(self.vt.profile, VtProfile::Native(NativeProfile::Ember));
                    for effect in effects {
                        if let semantics::Effect::Reply(reply) = effect {
                            self.replies.extend(reply);
                        }
                    }
                }
                NativeEffect::FrostState(FrostStateEffect::CharsetNotice { .. }) => {
                    self.trace.push("charset".into())
                }
                NativeEffect::Vertical(motion)
                | NativeEffect::FrostState(FrostStateEffect::Vertical(motion)) => {
                    self.move_vertical(motion);
                }
                _ => {}
            }
        }
    }

    #[test]
    fn vt004_native_wrap_latch_motion_and_origin_margins() {
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let new_host = || {
                let screen = match profile {
                    NativeProfile::Ember => ScreenState::new(3, 5),
                    NativeProfile::FrostLegacy => ScreenState::new_frost_legacy(3, 5),
                };
                let mut host = Host::with_screen(profile, screen);
                host.apply_wrap = true;
                host.vt.protocol.modes_mut().insert(7);
                host
            };
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for bytewise in [false, true] {
                let step = |host: &mut Host, input: &[u8], cursor, lines: [&str; 3]| {
                    if bytewise {
                        for byte in input {
                            feed(host, std::slice::from_ref(byte), None);
                        }
                    } else {
                        feed(host, input, None);
                    }
                    let s = &host.vt.screen;
                    assert_eq!(
                        (s.cursor_row, s.cursor_col, s.pending_wrap),
                        cursor,
                        "{profile:?} {input:?} bytewise={bytewise}"
                    );
                    let actual = std::array::from_fn(|row| {
                        s.grid[row]
                            .iter()
                            .map(|cell| cell.character)
                            .collect::<String>()
                    });
                    assert_eq!(actual, lines, "{profile:?} {input:?} bytewise={bytewise}");
                };
                let mut host = new_host();
                step(
                    &mut host,
                    b"ABCDE",
                    (0, 4, true),
                    ["ABCDE", "     ", "     "],
                );
                step(&mut host, b"F", (1, 1, false), ["ABCDE", "F    ", "     "]);
                assert!(host.vt.screen.grid.row_wrapped[0]);
                step(
                    &mut host,
                    b"\x1b[1;5HZ\rG",
                    (0, 1, false),
                    ["GBCDZ", "F    ", "     "],
                );
                step(
                    &mut host,
                    b"\x1b[1;5HQ\nR",
                    (1, 4, true),
                    ["GBCDQ", "F   R", "     "],
                );
                step(
                    &mut host,
                    b"\x1b[3;2HT",
                    (2, 2, false),
                    ["GBCDQ", "F   R", " T   "],
                );

                let mut host = new_host();
                step(
                    &mut host,
                    b"ABCDE\x1b[?7lX",
                    (0, 4, false),
                    ["ABCDX", "     ", "     "],
                );
                assert!(!host.vt.protocol.modes().contains(&7));
                step(
                    &mut host,
                    b"\x1b[?7hY",
                    (0, 4, true),
                    ["ABCDY", "     ", "     "],
                );
                step(&mut host, b"W", (1, 1, false), ["ABCDY", "W    ", "     "]);

                let mut host = new_host();
                step(
                    &mut host,
                    b"TOP\x1b[2;3r\x1b[?6h\x1b[1;1HOLD\x1b[2;1H12345",
                    (2, 4, true),
                    ["TOP  ", "OLD  ", "12345"],
                );
                assert_eq!(
                    (
                        host.vt.screen.scroll_region_top,
                        host.vt.screen.scroll_region_bottom
                    ),
                    (1, 2)
                );
                assert!(host.vt.screen.origin_mode);
                step(&mut host, b"Z", (2, 1, false), ["TOP  ", "12345", "Z    "]);
            }
        }
    }
    impl EmberCsiHost for Host {
        fn track_alternate_scroll_changes(&self) -> bool {
            self.alternate_scroll_tracking
        }
        fn csi_state(&mut self) -> (&mut ScreenState, &mut ProtocolState, &mut u64) {
            (&mut self.vt.screen, &mut self.vt.protocol, &mut self.next)
        }
        fn csi_effect(&mut self, e: EmberCsiEffect<'_>) {
            if matches!(
                e,
                EmberCsiEffect::Transaction(crate::csi_transaction::CsiTransactionEffect::Mode(
                    crate::mode_mutation::NativeModeEffect::MouseReportingChanged
                ))
            ) {
                self.wheel_retires += 1;
            }
            if let EmberCsiEffect::Transaction(
                crate::csi_transaction::CsiTransactionEffect::Erase(
                    crate::display_erase::DisplayEraseStep::DirtyRows(ref rows),
                ),
            ) = e
            {
                self.dirty_rows.extend(rows.clone());
            }

            if let EmberCsiEffect::Transaction(
                crate::csi_transaction::CsiTransactionEffect::Erase(
                    crate::display_erase::DisplayEraseStep::Mutations(ref mutations),
                ),
            ) = e
            {
                for mutation in mutations {
                    let following = self
                        .vt
                        .screen
                        .grid
                        .get((mutation.row + 1).min(2), 1)
                        .character;
                    self.erased_rows.push((mutation.row, following));
                }
            }
            if matches!(e, EmberCsiEffect::Completed) {
                self.trace.push("csi-end".into());
            }
        }
        fn focused(&self) -> bool {
            false
        }
        fn allow_alt_archive(&self) -> bool {
            false
        }
        fn color_scheme_report(&self) -> u8 {
            1
        }
        fn graphic_width(ch: char) -> usize {
            unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
        }
        fn allocate_row_id(next: &mut u64) -> RawRowId {
            let id = RawRowId::new(*next);
            *next += 1;
            id
        }
    }
    impl FrostCsiHost for Host {
        fn csi_state(&mut self) -> (&mut ScreenState, &mut ProtocolState) {
            (&mut self.vt.screen, &mut self.vt.protocol)
        }
        fn csi_effect(&mut self, effect: FrostCsiEffect<'_>) {
            if matches!(
                effect,
                FrostCsiEffect::Mode(crate::mode_mutation::NativeModeEffect::MouseReportingChanged)
            ) {
                self.wheel_retires += 1;
            }
            if let FrostCsiEffect::Erase(crate::display_erase::DisplayEraseStep::DirtyRows(
                ref rows,
            )) = effect
            {
                self.dirty_rows.extend(rows.clone());
            }

            if let FrostCsiEffect::Erase(crate::display_erase::DisplayEraseStep::Mutations(
                ref mutations,
            )) = effect
            {
                for mutation in mutations {
                    let following = self
                        .vt
                        .screen
                        .grid
                        .get((mutation.row + 1).min(2), 1)
                        .character;
                    self.erased_rows.push((mutation.row, following));
                }
            }
            if let FrostCsiEffect::Reply(reply)
            | FrostCsiEffect::Local {
                effect: semantics::Effect::Reply(reply),
                ..
            } = effect
            {
                self.replies.extend(reply);
            }
        }
        fn allow_alt_archive(&self) -> bool {
            false
        }
        fn background_is_dark(&self) -> bool {
            true
        }
        fn graphic_width(ch: char) -> usize {
            unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
        }
    }
    #[test]
    fn native_rectangle_scanners_preserve_state_and_notify_before_next_row() {
        let packet = b"\x1b[1;2;2;4${";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                host.vt.screen.grid.fill_cells(crate::TerminalCell {
                    character: 'R',
                    foreground: crate::Color::Red,
                    ..crate::TerminalCell::default()
                });
                host.vt.screen.cursor_row = 2;
                host.vt.screen.cursor_col = 11;
                host.vt.screen.pending_wrap = true;
                host.vt.screen.grid.row_wrapped[0] = true;
                host.vt.screen.grid.get_mut(0, 2).flags.set_protected(true);
                let ids: Vec<_> = (0..3).map(|r| host.vt.screen.grid.row_id(r)).collect();
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.vt.screen.grid.get(0, 1).character, ' ');
                assert_eq!(host.vt.screen.grid.get(0, 2).character, 'R');
                assert_eq!(host.vt.screen.grid.get(1, 2).character, ' ');
                assert_eq!(host.vt.screen.grid.get(1, 2).foreground, crate::Color::Red);
                assert!(host
                    .erased_rows
                    .iter()
                    .all(|&(_, following)| following == 'R'));
                assert_eq!(
                    host.erased_rows.iter().map(|&(r, _)| r).collect::<Vec<_>>(),
                    vec![0, 0, 1]
                );
                let before: Vec<_> = (0..3)
                    .flat_map(|r| (0..12).map(move |c| (r, c)))
                    .map(|(r, c)| *host.vt.screen.grid.get(r, c))
                    .collect();
                feed(
                    &mut host,
                    b"\x1b[?1;1;3;12$z\x1b[1:2;1;3;12$z\x1b[1;1;3;12;1$z\x1b[1;1;3;12 $z",
                    None,
                );
                let after: Vec<_> = (0..3)
                    .flat_map(|r| (0..12).map(move |c| (r, c)))
                    .map(|(r, c)| *host.vt.screen.grid.get(r, c))
                    .collect();
                assert_eq!(before, after);
                feed(&mut host, b"\x1b[1;2;1;4$z", None);
                assert_eq!(
                    *host.vt.screen.grid.get(0, 2),
                    crate::TerminalCell::default()
                );
                assert_eq!(
                    (
                        host.vt.screen.cursor_row,
                        host.vt.screen.cursor_col,
                        host.vt.screen.pending_wrap
                    ),
                    (2, 11, true)
                );
                assert!(host.vt.screen.grid.row_wrapped[0]);
                assert_eq!(
                    (0..3)
                        .map(|r| host.vt.screen.grid.row_id(r))
                        .collect::<Vec<_>>(),
                    ids
                );
            }
        }
    }

    #[test]
    fn native_fill_scanners_translate_gl_apply_rendition_and_notify_in_order() {
        let packet = b"\x1b(0\x1b[1;31;44m\x1b[1\"q\x1b[113;1;2;2;4$x";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                host.vt.screen.grid.fill_cells(crate::TerminalCell {
                    character: 'R',
                    ..crate::TerminalCell::default()
                });
                host.vt.screen.cursor_row = 2;
                host.vt.screen.cursor_col = 11;
                host.vt.screen.pending_wrap = true;
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                for row in 0..2 {
                    for col in 1..4 {
                        let cell = host.vt.screen.grid.get(row, col);
                        assert_eq!(cell.character, '─');
                        assert_eq!(
                            (cell.foreground, cell.background),
                            (crate::Color::Red, crate::Color::Blue)
                        );
                        assert!(cell.flags.bold() && cell.flags.protected());
                        assert!(cell.hyperlink_id.is_none());
                    }
                }
                assert_eq!(host.erased_rows, vec![(0, 'R'), (1, 'R')]);
                assert_eq!(
                    (
                        host.vt.screen.cursor_row,
                        host.vt.screen.cursor_col,
                        host.vt.screen.pending_wrap
                    ),
                    (2, 11, true)
                );
                let before: Vec<_> = (0..3)
                    .flat_map(|r| (0..12).map(move |c| (r, c)))
                    .map(|(r, c)| *host.vt.screen.grid.get(r, c))
                    .collect();
                feed(&mut host,b"\x1b[65:1;1;1;3;12$x\x1b[?65;1;1;3;12$x\x1b[65;1;1;3;12;1$x\x1b[65;1;1;3;12 $x",None);
                let after: Vec<_> = (0..3)
                    .flat_map(|r| (0..12).map(move |c| (r, c)))
                    .map(|(r, c)| *host.vt.screen.grid.get(r, c))
                    .collect();
                assert_eq!(before, after);
                feed(&mut host, b"\x1b[2\"q\x1b[65;1;2;1;2$x", None);
                assert_eq!(host.vt.screen.grid.get(0, 1).character, 'A');
                assert!(!host.vt.screen.grid.get(0, 1).flags.protected());
            }
        }
    }

    #[test]
    fn native_copy_scanners_overlap_bottom_up_and_reject_malformed_namespaces() {
        let packet = b"\x1b[1;1;2;4;7;2;2;9$v";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                for row in 0..3 {
                    for col in 0..12 {
                        *host.vt.screen.grid.get_mut(row, col) = crate::TerminalCell {
                            character: char::from(b'A' + row as u8),
                            foreground: crate::Color::Red,
                            ..crate::TerminalCell::default()
                        };
                    }
                }
                host.vt.screen.cursor_col = 11;
                host.vt.screen.pending_wrap = true;
                host.vt.screen.grid.row_wrapped[1] = true;
                let ids: Vec<_> = (0..3).map(|r| host.vt.screen.grid.row_id(r)).collect();
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                for col in 1..5 {
                    assert_eq!(host.vt.screen.grid.get(1, col).character, 'A');
                    assert_eq!(host.vt.screen.grid.get(2, col).character, 'B');
                    assert_eq!(
                        host.vt.screen.grid.get(2, col).foreground,
                        crate::Color::Red
                    );
                }
                assert_eq!(host.vt.screen.grid.get(1, 0).character, 'B');
                assert_eq!(host.vt.screen.grid.get(2, 5).character, 'C');
                assert_eq!(host.erased_rows, vec![(2, 'B'), (1, 'B')]);
                assert_eq!(
                    (
                        host.vt.screen.cursor_row,
                        host.vt.screen.cursor_col,
                        host.vt.screen.pending_wrap
                    ),
                    (0, 11, true)
                );
                assert!(host.vt.screen.grid.row_wrapped[1]);
                assert_eq!(
                    (0..3)
                        .map(|r| host.vt.screen.grid.row_id(r))
                        .collect::<Vec<_>>(),
                    ids
                );
                let before: Vec<_> = (0..3)
                    .flat_map(|r| (0..12).map(move |c| (r, c)))
                    .map(|(r, c)| *host.vt.screen.grid.get(r, c))
                    .collect();
                feed(&mut host,b"\x1b[1:2;1;2;4;1;1;1;1$v\x1b[?1;1;2;4;1;1;1;1$v\x1b[1;1;2;4;1;1;1;1;1$v\x1b[1;1;2;4;1;1;1;1 $v",None);
                let after: Vec<_> = (0..3)
                    .flat_map(|r| (0..12).map(move |c| (r, c)))
                    .map(|(r, c)| *host.vt.screen.grid.get(r, c))
                    .collect();
                assert_eq!(before, after);
                assert_eq!(host.erased_rows.len(), 2);
            }
        }
    }

    #[test]
    fn native_area_sgr_queries_reply_across_all_partitions_without_state_changes() {
        let packet = b"\x1b[1;1;2;4#|";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                let mut flags = crate::StyleFlags::default();
                flags.set_bold(true);
                host.vt.screen.grid.fill_cells(crate::TerminalCell {
                    character: 'X',
                    foreground: crate::Color::Red,
                    flags,
                    ..crate::TerminalCell::default()
                });
                host.vt.screen.grid.get_mut(0, 0).flags.set_italic(true);
                host.vt.screen.cursor_row = 2;
                host.vt.screen.cursor_col = 11;
                host.vt.screen.pending_wrap = true;
                host.vt.screen.grid.row_wrapped[0] = true;
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.replies, b"\x1b[0;1;31m");
                host.replies.clear();
                feed(
                    &mut host,
                    b"\x1b[1:2;1;2;4#|\x1b[?1;1;2;4#|\x1b[1;1;2;4;1#|\x1b[1;1;2;4 #|",
                    None,
                );
                assert!(host.replies.is_empty());
                assert!(host.erased_rows.is_empty());
                assert_eq!(
                    (
                        host.vt.screen.cursor_row,
                        host.vt.screen.cursor_col,
                        host.vt.screen.pending_wrap
                    ),
                    (2, 11, true)
                );
                assert!(host.vt.screen.grid.row_wrapped[0]);
                assert!(host.vt.screen.grid.get(0, 0).flags.italic());
                assert_eq!(host.vt.screen.grid.get(1, 3).character, 'X');
            }
        }
    }

    #[test]
    fn native_attribute_scanners_distinguish_explicit_spaces_and_dirty_only() {
        let packet = b"\x1b[1;1;1;3;1$r\x1b[2*x\x1b[1;2;2;3;4$r\x1b[1;2;1;2;1$t";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, b"A ", None);
                assert!(host.vt.screen.grid.cell_drawn(0, 1));
                assert!(!host.vt.screen.grid.cell_drawn(0, 2));
                host.vt.screen.cursor_row = 2;
                host.vt.screen.cursor_col = 11;
                host.vt.screen.pending_wrap = true;
                host.vt.screen.grid.row_wrapped[0] = true;
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert!(host.vt.protocol.rectangular_attribute_extent());
                assert_eq!(host.vt.screen.grid.get(0, 0).character, 'A');
                assert!(host.vt.screen.grid.get(0, 0).flags.bold());
                assert!(!host.vt.screen.grid.get(0, 1).flags.bold());
                assert!(!host.vt.screen.grid.get(0, 2).flags.bold());
                for row in 0..2 {
                    for col in 1..3 {
                        assert_eq!(host.vt.screen.grid.get(row, col).character, ' ');
                        assert_eq!(
                            host.vt.screen.grid.get(row, col).flags.underline(),
                            crate::UnderlineStyle::Single
                        );
                        assert!(host.vt.screen.grid.cell_drawn(row, col));
                    }
                }
                assert_eq!(host.dirty_rows, vec![0, 0, 1, 0]);
                assert!(host.erased_rows.is_empty());
                assert_eq!(
                    (
                        host.vt.screen.cursor_row,
                        host.vt.screen.cursor_col,
                        host.vt.screen.pending_wrap
                    ),
                    (2, 11, true)
                );
                assert!(host.vt.screen.grid.row_wrapped[0]);
                let dirty = host.dirty_rows.clone();
                feed(
                    &mut host,
                    b"\x1b[1:2;1;2;3;1$r\x1b[?1;1;2;3;1$r\x1b[1:2*x",
                    None,
                );
                assert_eq!(host.dirty_rows, dirty);
                assert!(host.vt.protocol.rectangular_attribute_extent());
            }
        }
    }

    #[test]
    fn native_profiles_reject_horizontal_margin_status_without_advertising_support() {
        let packet = b"\x1b[?69h\x1b[5;10s\x1bP$qs\x1b\\";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.replies, b"\x1bP0$r\x1b\\", "{profile:?} {split}");
                assert!(!host.vt.screen.horizontal_margin_mode());
            }
        }
    }

    #[test]
    fn native_screen_line_status_reads_the_live_screen_across_partitions() {
        let query = b"\x1bP$q*|\x1b\\";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=query.len() {
                let mut host = Host::new(profile);
                feed(&mut host, b"AB\x1b[2;3r\x1b[?6h", None);
                let (row, column) = (host.vt.screen.cursor_row, host.vt.screen.cursor_col);
                let dirty = host.dirty_rows.clone();
                feed(&mut host, &query[..split], None);
                feed(&mut host, &query[split..], None);
                assert_eq!(host.replies, b"\x1bP1$r3*|\x1b\\", "{profile:?} {split}");
                assert_eq!(
                    (host.vt.screen.cursor_row, host.vt.screen.cursor_col),
                    (row, column)
                );
                assert_eq!(host.dirty_rows, dirty);
                host.vt
                    .screen
                    .resize_geometry(7, 16, 0, RawRowId::allocate_process_unique);
                host.replies.clear();
                feed(&mut host, query, None);
                assert_eq!(host.replies, b"\x1bP1$r7*|\x1b\\", "{profile:?} {split}");
            }
        }
    }

    #[test]
    fn native_attribute_extent_queries_follow_the_live_owner_across_partitions() {
        let packet =
            b"\x1bP$q*x\x1b\\\x1b[2*x\x1bP$q*x\x1b\\\x1b[!p\x1bP$q*x\x1b\\\x1b[1*x\x1bP$q*x\x1b\\";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(
                    host.replies,
                    b"\x1bP1$r0*x\x1b\\\x1bP1$r2*x\x1b\\\x1bP1$r2*x\x1b\\\x1bP1$r1*x\x1b\\",
                    "{profile:?}, split {split}"
                );
                assert!(!host.vt.protocol.rectangular_attribute_extent());
            }
        }
    }

    #[test]
    fn native_tertiary_device_id_is_shared_across_scanners_and_partitions() {
        let packet = b"\x1b[=c\x1b[=0c\x1b[=000c\x1b[=1c\x1b[=0;0c\x1b[=0:0c\x1b[=0$c";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(
                    host.replies,
                    b"\x1bP!|00000000\x1b\\\x1bP!|00000000\x1b\\\x1bP!|00000000\x1b\\",
                    "{profile:?} split {split}"
                );
                assert_eq!(
                    (host.vt.screen.cursor_row, host.vt.screen.cursor_col),
                    (0, 0)
                );
            }
        }
    }

    #[test]
    fn native_unsupported_cursor_styles_preserve_shape_and_blink_at_every_split() {
        let packet = b"\x1b[5 q\x1b[260 q\x1b[8 q\x1b[65535 q\x1bP$q q\x1b\\";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.replies, b"\x1bP1$r5 q\x1b\\", "{profile:?} {split}");
                assert_eq!(host.vt.screen.cursor_shape, crate::CursorShape::Beam);
                assert!(host.vt.protocol.modes().contains(&12));
                feed(&mut host, b"\x1b[4 q", None);
                assert_eq!(host.vt.screen.cursor_shape, crate::CursorShape::Underline);
                assert!(!host.vt.protocol.modes().contains(&12));
            }
        }
    }

    #[test]
    fn native_printer_status_is_read_only_at_every_split() {
        for packet in [b"\x1b[?15n".as_slice(), b"\x1b[?0015n"] {
            for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
                let feed = match profile {
                    NativeProfile::Ember => VtState::feed_ember::<Host>,
                    NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
                };
                for split in 0..=packet.len() {
                    let mut host = Host::new(profile);
                    feed(&mut host, b"TEXT\x1b[2;3H\x1b[31;44m", None);
                    host.replies.clear();
                    let before: Vec<_> = (0..host.vt.screen.grid.rows())
                        .map(|row| host.vt.screen.grid[row].to_vec())
                        .collect();
                    feed(&mut host, &packet[..split], None);
                    feed(&mut host, &packet[split..], None);
                    assert_eq!(host.replies, b"\x1b[?13n", "{profile:?} {split}");
                    for (row, cells) in before.iter().enumerate() {
                        assert_eq!(&host.vt.screen.grid[row], cells.as_slice());
                    }
                    assert_eq!(
                        (host.vt.screen.cursor_row, host.vt.screen.cursor_col),
                        (1, 2)
                    );
                    assert_eq!(host.vt.screen.current_fg, crate::Color::Red);
                    assert_eq!(host.vt.screen.current_bg, crate::Color::Blue);
                }
            }
        }
    }

    #[test]
    fn native_dec_status_reports_are_independent_of_mouse_modes_at_every_split() {
        let packet = concat!(
            "\x1b[?1000;1006h\x1b[?55n\x1b[?56n\x1b[?62n\x1b[?0062n\x1b[?0075n\x1b[?85n",
            "\x1b[62n\x1b[>62n\x1b[=62n\x1b[?62$n\x1b[?62:0n\x1b[?62;0n",
            "\x1b[?75:0n\x1b[?85;0n"
        )
        .as_bytes();
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, b"TEXT\x1b[2;3H", None);
                host.replies.clear();
                let before: Vec<_> = (0..host.vt.screen.grid.rows())
                    .map(|row| host.vt.screen.grid[row].to_vec())
                    .collect();
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(
                    host.replies, b"\x1b[?53n\x1b[?57;0n\x1b[0*{\x1b[0*{\x1b[?70n\x1b[?83n",
                    "{profile:?} {split}"
                );
                for (row, cells) in before.iter().enumerate() {
                    assert_eq!(&host.vt.screen.grid[row], cells.as_slice());
                }
                assert_eq!(
                    (host.vt.screen.cursor_row, host.vt.screen.cursor_col),
                    (1, 2)
                );
                assert!(host.vt.protocol.modes().contains(&1000));
                assert!(host.vt.protocol.modes().contains(&1006));
            }
        }
    }

    #[test]
    fn native_legacy_profiles_keep_their_cursor_save_with_mode_69_unrecognized() {
        let packet = b"\x1b[2;3H\x1b[?69h\x1b[?69$p\x1b[s\x1b[1;1H\x1b[u";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.replies, b"\x1b[?69;0$y");
                assert!(!host.vt.screen.horizontal_margin_mode());
                assert_eq!(
                    (host.vt.screen.cursor_row, host.vt.screen.cursor_col),
                    (1, 2)
                );
            }
        }
    }

    #[test]
    fn native_forward_cursor_aliases_preserve_grid_and_report_at_every_partition() {
        let packet =
            b"\x1b[3;4H\x1b[2a\x1b[6n\x1b[1e\x1b[6n\x1b[0a\x1b[0e\x1b[6n\x1b[a\x1b[e\x1b[6n";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                host.vt.screen = ScreenState::new(6, 12);
                host.vt.screen.grid[0][0].character = '界';
                let before = host.vt.screen.grid.to_vec();
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(
                    host.replies, b"\x1b[3;6R\x1b[4;6R\x1b[5;7R\x1b[6;8R",
                    "{profile:?} {split}"
                );
                assert_eq!(host.vt.screen.grid.to_vec(), before);
                assert_eq!(
                    (host.vt.screen.cursor_row, host.vt.screen.cursor_col),
                    (5, 7)
                );
                assert!(!host.vt.screen.pending_wrap);
            }
        }
    }

    #[test]
    fn native_cursor_presentation_scanners_restore_and_report_across_all_partitions() {
        let packet = b"\x1bP1$t2;5;1;O;A;I;1;2;@;B0BB\x1b\\\x1b[1$w";
        let expected = b"\x1bP1$u2;5;1;O;A;I;1;2;@;B0BB\x1b\\";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                host.vt.screen.current_fg = crate::Color::Red;
                host.vt.screen.scroll_region_top = 1;
                let ids: Vec<_> = (0..3).map(|r| host.vt.screen.grid.row_id(r)).collect();
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.replies, expected);
                assert_eq!(
                    (
                        host.vt.screen.cursor_row,
                        host.vt.screen.cursor_col,
                        host.vt.screen.origin_mode,
                        host.vt.screen.pending_wrap
                    ),
                    (1, 4, true, true)
                );
                assert!(
                    host.vt.screen.current_flags.bold()
                        && host.vt.screen.current_flags.blink()
                        && host.vt.screen.current_flags.inverse()
                        && host.vt.screen.current_flags.protected()
                );
                assert_eq!(
                    host.vt.screen.current_flags.underline(),
                    crate::UnderlineStyle::Single
                );
                assert!(host.vt.screen.invoked_g1());
                assert_eq!(host.vt.screen.translate_char('q'), '─');
                assert_eq!(host.vt.screen.current_fg, crate::Color::Red);
                host.replies.clear();
                feed(
                    &mut host,
                    b"\x1bP1$t1;1;1;@;@;@;0;2;@;B0BZ\x1b\\\x1b[1$w",
                    None,
                );
                assert_eq!(host.replies, expected); // Late invalid designation is atomic.
                assert!(host.erased_rows.is_empty() && host.dirty_rows.is_empty());
                assert_eq!(
                    (0..3)
                        .map(|r| host.vt.screen.grid.row_id(r))
                        .collect::<Vec<_>>(),
                    ids
                );
            }
        }
    }

    #[test]
    fn native_scroll_down_alias_reuses_margin_transaction_at_every_split() {
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for parameter in ["", "0", "1", "2", "65535"] {
                let query = format!("\x1b[{parameter}^");
                for split in 0..=query.len() {
                    let mut host = Host::new(profile);
                    host.vt.screen = ScreenState::new(4, 8);
                    feed(&mut host, b"\x1b[1;1HAAAA\x1b[2;1HBBBB\x1b[3;1HCCCC\x1b[4;1HDDDD\x1b[2;3r\x1b[3;2H\x1b[1;31;44m", None);
                    feed(&mut host, &query.as_bytes()[..split], None);
                    feed(&mut host, &query.as_bytes()[split..], None);
                    let text: Vec<String> = (0..4)
                        .map(|row| {
                            (0..8)
                                .map(|col| host.vt.screen.grid.get(row, col).character)
                                .collect()
                        })
                        .collect();
                    let single = matches!(parameter, "" | "0" | "1");
                    assert_eq!(
                        text,
                        [
                            "AAAA    ",
                            "        ",
                            if single { "BBBB    " } else { "        " },
                            "DDDD    "
                        ],
                        "{profile:?} {parameter:?} {split}"
                    );
                    assert_eq!(
                        (host.vt.screen.cursor_row, host.vt.screen.cursor_col),
                        (2, 1)
                    );
                    let blank = host.vt.screen.grid.get(1, 0);
                    assert_eq!(
                        (blank.foreground, blank.background),
                        (crate::Color::Default, crate::Color::Blue)
                    );
                    assert_eq!(blank.flags, crate::StyleFlags::default());
                }
            }
        }
    }

    #[test]
    fn native_decid_matches_primary_da_at_every_partition_without_mutating_screen() {
        let packet = b"\x1bZ\x1b[c";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, b"\x1b[31;44mSTATE\x1b[2;3H", None);
                let before: Vec<_> = (0..host.vt.screen.grid.rows())
                    .map(|row| host.vt.screen.grid[row].to_vec())
                    .collect();
                let cursor = (host.vt.screen.cursor_row, host.vt.screen.cursor_col);
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(
                    host.replies, b"\x1b[?65;1;9c\x1b[?65;1;9c",
                    "{profile:?} split {split}"
                );
                for (row, expected) in before.iter().enumerate() {
                    assert_eq!(&host.vt.screen.grid[row], expected.as_slice());
                }
                assert_eq!(
                    (host.vt.screen.cursor_row, host.vt.screen.cursor_col),
                    cursor
                );
            }
            for malformed in [b"\x1b Z".as_slice(), b"\x1b$Z", b"\x1b#Z"] {
                let mut host = Host::new(profile);
                feed(&mut host, malformed, None);
                assert!(host.replies.is_empty(), "{profile:?} {malformed:?}");
            }
        }
    }

    #[test]
    fn native_uk_nrcs_modes_and_banks_follow_negotiation_at_every_split() {
        let packet = b"\x1b(A#\x1b[?42h#\x1b[?42s\x1b[?42l#\x1b[?42r#\x1b)A\x0e#\x0f\x1b(B\x1b*A\x1bN##\x1b+A\x1bO##\x1b[?42$p";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                let text: String = (0..9)
                    .map(|column| host.vt.screen.grid.get(0, column).character)
                    .collect();
                assert_eq!(text, "#£#£££#£#", "{profile:?} split {split}");
                assert_eq!(host.replies, b"\x1b[?42;1$y", "{profile:?} split {split}");
                assert_eq!(host.vt.screen.cursor_col, 9);
                assert!(!host.vt.screen.single_shift_pending());
            }
        }
    }

    #[test]
    fn native_four_bank_single_shifts_preserve_reports_then_consume_one_gl_byte() {
        let packet = b"\x1b*0\x1b+0\x1bN\x1b[1$wqq\x1bO\x1b[1$wqq\x1bnq\x1boq\x0fq";
        let expected = b"\x1bP1$u1;1;1;@;@;B;0;2;@;BB00\x1b\\\x1bP1$u1;3;1;@;@;D;0;2;@;BB00\x1b\\";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.replies, expected, "profile={profile:?} split={split}");
                let text: String = (0..7)
                    .map(|c| host.vt.screen.grid.get(0, c).character)
                    .collect();
                assert_eq!(text, "─q─q──q", "profile={profile:?} split={split}");
                assert!(!host.vt.screen.single_shift_pending());
                assert_eq!(host.vt.screen.invoked_charset_bank(), 0);
                assert_eq!(host.vt.screen.cursor_col, 7);
                assert_eq!(
                    host.vt.screen.charset_bank(2),
                    crate::screen::Charset::DecSpecialGraphics
                );
                assert_eq!(
                    host.vt.screen.charset_bank(3),
                    crate::screen::Charset::DecSpecialGraphics
                );
            }
        }
    }

    #[test]
    fn native_all_termcap_key_aliases_match_independent_common_wire_table() {
        let keys = [
            ("ku", "kcuu1", "\x1b[A", "\x1bOA"),
            ("kd", "kcud1", "\x1b[B", "\x1bOB"),
            ("kr", "kcuf1", "\x1b[C", "\x1bOC"),
            ("kl", "kcub1", "\x1b[D", "\x1bOD"),
            ("kh", "khome", "\x1b[H", "\x1bOH"),
            ("@7", "kend", "\x1b[F", "\x1bOF"),
            ("kI", "kich1", "\x1b[2~", "\x1b[2~"),
            ("kD", "kdch1", "\x1b[3~", "\x1b[3~"),
            ("kP", "kpp", "\x1b[5~", "\x1b[5~"),
            ("kN", "knp", "\x1b[6~", "\x1b[6~"),
            ("k1", "kf1", "\x1bOP", "\x1bOP"),
            ("k2", "kf2", "\x1bOQ", "\x1bOQ"),
            ("k3", "kf3", "\x1bOR", "\x1bOR"),
            ("k4", "kf4", "\x1bOS", "\x1bOS"),
            ("k5", "kf5", "\x1b[15~", "\x1b[15~"),
            ("k6", "kf6", "\x1b[17~", "\x1b[17~"),
            ("k7", "kf7", "\x1b[18~", "\x1b[18~"),
            ("k8", "kf8", "\x1b[19~", "\x1b[19~"),
            ("k9", "kf9", "\x1b[20~", "\x1b[20~"),
            ("k;", "kf10", "\x1b[21~", "\x1b[21~"),
            ("F1", "kf11", "\x1b[23~", "\x1b[23~"),
            ("F2", "kf12", "\x1b[24~", "\x1b[24~"),
        ];
        let hex = |bytes: &[u8]| {
            bytes
                .iter()
                .map(|byte| format!("{byte:02X}"))
                .collect::<String>()
        };
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for application in [false, true] {
                let mut host = Host::new(profile);
                if application {
                    feed(&mut host, b"\x1b[?1h", None);
                }
                feed(&mut host, b"\x1b[>4;2m\x1b[>4;1f\x1b[?66h", None);
                for (short, long, normal, app) in keys {
                    for name in [short, long] {
                        let name = hex(name.as_bytes());
                        let request = format!("\x1bP+q{name}\x1b\\");
                        let expected = format!(
                            "\x1bP1+r{name}={}\x1b\\",
                            hex(if application { app } else { normal }.as_bytes())
                        );
                        feed(&mut host, request.as_bytes(), None);
                        assert_eq!(
                            host.replies,
                            expected.as_bytes(),
                            "{profile:?} app={application} name={name}"
                        );
                        host.replies.clear();
                    }
                }
                assert_eq!(host.vt.protocol.modes().contains(&1), application);
            }
        }
    }

    #[test]
    fn native_column_index_edges_are_ordered_across_every_split() {
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for backward in [false, true] {
                let packet = if backward { b"\x1b6" } else { b"\x1b9" };
                for split in 0..=packet.len() {
                    let mut host = Host::new(profile);
                    for r in 0..3 {
                        for c in 0..12 {
                            host.vt.screen.grid.get_mut(r, c).character =
                                char::from(b'A' + r as u8);
                        }
                    }
                    host.vt.screen.cursor_col = if backward { 0 } else { 11 };
                    host.vt.screen.pending_wrap = true;
                    host.vt.screen.current_fg = crate::Color::Red;
                    host.vt.screen.current_bg = crate::Color::Blue;
                    feed(&mut host, &packet[..split], None);
                    feed(&mut host, &packet[split..], None);
                    assert_eq!(
                        host.erased_rows.iter().map(|x| x.0).collect::<Vec<_>>(),
                        vec![0, 1, 2]
                    );
                    // First callback sees the following row before its mutation.
                    assert_eq!(host.erased_rows[0].1, 'B');
                    assert!(host.vt.screen.pending_wrap);
                    assert_eq!(host.vt.screen.cursor_col, if backward { 0 } else { 11 });
                    for r in 0..3 {
                        let cell = host.vt.screen.grid.get(r, if backward { 0 } else { 11 });
                        assert_eq!(cell.character, ' ');
                        assert_eq!(
                            (cell.foreground, cell.background),
                            (crate::Color::Red, crate::Color::Blue)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn native_rendition_stack_selection_at_every_split() {
        let packet = b"\x1b[1;31;44m\x1b[#{\x1b[0;32m\x1b[1:2#{\x1b[?#{\x1b[1#}\x1b[#}\x1b[30#{\x1b[33;42m\x1b[#}";
        let alias_packet = packet
            .iter()
            .map(|&b| match b {
                b'{' => b'p',
                b'}' => b'q',
                b => b,
            })
            .collect::<Vec<_>>();
        for packet in [packet.as_slice(), alias_packet.as_slice()] {
            for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
                let feed = match profile {
                    NativeProfile::Ember => VtState::feed_ember::<Host>,
                    NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
                };
                for split in 0..=packet.len() {
                    let mut host = Host::new(profile);
                    host.vt.screen.cursor_col = 11;
                    host.vt.screen.pending_wrap = true;
                    feed(&mut host, &packet[..split], None);
                    feed(&mut host, &packet[split..], None);
                    let screen = &host.vt.screen;
                    assert_eq!(
                        screen.current_fg,
                        crate::grid::Color::Red,
                        "{profile:?} split={split}"
                    );
                    assert_eq!(screen.current_bg, crate::grid::Color::Green);
                    assert!(screen.current_flags.bold());
                    assert_eq!(screen.cursor_col, 11);
                    assert!(screen.pending_wrap);
                    assert!(host.erased_rows.is_empty() && host.dirty_rows.is_empty());
                }
            }
        }
    }

    #[test]
    fn native_termcap_key_queries_follow_mode_transitions_at_every_split() {
        let packet =
            b"\x1bP+q6B63757531\x1b\\\x1b[?1h\x1bP+q6B75;6B6631\x1b\\\x1b[?1l\x1bP+q6B75\x1b\\";
        let expected=b"\x1bP1+r6B63757531=1B5B41\x1b\\\x1bP1+r6B75=1B4F41;6B6631=1B4F50\x1b\\\x1bP1+r6B75=1B5B41\x1b\\";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                host.vt.screen.cursor_col = 11;
                host.vt.screen.pending_wrap = true;
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.replies, expected, "{profile:?} split={split}");
                assert!(!host.vt.protocol.modes().contains(&1));
                assert_eq!(host.vt.screen.cursor_col, 11);
                assert!(host.vt.screen.pending_wrap);
                assert!(host.erased_rows.is_empty() && host.dirty_rows.is_empty());
            }
        }
    }

    #[test]
    fn native_termcap_color_queries_keep_reply_order_and_the_live_cursor() {
        let packet = concat!(
            "\x1bP+q436f;524742\x1b\\",
            "\x1bP+q544E;436F\x1b\\",
            "\x1bP+q436f\x18",
            "\x1bP+q524742\x1b\\"
        )
        .as_bytes();
        let replies = b"\x1bP1+r436f=323536;524742=38\x1b\\\x1bP0+r\x1b\\\x1bP1+r524742=38\x1b\\";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, b"\x1b[2;3HX", None);
                host.vt.screen.pending_wrap = true;
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.replies, replies, "{profile:?} split={split}");
                let screen = &host.vt.screen;
                assert_eq!((screen.cursor_row, screen.cursor_col), (1, 3));
                assert!(screen.pending_wrap);
                assert_eq!(screen.grid.get(1, 2).character, 'X');
            }
        }
    }

    #[test]
    fn native_selective_erase_line_and_display_keep_protected_cells() {
        let scenarios: &[(&[u8], [&str; 3])] = &[
            (b"\x1b[?K", ["ABCDE", "AB D ", "ABCDE"]),
            (b"\x1b[?1K", ["ABCDE", " B DE", "ABCDE"]),
            (b"\x1b[?2K", ["ABCDE", " B D ", "ABCDE"]),
            (b"\x1b[?J", ["ABCDE", "AB D ", " B D "]),
            (b"\x1b[?1J", [" B D ", " B DE", "ABCDE"]),
            (b"\x1b[?2J", [" B D ", " B D ", " B D "]),
        ];
        let line = b"A\x1b[1\"qB\x1b[0\"qC\x1b[1\"qD\x1b[0\"qE";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for &(packet, expected) in scenarios {
                for split in 0..=packet.len() {
                    let mut host = Host::new(profile);
                    for position in [b"\x1b[1;1H", b"\x1b[2;1H", b"\x1b[3;1H"] {
                        feed(&mut host, position, None);
                        feed(&mut host, line, None);
                    }
                    feed(&mut host, b"\x1b[2;3H", None);
                    let ids: Vec<_> = (0..3).map(|row| host.vt.screen.grid.row_id(row)).collect();
                    feed(&mut host, &packet[..split], None);
                    feed(&mut host, &packet[split..], None);
                    let screen = &host.vt.screen;
                    assert_eq!((screen.cursor_row, screen.cursor_col), (1, 2));
                    for (row, (expected, id)) in expected.into_iter().zip(ids).enumerate() {
                        let text: String = (0..5)
                            .map(|col| screen.grid.get(row, col).character)
                            .collect();
                        assert_eq!(text, expected, "{profile:?} {packet:?} split={split}");
                        assert!(screen.grid.get(row, 1).flags.protected());
                        assert!(screen.grid.get(row, 3).flags.protected());
                        assert_eq!(screen.grid.row_id(row), id);
                    }
                }
            }
        }
    }

    #[test]
    fn native_iso_latin1_sizes_and_fills_survive_every_input_partition() {
        let packet = concat!(
            "\x1b-A\x1b.A\x1b/A\x1bn\x1b}\x1bOqñ",
            "\x1b[241;2;1;2;1$x\x1b[1$w",
            "\x1b*0\x1b[241;2;2;2;2$x\x1b[1$w",
            "\x1bP1$t1;3;1;@;@;@;2;2;N;BAAA\x1b\\",
            "\x1b[255;2;3;2;3$x\x1b[1$w",
        )
        .as_bytes();
        let expected = concat!(
            "\x1bP1$u1;3;1;@;@;@;2;2;N;BAAA\x1b\\",
            "\x1bP1$u1;3;1;@;@;@;2;2;J;BA0A\x1b\\",
            "\x1bP1$u1;3;1;@;@;@;2;2;N;BAAA\x1b\\",
        )
        .as_bytes();
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.replies, expected, "profile={profile:?} split={split}");
                let text = |row, cols| {
                    (0..cols)
                        .map(|col| host.vt.screen.grid.get(row, col).character)
                        .collect::<String>()
                };
                assert_eq!(text(0, 2), "qñ", "profile={profile:?} split={split}");
                assert_eq!(text(1, 3), "ñ─ÿ", "profile={profile:?} split={split}");
            }
        }
    }

    #[test]
    fn native_unsaved_cursor_restore_recovers_defaults_through_all_routes() {
        let setup=b"\x1b[2;3r\x1b[?6h\x1b[31;44;1;3;4m\x1b[1\"q\x1b(0\x1b)0\x1b*0\x1b+0\x1bo\x1b|\x1bN\x1bH\x1b[?7l";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for restore in [b"\x1b8".as_slice(), b"\x1b[u", b"\x1b[?1048l"] {
                for split in 0..=restore.len() {
                    let mut host = Host::new(profile);
                    feed(&mut host, setup, None);
                    let cells = host.vt.screen.grid.to_vec();
                    let tabs = host.vt.screen.tab_stops.clone();
                    feed(&mut host, &restore[..split], None);
                    feed(&mut host, &restore[split..], None);
                    feed(&mut host, b"\x1b[1$w", None);
                    assert_eq!(
                        host.replies, b"\x1bP1$u1;1;1;@;@;@;0;2;@;BBBB\x1b\\",
                        "{profile:?} {restore:?} split={split}"
                    );
                    assert_eq!(host.vt.screen.grid.to_vec(), cells);
                    assert_eq!(host.vt.screen.tab_stops, tabs);
                    assert_eq!(
                        (
                            host.vt.screen.scroll_region_top,
                            host.vt.screen.scroll_region_bottom
                        ),
                        (1, 2)
                    );
                    assert!(!host.vt.protocol.modes().contains(&7));
                    assert_eq!(
                        (
                            host.vt.screen.current_fg,
                            host.vt.screen.current_bg,
                            host.vt.screen.current_flags
                        ),
                        (
                            crate::Color::Default,
                            crate::Color::Default,
                            crate::StyleFlags::default()
                        )
                    );
                    feed(&mut host, b"q", None);
                    assert_eq!(host.vt.screen.grid.get(0, 0).character, 'q');
                }
            }
        }
    }

    #[test]
    fn native_column_edit_runs_from_top_to_bottom_through_all_scanner_splits() {
        let packet = b"\x1b[2'}\x1b[1'~";
        let original = ["ABCDEFGHIJKL", "abcdefghijkl", "012345678901"];
        let expected = ["ABCDEFGHIJKL", "ab cdefghij ", "01 23456789 "];
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                for (row, line) in original.into_iter().enumerate() {
                    for (column, character) in line.chars().enumerate() {
                        host.vt.screen.grid.get_mut(row, column).character = character;
                    }
                }
                feed(&mut host, b"\x1b[2;3r\x1b[2;3H", None);
                host.vt.screen.pending_wrap = true;
                host.vt.screen.grid.row_wrapped.fill(true);
                let ids: Vec<_> = (0..3).map(|row| host.vt.screen.grid.row_id(row)).collect();
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);

                let screen = &host.vt.screen;
                assert_eq!((screen.cursor_row, screen.cursor_col), (1, 2));
                assert!(screen.pending_wrap);
                assert_eq!(screen.grid.row_wrapped, [true, false, false]);
                for (row, (line, id)) in expected.into_iter().zip(ids).enumerate() {
                    let text: String = (0..12)
                        .map(|col| screen.grid.get(row, col).character)
                        .collect();
                    assert_eq!(text, line, "{profile:?} split={split} row={row}");
                    assert_eq!(screen.grid.row_id(row), id);
                }
                let effects: Vec<_> = host.erased_rows.iter().map(|(row, _)| *row).collect();
                assert_eq!(effects, [1, 2, 1, 2]);
                feed(&mut host, b"\x1b[0:2'}\x1b[1;2'~\x1b[?1'}\x1b[1 ~", None);
                assert_eq!(host.erased_rows.len(), 4, "{profile:?}");
            }
        }
    }

    #[test]
    fn native_reverse_wrap_uses_actual_soft_wrap_bs_and_cub_across_all_splits() {
        for backward in [b"\x08".as_slice(), b"\x1b[D"] {
            let packet = [
                b"\x1b[?7h\x1b[?45habcdefghijklZ\x1b[2;1H".as_slice(),
                backward,
                b"\x1b[?45$p\x1b[6n",
            ]
            .concat();
            for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
                let feed = match profile {
                    NativeProfile::Ember => VtState::feed_ember::<Host>,
                    NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
                };
                for split in 0..=packet.len() {
                    let mut host = Host::new(profile);
                    host.apply_wrap = true;
                    feed(&mut host, &packet[..split], None);
                    feed(&mut host, &packet[split..], None);
                    assert_eq!(
                        host.replies, b"\x1b[?45;1$y\x1b[1;12R",
                        "{profile:?} {backward:?} split={split}"
                    );
                    assert_eq!(
                        (
                            host.vt.screen.cursor_row,
                            host.vt.screen.cursor_col,
                            host.vt.screen.pending_wrap
                        ),
                        (0, 11, false)
                    );
                    assert!(host.vt.screen.grid.row_wrapped[0]);
                    assert_eq!(host.vt.screen.grid.get(1, 0).character, 'Z');
                    host.replies.clear();
                    feed(
                        &mut host,
                        b"\x1b[?45s\x1b[!p\x1b[?45$p\x1b[?45r\x1b[?45$p",
                        None,
                    );
                    assert_eq!(host.replies, b"\x1b[?45;2$y\x1b[?45;1$y");
                }
            }
        }
    }

    #[test]
    fn native_horizontal_scroll_is_full_region_and_malformed_forms_never_fall_back_to_ich() {
        for (packet, insert) in [
            (b"\x1b[2 @".as_slice(), false),
            (b"\x1b[2 A".as_slice(), true),
        ] {
            for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
                let feed = match profile {
                    NativeProfile::Ember => VtState::feed_ember::<Host>,
                    NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
                };
                for split in 0..=packet.len() {
                    let mut host = Host::new(profile);
                    for row in 0..3 {
                        for col in 0..12 {
                            host.vt.screen.grid.get_mut(row, col).character =
                                char::from(b'A' + row as u8);
                        }
                        host.vt.screen.grid.row_wrapped[row] = true;
                    }
                    host.vt.screen.cursor_row = 1;
                    host.vt.screen.cursor_col = 5;
                    host.vt.screen.pending_wrap = true;
                    host.vt.screen.scroll_region_top = 1;
                    host.vt.screen.scroll_region_bottom = 2;
                    host.vt.screen.current_bg = crate::Color::Blue;
                    feed(&mut host, &packet[..split], None);
                    feed(&mut host, &packet[split..], None);
                    for row in 1..3 {
                        for col in 0..12 {
                            let blank = if insert { col < 2 } else { col >= 10 };
                            let cell = host.vt.screen.grid.get(row, col);
                            assert_eq!(
                                cell.character,
                                if blank {
                                    ' '
                                } else {
                                    char::from(b'A' + row as u8)
                                }
                            );
                            if blank {
                                assert_eq!(cell.background, crate::Color::Blue);
                            }
                        }
                    }
                    assert_eq!(host.vt.screen.grid.get(0, 0).character, 'A');
                    assert_eq!(host.vt.screen.grid.row_wrapped, [true, insert, insert]);
                    assert_eq!(
                        (
                            host.vt.screen.cursor_row,
                            host.vt.screen.cursor_col,
                            host.vt.screen.pending_wrap
                        ),
                        (1, 5, true)
                    );
                    assert_eq!(
                        host.erased_rows
                            .iter()
                            .map(|&(row, _)| row)
                            .collect::<Vec<_>>(),
                        [1, 2]
                    );
                    let before = host.vt.screen.grid.to_vec();
                    feed(
                        &mut host,
                        b"\x1b[2:1 @\x1b[?2 @\x1b[2;1 @\x1b[2:1 A\x1b[?2 A\x1b[2;1 A\x1b[2  @\x1b[2 $@\x1b[2  A\x1b[?2  @",
                        None,
                    );
                    assert_eq!(
                        host.vt.screen.grid.to_vec(),
                        before,
                        "{profile:?} malformed"
                    );
                    // Plain ICH retains its one-row, current-column meaning.
                    feed(&mut host, b"\x1b[@", None);
                    assert_eq!(host.vt.screen.grid.get(1, 5).character, ' ');
                    assert_eq!(host.vt.screen.grid[2], before[2]);
                    feed(&mut host, b"\x1b[A", None);
                    assert_eq!(host.vt.screen.cursor_row, 1); // CUU stops at scroll-region top.
                }
            }
        }
    }

    #[test]
    fn frost_alternate_scroll_mode_query_save_restore_and_soft_reset_cross_all_splits() {
        let packet=b"\x1b[?1007$p\x1b[?1007h\x1b[?1007$p\x1b[?1007s\x1b[?1007l\x1b[?1007$p\x1b[?1007r\x1b[?1007$p\x1b[!p\x1b[?1007$p\x1b[?1007r\x1b[?1007$p";
        let expected =
            b"\x1b[?1007;2$y\x1b[?1007;1$y\x1b[?1007;2$y\x1b[?1007;1$y\x1b[?1007;2$y\x1b[?1007;1$y";
        for split in 0..=packet.len() {
            let mut host = Host::new(NativeProfile::FrostLegacy);
            let before = host.vt.screen.grid.to_vec();
            VtState::feed_frost(&mut host, &packet[..split], None);
            VtState::feed_frost(&mut host, &packet[split..], None);
            assert_eq!(host.replies, expected, "split={split}");
            assert!(host.vt.protocol.modes().contains(&1007));
            assert_eq!(host.vt.screen.grid.to_vec(), before);
        }
    }

    #[test]
    fn native_backarrow_mode_queries_and_restores_across_every_split() {
        let packet =
            b"\x1b[?67$p\x1b[?67h\x1b[?67$p\x1b[?67s\x1b[?67l\x1b[?67$p\x1b[?67r\x1b[!p\x1b[?67$p";
        let expected = b"\x1b[?67;2$y\x1b[?67;1$y\x1b[?67;2$y\x1b[?67;1$y";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.replies, expected, "{profile:?} split={split}");
                assert!(host.vt.protocol.modes().contains(&67));
            }
        }
    }

    #[test]
    fn opted_ember_wheel_negotiation_catches_parameter_aba_and_keyboard_transitions() {
        let stages: &[(&[u8], usize)] = &[
            (b"\x1b[?1h\x1b[?1l", 2),
            (b"\x1b[?1000h", 1),
            (b"\x1b[?1000;1007l", 2), // None→eligible→None inside one CSI.
            (b"\x1b[?1007h\x1b[?1007h", 1),
            (b"\x1b[?1h\x1b[?1s\x1b[?1l\x1b[?1r", 3),
            (b"\x1b[>1u\x1b[>1u\x1b[<u\x1b[<u", 2),
            (b"\x1b[!p\x1b[!p", 1),
            (b"X\x1b[?1007$p\x1b[?u\x1b[>1 u\x1b[0%m", 0),
            (b"\x1b[?1000h\x1b[?1h\x1b[>8u\x1b[<u\x1b[?1000l", 2),
        ];
        for opted in [false, true] {
            for chunk in 1..=20 {
                let mut host = Host::new(NativeProfile::Ember);
                host.alternate_scroll_tracking = opted;
                host.vt.screen.use_alt_buffer = true;
                host.vt.protocol.modes_mut().insert(1007);
                let mut expected = 0;
                for &(packet, retirements) in stages {
                    for part in packet.chunks(chunk) {
                        VtState::feed_ember(&mut host, part, None);
                    }
                    if opted {
                        expected += retirements;
                    }
                    assert_eq!(
                        host.wheel_retires, expected,
                        "opted={opted} chunk={chunk} packet={packet:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn native_displayed_extent_replies_across_every_input_partition() {
        let query = b"\x1b[\"v";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=query.len() {
                let mut host = Host::new(profile);
                host.vt.screen.cursor_col = 11;
                host.vt.screen.pending_wrap = true;
                feed(&mut host, &query[..split], None);
                feed(&mut host, &query[split..], None);
                assert_eq!(host.replies, b"\x1b[3;12;1;1;1\"w");
                assert_eq!(host.vt.screen.cursor_col, 11);
                assert!(host.vt.screen.pending_wrap);
            }
        }
    }

    #[test]
    fn frost_status_requests_use_the_ordered_reply_effect() {
        let query = b"\x1bP$qm\x1b\\";
        for split in 0..=query.len() {
            let mut host = Host::new(NativeProfile::FrostLegacy);
            host.vt.screen.current_fg = crate::Color::Red;
            VtState::feed_frost(&mut host, &query[..split], None);
            VtState::feed_frost(&mut host, &query[split..], None);
            assert_eq!(host.replies, b"\x1bP1$r0;31m\x1b\\");
            assert_eq!(host.vt.screen.current_fg, crate::Color::Red);
            let report = host
                .replies
                .strip_prefix(b"\x1bP1$r")
                .unwrap()
                .strip_suffix(b"\x1b\\")
                .unwrap();
            let replay = [b"\x1b[".as_slice(), report].concat();
            host.replies.clear();
            VtState::feed_frost(&mut host, b"\x1bPignored\x1b\\\x1bP$qm\x18", None);
            assert!(host.replies.is_empty());
            host.vt.screen.current_flags.set_bold(true);
            VtState::feed_frost(&mut host, &replay, None);
            assert_eq!(host.vt.screen.current_fg, crate::Color::Red);
            assert!(!host.vt.screen.current_flags.bold());
        }

        let mut host = Host::new(NativeProfile::FrostLegacy);
        VtState::feed_frost(
            &mut host,
            b"\x1b[>4;2m\x1b[>4;1f\x1bP$q>4m\x1b\\\x1bP$q>4f\x1b\\",
            None,
        );
        assert_eq!(host.replies, b"\x1bP1$r>4;2m\x1b\\\x1bP1$r>4;1f\x1b\\");
    }

    #[test]
    fn native_character_tab_controls_match_hts_and_tbc_across_partitions() {
        let packet=b"\x1b[5W\x1b[1;5H\x1b[W\x1b[H\t\x1b[6n\x1b[2W\x1b[H\t\x1b[6n\x1b[1;7H\x1b[5;0W\x1b[H\t\x1b[6n";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                host.vt.screen = ScreenState::new(3, 12);
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(
                    host.replies, b"\x1b[1;5R\x1b[1;12R\x1b[1;7R",
                    "{profile:?} split {split}"
                );
                let tabs = host.vt.screen.tab_stops.clone();
                feed(&mut host, b"\x1b[5;0:2W\x1b[>5W\x1b[5 W", None);
                assert_eq!(host.vt.screen.tab_stops, tabs);
                feed(&mut host, b"\x1b[?5W", None);
                assert_eq!(
                    host.vt.screen.tab_stops,
                    crate::screen::default_tab_stops(12, crate::screen::TabStopOrigin::Clear)
                );
            }
        }
    }

    #[test]
    fn native_saved_private_modes_flow_through_both_scanners() {
        let packet = b"\x1b[?1;1002;1006h\x1b[?1;1000;1015s\x1b[?1;1002;1006l\x1b[?1;1003;1005r\x1b[?1$p\x1b[?1002$p\x1b[?1006$p";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                let feed = match profile {
                    NativeProfile::Ember => VtState::feed_ember,
                    NativeProfile::FrostLegacy => VtState::feed_frost,
                };
                feed(&mut host, &packet[..split], None);
                feed(&mut host, &packet[split..], None);
                assert_eq!(host.replies, b"\x1b[?1;1$y\x1b[?1002;1$y\x1b[?1006;1$y");
                // Colon groups and intermediate-bearing commands cannot save
                // or restore an accidentally flattened mode number.
                feed(&mut host, b"\x1b[?1:2s\x1b[?1l\x1b[?1:2r\x1b[?1$r", None);
                assert!(!host.vt.protocol.modes().contains(&1));
                feed(&mut host, b"\x1b[?1r", None);
                assert!(host.vt.protocol.modes().contains(&1));
            }
        }
    }

    #[test]
    fn ember_discarded_csi_boundaries_do_not_observe_native_takeover() {
        for packet in [b"\x1b[!6h".as_slice(), b"\x1b[?6?7h"] {
            for split in 0..=packet.len() {
                let mut host = Host::new(NativeProfile::Ember);
                VtState::feed_ember(&mut host, &packet[..split], None);
                VtState::feed_ember(&mut host, &packet[split..], None);
                assert!(
                    host.trace.is_empty(),
                    "{packet:?} split {split}: {:?}",
                    host.trace
                );
                VtState::feed_ember(&mut host, b"x", None);
                assert!(host.trace.iter().any(|effect| effect == "observe"));
            }
        }
    }

    #[test]
    fn native_x10_negotiation_and_queries_flow_through_both_scanners() {
        let packet = b"\x1b[?9h\x1b[?9$p\x1b[?9l\x1b[?9$p";
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            for split in 0..=packet.len() {
                let mut host = Host::new(profile);
                for bytes in [&packet[..split], &packet[split..]] {
                    match profile {
                        NativeProfile::Ember => VtState::feed_ember(&mut host, bytes, None),
                        NativeProfile::FrostLegacy => VtState::feed_frost(&mut host, bytes, None),
                    }
                }
                assert_eq!(host.replies, b"\x1b[?9;1$y\x1b[?9;2$y");
                assert!(!host.vt.protocol.modes().is_mouse_enabled());
            }
        }
    }

    #[test]
    fn native_pixel_mouse_requires_opt_in_and_a_matching_coordinate_type() {
        use crate::mouse::MousePosition;

        let packet = b"\x1b[?1003;1006h\x1b[?1016$p\x1b[?1016h\x1b[?1016$p\x1b[?1006$p";
        let pixel = MousePosition::Pixel { x: 26, y: 51 };
        let cell = MousePosition::Cell { column: 2, row: 1 };
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for split in 0..=packet.len() {
                for enabled in [false, true] {
                    let mut host = Host::new(profile);
                    if enabled {
                        host.vt.protocol.modes_mut().enable_pixel_mouse();
                    }
                    feed(&mut host, &packet[..split], None);
                    feed(&mut host, &packet[split..], None);
                    let modes = host.vt.protocol.modes();
                    if enabled {
                        assert_eq!(host.replies, b"\x1b[?1016;2$y\x1b[?1016;1$y\x1b[?1006;2$y");
                        assert!(modes.get_mouse_report_at(0, cell).is_none());
                        assert!(modes.get_mouse_release_report_at(0, cell).is_none());
                        assert_eq!(
                            modes.get_mouse_report_at(32, pixel).as_deref(),
                            Some(b"\x1b[<32;27;52M".as_slice())
                        );
                        assert_eq!(
                            modes.get_mouse_release_report_at(16, pixel).as_deref(),
                            Some(b"\x1b[<16;27;52m".as_slice())
                        );
                    } else {
                        assert_eq!(host.replies, b"\x1b[?1016;0$y\x1b[?1016;0$y\x1b[?1006;1$y");
                        assert!(modes.get_mouse_report_at(0, pixel).is_none());
                        assert!(modes.get_mouse_release_report_at(0, pixel).is_none());
                        assert_eq!(
                            modes.get_mouse_report_at(0, cell).as_deref(),
                            Some(b"\x1b[<0;3;2M".as_slice())
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn native_saved_pixel_mode_notifies_the_host_at_each_coordinate_transition() {
        use crate::mouse::MouseEncoding;

        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            let mut host = Host::new(profile);
            host.vt.protocol.modes_mut().enable_pixel_mouse();
            feed(&mut host, b"\x1b[?1002;1016h\x1b[?1016s", None);
            let before = host.wheel_retires;
            feed(
                &mut host,
                b"\x1b[?1006h\x1b[?1016$p\x1b[?1006r\x1b[?1016$p",
                None,
            );
            assert_eq!(host.replies, b"\x1b[?1016;2$y\x1b[?1016;1$y");
            assert_eq!(
                host.vt
                    .protocol
                    .modes()
                    .mouse_report_profile()
                    .unwrap()
                    .encoding,
                MouseEncoding::SgrPixels
            );
            let expected = if profile == NativeProfile::Ember {
                2
            } else {
                3
            };
            assert_eq!(host.wheel_retires - before, expected);
        }
    }

    #[test]
    fn frost_tab_state_roundtrip_preserves_cursor_and_wrap() {
        let packet = b"\x1bP2$t4/9/17\x1b\\\x1b[2$w";
        for split in 0..=packet.len() {
            let mut host = Host::new(NativeProfile::FrostLegacy);
            host.vt.screen.cursor_col = 11;
            host.vt.screen.pending_wrap = true;
            VtState::feed_frost(&mut host, &packet[..split], None);
            VtState::feed_frost(&mut host, &packet[split..], None);
            assert_eq!(host.replies, b"\x1bP2$u4/9\x1b\\");
            assert_eq!(host.vt.screen.cursor_col, 11);
            assert!(host.vt.screen.pending_wrap);
            let old = host.vt.screen.tab_stops.clone();
            VtState::feed_frost(&mut host, b"\x1bP2$t4/0\x1b\\", None);
            assert_eq!(host.vt.screen.tab_stops, old);
        }
    }

    #[test]
    fn ember_reset_replaces_the_single_owner_midfeed_and_continues_suffix() {
        let mut host = Host::new(NativeProfile::Ember);
        VtState::feed_ember(&mut host, b"old\x1bcXYZ", Some(0));
        assert_eq!(host.vt.screen.grid[0][0].character, 'X');
        assert_eq!(host.vt.screen.grid[0][2].character, 'Z');
        assert_eq!(host.vt.screen.cursor_col, 3);
        assert_eq!(host.trace.iter().filter(|s| *s == "reset").count(), 1);
        assert!(host.vt.parser.snapshot().pending_escape.is_empty());
    }
    #[test]
    fn native_vte_widths_keep_suffixes_and_separate_spacing_scalars_across_feeds() {
        use crate::native_graphemes::{FeedReport, NativeGraphemeInput};
        use crate::native_rich_text::NativeRichRow;
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember_graphemes::<Host>,
                NativeProfile::FrostLegacy => {
                    VtState::feed_frost_graphemes_reversible_with_wrap::<Host>
                }
            };
            for (text, columns) in [
                ("ABC", 3),
                ("界e\u{301}", 3),
                ("👩\u{200d}💻", 4),
                ("🇨🇳", 2),
                ("♥\u{fe0f}", 1),
                ("⌚\u{fe0e}", 2),
                ("👩🏽\u{200d}💻", 6),
                (&format!("{}🚒🙂X", "👩\u{200d}".repeat(24)), 53),
            ] {
                for split in 0..=text.len() {
                    let mut h = Host::rich(profile, 60, true);
                    let mut input = NativeGraphemeInput::vte_widths();
                    assert!(!input.presentation_can_change('♥', 1));
                    let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
                    let (a, b) = text.as_bytes().split_at(split);
                    for bytes in [a, b] {
                        assert_eq!(
                            feed(&mut h, bytes, None, &mut input, &mut scope),
                            FeedReport::default(),
                            "{profile:?} {text} at {split}"
                        );
                    }
                    let screen = &h.vt.screen;
                    assert_eq!(
                        (screen.cursor_row, screen.cursor_col),
                        (0, columns),
                        "{profile:?} {text} at {split}"
                    );
                    let row = NativeRichRow::live(&screen.grid, 0, 60).unwrap();
                    assert_eq!(
                        row.copy_columns(0..columns, 512).unwrap(),
                        text,
                        "{profile:?} at {split}"
                    );
                }
            }
        }
    }

    #[test]
    fn rich_ascii_keeps_a_last_column_keycap_across_a_scroll_and_split_utf8() {
        use crate::native_graphemes::{FeedReport, NativeGraphemeInput};
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember_graphemes::<Host>,
                NativeProfile::FrostLegacy => {
                    VtState::feed_frost_graphemes_reversible_with_wrap::<Host>
                }
            };
            let mut host = Host::rich(profile, 5, true);
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            assert_eq!(
                feed(&mut host, b"ABCDEFGHIJabcd1", None, &mut input, &mut scope),
                FeedReport::default()
            );
            assert!(host.vt.screen.pending_wrap);
            assert!(host.trace.iter().filter(|e| *e == "ascii").count() >= 3);
            for byte in "\u{fe0f}\u{20e3}".as_bytes().chunks(1) {
                assert_eq!(
                    feed(&mut host, byte, None, &mut input, &mut scope),
                    FeedReport::default()
                );
            }
            let s = &host.vt.screen;
            assert_eq!((s.cursor_row, s.cursor_col, s.pending_wrap), (2, 2, false));
            assert_eq!(s.grid[1][4].character, ' ');
            assert!(s.grid.row_wrapped[1]);
            assert_eq!(s.grid.cluster_text(2, 0), Some("1\u{fe0f}\u{20e3}"));
            assert!(s.grid[2][1].flags.wide_continuation());
            assert_eq!(s.last_printed_char, Some('1'));
        }
    }

    #[test]
    fn rich_ascii_appends_after_unicode_and_retains_the_original_head() {
        use crate::native_graphemes::{FeedReport, NativeGraphemeInput};
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember_graphemes::<Host>,
                NativeProfile::FrostLegacy => {
                    VtState::feed_frost_graphemes_reversible_with_wrap::<Host>
                }
            };
            for head in ["界", "é", "e\u{301}", "👩🏽\u{200d}💻"] {
                let mut host = Host::rich(profile, 32, true);
                let mut input = NativeGraphemeInput::default();
                let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
                assert_eq!(
                    feed(&mut host, head.as_bytes(), None, &mut input, &mut scope),
                    FeedReport::default()
                );
                host.trace.clear();
                assert_eq!(
                    feed(&mut host, b"payload-42!", None, &mut input, &mut scope),
                    FeedReport::default()
                );
                let screen = &host.vt.screen;
                assert_eq!(screen.grid[0][0].character, head.chars().next().unwrap());
                assert_eq!(
                    screen.grid.cluster_text(0, 0),
                    (head.chars().count() > 1).then_some(head)
                );
                assert_eq!(screen.last_printed_char, Some('!'));
                let expected = if profile == NativeProfile::FrostLegacy {
                    2
                } else {
                    1
                };
                assert_eq!(
                    host.trace.iter().filter(|event| *event == "ascii").count(),
                    expected,
                    "{profile:?} after {head:?}"
                );
            }
        }
    }

    #[test]
    fn fixed_scalar_anchors_and_reversible_neighbors_survive_bytewise_feeds() {
        use crate::native_graphemes::{FeedReport, NativeGraphemeInput};
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember_graphemes::<Host>,
                NativeProfile::FrostLegacy => {
                    VtState::feed_frost_graphemes_reversible_with_wrap::<Host>
                }
            };
            let mut host = Host::rich(profile, 9, false);
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            let clusters = [
                (0, "e\u{301}"),
                (1, "界\u{fe0f}"),
                (3, "1\u{fe0f}\u{20e3}"),
                (5, "⌚\u{fe0e}"),
                (6, "H\u{308}"),
            ];
            for (_, cluster) in clusters {
                for byte in cluster.as_bytes().chunks(1) {
                    assert_eq!(
                        feed(&mut host, byte, None, &mut input, &mut scope),
                        FeedReport::default(),
                        "{profile:?} {cluster:?}",
                    );
                }
            }
            let screen = &host.vt.screen;
            for (column, expected) in clusters {
                assert_eq!(
                    screen.grid.cluster_text(0, column),
                    Some(expected),
                    "{profile:?} {column}"
                );
            }
            assert_eq!(screen.cursor_col, 7);
            assert_eq!(screen.last_printed_char, Some('H'));
        }
    }

    #[test]
    fn frost_still_checks_edge_permission_for_fixed_one_cell_heads() {
        use crate::native_graphemes::{FeedReport, NativeGraphemeInput};
        let mut host = Host::rich(NativeProfile::FrostLegacy, 4, false);
        let mut input = NativeGraphemeInput::default();
        let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
        for (text, queries) in [("界e", 0), ("f", 1), ("g", 2), ("界界", 2)] {
            assert_eq!(
                VtState::feed_frost_graphemes_reversible_with_wrap(
                    &mut host,
                    text.as_bytes(),
                    None,
                    &mut input,
                    &mut scope,
                ),
                FeedReport::default()
            );
            assert_eq!(host.edge_queries.get(), queries, "after {text:?}");
        }
        let screen = &host.vt.screen;
        assert_eq!(screen.grid[0][3].character, 'f');
        assert_eq!(screen.grid[1][0].character, 'g');
        assert_eq!(screen.grid[2][0].character, '界');
        assert_eq!((screen.cursor_row, screen.cursor_col), (2, 2));
    }

    #[test]
    fn rich_han_prefix_preserves_scalar_effects_and_tail_at_every_cut() {
        use crate::native_graphemes::NativeGraphemeInput;
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember_graphemes::<Host>,
                NativeProfile::FrostLegacy => {
                    VtState::feed_frost_graphemes_reversible_with_wrap::<Host>
                }
            };
            for text in [
                "春夏秋冬\u{fe0f}九\x1b[2b",
                "路径/测试-42 文件名.txt",
                "输出1\u{fe0f}\u{20e3}键帽#\u{20e3}",
                "汉字e\u{301}终端~\u{fe0f}",
                "文件\u{301}路径\u{fe0f}文件夹!",
                "\u{600}春夏秋x汉字A",
                "\x1b(0路径q\x1b(B测试y",
                "\x1b[?7l路径/五端 A\x1b[?7h完成!",
                "汉字汉字汉字汉字汉字汉字汉字汉字汉字汉字汉字汉字汉字汉字汉字汉字汉字~/",
                "\u{600}春夏秋冬\u{301}尾",
                "e\u{301}汉字测试\u{fe0f}1\u{fe0f}\u{20e3}",
                "路径\u{301}文件位置\r汉字测试",
                "\x1b[38;2;1;2;3m跨行输出测试\x1b[0m👩🏽‍💻",
                "一二三四五六七八九十甲乙丙丁戊己庚辛壬癸",
                "\x1b[?7l最后两列测试\x1b[?7h再写一行",
                "\x1b[4h插入模式\x1b[4l普通模式",
            ] {
                for cols in [4, 5, 6, 9, 18] {
                    let make = |allow| {
                        let mut host = Host::rich(profile, cols, true);
                        host.han_prefix = allow;
                        host.record_graphics = true;
                        (
                            host,
                            NativeGraphemeInput::default(),
                            NativeGraphemeInput::fresh_scope().unwrap(),
                        )
                    };
                    let bytes = text.as_bytes();
                    for cut in 0..=bytes.len() {
                        let (mut fast, mut fi, mut fs) = make(true);
                        let (mut reference, mut ri, mut rs) = make(false);
                        for chunk in [&bytes[..cut], b"", &bytes[cut..]] {
                            let context = (profile, text, cols, cut);
                            assert_eq!(
                                feed(&mut fast, chunk, None, &mut fi, &mut fs),
                                feed(&mut reference, chunk, None, &mut ri, &mut rs),
                                "{context:?}"
                            );
                            assert_eq!(fast.trace, reference.trace, "{context:?}");
                            assert_eq!(fast.raw, reference.raw, "{context:?}");
                            assert_eq!(
                                fast.edge_queries.get(),
                                reference.edge_queries.get(),
                                "{context:?}"
                            );
                            let (a, b) = (&fast.vt.screen, &reference.vt.screen);
                            let state = |s: &ScreenState| {
                                (
                                    s.cursor_row,
                                    s.cursor_col,
                                    s.pending_wrap,
                                    s.last_printed_char,
                                )
                            };
                            assert_eq!(state(a), state(b), "{context:?}");
                            assert_eq!(a.grid.row_wrapped, b.grid.row_wrapped, "{context:?}");
                            for row in 0..a.grid.rows() {
                                assert_eq!(a.grid[row], b.grid[row], "{context:?}");
                                for column in 0..cols {
                                    assert_eq!(
                                        a.grid.cluster_text(row, column),
                                        b.grid.cluster_text(row, column),
                                        "{context:?}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rich_frost_sgr_retires_the_anchor_and_preserves_capture_at_every_cut() {
        use crate::native_graphemes::{FeedReport, NativeGraphemeInput};
        let bytes = "e\x1b[38;2;3;4;5m\u{301}冬".as_bytes();
        for cut in 0..=bytes.len() {
            let mut host = Host::rich(NativeProfile::FrostLegacy, 12, true);
            let mut input = NativeGraphemeInput::default();
            let mut scope = NativeGraphemeInput::fresh_scope().unwrap();
            let mut rejected = 0;
            for chunk in [&bytes[..cut], &bytes[cut..]] {
                let report = VtState::feed_frost_graphemes_reversible_with_wrap(
                    &mut host, chunk, None, &mut input, &mut scope,
                );
                rejected += report.unsupported;
                assert_eq!(
                    FeedReport {
                        unsupported: 0,
                        ..report
                    },
                    FeedReport::default()
                );
            }
            assert_eq!(rejected, 1, "{cut}");
            assert_eq!(host.raw, bytes, "{cut}");
            assert_eq!(
                host.trace
                    .iter()
                    .filter(|event| *event == "observe")
                    .count(),
                1,
                "{cut}"
            );
            assert_eq!(host.vt.screen.grid.cluster_text(0, 0), None);
            assert_eq!(host.vt.screen.grid[0][1].character, '冬');
        }
    }

    #[test]
    fn rich_ascii_matches_scalar_anchors_wraps_and_capture_at_every_cut() {
        use crate::native_graphemes::NativeGraphemeInput;
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember_graphemes::<Host>,
                NativeProfile::FrostLegacy => {
                    VtState::feed_frost_graphemes_reversible_with_wrap::<Host>
                }
            };
            let mut observed_batch = false;
            for stream in [
                "abcd1\u{fe0f}\u{20e3}x",
                "abcd#\u{20e3}\u{fe0e}y",
                "abcd*\u{fe0f}\u{20e3}Z\u{301}",
                "abcdE\u{301}\u{302}\x1b[2b",
                "abcd👩🏽\u{200d}💻tail",
                "ab界\rprntZ\u{301}",
                "路径 ./src/tool.rs:42:11\u{fe0f}\u{20e3}",
                "Лог abcde\u{301}123456789",
                "e\u{301}abcdef5\u{fe0f}\u{20e3}Z\u{301}",
                "👩🏽\u{200d}💻tail5678\x1b[2b",
                "\u{600}abcdef1\u{fe0f}\u{20e3}",
                "e\u{301}abcdef\rXY1234",
                "e\u{301}\x1b[3Gabcde",
                "abcd 界\x1b[Hxyz",
                "\x1b[?7labcd5\u{fe0f}\u{20e3}X",
                "\x1b[4hABCD1\u{fe0f}!",
                "\x1b(0qqqqx\x1b(Babcd\x1b[6n",
                "\x1b(A###A#\x1b(Babcd\x1b[6n",
                "\x1b[38;2;3;4;5m abcde  0123\x1b[0m",
            ] {
                for cols in [5, 6, 12] {
                    let make = |batch| {
                        let host = Host::rich(profile, cols, batch);
                        (
                            host,
                            NativeGraphemeInput::default(),
                            NativeGraphemeInput::fresh_scope().unwrap(),
                        )
                    };
                    let bytes = stream.as_bytes();
                    for cut in 0..=bytes.len() {
                        let (mut fast, mut fi, mut fs) = make(true);
                        let (mut reference, mut ri, mut rs) = make(false);
                        for chunk in [&bytes[..cut], b"", &bytes[cut..]] {
                            let context = (profile, stream, cols, cut);
                            assert_eq!(
                                feed(&mut fast, chunk, None, &mut fi, &mut fs),
                                feed(&mut reference, chunk, None, &mut ri, &mut rs),
                                "{context:?}"
                            );
                            observed_batch |= fast.trace.iter().any(|e| e == "ascii");
                            for trace in [&mut fast.trace, &mut reference.trace] {
                                trace.retain(|e| e != "ascii" && e != "graphic");
                            }
                            assert_eq!(fast.trace, reference.trace, "{context:?}");
                            assert_eq!(fast.raw, reference.raw, "{context:?}");
                            assert_eq!(fast.replies, reference.replies, "{context:?}");
                            let (a, b) = (&fast.vt.screen, &reference.vt.screen);
                            let state = |s: &ScreenState| {
                                (
                                    s.cursor_row,
                                    s.cursor_col,
                                    s.pending_wrap,
                                    s.last_printed_char,
                                    s.current_fg,
                                    s.current_bg,
                                    s.current_flags,
                                    s.current_hyperlink,
                                )
                            };
                            assert_eq!(state(a), state(b), "{context:?}");
                            assert_eq!(a.grid.row_wrapped, b.grid.row_wrapped, "{context:?}");
                            for row in 0..a.grid.rows() {
                                assert_eq!(a.grid[row], b.grid[row], "{context:?}");
                                assert_eq!(
                                    a.grid.wrap_margin(row),
                                    b.grid.wrap_margin(row),
                                    "{context:?}"
                                );
                                assert_eq!(
                                    a.grid.underline_colors(row),
                                    b.grid.underline_colors(row)
                                );
                                for col in 0..cols {
                                    assert_eq!(
                                        a.grid.cluster_text(row, col),
                                        b.grid.cluster_text(row, col),
                                        "{context:?}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
            assert!(observed_batch, "{profile:?} never batched");
        }
    }

    #[test]
    fn direct_print_and_sgr_preserve_native_effects_and_capture_at_every_cut() {
        // For these valid commands the legacy scanner emits the same
        // tokens and always goes through the general event dispatcher.
        let stream = concat!(
            "ABC界éA\u{301}𠀀\x1b[1;2H\x1b[4hxy\x1b[4l",
            "\x1b(0qx\x1b(B\x1b[6n\x1b[2;3Hend\x1b[31mOK",
            "\x1b[1;38;2;009;12;255;48;2;3;000;64mB\x1b[0mC",
            "\x1b[38;5;201mD\x1b[48;2;111;222;333mE\x1b[mF",
            "\x1b[58:2::1:2:3mG\x1b[1;;31mH\x1b[>4;2mI\x1b[6n"
        )
        .as_bytes();
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            let parser_profile = match profile {
                NativeProfile::Ember => ParserProfile::EmberV1,
                NativeProfile::FrostLegacy => ParserProfile::FrostLegacyV1,
            };
            for cut in 0..=stream.len() {
                let (mut fast, mut ordinary) = (Host::new(profile), Host::new(profile));
                ordinary.vt.parser = Parser::with_profile(
                    crate::parser::ParserLimits {
                        pending_bytes: 4096,
                        kitty_recovery_bytes: 1024,
                    },
                    parser_profile,
                );
                for chunk in [&stream[..cut], b"", &stream[cut..]] {
                    feed(&mut fast, chunk, None);
                    feed(&mut ordinary, chunk, None);
                    assert_eq!(fast.trace, ordinary.trace, "{profile:?} cut {cut}");
                    assert_eq!(fast.raw, ordinary.raw, "{profile:?} cut {cut}");
                    assert_eq!(fast.replies, ordinary.replies);
                    let (a, b) = (&fast.vt.screen, &ordinary.vt.screen);
                    assert_eq!(
                        (a.current_fg, a.current_bg, a.current_flags),
                        (b.current_fg, b.current_bg, b.current_flags),
                        "{profile:?} cut {cut}"
                    );
                    assert_eq!(a.grid.to_vec(), b.grid.to_vec());
                    assert_eq!(
                        (
                            a.cursor_row,
                            a.cursor_col,
                            a.pending_wrap,
                            a.last_printed_char
                        ),
                        (
                            b.cursor_row,
                            b.cursor_col,
                            b.pending_wrap,
                            b.last_printed_char
                        )
                    );
                }
            }
        }
    }

    #[test]
    fn frost_owner_dispatch_and_capture_preserve_every_input_partition() {
        let bytes = b"a\x1b(0q\x1b(Bz";
        for split in 0..=bytes.len() {
            let mut host = Host::new(NativeProfile::FrostLegacy);
            VtState::feed_frost(&mut host, &bytes[..split], Some(0));
            VtState::feed_frost(&mut host, &bytes[split..], Some(split as u64));
            assert_eq!(host.vt.screen.grid[0][0].character, 'a');
            assert_eq!(host.vt.screen.grid[0][1].character, '─');
            assert_eq!(host.vt.screen.grid[0][2].character, 'z');
            assert_eq!(host.raw, bytes, "split={split}");
            assert_eq!(host.trace.iter().filter(|s| *s == "charset").count(), 2);
        }
    }
    fn state_for(kind: u8) -> VtState {
        let profile = if kind == 2 {
            crate::parser::ParserProfile::FrostLegacyV1
        } else {
            crate::parser::ParserProfile::EmberV1
        };
        let parser = Parser::with_bounded_profile(
            crate::parser::ParserLimits {
                pending_bytes: 32,
                kitty_recovery_bytes: 12,
            },
            profile,
        )
        .unwrap();
        let screen = ScreenState::new(3, 12);
        let protocol = ProtocolState::default();
        match kind {
            0 => VtState::adopt_hosted(screen, protocol, parser),
            1 => VtState::adopt(NativeProfile::Ember, screen, protocol, parser),
            _ => VtState::adopt(NativeProfile::FrostLegacy, screen, protocol, parser),
        }
    }

    #[test]
    fn live_profiles_never_dispatch_a_truncated_csi_prefix() {
        for (kind, limit) in [(0, 256), (1, 256), (2, 128)] {
            for (prefix, tail, accepted) in [
                ("", "6n", true),
                ("?", "6n", true),
                ("", "60n", false),
                ("?", "60n", false),
                ("", "6        p", true),
                ("", "6         p", false),
            ] {
                let packet = format!(
                    "\x1b[{prefix}{}{tail}Z",
                    "0".repeat(limit - 1 - prefix.len())
                );
                let bytes = packet.as_bytes();
                for split in 0..=bytes.len() {
                    let mut state = state_for(kind);
                    let mut commands = Vec::new();
                    let mut printed = Vec::new();
                    let mut captures = Vec::new();
                    for chunk in [&bytes[..split], b"", &bytes[split..]] {
                        VtState::drive(
                            &mut state,
                            chunk,
                            |s| s,
                            |_, step| {
                                match step.event {
                                    Some(Event::Csi { final_byte, .. }) => {
                                        commands.push(final_byte)
                                    }
                                    Some(Event::Ascii(text)) => printed.extend_from_slice(text),
                                    Some(Event::Boundary) | None => (),
                                    other => panic!("unexpected {other:?}"),
                                }
                                if let Some(CaptureEnd::Complete {
                                    token: Some(token), ..
                                }) = step.capture.and_then(|c| c.end)
                                {
                                    captures.extend(token.prefix);
                                    captures.extend_from_slice(&chunk[token.input_range]);
                                }
                                Ok::<_, ()>(())
                            },
                        )
                        .unwrap();
                    }
                    assert_eq!(state.parser.rejected_count(), u64::from(!accepted));
                    assert_eq!(state.parser.retained_bytes(), 0);
                    assert_eq!(commands.len(), usize::from(accepted));
                    assert_eq!(printed, b"Z");
                    if kind == 2 && !accepted {
                        assert_eq!(captures, b"Z", "split {split}");
                    }
                }
            }
        }
    }

    #[test]
    fn native_csi_overflow_cannot_move_cursor_and_recovers_at_restart() {
        for (profile, limit) in [
            (NativeProfile::Ember, 256),
            (NativeProfile::FrostLegacy, 128),
        ] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for ending in ["0H", "\x18", "\x1a", "\x1b[1C"] {
                let packet = format!("A\x1b[{}2;30{ending}Z", "0".repeat(limit - 3));
                for chunk in [1, 3, 64, packet.len()] {
                    let mut host = Host::new(profile);
                    for part in packet.as_bytes().chunks(chunk) {
                        feed(&mut host, part, None);
                    }
                    assert_eq!(host.vt.parser.rejected_count(), 1);
                    let column = if ending.starts_with('\x1b') { 2 } else { 1 };
                    assert_eq!(host.vt.screen.grid[0][column].character, 'Z');
                }
            }
        }
    }

    fn reset_from_event(state: &mut VtState, event: &Option<Event<'_>>, kind: u8) {
        if matches!(event,Some(Event::Escape {intermediates,final_byte:b'c'}) if intermediates.is_empty())
        {
            *state = state_for(kind);
        }
    }
    #[test]
    fn shared_state_entrypoint_matches_prior_schedulers_for_all_profiles_and_partitions() {
        let bytes = b"abc\x1b[2\n;4H\x1b_Gi=4,m=1;x\x1b\\\x1b_Gi=4;\x18\x1b]8;;\x07\x1bcB\xe0\x80";
        for kind in 0..3 {
            for split in 0..=bytes.len() {
                let mut actual = state_for(kind);
                let mut expected = state_for(kind);
                for chunk in [&bytes[..split], &bytes[split..], b"", b"\x1b[6nZ"] {
                    // Frozen09b parser scheduling: hosted stops at consumed input;
                    // natives drain queued events, Frost updates batching per step.
                    expected.parser.begin_feed();
                    let mut offset = 0;
                    let mut old = vec![];
                    while offset < chunk.len() || kind != 0 {
                        if kind == 2 {
                            expected.parser.set_ascii_batching(
                                expected.screen.active_charset == Charset::Ascii
                                    && !expected.screen.insert_mode,
                            );
                        }
                        let before = expected.parser.rejected_count();
                        let step = expected.parser.next(&chunk[offset..]);
                        offset += step.consumed;
                        old.push((
                            offset,
                            step.abandoned_apc,
                            before != expected.parser.rejected_count(),
                            format!("{:?}", step.event),
                            format!("{:?}", step.capture),
                        ));
                        let done = step.event.is_none();
                        reset_from_event(&mut expected, &step.event, kind);
                        if done {
                            break;
                        }
                    }
                    let mut new = vec![];
                    VtState::drive(
                        &mut actual,
                        chunk,
                        |state| state,
                        |state, step| {
                            new.push((
                                step.end_offset,
                                step.abandoned_apc,
                                step.rejected_resource,
                                format!("{:?}", step.event),
                                format!("{:?}", step.capture),
                            ));
                            reset_from_event(state, &step.event, kind);
                            Ok::<_, std::convert::Infallible>(())
                        },
                    )
                    .unwrap();
                    assert_eq!(new, old, "profile={kind} split={split}");
                    assert_eq!(
                        format!("{:?}", actual.parser.snapshot()),
                        format!("{:?}", expected.parser.snapshot())
                    );
                }
            }
        }
    }
    #[test]
    fn native_dec_special_control_pictures_survive_all_feed_partitions() {
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            let feed = match profile {
                NativeProfile::Ember => VtState::feed_ember::<Host>,
                NativeProfile::FrostLegacy => VtState::feed_frost::<Host>,
            };
            for packet in [
                b"\x1b(0bcdehi\x1b(Bbci".as_slice(),
                b"\x1b)0\x0ebcdehi\x0fbci",
                b"\x1b*0\x1bNb\x1bNc\x1bNd\x1bNe\x1bNh\x1bNibci",
                b"\x1b+0\x1bOb\x1bOc\x1bOd\x1bOe\x1bOh\x1bOibci",
            ] {
                for split in 0..=packet.len() {
                    let mut host = Host::new(profile);
                    let ids = host.vt.screen.grid.row_ids().to_vec();
                    feed(&mut host, &packet[..split], None);
                    feed(&mut host, &packet[split..], None);
                    let text: String = host
                        .vt
                        .screen
                        .grid
                        .row_slice(0)
                        .unwrap()
                        .iter()
                        .map(|cell| cell.character)
                        .collect();
                    assert!(
                        text.starts_with("␉␌␍␊␤␋bci"),
                        "{profile:?} split {split}: {text:?}"
                    );
                    assert_eq!(
                        (
                            host.vt.screen.cursor_row,
                            host.vt.screen.cursor_col,
                            host.vt.screen.pending_wrap
                        ),
                        (0, 9, false)
                    );
                    assert_eq!(host.vt.screen.grid.row_ids(), ids);
                    assert!(host.replies.is_empty());
                    assert!(!host
                        .vt
                        .screen
                        .grid
                        .row_wrapped
                        .iter()
                        .any(|wrapped| *wrapped));
                }
            }
        }
    }
}
