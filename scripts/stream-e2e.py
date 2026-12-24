#!/usr/bin/env python3
"""Cross-platform local file -> paced PTY bytes -> engine -> pixels/SDL test."""
import argparse
import json
import math
import os
from pathlib import Path
import platform
import shutil
import struct
import subprocess
import sys
import tempfile

from stream_pcm import pcm_activity

ROOT = Path(__file__).resolve().parents[1]


def tone(path, second):
    # Check a section near each end so an early decoder exit cannot pass.
    with path.open("rb") as f:
        f.seek(int(second * 48000) * 4)
        frames = f.read(48000 * 4)
    if len(frames) != 48000 * 4:
        raise RuntimeError("expected one full second of PCM")
    data = [lr[0] for lr in struct.iter_unpack("<hh", frames)]
    if max(data) < 200:
        raise RuntimeError("silent PCM")
    # Narrow-band correlation is insensitive to the phase of the SDL buffers.
    def magnitude(freq):
        step = math.tau * freq / 48000
        return math.hypot(*(sum(fn(i * step) * x for i, x in enumerate(data))
                            for fn in (math.cos, math.sin))) / len(data)

    if magnitude(440) < max(100, 4 * magnitude(380), 4 * magnitude(500)):
        raise RuntimeError("missing 440 Hz tone")
    return round(magnitude(440), 1)


def exercise(args, binary, tmp):
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        raise RuntimeError("install FFmpeg and ffprobe on the test host")
    fixture = tmp / "input.mp4"
    audio = tmp / "output.pcm"
    source = "color=red:s=320x180:r=24,drawbox=c=blue:t=fill:enable='mod(trunc(t),2)'"
    if args.motion:
        # Force substantial compressed traffic while retaining a precisely
        # timed colour marker in the top-left corner of every frame.
        source = ("testsrc2=s=640x360:r=24,noise=alls=45:allf=t+u,"
                  "drawbox=w=64:h=64:c=red:t=fill,"
                  "drawbox=w=64:h=64:c=blue:t=fill:enable='mod(trunc(t),2)'")
    subprocess.run([
        ffmpeg, "-v", "error", "-f", "lavfi", "-i", source,
        "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
        "-t", str(args.seconds), "-threads", "1", "-c:v", "libx264",
        "-preset", "ultrafast", "-c:a", "aac", str(fixture)
    ], check=True)
    sender = [sys.executable, "-B", str(ROOT / "scripts/stream_media.py"), str(fixture)]
    if args.av1:
        sender.append("--av1")
    if args.mute:
        sender.append("--mute")
    env = dict(os.environ, JTERM_MEDIA_AUDIO="0" if args.mute else "1",
               SDL_AUDIODRIVER="disk", SDL_DISKAUDIOFILE=str(audio),
               JTERM_MEDIA_FFMPEG_DIR=str(Path(ffmpeg).parent.absolute()))
    command = ([args.runner] if args.runner else []) + [binary]
    with subprocess.Popen(sender, stdout=subprocess.PIPE) as source:
        try:
            trial = subprocess.run(command, stdin=source.stdout, env=env,
                                   stdout=subprocess.PIPE, timeout=args.seconds + 60, check=True)
        finally:
            source.stdout.close()
            # Preserve the original decoder exception on a broken pipe.
            try:
                status = source.wait(timeout=15)
            except subprocess.TimeoutExpired:
                source.kill()
                status = source.wait()
        if status:
            raise RuntimeError(f"sender exited with status {status}")
    result = json.loads(trial.stdout)
    print(json.dumps(result), flush=True)
    changes = result["changes_ms"]
    if (not result["stream"] or len(changes) != args.seconds
            or result["frames"] != args.seconds * 24):
        raise RuntimeError("lost colour transitions or incomplete video")
    skew = [ms - i * 1000 for i, ms in enumerate(changes)]
    result.update(transition_error_ms=skew, codec="av1" if args.av1 else "h264",
                  motion=args.motion, source_bytes=fixture.stat().st_size,
                  platform=platform.platform(), runner=args.runner)
    if not args.mute:
        result.update(tone_amplitude=[tone(audio, 1), tone(audio, args.seconds - 2)],
                      sdl_seconds=audio.stat().st_size / 192000, pcm=pcm_activity(audio))
        if result["pcm"]["longest_gap_ms"] or result["pcm"]["active_blocks"] < args.seconds * 10 - 2:
            raise RuntimeError(f"interrupted or incomplete audio {result['pcm']}")
    elif audio.exists():
        raise RuntimeError("muted stream opened an audio device")
    return result


def main():
    default = "latency.exe" if os.name == "nt" else "latency"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seconds", type=int, default=34)
    parser.add_argument("--av1", action="store_true")
    parser.add_argument("--mute", action="store_true")
    parser.add_argument("--motion", action="store_true",
                        help="640x360 moving test picture with noise and a red/blue marker")
    parser.add_argument("--runner", help="optional target emulator such as qemu-aarch64")
    parser.add_argument("--binary", type=Path,
                        default=ROOT / "crates/jterm_media/target/debug/examples" / default)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if not 4 <= args.seconds <= 512:
        parser.error("the test records between 4 and 512 transitions")
    with tempfile.TemporaryDirectory() as workspace:
        result = exercise(args, args.binary.resolve(strict=True), Path(workspace))
    args.out.write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
