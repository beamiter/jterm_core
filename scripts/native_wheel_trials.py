"""Optional repeated XTEST-to-pixel measurements in the probe's private Xvfb."""
import math
import statistics
import time

import numpy as np


def measure(display_name, count, capture, decode, decode_crop):
    # The default smoke test only needs Pillow. Keep Xlib an optional dependency.
    from Xlib import X, display
    from Xlib.ext import xtest

    conn = display.Display(display_name)
    try:
        screen = conn.screen()
        assert screen.root_depth == 24 and conn.has_extension('XTEST')
        samples = []
        for index in range(count):
            # An idle animation clock must not charge this gap to the next notch.
            time.sleep(.4)
            before = decode(capture())
            assert len(before) >= 12, 'need a full viewport of colored markers'
            anchor = before[len(before) // 2]
            x = anchor['x'] - 3
            y = anchor['y'] - 5
            width = math.ceil(anchor['cell'] * 14) + 6
            height = (before[1]['y'] - before[0]['y']) * 6
            assert 0 <= x and 0 <= y and x + width <= screen.width_in_pixels
            assert y + height <= screen.height_in_pixels

            def grab():
                return screen.root.get_image(x, y, width, height, X.ZPixmap, 0xffffffff).data

            def locate(raw):
                # Private 24-bit Xvfb on little-endian Linux uses BGRX pixels.
                pixels = np.frombuffer(raw, dtype=np.uint8).reshape(height, width, 4)
                matches = [row['y'] + y for row in decode_crop(pixels[:, :, 2::-1], 0, width)
                           if row['id'] == anchor['id']]
                assert len(matches) == 1, 'tracked row left the sampled strip'
                return matches[0]

            assert locate(grab()) == anchor['y'], 'viewport was still moving at dispatch'
            frames = []
            start = time.monotonic_ns()
            xtest.fake_input(conn, X.ButtonPress, 4)
            xtest.fake_input(conn, X.ButtonRelease, 4)
            conn.flush()
            # Sample the same region throughout. Decode only after collecting
            # the trace, so Python image analysis never delays a later sample.
            for i in range(181):
                deadline = start + i * 4_000_000
                if (delay := deadline - time.monotonic_ns()) > 0:
                    time.sleep(delay / 1e9)
                begin = time.monotonic_ns()
                data = grab()
                end = time.monotonic_ns()
                frames.append((end, end - begin, data))
                if end >= start + 720_000_000:
                    break
            positions = [(round((end - start) / 1e6, 3), locate(data) - anchor['y'])
                         for end, _, data in frames]
            changes = []
            previous = 0
            for ms, offset in positions:
                if offset != previous:
                    changes.append((ms, offset))
                previous = offset
            assert changes and previous > 0, 'wheel produced no visible history movement'
            assert all(b >= a - 1 for a, b in zip([0] + [p[1] for p in changes],
                                                  [p[1] for p in changes])), f'backward wheel step (trial {index}, row {anchor["id"]}, ms and px {changes})'
            samples.append(dict(trial=index, row=anchor['id'], changes_ms_px=changes,
                                first_ms=changes[0][0], first_px=changes[0][1],
                                final_px=previous, sampled_positions=len({0, *(p[1] for p in changes)}),
                                reads=len(frames),
                                median_read_ms=statistics.median(t[1] for t in frames) / 1e6))
        return dict(scope='Xvfb XTEST wheel to first changed pixel of the same numbered middle row',
                    idle_ms=400, requested_period_ms=4, horizon_ms=720, trials=samples,
                    median_first_ms=statistics.median(t['first_ms'] for t in samples),
                    median_first_px=statistics.median(t['first_px'] for t in samples),
                    median_positions=statistics.median(t['sampled_positions'] for t in samples))
    finally:
        conn.close()
