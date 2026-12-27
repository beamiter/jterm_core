## Long sessions and continuous playback

The `ffmpeg` feature also accepts an ordered JTS stream when the host enables
`decode_extended`. From a running terminal that supports JTS, try a local file.

```sh
python3 scripts/stream_media.py --width 48 movie.mp4
python3 scripts/stream_media.py --width 48 --fps 30 --av1 movie.webm
python3 scripts/stream_media.py --mute --max-width 1280 --max-height 720 movie.mov
python3 scripts/stream_media.py --max-width 160 --fps 12 --cluster-ms 400 movie.mp4
```

The sender needs FFmpeg 7.1 with ffprobe, libx264, libopus and optionally
libsvtav1 on its PATH. It reads a local regular file, selects the first
video track and optional audio, and uses one paced Matroska muxer. Sender
and receiver can run on different hosts. Stop the sender with Ctrl-C.
The sender re-encodes to a constant frame rate from 1 to 60 fps, default
24 fps and at most 640×360 pixels unless changed. Rotation metadata is
ignored. H.264 uses a 4 Mbit/s VBV limit. AV1 uses low-delay SVT-AV1 CBR
with a 250 ms rate-control buffer. Up to 2,304,000 pixels per second (for
example 320×240 at 30 fps), the sender requests preset 10 to preserve
small screen changes. Higher pixel rates retain preset 12 for speed.
The encoder may adjust this choice depending on its version and input.
The default target is 2.4 Mbit/s when
the sender includes audio, or 3.5 Mbit/s for video alone (including
`--mute`). A remote sender cannot tell whether device audio was enabled
on the receiver. Budgeting for two readers reduces backlog at the cost
of some detail in complex scenes. At 640×360 and 24 fps a 5,529,600-byte
ring holds about 17.7 seconds at 2.4 Mbit/s plus 96 kbit/s of Opus, before
mux overhead. Individual frames can exceed the target and a sustained
overload can still stop playback. Use `--av1 --av1-kbps 3500` for the
previous target or choose a lower rate for a slow connection. The supported
range is 128 to 3500 kbit/s. Stereo sound uses 48 kHz Opus. The sender pads a late track to
the common time origin. The ordinary File command remains available for
small files and does not require any program on the sender.

The sender groups small packets into Matroska clusters. The default
`--cluster-ms 100` keeps the muxing delay short. On a slow PTY or a
software renderer, a longer duration (up to 500 ms) can reduce the number
of small writes on the PTY. The initial read burst
covers one cluster plus 200 ms. Larger clusters can increase buffering
latency. The sender waits for its first encoded bytes before publishing a
placement, so a cold encoder does not hold an idle terminal decoder.
A cluster may span several envelopes, especially for high-bitrate video. This setting does not increase the receiver's memory limit or
guarantee uninterrupted playback if the consumer cannot keep up.

The receiver opens no user-supplied file name, socket or URL. Its built-in
streaming player uses FFmpeg with piped Matroska input and an allowlist of
codecs and protocols. Set `JTERM_MEDIA_FFMPEG_DIR` to the absolute directory
containing FFmpeg and ffplay before launching the host. The default is
`/usr/bin`. An empty setting disables external programs. Device audio is
off unless the launching process sets `JTERM_MEDIA_AUDIO=1`. Decode processes
run as that user, without an additional sandbox. Enable multimedia only
when this is appropriate for the host's threat model.

### Wire format

JTS is a jterm extension carried inside OSC 1337 File packets. Use it with a
known compatible host. Each envelope uses `inline=1` and optional matching
`size` in decoded bytes. The opening packet alone determines placement.
Use a fresh random nonzero stream ID for each playback. All integer fields
are unsigned, big endian.

| Byte offset | Length | Content |
| --- | --- | --- |
| 0 | 8 | Magic bytes `89 4a 54 53 0d 0a 1a 0a` |
| 8 | 8 | Stream ID scoped to this terminal |
| 16 | 4 | Sequence, starting at zero |
| 20 | 6 on sequence 0 | Width and height as u16, fps as u8, flags as u8 |
| 20 | 0 to 32,768 on subsequent packets | Matroska bytes in order, empty packet for EOF |

