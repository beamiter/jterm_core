//! Toolkit-independent capture of a live or historical terminal viewport.

use std::{ops::Range, sync::Arc};

use jterm_engine::{
    colors::ColorState,
    frame::{CellFrame, Screen},
    history_reflow::{HistoryAnchor, HistoryLayout},
    retained_bytes::{RetainedBytes, RetainedBytesBudget},
    terminal::{HistoryPage, Terminal},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum HistoryCapture {
    Text,
    Paint,
    Canvas,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct HistoricalWindow {
    top: HistoryAnchor,
    rows: usize,
    layout: u64,
    pub history_rows: usize,
    history_tail: Option<u64>,
    live_revision: Option<u64>,
    palette_revision: u64,
    reverse_video: bool,
    capture: HistoryCapture,
}

impl HistoricalWindow {
    /// Number of rows to paint, including a possible lower edge row.
    /// This does not change the terminal grid or the scrollbar page size.
    pub fn paint_rows(self) -> usize {
        self.rows
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScrollTarget {
    Source(HistoryAnchor),
    FromTail(u64),
}

impl ScrollTarget {
    pub fn row(self, layout: &HistoryLayout) -> usize {
        match self {
            Self::Source(anchor) => layout.row_at(anchor),
            Self::FromTail(distance) => layout.len() - distance.min(layout.len() as u64) as usize,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ViewportRequest {
    pub top: Option<ScrollTarget>,
    pub painted_history: Option<HistoricalWindow>,
}

pub struct ViewportFrame {
    pub frame: CellFrame,
    pub live_margin_gaps: u128,
    pub colors: Option<(u64, Arc<ColorState>)>,
    pub extent: Range<u64>,
    pub history: Option<HistoryViewport>,
    pub evicted_anchor: bool,
}

pub struct HistoryViewport {
    pub layout: Arc<HistoryLayout>,
    pub anchor: HistoryAnchor,
    pub first: usize,
    pub window: HistoricalWindow,
    pub page: Option<HistoryPage>,
}

impl ViewportFrame {
    pub fn reserve_delivery(&self, budget: &Arc<RetainedBytesBudget>) -> Option<RetainedBytes> {
        let history_bytes = self
            .history
            .as_ref()
            .and_then(|history| history.page.as_ref())
            .map_or(0, HistoryPage::retained_delivery_bytes);
        budget.reserve(
            self.frame
                .retained_delivery_bytes()
                .saturating_add(history_bytes),
        )
    }
}

impl ViewportRequest {
    pub fn capture(
        self,
        terminal: &Terminal,
        exited: bool,
    ) -> Result<Option<ViewportFrame>, String> {
        self.capture_with_history(terminal, exited, HistoryCapture::Text)
    }

    /// Capture a viewport for painting. Delivered history pages carry rows
    /// and resources with an empty preassembled copy-text buffer.
    pub fn capture_for_paint(
        self,
        terminal: &Terminal,
        exited: bool,
    ) -> Result<Option<ViewportFrame>, String> {
        self.capture_with_history(terminal, exited, HistoryCapture::Paint)
    }

    /// A fractional pixel offset reveals one additional row at the bottom.
    /// The row can be archived or live. Account for it in both the delivery
    /// budget and the window key so that cached pages never alias a shorter one.
    pub fn capture_for_canvas(
        self,
        terminal: &Terminal,
        exited: bool,
    ) -> Result<Option<ViewportFrame>, String> {
        self.capture_with_history(terminal, exited, HistoryCapture::Canvas)
    }

    fn capture_with_history(
        self,
        terminal: &Terminal,
        exited: bool,
        capture: HistoryCapture,
    ) -> Result<Option<ViewportFrame>, String> {
        if terminal.publication_held() && !exited {
            return Ok(None);
        }
        let frame = terminal.frame()?;
        let colors = terminal.paint_colors();
        let extent = terminal.history_extent();
        let top = self.top.filter(|_| frame.stamp().screen == Screen::Primary);
        let evicted_anchor =
            matches!(top, Some(ScrollTarget::Source(anchor)) if anchor.row < extent.start);
        let history = top
            .filter(|_| !extent.is_empty())
            .map(|target| {
                let palette_revision = colors.as_ref().map_or(0, |(revision, _)| *revision);
                self.capture_history(terminal, &frame, &extent, target, palette_revision, capture)
            })
            .transpose()?
            .flatten();
        Ok(Some(ViewportFrame {
            live_margin_gaps: frame.synthetic_wrap_gaps(),
            frame,
            colors,
            extent,
            history,
            evicted_anchor,
        }))
    }

    fn capture_history(
        self,
        terminal: &Terminal,
        frame: &CellFrame,
        extent: &Range<u64>,
        target: ScrollTarget,
        palette_revision: u64,
        capture: HistoryCapture,
    ) -> Result<Option<HistoryViewport>, String> {
        let layout = terminal.history_layout()?;
        let first = target.row(&layout);
        let Some(top) = layout.anchor_at(first) else {
            return Ok(None);
        };
        // Preserve the original source column across successive widths.
        let anchor = match target {
            ScrollTarget::Source(anchor) if anchor.row >= extent.start => anchor,
            _ => top,
        };
        let available = layout.len() - first;
        let rows = frame.rows().len() + usize::from(capture == HistoryCapture::Canvas);
        let window = HistoricalWindow {
            top,
            rows,
            layout: frame.stamp().layout,
            history_rows: available.min(rows),
            history_tail: (available <= rows).then_some(extent.end),
            live_revision: (available < rows).then(|| frame.stamp().revision),
            palette_revision,
            reverse_video: frame.reverse_video(),
            capture,
        };
        let page = (self.painted_history != Some(window))
            .then(|| match capture {
                HistoryCapture::Text => {
                    terminal.projected_history_viewport_page(&layout, first, window.history_rows)
                }
                HistoryCapture::Canvas => {
                    terminal.projected_history_canvas_rows(&layout, first, window.history_rows)
                }
                HistoryCapture::Paint => {
                    terminal.projected_history_viewport_rows(&layout, first, window.history_rows)
                }
            })
            .transpose()?;
        Ok(Some(HistoryViewport {
            layout,
            anchor,
            first,
            window,
            page,
        }))
    }
}

#[cfg(test)]
#[test]
fn a_palette_change_invalidates_a_pinned_historical_page() {
    let mut terminal = Terminal::new(2, 12).unwrap();
    terminal.set_color_defaults(Default::default());
    terminal.feed(b"one\r\ntwo\r\nthree\r\nfour\r\n").unwrap();
    let request = ViewportRequest {
        top: Some(ScrollTarget::FromTail(3)),
        painted_history: None,
    };
    let first = request
        .capture(&terminal, false)
        .unwrap()
        .unwrap()
        .history
        .unwrap();
    let first_page = first.page.as_ref().unwrap();
    let request = ViewportRequest {
        top: Some(ScrollTarget::Source(first.anchor)),
        painted_history: Some(first.window),
    };
    terminal.feed(b"\x1b]11;?\x07").unwrap();
    assert!(request
        .capture(&terminal, false)
        .unwrap()
        .unwrap()
        .history
        .unwrap()
        .page
        .is_none());
    terminal.feed(b"\x1b]11;#102030\x07").unwrap();
    let recolored = request
        .capture(&terminal, false)
        .unwrap()
        .unwrap()
        .history
        .unwrap()
        .page
        .unwrap();
    assert!(Arc::ptr_eq(
        &first_page.row(0).unwrap().cells,
        &recolored.row(0).unwrap().cells,
    ));
    assert_eq!(
        recolored.paint_colors().unwrap().background_override(),
        Some((0x10, 0x20, 0x30)),
    );
}

#[cfg(test)]
#[test]
fn reverse_video_invalidates_a_colorless_historical_page() {
    let mut terminal = Terminal::new(2, 12).unwrap();
    terminal.feed(b"one\r\ntwo\r\nthree\r\nfour\r\n").unwrap();
    let first = ViewportRequest {
        top: Some(ScrollTarget::FromTail(3)),
        painted_history: None,
    }
    .capture(&terminal, false)
    .unwrap()
    .unwrap();
    assert!(first.colors.is_none());
    let history = first.history.unwrap();
    let request = ViewportRequest {
        top: Some(ScrollTarget::Source(history.anchor)),
        painted_history: Some(history.window),
    };
    assert!(request
        .capture(&terminal, false)
        .unwrap()
        .unwrap()
        .history
        .unwrap()
        .page
        .is_none());
    terminal.feed(b"\x1b[?5h").unwrap();
    let reversed = request.capture(&terminal, false).unwrap().unwrap();
    assert!(reversed.frame.reverse_video());
    assert!(reversed.history.unwrap().page.is_some());
}

#[cfg(test)]
#[test]
fn live_viewport_uses_the_wrap_provenance_of_its_exact_frame() {
    let mut terminal = Terminal::new(3, 6).unwrap();
    let request = ViewportRequest {
        top: None,
        painted_history: None,
    };
    terminal.feed("abcde界Z".as_bytes()).unwrap();
    let before = request.capture(&terminal, false).unwrap().unwrap();
    assert_eq!(before.live_margin_gaps, 1);
    assert_eq!(before.live_margin_gaps, terminal.live_margin_gaps());

    terminal.feed(b"\r\nx\r\ny\r\n").unwrap();
    let after = request.capture(&terminal, false).unwrap().unwrap();
    assert_eq!(after.live_margin_gaps, 0);
    assert_eq!(after.live_margin_gaps, terminal.live_margin_gaps());
    assert_eq!(before.live_margin_gaps, before.frame.synthetic_wrap_gaps());
}

#[cfg(test)]
#[test]
fn paint_and_text_windows_share_rows_without_reusing_the_wrong_payload() {
    use jterm_engine::grid::Color;

    let mut terminal = Terminal::new(2, 6).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    let link = "https://example.test/history";
    terminal.enable_hyperlinks(|_, target| target == "https://example.test/history");
    terminal.set_color_defaults(Default::default());
    terminal
        .feed(
            "\x1b]8;;https://example.test/history\x07a\x1b[4;58;2;9;8;7me\u{301}\x1b[0mcde界Z\x1b]8;;\x07\r\nnext\r\n"
                .as_bytes(),
        )
        .unwrap();
    terminal.resize(2, 4).unwrap();
    let anchor = terminal.history_layout().unwrap().anchor_at(0).unwrap();
    let first = ViewportRequest {
        top: Some(ScrollTarget::Source(anchor)),
        painted_history: None,
    };
    let text = first.capture(&terminal, false).unwrap().unwrap();
    let text_history = text.history.as_ref().unwrap();
    let text_page = text_history.page.as_ref().unwrap();
    assert_eq!(text_page.text, "ae\u{301}cde界Z");

    let change_to_paint = ViewportRequest {
        painted_history: Some(text_history.window),
        ..first
    };
    let paint = change_to_paint
        .capture_for_paint(&terminal, false)
        .unwrap()
        .unwrap();
    let history = paint.history.as_ref().unwrap();
    let page = history.page.as_ref().unwrap();
    assert!(history.window != text_history.window);
    assert_eq!(history.anchor, text_history.anchor);
    assert_eq!(history.first, text_history.first);
    assert_eq!(page.revision, text_page.revision);
    assert_eq!(page.row_count, 2);
    assert_eq!(page.text.capacity(), 0);
    assert_eq!(paint.frame.stamp(), text.frame.stamp());
    assert_eq!(paint.extent, text.extent);
    assert_eq!(paint.live_margin_gaps, text.live_margin_gaps);
    for row in 0..page.row_count {
        assert!(Arc::ptr_eq(
            &page.row(row).unwrap().cells,
            &text_page.row(row).unwrap().cells,
        ));
    }
    assert_eq!(page.cluster_text(0, 1), Some("e\u{301}"));
    assert_eq!(page.underline_color(0, 1), Some(Color::Rgb(9, 8, 7)));
    let wide = &page.row(1).unwrap().cells;
    assert!(wide[1].flags.wide() && wide[2].flags.wide_continuation());
    assert_eq!(page.hyperlink_target(wide[1].hyperlink_id), Some(link));
    assert!(std::ptr::eq(
        page.paint_colors().unwrap(),
        text_page.paint_colors().unwrap(),
    ));
    assert_eq!(
        page.selection_text(0, 0, page.row_count, 0).unwrap(),
        text_page.text,
    );
    assert_eq!(
        page.copy_offsets_utf16().unwrap(),
        text_page.copy_offsets_utf16().unwrap(),
    );

    let same_paint = ViewportRequest {
        painted_history: Some(history.window),
        ..first
    };
    assert!(same_paint
        .capture_for_paint(&terminal, false)
        .unwrap()
        .unwrap()
        .history
        .unwrap()
        .page
        .is_none());
    let restored = same_paint.capture(&terminal, false).unwrap().unwrap();
    let restored_history = restored.history.as_ref().unwrap();
    let restored_page = restored_history.page.as_ref().unwrap();
    assert!(restored_history.window == text_history.window);
    assert_eq!(restored_page.text, text_page.text);
    assert!(Arc::ptr_eq(
        &page.row(1).unwrap().cells,
        &restored_page.row(1).unwrap().cells,
    ));

    // Overlap installs per-row hyperlink summaries lazily. Compare two
    // captures after those summaries have been cached.
    assert_eq!(
        restored_page.retained_delivery_bytes(),
        page.retained_delivery_bytes() + restored_page.text.capacity(),
    );
    let charged = paint.frame.retained_delivery_bytes() + page.retained_delivery_bytes();
    let budget = Arc::new(RetainedBytesBudget::new(charged));
    let lease = paint.reserve_delivery(&budget).unwrap();
    assert_eq!(budget.usage().retained_bytes, charged);
    drop(lease);
    assert_eq!(budget.usage().retained_bytes, 0);
    assert!(restored.reserve_delivery(&budget).is_none());
}

#[test]
fn canvas_edge_row_respects_the_live_seam_and_cache_identity() {
    let mut terminal = Terminal::new(3, 12).unwrap();
    terminal.feed(b"a\r\nb\r\nc\r\nd\r\ne\r\nf\r\ng").unwrap();
    let mut request = ViewportRequest {
        top: Some(ScrollTarget::FromTail(4)),
        painted_history: None,
    };
    let regular = request
        .capture_for_paint(&terminal, false)
        .unwrap()
        .unwrap();
    request.painted_history = Some(regular.history.unwrap().window);
    let canvas = request
        .capture_for_canvas(&terminal, false)
        .unwrap()
        .unwrap();
    assert_eq!(canvas.frame.rows().len(), 3);
    let history = canvas.history.unwrap();
    assert_eq!(history.window.paint_rows(), 4);
    assert_eq!(history.page.unwrap().row_count, 4);
    request.painted_history = Some(history.window);
    let repeated = request
        .capture_for_canvas(&terminal, false)
        .unwrap()
        .unwrap();
    assert!(repeated.history.unwrap().page.is_none());
    request.top = Some(ScrollTarget::FromTail(1));
    let seam = request
        .capture_for_canvas(&terminal, false)
        .unwrap()
        .unwrap();
    let history = seam.history.unwrap();
    assert_eq!(history.window.history_rows, 1);
    assert_eq!(history.window.paint_rows(), 4);
    assert_eq!(seam.frame.rows().len(), 3);
}

#[cfg(test)]
#[test]
fn tallest_grid_keeps_a_bounded_extra_paint_row() {
    let mut terminal = Terminal::new(128, 12).unwrap();
    terminal.feed(&b"test\r\n".repeat(300)).unwrap();
    let request = ViewportRequest {
        top: Some(ScrollTarget::FromTail(150)),
        painted_history: None,
    };
    let canvas = request
        .capture_for_canvas(&terminal, false)
        .unwrap()
        .unwrap();
    let history = canvas.history.unwrap();
    let page = history.page.unwrap();
    assert_eq!(page.row_count, 129);
    assert!(page.has_uncertain_reference_boundary(128));
    assert!(terminal
        .projected_history_viewport_rows(&history.layout, 0, 129)
        .is_err());
    assert!(terminal
        .projected_history_canvas_rows(&history.layout, 0, 130)
        .is_err());
}

#[cfg(test)]
#[test]
fn canvas_overscan_preserves_existing_rows_after_reflow() {
    let mut terminal = Terminal::new(128, 127).unwrap();
    let input = (0..480)
        .map(|i| format!("row{i:04} {} 界e\u{301}🙂 \x1b[31mred\x1b[0m\r\n", "abc".repeat(42)))
        .collect::<String>();
    for packet in input.as_bytes().chunks(4096) {
        terminal.feed(packet).unwrap();
    }
    let mut checked = 0;
    let mut full_edges = 0;
    for width in [127, 61, 127] {
        terminal.resize(128, width).unwrap();
        for distance in [1, 127, 128, 129, 180] {
            let request = ViewportRequest { top: Some(ScrollTarget::FromTail(distance)), painted_history: None };
            let regular = request.capture_for_paint(&terminal, false).unwrap().unwrap();
            let canvas = request.capture_for_canvas(&terminal, false).unwrap().unwrap();
            assert_eq!(regular.frame.rows().len(), 128);
            assert_eq!(canvas.frame.rows().len(), 128);
            let rp = regular.history.unwrap().page.unwrap();
            let cp = canvas.history.unwrap().page.unwrap();
            let retained = usize::try_from(distance).unwrap();
            assert_eq!(rp.row_count, retained.min(128));
            assert_eq!(cp.row_count, retained.min(129));
            for i in 0..rp.row_count {
                assert_eq!(&*rp.row(i).unwrap().cells, &*cp.row(i).unwrap().cells);
                assert_eq!(rp.has_uncertain_reference_boundary(i), cp.has_uncertain_reference_boundary(i));
                checked += 1;
            }
            if cp.row_count == 129 {
                assert!(cp.row(128).is_some() && cp.has_uncertain_reference_boundary(128));
                full_edges += 1;
            }
        }
    }
    assert_eq!(checked, 1536);
    assert_eq!(full_edges, 6);
    println!("CANVAS_REFLOW width_transitions=3 offsets=15 unchanged_rows={checked} bounded_edge_pages={full_edges}");
}
