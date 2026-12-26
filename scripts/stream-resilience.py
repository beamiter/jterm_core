#!/usr/bin/env python3
"""Exercise the real VT + decoder across a delayed view and a compositor stall.

Use the same instrumented examples/latency.rs to link both library revisions.
The comparison deliberately prebuffers input, then withholds only display
sampling. The VT, compressed readers, decoder and audio device keep running.
"""
import argparse
import array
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

from inline_media import packet
from stream_pcm import check_continuous_tone, pcm_activity
from stream_media import MAGIC, CHUNK_SIZE

ROOT = Path(__file__).resolve().parents[1]
FPS = 24


def fixture(directory, ffmpeg, seconds):
    clip = directory / "av.mkv"
    subprocess.run([
        ffmpeg, "-nostdin", "-v", "error", "-f", "lavfi", "-i",
        "color=red:s=320x180:r=24,drawbox=c=blue:t=fill:enable='mod(trunc(t),2)'",
        "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
        "-t", str(seconds), "-threads", "1", "-c:v", "libx264", "-preset", "veryfast",
        "-tune", "zerolatency", "-bf", "0", "-g", "24", "-c:a", "libopus", "-ac", "2",
        "-b:a", "96k", "-cluster_time_limit", "100", "-live", "1", str(clip)
    ], check=True)
    return clip.read_bytes()


def envelopes(clip, size):
    prefix = MAGIC + struct.pack(">Q", 1)
    parts = [struct.pack(">HHBB", 320, 180, FPS, 1)]
    parts.extend(clip[i:i + size] for i in range(0, len(clip), size))
    parts.append(b"")
    return b"".join(packet(prefix + struct.pack(">I", i) + data) for i, data in enumerate(parts))


def inspect_pcm(path):
    if not path.is_file():
        return dict(pcm_seconds=0, active_ms=0, max_silence_ms=None, tail_tone=False)
    activity = pcm_activity(path)
    with path.open("rb") as source:
        source.seek(max(0, path.stat().st_size - 192000))
        samples = array.array("h", source.read())
    if sys.byteorder != "little":
        samples.byteswap()
    tail = samples[::2]
    step = math.tau * 440 / 48000
    tone = math.hypot(*(sum(f(step * i) * x for i, x in enumerate(tail))
                        for f in (math.sin, math.cos))) / 48000
    return dict(pcm_seconds=activity["seconds"], active_ms=activity["active_blocks"] * 100,
                max_silence_ms=activity["longest_gap_ms"], tail_tone=tone > 100)


def measure(exe, wire, audio, directory, seconds, start, stall):
    audio.unlink(missing_ok=True)
    env = dict(os.environ, JTERM_MEDIA_FFMPEG_DIR=str(directory), JTERM_MEDIA_AUDIO="1",
               SDL_AUDIODRIVER="disk", SDL_DISKAUDIOFILE=str(audio),
               JTERM_BENCH_TRACE="1", JTERM_BENCH_STARTUP_MS=str(start),
               JTERM_BENCH_STALL_MS=str(stall))
    result = subprocess.run([str(exe)], env=env, input=wire, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, timeout=seconds + 50)
    r = inspect_pcm(audio)
    if result.returncode:
        r.update(error=result.stderr.decode(errors="replace")[-500:], passed=False)
        return r
    r.update(json.loads(result.stdout))
    samples = r.pop("samples")
    if stall:
        # Exclude the intentionally blocked interval. Count how far behind
        # the last pre-stall frame the first new observation has advanced.
        resume = r["first_us"] + (2000 + stall) * 1000
        after = [(i, us) for i, us in samples if us >= resume]
        before = [(i, us) for i, us in samples if us < resume]
        if before and after:
            r["resume_advance_frames"] = after[0][0] - before[-1][0]
            r["resume_wait_ms"] = round((after[0][1] - resume) / 1000, 2)
    gaps = [(b[1] - a[1]) / 1000 for a, b in zip(samples, samples[1:])]
    r["p95_sample_interval_ms"] = sorted(gaps)[math.ceil(len(gaps) * .95) - 1] if gaps else None
    try:
        r.update(check_continuous_tone(audio, seconds, r.get("audio_frames")))
    except (OSError, RuntimeError) as error:
        r.update(passed=False, error=str(error))
        return r
    # A pre-recovery binary still has to deliver the full-duration track.
    expected_ms = seconds * 1000 - r["overlap_frames"] / 48
    r["passed"] = (r["frames"] == seconds * FPS and r["active_ms"] >= expected_ms - 200
                   and r["tail_tone"] and r["max_silence_ms"] == 0)
    return r


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--fixture-out", type=Path, help="save the test input for the Rust clock probe")
    parser.add_argument("--seconds", type=int, default=9)
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--baseline", type=Path)
    name = "latency.exe" if os.name == "nt" else "latency"
    parser.add_argument("--binary", type=Path,
                        default=ROOT / "crates/jterm_media/target/debug/examples" / name)
    args = parser.parse_args()
    if not 7 <= args.seconds <= 60 or not 1 <= args.runs <= 20:
        parser.error("use 7–60 seconds and 1–20 runs")
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        parser.error("install ffmpeg and ffplay in the same trusted directory")
    folder = Path(ffmpeg).absolute().parent
    variants = [("current", args.binary.resolve(strict=True))]
    if args.baseline:
        variants.insert(0, ("baseline", args.baseline.resolve(strict=True)))
    tests = [("normal", 0, 0, CHUNK_SIZE), ("cold", 2600, 0, CHUNK_SIZE),
             ("stall", 0, 2500, CHUNK_SIZE), ("fragmented", 2100, 0, 512)]
    data = dict(platform=platform.platform(), seconds=args.seconds, runs=args.runs,
                codec="H.264 + Opus", fps=FPS, results=[])
    with tempfile.TemporaryDirectory() as root:
        directory = Path(root)
        clip = fixture(directory, ffmpeg, args.seconds)
        if args.fixture_out:
            args.fixture_out.write_bytes(clip)
        for iteration in range(args.runs):
            for i, (scenario, start, stall, size) in enumerate(tests):
                wire = envelopes(clip, size)
                for label, exe in variants[::(-1 if (i + iteration) % 2 else 1)]:
                    result = measure(exe, wire, directory / "audio.pcm", folder, args.seconds,
                                     start, stall)
                    data["results"].append(dict(variant=label, scenario=scenario,
                                                startup_ms=start, stall_ms=stall,
                                                payload_limit=size, **result))
                    print(label, scenario, result.get("frames"), result["active_ms"],
                          result.get("resume_advance_frames"), result["passed"], flush=True)
                    args.out.write_text(json.dumps(data, indent=2) + "\n", encoding="utf8")
    if not all(r["passed"] for r in data["results"] if r["variant"] == "current"):
        raise SystemExit("current revision failed a continuity check")


if __name__ == "__main__":
    main()
