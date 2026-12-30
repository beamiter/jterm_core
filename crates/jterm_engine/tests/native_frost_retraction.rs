//! Executable bounded host model: real shared Screen/native scanner + Frost
//! idle/echo min/max and whole-zone invalidation. No product profile enabled.
use jterm_engine::{
    frost_csi::{FrostCsiEffect, FrostCsiHost},
    frost_retraction::{
        self as rt, Outcome, OwnerCommit, PrintTicket, Refusal, RetractionHost, RetractionInput,
    },
    graphic_write::{GraphicProfile, GraphicStep, GraphicWrite},
    native_graphemes::NativeGraphemeInput,
    native_rich_text::NativeRichRow,
    native_terminal::{NativeEffect, NativeProfile, NativeTerminal, NativeTerminalHost},
    parser::{Parser, ParserLimits, ParserProfile},
    protocol_state::ProtocolState,
    screen::{RowMutation, ScreenState},
    RawRowId, TerminalGrid,
};
use std::{num::NonZeroU64, ops::Range};
use unicode_width::UnicodeWidthChar;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Command,
    Output,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Geometry {
    mode: Mode,
    idle: Option<(usize, usize)>,
    echo: Option<(usize, usize)>,
    command_row: Option<usize>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Zone {
    id: u64,
    rows: Vec<RawRowId>,
    span: Range<usize>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Owner {
    id: u64,
    span: Range<usize>,
}
struct Owners {
    scope: NonZeroU64,
    epoch: u64,
    enabled: bool,
    cache: u64,
    geometry: Geometry,
    row_ids: [RawRowId; 2],
    zones: [Option<Zone>; 4],
    index: [Vec<Owner>; 2],
    dirty: [bool; 2],
    budget: usize,
}
impl Owners {
    fn row(&self, id: RawRowId) -> usize {
        self.row_ids.iter().position(|r| *r == id).unwrap()
    }
    fn bump(&mut self) {
        match self.epoch.checked_add(1) {
            Some(n) => self.epoch = n,
            None => self.enabled = false,
        }
    }
    fn add(&mut self, slot: usize, z: Zone) {
        for id in &z.rows {
            let row = self.row(*id);
            self.index[row].push(Owner {
                id: z.id,
                span: z.span.clone(),
            });
        }
        self.zones[slot] = Some(z)
    }
    fn remove(&mut self, id: u64) {
        for z in &mut self.zones {
            if z.as_ref().is_some_and(|z| z.id == id) {
                *z = None;
            }
        }
        for row in &mut self.index {
            row.retain(|o| o.id != id);
        }
    }
    fn invalidate(&mut self, row: usize, span: Range<usize>) {
        let mut ids = [None; 4];
        let mut n = 0;
        for o in &self.index[row] {
            if o.span.start < span.end && span.start < o.span.end {
                ids[n] = Some(o.id);
                n += 1;
            }
        }
        for id in ids.into_iter().flatten() {
            self.remove(id)
        }
    }
    fn idle(&mut self, span: Range<usize>) {
        if self.geometry.mode == Mode::Command {
            self.geometry.idle = Some(match self.geometry.idle {
                Some((a, b)) => (a.min(span.start), b.max(span.end)),
                None => (span.start, span.end),
            });
        }
    }
    fn echo(&mut self, span: Range<usize>) {
        match self.geometry.mode {
            Mode::Output => {
                self.geometry.echo = Some(match self.geometry.echo {
                    Some((a, b)) => (a.min(span.start), b.max(span.end)),
                    None => (span.start, span.end),
                })
            }
            Mode::Command => self.geometry.command_row = Some(0),
        }
    }
    fn normal(&mut self, m: &RowMutation) {
        let row = self.row(m.row_id);
        self.invalidate(row, m.changed.clone());
        self.echo(m.printed.clone().unwrap());
        self.dirty[row] = true;
        self.cache += 1;
        self.bump();
    }
}
struct Checkpoint {
    ticket: PrintTicket,
    owner_scope: NonZeroU64,
    before: Geometry,
    zones: Vec<(usize, Zone)>,
    before_index: Vec<Owner>,
    post_index: Vec<Owner>,
    post: Geometry,
    epoch: Option<u64>,
}
struct Plan {
    cp: Checkpoint,
    next_epoch: u64,
    next_cache: u64,
}
struct View<'a>(&'a mut Owners);
impl OwnerCommit<Plan> for View<'_> {
    fn validate(&self, p: &Plan) -> bool {
        let s = &self.0;
        let row = s.row(p.cp.ticket.row_id());
        s.enabled
            && s.scope == p.cp.owner_scope
            && Some(s.epoch) == p.cp.epoch
            && s.geometry == p.cp.post
            && s.index[row] == p.cp.post_index
            && p.cp.zones.iter().all(|(i, _)| s.zones[*i].is_none())
    }
    fn restore_and_observe_idle(&mut self, p: &mut Plan, t: &PrintTicket, track: bool) {
        let s = &mut self.0;
        let row = s.row(t.row_id());
        s.geometry = p.cp.before;
        for (i, z) in p.cp.zones.drain(..) {
            s.zones[i] = Some(z);
        }
        s.index[row] = std::mem::take(&mut p.cp.before_index);
        if track {
            s.idle(t.columns().start..t.columns().start + 1);
        }
    }
    fn finish_written(&mut self, p: Plan, m: &RowMutation) {
        let s = &mut self.0;
        let c = p.cp.ticket.columns();
        assert_eq!(m.changed, c.start..c.start + 1);
        assert_eq!(m.printed, Some(c.start..c.start + 1));
        let row = s.row(m.row_id);
        s.invalidate(row, m.changed.clone());
        s.echo(m.printed.clone().unwrap());
        s.dirty[row] = true;
        s.cache = p.next_cache;
        s.epoch = p.next_epoch;
    }
}
struct Raw {
    bytes: Vec<u8>,
    truncated: bool,
}
#[derive(Clone, Copy)]
enum Bypass {
    None,
    Grid,
    OwnerAba,
    Reset,
}
struct Host {
    vt: NativeTerminal,
    owners: Owners,
    raw: Raw,
    replies: Vec<Vec<u8>>,
    trace: Vec<&'static str>,
    bypass: Bypass,
    seen: std::cell::RefCell<Vec<NonZeroU64>>,
}
impl Host {
    fn new(mode: Mode) -> Self {
        let scope = NativeGraphemeInput::fresh_scope().unwrap();
        let mut protocol = ProtocolState::default();
        protocol.modes_mut().insert(7);
        let grid = TerminalGrid::with_row_ids(2, 8, RawRowId::allocate_process_unique);
        let rows = [grid.raw_row_id(0).unwrap(), grid.raw_row_id(1).unwrap()];
        Self {
            vt: NativeTerminal::adopt(
                NativeProfile::FrostLegacy,
                ScreenState::with_grids(
                    grid,
                    TerminalGrid::with_row_ids(2, 8, RawRowId::allocate_process_unique),
                ),
                protocol,
                Parser::with_bounded_profile(
                    ParserLimits {
                        pending_bytes: 4096,
                        kitty_recovery_bytes: 1024,
                    },
                    ParserProfile::FrostLegacyV1,
                )
                .unwrap(),
            ),
            owners: Owners {
                scope,
                epoch: 10,
                enabled: true,
                cache: 3,
                geometry: Geometry {
                    mode,
                    idle: None,
                    echo: None,
                    command_row: None,
                },
                row_ids: rows,
                zones: std::array::from_fn(|_| None),
                index: std::array::from_fn(|_| Vec::with_capacity(4)),
                dirty: [false; 2],
                budget: 1024,
            },
            raw: Raw {
                bytes: vec![],
                truncated: false,
            },
            replies: vec![],
            trace: vec![],
            bypass: Bypass::None,
            seen: Default::default(),
        }
    }
    fn seed(&mut self, head_owner: bool) {
        self.vt.screen.grid.get_mut(0, 0).character = 'A';
        let t = self.vt.screen.grid.get_mut(0, 1);
        t.character = 'N';
        t.flags.set_protected(true);
        t.background = jterm_engine::Color::Indexed(4);
        t.hyperlink_id = jterm_engine::HyperlinkId::from_raw(7);
        let id = self.owners.row_ids[0];
        self.owners.add(
            0,
            Zone {
                id: 1,
                rows: vec![id],
                span: 1..2,
            },
        );
        if head_owner {
            self.owners.add(
                1,
                Zone {
                    id: 2,
                    rows: vec![id],
                    span: 0..1,
                },
            );
        }
    }
    fn text(&self) -> String {
        NativeRichRow::live(&self.vt.screen.grid, 0, 8)
            .unwrap()
            .copy_columns(0..2, 64)
            .unwrap()
    }
}
impl NativeTerminalHost for Host {
    fn native_terminal(&mut self) -> &mut NativeTerminal {
        &mut self.vt
    }
    fn idle_capture_active(&self) -> bool {
        true
    }
    fn native_effect(&mut self, e: NativeEffect<'_>) {
        match e {
            NativeEffect::Graphic(GraphicStep::ObserveIdle { columns, .. }) => {
                self.trace.push("idle");
                self.owners.idle(columns);
                self.owners.bump();
            }
            NativeEffect::Graphic(GraphicStep::Written { mutation, .. }) => {
                self.trace.push("write");
                self.owners.normal(&mutation)
            }
            NativeEffect::Graphic(GraphicStep::Composed(m)) => {
                self.owners.invalidate(self.owners.row(m.row_id), m.changed);
                self.owners.bump();
            }
            NativeEffect::CaptureBytes(raw) => self.raw.bytes.extend_from_slice(&raw),
            NativeEffect::FrostState(jterm_engine::frost_controls::FrostStateEffect::HardReset) => {
                let next = Host::new(self.owners.geometry.mode);
                self.vt = next.vt;
                self.owners = next.owners;
            }
            _ => {}
        }
    }
}
impl FrostCsiHost for Host {
    fn csi_state(&mut self) -> (&mut ScreenState, &mut ProtocolState) {
        (&mut self.vt.screen, &mut self.vt.protocol)
    }
    fn csi_effect(&mut self, e: FrostCsiEffect<'_>) {
        match e {
            FrostCsiEffect::Reply(b)
            | FrostCsiEffect::Local {
                effect: jterm_engine::semantics::Effect::Reply(b),
                ..
            } => self.replies.push(b),
            FrostCsiEffect::Graphic(g) => self.native_effect(NativeEffect::Graphic(g)),
            _ => {}
        }
    }
    fn allow_alt_archive(&self) -> bool {
        false
    }
    fn background_is_dark(&self) -> bool {
        true
    }
    fn graphic_width(c: char) -> usize {
        c.width().unwrap_or(0)
    }
}
impl RetractionHost for Host {
    type Checkpoint = Checkpoint;
    type Prepared = Plan;
    type Owners<'a> = View<'a>;
    fn capture_before_idle(&self, t: &PrintTicket) -> Result<Checkpoint, Refusal> {
        let s = &self.owners;
        self.seen.borrow_mut().push(t.serial());
        if !s.enabled {
            return Err(Refusal::EpochExhausted);
        }
        let row = s.row(t.row_id());
        if s.index[row].len() > 2 {
            return Err(Refusal::OwnerBudget);
        }
        for (at, a) in s.index[row].iter().enumerate() {
            for b in &s.index[row][at + 1..] {
                if a.id == b.id || a.span.start < b.span.end && b.span.start < a.span.end {
                    return Err(Refusal::OwnerShape);
                }
            }
        }

        let max_bytes = std::mem::size_of::<Checkpoint>()
            + 2 * std::mem::size_of::<(usize, Zone)>()
            + 2 * std::mem::size_of::<RawRowId>()
            + 4 * std::mem::size_of::<Owner>();
        if max_bytes > s.budget.min(rt::MAX_OWNER_CHECKPOINT_BYTES) {
            return Err(Refusal::OwnerBudget);
        }
        let mut zones = Vec::with_capacity(rt::MAX_OWNER_ZONES);
        for (i, z) in s.zones.iter().enumerate() {
            if let Some(z) = z {
                if s.index[row].iter().any(|o| {
                    o.id == z.id && o.span.start < t.columns().end && t.columns().start < o.span.end
                }) {
                    if z.rows.len() != rt::MAX_OWNER_ROWS {
                        return Err(Refusal::OwnerBudget);
                    }
                    zones.push((i, z.clone()));
                }
            }
        }
        if zones.len() > 2
            || std::mem::size_of::<Checkpoint>()
                + s.index[row].len() * std::mem::size_of::<Owner>()
                + zones.len() * (std::mem::size_of::<Zone>() + 8)
                > s.budget
        {
            return Err(Refusal::OwnerBudget);
        }
        Ok(Checkpoint {
            ticket: t.clone(),
            owner_scope: s.scope,
            before: s.geometry,
            zones,
            before_index: s.index[row].clone(),
            post_index: vec![],
            post: s.geometry,
            epoch: None,
        })
    }
    fn seal_after_written(&self, c: &mut Checkpoint, t: &PrintTicket) -> Result<(), Refusal> {
        if c.ticket != *t || c.owner_scope != self.owners.scope {
            return Err(Refusal::StaleSource);
        }
        c.epoch = Some(self.owners.epoch);
        c.post = self.owners.geometry;
        c.post_index = self.owners.index[self.owners.row(t.row_id())].clone();
        Ok(())
    }
    fn prepare_retraction(&self, c: Checkpoint, t: &PrintTicket) -> Result<Plan, Refusal> {
        if c.ticket != *t {
            return Err(Refusal::StaleSource);
        }
        let p = Plan {
            next_epoch: self
                .owners
                .epoch
                .checked_add(1)
                .ok_or(Refusal::EpochExhausted)?,
            next_cache: self
                .owners
                .cache
                .checked_add(1)
                .ok_or(Refusal::EpochExhausted)?,
            cp: c,
        };
        if !ViewRead(&self.owners).valid(&p) {
            return Err(Refusal::StaleSource);
        }
        Ok(p)
    }
    fn split_commit(&mut self) -> (&mut NativeTerminal, View<'_>) {
        match self.bypass {
            Bypass::Grid => self.vt.screen.grid.get_mut(0, 5).character = 'Z',
            Bypass::OwnerAba => {
                let old = self.owners.geometry;
                self.owners.geometry.idle = Some((0, 7));
                self.owners.bump();
                self.owners.geometry = old;
            }
            Bypass::Reset => self.vt = Host::new(Mode::Command).vt,
            Bypass::None => {}
        }
        self.bypass = Bypass::None;
        (&mut self.vt, View(&mut self.owners))
    }
}
struct ViewRead<'a>(&'a Owners);
impl ViewRead<'_> {
    fn valid(&self, p: &Plan) -> bool {
        let s = self.0;
        let row = s.row(p.cp.ticket.row_id());
        s.enabled
            && s.scope == p.cp.owner_scope
            && Some(s.epoch) == p.cp.epoch
            && s.geometry == p.cp.post
            && s.index[row] == p.cp.post_index
            && p.cp.zones.iter().all(|(i, _)| s.zones[*i].is_none())
    }
}
fn head(h: &mut Host, i: &mut RetractionInput<Checkpoint>, track: bool) {
    assert!(matches!(
        rt::write(h, i, h.owners.scope, '⌚', track).unwrap(),
        Outcome::Scalar
    ));
}
fn contract(h: &mut Host, i: &mut RetractionInput<Checkpoint>, track: bool) -> Outcome {
    rt::write(h, i, h.owners.scope, '\u{fe0e}', track).unwrap()
}
fn assert_refused(o: Outcome, reason: Refusal) {
    match o {
        Outcome::NeedsPlacement(r) => {
            assert_eq!(r.reason, reason);
            assert_eq!(r.extension.text(), "⌚\u{fe0e}");
        }
        _ => panic!("not a completed write"),
    }
}

