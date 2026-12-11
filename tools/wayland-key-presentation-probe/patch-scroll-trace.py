#!/usr/bin/env python3
"""Insert a marker-only paint-stage witness in the detached trace build."""
from pathlib import Path
import sys
root = Path(sys.argv[1])
assert root.name == "current"
path = root / "crates/jterm_gtk_view/src/pane.rs"
source = path.read_text()
for before, after in [
    [
        "    fn paint(&self) {\n        if !self.can_paint() {",
        "    fn paint(&self) {\n        let stage_trace = std::env::var_os(\"JTERM_SCROLL_TRACE\").is_some();\n        let stage_now = || unsafe { glib::ffi::g_get_monotonic_time() };\n        let trace_enter = stage_trace.then(stage_now);\n        if !self.can_paint() {"
    ],
    [
        "        #[cfg(target_os = \"linux\")]\n        let paint_started =\n            matches!(&self.backend, Backend::Runtime(_)).then(std::time::Instant::now);",
        "        let trace_ready = stage_trace.then(stage_now);\n        let trace_marker = stage_trace.then(|| scroll_probe_marker(&frame)).flatten();\n        #[cfg(target_os = \"linux\")]\n        let paint_started =\n            matches!(&self.backend, Backend::Runtime(_)).then(std::time::Instant::now);"
    ],
    [
        "        self.view\n            .present(&frame, live_margin_gaps, history.as_ref(), colors.as_ref());\n        self.painted_history",
        "        let trace_view = trace_marker.map(|_| stage_now());\n        self.view\n            .present(&frame, live_margin_gaps, history.as_ref(), colors.as_ref());\n        let trace_view_done = trace_marker.map(|_| stage_now());\n        self.painted_history"
    ],
    [
        "        }\n    }\n\n    fn painted_find_top(&self, frame: &FindFrame) -> Option<usize> {",
        "        }\n        if let (Some(marker), Some(enter), Some(ready), Some(view), Some(view_done)) =\n            (trace_marker, trace_enter, trace_ready, trace_view, trace_view_done)\n        {\n            let paint_done = stage_now();\n            eprintln!(\n                \"JTERM_SCROLL_STAGE_TRACE {{\\\"marker\\\":{marker},\\\"enter_us\\\":{enter},\\\"viewport_us\\\":{ready},\\\"view_us\\\":{view},\\\"view_done_us\\\":{view_done},\\\"paint_done_us\\\":{paint_done}}}\",\n            );\n        }\n    }\n\n    fn painted_find_top(&self, frame: &FindFrame) -> Option<usize> {"
    ],
    [
        "pub(crate) const INITIAL_COLUMNS: usize = 80;",
        "pub(crate) const INITIAL_COLUMNS: usize = 80;\n\n// Diagnostic-only correspondence to the fixed colour marker in the synthetic PTY fixture.\nfn scroll_probe_marker(frame: &CellFrame) -> Option<u32> {\n    let row = frame.rows().first()?.cells.get(..52)?;\n    let magenta = Color::Rgb(255, 0, 255);\n    if [0, 1, 50, 51].iter().any(|&i| row[i].background != magenta) {\n        return None;\n    }\n    let mut marker = 0;\n    for (index, pair) in row[2..50].chunks_exact(2).enumerate() {\n        if pair[0].background != pair[1].background {\n            return None;\n        }\n        match pair[0].background {\n            Color::Rgb(0, 0, 0) => {}\n            Color::Rgb(250, 250, 250) => marker |= 1 << index,\n            _ => return None,\n        }\n    }\n    Some(marker)\n}"
    ]
]:
    assert source.count(before) == 1, before[:100]
    source = source.replace(before, after)
path.write_text(source)
