//! Paint-only projection for terminal wire version 3.

use crate::terminal::{
    self as protocol, ChangedRow, CursorShape as WireCursorShape, RgbColor, Update, WireCell,
    WireDelta, WireFrame,
};
use jterm_engine::{
    colors::{ColorState, Rgb, TerminalDefaultColors},
    frame::CellFrame,
    Color, CursorShape, StyleFlags, TerminalCell,
};

/// Check the grid and return its wire (revision, layout) without allocating rows.
/// A producer can use this before deciding whether a snapshot is due.
pub fn snapshot_stamp(frame: &CellFrame) -> Result<(u32, u32), String> {
    validate_grid(frame)?;
    let revision = revision(frame.stamp().revision)?;
    let layout = u32::try_from(frame.stamp().layout).map_err(|_| "layout exhausted")?;
    Ok((revision, layout))
}

/// Resolve a host-owned immutable frame into paint-only values. No ANSI reaches JS.
pub fn from_engine(frame: &CellFrame, session: &str, epoch: u32) -> Result<WireFrame, String> {
    project_frame::<false>(frame, session, epoch)
}

/// Build a read-only observation without copying concealed text into wire cells.
/// Preserve the geometry and rendition of each head and its continuation cells.
pub fn from_engine_for_observation(
    frame: &CellFrame,
    session: &str,
    epoch: u32,
) -> Result<WireFrame, String> {
    project_frame::<true>(frame, session, epoch)
}

fn project_frame<const HIDE_CONCEALED: bool>(
    frame: &CellFrame,
    session: &str,
    epoch: u32,
) -> Result<WireFrame, String> {
    let (revision, layout) = snapshot_stamp(frame)?;
    let colors = cell_colors(frame);
    Ok(WireFrame {
        version: protocol::VERSION,
        session: session.into(),
        epoch,
        revision,
        layout,
        screen: Some(frame.stamp().screen.into()),
        cols: frame.cols(),
        rows: (0..frame.rows().len())
            .map(|index| wire_row::<HIDE_CONCEALED>(frame, index, colors))
            .collect(),
        cursor_row: frame.cursor().row,
        cursor_col: frame.cursor().col,
        cursor_visible: frame.cursor().visible,
        cursor_shape: cursor_shape(frame.cursor().shape),
        cursor_color: frame
            .paint_colors()
            .map(|colors| colors.effective_cursor().into()),
        pending_wrap: frame.cursor().pending_wrap,
    })
}
impl From<jterm_engine::frame::Screen> for protocol::Screen {
    fn from(screen: jterm_engine::frame::Screen) -> Self {
        match screen {
            jterm_engine::frame::Screen::Primary => Self::Primary,
            jterm_engine::frame::Screen::Alternate => Self::Alternate,
        }
    }
}

pub fn cursor_shape(shape: CursorShape) -> WireCursorShape {
    match shape {
        CursorShape::Block => WireCursorShape::Block,
        CursorShape::Underline => WireCursorShape::Underline,
        CursorShape::Beam => WireCursorShape::Beam,
    }
}

// Share v3's lossy style mapping and inverse handling between comparison
// and serialization. Other protocol versions can carry more attributes.
fn wire_attributes(flags: StyleFlags, column: usize, cols: usize) -> (u8, u8, u8) {
    let style = u8::from(flags.bold())
        | (u8::from(flags.italic()) << 1)
        | (u8::from(flags.underline() != jterm_engine::UnderlineStyle::None) << 2)
        | (u8::from(flags.strikethrough()) << 3)
        | (u8::from(flags.dim()) << 4);
    let rendition = (u8::from(flags.concealed()) * protocol::RENDITION_CONCEALED)
        | (u8::from(flags.overline()) * protocol::RENDITION_OVERLINE);
    (cell_width(flags, column, cols), style, rendition)
}

fn wire_colors<T>(
    cell: &TerminalCell,
    colors: Option<&ColorState>,
    resolve: impl Fn(Color, bool, Option<&ColorState>) -> T,
) -> (T, T) {
    let fg = resolve(cell.foreground, true, colors);
    let bg = resolve(cell.background, false, colors);
    if cell.flags.inverse() {
        (bg, fg)
    } else {
        (fg, bg)
    }
}

