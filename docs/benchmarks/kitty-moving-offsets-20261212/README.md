Hosted now accepts moving/default C=0 Kitty X/Y image offsets. The existing image path already implements native cell coverage, cursor advance and bottom-row scrolling; the adapter was rejecting these requests before reaching it. No geometry, rendering or retention mechanism changed.

Eight actual native/GTK screenshot stages match aligned RGB patches byte-for-byte, including natural and clamped offsets, one-axis crop, partial-row scrolling and placement at the bottom of the viewport. The last-row cursor is checked relative to each frontend’s viewport; all other cursor reports match directly.

A separate 72-record native/GTK PTY matrix covers explicit/default C, both display and put actions, quiet flags and four offset layouts. Existing perpendicular-spill and empty-source refusals remain. See `provenance.json` for exact source/binary hashes and checked scope.
