"""Pure metadata updates must not hide a text rewrite in the measured step."""

from pathlib import Path
import re
import runpy
import unittest


MODULE = runpy.run_path(str(Path(__file__).with_name('gtk-e07-palette-control.py')))


class PaletteControlTests(unittest.TestCase):
    def test_measured_command_is_one_osc4_and_no_text_or_clear(self):
        for ink in [0, 1]:
            data = MODULE['palette'](ink)
            self.assertRegex(data, rb'^\x1b\]4;200;#[0-9a-f]{6}\x07$')
            self.assertNotIn(b'\x1b[', data)
            self.assertNotIn(b'\n', data)

    def test_reference_uses_the_measured_index_and_preserves_original_text(self):
        strip = lambda value: re.sub(rb'\x1b\][^\x07]*\x07|\x1b\[[0-9;? ]*[A-Za-z]', b'', value)
        for corpus in MODULE['E07']['CORPORA']:
            actual = MODULE['reference'](corpus, [120, 40])
            original = MODULE['E07']['frame'](corpus, 0, [120, 40])
            self.assertEqual(strip(actual), strip(original) + b' ' * 18)
            self.assertIn(b'\x1b[38;5;200m', actual)
            self.assertIn(b'\x1b[48;5;200m', actual)


if __name__ == '__main__':
    unittest.main()