#[test]
fn real_screen_owner_restore_matches_one_shot_narrow_oracle() {
    for mode in [Mode::Command, Mode::Output] {
        for track in [false, true] {
            let mut h = Host::new(mode);
            h.seed(true);
            h.owners.geometry.idle = Some((0, 5));
            h.owners.geometry.echo = Some((0, 5));
            let before = h.owners.geometry;
            let old_frame = h.vt.screen.archive_frost_rich_text_row(0);
            let tail = *h.vt.screen.grid.get(0, 1);
            let original_zone = h.owners.zones[0].clone();
            let epoch = h.owners.epoch;
            let mut i = RetractionInput::default();
            head(&mut h, &mut i, track);
            assert!(h.owners.zones[0].is_none() && h.owners.zones[1].is_none());
            let post_epoch = h.owners.epoch;
            assert!(matches!(contract(&mut h, &mut i, track), Outcome::Extended));
            assert_eq!(*h.vt.screen.grid.get(0, 1), tail);
            assert_eq!(h.text(), "⌚\u{fe0e}N");
            assert_eq!(
                NativeRichRow::live(&h.vt.screen.grid, 0, 8)
                    .unwrap()
                    .copy_columns(1..2, 64)
                    .unwrap(),
                "N"
            );
            assert_eq!(
                NativeRichRow::retained(&old_frame, 8)
                    .unwrap()
                    .copy_columns(0..2, 64)
                    .unwrap(),
                "AN"
            );
            assert_eq!(h.vt.screen.cursor_col, 1);
            assert!(!h.vt.screen.pending_wrap);
            assert_eq!(h.vt.screen.last_printed_char, Some('⌚'));
            assert_eq!(h.owners.zones[0], original_zone);
            assert!(h.owners.zones[1].is_none());
            assert_eq!(h.owners.index[0], [Owner { id: 1, span: 1..2 }]);
            assert!(h.owners.epoch > post_epoch && post_epoch > epoch);
            assert!(h.owners.dirty[0]);
            let mut oracle = Host::new(mode);
            oracle.seed(true);
            oracle.owners.geometry = before;
            let mut op = GraphicWrite::new(
                GraphicProfile::FrostLegacy,
                &oracle.vt.screen,
                '⌚',
                true,
                track,
                |_| 1,
            );
            while let Some(e) = op.step(&mut oracle.vt.screen) {
                oracle.native_effect(NativeEffect::Graphic(e));
            }
            assert_eq!(h.owners.geometry, oracle.owners.geometry);
            assert_eq!(h.owners.index[0], oracle.owners.index[0]);
            assert_eq!(
                h.vt.screen.grid[0].to_vec(),
                oracle.vt.screen.grid[0].to_vec()
            );
            NativeTerminal::feed_frost(&mut h, b"\x1b[6n", None);
            assert_eq!(h.replies, [b"\x1b[1;2R".to_vec()]);
        }
    }
}

