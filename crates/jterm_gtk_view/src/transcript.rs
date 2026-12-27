use crate::{EmbeddedTerminal, FindRegion, HistoryAnchor, Pty};
use jterm_engine::terminal::{Terminal, TranscriptAnchor};
use std::{cell::RefCell, collections::BTreeMap, ops::Range, rc::Rc};

const MAX_MATCH_BYTES: usize = 64 * 1024;

/// Both producers strip outside whitespace. The PTY snapshot can also keep
/// CRLF where GTK's logical rows contain LF. Require the complete remaining
/// text to agree. Substring search could land in a different repeated run.
fn verified_match(displayed: &str, scanned: &str, selected: Range<usize>) -> Option<Range<usize>> {
    let matched = scanned.get(selected.clone())?;
    if matched.is_empty() || matched.contains(['\n', '\r']) {
        return None;
    }
    let before = &scanned[..selected.start];
    let removed = before.matches("\r\n").count();
    let normalized = scanned.replace("\r\n", "\n");
    let expected = normalized.trim();
    if expected.is_empty() || displayed.trim() != expected {
        return None;
    }
    let prefix = normalized.len() - normalized.trim_start().len();
    let start = selected.start.checked_sub(removed + prefix)?;
    let base = displayed.len() - displayed.trim_start().len();
    let bytes = base + start..base + start + matched.len();
    (start + matched.len() <= expected.len() && displayed.get(bytes.clone())? == matched)
        .then_some(bytes)
}

/// Whether a zone was admitted from this session's lifecycle or re-rendered
/// from the application's persisted display snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranscriptZoneOrigin {
    Live,
    Restored,
}

/// Sources of one admitted command zone in the continuous primary screen.
/// An empty half-open range describes a boundary that drew no cells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptZone {
    pub origin: TranscriptZoneOrigin,
    pub prompt: Range<TranscriptAnchor>,
    pub input: Range<TranscriptAnchor>,
    pub output: Range<TranscriptAnchor>,
}

/// One visible row belonging to a verified transcript source span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscriptRowChrome {
    pub id: u64,
    pub row: usize,
    pub heading: bool,
    pub completed: bool,
    /// First clear column at the right edge. Images and an unknown paint
    /// geometry make a badge inadmissible on the row.
    pub blank_tail: Option<usize>,
}

struct PendingZone {
    origin: TranscriptZoneOrigin,
    id: u64,
    prompt: TranscriptAnchor,
    input: Option<TranscriptAnchor>,
    output: Option<TranscriptAnchor>,
}

#[derive(Default)]
struct Zones {
    pending: Option<PendingZone>,
    completed: BTreeMap<u64, TranscriptZone>,
}

/// The same terminal and PTY remain mounted through prompt, command and
/// alternate-screen activity. The host admits shell lifecycle markers and
/// passes their record IDs here. Guest output cannot insert a zone itself.
pub struct TranscriptView<P: Pty> {
    terminal: Rc<EmbeddedTerminal<P>>,
    zones: RefCell<Zones>,
}

impl<P: Pty> TranscriptView<P> {
    pub fn new(terminal: Rc<EmbeddedTerminal<P>>) -> Self {
        terminal.enable_transcript_sources();
        Self {
            terminal,
            zones: RefCell::default(),
        }
    }

    pub fn cursor(&self) -> Option<TranscriptAnchor> {
        self.terminal.inspect(Terminal::transcript_cursor)
    }

    pub fn begin_prompt(&self, id: u64) {
        self.begin_zone(id, TranscriptZoneOrigin::Live);
    }

    pub fn begin_restored_prompt(&self, id: u64) {
        self.begin_zone(id, TranscriptZoneOrigin::Restored);
    }

    fn begin_zone(&self, id: u64, origin: TranscriptZoneOrigin) {
        let cursor = self.cursor();
        let mut zones = self.zones.borrow_mut();
        zones.pending = cursor.map(|prompt| PendingZone {
            id,
            origin,
            prompt,
            input: None,
            output: None,
        });
    }

    pub fn end_prompt(&self) {
        if let Some(zone) = self.zones.borrow_mut().pending.as_mut() {
            zone.input = self.cursor();
        }
    }

