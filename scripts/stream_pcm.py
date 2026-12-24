"""Inspect a stereo 48 kHz, signed 16-bit little-endian SDL disk capture."""
import array
import sys


def pcm_activity(audio):
    """Count complete active blocks. Ignore silence before and after playback."""
    count = longest = total = 0
    last = None
    with audio.open("rb") as source:
        while block := source.read(4800 * 4):
            total += len(block)
            if len(block) < 4800 * 4:
                break
            samples = array.array("h", block)
            if sys.byteorder != "little":
                samples.byteswap()
            left = samples[::2]
            if max(left) > 200 or min(left) < -200:
                count += 1
                if last is not None:
                    longest = max(longest, (total - last) // len(block) - 1)
                last = total
    return dict(seconds=round(total / 192000, 4), active_blocks=count,
                block_ms=100, longest_gap_ms=longest * 100)
