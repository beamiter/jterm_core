# Inline media

`jterm_media` supplies optional in-memory codecs for
[`jterm_engine`](../jterm_engine/README.md). It has no GUI, subprocess or
system codec dependency. A host that already owns a decoder can use
`Terminal::enable_inline_media` directly and skip this crate.

## Try it

Run the software view from the repository root in a truecolor terminal at
least 65 columns wide and 20 lines high. The bundled VP8 sample changes
from red to blue after 500 ms. Pass a local file to preview your own clip.
The example stops after five seconds or at the last frame.

```sh
cargo run --locked --manifest-path crates/jterm_media/Cargo.toml --example play
cargo run --locked --manifest-path crates/jterm_media/Cargo.toml --example play -- animation.gif
```

The [example](examples/play.rs) feeds a real OSC packet through the terminal.
It uses upper half blocks with RGB ink and paper for a simple preview.
Native views can upload the RGBA slices directly.

## Integration

With the root crate's `inline-media` feature, use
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
Send replies returned by the engine back through the session's normal writer.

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
printf '\033]1337;File=inline=1;width=24:'
base64 -w 0 crates/jterm_media/tests/data/colors.gif
printf '\007\n'
```

## Protocol and limits

| Input | Content | Policy |
| --- | --- | --- |
| Kitty APC | Direct raw RGB/RGBA, PNG | Existing engine placement and replies, static PNG |
| DEC SIXEL DCS | RGB/HLS, repeats, transparency | Private palette, square pixels, shares 4 MiB of retained RGBA with Kitty |
| OSC 1337 File | PNG, JPEG, GIF, APNG, WebP, VP8 WebM/IVF | Single inline file, 4 MiB of file bytes, 32 MiB of retained RGBA across 32 images |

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
charge until released. These limits cover retained pixels. Codec scratch,
packet buffers and view textures use additional memory. Decoding is
synchronous on the feed owner. Enable it only where this work fits session
policy. No external tools run on received content.

GIF, APNG and animated WebP use composited frames with a 10 ms minimum
delay. GIF repeat counts exclude the initial pass. Video uses a single
fixed-size VP8 track, BT.601 studio-range YUV and increasing presentation
timestamps. WebM requires finite elements and unlaced SimpleBlocks.
Reference-only packets also consume the video work budget. Clips play
once, silently, and hold their last frame. MP4, VP9, AV1, streaming WebM,
audio and Kitty animation commands are outside this decoder's scope.
Additional host decoders can return `InlineRaster::from_frames` with
complete RGBA frames, durations and a finite or infinite play count.

## Verification

```sh
cargo test --locked --manifest-path crates/jterm_media/Cargo.toml --all-targets
cargo test --locked --manifest-path crates/jterm_engine/Cargo.toml --test inline_media --test sixel
```

The files under `tests/data` are synthetic 16×16 color fields generated
with FFmpeg. Each has two frames at 2 fps. The WebM sample remuxes the
IVF stream. Tests decode the pixels and check frame boundaries, damaged
containers, size limits, split packets and archived raster sharing.