    pub fn begin_output(&self, id: Option<u64>) {
        let mut zones = self.zones.borrow_mut();
        if let Some(zone) = zones.pending.as_mut().filter(|zone| id == Some(zone.id)) {
            zone.output = self.cursor();
        } else {
            zones.pending = None;
        }
    }

    pub fn end_output(&self, id: Option<u64>, limit: usize) {
        let mut zones = self.zones.borrow_mut();
        let Some(pending) = zones.pending.take().filter(|zone| id == Some(zone.id)) else {
            return;
        };
        let (Some(input), Some(output), Some(end)) = (pending.input, pending.output, self.cursor())
        else {
            return;
        };
        let completed = TranscriptZone {
            origin: pending.origin,
            prompt: pending.prompt..input,
            input: input..output,
            output: output..end,
        };
        if limit != 0 && self.coordinates(&completed).is_some() {
            zones.completed.insert(pending.id, completed);
        }
        while zones.completed.len() > limit {
            zones.completed.pop_first();
        }
    }

    pub fn retire(&self, ids: &[u64]) {
        let mut zones = self.zones.borrow_mut();
        for id in ids {
            zones.completed.remove(id);
        }
    }

    pub fn source_zone(&self, id: u64) -> Option<TranscriptZone> {
        let zone = self.zones.borrow().completed.get(&id)?.clone();
        self.coordinates(&zone)?;
        Some(zone)
    }

    pub fn output_text(&self, id: u64) -> Option<String> {
        let zone = self.zones.borrow().completed.get(&id)?.clone();
        let [_, _, start, end] = self.coordinates(&zone)?;
        self.terminal
            .inspect(|terminal| terminal.primary_text_range(start, end).ok())
    }

    /// The exact visual row where the retained command began. The heading
    /// can still be shown when other ends of the range have been clipped or
    /// discarded. The full source range independently verifies all endpoints.
    pub fn zone_scroll_row(&self, id: u64) -> Option<usize> {
        let start = self.heading(id)?;
        self.terminal
            .inspect(|terminal| Some(terminal.history_layout().ok()?.row_at(start)))
    }

    pub fn reveal_zone(&self, id: u64) -> bool {
        self.heading(id)
            .is_some_and(|start| self.terminal.reveal_transcript_source(start))
    }

    /// Reveal the selected match only if the entire retained field still
    /// agrees with its source zone. A clipped snapshot, changed presentation,
    /// expired layout or over-budget scan leaves the original position intact.
    pub fn reveal_zone_match(
        &self,
        id: u64,
        is_output: bool,
        scanned: &str,
        selected: Range<usize>,
    ) -> bool {
        use std::time::{Duration, Instant};
        if scanned.len() > MAX_MATCH_BYTES || selected.is_empty() {
            return false;
        }
        let Some(zone) = self.source_zone(id) else {
            return false;
        };
        let range = if is_output { zone.output } else { zone.input };
        let deadline = Instant::now() + Duration::from_millis(24);
        let Some(snapshot) = self.terminal.find_snapshot(
            FindRegion::CommandSpan {
                start: range.start,
                end: range.end,
            },
            MAX_MATCH_BYTES,
            &mut || Instant::now() >= deadline,
        ) else {
            return false;
        };
        let [window] = snapshot.windows.as_slice() else {
            return false;
        };
        if snapshot.incomplete {
            return false;
        }
        let Some(hit) = verified_match(window.text(), scanned, selected)
            .and_then(|bytes| window.match_at(bytes))
        else {
            return false;
        };
        self.terminal.show_find(&snapshot.frame, Rc::from([hit]), 0)
    }

    /// Redraw decorations after the same frame has reached the text and image layers.
    pub fn on_painted(&self, observer: impl Fn() + 'static) -> bool {
        self.terminal.when_transcript_painted(observer)
    }

