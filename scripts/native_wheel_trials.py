"""Optional repeated XTEST-to-pixel measurements in the probe's private Xvfb."""
import math
import statistics
import time

import numpy as np


PERIOD_NS = 4_000_000
HORIZON_NS = 720_000_000


class _NoMovement(AssertionError):
    """No forward displacement was observed by the deadline."""


def _check_stalled_row(grab, locate, anchor_y, trial):
    """Look for delayed paint after a failed trial without sending another notch."""
    followup = trial['after_deadline'] = []
    for ms in (1200, 2000):
        target = trial['dispatch_ns'] + ms * 1_000_000
        if (delay := target - time.monotonic_ns()) > 0:
            time.sleep(delay / 1e9)
        point = dict(target_ms=ms, begin_ns=time.monotonic_ns())
        followup.append(point)
        try:
            raw = grab()
            point['end_ns'] = time.monotonic_ns()
            point['dy'] = locate(raw) - anchor_y
        except Exception as error:
            point.setdefault('end_ns', time.monotonic_ns())
            point['error'] = str(error)
            break
        if point['dy'] != 0:
            break


def observe_wheel(dispatch, grab, locate, anchor_y, trial):
    """Measure one notch, retaining raw timing and displacement on failure."""
    frames = []
    start = time.monotonic_ns()
    deadline = start + HORIZON_NS
    dispatch()
    # No decoding or logging until the last X11 read. A read that straddles
    # the deadline is evidence about the observer, never a scored position.
    read_error = None
    for offset in range(0, HORIZON_NS + 1, PERIOD_NS):
        if (delay := start + offset - time.monotonic_ns()) > 0:
            time.sleep(delay / 1e9)
        begin = time.monotonic_ns()
        if begin >= deadline:
            break
        try:
            data = grab()
        except Exception as error:
            read_error = error
            data = None
        end = time.monotonic_ns()
        frames.append((begin, end, data))
        if end >= deadline or read_error is not None:
            break

    stopped = time.monotonic_ns()
    trace, timely, changes = [], [], []
    previous_end, previous = start, 0
    for begin, end, data in frames:
        point = dict(begin_ns=begin, end_ns=end, gap_ns=end - previous_end,
                     in_time=end < deadline, dy=None)
        trace.append(point)
        previous_end = end
        if not point['in_time']:
            trial['late_read'] = point
        elif data is not None:
            timely.append(point)
        if data is None and read_error is not None:
            point['read_error'] = str(read_error)
            continue
        try:
            offset = point['dy'] = locate(data) - anchor_y
        except Exception as error:
            point['decode_error'] = str(error)
            if read_error is None:
                read_error = error
            continue
        if not point['in_time']:
            continue
        if offset != previous:
            changes.append(((end - start) / 1e6, offset))
        previous = offset

    trial.update(dispatch_ns=start, deadline_ns=deadline, stopped_ns=stopped,
                 last_read_ns=trace[-1]['end_ns'] if trace else None,
                 last_gap_ns=trace[-1]['gap_ns'] if trace else None,
                 longest_gap_ns=max((point['gap_ns'] for point in trace), default=None),
                 last_in_time_ns=timely[-1]['end_ns'] if timely else None,
                 final_px=timely[-1]['dy'] if timely else None,
                 reads=len(timely), trace=trace, changes_ms_px=changes)
    if read_error is not None:
        raise read_error
    if not changes or previous <= 0:
        raise _NoMovement('wheel produced no visible history movement')
    positions = [0] + [p[1] for p in changes]
    if any(b < a - 1 for a, b in zip(positions, positions[1:])):
        raise AssertionError(f'backward wheel step (trial {trial["trial"]}, row {trial["row"]}, '
                             f'ms and px {changes})')
    trial.update(first_ms=changes[0][0], first_px=changes[0][1],
                 sampled_positions=len(set(positions)),
                 median_read_ms=statistics.median(p['end_ns'] - p['begin_ns'] for p in timely) / 1e6)
    # The compact successful trace retains changes and any overrun separately.
    del trial['trace']


def measure(display_name, count, capture, decode, decode_crop, *, report=None):
    if report is None:
        report = {}
    samples = []
    report.update(scope='Xvfb XTEST wheel to first changed pixel of the same numbered middle row',
                  clock='monotonic_ns', idle_ms=400, requested_period_ms=PERIOD_NS // 1_000_000,
                  horizon_ms=HORIZON_NS // 1_000_000, requested_trials=count, trials=samples)

    # The default smoke test only needs Pillow. Keep Xlib an optional dependency.
    from Xlib import X, display
    from Xlib.ext import xtest

    conn = display.Display(display_name)
    try:
        screen = conn.screen()
        assert screen.root_depth == 24 and conn.has_extension('XTEST')
        for index in range(count):
            # The caller serializes this report even when the trial raises.
            trial = report['failure'] = dict(trial=index)
            # An idle animation clock must not charge this gap to the next notch.
            time.sleep(.4)
            before = decode(capture())
            assert len(before) >= 12, 'need a full viewport of colored markers'
            anchor = before[len(before) // 2]
            trial['row'] = anchor['id']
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

            def dispatch():
                xtest.fake_input(conn, X.ButtonPress, 4)
                xtest.fake_input(conn, X.ButtonRelease, 4)
                conn.flush()

            try:
                observe_wheel(dispatch, grab, locate, anchor['y'], trial)
            except _NoMovement:
                # Keep the failed trace, original exception and strict deadline.
                if trial.get('final_px') == 0 and not trial['changes_ms_px']:
                    _check_stalled_row(grab, locate, anchor['y'], trial)
                raise
            samples.append(report.pop('failure'))
        report.update(median_first_ms=statistics.median(t['first_ms'] for t in samples),
                      median_first_px=statistics.median(t['first_px'] for t in samples),
                      median_positions=statistics.median(t['sampled_positions'] for t in samples))
        return report
    finally:
        conn.close()
