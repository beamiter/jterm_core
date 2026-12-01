"""Fixed counter ABI and public controlled-renderer fixture regressions."""

import fcntl
import json
import os
from pathlib import Path
import pty
import re
import runpy
import select
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name('gtk-e07-renderer-experiment.py')
MODULE = runpy.run_path(str(SCRIPT))


class RendererCounterTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)

    def counter_file(self):
        words = [0] * 80
        words[:4] = [MODULE['MAGIC'], 3, 80, 123]
        path = self.directory / 'counters.bin'
        path.write_bytes(struct.pack('<80Q', *words))
        return path, words

    def test_exact_abi_identity_and_monotonic_counter_deltas(self):
        path, words = self.counter_file()
        before = MODULE['counters'](path, 123)
        words[8:13] = [3, 100, 80, 70, 0]
        words[48:50] = [0x1234, 2]
        path.write_bytes(struct.pack('<80Q', *words))
        after = MODULE['counters'](path, 123)
        self.assertEqual(MODULE['difference'](before, after)['metrics']['harfbuzz_shape'],
                         dict(calls=3, wall_ns=100, thread_cpu_ns=80, glyphs=0))
        self.assertEqual(after['selected_font_family_hashes'], {'0000000000001234': 2})
        with self.assertRaisesRegex(ValueError, 'identity differs'):
            MODULE['counters'](path, 456)
        with self.assertRaisesRegex(ValueError, 'backwards'):
            MODULE['difference'](after, before)
        path.write_bytes(b'incomplete')
        with self.assertRaisesRegex(ValueError, 'unsupported size'):
            MODULE['counters'](path)

    def test_ink_change_preserves_public_text_and_original_unicode(self):
        strip = lambda value: re.sub(rb'\x1b\[[0-9;? ]*[A-Za-z]', b'', value)
        for corpus in MODULE['CORPORA']:
            plain = MODULE['frame'](corpus, 0, [120, 40])
            recolored = MODULE['frame'](corpus, 1, [120, 40])
            self.assertNotEqual(plain, recolored)
            self.assertEqual(strip(plain), strip(recolored))
        self.assertIn('e\u0301'.encode(), MODULE['frame']('combining', 0, [120, 40]))
        self.assertIn('👩\u200d💻'.encode(), MODULE['frame']('zwj', 0, [120, 40]))

    def test_font_change_preserves_saved_window_and_profile_configuration(self):
        original = 'font = "Mono 12"\nwindow_width = 1450\nwindow_height = 990\neva_companion_enabled = false\n'
        changed = MODULE['font_configuration'](original, 'Mono 14')
        self.assertEqual(changed, original.replace('"Mono 12"', '"Mono 14"'))
        with self.assertRaisesRegex(ValueError, 'one explicit font'):
            MODULE['font_configuration']('window_width = 1450\n', 'Mono 14')

    def test_optional_memory_churn_is_explicit_without_fabricated_values(self):
        def churn(*args):
            raise ValueError('descendant census changed')
        with patch.dict(MODULE['GTK'], process_sample=churn), patch.dict(MODULE['BASELINE'], process_identity=lambda pid: {}):
            value = MODULE['optional_memory'](123, {})
        self.assertEqual(value['status'], 'unavailable')
        self.assertIn('census changed', value['reason'])
        self.assertNotIn('host', value)

    def test_optional_memory_does_not_reclassify_replaced_production_process(self):
        identities = iter(('original', 'replacement'))

        def failed_sample(*args):
            raise ProcessLookupError('the measured process exited')

        with patch.dict(MODULE['GTK'], process_sample=failed_sample), \
                patch.dict(MODULE['BASELINE'], process_identity=lambda pid: next(identities)):
            with self.assertRaisesRegex(ValueError, 'production process identity changed'):
                MODULE['optional_memory'](123, 'original')

    def test_witness_waits_for_matching_dsr_before_acknowledging_frame(self):
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
        process = subprocess.Popen([sys.executable, str(SCRIPT), 'witness', str(self.directory)],
                                   stdin=slave, stdout=slave, stderr=subprocess.PIPE)
        os.close(slave)
        received = bytearray()
        queries = []
        stopped = threading.Event()
        def responder():
            while not stopped.is_set():
                if not select.select([master], [], [], .01)[0]:
                    continue
                try:
                    data = os.read(master, 65536)
                except OSError:
                    return
                received.extend(data)
                count = bytes(received).count(b'\x1b[6n')
                while len(queries) < count:
                    os.write(master, b'\x1b[1;1R')
                    queries.append(True)
        worker = threading.Thread(target=responder)
        worker.start()
        try:
            deadline = time.monotonic() + 5
            while not (self.directory / 'witness.json').exists() and time.monotonic() < deadline:
                time.sleep(.01)
            self.assertTrue((self.directory / 'witness.json').exists())
            MODULE['GTK']['save'](self.directory / 'control.json',
                                  dict(generation=0, mode='text', corpus='zwj', ink=0))
            while not (self.directory / 'ack.json').exists() and time.monotonic() < deadline:
                time.sleep(.01)
            acknowledgment = json.loads((self.directory / 'ack.json').read_text())
            self.assertEqual(acknowledgment['dsr_reply_hex'], b'\x1b[1;1R'.hex())
            self.assertEqual(len(queries), 2)
            MODULE['GTK']['save'](self.directory / 'control.json', dict(generation=1, mode='quit'))
            self.assertEqual(process.wait(timeout=5), 0, process.stderr.read().decode())
            done = json.loads((self.directory / 'witness-done.json').read_text())
            self.assertEqual(done['accepted_output_bytes'], len(received))
        finally:
            stopped.set()
            if process.poll() is None:
                process.kill()
                process.wait()
            worker.join(timeout=5)
            process.stderr.close()
            os.close(master)


if __name__ == '__main__':
    unittest.main()