Flags use bit 0 for audio and bit 1 for AV1, with remaining bits zero.
The default video codec is H.264. Openings with invalid dimensions,
duplicates or insufficient budget are refused. Sequence gaps, replay,
oversized chunks and queue overflow close that stream. A stopped sender
leaves the last presented frame. Start a new placement to resume playback.
This protocol supports long sequential playback. It has no seek, retransmit,
network fetch, automatic capability negotiation or adaptive bitrate.

### Render loop and synchronization

Use `InlineRaster::is_stream()` to recognize a stable placement. Each
`sample_stream(raster, now, owner)` call returns an immutable shared RGBA
buffer, frame index and next repaint delay. Index zero is the transparent
poster. Keep the texture when the index is unchanged. Cache by allocation
and index to avoid aliasing reused IDs. A `None` delay ends scheduling.
Only a live owner grants an audio lease. Call `suspend_stream_audio` when
temporarily hidden and `stop_stream_audio` on permanent detach.
An observer does not renew that lease or start a decoder. The owner must
still call with `owner=true` for a video-only stream. An owner using a native decoder can claim
`take_stream_input` once before sampling and read on a worker, retrying
the 100 ms input timeout. Check support first. A consumed compressed stream
cannot be replayed by a second decoder.

If shader compilation or first presentation takes time, the visible owner
can poll `preroll_stream(raster, now)` until the index is nonzero. This
starts the built-in decoder and exposes the first real picture by reference.
It leaves the clock and audio gated. Draw that picture and switch to
`sample_stream(raster, now, true)` after the draw is acknowledged. A mirror
cannot start the clock. Skip placeholders when deciding which draw to
acknowledge. Stop polling on a `None` delay. The compressed input cap and
first-paint watchdog still apply during pre-roll.

The FFmpeg path uses a separate playback worker, three queued future frames,
a bounded compressed ring shared by the audio and video readers, and at
most four concurrent players per process. No frame count or duration cap
from the short-file path applies. Dimensions are limited to 921,600 pixels
and 1,920 per axis. Each raster charges seven RGBA surfaces, 1 MiB for
working space and the ring against the terminal's 32 MiB budget. This
excludes codec internals, child processes and frontend-specific textures.

The ring is 2 MiB by default. With an audio track and device audio enabled,
the slowest reader can hold back both tracks. Reserve up to 6 MiB for
bursts, estimating ten seconds at 0.8 encoded bits per pixel per frame,
limited by the available budget. At 24 fps, 320×180 keeps 2 MiB and
640×360 can use 5,529,600 bytes. This may reduce simultaneous placements.
The parser never waits for a reader. A persistently slow consumer can
still overrun the ring. Use `stream_ingress_stats` or the latency probe's
`stream_ingress` object to distinguish clean EOF from a rejected packet.
`overflow_unread` reports the two reader backlogs before a capacity
rejection, without counting the rejected packet itself.

Players stop on last-owner drop or ten seconds without progress or visible
sampling. A decoded picture waiting for the first paint gets a separate
60-second window, including the pending audio owner. This covers cold GPU
initialization while keeping a silent or stalled input on the shorter timer.
Once presenting, a 5-second lapse in owner sampling releases the device even
if an observer is visible. When a tab disappears, explicitly suspend it.
This closes the device and invalidates its clock. The Opus decoder continues
to read the bounded input and discards sound for elapsed media time. The
owner can return within 60 seconds while the stream is still progressing.
Its next sample starts a fresh device near the live picture. A mirror or
pre-roll cannot resume sound. A device may already have buffered a short
lead at the point of suspension. Permanent detach and lease expiry prevent
further audio for this placement. A new placement is then required.

An owning window can use one `VisibleStreamAudio` across its panes. Call
`mark(pane_id, raster)` for each visible stream sampled during a complete pass
and `finish_frame()` once after all panes. A pane displaying the same retained
snapshot can call `hold(&pane_id)` instead. Use `discard_frame()` for a pass
that will be retried. A subsequent `hold` preserves only the streams in
that pane's last completed pass. The next completed pass suspends omitted
placements, including those sampled only during a discarded redraw. The
tracker holds weak references and does not renew leases by itself.

The decoder supervisor sleeps until the nearest watchdog deadline. First
paint, explicit detach, cancellation and pipe completion wake it directly.
Ordinary frame and audio timestamp updates use a separate condition variable.
The built-in pipe writers sleep until new bytes arrive or ingress closes.
Shutdown closes ingress and joins the workers before releasing the player
slot, including when a worker fails to start.

