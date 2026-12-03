"""Receipt preparation and process/witness invariants without a GUI workload."""

import ctypes
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import runpy
import select
import struct
import subprocess
import sys
import tempfile
import termios
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name('gtk-resource-experiment.py')
MODULE = runpy.run_path(str(SCRIPT))


class GtkResourceFixtureTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)

    def test_rollup_availability_and_exact_memory_scope(self):
        self.assertEqual(MODULE['parse_rollup']('Rss: 12 kB\nPss: 4 kB\nPss_Dirty: 1 kB\n'),
                         dict(rss_bytes=12288, pss_bytes=4096))
        self.assertEqual(MODULE['parse_rollup'](
            'Rss: 12 kB\nPss: 4 kB\nPrivate_Dirty: 3 kB\nPss_Anon: 3 kB\nPss_File: 1 kB\n'),
            dict(rss_bytes=12288, pss_bytes=4096, private_dirty_bytes=3072,
                 pss_anon_bytes=3072, pss_file_bytes=1024))
        with self.assertRaisesRegex(ValueError, 'unavailable'):
            MODULE['parse_rollup']('Rss: 12 kB\n')

    def test_artifact_manifest_covers_complete_recording_and_exact_color_files(self):
        report = dict(status='passed', xdamage_positive_controls=[
            dict(kind='registration_initial_region'),
            dict(color_evidence='cycle-01-idle.png'),
            dict(color_evidence='cycle-01-restored_idle.png'),
            dict(color_evidence='cycle-01-idle.png'),
        ])
        contents = {
            'report.json': json.dumps(report).encode(),
            'samples.jsonl': b'{"sample":0}\n' * 100_000,
            'witness.json': b'{"pid":123}\n',
            'witness-done.json': b'{"status":"passed"}\n',
            'ack.json': b'{"generation":5}\n',
            'cycle-01-idle.png': b'initial-image',
            'cycle-01-restored_idle.png': b'restored-image',
        }
        for name, content in contents.items():
            (self.directory / name).write_bytes(content)
        (self.directory / 'application.log').write_text('unsealed diagnostic log\n')
        MODULE['write_artifact_manifest'](self.directory, report)
        sealed = json.loads((self.directory / 'artifact-manifest.json').read_text())
        self.assertEqual(sealed, dict(schema='jterm-native-resource-artifacts/1',
            files_sha256={name: hashlib.sha256(content).hexdigest()
                          for name, content in sorted(contents.items())}))
        self.assertFalse((self.directory / 'artifact-manifest.json.next').exists())

    def test_artifact_manifest_rejects_incomplete_or_external_recordings(self):
        report = dict(status='passed', xdamage_positive_controls=[])
        with self.assertRaisesRegex(ValueError, 'missing or not a regular file'):
            MODULE['write_artifact_manifest'](self.directory, report)
        self.assertFalse((self.directory / 'artifact-manifest.json').exists())
        for name in ('../external.png', '/tmp/external.png', '.', 'artifact-manifest.json', 12):
            with self.subTest(name=name):
                report['xdamage_positive_controls'] = [dict(color_evidence=name)]
                with self.assertRaisesRegex(ValueError, 'local filenames'):
                    MODULE['write_artifact_manifest'](self.directory, report)
        report['xdamage_positive_controls'] = []
        (self.directory / 'report.json').symlink_to('/dev/null')
        with self.assertRaisesRegex(ValueError, 'missing or not a regular file'):
            MODULE['write_artifact_manifest'](self.directory, report)
        report['status'] = 'running'
        with self.assertRaisesRegex(ValueError, 'completed successful'):
            MODULE['write_artifact_manifest'](self.directory, report)

    def test_prepared_profile_scopes_child_home_and_disables_cursor_animation(self):
        args = SimpleNamespace(output=self.directory / 'profile', binary=Path('/bin/true'),
                               font='Mono 12', app='anvil', cycles=2, seconds=60, settle=3,
                               final_idle_seconds=300)
        operator_home = os.environ.get('HOME')
        environment, command = MODULE['prepare'](args)
        self.assertEqual(environment['HOME'], str(args.output / 'home'))
        self.assertEqual(os.environ.get('HOME'), operator_home)
        self.assertEqual(list((Path(environment['HOME']) / 'workspace').iterdir()), [])
        self.assertEqual(environment['JTERM_GTK_TIMING'], '1')
        self.assertTrue(all(str(args.output) in environment[name] for name in
                            ['XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME', 'XDG_STATE_HOME']))
        settings = Path(environment['XDG_CONFIG_HOME']) / 'gtk-4.0/settings.ini'
        self.assertIn('gtk-enable-animations=0', settings.read_text())
        self.assertIn(b'\x1b[?25l', MODULE['marker'](0))
        self.assertNotEqual(MODULE['marker'](0), MODULE['marker'](4))
        self.assertIn('--no-restore', command)
        self.assertEqual(int(command[command.index('--lifetime') + 1]), 1104)
        self.assertGreater(float(command[-1]), 8 * 60)

    def test_witness_phase_counters_prove_sustained_flood_and_idle_separately(self):
        start = dict(mode='flood', observed_ns=1_000_000_000,
                     accepted_output_bytes=95, accepted_payload_bytes=90)
        end = dict(start, observed_ns=4_000_000_000,
                   accepted_output_bytes=305, accepted_payload_bytes=300)
        self.assertEqual(MODULE['phase_payload'](start, end, 'flood'),
                         dict(elapsed_ns=3_000_000_000, accepted_pty_bytes=210,
                              accepted_payload_bytes=210))
        with self.assertRaisesRegex(ValueError, 'unexpected amount'):
            MODULE['phase_payload'](start, dict(end, accepted_payload_bytes=90), 'flood')
        with self.assertRaisesRegex(ValueError, 'monotonically'):
            MODULE['phase_payload'](start, dict(end, accepted_output_bytes=90), 'flood')
        with self.assertRaisesRegex(ValueError, 'mode differs'):
            MODULE['phase_payload'](start, end, 'idle')
        self.assertEqual(MODULE['phase_payload'](
            dict(start, mode='idle'), dict(end, mode='idle', accepted_payload_bytes=90),
            'idle')['accepted_payload_bytes'], 0)

    def test_build_provenance_rejects_mismatched_source_or_binary(self):
        args = SimpleNamespace(app='anvil', source_revision='a' * 40, core_revision='b' * 40,
                               binary_sha256='c' * 64)
        record = dict(status='passed', project='anvil', source_revision=args.source_revision,
                      core_revision=args.core_revision, binaries=dict(anvil=dict(sha256=args.binary_sha256)))
        MODULE['validate_build_record'](record, args)
        with self.assertRaisesRegex(ValueError, 'source graph'):
            MODULE['validate_build_record'](dict(record, core_revision='d' * 40), args)
        with self.assertRaisesRegex(ValueError, 'executable'):
            MODULE['validate_build_record'](dict(record, binaries=dict(anvil=dict(sha256='e' * 64))), args)

    def test_live_census_checks_identity_and_membership(self):
        process = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(10)'])
        self.addCleanup(lambda: process.poll() is None and process.kill())
        try:
            identity = MODULE['BASELINE']['process_identity'](process.pid)
            snapshot = MODULE['process_sample'](process.pid, identity)
            self.assertEqual(snapshot['host']['pid'], process.pid)
            self.assertEqual(snapshot['host']['executable_basename'], Path(sys.executable).resolve().name)
            self.assertGreater(snapshot['host']['rss_bytes'], 0)
            self.assertLessEqual(snapshot['host']['pss_bytes'], snapshot['host']['rss_bytes'])
            with self.assertRaisesRegex(ValueError, 'identity changed'):
                MODULE['process_sample'](process.pid, dict(identity, start_ticks='not-this-process'))
            original = MODULE['BASELINE']['process_tree_rss'](process.pid, identity)
            changed = dict(original, processes=[*original['processes'],
                           dict(pid=99999999, parent_pid=process.pid, start_ticks='0')])
            calls = iter([original, changed])
            with patch.dict(MODULE['BASELINE'], process_tree_rss=lambda *args: next(calls)):
                with self.assertRaisesRegex(ValueError, 'census changed'):
                    MODULE['process_sample'](process.pid, identity)
            names = iter(['before', 'after'])
            with patch.dict(MODULE['process_sample'].__globals__, executable_basename=lambda pid: next(names)):
                with self.assertRaisesRegex(ValueError, 'executable name changed'):
                    MODULE['process_sample'](process.pid, identity)
        finally:
            process.terminate()
            process.wait(timeout=5)

    def test_wm_delete_packet_uses_owned_window_and_standard_protocol(self):
        class Function:
            def __init__(self, callback):
                self.callback = callback
            def __call__(self, *args):
                return self.callback(*args)

        packets = []
        def send(display, window, propagate, mask, pointer):
            event = ctypes.cast(pointer, ctypes.POINTER(MODULE['Event'])).contents
            packets.append((window, event.client.type, event.client.message_type,
                            event.client.format, event.client.data.longs[0], mask))
            return 1
        library = SimpleNamespace(
            XInternAtom=Function(lambda display, name, exists: 100 if name == b'WM_PROTOCOLS' else 101),
            XSendEvent=Function(send))
        observer = MODULE['WindowObserver'].__new__(MODULE['WindowObserver'])
        observer.library, observer.display, observer.window = library, 1, 42
        observer.sync = lambda *args: None
        observer.request_close()
        self.assertEqual(packets, [(42, 33, 100, 32, 101, 0)])
        self.assertEqual(ctypes.sizeof(MODULE['Event']), 24 * ctypes.sizeof(ctypes.c_long))

    def test_window_and_private_root_damage_notifications_are_separate(self):
        observer = MODULE['WindowObserver'].__new__(MODULE['WindowObserver'])
        observer.display, observer.damage, observer.root_damage, observer.damage_event = 1, 100, 101, 91
        events, cleared = [100, 101, 999], []
        observer.sync = lambda *args: None
        observer.pending = lambda display: len(events)
        def event(display, pointer):
            target = ctypes.cast(pointer, ctypes.POINTER(MODULE['Event'])).contents
            target.type = 91
            target.damage.damage_id = events.pop(0)
        observer.next_event = event
        observer.subtract = lambda display, damage, repair, parts: cleared.append(damage)
        self.assertEqual(observer.activity(), 1)
        self.assertEqual(observer.last_root_activity, 1)
        self.assertEqual(cleared, [100, 101])
        self.assertEqual(MODULE['DamageEvent'].damage_id.offset, 5 * ctypes.sizeof(ctypes.c_ulong))

    def test_public_witness_completes_control_generations_and_preserves_written_bytes(self):
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
        process = subprocess.Popen([sys.executable, str(SCRIPT), 'witness', str(self.directory)],
                                   stdin=slave, stdout=slave, stderr=subprocess.PIPE)
        os.close(slave)
        observed = bytearray()
        def drain_until(predicate):
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                if select.select([master], [], [], .01)[0]:
                    try:
                        observed.extend(os.read(master, 65536))
                    except OSError:
                        pass
                if predicate():
                    return
            self.fail('controlled witness did not progress')
        try:
            drain_until(lambda: (self.directory / 'ack.json').exists())
            for generation, mode in [(1, 'idle'), (2, 'flood'), (3, 'quit')]:
                MODULE['save'](self.directory / 'control.json', dict(generation=generation, mode=mode))
                drain_until(lambda: json.loads((self.directory / 'ack.json').read_text())['generation'] == generation)
            drain_until(lambda: process.poll() is not None)
            for _ in range(10):
                if not select.select([master], [], [], 0)[0]:
                    break
                try:
                    observed.extend(os.read(master, 65536))
                except OSError:
                    break
            self.assertEqual(process.wait(timeout=5), 0, process.stderr.read().decode())
            result = json.loads((self.directory / 'witness-done.json').read_text())
            self.assertEqual(result['accepted_output_bytes'], len(observed))
            self.assertEqual(result['generation'], 3)
            self.assertIn(b'E08-GTK-EXIT', observed)
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            process.stderr.close()
            os.close(master)


if __name__ == '__main__':
    unittest.main()
