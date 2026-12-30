# Inline media

`jterm_media` supplies optional in-memory codecs for
[`jterm_engine`](../jterm_engine/README.md). The default build has no GUI,
subprocess or system codec dependency. On Linux the optional `ffmpeg` feature
adds H.264, AV1, VP9, hardware decoding and stereo audio. A host that
already owns a decoder can use
`Terminal::enable_inline_media` directly and skip this crate.

## Try it

Run the software view from the repository root in a truecolor terminal at
least 65 columns wide and 20 lines high. The bundled VP8 sample changes
from red to blue after 500 ms. Pass a local file to preview your own clip.
The example stops after five seconds or at the last frame.

```sh
cargo run --locked --manifest-path crates/jterm_media/Cargo.toml --example play
cargo run --locked --manifest-path crates/jterm_media/Cargo.toml --example play -- animation.gif
JTERM_MEDIA_AUDIO=1 cargo run --locked --manifest-path crates/jterm_media/Cargo.toml \
  --features ffmpeg --example play -- crates/jterm_media/tests/data/colors.mp4
```

The [example](examples/play.rs) feeds a real OSC packet through the terminal.
It uses upper half blocks with RGB ink and paper for a simple preview.
Native views can upload the RGBA slices directly.

## Integration

With the root crate's `inline-media` or `inline-media-ffmpeg` feature, use
`jterm_core::inline_media` in place of `jterm_media` below.

```rust
use jterm_media::{enable_graphics, Terminal};
use std::time::Duration;

fn main() -> Result<(), String> {
    let mut vt = Terminal::new(24, 80)?;
    vt.enable_grapheme_clusters();
    vt.enable_underline_colors();
    vt.set_color_defaults(Default::default());
    vt.enable_hosted_device_answers();
    enable_graphics(&mut vt, (8, 16));
    vt.feed(b"\x1bP0;1q#1;2;100;0;0~\x1b\\")?;
    let frame = vt.frame()?;
    let (column, image, slice) = frame.inline_images(0).next().unwrap();
    let sample = image.raster().unwrap().sample(Duration::ZERO);
    assert_eq!((column, slice), (0, 0));
    assert_eq!(&sample.rgba[..4], &[255, 0, 0, 255]);
    Ok(())
}
```

Install handlers before the first feed. The fallback cell size is in
physical pixels, width first. Call `set_window_pixels` when a real measurement
is available. Use `TerminalHandle` or the Linux PTY `Session` methods
`enable_sixel(cell)`, `enable_inline_graphics(cell, decode_kitty_png)` and
`enable_inline_media(cell, decode)` for individual protocol selection.
For extended support, use `decode_extended` as the last callback.
`enable_graphics` selects it automatically in an FFmpeg build. The plain
`decode` function always stays in process. Send replies returned by the
engine back through the session's normal writer.

Read `inline_images(row)` on a live frame or history page. For each image ID
in the session, keep one monotonic playback origin for every visible row
slice. Sample with elapsed time from that origin. A late repaint jumps to
the right frame. Upload only when the index changes and schedule the next
repaint using the smallest visible `next_in`. No timer is needed for `None`.
Stop scheduling hidden images. A static or reduced-motion view can always
use `rgba()` for the poster. Sampling never scrolls, moves the cursor or
publishes a new terminal revision. Drop cached rasters when no longer needed.

A sender can wrap a trusted local image in a single packet. For example,
inside an opted-in terminal on Linux, run the following from the repository root.

```sh
python3 scripts/inline_media.py --width 24 crates/jterm_media/tests/data/colors.gif
python3 scripts/inline_media.py --width 32 crates/jterm_media/tests/data/colors.mp4
```

## Protocol and limits

| Input | Content | Policy |
| --- | --- | --- |
| Kitty APC | Direct raw RGB/RGBA, PNG | Existing engine placement and replies, static PNG |
| DEC SIXEL DCS | RGB/HLS, repeats, transparency | Private palette, square pixels, shares 4 MiB of retained RGBA with Kitty |
| OSC 1337 File | PNG, JPEG, GIF, APNG, WebP, VP8 WebM/IVF | Single inline file, 4 MiB of file bytes, 32 MiB of retained RGBA and PCM across 32 images |
| OSC 1337 File with FFmpeg | H.264, AV1, VP9 and VP8 video, or audio with a waveform | Same shared limits, up to 30 seconds per track |