    pub fn painted_zone_rows(&self) -> Vec<TranscriptRowChrome> {
        self.terminal
            .with_painted_transcript(|terminal, viewport| {
                let zones = self.zones.borrow();
                let mut rows = vec![None; viewport.rows];
                let mut mark =
                    |id, completed, start: TranscriptAnchor, end: Option<TranscriptAnchor>| {
                        let Some(start) = terminal.locate_transcript_source(start) else {
                            return;
                        };
                        let Some((first, _)) = viewport.locate(start) else {
                            return;
                        };
                        let last = end
                            .and_then(|end| terminal.locate_transcript_source(end))
                            .filter(|end| *end >= start)
                            .and_then(|end| viewport.locate(end))
                            .map_or(first, |(row, boundary)| {
                                row.saturating_sub(usize::from(boundary)).max(first)
                            });
                        let top = viewport.top;
                        let bottom = top + viewport.rows;
                        for row in first.max(top)..last.saturating_add(1).min(bottom) {
                            let row_index = row - top;
                            rows[row_index].get_or_insert_with(|| TranscriptRowChrome {
                                id,
                                row: row_index,
                                heading: row == first,
                                completed,
                                blank_tail: viewport.blank_tail(row_index),
                            });
                        }
                    };
                // Later command boundaries own a row shared by two zones.
                if let Some(pending) = &zones.pending {
                    mark(
                        pending.id,
                        false,
                        pending.prompt,
                        terminal.transcript_cursor(),
                    );
                }
                for (&id, zone) in zones.completed.iter().rev() {
                    mark(id, true, zone.prompt.start, Some(zone.output.end));
                }
                rows.into_iter().flatten().collect()
            })
            .unwrap_or_default()
    }

    fn heading(&self, id: u64) -> Option<HistoryAnchor> {
        let start = self.zones.borrow().completed.get(&id)?.prompt.start;
        self.terminal
            .inspect(|terminal| terminal.locate_transcript_source(start))
    }

    /// GTK widget-relative hit testing for the actual painted frame. A
    /// pending repaint has no source result until the matching frame arrives.
    pub fn source_at(&self, x: f64, y: f64) -> Option<TranscriptAnchor> {
        self.terminal.painted_transcript_source(x, y)
    }

    fn coordinates(&self, zone: &TranscriptZone) -> Option<[HistoryAnchor; 4]> {
        self.terminal.inspect(|terminal| {
            let start = terminal.locate_transcript_source(zone.prompt.start)?;
            let input = terminal.locate_transcript_source(zone.input.start)?;
            let output = terminal.locate_transcript_source(zone.output.start)?;
            let end = terminal.locate_transcript_source(zone.output.end)?;
            (start <= input && input <= output && output <= end)
                .then_some([start, input, output, end])
        })
    }
}

#[cfg(test)]
#[test]
fn zone_match_maps_exact_utf8_bytes_after_outer_spacing_and_crlf() {
    let shown = "  项目\n我 needle\n我 needle \n";
    let recorded = "\r\n项目\r\n我 needle\r\n我 needle";
    let start = recorded.rfind("needle").unwrap();
    let expected = shown.rfind("needle").unwrap();
    assert_eq!(
        verified_match(shown, recorded, start..start + 6),
        Some(expected..expected + 6)
    );
    let first = recorded.find('我').unwrap();
    assert_eq!(
        verified_match(shown, recorded, first..first + 3),
        Some(9..12)
    );
    assert_eq!(verified_match(shown, recorded, first..first + 1), None);
}

#[cfg(test)]
#[test]
fn zone_match_rejects_partial_stale_empty_and_multiline_targets() {
    let shown = "left\nneedle\nneedle\nright";
    assert_eq!(verified_match(shown, "needle\nneedle", 0..6), None);
    assert_eq!(
        verified_match(shown, "left\nneedle\nneedle\nwrong", 5..11),
        None
    );
    assert_eq!(verified_match(shown, shown, 5..5), None);
    assert_eq!(verified_match(shown, shown, 5..12), None);
    assert_eq!(verified_match(shown, shown, 5..usize::MAX), None);
    assert_eq!(verified_match("  ", "  ", 0..1), None);
    assert_eq!(verified_match("needle", " needle ", 0..1), None);
    assert_eq!(verified_match("needle", " needle ", 7..8), None);
}
