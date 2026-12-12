"""CI only: evaluate live hard-row drawn boundary on the pinned Frost fixture.

The grid's drawn cell scan does not certify an explicit EL0. This is
deliberately a private causal experiment, not suitable for a product merge.
"""
from pathlib import Path
import subprocess
import sys

root, engine, frost = map(Path, sys.argv[1:])
source = (root / "crates/jterm_engine/src/selection.rs").read_text()
lo = source.index("    /// Copy a hard viewport row whose trailing erase boundary")
hi = source.index("    /// Append a rectangular row", lo)
new_method = source[lo:hi]
def once(path, before, after):
    s = path.read_text()
    assert s.count(before) == 1, (path, s.count(before))
    path.write_text(s.replace(before, after))

assert subprocess.check_output(["git", "-C", frost, "rev-parse", "HEAD"], text=True).strip() == "cd0db22316e148f5049205cc54a7cae21e2f8572"
anchor = "    /// Append a rectangular row, including complete wide glyphs at its edges."
once(engine / "src/selection.rs", anchor, new_method + anchor)
anchor = "    pub(crate) fn cell_drawn(&self, row: usize, column: usize) -> bool {"
once(engine / "src/grid.rs", anchor, """    /// Private native fixture only: authored cell endpoint of the active hard row.
    pub fn diagnostic_hard_row_drawn_extent(&self, row: usize) -> Option<usize> {
        if self.row_wrapped.get(row) != Some(&false) {
            return None;
        }
        (0..self.cols).rfind(|&column| self.cell_drawn(row, column)).map(|column| column + 1)
    }

""" + anchor)
before = """                    copied.push_row_with_text(row, cells, wrapped, |column| {
                        self.native_rich_enabled
                            .then(|| {
                                counted_native_copy_cluster(
                                    &self.scrollback,
                                    &self.vt.screen.grid,
                                    row,
                                    column,
                                    ledger,
                                )
                            })
                            .flatten()
                    });"""
after = """                    let text_at = |column| {
                        self.native_rich_enabled
                            .then(|| {
                                counted_native_copy_cluster(
                                    &self.scrollback,
                                    &self.vt.screen.grid,
                                    row,
                                    column,
                                    ledger,
                                )
                            })
                            .flatten()
                    };
                    let extent = (sel.mode == SelectionMode::Normal && !wrapped)
                        .then(|| self.vt.screen.grid.diagnostic_hard_row_drawn_extent(grid_row))
                        .flatten();
                    if let Some(extent) = extent {
                        copied.push_certified_erased_hard_row_with_text(row, cells, extent, text_at);
                    } else {
                        copied.push_row_with_text(row, cells, wrapped, text_at);
                    }"""
once(frost / "src/terminal.rs", before, after)
