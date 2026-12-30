#!/usr/bin/env python3
"""Check the PTY and pixel witnesses without starting a desktop session."""
import json
import os
from pathlib import Path
import runpy
import select
import signal
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from PIL import Image, ImageDraw


probe = runpy.run_path(str(Path(__file__).with_name('native-cli-reading-smoke.py')))
wheel = runpy.run_path(str(Path(__file__).with_name('native_wheel_trials.py')))


class WheelTrials(unittest.TestCase):
    def observe(self, frames, *, dispatch_ns=0, expected_error=None):
        now = 100
        pending = iter(frames)
        trial = dict(trial=0, row=12)

        def advance(ns):
            nonlocal now
            now += ns

        def grab():
            duration, offset = next(pending)
            advance(duration)
            if isinstance(offset, Exception):
                raise offset
            return 300 + offset

        with (patch.object(time, 'monotonic_ns', lambda: now),
              patch.object(time, 'sleep', lambda seconds: advance(round(seconds * 1e9)))):
            args = (lambda: advance(dispatch_ns), grab, lambda y: y, 300, trial)
            if expected_error:
                with self.assertRaisesRegex((AssertionError, OSError), expected_error):
                    wheel['observe_wheel'](*args)
            else:
                wheel['observe_wheel'](*args)
        self.assertEqual(trial['dispatch_ns'], 100)
        self.assertEqual(trial['deadline_ns'], 720_000_100)
        return trial

    def test_wheel_first_motion_must_complete_strictly_before_deadline(self):
        good = self.observe([(719_999_999, 7), (2, 10)])
        self.assertEqual(good['first_ms'], 719.999999)
        self.assertEqual(good['final_px'], 7)
        self.assertEqual(good['reads'], 1)
        self.assertEqual(good['late_read']['dy'], 10)
        for delay in (720_000_000, 720_000_001):
            failed = self.observe([(delay, 7)], expected_error='no visible history movement')
            self.assertEqual(failed['changes_ms_px'], [])
            self.assertEqual(failed['reads'], 0)
            self.assertIsNone(failed['last_in_time_ns'])
            self.assertEqual(failed['last_gap_ns'], delay)
            self.assertFalse(failed['trace'][0]['in_time'])
            self.assertEqual(failed['late_read']['dy'], 7)
            self.assertNotIn('first_ms', failed)

    def test_wheel_late_read_cannot_rescue_an_unchanged_strip(self):
        failed = self.observe([(1_000_000, 0), (719_000_000, 3)],
                              expected_error='no visible history movement')
        self.assertEqual(failed['reads'], 1)
        self.assertEqual(failed['last_in_time_ns'], 1_000_100)
        self.assertEqual(failed['last_read_ns'], 723_000_100)
        self.assertEqual(failed['last_gap_ns'], 722_000_000)
        self.assertEqual(failed['last_gap_ns'], failed['longest_gap_ns'])
        self.assertEqual([p['dy'] for p in failed['trace']], [0, 3])
        self.assertEqual(failed['late_read']['begin_ns'], 4_000_100)
        self.assertEqual(failed['final_px'], 0)

    def test_wheel_never_starts_a_read_at_or_after_deadline(self):
        none = self.observe([], dispatch_ns=720_000_000, expected_error='no visible')
        self.assertEqual(none['trace'], [])
        self.assertIsNone(none['last_read_ns'])
        full = self.observe([(0, 0)] * 180, expected_error='no visible')
        self.assertEqual(full['reads'], 180)
        self.assertEqual(full['last_read_ns'], 716_000_100)
        self.assertEqual(full['last_gap_ns'], 4_000_000)
        self.assertEqual(full['stopped_ns'], full['deadline_ns'])

    def test_wheel_rejects_reversal_and_preserves_failed_reads(self):
        failed = self.observe([(1, 4), (716_000_000 - 1, 2), (1, 2)], expected_error='backward')
        self.assertEqual([px for _, px in failed['changes_ms_px']], [4, 2])
        lost = self.observe([(2, 3), (1, OSError('closed'))], expected_error='closed')
        self.assertEqual(lost['trace'][-1]['read_error'], 'closed')
        self.assertEqual(lost['trace'][0]['dy'], 3)
        self.assertEqual(lost['reads'], 1)

    def test_wheel_failure_retains_prior_trials_without_aggregate(self):
        conn = Mock()
        screen = conn.screen.return_value
        screen.root_depth, screen.width_in_pixels, screen.height_in_pixels = 24, 800, 600
        screen.root.get_image.return_value.data = bytes(20 * 60 * 4)
        xlib = SimpleNamespace(display=SimpleNamespace(Display=lambda name: conn), X=Mock())
        modules = {'Xlib': xlib, 'Xlib.ext': SimpleNamespace(xtest=Mock())}
        rows = [dict(id=i, x=10, y=10 * i, cell=1) for i in range(12)]
        offsets = iter([0] + [4] * 180 + [0] * 181 + [0, 5])
        now = 0

        def sleep(seconds):
            nonlocal now
            now += round(seconds * 1e9)

        def decode_crop(*args):
            return [dict(id=6, y=5 + next(offsets))]

        report = {}
        with (patch.dict(sys.modules, modules), patch.object(time, 'monotonic_ns', lambda: now),
              patch.object(time, 'sleep', sleep), self.assertRaisesRegex(AssertionError, 'no visible')):
            wheel['measure'](':fake', 3, lambda: rows, lambda r: r, decode_crop, report=report)
        conn.close.assert_called_once()
        self.assertEqual(conn.flush.call_count, 2)
        saved = json.loads(json.dumps(report))
        self.assertEqual(saved['requested_trials'], 3)
        self.assertEqual([trial['trial'] for trial in saved['trials']], [0])
        self.assertEqual(saved['trials'][0]['final_px'], 4)
        self.assertEqual(saved['failure']['trial'], 1)
        self.assertEqual(len(saved['failure']['trace']), 180)
        failed = saved['failure']
        self.assertEqual(failed['final_px'], 0)
        self.assertNotIn('first_ms', failed)
        self.assertEqual([(pt['end_ns'] - failed['dispatch_ns'], pt['dy'])
                          for pt in failed['after_deadline']], [(1_200_000_000, 0), (2_000_000_000, 5)])
        self.assertNotIn('median_first_ms', saved)

    def test_late_wheel_check_stops_on_change_or_read_error(self):
        for sample in (205, OSError('closed')):
            trial = {'dispatch_ns': 0}
            grab = Mock(side_effect=[sample])
            with patch.object(time, 'monotonic_ns', lambda: 2_500_000_000):
                wheel['_check_stalled_row'](grab, lambda y: y, 200, trial)
            grab.assert_called_once()
            point, = trial['after_deadline']
            self.assertEqual(point['end_ns'], 2_500_000_000)
            if isinstance(sample, OSError):
                self.assertEqual(point['error'], 'closed')
            else:
                self.assertEqual(point['dy'], 5)


