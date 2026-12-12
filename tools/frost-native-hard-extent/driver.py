#!/usr/bin/env python3
"""Observe Frost X11 selection bytes against an independently driven xterm."""
import argparse
import importlib.util
import json
import re
from pathlib import Path
import shlex
import subprocess
import time

from PIL import Image

COLORS = ((231, 37, 213), (37, 213, 87))
SCENARIOS = {
    'cross': (5, (0, 0), (1, 1)),
    'prefix': (5, (0, 0), (0, 4)),
    'within-tail': (5, (0, 0), (0, 8)),
    'rewrite-spaces': (8, (0, 0), (1, 1)),
    'wide-continuation': (3, (0, 0), (1, 1)),
}


def endpoint(image, rgb):
    width, height = image.size
    pixels = image.load()
    xs, ys = [], []
    for y in range(height):
        for x in range(width):
            if sum(abs(a - b) for a, b in zip(rgb, pixels[x, y])) <= 10:
                xs.append(x)
                ys.append(y)
    if len(xs) < 24:
        return None
    a, b, c, d = min(xs), min(ys), max(xs), max(ys)
    if not (4 <= c - a <= 36 and 7 <= d - b <= 45):
        return None
    return a, b, c, d


def observation(args):
    spec = importlib.util.spec_from_file_location('native_frost', args.smoke)
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    cases = []
    for scenario in SCENARIOS:
        for mode in ('whole', 'byte'):
            name = scenario + '-' + mode
            out = args.out / name
            out.mkdir(mode=0o700)
            s = m.Smoke(args.binary.resolve(strict=True), 'x11', out)
            try:
                s.start_desktop(capture_backdrop=False)
                s.config.write_text('shell = "/bin/bash"\nterminal_mode = "normal"\n'
                                    'initial_width = 1100\ninitial_height = 760\nrestore_session = false\n'
                                    'eva_companion_enabled = false\nascii_organism_enabled = false\n'
                                    'agent_workspace_enabled = false\nfont_family = "DejaVu Sans Mono"\n')
                s.config.chmod(0o600)
                app = s.spawn([str(s.binary)], 'frost')
                m.wait_for(s.app_window, 'Frost X11 window')
                s.select_terminal(require_terminal=True)
                ready, release = out / 'ready.json', out / 'release'
                cmd = shlex.join(['/usr/bin/python3', str(args.fixture.resolve(strict=True)),
                                  '--case', scenario, '--fragmentation', mode,
                                  '--ready', str(ready), '--release', str(release)])
                wrapper = Path(s.env['HOME']) / '.erase-fixture'
                wrapper.write_text(cmd + '\n')
                s.text('bash ~/.erase-fixture')
                s.key('Return')
                m.wait_for(ready.is_file, 'fixture with exact CPR', timeout=12)
                data = json.loads(ready.read_text())
                cpr_column, start_cell, end_cell = SCENARIOS[scenario]
                assert data['cpr_hex'] == f'\x1b[1;{cpr_column}R'.encode().hex(), data

                def painted():
                    s.screenshot('markers')
                    with Image.open(out / 'markers.png') as pic:
                        rgb = pic.convert('RGB')
                        first, second = (endpoint(rgb, color) for color in COLORS)
                    if first and second and abs(first[0] - second[0]) <= 2:
                        gap = second[1] - first[1]
                        if first[3] < second[1] and 7 <= gap <= 50:
                            return first, second
                    return None

                first, second = m.wait_for(painted, 'two aligned RGB cells in consecutive rows', timeout=8)
                def pixel(point, endpoint=False):
                    row, col = point
                    marker = (first, second)[row]
                    cell_width = marker[2] - marker[0] + 1
                    assert cell_width == (first[2] - first[0] + 1)
                    if endpoint:
                        assert col > 0
                        col -= 1
                    right = (cell_width - 1) * 3 // 4 if endpoint else (cell_width - 1) // 4
                    return marker[0] + col * cell_width + right, (marker[1] + marker[3]) // 2
                start, end = pixel(start_cell), pixel(end_cell, endpoint=True)
                assert start != end and 0 <= end_cell[1] <= data['cols']
                assert app.poll() is None
                for target in ('primary', 'clipboard'):
                    probe = subprocess.run(['xclip', '-o', '-t', 'UTF8_STRING', '-selection', target],
                                           env=s.env, capture_output=True, timeout=2)
                    assert probe.returncode != 0, 'fixture display already has selection ownership'
                s.run(['xdotool', 'mousemove', *map(str, start), 'mousedown', '1'])
                time.sleep(0.12)
                s.run(['xdotool', 'mousemove', *map(str, end)])
                time.sleep(0.15)
                s.screenshot('held')
                s.run(['xdotool', 'mouseup', '1'])

                def read(target):
                    def read_owned():
                        probe = subprocess.run(['xclip', '-o', '-t', 'UTF8_STRING', '-selection', target],
                                               env=s.env, capture_output=True, timeout=2)
                        return (probe.stdout,) if probe.returncode == 0 else None
                    return m.wait_for(read_owned, 'observed native ' + target, timeout=3)[0]

                primary = read('primary')
                s.key('c', ('ctrl', 'shift'))
                clipboard = read('clipboard')
                release.touch()
                s.screenshot('copied')
                data.update(primary_hex=primary.hex(), clipboard_hex=clipboard.hex(),
                            marker_rectangles=[first, second], pointer=[start, end], selected_cells=[start_cell, end_cell])
                (out / 'observation.json').write_text(json.dumps(data, indent=2) + '\n')
                if mode == 'whole':
                    wire = bytes.fromhex(data['wire_hex'])
                    assert wire.endswith(b'\x1b[6n')
                    cases.append(dict(id='frost-erase-'+scenario, rows=data['rows'], cols=data['cols'],
                                      operations=[dict(write=wire[:-4].decode('utf-8'))],
                                      selection=dict(start=start_cell, end=end_cell),
                                      categories=['erase', 'selection'], comparison='xterm398'))
                else:
                    expected = json.loads((args.out / (scenario+'-whole') / 'observation.json').read_text())
                    assert all(data[k] == expected[k] for k in ('rows', 'cols', 'wire_hex', 'cpr_hex'))
            finally:
                s.close()
    (args.out / 'corpus.json').write_text(json.dumps(dict(schema_version=1, cases=cases), indent=2) + '\n')


