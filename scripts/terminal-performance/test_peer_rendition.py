import runpy
from pathlib import Path
import unittest


TOOLS = runpy.run_path(str(Path(__file__).with_name('peer-rendition.py')))


def cell(**changes):
    value = dict.fromkeys(TOOLS['CELL_FIELDS'], '0')
    value.update(space='active', row='0', col='1', scalars='20')
    value.update(changes)
    return value


class RenditionDiagnostics(unittest.TestCase):
    def test_plain_blank_foreground_does_not_hide_inverse_or_decorations(self):
        left, right = cell(fg='2'), cell()
        category, fields = TOOLS['difference_category'](left, right, None)
        self.assertEqual((category, fields), ('plain_blank_foreground', ['fg']))
        for field in ('inverse', 'underline', 'strike'):
            left, right = cell(fg='2', **{field: '1'}), cell(**{field: '1'})
            self.assertEqual(TOOLS['difference_category'](left, right, None)[0], 'unclassified')
        self.assertEqual(TOOLS['difference_category'](cell(bg='2'), cell(), None)[0], 'unclassified')

    def test_tail_classification_requires_equal_reference_lead_rendition(self):
        lead = cell(col='0', width='1', scalars='754c', bold='1')
        left, right = cell(width='2', scalars=''), cell(width='2', scalars='', bold='1')
        self.assertEqual(TOOLS['difference_category'](left, right, lead)[0], 'tail_style_matches_lead')
        self.assertEqual(TOOLS['difference_category'](left, right, cell(col='0', width='1'))[0], 'unclassified')
        right['bg'] = '2'
        self.assertEqual(TOOLS['difference_category'](left, right, lead)[0], 'unclassified')

    def test_physical_hash_keeps_every_original_rendition_field(self):
        base = cell(scalars='41')
        initial = 14695981039346656037
        expected = TOOLS['hash_dump_row'](initial, base)
        for field in (*TOOLS['STYLE_FIELDS'], 'fg', 'bg'):
            changed = dict(base, **{field: '1'})
            self.assertNotEqual(TOOLS['hash_dump_row'](initial, changed), expected, field)


if __name__ == '__main__':
    unittest.main()