The OSC subset accepts `ESC ] 1337;File=inline=1;width=24:<base64> BEL`
or the same command terminated by ST. The optional `size` must equal the
decoded file length. The engine ignores `name`. It admits no downloads,
paths, URLs or multipart transfers. File type comes from the bytes.
Fields must be unique. The header is limited to 1,024 bytes after `File=`.
Only this exact prefix gets the larger OSC allowance. Split large reads
at `jterm_engine::terminal::MAX_FEED_BYTES` or earlier.

`width` and `height` accept `auto`, positive cell counts, pixels such as
`128px`, or percentages of the grid. Pixel and percentage requests round
up to cell coverage. With both dimensions specified, the default preserves
aspect ratio inside the box. `preserveAspectRatio=0` stretches to both axes.
Auto sizing shrinks oversized images to fit the remaining columns and
one screen of rows. Placements follow the engine's moving image cursor
and scrolling rules. Invalid or unrepresentable placements produce no image.

The OSC decoder limits each axis to 4,096 pixels and each animation to
256 composited frames. Each frame costs width × height × 4 bytes.
Published frames, history, and shared raster handles retain the entire
charge until released. `retained_bytes()` includes any audio track. Codec scratch,
packet buffers and view textures use additional memory. Decoding is
synchronous on the feed owner. Enable it only where this work fits session
policy. Use a PTY worker when a decoder might block a UI thread.

GIF, APNG and animated WebP use composited frames with a 10 ms minimum
delay. All three formats must fit the full frame budget before pixel decoding
starts. GIF repeat counts exclude the initial pass. GIF patches may extend
outside the canvas. Their combined area before clipping is limited to
8,388,608 pixels, the same pixel count as 32 MiB of RGBA. The decoder
reads complete rows in batches of at most 16 KiB of palette indices,
including interlaced frames. Clipped rows still undergo decompression
and validation.
Run `cargo run --locked --release --example gif_budget` from this crate to
compare a 32-frame GIF at the exact budget and one byte below it.

Clearing a GIF patch with `Background` restores a blank canvas if the patch
started on one or covered the entire canvas. The next frame can then skip
copying the preceding canvas. For the 16 moving patches below, this avoids
15 copies of 2 MiB each. All 32 MiB of retained frames still count toward
the budget. The example reports peak RSS on Linux. Use `keep` in place
of `background` to measure a clip that needs its earlier pixels.

The decoder tracks rows touched by kept GIF patches with one byte per
row in the index scratch allocation, at most 4 KiB extra. Full-width
clears remove covered rows from the set. Two column bounds also track
the horizontal span of kept patches.

On canvases at least 512 pixels wide, each bit in that byte marks one
of eight horizontal bands of the row. If at most half the bands across
the canvas may contain pixels, the decoder copies just those bands. It
clips each copy to the horizontal span of kept patches and skips the
columns covered by a pending clear. When the next frame becomes
the base, it drops bands that the pending clear emptied completely
before marking new pixels. Partly cleared bands stay marked, including
a shortened last band with any surviving pixels. Distant sprites can
leave a large gap even when they touch every row.

On narrower canvases, if at most half the rows may contain pixels after
disposal, the decoder copies contiguous runs of those rows. On denser
canvases of either size it skips copying pixels inside a pending
`Background` clear if its visible rectangle spans at least a quarter of
both the width and the height. It copies the surrounding pixels into a
zeroed canvas, allowing untouched pages to remain shared. For smaller
clears it copies the canvas and erases the covered pixels.

Use `lines` for scattered 32 × 1 patches, `bands` for patches alternating
between two distant strips, `keep` for patches spread across the canvas,
or `sprite` for moving patches that clear over a small persistent image.

