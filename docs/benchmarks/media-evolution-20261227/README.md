# Inline media measurements, 27 December 2026

Compared the media crate at `c9295f52` with this revision on Linux 6.17,
Intel Core Ultra 7 270K Plus, Rust 1.96.0, FFmpeg 6.1.1 and Python 3.12.3
with Pillow 10.2.0. Both release builds used the same engine at `c9295f52`.
All inputs were synthetic. The host was shared.

## File decoding

Each cell gives the median and range across eight pairs of fresh processes.
Each process warmed up once, then timed five calls to `decode_extended`
on CPU 6. The table uses the median thread CPU time per process, excluding
file I/O, hashing and disposal of the result. Retained bytes and hashes of
every displayed RGBA byte matched within each pair.

| Fixture | Before, ms | After, ms |
| --- | ---: | ---: |
| 4096×2048 RGBA16 PNG | 75.31 (72.42–78.35) | 21.52 (20.87–21.74) |
| Grayscale APNG | 29.79 (29.26–31.01) | 5.85 (5.63–6.18) |
| RGBA APNG, one translucent pixel per overlay | 10.90 (10.42–11.60) | 7.88 (7.78–8.46) |
| Full opaque GIF frames | 9.13 (8.78–9.39) | 8.45 (8.21–8.61) |
| Lossless RGB WebP | 30.92 (30.39–32.70) | 26.25 (25.90–27.14) |
| Same WebP, budget one byte short | 31.79 (30.91–33.08) | 0.00123 (0.00121–0.00128) |

Each animation contains 32 full 512×256 frames consuming 16 MiB. Both
decoders rejected the short budget. The new path checks the frame count
before decoding any pixels. The following peaks come from the Rust process's
`VmHWM`. The 30-second stereo FLAC ran once per process, with FFmpeg child
memory excluded.

| Fixture | Before, KiB | After, KiB |
| --- | ---: | ---: |
| RGBA16 PNG | 103,032 (102,904–103,204) | 37,288 (37,164–37,296) |
| WebP accepted | 20,472 (20,388–20,512) | 20,726 (20,588–20,844) |
| WebP rejected | 20,462 (20,344–20,660) | 2,708 (2,644–2,768) |
| Stereo FLAC with waveform | 14,058 (13,888–14,200) | 8,340 (8,212–8,460) |

The JPEG change was measured separately with six pairs calling `decode`
directly on a 1921×1081 gradient. With zune-jpeg 0.5.19 the median fell
from 6.67 (6.39–7.12) to 5.29 (5.12–5.46) ms. The progressive encoding
went from 15.02 (14.09–16.80) to 13.69 (12.13–14.84) ms. The paired
script includes both JPEG fixtures in its `decode_extended` run.

## Streaming and sending

With a 6 MiB ring, a producer appended 4,096 packets of 8 KiB. One cursor
consumed immediately, the other stayed seven packets behind. The peak
backlog was 64 KiB. Across eight runs the median increase in process RSS
fell from 6,220 (6,220–6,284) to 164 (132–196) KiB. At a full 6 MiB backlog,
the corresponding increases were 6,220 (6,220–6,224) and 6,344 (6,344–6,408)
KiB. The terminal charges the same hard limit at admission in both builds.

The CLI sent a 4 MiB payload through a private raw PTY in 6,127 reads.
All 5,592,485 output bytes matched the original envelope including its
newline. With output sent to `/dev/null`, eight paired `/usr/bin/time -f %M`
measurements gave peaks of 28,224 (28,096–28,320) and 17,458 (16,976–17,468)
KiB. The input was `bytes(range(256)) * 16384`, with `--width 24 --height 8 --stretch`.

A separate headless run sent 120 seconds of moving 640×360 video at 24 fps
with per-second Opus tone markers through the sender and receiver pipes.
Both runs displayed every frame, accepted every envelope and passed all
markers. SDL wrote to disk. No 100 ms silent blocks were detected.

| Codec | Frames shown | Peak encoded bytes / capacity | Largest transition error |
| --- | ---: | ---: | ---: |
| H.264 | 2,880 / 2,880 | 145,626 / 5,529,600 | 385 ms |
| AV1 | 2,880 / 2,880 | 152,388 / 5,529,600 | 409 ms |

With the 320×180 colour marker fixture and `--seconds 512` in place of
`--seconds 120 --motion`, each codec displayed all 12,288 frames and
passed all 512 audio markers. The largest transition errors were 389 ms
for H.264 and 363 ms for AV1. Neither run had a 100 ms silent block.

## Reproduce

Run the paired probe from the repository root on Linux. It requires the Git
history at `c9295f52`, Cargo, FFmpeg and ffprobe, Pillow with WebP support,
GNU time and taskset. Omit `--cpu 6` to use the first available CPU. The
script builds both versions in a temporary directory, compares decoded
output and CLI bytes, and prints each median, minimum and maximum.

```sh
python3 docs/benchmarks/media-evolution-20261227/run.py --cpu 6
```

Run the codec, sender and long playback checks separately. The playback
test also requires ffplay and the H.264, AV1 and Opus encoders.

```sh
manifest=crates/jterm_media/Cargo.toml
cargo test --locked --manifest-path "$manifest" --all-features --all-targets
python3 -B scripts/test-stream-sender.py
cargo build --locked --manifest-path "$manifest" --features ffmpeg --example latency
bin="${CARGO_TARGET_DIR:-crates/jterm_media/target}/debug/examples/latency"
out=$(mktemp -d)
python3 scripts/stream-e2e.py --binary "$bin" --seconds 120 --motion --check-recovery --audio-markers --out "$out/h264.json"
python3 scripts/stream-e2e.py --binary "$bin" --seconds 120 --motion --check-recovery --audio-markers --av1 --out "$out/av1.json"
```
