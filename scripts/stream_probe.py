"""Shared, deterministic picture identifiers for real display tests."""
import subprocess

import numpy as np


def make_fixture(home, seconds, *, desktop=False):
    # Alternate two colours on exact second boundaries, including after the
    # previous 30s/256-frame limits. Reference tone is 440Hz stereo.
    fixture = home / "source.mp4"
    # Encode a 12-bit 24 Hz frame counter in low-contrast horizontal
    # positions. Both tint levels still satisfy the red/blue rectangle test.
    source = "color=red:s=320x180:r=24,format=rgb24,drawbox=c=blue:t=fill:enable='mod(trunc(t),2)'"
    if desktop:
        # Fixed registration marks above the number distinguish frame zero
        # from browser chrome and unrelated saturated desktop rectangles.
        for x in (0, 160):
            source += f",drawbox=x={x}:y=0:w=80:h=40:c=white@0.16:t=fill"
    if seconds * 24 <= 4096:
        source += "".join(
            f",drawbox=x={40 + i * 20}:y=40:w=20:h=100:c=white@0.16:t=fill:enable='bitand(n,{1 << i})'"
            for i in range(12)
        )
    subprocess.run([
        "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
        source + ",format=yuv420p",
        "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
        "-t", str(seconds), "-threads", "1", "-c:v", "libx264", "-preset", "ultrafast",
        "-c:a", "aac", str(fixture)
    ], check=True)
    return fixture


def media_rectangle(image, color, min_x):
    # A filled rectangle excludes icons, tab chrome and colored text. Require
    # the new rectangle to the right of all previously observed animations.
    r, g, b = np.asarray(image).transpose(2, 0, 1)
    if color == "red":
        mask = (r > 180) & (b < 70) & (g < 70)
    else:
        mask = (b > 180) & (r < 70) & (g < 70)
    mask[:, :min_x] = False
    # Flag emoji and window icons may contain the same intense reds.
    # Keep a contiguous filled block, never the union of detached islands.
    def largest_run(indices):
        return max(np.split(indices, np.flatnonzero(np.diff(indices) > 1) + 1), key=len)

    ys = largest_run(np.flatnonzero(mask.sum(axis=1) >= 35))
    if len(ys) < 30:
        return None
    xs = largest_run(np.flatnonzero(mask[ys].sum(axis=0) >= 0.95 * len(ys)))
    if len(xs) < 35:
        return None
    return tuple(int(v) for v in (xs.min(), ys.min(), xs.max(), ys.max()))


def frame_number(bits):
    # Ignore occluded or half-updated scanlines.
    if len(bits) != 12:
        return None
    red = ((bits[0] >> 16) & 255) > 180
    n = 0
    for i, rgb in enumerate(bits):
        r, g, b = (rgb >> 16) & 255, (rgb >> 8) & 255, rgb & 255
        primary, other = (r, b) if red else (b, r)
        if primary < 180 or other >= 70 or g >= 70:
            return None
        if g >= 20:
            n |= 1 << i
    return n if red == (n // 24 % 2 == 0) else None