fn wire_row<const HIDE_CONCEALED: bool>(
    frame: &CellFrame,
    index: usize,
    colors: Option<&ColorState>,
) -> Vec<WireCell> {
    let cols = frame.cols();
    let mut clusters = frame.row_clusters(index);
    let mut next_cluster = clusters.next();
    frame.rows()[index]
        .cells
        .iter()
        .enumerate()
        .map(|(column, c)| {
            let (foreground, background) = wire_colors(c, colors, paint_color);
            let (width, style, rendition) = wire_attributes(c.flags, column, cols);
            // Consume hidden clusters too, so later visible clusters stay aligned.
            let cluster = match next_cluster {
                Some((at, text)) if at == column => {
                    next_cluster = clusters.next();
                    Some(text)
                }
                _ => None,
            };
            // Callers can construct a CellFrame with nonblank continuation cells.
            let text = if HIDE_CONCEALED && c.flags.concealed() {
                " ".into()
            } else if let Some(text) = cluster {
                text.to_owned()
            } else {
                c.character.to_string()
            };
            WireCell {
                text,
                foreground,
                background,
                width,
                style,
                rendition,
            }
        })
        .collect()
}

pub fn cell_width(flags: jterm_engine::StyleFlags, column: usize, cols: usize) -> u8 {
    if flags.wide_continuation() {
        0
    } else if flags.wide() && column + 1 < cols {
        2
    } else {
        1
    }
}

/// The compatibility renderer's initial colors, also used for OSC resets.
pub const WIRE_COLOR_DEFAULTS: TerminalDefaultColors = TerminalDefaultColors {
    foreground: (0xd9, 0xe5, 0xef),
    background: (0x11, 0x18, 0x20),
    cursor: (0x9a, 0xc6, 0xff),
    ansi: [
        (0x00, 0x00, 0x00),
        (0xcd, 0x31, 0x31),
        (0x0d, 0xbc, 0x79),
        (0xe5, 0xe5, 0x10),
        (0x24, 0x72, 0xc8),
        (0xbc, 0x3f, 0xbc),
        (0x11, 0xa8, 0xcd),
        (0xe5, 0xe5, 0xe5),
        (0x66, 0x66, 0x66),
        (0xf1, 0x4c, 0x4c),
        (0x23, 0xd1, 0x8b),
        (0xf5, 0xf5, 0x43),
        (0x3b, 0x8e, 0xea),
        (0xd6, 0x70, 0xd6),
        (0x29, 0xb8, 0xdb),
        (0xff, 0xff, 0xff),
    ],
};

static WIRE_COLORS: ColorState = ColorState::new(WIRE_COLOR_DEFAULTS);
static REVERSED_WIRE_COLORS: ColorState = ColorState::new(WIRE_COLOR_DEFAULTS.reversed_screen());

fn cell_colors(frame: &CellFrame) -> Option<&ColorState> {
    frame
        .paint_colors()
        .or_else(|| frame.reverse_video().then_some(&REVERSED_WIRE_COLORS))
}

const fn wire_palette() -> [[u8; 7]; 256] {
    let mut palette = [[0; 7]; 256];
    let levels = [0, 95, 135, 175, 215, 255];
    let mut index = 0;
    while index < 256 {
        palette[index] = if index < 16 {
            let (red, green, blue) = WIRE_COLOR_DEFAULTS.ansi[index];
            RgbColor(red, green, blue).hex_bytes()
        } else if index >= 232 {
            let gray = (8 + (index - 232) * 10) as u8;
            RgbColor(gray, gray, gray).hex_bytes()
        } else {
            let cube = index - 16;
            RgbColor(levels[cube / 36], levels[(cube / 6) % 6], levels[cube % 6]).hex_bytes()
        };
        index += 1;
    }
    palette
}

static WIRE_PALETTE: [&str; 256] = {
    static COLORS: [[u8; 7]; 256] = wire_palette();
    let mut palette = [""; 256];
    let mut index = 0;
    while index < palette.len() {
        palette[index] = match std::str::from_utf8(&COLORS[index]) {
            Ok(color) => color,
            Err(_) => panic!("wire palette must contain ASCII colors"),
        };
        index += 1;
    }
    palette
};