Use `restore` to clear 504 of 512 rows, or `half` to clear the middle
256. Both fixtures start with a full frame, display the patch to be
cleared, then show 14 temporary `Previous` overlays. Each overlay
restores the same cleared region. The `sparse-half` fixture replaces
the first full frame with a 42 × 24 patch. Only 24 rows can survive
the clear, so the decoder skips the other 488. The `after` fixture
follows the 504-row clear with 14 kept patches in two distant strips.
All 16 canvases count toward the 32 MiB budget even when the OS can
share untouched zero pages.

Use `column` for a 32-pixel-wide patch that spans the full height
and moves five columns per frame. The default canvas is 1024 × 512.
The `narrow-column` and `narrow-keep` modes use 512 × 1024, the
smallest width that uses band masks.

On a 4096 × 128 canvas, `wide-column` repeats the full-height motion.
Use `wide-sides` to alternate between
two 32 × 128 patches near opposite edges. The `wide-sprite` and
`wide-keep` modes use the same motion and disposal as `sprite` and
`keep` on this wider canvas. The `medium-keep` fixture repeats `keep`
on a 2048 × 256 canvas.

Use `inset-keep` to leave a 16-pixel border on the sides and four
rows at the top and bottom, then retain 14 moving patches. The
`narrow-inset-keep`, `medium-inset-keep` and `wide-inset-keep` cases
repeat this at widths of 512, 2048 and 4096 pixels. The `half-keep`
and `wide-half-keep` cases clear the middle half of every row and keep
moving patches within the left quarter of the canvas.

The `wipe` and `erase` clips start with the middle half of each row
occupied. The next patch clears that region, leaving one column in
`wipe` and none in `erase`. Each of the 14 temporary overlays restores
the same base. Use the `narrow-`, `medium-` and `wide-` prefixes for
widths of 512, 2048 and 4096 pixels. The `wide-trim` case leaves 16
columns on each side of the occupied strip and four rows at both ends.

Use `quarter` to clear a full-width band of 128 rows, `strip` to clear
one row, `half-width` for the middle 512 columns over 504 rows or `inset`
to leave a thin border. On a 4096 × 128 canvas, `wide-inset` clears a
4064 × 120 rectangle, `wide-half-width` clears 2048 × 120 pixels and
`wide-clipped` leaves only the first column. Each of these fixtures
restores the cleared background before 14 temporary overlays.

Use `quarter-width` for a clear spanning a quarter of the width or
`near-half` for one column short of half the width. Both leave four
rows at each end and support the `narrow-`, `medium-` and `wide-`
prefixes. The `wide-below-quarter` and `wide-third-width` clips clear
1,023 and 1,365 columns on the 4,096-pixel canvas.

```sh
cargo run --locked --release --example gif_disposal -- encode background patches.gif
cargo run --locked --release --example gif_disposal -- measure patches.gif
```

Use `time` for a timed run. It checks that a budget one byte short fails,
decodes once at the exact budget, hashes the RGBA pixels and frame delays,
and samples peak RSS. After releasing this warm-up, it reports the mean
thread CPU and wall times in milliseconds for two in-memory decodes,
including the cost of releasing each result. The original `measure`
command hashes only RGBA pixels. Compare hashes using the same command
and Rust toolchain.

On Linux the CPU column uses `/proc/thread-self/schedstat`, which updates
at scheduler granularity. It can differ from `CLOCK_THREAD_CPUTIME_ID`.
The column is empty if the counter is unavailable or does not advance.
For comparisons, reuse the encoded file and alternate the two release
binaries in fresh processes on the same CPU.

```sh
cargo run --locked --release --example gif_disposal -- encode wide-inset wide.gif
cargo run --locked --release --example gif_disposal -- time wide.gif
```

PNG stills and APNG frames accept eight- and 16-bit channels after palette
and grayscale expansion, including interlaced patches. Indexed PNG and
APNG inputs expand palette entries directly to RGBA, using opaque alpha
for entries without a transparency value. This avoids an extra conversion
of the whole RGB image when the palette has no transparency. Run
`cargo run --locked --release --example png_palette` to compare 1-, 2-,
4- and 8-bit indices and check retained byte counts and pixel hashes.