Ingress is bounded by unread bytes, so fragmenting the same data into many
small envelopes does not use up additional queue slots. Admission charges
the entire ring limit. The backing buffer starts empty and grows with the
unread backlog up to that limit. Each worker reads
through its own cursor. A blocked video pipe no longer serializes all writes
to the audio decoder. The ring reclaims bytes once both readers have consumed them.
Overflow still closes the stream. The video worker also discards superseded
frames when the view misses a refresh and retains the latest due picture.
The ring is freed when the last reader drops or all readers drain the
closed input, even if history retains the placement or a native decoder
keeps its input handle. Once decoding ends, playback no longer keeps a spare RGBA
surface for reuse. Queued pictures, the last visible frame, ingress statistics
and the original budget reservation survive until their normal release.

The built-in player decodes Opus in parallel with video. During pre-roll,
the worker waits with the first PCM block and a bounded decoder pipe.
Only the owner's first acknowledged picture can open the output device.
The worker then feeds ffplay up to 320 ms ahead in source time using
signed 16-bit, 48 kHz stereo PCM. Available data can be sent immediately.
There is no wait for a full queue. The ffplay child inherits the host's
audio driver and latency settings. Driver and server buffering can vary
and may add latency or discard queued audio at close.

If two distinct playback readings show more than 160 ms of lag relative
to elapsed time after startup, the player shortens 20 ms blocks using a
shared stereo waveform match and 5 ms crossfade. This removes 2.5 to 5 ms
per corrected block and can alter transients and shorten captured PCM.
Correction stops when the projected lag falls to 80 ms.
The projection credits corrections still in the output queue. Corrections
enter the video time mapping only when the playback head reaches them.
Missing or stale device readings never trigger a splice. The mapping keeps
at most 64 transitions. `stream_audio_frames` reports source and
output frame counts for the current or last device, reset upon restart.
Counts measure data prepared for output and do not prove device delivery.

The worker samples ffplay's reported audio clock and extrapolates between
observations. It waits up to two seconds for the first timestamp, then advances from
zero on a monotonic clock if no device timestamp arrived. A failed device
open releases the wait on process exit. This is
a software clock estimate. It cannot measure sound at a speaker or display
scanout. The FFmpeg path supplies CPU frames. The optional GTK GStreamer
pipeline and native WGPU texture imports can preserve GPU storage when a
compatible producer and renderer are available.

#### Experimental recovery for sustained audio lag

Set `JTERM_MEDIA_EXPERIMENTAL_AUDIO_RECOVERY=1` in the launching environment
to try longer waveform matches in the built-in ffplay path. The setting is
read when each output device starts. All other values keep the default
matcher. Audio still requires `JTERM_MEDIA_AUDIO=1`. Native players that
claim the compressed stream manage their own clocks.

When correction is active and projected lag exceeds 350 ms, the experiment
checks every sample in the overlap on both channels. If no match passes,
the full block is kept. Unused shortening from recent blocks can pay for a
match up to 327 frames (6.81 ms), allowing a second period to fit when a
single period is too short to catch up. Each sliding window of 8 or 50
complete blocks retains at least 75% of the input frames. The extra credit
expires when the lag drops out of this range or clock readings go stale.

This can reduce sustained delay on periodic audio. It can also alter
transients, shorten individual blocks more than the default matcher, or
leave a slow device behind on irregular signals. Compare picture timing,
submitted PCM and sound quality on the target output before adopting it.
Unset the variable and restart playback to return to the default behavior.

### Reproduction

```sh
cargo build --manifest-path crates/jterm_media/Cargo.toml --locked --features ffmpeg --example latency
python3 scripts/stream-e2e.py --seconds 36 --out h264.json
python3 scripts/stream-e2e.py --av1 --seconds 36 --out av1.json
python3 scripts/stream-benchmark.py --runs 7 --out comparisons.json
python3 scripts/native-media-smoke.py BINARY --stream 34 --out evidence
```