#[test]
fn raw_utf8_and_truncation_are_not_rewound_across_actual_feed_partitions() {
    for size in [100, 3, 1] {
        let mut h = Host::new(Mode::Command);
        h.seed(false);
        h.raw.bytes = b"prefix".to_vec();
        h.raw.truncated = true;
        let mut i = RetractionInput::default();
        let mut scope = h.owners.scope;
        for part in "⌚\u{fe0e}".as_bytes().chunks(size) {
            let r = rt::feed(&mut h, part, None, &mut i, &mut scope);
            assert_eq!(r.refused + r.unsupported, 0);
        }
        assert_eq!(
            h.raw.bytes,
            [b"prefix".as_slice(), "⌚\u{fe0e}".as_bytes()].concat()
        );
        assert!(h.raw.truncated);
        assert_eq!(h.text(), "⌚\u{fe0e}N");
    }
}

#[test]
fn host_budget_and_multirow_owner_are_typed_refusals_without_restore() {
    for case in 0..3 {
        let mut h = Host::new(Mode::Command);
        h.seed(false);
        if case == 0 {
            h.owners.budget = 1;
        }
        if case == 1 {
            h.owners.remove(1);
            h.owners.add(
                0,
                Zone {
                    id: 1,
                    rows: h.owners.row_ids.to_vec(),
                    span: 1..2,
                },
            );
        }
        if case == 2 {
            for n in 1..3 {
                h.owners.add(
                    n,
                    Zone {
                        id: n as u64 + 1,
                        rows: vec![h.owners.row_ids[0]],
                        span: 3 + n..4 + n,
                    },
                );
            }
        }
        let mut i = RetractionInput::default();
        head(&mut h, &mut i, true);
        let cells = h.vt.screen.grid[0].to_vec();
        let epoch = h.owners.epoch;
        let geometry = h.owners.geometry;
        assert_refused(contract(&mut h, &mut i, true), Refusal::OwnerBudget);
        assert_eq!(h.vt.screen.grid[0].to_vec(), cells);
        assert_eq!(h.owners.epoch, epoch);
        assert_eq!(h.owners.geometry, geometry);
    }
}

