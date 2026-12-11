import copy
from pathlib import Path
import runpy
import unittest

MODULE = runpy.run_path(str(Path(__file__).with_name('styled-app-compare.py')))


def fixture():
    shared = [f'row{index:03}' for index in range(43)]
    states, styles = {}, {}
    for name, rows, saved in [('candidate', shared, 3),
                              ('ghostty', ['older0', 'older1'] + shared, 5)]:
        colors = [257 + int(text[3:]) if text.startswith('row') else 90000 for text in rows]
        states[name] = {'cursor': [39, 0], 'history_rows': saved, 'columns': 120, 'rows': 40,
                        'row_text': rows, 'nonblank_column_heads': [[row, 0, 'X'] for row in range(len(rows))]}
        styles[name] = {
            'nonblank_styles': [[row, 0, 256, color, 0] for row, color in enumerate(colors)],
            'decorated_blank_styles': [[row, 1, 256, color, 0] for row, color in enumerate(colors)],
            'background_columns': [[row, column, color] for row, color in enumerate(colors)
                                   for column in range(120)],
        }
    return states, styles


class StyledSuffixTests(unittest.TestCase):
    def test_raw_retention_remains_distinct_while_all_suffix_styles_shift(self):
        states, styles = fixture()
        report = MODULE['compare'](states, styles, 3)
        self.assertFalse(report['candidate']['raw']['history_rows_equal'])
        self.assertEqual(report['ghostty']['source_row_offset'], 2)
        self.assertTrue(report['candidate']['common_suffix']['styled_projection_equal'])
        self.assertEqual(states['ghostty']['history_rows'], 5)

    def test_background_only_difference_rejects_style_parity(self):
        states, styles = fixture()
        changed = copy.deepcopy(styles)
        changed['candidate']['background_columns'][5 * 120 + 17][2] += 1
        result = MODULE['compare'](states, changed, 3)['candidate']['common_suffix']
        self.assertTrue(result['fully_equal'])
        self.assertFalse(result['background_columns_equal'])
        self.assertFalse(result['styled_projection_equal'])

    def test_no_history_scope_selects_only_live_rows(self):
        states, styles = fixture()
        report = MODULE['compare'](states, styles, 0)
        self.assertEqual(report['candidate']['selected_saved_rows'], 0)
        self.assertEqual(report['candidate']['source_row_offset'], 3)
        self.assertEqual(report['ghostty']['source_row_offset'], 5)
        self.assertTrue(report['candidate']['common_suffix']['styled_projection_equal'])


if __name__ == '__main__':
    unittest.main()
