import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent


class ShmMarshallerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        compiler = shutil.which('cc')
        if not compiler:
            raise unittest.SkipTest('C compiler unavailable')
        headers = subprocess.run([compiler, '-x', 'c', '-fsyntax-only', '-'],
                                 input='#include <wayland-client-core.h>\n',
                                 text=True, capture_output=True)
        if headers.returncode:
            raise unittest.SkipTest('Wayland client development headers unavailable')
        cls.temporary = tempfile.TemporaryDirectory(prefix='wayland-signature-')
        cls.addClassCleanup(cls.temporary.cleanup)
        cls.directory = Path(cls.temporary.name)
        fixture = ROOT / 'wayland-marshaller-fixture.c'
        common = [compiler, '-Wall', '-Wextra', '-Werror']
        commands = [
            [*common, '-shared', '-fPIC', '-O2', str(ROOT / 'wayland-shm-audit.c'),
             '-ldl', '-pthread', '-o', str(cls.directory / 'audit.so')],
            [*common, '-shared', '-fPIC', str(fixture), '-o', str(cls.directory / 'libmock.so')],
            [*common, '-DPROBE_DRIVER', str(fixture), '-L', str(cls.directory), '-lmock',
             '-Wl,-rpath,' + str(cls.directory), '-o', str(cls.directory / 'driver')],
        ]
        for command in commands:
            subprocess.run(command, check=True, capture_output=True, text=True)

    def run_driver(self, **extra):
        environment = os.environ.copy()
        environment.update(LD_PRELOAD=str(self.directory / 'audit.so'), **extra)
        return subprocess.run([str(self.directory / 'driver')], env=environment,
                              text=True, capture_output=True, timeout=5)

    def test_all_argument_types_and_private_constructor_metadata(self):
        result = self.run_driver()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('all public signature argument types forwarded', result.stdout)

    def test_unknown_argument_signature_fails_before_forwarding(self):
        result = self.run_driver(PROBE_UNKNOWN_SIGNATURE='1')
        self.assertEqual(result.returncode, 122)
        self.assertIn('unknown public protocol argument type', result.stderr)

    def test_unobserved_private_parent_interface_is_rejected(self):
        result = self.run_driver(PROBE_UNKNOWN_PARENT='1')
        self.assertEqual(result.returncode, 122)
        self.assertIn('no observed or exported public protocol metadata', result.stderr)


if __name__ == '__main__':
    unittest.main()
