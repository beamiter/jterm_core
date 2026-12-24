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

from inline_media import packet

MAGIC = b"\x89JTS\r\n\x1a\n"
CHUNK_SIZE = 32768


def probe(path, max_width, max_height):
    info = subprocess.check_output([
        "ffprobe", "-v", "error", "-protocol_whitelist", "file", "-show_entries",
        "stream=codec_type,width,height:stream_disposition=attached_pic", "-of", "json",
        "-i", str(path),
    ], timeout=15)
    streams = json.loads(info)["streams"]
    video = next((s for s in streams if s["codec_type"] == "video"
                  and not s.get("disposition", {}).get("attached_pic")), None)
    if not video or min(video["width"], video["height"]) <= 0:
        raise ValueError("expected a video stream")
    width, height = video["width"], video["height"]
    scale = min(1, max_width / width, max_height / height)
    size = tuple(max(2, int(d * scale) // 2 * 2) for d in (width, height))
    return size, any(s["codec_type"] == "audio" for s in streams)


def encoder(path, size, fps, audio, av1):
    # Map both streams onto one CFR presentation timeline. A late audio
    # track gets silence, a late video track a held first picture.
    w, h = size
    args = [
        "ffmpeg", "-nostdin", "-v", "error", "-protocol_whitelist", "file",
        "-readrate", "1", "-readrate_initial_burst", "0.30", "-threads", "2",
        "-noautorotate", "-i", str(path), "-map", "0:V:0", "-map_metadata", "-1",
        "-map_chapters", "-1", "-vf", f"fps={fps}:start_time=0,scale={w}:{h},setsar=1",
        "-pix_fmt", "yuv420p", "-threads", "2", "-g", str(fps),
    ]
    if av1:
        # SVT supplies the sequence header before the first packet even when
        # writing to a non-seekable Matroska pipe. Use low-delay prediction.
        args += ["-c:v", "libsvtav1", "-preset", "12", "-svtav1-params", "lp=2:pred-struct=1"]
    else:
        args += ["-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency",
                 "-bf", "0", "-crf", "22", "-maxrate", "4M", "-bufsize", "1M"]
    if audio:
        args += ["-map", "0:a:0", "-af", "aresample=async=1:first_pts=0",
                 "-c:a", "libopus", "-ar", "48000", "-ac", "2", "-b:a", "96k"]
    # Group small packets into short clusters. The 300 ms initial burst
    # covers the mux delay and gives low-bitrate clips space for device jitter
    # in the receiver's fixed 64-envelope queue.
    return args + ["-cluster_time_limit", "100", "-flush_packets", "1", "-live", "1",
                   "-f", "matroska", "pipe:1"]


def play(path, output, width=None, height=None, stretch=False, fps=24, max_width=640,
         max_height=360, mute=False, av1=False):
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
    prefix = MAGIC + struct.pack(">Q", secrets.randbits(64) or 1)
    header = prefix + struct.pack(">IHHBB", 0, *size, fps, int(audio) | (int(av1) << 1))
    opening = packet(header, width, height, stretch)
    # The encoder and terminal share a PTY. Some libraries (notably SVT)
    # bypass FFmpeg's log level and print enough lines to scroll the live
    # placement off screen. Report failure once, after the final envelope.
    with subprocess.Popen(encoder(path, size, fps, audio, av1), stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as proc:
        try:
            output.write(opening)
            output.flush()
            seq = 1
            while True:
                chunk = proc.stdout.read1(CHUNK_SIZE)
                output.write(packet(prefix + struct.pack(">I", seq) + chunk))
                output.flush()
                if not chunk:
                    break
                seq += 1
            if proc.wait():
                raise ValueError("FFmpeg could not stream the file")
        finally:
            if proc.poll() is None:
                proc.terminate()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", type=Path)
    parser.add_argument("--width", type=int, help="terminal columns")
    parser.add_argument("--height", type=int, help="terminal rows")
    parser.add_argument("--stretch", action="store_true", help="fill the cell box exactly")
    parser.add_argument("--fps", type=int, default=24)
    parser.add_argument("--max-width", type=int, default=640, help="video pixels (default 640)")
    parser.add_argument("--max-height", type=int, default=360, help="video pixels (default 360)")
    parser.add_argument("--mute", action="store_true", help="omit the audio track entirely")
    parser.add_argument("--av1", action="store_true", help="encode AV1 instead of H.264")
    args = vars(parser.parse_args())
    if not (1 <= args["fps"] <= 60 and 2 <= args["max_width"] <= 1280
            and 2 <= args["max_height"] <= 720):
        parser.error("expected 1–60 fps, width 2–1280 and height 2–720")
    try:
        play(args.pop("file"), sys.stdout.buffer, **args)
        sys.stdout.buffer.write(b"\r\n")
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
