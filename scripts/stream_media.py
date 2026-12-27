#!/usr/bin/env python3
"""Play a local video as a paced, seek-free JTS stream over a terminal PTY.

Each small OSC 1337 File is an ordered envelope for one fixed placement.
Only the sender accesses the path. A remote terminal never receives its name.
"""
import argparse
import json
from pathlib import Path
import secrets
import struct
import subprocess
import sys

from inline_media import packet, write_all

MAGIC = b"\x89JTS\r\n\x1a\n"
CHUNK_SIZE = 32768


def probe(path, max_width, max_height):
    if any(type(n) is not int or n < 2 for n in (max_width, max_height)):
        raise ValueError("expected integer video bounds of at least two pixels")
    info = subprocess.check_output([
        "ffprobe", "-v", "error", "-protocol_whitelist", "file", "-show_entries",
        "stream=codec_type,width,height:stream_disposition=attached_pic", "-of", "json",
        "-i", str(path),
    ], timeout=15)
    result = json.loads(info)
    streams = result.get("streams") if isinstance(result, dict) else None
    if not isinstance(streams, list) or not all(
            isinstance(s, dict) and isinstance(s.get("disposition", {}), dict) for s in streams):
        raise ValueError("invalid ffprobe stream description")
    video = next((s for s in streams if s.get("codec_type") == "video"
                  and not s.get("disposition", {}).get("attached_pic")), None)
    if not video or any(type(video.get(k)) is not int or video[k] <= 0 for k in ("width", "height")):
        raise ValueError("expected a video stream")
    width, height = video["width"], video["height"]
    # Keep an exact limiting dimension before rounding down for yuv420p.
    if width > max_width or height > max_height:
        if width * max_height >= height * max_width:
            width, height = max_width, height * max_width // width
        else:
            width, height = width * max_height // height, max_height
    size = tuple(max(2, d // 2 * 2) for d in (width, height))
    return size, any(s.get("codec_type") == "audio" for s in streams)


def _validate_options(fps, av1, cluster_ms, av1_kbps):
    if type(fps) is not int or not 1 <= fps <= 60:
        raise ValueError("expected 1–60 fps")
    if type(cluster_ms) is not int or not 50 <= cluster_ms <= 500:
        raise ValueError("cluster duration must be between 50 and 500 ms")
    if av1_kbps is not None:
        if not av1:
            raise ValueError("--av1-kbps requires --av1")
        if type(av1_kbps) is not int or not 128 <= av1_kbps <= 3500:
            raise ValueError("--av1-kbps must be between 128 and 3500")


def encoder(path, size, fps, audio, av1, cluster_ms=100, av1_kbps=None):
    # Map both streams onto one CFR presentation timeline. A late audio
    # track gets silence, a late video track a held first picture.
    w, h = size
    _validate_options(fps, av1, cluster_ms, av1_kbps)
    if any(type(d) is not int or not 2 <= d <= 1920 or d % 2 for d in size) or w * h > 1280 * 720:
        raise ValueError("expected even dimensions within the JTS pixel budget")
    if av1 and min(size) < 64:
        raise ValueError("AV1 needs both dimensions >= 64")
    # Allow the first cluster to flush before pacing input in real time.
    burst = (cluster_ms + 200) / 1000
    args = [
        "ffmpeg", "-nostdin", "-v", "error", "-protocol_whitelist", "file",
        "-readrate", "1", "-readrate_initial_burst", f"{burst:.3f}", "-threads", "2",
        "-noautorotate", "-i", str(path), "-map", "0:V:0", "-map_metadata", "-1",
        "-map_chapters", "-1", "-vf", f"fps={fps}:start_time=0,scale={w}:{h},setsar=1",
        "-pix_fmt", "yuv420p", "-threads", "2", "-g", str(fps),
    ]
    if av1:
        # SVT supplies the sequence header before the first packet even when
        # writing to a non-seekable Matroska pipe. Use low-delay prediction.
        # Unconstrained quality on noisy frames can exceed the receiver's
        # compressed queue in a second. Select SVT low-delay CBR directly.
        # A fixed target is not a hard cap on individual frames or clusters.
        # A muxed Opus track can add a second independently paced reader.
        # At 640x360 and 24 fps the audio-enabled ring has room for about 17 seconds
        # at the lower target before container overhead.
        kbps = av1_kbps if av1_kbps is not None else (2400 if audio else 3500)
        # At small sizes SVT's fastest low-delay modes can reuse stale
        # blocks for subtle text changes. Spend the extra search budget
        # on small streams only, keeping larger live encodes inexpensive.
        preset = "10" if w * h * fps <= 320 * 240 * 30 else "12"
        args += ["-c:v", "libsvtav1", "-preset", preset, "-svtav1-params",
                 f"lp=2:pred-struct=1:rc=2:tbr={kbps}:buf-sz=250:buf-initial-sz=150:buf-optimal-sz=170"]
    else:
        args += ["-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency",
                 "-bf", "0", "-crf", "22", "-maxrate", "4M", "-bufsize", "1M"]
    if audio:
        args += ["-map", "0:a:0", "-af", "aresample=async=1:first_pts=0",
                 "-c:a", "libopus", "-ar", "48000", "-ac", "2", "-b:a", "96k"]
    # Longer clusters reduce PTY traffic and queue pressure at low bitrates.
    # A cluster can span multiple envelopes. Each still has a hard size cap.
    return args + ["-cluster_time_limit", str(cluster_ms), "-flush_packets", "1", "-live", "1",
                   "-f", "matroska", "pipe:1"]


def play(path, output, width=None, height=None, stretch=False, fps=24, max_width=640,
         max_height=360, mute=False, av1=False, cluster_ms=100, av1_kbps=None):
    _validate_options(fps, av1, cluster_ms, av1_kbps)
    path = path.resolve(strict=True)
    if not path.is_file():
        raise ValueError("expected a regular local file")
    size, has_audio = probe(path, max_width, max_height)
    if av1 and min(size) < 64:
        # SVT needs at least 64 pixels on each axis.
        factor = 64 / min(size)
        size = tuple(round(d * factor / 2) * 2 for d in size)
        if size[0] > max_width or size[1] > max_height:
            raise ValueError("AV1 needs both dimensions >= 64 within the selected bounds")
    audio = has_audio and not mute
    command = encoder(path, size, fps, audio, av1, cluster_ms, av1_kbps)
    prefix = MAGIC + struct.pack(">Q", secrets.randbits(64) or 1)
    header = prefix + struct.pack(">IHHBB", 0, *size, fps, int(audio) | (int(av1) << 1))
    opening = packet(header, width, height, stretch)
    # The encoder and terminal share a PTY. Some libraries (notably SVT)
    # bypass FFmpeg's log level and print enough lines to scroll the live
    # placement off screen. Report failure once, after the final envelope.
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as proc:
        try:
            # Encoder startup is outside the receiver's progress watchdog.
            # Send the opening with the first bytes, so a slow or failed
            # encoder cannot leave a blank placement holding a decoder slot.
            chunk = proc.stdout.read1(CHUNK_SIZE)
            if not chunk:
                raise ValueError("FFmpeg produced no stream")
            write_all(output, opening)
            seq = 1
            while True:
                write_all(output, packet(prefix + struct.pack(">I", seq) + chunk))
                output.flush()
                if not chunk:
                    break
                seq += 1
                chunk = proc.stdout.read1(CHUNK_SIZE)
            if proc.wait(timeout=5):
                raise ValueError("FFmpeg could not stream the file")
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    # The output pipe may already be full when a terminal
                    # disconnects. Do not wait forever for a graceful flush.
                    proc.kill()
                    proc.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", type=Path)
    parser.add_argument("--width", type=int, help="terminal columns")
    parser.add_argument("--height", type=int, help="terminal rows")
    parser.add_argument("--stretch", action="store_true", help="fill the cell box exactly")
    parser.add_argument("--fps", type=int, default=24)
    parser.add_argument("--cluster-ms", type=int, default=100,
                        help="Matroska cluster duration from 50 to 500 ms (default 100). "
                             "Larger values reduce small writes on slow terminals.")
    parser.add_argument("--max-width", type=int, default=640, help="video pixels (default 640)")
    parser.add_argument("--max-height", type=int, default=360, help="video pixels (default 360)")
    parser.add_argument("--mute", action="store_true", help="omit the audio track entirely")
    parser.add_argument("--av1", action="store_true", help="encode AV1 instead of H.264")
    parser.add_argument("--av1-kbps", type=int,
                        help="AV1 target in kbit/s (128-3500, default 2400 with audio, 3500 without)")
    args = vars(parser.parse_args())
    if not (1 <= args["fps"] <= 60 and 2 <= args["max_width"] <= 1280
            and 2 <= args["max_height"] <= 720):
        parser.error("expected 1–60 fps, width 2–1280 and height 2–720")
    try:
        play(args.pop("file"), sys.stdout.buffer, **args)
        write_all(sys.stdout.buffer, b"\r\n")
        sys.stdout.buffer.flush()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