fn rgb_color((red, green, blue): Rgb) -> String {
    static PAIRS: [&str; 256] = {
        let mut pairs = [""; 256];
        let mut index = 0;
        while index < 256 {
            pairs[index] = match std::str::from_utf8(&protocol::HEX_PAIRS[index]) {
                Ok(pair) => pair,
                Err(_) => panic!("hex pairs must be ASCII"),
            };
            index += 1;
        }
        pairs
    };
    let mut result = String::with_capacity(7);
    result.push('#');
    result.push_str(PAIRS[usize::from(red)]);
    result.push_str(PAIRS[usize::from(green)]);
    result.push_str(PAIRS[usize::from(blue)]);
    result
}

pub fn color(c: Color, foreground: bool) -> String {
    paint_color(c, foreground, None)
}

/// Resolve the same captured paint as [`paint_color`] without allocating a CSS string.
pub fn paint_rgb(c: Color, foreground: bool, colors: Option<&ColorState>) -> RgbColor {
    let colors = colors.unwrap_or(&WIRE_COLORS);
    let default = if foreground {
        colors.effective_foreground()
    } else {
        colors.effective_background()
    };
    colors.resolve_color(c, default).into()
}

/// Resolve paint using the palette captured with the frame or history page.
pub fn paint_color(c: Color, foreground: bool, colors: Option<&ColorState>) -> String {
    match c {
        Color::Rgb(red, green, blue) => rgb_color((red, green, blue)),
        Color::Default => {
            let Some(colors) = colors else {
                return if foreground { "#d9e5ef" } else { "#111820" }.into();
            };
            let resolved = if foreground {
                colors.effective_foreground()
            } else {
                colors.effective_background()
            };
            let initial = if foreground {
                WIRE_COLOR_DEFAULTS.foreground
            } else {
                WIRE_COLOR_DEFAULTS.background
            };
            if resolved == initial {
                if foreground { "#d9e5ef" } else { "#111820" }.into()
            } else {
                rgb_color(resolved)
            }
        }
        _ => {
            let index = c.palette_index().expect("palette color");
            match colors {
                Some(colors) => {
                    if let Some(rgb) = colors.dynamic_palette[usize::from(index)] {
                        rgb_color(rgb)
                    } else if index >= 16
                        || colors.default_colors.ansi[usize::from(index)]
                            == WIRE_COLOR_DEFAULTS.ansi[usize::from(index)]
                    {
                        WIRE_PALETTE[usize::from(index)].to_owned()
                    } else {
                        rgb_color(colors.default_colors.ansi[usize::from(index)])
                    }
                }
                None => WIRE_PALETTE[index as usize].to_owned(),
            }
        }
    }
}

/// Compare rendered colors. A cursor-only change or an explicit override
/// equal to its inherited color never requires resending the cell rows.
pub fn same_cell_colors(before: Option<&ColorState>, after: Option<&ColorState>) -> bool {
    let before = before.unwrap_or(&WIRE_COLORS);
    let after = after.unwrap_or(&WIRE_COLORS);
    if std::ptr::eq(before, after) {
        return true;
    }
    if before.effective_foreground() != after.effective_foreground()
        || before.effective_background() != after.effective_background()
    {
        return false;
    }
    // Only resolve the palette when its representation actually changed.
    // An OSC 4 override can mask a theme edit or repeat a built-in color.
    (before.default_colors.ansi == after.default_colors.ansi
        && before.palette_overrides() == after.palette_overrides())
        || (0..=u8::MAX).all(|index| before.palette_color(index) == after.palette_color(index))
}