The decoder rounds 16-bit samples to the nearest eight-bit value before
compositing. It converts one row at a time, keeping the arithmetic in
16 bits across the full sample range. A separate
APNG poster is validated without retaining its pixels in the animation.
APNG patches decode one row at a time. Each Adam7 pass writes its samples
directly to the canvas at the patch offset. Both `Source` and `Over` borrow
RGBA8 from the decoder and use at most one extra RGBA row for other
formats. This avoids a 16,711,744-byte temporary image for a 2044 × 2044
patch on a 2048 × 2048 canvas. The retained frame budget is unchanged.
For `Over`, transparent pixels keep the background and opaque pixels
replace it. When blending retained rows, a block of eight translucent
foreground pixels can normalize channels together by dividing by 255.
A transparent block copies the background. If every alpha byte is zero
or 255, each byte acts as a mask to select the entire pixel, including
hidden RGB. Blocks combining partial alpha with either endpoint, short
tails and individual pixels use a 1 KiB table of normalized values for
partial alpha. All paths preserve the floating-point operation order
of `image::Pixel::blend` and need no extra row buffer.
Use `over` in the example below for the large patch or `dense` for 64
full 512 × 256 frames with varying alpha. Both retain 32 MiB. To check
both input depths, generate the `dense` fixture with `rgba8` and `rgba16`.

```sh
cargo test --locked --lib narrow_rounds_every_16_bit_sample
for format in rgba8 rgba16; do
  cargo run --locked --release --example apng_patch -- encode dense "$format" "dense-$format.png"
  cargo run --locked --release --example apng_patch -- measure "dense-$format.png"
done
```

With no pending clear, the decoder can compare adjacent foreground and
background rows before compositing an `Over` frame. When both match byte
for byte, it blends the first row once and copies the result to the rest
of the run. A fully opaque row and its identical repetitions are already
correct, so the decoder can skip the background comparison and copy.
The comparison includes RGB under zero alpha. This applies
to full frames at least 16 pixels wide and to patches at least 64 pixels
wide and two rows high. The decoder writes the patch into its final
rectangle and reads the background from the retained frame. It needs
no extra row buffer for comparisons. Bytes outside the rectangle can
differ from row to row and stay untouched by blending.

