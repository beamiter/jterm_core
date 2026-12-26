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


def check_markers(audio, seconds):
    """Verify every 440/880 Hz second in the SDL capture, including shortened blocks."""
    import math
    # Take one stereo sample in five. Each 50 ms window contains an integer
    # number of cycles at both frequencies. Correlate both phases.
    n = 480
    waves = [[tuple(fn(math.tau * hz * i / 9600) for i in range(n))
              for fn in (math.cos, math.sin)] for hz in (440, 880)]
    counts = []
    levels = []
    tail = False
    with audio.open("rb") as source:
        while len(block := source.read(2400 * 4)) == 2400 * 4:
            samples = array.array("h", block)
            if sys.byteorder != "little":
                samples.byteswap()
            left = samples[::10]
            peaks = [math.hypot(*(sum(x * y for x, y in zip(left, wave)) for wave in pair)) / n
                     for pair in waves]
            level = max(peaks)
            if level < 100:
                tail = bool(counts)
                continue
            if tail:
                raise RuntimeError("missing tone inside SDL playback")
            high = peaks[1] > peaks[0]
            if not counts or high != (len(counts) - 1) % 2:
                if high != len(counts) % 2:
                    raise RuntimeError("wrong initial tone")
                counts.append(0)
                levels.append(0)
            counts[-1] += 1
            levels[-1] = max(levels[-1], round(level))
    # Each source second contributes 750–1000 ms after overlap-add. Allow
    # one partially covered window at a transition or the end of playback.
    if len(counts) != seconds or any(not 14 <= value <= 21 for value in counts):
        raise RuntimeError(f"expected {seconds} alternating tone segments, got {counts}")
    return dict(marker_ms=[50 * value for value in counts], marker_amplitudes=levels)
