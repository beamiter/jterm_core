"""Exercise helper cleanup in a separate subreaper process."""

import json
import os
import runpy
from pathlib import Path
import subprocess
import sys
import textwrap
import unittest
from unittest.mock import Mock, patch


MODULE = Path(__file__).with_name('native-resource-processes.py')


class NativeResourceProcessTests(unittest.TestCase):
    def exercise(self, ignore_term=False):
        program = textwrap.dedent('''
            import json
            import os
            from pathlib import Path
            import runpy
            import signal
            import sys
            import time

            helper = runpy.run_path(sys.argv[1])
            assert helper['enable_subreaper']()
            read, write = os.pipe()
            parent = os.fork()
            if parent == 0:
                os.close(read)
                grandchild = os.fork()
                if grandchild == 0:
                    if sys.argv[2] == 'ignore':
                        signal.signal(signal.SIGTERM, signal.SIG_IGN)
                    os.write(write, str(os.getpid()).encode() + b'\\n')
                    os.close(write)
                    while True:
                        signal.pause()
                os.close(write)
                os._exit(0)
            os.close(write)
            grandchild = int(os.read(read, 64))
            os.close(read)
            os.waitpid(parent, 0)
            deadline = time.monotonic() + 2
            while grandchild not in helper['owned_child_pids']():
                assert time.monotonic() < deadline
                time.sleep(.01)
            assert helper['owned_child_pids']() == [grandchild]
            before = helper['child_identity'](grandchild)
            result = helper['reap_owned_helpers'](timeout=.15)
            assert not Path(f'/proc/{grandchild}').exists()
            assert helper['owned_child_pids']() == []
            print(json.dumps(dict(before=before, result=result)))
        ''')
        completed = subprocess.run(
            [sys.executable, '-c', program, str(MODULE), 'ignore' if ignore_term else 'normal'],
            check=True, text=True, capture_output=True, timeout=8)
        return json.loads(completed.stdout)

    def test_missing_thread_child_files_still_find_only_direct_children(self):
        helper = runpy.run_path(str(MODULE))
        with subprocess.Popen([sys.executable, '-c', 'import sys; sys.stdin.read()'],
                              stdin=subprocess.PIPE) as child:
            with patch.object(Path, 'read_text', side_effect=FileNotFoundError):
                owned = helper['owned_child_pids']()
            self.assertIn(child.pid, owned)
            self.assertNotIn(os.getpid(), owned)
            self.assertNotIn(os.getppid(), owned)
            child.communicate(timeout=5)

    def test_known_child_with_unreadable_identity_fails_the_census(self):
        helper = runpy.run_path(str(MODULE))
        with patch.object(Path, 'read_text', return_value='123'), \
                patch.object(Path, 'read_bytes', side_effect=PermissionError):
            with self.assertRaises(PermissionError):
                helper['owned_child_pids']()

    def test_detached_helper_is_adopted_and_reaped_by_exact_identity(self):
        observed = self.exercise()
        result = observed['result']
        self.assertFalse(result['forced'])
        self.assertEqual(result['remaining'], [])
        [row] = result['helpers']
        for key in ('pid', 'parent_pid', 'start_ticks'):
            self.assertEqual(row[key], observed['before'][key])
        self.assertTrue(row['term_sent'])
        self.assertTrue(row['reaped'])
        self.assertFalse(row['kill_sent'])
        self.assertEqual(row['exit_code'], -15)

    def test_slow_process_census_does_not_consume_the_kill_and_reap_window(self):
        # A kernel without CONFIG_PROC_CHILDREN requires a full /proc scan.
        # Model a census taking 100 ms with a 150 ms TERM grace period.
        reap = runpy.run_path(str(MODULE))['reap_owned_helpers']
        clock = Mock()
        elapsed = 0.0

        def advance(seconds):
            nonlocal elapsed
            elapsed += seconds

        clock.monotonic.side_effect = lambda: elapsed
        clock.sleep.side_effect = advance
        system = Mock()
        system.getpid.return_value = 123
        system.waitstatus_to_exitcode.side_effect = os.waitstatus_to_exitcode
        signals = Mock(SIGTERM=15, SIGKILL=9)
        children = [456]

        def census():
            advance(.1)
            return children.copy()

        def wait(pid, flags):
            if signals.pidfd_send_signal.call_count == 2:
                children.remove(pid)
                return pid, 9
            return 0, 0

        def identity(pid):
            return dict(pid=pid, parent_pid=123, start_ticks='1')

        system.waitpid.side_effect = wait
        with patch.dict(reap.__globals__, time=clock, os=system, signal=signals,
                        child_identity=identity, owned_child_pids=census):
            result = reap(timeout=.15)
        self.assertEqual(result['remaining'], [])
        self.assertTrue(result['forced'])
        self.assertTrue(result['helpers'][0]['reaped'])
        self.assertLessEqual(elapsed, .3)

    def test_reaping_a_helper_discovers_its_newly_adopted_child(self):
        reap = runpy.run_path(str(MODULE))['reap_owned_helpers']
        system = Mock()
        system.getpid.return_value = 123
        system.waitpid.side_effect = lambda pid, flags: (pid, 0)
        system.waitstatus_to_exitcode.side_effect = os.waitstatus_to_exitcode
        census = Mock(side_effect=[[456], [789], []])

        def identity(pid):
            return dict(pid=pid, parent_pid=123, start_ticks='1')

        with patch.dict(reap.__globals__, os=system, signal=Mock(),
                        child_identity=identity, owned_child_pids=census):
            result = reap()
        self.assertEqual(result['remaining'], [])
        self.assertEqual([row['pid'] for row in result['helpers'] if row['reaped']], [456, 789])
        self.assertEqual(system.close.call_count, 2)

    def test_unresponsive_owned_helper_is_killed_then_reaped(self):
        observed = self.exercise(ignore_term=True)
        result = observed['result']
        self.assertTrue(result['forced'])
        self.assertEqual(result['remaining'], [])
        [row] = result['helpers']
        self.assertTrue(row['reaped'])
        self.assertTrue(row['kill_sent'])
        self.assertEqual(row['exit_code'], -9)


if __name__ == '__main__':
    unittest.main()
