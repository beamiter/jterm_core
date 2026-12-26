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
import time

from stream_pcm import check_markers, pcm_activity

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
    signal = "sine=frequency=440:sample_rate=48000"
    if args.audio_markers:
        signal = r"aevalsrc=0.125*sin(2*PI*t*(440+440*mod(floor(t)\,2))):s=48000"
    source = "color=red:s=320x180:r=24,drawbox=c=blue:t=fill:enable='mod(trunc(t),2)'"
    if args.motion:
        # Force substantial compressed traffic while retaining a precisely
        # timed colour marker in the top-left corner of every frame.
        source = ("testsrc2=s=640x360:r=24,noise=alls=45:allf=t+u,"
                  "drawbox=w=64:h=64:c=red:t=fill,"
                  "drawbox=w=64:h=64:c=blue:t=fill:enable='mod(trunc(t),2)'")
    subprocess.run([
        ffmpeg, "-v", "error", "-f", "lavfi", "-i", source,
        "-f", "lavfi", "-i", signal,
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
    started = time.monotonic()
    timeout = args.timeout or args.seconds + 60
    with subprocess.Popen(sender, stdout=subprocess.PIPE) as source:
        try:
            trial = subprocess.run(command, stdin=source.stdout, env=env,
                                   stdout=subprocess.PIPE, timeout=timeout, check=True)
        except (subprocess.TimeoutExpired, subprocess.CalledProcessError) as error:
            # A failed run must not erase the evidence of how much audio
            # made it through. Never represent this file as a successful run.
            failure = dict(passed=False, error=str(error), timeout_seconds=timeout,
                           elapsed_seconds=round(time.monotonic() - started, 3),
                           pcm=pcm_activity(audio) if audio.exists() else None)
            args.out.write_text(json.dumps(failure, indent=2) + "\n")
            raise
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
    result.update(elapsed_seconds=round(time.monotonic() - started, 3), timeout_seconds=timeout,
                  seconds=args.seconds, passed=False)
    if audio.exists():
        result["pcm"] = pcm_activity(audio)
    args.out.write_text(json.dumps(result, indent=2) + "\n")
    ingress = result.get("stream_ingress")
    if ingress and ingress["rejected"]:
        raise RuntimeError(f"encoded input rejected: {ingress}")
    changes = result["changes_ms"]
    if (not result["stream"] or len(changes) != args.seconds
            or result["frames"] != args.seconds * 24):
        raise RuntimeError("lost colour transitions or incomplete video")
    skew = [ms - i * 1000 for i, ms in enumerate(changes)]
    result.update(transition_error_ms=skew, codec="av1" if args.av1 else "h264",
                  motion=args.motion, source_bytes=fixture.stat().st_size,
                  platform=platform.platform(), runner=args.runner)
    if not args.mute:
        expected = args.seconds
        if args.check_recovery:
            # Measure the actual output separately from the source timeline.
            # A shortened file by itself is never proof of clock recovery.
            frames = result["audio_frames"]
            original, output = frames["source"], frames["output"]
            if (frames["rate"] != 48000 or abs(original - args.seconds * 48000) > 1920
                    or not 3 * original <= 4 * output <= 4 * original):
                raise RuntimeError(f"incomplete source or invalid time mapping {frames}")
            expected = output / 48000
            captured = audio.stat().st_size / 192000
            if abs(captured - expected) > 0.20:
                raise RuntimeError(f"PCM duration {captured} does not match submitted {expected}")
            if max(map(abs, skew)) > 1500:
                raise RuntimeError(f"wall-clock drift exceeded 1.5 s: {skew}")
            result.update(overlap_frames=original - output)
        result.update(sdl_seconds=audio.stat().st_size / 192000)
        if args.audio_markers:
            result.update(check_markers(audio, args.seconds))
        else:
            result.update(tone_amplitude=[tone(audio, 1), tone(audio, expected - 2)])
        if result["pcm"]["longest_gap_ms"] or result["pcm"]["active_blocks"] < expected * 10 - 2:
            raise RuntimeError(f"interrupted or incomplete audio {result['pcm']}")
    elif audio.exists():
        raise RuntimeError("muted stream opened an audio device")
    result["passed"] = True
    print(json.dumps(result), flush=True)
    return result


def main():
    default = "latency.exe" if os.name == "nt" else "latency"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seconds", type=int, default=34)
    parser.add_argument("--av1", action="store_true")
    parser.add_argument("--mute", action="store_true")
    parser.add_argument("--audio-markers", action="store_true",
                        help="check every second of alternating 440/880 Hz audio against the clip")
    parser.add_argument("--check-recovery", action="store_true",
                        help="also check the time map and bound drift during a loaded-device test")
    parser.add_argument("--motion", action="store_true",
                        help="640x360 moving test picture with noise and a red/blue marker")
    parser.add_argument("--timeout", type=int,
                        help="diagnostic wall-time limit in seconds (default duration + 60)")
    parser.add_argument("--runner", help="optional target emulator such as qemu-aarch64")
    parser.add_argument("--binary", type=Path,
                        default=ROOT / "crates/jterm_media/target/debug/examples" / default)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if (args.audio_markers or args.check_recovery) and args.mute:
        parser.error("clock recovery and tone markers require audio")
    if not 4 <= args.seconds <= 512:
        parser.error("the test records between 4 and 512 transitions")
    if args.timeout is not None and not args.seconds <= args.timeout <= 1800:
        parser.error("timeout must be at least the clip duration and at most 1800 seconds")
    with tempfile.TemporaryDirectory() as workspace:
        result = exercise(args, args.binary.resolve(strict=True), Path(workspace))
    args.out.write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
