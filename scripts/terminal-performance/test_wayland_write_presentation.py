import runpy
from pathlib import Path
import unittest

MODULE = runpy.run_path(str(Path(__file__).with_name('wayland-write-presentation.py')))


def trace():
    return [
        '-> xdg_wm_base#3.get_xdg_surface(new id xdg_surface#8, wl_surface#9)',
        '-> xdg_surface#8.get_toplevel(new id xdg_toplevel#10)',
        'wp_presentation#7.clock_id(1)',
        '-> xdg_toplevel#10.set_title("jterm-phase-0001")',
        '-> wp_presentation#7.feedback(wl_surface#9, new id wp_presentation_feedback#12)',
        '-> wl_surface#9.commit()',
        'wp_presentation_feedback#12.presented(0, 1, 200, 0, 0, 1, 0)',
    ]


def writes():
    return [{'phase': 1, 'write_finished_ns': 1_000_000_100}]


class WritePresentationTests(unittest.TestCase):
    def test_unique_phase_colors_cover_the_supported_phase_range(self):
        colors = [MODULE['phase_color'](phase, True) for phase in range(1, 1001)]
        self.assertEqual(len(set(colors)), 1000)
        self.assertTrue(all(0 <= channel <= 255 for color in colors for channel in color))

    def test_phase_is_bound_to_toplevel_surface_and_presented_commit(self):
        row, = MODULE['correlate'](trace(), writes())
        self.assertEqual(row['status'], 'observed')
        self.assertEqual(row['receipt']['surface_id'], 9)
        self.assertEqual(row['write_to_selected_present_ns'], 100)

    def test_clock_registration_required(self):
        lines = [line for line in trace() if '.clock_id' not in line]
        with self.assertRaisesRegex(ValueError, 'clock does not match'):
            MODULE['correlate'](lines, writes())

    def test_isolated_compositor_clock_corroborates_hidden_client_event(self):
        bind = 'wl_registry@2.bind(16, "wp_presentation", 1, new id [unknown]@7)'
        client = ['-> ' + bind] + [line for line in trace() if '.clock_id' not in line]
        server = [bind, '-> wp_presentation@7.clock_id(1)',
                  'wp_presentation@7.feedback(wl_surface@9, new id wp_presentation_feedback@12)',
                  '-> wp_presentation_feedback@12.presented(0, 1, 200, 0, 0, 1, 0)']
        row, = MODULE['correlate'](client, writes(), server)
        self.assertEqual(row['write_to_selected_present_ns'], 100)
        self.assertEqual(row['receipt']['clock_source'], 'corroborated compositor trace')

        foreign_surface = [line.replace('wl_surface@9', 'wl_surface@99') for line in server]
        with self.assertRaisesRegex(ValueError, 'presentation requests do not match'):
            MODULE['correlate'](client, writes(), foreign_surface)
        with self.assertRaisesRegex(ValueError, 'presented events do not match'):
            MODULE['correlate'](client, writes(), server[:-1])
        with self.assertRaisesRegex(ValueError, 'one matching presentation binding'):
            MODULE['correlate'](client, writes(), server + [bind])

    def test_other_surface_feedback_does_not_acknowledge_phase(self):
        lines = [line.replace('feedback(wl_surface#9', 'feedback(wl_surface#99')
                 .replace('wl_surface#9.commit', 'wl_surface#99.commit') for line in trace()]
        row, = MODULE['correlate'](lines, writes())
        self.assertEqual(row['status'], 'pending')

    def test_next_phase_bounds_previous_observation(self):
        lines = trace()
        lines.insert(6, '-> xdg_toplevel#10.set_title("jterm-phase-0002")')
        row, = MODULE['correlate'](lines, writes())
        self.assertEqual(row['status'], 'pending')

    def test_time_namespace_offsets_must_agree(self):
        def process(offset):
            return {'boot_id': 'same-boot', 'timens_offsets': f'monotonic {offset} 0\nboottime 0 0\n'}
        proof = {'processes': {'producer': process(0), 'compositor': process(0)}}
        self.assertEqual(MODULE['verify_clock_proof'](proof)['monotonic_offset'], [0, 0])
        proof['processes']['compositor'] = process(1)
        with self.assertRaisesRegex(ValueError, 'clock domains differ'):
            MODULE['verify_clock_proof'](proof)


if __name__ == '__main__':
    unittest.main()