class ReadingTests(unittest.TestCase):
    def test_drag_keeps_original_points_and_queues_only_the_return_tail_on_request(self):
        drag = probe['drag_motion']
        for queued in (False, True):
            events = []
            app = SimpleNamespace(pid=7, send_signal=events.append)
            report = dict(grab=[1082, 501], target_y=758)
            with patch.object(os, 'waitid', return_value=True) as wait, patch.object(time, 'sleep'):
                drag(app, lambda *args: events.append(args), report, queue_tail=queued)
            expected = [('mousemove', 1082, y) for y in (533, 565, 597, 630, 662, 694, 726, 758)]
            expected.append(('mouseup', 1))
            if queued:
                wait.assert_called_once_with(os.P_PID, 7, os.WSTOPPED | os.WNOHANG)
                expected.insert(3, signal.SIGSTOP)
                expected.append(signal.SIGCONT)
                self.assertEqual(report['batch']['positions'], [630, 662, 694, 726, 758])
                self.assertLessEqual(report['batch']['stopped_ns'], report['batch']['resume_ns'])
            else:
                wait.assert_not_called()
                self.assertNotIn('batch', report)
            self.assertEqual(events, expected)

    def test_drag_resumes_frontend_on_wait_or_dispatch_failure(self):
        for fail_wait in (False, True):
            events = []
            app = SimpleNamespace(pid=7, send_signal=events.append)
            def move(*args):
                if events:
                    raise OSError('injection')
            report = dict(grab=[1082, 501], target_y=758)
            failure = OSError('wait') if fail_wait else None
            with patch.object(os, 'waitid', side_effect=failure), patch.object(time, 'sleep'):
                with self.assertRaisesRegex(OSError, 'wait' if fail_wait else 'injection'):
                    probe['drag_motion'](app, move, report, queue_tail=True)
            self.assertEqual(events, [signal.SIGSTOP, signal.SIGCONT])

    def test_aether_command_tab_is_not_an_integrated_shell(self):
        main = probe['main']
        launch = lambda args, long_history: (args.app, args.mode, args.direct, long_history)
        options = ['--output', 'temp', '--binary', 'terminal']
        with patch.dict(main.__globals__, {'run_probe': launch}):
            self.assertEqual(main(['aether', 'execute', *options], long_history=True),
                             ('aether', 'execute', True, True))
            self.assertEqual(main(['aether', 'block', *options], long_history=True),
                             ('aether', 'block', False, True))
            for invalid in (['anvil', 'execute'], ['aether', 'chat', '--direct'],
                            ['aether', 'execute', '--session-scope']):
                with self.assertRaises(SystemExit), patch('sys.stderr'):
                    main([*invalid, *options], long_history=True)

    def test_renderer_choice_is_scoped_to_frost_history(self):
        main = probe['main']
        options = ['block', '--direct', '--output', 'temp', '--binary', 'terminal']

        def selection(args, long_history):
            return args.frost_renderer

        with patch.dict(main.__globals__, {'run_probe': selection}):
            self.assertIsNone(main(['frost', *options], long_history=True))
            for backend in ('wgpu', 'tiny-skia'):
                choice = ['--frost-renderer', backend]
                self.assertEqual(main(['frost', *options, *choice], long_history=True), backend)
                with self.assertRaises(SystemExit), patch('sys.stderr'):
                    main(['ember', *options, *choice], long_history=True)

    def test_anchor_tracks_row_identity_across_transient_layout_changes(self):
        anchor = dict(id=745, y=445)
        delta = probe['anchor_displacement']
        rows = [dict(id=744, y=424), dict(id=745, y=445)]
        jump = [dict(id=744, y=445), dict(id=745, y=469)]
        self.assertEqual([delta(anchor, frame) for frame in (rows, jump, rows)], [0, 24, 0])
        self.assertIsNone(delta(anchor, rows[:1]))
        self.assertIsNone(delta(anchor, rows * 2))
        self.assertEqual(delta(anchor, [dict(id=745, y=444)]), -1)

    def observe_drag(self, expected, *sequence):
        now = 0
        frames, report = [], {}

        def sleep(seconds):
            nonlocal now
            now += round(seconds * 1e9)

        def capture():
            duration_ms, ids = sequence[min(len(frames), len(sequence) - 1)]
            if ids is None:
                raise OSError('display closed')
            sleep(duration_ms / 1000)
            frame = Image.new('L', (1, 1), len(frames))
            frame.info['ids'] = ids
            frames.append(frame)
            return frame

        def decode(frame):
            return [dict(id=value) for value in frame.info['ids']]

        def consecutive(ids):
            return all(b == (a + 1) % 1024 for a, b in zip(ids, ids[1:]))

        with tempfile.TemporaryDirectory() as directory, \
                patch.object(time, 'monotonic_ns', lambda: now), patch.object(time, 'sleep', sleep):
            path = Path(directory) / 'late.png'
            original = probe['observe_latest_drag'](capture, decode, consecutive, expected, report, path)
            self.assertIs(original, frames[0])
            self.assertEqual(report['samples'][0]['start_ms'], 400)
            if path.exists():
                with Image.open(path) as image:
                    self.assertEqual(image.getpixel((0, 0)), len(frames) - 1)
            self.assertEqual(path.exists(), report['late_observed_ms'] is not None)
        return report

    def test_drag_at_edge_takes_only_the_original_sample(self):
        for expected in (243, 0, 17):
            ids = [(expected - n) % 1024 for n in (3, 2, 1, 0)]
            report = self.observe_drag(expected, (3, ids))
            self.assertTrue(report['matched_at_check'])
            self.assertEqual(len(report['samples']), 1)
            self.assertIsNone(report['late_observed_ms'])

    def test_late_drag_frame_cannot_replace_the_failed_check(self):
        report = self.observe_drag(243, (3, [177, 178, 179, 180]), (3, [242, 243]),
                                   (3, [239, 240, 242, 243]), (3, [240, 241, 242, 243]))
        self.assertFalse(report['matched_at_check'])
        self.assertEqual(report['samples'][0]['last_id'], 180)
        self.assertEqual([s['valid'] for s in report['samples']], [True, False, False, True])
        self.assertEqual(report['late_observed_ms'], 553)
        self.assertEqual(report['late_over_check_ms'], 153)

    def test_drag_trace_skips_missed_slots_and_stops_at_its_horizon(self):
        report = self.observe_drag(0, (112, []))
        self.assertFalse(report['matched_at_check'])
        self.assertEqual([s['start_ms'] for s in report['samples']], [400, 550, 700, 850, 1000, 1150])
        self.assertIsNone(report['late_observed_ms'])
        overrun = self.observe_drag(0, (3, []), (751, [1021, 1022, 1023, 0]))
        self.assertIsNone(overrun['late_observed_ms'])
        failed = self.observe_drag(0, (3, []), (3, None))
        self.assertEqual(failed['diagnostic_error'], 'display closed')
        self.assertFalse(failed['matched_at_check'])

    def test_prompt_and_fixture_state_are_independent_of_the_calling_shell(self):
        inherited = dict(PATH='/bin:/fixture', LD_LIBRARY_PATH='/libs', VK_DRIVER_FILES='/vk.json',
                         NO_COLOR='1', CONDA_DEFAULT_ENV='base', PS1='custom', TERM='dumb',
                         XAUTHORITY='external', DISPLAY=':51', WAYLAND_DISPLAY='wayland-7',
                         CLI_READING_SESSION_SCOPE='1', JTERM_WORKSPACE_STATE_DIR='/external')
        with patch.dict(os.environ, inherited, clear=True):
            env = probe['fixture_environment'](Path('/test run'))
        for key in ('PATH', 'LD_LIBRARY_PATH', 'VK_DRIVER_FILES'):
            self.assertEqual(env[key], inherited[key])
        self.assertEqual(env['TERM'], 'xterm-256color')
        self.assertEqual(env['HOME'], '/test run/home')
        self.assertEqual(env['JTERM_WORKSPACE_STATE_DIR'], '/test run/workspace')
        for key in ('NO_COLOR', 'CONDA_DEFAULT_ENV', 'PS1', 'XAUTHORITY', 'DISPLAY',
                    'WAYLAND_DISPLAY', 'CLI_READING_SESSION_SCOPE'):
            self.assertNotIn(key, env)

    def test_canvas_ignores_blended_edges_but_detects_a_one_pixel_shift(self):
        canvas = runpy.run_path(str(Path(__file__).with_name('native-transcript-canvas-smoke.py')))
        mask = canvas['marker_pixels_rgb']
        image = Image.new("RGB", (240, 120))
        image.paste((241, 88, 200), (150, 100, 172, 103))
        image.putpixel((172, 101), (158, 66, 142))
        initial = mask(image)
        self.assertEqual(initial.sum(), 66)
        signature = canvas['marker_signature']
        self.assertEqual(signature(image)['marker_rows'], [10, 11, 12])
        image.putpixel((172, 101), (168, 76, 149))
        self.assertTrue((initial == mask(image)).all())
        shifted = Image.new("RGB", image.size)
        shifted.paste(image, (0, 1))
        self.assertEqual(mask(shifted).sum(), 66)
        self.assertFalse((initial == mask(shifted)).all())
        self.assertEqual(signature(shifted)['marker_rows'], [11, 12, 13])
        image.paste((0, 0, 0), (150, 100, 158, 103))
        self.assertEqual(signature(image)['marker_rows'], [10, 11, 12])

    def test_active_thumb_beats_a_card_gradient_and_outer_rail(self):
        image = Image.new("RGB", (1100, 760), (15, 23, 31))
        document = [dict(id=i + 150, y=150 + 22 * i) for i in range(23)]
        image.paste((50, 57, 68), (1020, 610, 1094, 670))
        image.paste((110, 117, 129), (1055, 544, 1061, 600))
        image.paste((95, 98, 102), (1086, 370, 1090, 645))
        self.assertEqual(probe['scrollbar_thumb'](image, document, 'anvil'), (1057, 571))

    def test_first_row_may_start_below_the_top_of_the_active_scrollbar(self):
        image = Image.new("RGB", (1100, 760), (15, 23, 31))
        document = [dict(id=i, y=186 + 22 * i) for i in range(22)]
        image.paste((110, 117, 129), (1048, 158, 1052, 202))
        image.paste((95, 98, 102), (1060, 342, 1070, 654))
        self.assertEqual(probe['scrollbar_thumb'](image, document, 'forge'), (1049, 179))

    def test_direct_launch_can_have_a_faint_thumb_on_an_opaque_canvas(self):
        image = Image.new("RGB", (1100, 760), (15, 23, 31))
        document = [dict(id=i + 170, y=135 + 22 * i) for i in range(28)]
        image.paste((55, 60, 67), (1068, 596, 1074, 679))
        self.assertEqual(probe['scrollbar_thumb'](image, document, 'anvil'), (1070, 637))
        with self.assertRaisesRegex(AssertionError, 'scrollbar'):
            probe['scrollbar_thumb'](image, document, 'frost')

    def test_page_overlap_rejects_partly_clipped_edge_bars(self):
        overlap = probe['page_overlap']
        before = [dict(id=648, height=9), dict(id=649, height=9)]
        after = [dict(id=647, height=9), dict(id=648, height=4)]
        self.assertEqual(overlap(before, after), [])
        self.assertEqual(overlap(after, before), [])
        after[-1]['height'] = 9
        self.assertEqual(overlap(before, after), [648])

    def test_isolated_drivers_reap_detached_helpers_on_failure(self):
        # Fail before any display is opened. The fake server leaves a child
        # in a separate session, just like the frontend's session host.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            server = root / 'Xvfb'
            server.write_text(f'''#!{sys.executable}
import subprocess, sys
host = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'],
                        start_new_session=True, stdout=subprocess.DEVNULL)
print(host.pid, file=sys.stderr, flush=True)
print("invalid-display", flush=True)
''')
            server.chmod(0o700)
            for name in ('native-cli-reading-smoke.py', 'native-long-history-smoke.py',
                         'native-transcript-canvas-smoke.py'):
                with self.subTest(driver=name):
                    out = root / name
                    run = subprocess.run(
                        [sys.executable, '-B', str(Path(__file__).with_name(name)),
                         'anvil', 'chat', '--binary', sys.executable, '--output', str(out)],
                        env=dict(os.environ, PATH=directory, HOME=directory, XDG_RUNTIME_DIR=directory),
                        capture_output=True, timeout=15)
                    self.assertNotEqual(run.returncode, 0)
                    result = json.loads((out / 'result.json').read_text())
                    self.assertEqual(result['error'], 'Xvfb display number')
                    self.assertTrue(result['owned_child_subreaper'])
                    teardown = result['fixture_helper_teardown']
                    self.assertEqual(teardown['remaining'], [])
                    pid = int((out / 'xvfb.log').read_text().splitlines()[0])
                    self.assertIn(pid, [h['pid'] for h in teardown['helpers'] if h['reaped']])

    def test_preexisting_children_are_never_adopted(self):
        with patch.object(sys, 'argv', [probe['__file__']]), subprocess.Popen(
                [sys.executable, '-c', 'import sys; sys.stdin.read()'], stdin=subprocess.PIPE) as child:
            with self.assertRaisesRegex(RuntimeError, 'already has child processes'):
                probe['adopt_fixture_helpers']({})
            self.assertIsNone(child.poll())
            child.communicate(timeout=3)

    def test_cleanup_failure_preserves_probe_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            report = dict(status='pass', samples=[1, 2])
            with self.assertRaisesRegex(RuntimeError, 'helpers still running'):
                probe['finish_fixture'](out, report, [], [], lambda: {'remaining': [123]})
            saved = json.loads((out / 'result.json').read_text())
            self.assertEqual(saved['status'], 'fail')
            self.assertEqual(saved['samples'], [1, 2])
            self.assertEqual(saved['fixture_helper_teardown']['remaining'], [123])

            def unavailable():
                raise OSError('cleanup interrupted')

            report = dict(status='fail', error='missing edge')
            probe['finish_fixture'](out, report, [], [], unavailable)
            saved = json.loads((out / 'result.json').read_text())
            self.assertEqual(saved['error'], 'missing edge')
            self.assertEqual(saved['fixture_cleanup_error'], 'cleanup interrupted')

    def test_only_the_last_initial_bar_has_a_marker(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            os.mkfifo(root / 'control')
            master, slave = os.openpty()
            self.addCleanup(os.close, master)
            env = dict(CLI_READING_PROBE=directory, CLI_READING_EDGE='1',
                       CLI_READING_INITIAL_LINES='2049', PYTHONUTF8='1')
            with os.fdopen(slave, 'r+b', buffering=0) as tty:
                child = subprocess.Popen([sys.executable, '-c', probe['FIXTURE']],
                                         stdin=tty, stdout=tty, env=env)
            self.addCleanup(child.wait, 3)
            self.addCleanup(child.terminate)

            def read_batch(count):
                deadline = time.monotonic() + 5
                data = bytearray()
                state = root / 'state.json'
                while time.monotonic() < deadline:
                    if select.select([master], [], [], .01)[0]:
                        data.extend(os.read(master, 8192))
                    if data.endswith(b'(q exits)') and state.is_file():
                        meta = json.loads(state.read_text())
                        if meta['rows'] == count:
                            self.assertGreaterEqual(meta['write_seconds'], 0)
                            self.assertLessEqual(meta['flushed'], time.monotonic())
                            return bytes(data)
                self.fail('missing row batch or published state')

            first = read_batch(2049)
            marker = b'\x1b[38;2;67;233;143m'
            self.assertEqual(first.count(marker), 1)
            self.assertIn(marker + '▀▀'.encode() + b'\x1b[0m ROW 2048 ', first)
            lines = first.removeprefix(b'\r\x1b[2K').split(b'\r\n')
            self.assertEqual(len(lines), 2050)
            for i, line in enumerate(lines[:-1]):
                self.assertTrue(line.endswith(b' ROW %04d continuous session history' % i))
            self.assertEqual(lines[0].split(b' ROW ')[0], lines[1024].split(b' ROW ')[0])
            self.assertNotEqual(lines[1023].split(b' ROW ')[0], lines[1024].split(b' ROW ')[0])
            with (root / 'control').open('w') as stream:
                stream.write('append 3\n')
            appended = read_batch(2052)
            self.assertNotIn(marker, appended)
            self.assertIn(b' ROW 2051 ', appended)
            os.write(master, b'q')
            self.assertEqual(child.wait(timeout=3), 0)

    def test_wrapped_ids_need_both_extra_cells_on_the_actual_last_row(self):
        frame = Image.new('RGB', (160, 50))
        paint = ImageDraw.Draw(frame)
        pink, zero, one = probe['COLORS']
        for i, value in enumerate((1022, 1023, 0, 1)):
            bits = [one if value & (1 << bit) else zero for bit in reversed(range(10))]
            for col, color in enumerate([pink, pink, *bits, pink, pink]):
                x, y = col * 10, i * 12
                paint.rectangle((x, y, x + 9, y + 6), color)
        rows = probe['visible_rows'](frame, 0, 160)
        self.assertEqual([row['id'] for row in rows], [1022, 1023, 0, 1])
        at_edge = probe['painted_edge']
        self.assertFalse(at_edge(frame, rows, 1025))
        paint.rectangle((140, 24, 159, 30), probe['EDGE_COLOR'])
        self.assertFalse(at_edge(frame, rows, 1025))
        paint.rectangle((140, 36, 149, 42), probe['EDGE_COLOR'])
        self.assertFalse(at_edge(frame, rows, 1025))
        paint.rectangle((150, 36, 159, 42), probe['EDGE_COLOR'])
        self.assertTrue(at_edge(frame, rows, 1025))
        self.assertFalse(at_edge(frame, rows, 1024))
        self.assertFalse(at_edge(frame.crop((0, 0, 150, 50)), rows, 1025))
        self.assertFalse(at_edge(frame, [], 1025))


if __name__ == '__main__':
    unittest.main()
