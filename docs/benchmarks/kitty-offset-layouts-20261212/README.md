Hosted stationary Kitty X/Y offsets now work with natural and one-axis image sizing. The core reserves enough rows/columns for clamped offsets while keeping native raster geometry and aspect ratio. The GTK renderer already supports the required metadata, so this change touches only the graphics adapter and focused tests.

Seven fresh native/GTK stages match complete aligned RGB patches byte-for-byte, including natural and oversized/clamped offsets, one-axis crop sizing and partial-row scrolling. Twelve actual PTY controls verify quiet flags and unchanged cursor position. Before this change those new placement requests returned ENOTSUP.

Moving offsets, empty source crops and new placement-overlap semantics remain unsupported. A one-axis request whose painted extent exceeds native logical coverage also stays unsupported; refusal preserves the existing image. `provenance.json` records scope, hashes and checks.