The headless test feeds the sender's bytes to a real terminal parser,
checks every one-second colour transition, tests the tone near both ends
and checks for silent 100 ms blocks throughout SDL disk output. By default
the test requires PCM covering the full clip. In a separate loaded-device
run, add `--check-recovery` to require the full source timeline, compare
captured duration with the shortened output within 200 ms and bound every
colour transition to 1.5 s from schedule. Report both frame counts and any
time compression. With `--audio-markers`, the fixture alternates 440 and
880 Hz every second. The checker requires every tone in order and measures
its captured duration in 50 ms windows. The workflow runs separate
fixed-duration controls as well as 34-second marked trials with both
codecs and both video patterns. On Windows and macOS use `--stream-only` with the benchmark since the file
receiver needs Linux. The Linux benchmark rewraps a fixed set of H.264
frames in MP4 and Matroska, performs one warmup pair and alternates trial
order. Times run from the first received chunk to a decoded frame, excluding
input generation, IPC to a separate UI and display latency. The headless runner permits the clip duration plus 60 seconds of
wall time. Use `--timeout SECONDS` for a separate diagnostic run. Report
its wall time and limit alongside any standard run. The latency
example allows 60 seconds for initial sender startup, then reports the
byte count, frame and input state on a 15-second stall. The X11 window
test also records GUI RSS and the SDL output write head at the time each
colour change is observed. Its sampling and audio buffering affect those
measurements. `sdl_write_lead_ms` measures the write head relative to
each nominal second. `sdl_write_minus_frame_pts_ms` instead subtracts the
actual source timestamp identified by the first observed picture of that
second. Neither is a measurement at the speakers.

Use the following command to measure an untuned launch with a 320×180
source. Repeat with `--av1` for the other codec.

```sh
python3 scripts/native-media-smoke.py /path/to/ember --stream 120 --defaults --out baseline
```

`--defaults` keeps the Opus track, clears inherited `JTERM_MEDIA_*` settings,
uses native placement and leaves the app's renderer, initial size and
audio policy untouched. It rejects tuning flags and fails if the SDL disk
sink opens. The regular window probe uses a fixed 16×6 cell box, opts
in to sound and checks the recorded signal. Use `--wgpu` for Ember or Frost, `--av1` to exercise AV1 or
`--mute` for video without an audio track. To distinguish slow window
initialization from playback, use `--settle SECONDS` to delay the sender
after the shell starts. The default is zero. The delay is recorded
in `settle_seconds` and excluded from the first-frame timing. On slow
software renderers, `--stream-width 160 --stream-fps 12` exercises a
160×90 stream at half the default rate. The window report records the
encoded dimensions and frame rate. Pass the same `--cluster-ms` value
to the smoke test to reproduce a sender's muxing settings. For Ember or
Frost, `--compact` requests a 560×380 window within the same 1200×800
Xvfb display. Without renderer flags the streaming test uses the application's
default window and renderer, an isolated shell and explicit SDL disk audio.
The sender uses its normal encoding settings on a 320×180, 24 fps fixture.
For up to 170 seconds a separate X11 scanline probe reads 12-bit frame
numbers and matching colour markers, retaining the first observation for
each source second. Missing seconds fail the check even if a later frame
has the same colour. A missed marker does not end the capture. The
harness also saves representative screenshots at the start and end.
For longer clips it checks one colour per second using full screenshots.
The distinct picture count is a lower bound, subject to poll jitter. The raw timestamps are in
`frames.json`. A color pass alone is not a smoothness test. PCM statistics
count non-silent 100 ms blocks as well as the final 440 Hz reference.
At the default 24 fps, the X11 test requires the final frame number.
If sound is enabled, it also requires no internal gaps of one complete
block or more and at most two missing blocks at the ends. Run
`python3 scripts/test-stream-probe.py` to test the probes in isolation.
Lossy encoding can repeat a small counter even when every picture decodes.
To check a standard 320×180 window run, generate a separate reference with the
same default sender settings. Use the folder containing the two JSON reports.

```sh
python3 scripts/stream-counter-audit.py --av1 --seconds 120 --out reference.json path/to/window
```

Omit `--av1` for H.264. Keep the same FFmpeg and codec versions and use a
fixture with the audio track present. Source and encoded scanlines are sampled
at native resolution. The report lists every changed ID, every missing window
ID, and their overlap. It cannot prove the cause of an individual missed
picture or measure physical presentation. It never edits the capture or
counts missing pictures as seen. Add `--require-exact` to reject a reference
with any changed IDs after writing the diagnostics.

A manual GitHub Actions matrix is available in `.github/workflows/media-stream.yml` for headless playback
on Linux, macOS and Windows. Enable the `long_playback` input to also run
120 seconds of 640×360 motion per codec with stereo markers, the same
1.5-second drift ceiling and the full audio recovery checks.