#[test]
fn commit_split_bypass_grid_reset_and_owner_aba_fail_before_undo() {
    for bypass in [Bypass::Grid, Bypass::OwnerAba, Bypass::Reset] {
        let mut h = Host::new(Mode::Command);
        h.seed(false);
        let mut i = RetractionInput::default();
        head(&mut h, &mut i, true);
        h.bypass = bypass;
        assert_refused(contract(&mut h, &mut i, true), Refusal::StaleSource);
        assert!(h.owners.zones[0].is_none());
        match bypass {
            Bypass::Grid => assert_eq!(h.vt.screen.grid.get(0, 5).character, 'Z'),
            Bypass::Reset => assert_eq!(h.vt.screen.grid.get(0, 0).character, ' '),
            _ => {}
        }
    }
}

#[test]
fn epoch_exhaustion_never_wraps_or_resurrects_an_owner() {
    let mut h = Host::new(Mode::Command);
    h.seed(false);
    h.owners.epoch = u64::MAX - 2;
    let mut i = RetractionInput::default();
    head(&mut h, &mut i, true);
    assert_eq!(h.owners.epoch, u64::MAX);
    assert_refused(contract(&mut h, &mut i, true), Refusal::EpochExhausted);
    assert_eq!(h.owners.epoch, u64::MAX);
    assert!(h.owners.zones[0].is_none());
}