// Engine changes include wrapping, hyperlinks, underline colors and other
// data absent from v3. Check candidates without allocating strings or cells.
fn wire_row_changed(base: &CellFrame, frame: &CellFrame, index: usize, same_palette: bool) -> bool {
    let old = &base.rows()[index].cells;
    let new = &frame.rows()[index].cells;
    if !same_palette || !std::sync::Arc::ptr_eq(old, new) {
        let cols = frame.cols();
        let before = cell_colors(base);
        let after = cell_colors(frame);
        for (column, (a, b)) in old.iter().zip(new.iter()).enumerate() {
            if a.character != b.character
                || (a.flags != b.flags
                    && wire_attributes(a.flags, column, cols)
                        != wire_attributes(b.flags, column, cols))
            {
                return true;
            }
            if (!same_palette
                || a.foreground != b.foreground
                || a.background != b.background
                || a.flags.inverse() != b.flags.inverse())
                && wire_colors(a, before, paint_rgb) != wire_colors(b, after, paint_rgb)
            {
                return true;
            }
        }
    }
    // Multi-scalar heads can change even when the row's cell storage is shared.
    !base.row_clusters(index).eq(frame.row_clusters(index))
}

// A full replacement is sent as a standalone snapshot. Keep the common
// unchanged-palette path on the engine's sparse row comparison.
fn delta_rows(base: &CellFrame, frame: &CellFrame) -> Option<Vec<usize>> {
    let mut changed = base.changed_row_indices(frame).ok()?;
    let before = cell_colors(base);
    let after = cell_colors(frame);
    if same_cell_colors(before, after) {
        changed.retain(|&index| wire_row_changed(base, frame, index, true));
        return (changed.len() < frame.rows().len()).then_some(changed);
    }

    // V3 embeds resolved RGB values. Check palette slots outside the cell
    // loop and include unchanged raw rows that use a modified color.
    let before = before.unwrap_or(&WIRE_COLORS);
    let after = after.unwrap_or(&WIRE_COLORS);
    let foreground = before.effective_foreground() != after.effective_foreground();
    let background = before.effective_background() != after.effective_background();
    let palette: [bool; 256] = std::array::from_fn(|index| {
        before.palette_color(index as u8) != after.palette_color(index as u8)
    });
    let recolored = |color: Color, default_changed| match color {
        Color::Default => default_changed,
        _ => color
            .palette_index()
            .is_some_and(|i| palette[usize::from(i)]),
    };

    let dirty = &mut [false; protocol::MAX_ROWS][..frame.rows().len()];
    for index in changed.drain(..) {
        dirty[index] = true;
    }
    for (index, (dirty, row)) in dirty.iter_mut().zip(frame.rows()).enumerate() {
        *dirty = if *dirty {
            wire_row_changed(base, frame, index, false)
        } else {
            row.cells.iter().any(|cell| {
                recolored(cell.foreground, foreground) || recolored(cell.background, background)
            })
        };
    }
    if !dirty.contains(&false) {
        return None;
    }
    changed.extend((0..dirty.len()).filter(|&index| dirty[index]));
    Some(changed)
}

/// Produce a v3 snapshot or delta from immutable frames for a native producer.
/// Only rows whose v3 paint changed need to be sent. Apply cursor and revision
/// fields even when a delta contains no rows.
pub fn update(
    previous: Option<&CellFrame>,
    frame: &CellFrame,
    id: &str,
    epoch: u32,
) -> Result<Update, String> {
    validate_grid(frame)?;
    let Some((base, changed)) =
        previous.and_then(|base| delta_rows(base, frame).map(|rows| (base, rows)))
    else {
        return Ok(Update::Snapshot {
            frame: from_engine(frame, id, epoch)?,
        });
    };
    let colors = cell_colors(frame);
    let next = frame.stamp();
    let cursor = frame.cursor();
    Ok(Update::Delta {
        frame: WireDelta {
            version: protocol::VERSION,
            session: id.to_owned(),
            epoch,
            base_revision: revision(base.stamp().revision)?,
            revision: revision(next.revision)?,
            layout: u32::try_from(next.layout).map_err(|_| "layout exhausted")?,
            screen: Some(next.screen.into()),
            cursor_row: cursor.row,
            cursor_col: cursor.col,
            cursor_visible: cursor.visible,
            cursor_shape: cursor_shape(cursor.shape),
            cursor_color: frame
                .paint_colors()
                .map(|colors| colors.effective_cursor().into()),
            pending_wrap: cursor.pending_wrap,
            rows: changed
                .into_iter()
                .map(|index| ChangedRow {
                    index,
                    cells: wire_row::<false>(frame, index, colors),
                })
                .collect(),
        },
    })
}