def summarize(path):
    result = []
    for mode in ('whole', 'byte'):
        for scenario in SCENARIOS:
            source = json.loads((path / (scenario+'-'+mode) / 'observation.json').read_text())
            predictions = sorted((path / ('xterm-'+mode)).glob('*-frost-erase-'+scenario+'/result.json'))
            assert len(predictions) == 1, predictions
            oracle = json.loads(predictions[0].read_text())
            assert oracle['status'] == 'observed', oracle
            assert oracle['selection_target'] == 'UTF8_STRING', oracle
            entry=dict(case=scenario, mode=mode, rows=source['rows'], cols=source['cols'],
                       frost_primary=source['primary_hex'], frost_clipboard=source['clipboard_hex'],
                       xterm_primary=oracle['copy_hex'], cells=source['selected_cells'])
            assert [oracle['selection']['start'], oracle['selection']['end']] == entry['cells'], entry
            assert entry['frost_primary'] == entry['frost_clipboard'], entry
            entry['same_bytes'] = len(set(entry[k] for k in ('frost_primary','frost_clipboard','xterm_primary'))) == 1
            frost_log = (path / (scenario+'-'+mode) / 'frost.log').read_text(errors='replace')
            entry['routes'] = re.findall(r'^jterm-extent-route=(.+)
                assert bytes.fromhex(entry['frost_primary']) == b'A  B', entry
                assert entry['same_bytes'], entry
    (path / 'comparison.json').write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps(result), flush=True)
    assert len(result) == 2 * len(SCENARIOS) and all(row["same_bytes"] for row in result), result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--binary', type=Path)
    parser.add_argument('--fixture', type=Path)
    parser.add_argument('--smoke', type=Path)
    parser.add_argument('--summarize', action='store_true')
    args = parser.parse_args()
    if args.summarize:
        summarize(args.out.resolve())
    else:
        observation(args)
, frost_log, re.M)
            assert any(r.split()[0] in ('inline', 'projected', 'raw') for r in entry['routes']), entry
            result.append(entry)
            if scenario == 'prefix':
                assert bytes.fromhex(entry['frost_primary']) == b'A  B', entry
                assert entry['same_bytes'], entry
    (path / 'comparison.json').write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps(result), flush=True)
    assert len(result) == 2 * len(SCENARIOS) and all(row["same_bytes"] for row in result), result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--binary', type=Path)
    parser.add_argument('--fixture', type=Path)
    parser.add_argument('--smoke', type=Path)
    parser.add_argument('--summarize', action='store_true')
    args = parser.parse_args()
    if args.summarize:
        summarize(args.out.resolve())
    else:
        observation(args)