#[test]
fn source_mutation_before_selector_cannot_restore_old_annotations_or_cells() {
    let mut h = Host::new(Mode::Command);
    h.seed(false);
    let mut i = RetractionInput::default();
    head(&mut h, &mut i, true);
    h.vt.screen.grid.get_mut(0, 5).character = 'Z';
    let before = h.vt.screen.grid[0].to_vec();
    assert_refused(contract(&mut h, &mut i, true), Refusal::StaleSource);
    assert_eq!(h.vt.screen.grid[0].to_vec(), before);
    assert!(h.owners.zones[0].is_none());
}

#[test]
fn geometry_frontier_stays_typed_and_wide_state_is_not_silently_completed() {
    for case in 0..4 {
        let mut h = Host::new(Mode::Command);
        h.seed(false);
        if case == 0 {
            h.vt.screen.cursor_col = 6;
        }
        if case == 1 {
            h.vt.screen.insert_mode = true;
        }
        if case == 2 {
            h.vt.screen.use_alt_buffer = true;
        }
        if case == 3 {
            h.vt.screen.cursor_col = 0;
            NativeTerminal::write_frost(&mut h, '界', false);
            h.vt.screen.cursor_col = 0;
        }
        let mut i = RetractionInput::default();
        head(&mut h, &mut i, true);
        let before = h.vt.screen.grid[0].to_vec();
        assert_refused(contract(&mut h, &mut i, true), Refusal::Geometry);
        assert_eq!(h.vt.screen.grid[0].to_vec(), before);
    }
}