SDL's disk output simulates a device with a delay per callback. On a busy
host repeated scheduling delays can stretch its clock enough to trigger
time compression even when the decoder keeps up. Compare the source count,
submitted count, captured duration and elapsed time separately. A clocked
sink monitor can also reveal gaps after SDL has accepted the samples.

To also stress input size independently of duration, run the following
with a quiet CPU. The motion generator overlays a small changing marker on
a 640×360 moving test pattern with noise. The recorded size of the wire
traffic includes base64 framing.

```sh
python3 scripts/stream-e2e.py --motion --mute --seconds 15 --out traffic.json
```


### Stalls, real desktops and platform checks

The following tests require FFmpeg and ffplay from the same trusted
directory. Run the tests from the repository root after building the
latency example. On Windows use a Python 3 launcher and an absolute
`JTERM_MEDIA_FFMPEG_DIR` pointing at the binaries.

```sh
python3 scripts/stream-resilience.py --out resilience.json --fixture-out sample.mkv
JTERM_MEDIA_AUDIO=1 SDL_AUDIODRIVER=disk SDL_DISKAUDIOFILE="$PWD/test.pcm" \
  JTERM_BENCH_MATROSKA="$PWD/sample.mkv" \
  cargo test --manifest-path crates/jterm_media/Cargo.toml --locked --features ffmpeg \
  --lib reported_audio_clock -- --ignored --nocapture
JTERM_MEDIA_AUDIO=1 SDL_AUDIODRIVER=disk SDL_DISKAUDIOFILE="$PWD/detach.pcm" \
  JTERM_BENCH_MATROSKA="$PWD/sample.mkv" \
  cargo test --manifest-path crates/jterm_media/Cargo.toml --locked --features ffmpeg \
  --lib detach_and_immediate_resample -- --ignored --nocapture
JTERM_MEDIA_AUDIO=1 SDL_AUDIODRIVER=disk SDL_DISKAUDIOFILE="$PWD/never-open.pcm" \
  JTERM_BENCH_MATROSKA="$PWD/sample.mkv" \
  cargo test --manifest-path crates/jterm_media/Cargo.toml --locked --features ffmpeg \
  --lib detach_during_preroll -- --ignored --nocapture
```

The stress harness prebuffers a fixed input and separately delays view
startup by 2.6 seconds, suppresses presentation for 2.5 seconds after two
seconds of playback, and fragments input into 512-byte packets. It checks
frame completion, active audio blocks, gaps and the final tone. Supply
`--baseline BINARY` to compare another library using the same instrumented
latency example. The optional Rust clock test compares the selected video
PTS to the extrapolated FFplay clock. It reports observations more than
250 ms old separately and measures time to get within two frames after
the pause. Neither the SDL write head nor this internal clock test measures
the physical speaker-to-display delay.

To include a cold first draw, set `JTERM_BENCH_PREROLL_MS=11500` on the
Rust clock test and give `SDL_DISKAUDIOFILE` an unused output path.
The probe holds the first decoded picture for 11.5 seconds, checks that
the frame allocation stays shared and the sink has written zero bytes,
then acknowledges the picture and runs the same mid-playback stall.

To check a native window on Linux, macOS or Windows, install mss 10.2 or
newer and NumPy and run this inside the visible terminal under test. Keep it on the
primary display with the image unobstructed. The tool uses the alternate
screen, samples the desktop in memory and saves only timestamps and frame
numbers. Allow screen capture for the test application on macOS. The
terminal must support JTS over its PTY. Use an X11 session on Linux. The desktop probe checks static registration
marks before it accepts a rectangle and searches again on loss of the image.
Pillow is still required by the separate Xvfb window harness.

```sh
python3 scripts/stream-desktop.py --capture-display --seconds 34 --out visible.json
python3 scripts/stream-desktop.py --capture-display --seconds 34 --av1 --out visible-av1.json
```

This test checks visible frame numbers and end of stream. It does not
capture or verify device audio. Report the actual OS, adapter, decoder
and renderer along with the JSON. The manual workflow's optional
`hardware_pool` selects preconfigured self-hosted runners labeled
`jterm-media` plus their OS. The workflow is headless even on physical
runners. It requires Rust 1.89 or later, Bash, Python 3 and FFmpeg with
libx264, libsvtav1, libopus and SDL ffplay. Do not equate a workflow
passing with proof of GPU-only presentation or real screen timing.
