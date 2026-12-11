Hosted direct RGB/RGBA graphics now accept `o=z` and the inline `S` metadata
emitted by Kitty's real GraphicsCommand client. `implementation.json` is the
final receipt; `research.json` preserves the measured pre-change baseline.

Native Kitty 0.51.1 and the final Hosted GTK binary return identical replies
for six valid cases: uncompressed and compressed RGB24/RGBA32 controls, a real
client-generated compressed upload/query, and a genuine three-APC 64 KiB client
upload. The latter omits default `m=0` on its final `G;payload` packet. Hosted
uses pending transfer context to admit that metadata-free final fragment.
Bare non-pending fragments and the public/native legacy predicate retain their
previous behavior.

The decoder checks raw geometry before inflation, allocates exactly the checked
raw layout, and requires a complete RFC1950 stream, all input consumed, matching
Adler32 and exact output size. Hosted limits stay at 4 MiB decoded/retained,
4,096 pixels per dimension and the existing encoded/pending budgets. Inline
`S` is advisory and never controls allocation. Supported data/query actions
and direct transport gate these controls. File/shared-memory access, offsets,
compressed PNG and data controls on place/delete remain refused.

Five focused integration tests cover every byte split of native controls,
explicit/implicit final chunks, pixel equality, transactional failure and quiet
handling. Library tests cover compressed-source, chunk and output-layout caps.
All 63 graphics tests and strict Clippy pass. Parent integration also passed
engine, MSRV, PTY, GTK and the calibrated peer matrix.

The final GTK binary additionally displays an uncompressed color image and
replaces it with differently colored compressed pixels. The two screenshots
contain 162 exact-color pixels at the same 9x18 widget bounds. This checks live
decode, resource replacement and paint through the maintained RuntimeShell /
TerminalPane route. It is separate from protocol reply parity.

Reference/controller scripts preserve the executed temporary paths under
`/tmp/jterm-kitty-compression`. The real generators are run by the pinned
Kitty `+runpy` entry point. Native executable/asset hashes and client source
provenance are in `research.json`. No upstream implementation or binaries are
included here.
