"""CI only: transplant the exact guarded engine API into the pinned Frost fixture."""
from pathlib import Path
import subprocess
import sys

root, engine, frost = map(Path, sys.argv[1:])
text = (root / "crates/jterm_engine/src/grid.rs").read_text()
start = text.index("    /// Exclusive authored end for a directly mapped live FrostLegacy hard row.")
stop = text.index("    fn rectangular_text_columns(", start)
method = text[start:stop]

def once(path, before, after):
    source = path.read_text()
    assert source.count(before) == 1, (path, source.count(before))
    path.write_text(source.replace(before, after))

assert subprocess.check_output(["git", "-C", frost, "rev-parse", "HEAD"], text=True).strip() == "cd0db22316e148f5049205cc54a7cae21e2f8572"
anchor = "    fn rectangular_text_columns("
once(engine / "src/grid.rs", anchor, method + anchor)
terminal = frost / "src/terminal.rs"
once(terminal,
     "copy_projected_cells_with_clusters(plan, selection, scrollback, grid, false, false, None)",
     "copy_projected_cells_with_clusters(plan, selection, scrollback, grid, false, false, false, None)")
once(terminal, "    drop_synthetic_seam: bool,\n    ledger: Option<&std::cell::Cell<SelectedClipboardControls>>,\n) -> Option<String> {\n    let (start, end) = if selection.anchor.point",
     "    drop_synthetic_seam: bool,\n    live_hard_primary: bool,\n    ledger: Option<&std::cell::Cell<SelectedClipboardControls>>,\n) -> Option<String> {\n    let (start, end) = if selection.anchor.point")
once(terminal, "            self.native_wrap_growth_enabled,\n            ledger,\n        )",
     "            self.native_wrap_growth_enabled,\n            !self.is_alt_buffer_active(),\n            ledger,\n        )")
once(terminal, "        if self.projected_selection.is_some() {\n            return self.copy_projected_selection_counted(ledger);",
     '        if self.projected_selection.is_some() {\n            eprintln!("jterm-extent-route=projected");\n            return self.copy_projected_selection_counted(ledger);')
# Apply the production-style API only to direct 1:1 rows in the active primary projection.
full = terminal.read_text()
start = full.index("fn copy_projected_cells_with_clusters(")
stop = full.index("pub enum SelectionMode", start)
section = full[start:stop]
for before, after in [["            for slice in &planned.raw_slices {\n                let slice_start = slice.view_col_start;","            let viewport_tail = if live_hard_primary && selection.mode == SelectionMode::Normal && !planned.wrapped {\n                match planned.raw_slices.as_slice() {\n                    [slice] if slice.view_col_start == 0\n                        && slice.source.col_start == 0\n                        && slice.len == plan.cols\n                        && slice.len == grid.row_len()\n                        && !slice.narrow_wide_body\n                        && slice.source.absolute_row >= scrollback.len() =>\n                    {\n                        slice.origin.filter(|origin| origin.col_start == 0)\n                            .and_then(|origin| grid.frost_live_hard_row_text_end(\n                                slice.source.absolute_row - scrollback.len(), origin.row, plan.cols,\n                            ))\n                            .filter(|edge| selected_left < *edge && *edge <= selected_right)\n                    }\n                    _ => None,\n                }\n            } else {\n                None\n            };\n            if let Some(edge) = viewport_tail {\n                eprintln!(\"jterm-extent-route=projected-one-to-one-tail row={document_row} end={edge}\");\n            }\n            for slice in &planned.raw_slices {\n                let slice_start = slice.view_col_start;"],["                let overlap_end = slice_end.min(selected_right.saturating_add(1));","                let overlap_end = slice_end.min(selected_right.saturating_add(1))\n                    .min(viewport_tail.unwrap_or(usize::MAX));"],["            if document_row < end.0 && (selection.mode == SelectionMode::Block || !planned.wrapped)","            if viewport_tail.is_some()\n                || (document_row < end.0 && (selection.mode == SelectionMode::Block || !planned.wrapped))"]]:
    assert section.count(before) == 1, before
    section = section.replace(before, after)
terminal.write_text(full[:start] + section + full[stop:])