pub fn validate_grid(frame: &CellFrame) -> Result<(), String> {
    let rows = frame.rows().len();
    let cols = frame.cols();
    if rows <= protocol::MAX_ROWS
        && cols <= protocol::MAX_COLUMNS
        && rows * cols <= protocol::MAX_CELLS
    {
        Ok(())
    } else {
        Err("terminal grid exceeds wire limit".into())
    }
}

pub(crate) fn revision(value: u64) -> Result<u32, String> {
    u32::try_from(value).map_err(|_| "revision exhausted".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_stamp_checks_wire_bounds_before_projecting_rows() {
        use jterm_engine::frame::{Limits, Stamp};

        let terminal = jterm_engine::terminal::Terminal::new(1, 4).unwrap();
        let base = terminal.frame().unwrap();
        let max = u64::from(u32::MAX);
        let frame = |revision, layout| {
            CellFrame::new(
                Stamp {
                    revision,
                    layout,
                    ..base.stamp()
                },
                base.cols(),
                base.shared_rows(),
                base.cursor(),
                Limits {
                    max_rows: 1,
                    max_cols: 4,
                    max_cells: 4,
                },
            )
            .unwrap()
        };
        let last = frame(max, max);
        assert_eq!(snapshot_stamp(&last), Ok((u32::MAX, u32::MAX)));
        for (bad, message) in [
            (frame(max + 1, 1), "revision exhausted"),
            (frame(1, max + 1), "layout exhausted"),
        ] {
            assert_eq!(snapshot_stamp(&bad).unwrap_err(), message);
            assert_eq!(from_engine(&bad, "pane", 1).unwrap_err(), message);
            assert_eq!(
                from_engine_for_observation(&bad, "pane", 1).unwrap_err(),
                message
            );
        }
    }

    #[test]
    fn observation_masks_concealed_text_even_in_a_custom_continuation() {
        use jterm_engine::frame::Limits;
        use std::sync::Arc;

        let mut terminal = jterm_engine::terminal::Terminal::new(1, 3).unwrap();
        terminal.feed("\x1b[8m界\x1b[28mZ".as_bytes()).unwrap();
        let base = terminal.frame().unwrap();
        let mut rows = base.shared_rows();
        let row = &mut Arc::make_mut(&mut rows)[0];
        let tail = &mut Arc::make_mut(&mut row.cells)[1];
        tail.character = 'x';
        tail.flags.set_concealed(true);
        let frame = CellFrame::new(
            base.stamp(),
            base.cols(),
            rows,
            base.cursor(),
            Limits {
                max_rows: 1,
                max_cols: 3,
                max_cells: 3,
            },
        )
        .unwrap();

        let rendered = from_engine(&frame, "test", 1).unwrap();
        assert_eq!(rendered.rows[0][1].width, 0);
        assert_eq!(rendered.rows[0][1].text, "x");
        let observed = from_engine_for_observation(&frame, "test", 1).unwrap();
        assert_eq!(observed.rows[0][1].width, 0);
        assert_eq!(observed.rows[0][1].text, " ");
        assert_eq!(observed.rows[0][2].text, "Z");
        assert!(!serde_json::to_string(&observed).unwrap().contains(r#""x""#));
    }

    #[test]
    fn observation_skips_concealed_clusters_and_keeps_later_visible_ones() {
        let mut terminal = jterm_engine::terminal::Terminal::new(3, 24).unwrap();
        terminal.enable_grapheme_clusters();
        let base = terminal.frame().unwrap();
        terminal
            .feed("\x1b[8;31ma\u{301}界👩\u{200d}💻\x1b[28me\u{301}秀".as_bytes())
            .unwrap();
        let frame = terminal.frame().unwrap();
        let rendered = from_engine(&frame, "test", 1).unwrap();
        let observed = from_engine_for_observation(&frame, "test", 1).unwrap();
        assert_eq!(rendered.rows[0][0].text, "a\u{301}");
        assert_eq!(rendered.rows[0][3].text, "👩\u{200d}💻");
        assert_eq!(observed.rows[0][5].text, "e\u{301}");
        let mut expected = rendered.clone();
        for cell in expected.rows.iter_mut().flatten() {
            if cell.rendition & protocol::RENDITION_CONCEALED != 0 {
                cell.text = " ".into();
            }
        }
        assert_eq!(observed, expected);
        assert_ne!(observed, rendered);
        let Update::Delta { frame: delta } = update(Some(&base), &frame, "test", 1).unwrap() else {
            panic!("expected a single changed row");
        };
        assert_eq!(delta.rows[0].cells, rendered.rows[0]);
    }

    #[test]
    fn v3_marks_screen_transitions_and_reads_older_unstamped_updates() {
        let mut term = jterm_engine::terminal::Terminal::new(3, 8).unwrap();
        let mut previous = None;
        for (bytes, screen, kind) in [
            (&b"P"[..], "primary", "snapshot"),
            (b"1", "primary", "delta"),
            (b"\x1b[?1049hA", "alternate", "snapshot"),
            (b"2", "alternate", "delta"),
            (b"\x1b[?1049l", "primary", "snapshot"),
        ] {
            term.feed(bytes).unwrap();
            let current = term.frame().unwrap();
            let projected = update(previous.as_ref(), &current, "pane", 1).unwrap();
            let mut json = serde_json::to_value(&projected).unwrap();
            assert_eq!(json["kind"], kind);
            assert_eq!(json["frame"]["screen"], screen);
            assert_eq!(json["frame"]["layout"], 1);
            json["frame"].as_object_mut().unwrap().remove("screen");
            let legacy: Update = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(serde_json::to_value(legacy).unwrap(), json);
            previous = Some(current);
        }
    }

    #[test]
    fn reverse_screen_reprojects_wire_rows_without_changing_cell_rendition() {
        for configured in [false, true] {
            let mut terminal = jterm_engine::terminal::Terminal::new(2, 8).unwrap();
            if configured {
                terminal.set_color_defaults(WIRE_COLOR_DEFAULTS);
            }
            terminal
                .feed(b"A\x1b[7mB\x1b[0;30;47mC\x1b[38;2;1;2;3;48;2;4;5;6mD")
                .unwrap();
            let normal = terminal.frame().unwrap();
            let original = from_engine(&normal, "test", 1).unwrap();

            terminal.feed(b"\x1b[?5h").unwrap();
            let reversed = terminal.frame().unwrap();
            assert_eq!(normal.rows(), reversed.rows());
            let Update::Snapshot { frame } = update(Some(&normal), &reversed, "test", 1).unwrap()
            else {
                panic!("screen color changes must reproject unchanged raw rows");
            };
            for (cell, expected) in frame.rows[0].iter().zip([
                ("#111820", "#d9e5ef"),
                ("#d9e5ef", "#111820"),
                ("#e5e5e5", "#000000"),
                ("#010203", "#040506"),
            ]) {
                assert_eq!(
                    (cell.foreground.as_str(), cell.background.as_str()),
                    expected
                );
            }
            assert_eq!(frame.rows[1][0].background, "#d9e5ef");
            assert_eq!(frame.cursor_color, original.cursor_color);
            assert_eq!(original.rows[0][0].foreground, "#d9e5ef");
            assert_eq!(original.rows[0][0].background, "#111820");

            terminal.feed(b"\x1b[?5l").unwrap();
            let restored = terminal.frame().unwrap();
            let Update::Snapshot { frame } = update(Some(&reversed), &restored, "test", 1).unwrap()
            else {
                panic!("restoring default colors must reproject the frame");
            };
            assert_eq!(frame.rows, original.rows);
        }
    }

    #[test]
    fn v3_uses_captured_palette_and_deltas_cursor_only_changes() {
        let mut terminal = jterm_engine::terminal::Terminal::new(2, 4).unwrap();
        terminal.set_color_defaults(WIRE_COLOR_DEFAULTS);
        terminal.feed(b"\x1b[31mA\x1b[0mB").unwrap();
        let base = terminal.frame().unwrap();
        terminal
            .feed(b"\x1b]4;1;#abcdef\x07\x1b]10;#112233;#445566;#778899\x07")
            .unwrap();
        let colored = terminal.frame().unwrap();
        assert_eq!(base.rows(), colored.rows());
        let Update::Snapshot { frame } = update(Some(&base), &colored, "test", 1).unwrap() else {
            panic!("palette changes must reproject unchanged raw rows");
        };
        assert_eq!(frame.rows[0][0].foreground, "#abcdef");
        assert_eq!(frame.rows[0][1].foreground, "#112233");
        assert_eq!(frame.rows[1][0].background, "#445566");
        assert_eq!(frame.cursor_color, Some((0x77, 0x88, 0x99).into()));
        assert_eq!(
            from_engine(&base, "test", 1).unwrap().rows[0][0].foreground,
            "#cd3131"
        );

        terminal.feed(b"\x1b]112\x07").unwrap();
        let reset = terminal.frame().unwrap();
        let Update::Delta { frame } = update(Some(&colored), &reset, "test", 1).unwrap() else {
            panic!("cursor-only changes should avoid row projection");
        };
        assert!(frame.rows.is_empty());
        assert_eq!(frame.cursor_color, Some(WIRE_COLOR_DEFAULTS.cursor.into()));
    }

    #[test]
    fn v3_preserves_grapheme_heads_in_snapshots_and_cluster_only_deltas() {
        let mut terminal = jterm_engine::terminal::Terminal::new(4, 16).unwrap();
        terminal.enable_grapheme_clusters();
        terminal
            .feed("ASCII\x1b[2;1He\u{301} ❤️ 👩\u{200d}💻\x1b[3;1Hx".as_bytes())
            .unwrap();
        let base = terminal.frame().unwrap();
        let snapshot = from_engine(&base, "test", 1).unwrap();
        assert_eq!(snapshot.rows[0][0].text, "A");
        let heads: Vec<_> = base.row_clusters(1).collect();
        assert_eq!(
            heads.iter().map(|(_, text)| *text).collect::<Vec<_>>(),
            ["e\u{301}", "❤️", "👩\u{200d}💻"]
        );
        for (column, text) in heads {
            assert_eq!(snapshot.rows[1][column].text, text);
            assert_eq!(
                snapshot.rows[1][column].width,
                cell_width(base.rows()[1].cells[column].flags, column, base.cols())
            );
            if snapshot.rows[1][column].width == 2 {
                assert_eq!(snapshot.rows[1][column + 1].width, 0);
                assert_eq!(snapshot.rows[1][column + 1].text, " ");
            }
        }
        terminal.feed("\u{301}".as_bytes()).unwrap();
        let next = terminal.frame().unwrap();
        assert_eq!(base.rows(), next.rows(), "only annotation text changed");
        let Update::Delta { frame: delta } = update(Some(&base), &next, "test", 1).unwrap() else {
            panic!("one changed cluster must remain a row delta");
        };
        assert_eq!(delta.rows.len(), 1);
        assert_eq!(delta.rows[0].index, 2);
        assert_eq!(delta.rows[0].cells[0].text, "x\u{301}");
        assert_eq!(delta.rows[0].cells[0].width, 1);
        assert_eq!(
            delta.rows[0].cells,
            from_engine(&next, "test", 1).unwrap().rows[2]
        );
    }

    fn original_color(c: jterm_engine::Color, foreground: bool) -> String {
        use jterm_engine::Color::*;
        let index = match c {
            Black => 0,
            Red => 1,
            Green => 2,
            Yellow => 3,
            Blue => 4,
            Magenta => 5,
            Cyan => 6,
            White => 7,
            BrightBlack => 8,
            BrightRed => 9,
            BrightGreen => 10,
            BrightYellow => 11,
            BrightBlue => 12,
            BrightMagenta => 13,
            BrightCyan => 14,
            BrightWhite => 15,
            Indexed(n) => n,
            Rgb(r, g, b) => return format!("#{r:02x}{g:02x}{b:02x}"),
            Default => return if foreground { "#d9e5ef" } else { "#111820" }.into(),
        };
        let palette = [
            "#000000", "#cd3131", "#0dbc79", "#e5e510", "#2472c8", "#bc3fbc", "#11a8cd", "#e5e5e5",
            "#666666", "#f14c4c", "#23d18b", "#f5f543", "#3b8eea", "#d670d6", "#29b8db", "#ffffff",
        ];
        if index < 16 {
            return palette[index as usize].into();
        }
        if index >= 232 {
            let n = 8 + (index - 232) * 10;
            return format!("#{n:02x}{n:02x}{n:02x}");
        }
        let n = index - 16;
        let levels = [0u8, 95, 135, 175, 215, 255];
        format!(
            "#{:02x}{:02x}{:02x}",
            levels[(n / 36) as usize],
            levels[((n / 6) % 6) as usize],
            levels[(n % 6) as usize]
        )
    }

    #[test]
    fn wire_colors_match_the_original_palette_and_rgb_format() {
        use jterm_engine::Color::*;
        let named = [
            Black,
            Red,
            Green,
            Yellow,
            Blue,
            Magenta,
            Cyan,
            White,
            BrightBlack,
            BrightRed,
            BrightGreen,
            BrightYellow,
            BrightBlue,
            BrightMagenta,
            BrightCyan,
            BrightWhite,
            Default,
        ];
        for foreground in [false, true] {
            for entry in named.into_iter().chain((0..=255).map(Indexed)) {
                let expected = original_color(entry, foreground);
                assert_eq!(color(entry, foreground), expected);
                let bytes = paint_rgb(entry, foreground, None).hex_bytes();
                assert_eq!(std::str::from_utf8(&bytes).unwrap(), expected);
            }
            for red in 0..=255 {
                for green in [0, 1, 15, 16, 127, 128, 254, 255] {
                    for blue in [0, 1, 15, 16, 127, 128, 254, 255] {
                        let entry = Rgb(red, green, blue);
                        let expected = original_color(entry, foreground);
                        assert_eq!(color(entry, foreground), expected);
                        let rgb = paint_rgb(entry, foreground, None);
                        assert_eq!(rgb.hex_bytes().as_slice(), expected.as_bytes());
                    }
                }
            }
        }
    }
    #[test]
    fn captured_palette_fast_paths_preserve_authored_and_dynamic_colors() {
        let mut state = ColorState::new(WIRE_COLOR_DEFAULTS);
        for authored in [false, true] {
            if authored {
                state.default_colors.foreground = (1, 2, 3);
                state.default_colors.background = (4, 5, 6);
                for (index, entry) in state.default_colors.ansi.iter_mut().enumerate() {
                    *entry = (index as u8, 33, 77);
                }
            }
            for overridden in [false, true] {
                if overridden {
                    state.dynamic_fg = Some(WIRE_COLOR_DEFAULTS.foreground);
                    state.dynamic_bg = Some((7, 8, 9));
                    for index in 0..=255u8 {
                        // Include explicit overrides equal to the standard value.
                        state.dynamic_palette[usize::from(index)] = Some(if index % 2 == 0 {
                            ColorState::new(WIRE_COLOR_DEFAULTS).palette_color(index)
                        } else {
                            (index, 88, 99)
                        });
                    }
                }
                for foreground in [false, true] {
                    let expected = if foreground {
                        state.effective_foreground()
                    } else {
                        state.effective_background()
                    };
                    assert_eq!(
                        paint_color(Color::Default, foreground, Some(&state)),
                        rgb_color(expected)
                    );
                    assert_eq!(
                        paint_rgb(Color::Default, foreground, Some(&state)),
                        expected.into()
                    );
                    for index in 0..=255u8 {
                        assert_eq!(
                            paint_color(Color::Indexed(index), foreground, Some(&state)),
                            rgb_color(state.palette_color(index))
                        );
                        assert_eq!(
                            paint_rgb(Color::Indexed(index), foreground, Some(&state)),
                            state.palette_color(index).into()
                        );
                    }
                    assert_eq!(
                        paint_color(Color::Rgb(12, 34, 56), foreground, Some(&state)),
                        "#0c2238"
                    );
                    assert_eq!(
                        paint_rgb(Color::Rgb(12, 34, 56), foreground, Some(&state)),
                        RgbColor(12, 34, 56)
                    );
                }
            }
            state.dynamic_fg = None;
            state.dynamic_bg = None;
            state.dynamic_palette = [None; 256];
        }
    }
}