#[test]
fn fresh_print_serial_and_owner_incarnation_do_not_alias() {
    let mut h = Host::new(Mode::Command);
    h.seed(false);
    let mut i = RetractionInput::default();
    head(&mut h, &mut i, true);
    assert!(matches!(contract(&mut h, &mut i, true), Outcome::Extended));
    let first = h.seen.borrow()[0];
    i.invalidate();
    h.vt.screen.cursor_col = 0;
    head(&mut h, &mut i, true);
    let second = h.seen.borrow()[1];
    assert!(second.get() > first.get());
    let core_scope = h.owners.scope;
    h.owners.scope = NativeGraphemeInput::fresh_scope().unwrap();
    assert_refused(
        rt::write(&mut h, &mut i, core_scope, '\u{fe0e}', true).unwrap(),
        Refusal::StaleSource,
    );
    assert!(h.owners.zones[0].is_none());
}

#[test]
fn actual_feed_ris_invalidates_ticket_and_continues_under_fresh_scopes() {
    for size in [100, 3, 1] {
        let mut h = Host::new(Mode::Command);
        let owner = h.owners.scope;
        let mut scope = owner;
        let mut i = RetractionInput::default();
        for b in "⌚\x1bc⌚\u{fe0e}".as_bytes().chunks(size) {
            let r = rt::feed(&mut h, b, None, &mut i, &mut scope);
            assert_eq!(r.refused + r.unsupported, 0);
        }
        assert_ne!(scope, owner);
        assert_ne!(h.owners.scope, owner);
        assert_eq!(
            NativeRichRow::live_cluster(&h.vt.screen.grid, 0, 0),
            Some("⌚\u{fe0e}")
        );
        assert_eq!(h.vt.screen.cursor_col, 1);
    }
}

#[test]
fn source_budget_refuses_before_large_row_snapshot_can_be_armed() {
    let mut h = Host::new(Mode::Command);
    h.vt.screen = ScreenState::with_grids(
        TerminalGrid::with_row_ids(
            2,
            rt::MAX_SOURCE_COLUMNS + 1,
            RawRowId::allocate_process_unique,
        ),
        TerminalGrid::with_row_ids(
            2,
            rt::MAX_SOURCE_COLUMNS + 1,
            RawRowId::allocate_process_unique,
        ),
    );
    h.owners.row_ids = [
        h.vt.screen.grid.raw_row_id(0).unwrap(),
        h.vt.screen.grid.raw_row_id(1).unwrap(),
    ];
    h.seed(false);
    let mut i = RetractionInput::default();
    head(&mut h, &mut i, true);
    assert!(h.seen.borrow().is_empty());
    let before = h.vt.screen.grid[0].to_vec();
    assert_refused(contract(&mut h, &mut i, true), Refusal::SourceBudget);
    assert_eq!(h.vt.screen.grid[0].to_vec(), before);
}

