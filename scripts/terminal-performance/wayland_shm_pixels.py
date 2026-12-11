"""Validate private SHM audit snapshots against Wayland commits and attachments."""
import array
import hashlib
from pathlib import Path
import re
import sys

AUDIT = re.compile(r'JTERM_SHM_FRAME surface=(\d+) commit=(\d+) buffer=(\d+) width=(\d+) height=(\d+) stride=(\d+) format=(\d+)')
ATTACH = re.compile(r'-> wl_surface[@#](\d+)\.attach\((?:wl_buffer[@#](\d+)|nil),')
COMMIT = re.compile(r'-> wl_surface[@#](\d+)\.commit\(\)')
CACHE = {}


def frames(lines):
    pending = {}
    attached = {}
    counts = {}
    verified = {}
    for line_number, line in enumerate(lines, 1):
        if 'JTERM_SHM_AUDIT_ERROR' in line:
            raise ValueError('SHM audit reported an unsupported or failed capture')
        if match := ATTACH.search(line):
            attached[int(match[1])] = int(match[2]) if match[2] else None
        if match := AUDIT.search(line):
            values = list(map(int, match.groups()))
            frame = dict(zip(['surface', 'commit', 'buffer', 'width', 'height', 'stride', 'format'], values))
            frame['audit_line'] = line_number
            if frame['surface'] in pending:
                raise ValueError('multiple SHM snapshots before one observed surface commit')
            pending[frame['surface']] = frame
        if match := COMMIT.search(line):
            surface = int(match[1])
            counts[surface] = counts.get(surface, 0) + 1
            frame = pending.pop(surface, None)
            if frame:
                if frame['commit'] != counts[surface] or frame['buffer'] != attached.get(surface):
                    raise ValueError('SHM snapshot does not match observed commit ordinal and attached buffer')
                frame['commit_line'] = line_number
                verified[(surface, frame['commit'])] = frame
    return verified


def color_evidence(directory, frame, color):
    if sys.byteorder != 'little':
        raise ValueError('this SHM audit decodes little-endian ARGB8888/XRGB8888 only')
    path = Path(directory) / f'surface-{frame["surface"]}-commit-{frame["commit"]}.bgra'
    key = (str(path.resolve()), tuple(color))
    if key in CACHE:
        return CACHE[key]
    width, height, stride = frame['width'], frame['height'], frame['stride']
    if frame['format'] not in (0, 1) or not width or not height or stride < width * 4:
        raise ValueError('invalid SHM audit format or geometry')
    data = path.read_bytes()
    if len(data) != height * stride:
        raise ValueError('SHM snapshot size differs from observed buffer geometry')
    red, green, blue = color
    if any(type(value) is not int or not 0 <= value <= 255 for value in color):
        raise ValueError('expected color must contain uint8 channels')
    rgb = (red << 16) | (green << 8) | blue
    matches = 0
    bounds = None
    for row in range(height):
        pixels = array.array('I', data[row * stride:row * stride + width * 4])
        if frame['format'] == 1:
            pixels = array.array('I', (pixel & 0xffffff for pixel in pixels))
        target = (0xff000000 | rgb) if frame['format'] == 0 else rgb
        count = pixels.count(target)
        matches += count
        if count:
            left = pixels.index(target)
            right = len(pixels) - 1 - pixels[::-1].index(target)
            bounds = ([left, row, right, row] if bounds is None else
                      [min(bounds[0], left), bounds[1], max(bounds[2], right), row])
    result = {'snapshot': path.name, 'snapshot_sha256': hashlib.sha256(data).hexdigest(),
              'matching_opaque_pixels': matches, 'expected_rgb': color,
              'matching_bounds': bounds,
              'solid_rectangle': bool(bounds and matches == (bounds[2] - bounds[0] + 1) * (bounds[3] - bounds[1] + 1)),
              'width': width, 'height': height, 'stride': stride,
              'format': frame['format'], 'buffer_id': frame['buffer'],
              'audit_line': frame['audit_line']}
    CACHE[key] = result
    return result
