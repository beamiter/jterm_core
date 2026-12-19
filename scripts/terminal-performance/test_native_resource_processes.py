"""Exercise helper cleanup in a separate subreaper process."""

import json
import os
import runpy
from pathlib import Path
import subprocess
import sys
import textwrap
import unittest
from unittest.mock import patch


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