#[test]
fn unrelated_finished_zone_is_not_replaced_by_a_global_checkpoint() {
    let mut h = Host::new(Mode::Command);
    h.seed(true);
    let z = Zone {
        id: 3,
        rows: vec![h.owners.row_ids[1]],
        span: 3..6,
    };
    h.owners.add(2, z.clone());
    let mut i = RetractionInput::default();
    head(&mut h, &mut i, true);
    assert!(matches!(contract(&mut h, &mut i, true), Outcome::Extended));
    assert_eq!(h.owners.zones[2], Some(z));
    assert_eq!(h.owners.index[1], [Owner { id: 3, span: 3..6 }]);
}

#[test]
fn intervening_control_is_not_a_completed_selector_or_owner_replay() {
    let mut h = Host::new(Mode::Command);
    h.seed(false);
    let mut i = RetractionInput::default();
    let mut scope = h.owners.scope;
    let r = rt::feed(
        &mut h,
        "⌚\x1b[31m\u{fe0e}".as_bytes(),
        None,
        &mut i,
        &mut scope,
    );
    assert_eq!(r.unsupported, 1);
    assert!(r.first_error.is_some());
    assert!(h.owners.zones[0].is_none());
    assert!(h.vt.screen.grid.get(0, 0).flags.wide());
}

#[test]
fn actual_idle_and_echo_endpoints_shrink_but_epochs_and_cache_do_not() {
    for mode in [Mode::Command, Mode::Output] {
        let mut h = Host::new(mode);
        h.seed(false);
        let mut i = RetractionInput::default();
        head(&mut h, &mut i, true);
        assert_eq!(
            if mode == Mode::Command {
                h.owners.geometry.idle
            } else {
                h.owners.geometry.echo
            },
            Some((0, 2))
        );
        let epoch = h.owners.epoch;
        let cache = h.owners.cache;
        assert!(matches!(contract(&mut h, &mut i, true), Outcome::Extended));
        assert_eq!(
            if mode == Mode::Command {
                h.owners.geometry.idle
            } else {
                h.owners.geometry.echo
            },
            Some((0, 1))
        );
        assert!(h.owners.epoch > epoch && h.owners.cache > cache);
        assert_eq!(h.owners.index[0], [Owner { id: 1, span: 1..2 }]);
    }
}

#[test]
fn refused_feed_still_records_exact_utf8_and_explicit_noncompletion() {
    for size in [100, 3, 1] {
        let mut h = Host::new(Mode::Command);
        h.seed(false);
        h.owners.budget = 1;
        let mut i = RetractionInput::default();
        let mut scope = h.owners.scope;
        let mut refused = 0;
        for bytes in "⌚\u{fe0e}".as_bytes().chunks(size) {
            let r = rt::feed(&mut h, bytes, None, &mut i, &mut scope);
            assert_eq!(r.unsupported, 0);
            refused += r.refused;
            if let Some(r) = r.first_refusal {
                assert_eq!(r.reason, Refusal::OwnerBudget);
                assert_eq!(r.extension.text(), "⌚\u{fe0e}");
            }
        }
        assert_eq!(refused, 1);
        assert_eq!(h.raw.bytes, "⌚\u{fe0e}".as_bytes());
        assert!(h.vt.screen.grid.get(0, 0).flags.wide());
        assert!(h.owners.zones[0].is_none());
    }
}

#[test]
fn ambiguous_overlapping_finished_owners_are_not_reconstructed() {
    let mut h = Host::new(Mode::Command);
    h.seed(false);
    h.owners.add(
        1,
        Zone {
            id: 2,
            rows: vec![h.owners.row_ids[0]],
            span: 1..2,
        },
    );
    let mut i = RetractionInput::default();
    head(&mut h, &mut i, true);
    let cells = h.vt.screen.grid[0].to_vec();
    assert_refused(contract(&mut h, &mut i, true), Refusal::OwnerShape);
    assert_eq!(h.vt.screen.grid[0].to_vec(), cells);
    assert!(h.owners.zones[0].is_none() && h.owners.zones[1].is_none());
}