The `dense` fixture repeats a row with varying alpha throughout each frame.
Use `strips` to change rows every eight lines, `varied` to change every
line or `opaque` for repeated rows with full alpha. In `backdrop`, each
temporary foreground repeats a row over a background that changes every
line. These [scanline comparisons](../../docs/benchmarks/search-media-20261227/round-17.md#full-frame-apng-blending)
use the same dimensions and budget as `dense`.

Prefix those four modes with `patch-` to measure a 960 × 448 overlay
inset by 32 pixels on each side. The first frame fills the 1024 × 512
canvas. The next 15 frames all use `Previous` to restore the initial
background. For example, use `patch-strips` to compare eight-row runs
with `patch-varied`, where the foreground changes every row. Both
`patch-cover` and `patch-scroll` use an opaque overlay on a background
that changes every row. The former repeats one row of the foreground
and the latter shifts it by one pixel per row.

For binary alpha, `dissolve` reveals more pixels in a fixed pseudorandom
pattern on each frame. Use `mask` for moving diagonal bands with hard
edges and `fringe` for the same bands with one pixel of partial alpha
at each edge. These full frames have the same dimensions and budget as
`dense`. Use `patch-mask` and `patch-fringe` for inset overlays with
`Previous` disposal.

After a `Background` clear, the decoder splits the next `Over` patch
into the intersection with the clear and up to four surrounding strips.
This applies to patches at least 64 pixels wide and two rows high.
Each region can reuse equal rows independently. Inside the clear the
background is transparent black. When all eight pixels in a block have
alpha zero or 255, a mask clears the transparent pixels, including hidden
RGB, and keeps the opaque pixels. For partial alpha, multiplying and
dividing in floating point can lower a channel by one. A shared
8 KiB table stores that correction as one bit per channel and alpha
combination. Outside the clear the decoder blends with the original
retained pixels.

Use `clear-dissolve`, `clear-mask` or `clear-fringe` to repeat the
three patterns above on a 960 × 448 rectangle cleared after each overlay.
The first overlay uses the original background. The remaining 14 use
transparent black. The same disposal applies to `clear-strips`,
`clear-varied` and `clear-opaque`. In `clear-shift` the rows repeat
and the rectangle moves one column between frames. In `clear-pan` the
rectangle moves on both axes and every row changes.

Like `gif_disposal`, `apng_patch measure` checks the exact 32 MiB charge
and hashes only RGBA pixels. Use `time` to also check rejection one byte
below budget, include frame delays in the hash and report mean times
for two in-memory decodes and releases after warm-up. Both commands
sample Linux peak RSS before any timed decodes.

```sh
cargo run --locked --release --example apng_patch -- encode clear-pan rgba8 clear.png
cargo run --locked --release --example apng_patch -- measure clear.png
cargo run --locked --release --example apng_patch -- time clear.png
```

Temporary APNG overlays using `Previous` restore the canvas as it stood
after any earlier `Background` clear, even across overlapping patches.

Clearing a patch on an empty APNG canvas leaves it empty. For other
canvases, the decoder tracks which rows may contain pixels after disposal,
using one byte per row (up to 4 KiB). Like GIF, it copies only occupied
rows when at least half are blank. A `Source` patch marks its rows even
when its alpha is zero, preserving hidden RGB. On denser canvases the
decoder can skip pixels covered by a pending clear or a replacement
`Source` patch at least half as wide as the canvas.

Use `sprite` to measure moving APNG overlays on a persistent 42 × 24 patch,
or `bands` for kept patches alternating between two distant strips. Try
`blank` for overlays on an empty canvas or `restore` for temporary overlays
after a wide clear. The controls `tiny` and `slice` both keep the initial
background. All six clips retain 16 frames of 1024 × 512 pixels, charged
at 32 MiB. Peak RSS on Linux depends on how many zero-filled pages the
allocator and OS materialize.

```sh
cargo run --locked --release --example apng_patch -- encode sprite rgba8 patch.png
cargo run --locked --release --example apng_patch -- measure patch.png
```

The JPEG decoder borrows the compressed file and writes YCbCr and grayscale
images directly into the final RGBA buffer.

Simple lossless WebP (VP8L) stills decode directly into the retained RGBA
buffer. The decoder preserves transparency even when the `alpha_is_used`
hint is clear, as specified by [RFC 9649 §3.4](https://www.rfc-editor.org/rfc/rfc9649#section-3.4).
For an opaque 4096 × 2048 still this avoids a 24 MiB packed RGB buffer.
Run the encoder and decoder separately to measure peak RSS on Linux.

```sh
cargo run --locked --release --example webp_still -- encode opaque.webp
cargo run --locked --release --example webp_still -- measure opaque.webp
```

In-process video uses a single
fixed-size VP8 track, BT.601 studio-range YUV and increasing presentation
timestamps. WebM requires finite elements and unlaced SimpleBlocks.
Reference-only packets also consume the video work budget. Clips play
once, silently, and hold their last frame. Additional host decoders can
return `InlineRaster::from_frames` with complete RGBA frames, durations and
a finite or infinite play count.

## Linux FFmpeg backend

Install FFmpeg including `ffprobe` and `ffplay` under `/usr/bin` or set
`JTERM_MEDIA_FFMPEG_DIR` to their trusted absolute directory before starting
the terminal. Set it to an empty string to disable external codecs. Use a build
with the `fd` protocol, for example Debian 13 FFmpeg 7.1. The engine stays
independent of these programs. The extended decoder uses file signatures
to choose a fixed demuxer. It writes the file to an anonymous, seekable
Linux memory descriptor so MP4 sample tables at the end of a file work.
FFmpeg input is restricted to the `fd` protocol, with a codec allowlist,
a per-allocation limit of 64 MiB, capped pipe outputs, and a four-second
deadline for each subprocess. No shell, filename or network URL comes
from terminal input. The helper runs with the host user's privileges.
Apply host isolation and update system codecs as appropriate. Without the
two decoder programs the in-process formats remain available.

| Source | Supported content |
| --- | --- |
| MP4/MOV and WebM/Matroska | One H.264, AV1, VP9 or VP8 video track and optionally one supported audio track |
| IVF and Annex B | AV1, VP8 or VP9 IVF and H.264 byte streams with parameter sets |
| Audio | AAC, Opus, MP3, Vorbis, FLAC and common WAV PCM formats, including audio-only input |

The probe sorts packet presentation times for reordered frames. Adjacent
timestamps set the dwell. Untimestamped streams can supply packet durations.
Each packet must yield one displayed frame. Subtitles, extra streams, playlists,
live streams, rotation metadata and adaptive playback are outside this profile.
Source frames are limited to 8,388,608 pixels. Large clips are downscaled by
a common integer factor before retaining RGBA. The same clip keeps its size
as history fills up. If the remaining budget is insufficient the file is
rejected as a unit. A single large clip can exhaust the session allowance.
The receiver reads FFmpeg output directly into individual RGBA frame buffers
and converts audio in 8 KiB blocks into the retained sample array. Missing
pixels, extra video data or a partial stereo sample pair invalidate the clip.
The same subprocess deadline covers reading its output and waiting for exit.

`JTERM_MEDIA_HWACCEL` accepts `auto`, `off`, `vaapi`, `cuda` or `qsv`. Auto
checks for the first DRM render node and then NVIDIA device zero. Explicit
device selection requests the corresponding FFmpeg hardware surface. Only
a successful hardware download through NV12 counts as hardware decoding.
Unsupported drivers, profiles and pixel formats fall back to software.
`decode_with_acceleration` returns both the attempt and the actual device.
Hardware decode still copies each displayed frame to CPU memory.

The audio track is interleaved signed 16-bit stereo PCM at 48 kHz.
The first visible video frame defines time zero. Audio samples before
that point are trimmed. A later track starts with silence. Audio-only
files display a waveform. Applications can use `audio()` to feed
their own mixer. For the built-in output, start the frontend with
`JTERM_MEDIA_AUDIO=1`. Keep one `Playback` per displayed raster or hold the
handle returned by `play_audio` while it is visible. Dropping the handle
cancels the player. Up to four ffplay workers can run at once. Device
latency can offset audio from the monotonic frame clock. Sample-accurate
synchronization and continuous streaming are outside this short-clip profile.

## Verification

Run from the root of the core checkout. The probe checks the decoded colors
and audio. In explicit device mode it exits unsuccessfully if either fixture
used the software fallback.

```sh
cargo test --locked --manifest-path crates/jterm_media/Cargo.toml --all-targets
cargo test --locked --manifest-path crates/jterm_media/Cargo.toml --all-features --all-targets
cargo test --locked --manifest-path crates/jterm_engine/Cargo.toml --test inline_media --test sixel
cargo run --locked --manifest-path crates/jterm_media/Cargo.toml --features ffmpeg --example probe -- auto
cargo run --locked --manifest-path crates/jterm_media/Cargo.toml --features ffmpeg --example probe -- vaapi
```

The synthetic FFmpeg fixtures include 16×16 two-frame animations and VP8,
32×24 H.264/AAC and AV1/Opus clips at 10 fps with a 440 Hz tone, their
video-only streams, two MP4s with 500 ms track offsets, 320×240 hardware
probes and a 1280×720 MP4 with a trailing sample table. The
test suite exercises pixels, packet boundaries, retention, hardware fallback,
device opt-in and real ffplay output using SDL's disk audio driver.

For a full frontend run, install Xvfb, Xauth, Noto Color Emoji, NumPy and
Pillow with XCB support. Run `python3 scripts/native-media-smoke.py BINARY
--out evidence` with a built Anvil, Forge, Ember, Frost or Aether executable.
Each run has a private temporary profile. The script captures real PTY
output and checks the window pixels plus the frequency of the SDL output.