#[test]
fn a_zone_covering_the_new_head_is_not_resurrected_just_for_its_tail() {
    let mut h = Host::new(Mode::Output);
    h.seed(false);
    h.owners.remove(1);
    h.owners.add(
        0,
        Zone {
            id: 1,
            rows: vec![h.owners.row_ids[0]],
            span: 0..2,
        },
    );
    let mut i = RetractionInput::default();
    head(&mut h, &mut i, true);
    assert!(matches!(contract(&mut h, &mut i, true), Outcome::Extended));
    assert_eq!(h.text(), "⌚\u{fe0e}N");
    assert!(h.owners.zones[0].is_none());
    assert!(h.owners.index[0].is_empty());
}

#[test]
fn restored_tail_keeps_its_original_cluster_link_and_frozen_copy() {
    use jterm_engine::native_graphemes::WriteOutcome;
    let mut h = Host::new(Mode::Output);
    h.vt.screen.grid.get_mut(0, 0).character = 'A';
    h.vt.screen.cursor_col = 1;
    h.vt.screen.current_bg = jterm_engine::Color::Indexed(4);
    h.vt.screen.current_hyperlink = jterm_engine::HyperlinkId::from_raw(7);
    h.vt.screen.current_flags.set_protected(true);
    let mut old = NativeGraphemeInput::default();
    let scope = h.owners.scope;
    assert!(matches!(
        NativeTerminal::write_frost_grapheme(&mut h, &mut old, scope, 'e', true).unwrap(),
        WriteOutcome::Scalar
    ));
    assert!(matches!(
        NativeTerminal::write_frost_grapheme(&mut h, &mut old, scope, '\u{301}', true).unwrap(),
        WriteOutcome::Extended
    ));
    h.vt.screen.cursor_col = 0;
    h.vt.screen.current_bg = jterm_engine::Color::Default;
    h.vt.screen.current_hyperlink = jterm_engine::HyperlinkId::NONE;
    h.vt.screen.current_flags.set_protected(false);
    h.owners.geometry = Geometry {
        mode: Mode::Output,
        idle: None,
        echo: None,
        command_row: None,
    };
    h.owners.add(
        0,
        Zone {
            id: 1,
            rows: vec![h.owners.row_ids[0]],
            span: 1..2,
        },
    );
    let tail = *h.vt.screen.grid.get(0, 1);
    let frozen = h.vt.screen.archive_frost_rich_text_row(0);
    let mut i = RetractionInput::default();
    head(&mut h, &mut i, true);
    assert!(matches!(contract(&mut h, &mut i, true), Outcome::Extended));
    assert_eq!(*h.vt.screen.grid.get(0, 1), tail);
    assert_eq!(
        NativeRichRow::live(&h.vt.screen.grid, 0, 8)
            .unwrap()
            .copy_columns(0..2, 64)
            .unwrap(),
        "⌚\u{fe0e}e\u{301}"
    );
    assert_eq!(
        NativeRichRow::retained(&frozen, 8)
            .unwrap()
            .copy_columns(0..2, 64)
            .unwrap(),
        "Ae\u{301}"
    );
    assert_eq!(h.owners.index[0], [Owner { id: 1, span: 1..2 }]);
}

#[test]
fn over_budget_zwj_restarts_without_retracting_or_duplicating_capture() {
    let prefix = "👩\u{200d}".repeat(9);
    let suffix = "💻\u{200d}🚀";
    let text = format!("{prefix}{suffix}!");
    for size in [text.len(), prefix.len(), 1] {
        let mut h = Host::new(Mode::Command);
        let mut input = RetractionInput::default();
        let mut scope = h.owners.scope;
        for part in text.as_bytes().chunks(size) {
            let report = rt::feed(&mut h, part, None, &mut input, &mut scope);
            assert_eq!(report.refused + report.unsupported, 0);
            assert!(!report.scope_exhausted);
        }
        let s = &h.vt.screen;
        assert_eq!((s.cursor_row, s.cursor_col), (0, 5));
        assert_eq!(
            NativeRichRow::live_cluster(&s.grid, 0, 0),
            Some(prefix.as_str())
        );
        assert_eq!(NativeRichRow::live_cluster(&s.grid, 0, 2), Some(suffix));
        let live = NativeRichRow::live(&s.grid, 0, 8).unwrap();
        assert_eq!(live.copy_columns(0..5, text.len()).unwrap(), text);
        assert_eq!(h.raw.bytes, text.as_bytes());
    }
}
