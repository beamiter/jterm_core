#!/usr/bin/env python3
"""Select and carry one immutable source cohort through the hosted gate."""

import argparse
import base64
import binascii
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import tempfile


HERE = Path(__file__).resolve().parent
GATE = runpy.run_path(str(HERE / 'run.py'))
MAX_INPUT_BYTES = 16_384
MAX_PAYLOAD_CHARS = 4 * ((MAX_INPUT_BYTES + 2) // 3)
CORE_SOURCE = re.compile(r'git\+https://github\.com/beamiter/jterm_core(?:\.git)?'
                         r'(?:\?rev=([0-9a-f]{40}))?#([0-9a-f]{40})')


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def read_inputs(raw, *, release=False):
    if not raw or len(raw) > MAX_INPUT_BYTES:
        raise ValueError('invalid frozen inputs size')
    with tempfile.TemporaryDirectory(prefix='eva-ci-inputs-') as temporary:
        path = Path(temporary) / 'inputs.json'
        path.write_bytes(raw)
        data = GATE['load_inputs'](path)
    if set(data.get('auxiliary', {})) != {'jsh', 'jwm'}:
        raise ValueError('hosted acceptance requires the pinned jsh and JWM builds')
    if release:
        repositories = data['repositories']
        core = repositories['jterm_core']['commit']
        for app in GATE['APPS']:
            source, = repositories[app]['locked_core_sources']
            match = CORE_SOURCE.fullmatch(source)
            if not match or match[2] != core or match[1] not in (None, core):
                raise ValueError(f'{app} does not lock the release core {core}')
    return data


def select(default, release_json, release_sha256):
    if bool(release_json) != bool(release_sha256):
        raise ValueError('release inputs and their SHA-256 must be supplied together')
    raw = release_json.encode('utf-8') if release_json else default.read_bytes()
    if release_json and digest(raw) != release_sha256:
        raise ValueError('release inputs do not match the requested SHA-256')
    data = read_inputs(raw, release=bool(release_json))
    return raw, data


def outputs(raw, data):
    repos = data['repositories']
    auxiliary = data['auxiliary']
    return {
        'matrix': json.dumps({'include': [{'app': app, 'commit': repos[app]['commit']} for app in GATE['APPS']]}),
        'core': repos['jterm_core']['commit'], 'coordinator': repos['jcompanion']['commit'],
        'shell': auxiliary['jsh']['commit'], 'wm': auxiliary['jwm']['commit'],
        'payload': base64.b64encode(raw).decode('ascii'), 'digest': digest(raw),
    }


def restore(payload, expected_sha256):
    if not payload or len(payload) > MAX_PAYLOAD_CHARS:
        raise ValueError('invalid frozen inputs payload size')
    try:
        raw = base64.b64decode(payload, validate=True)
    except (binascii.Error, ValueError) as error:
        raise ValueError('invalid frozen inputs encoding') from error
    if digest(raw) != expected_sha256:
        raise ValueError('frozen inputs digest changed between hosted jobs')
    read_inputs(raw)
    return raw


def dispatch(raw):
    read_inputs(raw, release=True)
    return {'release_inputs': raw.decode('utf-8'), 'release_inputs_sha256': digest(raw)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode', required=True)
    prepare = modes.add_parser('prepare')
    prepare.add_argument('--default', type=Path, default=HERE / 'inputs.json')
    restore_mode = modes.add_parser('restore')
    restore_mode.add_argument('--output', type=Path, required=True)
    dispatch_mode = modes.add_parser('dispatch')
    dispatch_mode.add_argument('--inputs', type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.mode == 'prepare':
            raw, data = select(args.default, os.environ.get('EVA_RELEASE_INPUTS_JSON', ''),
                               os.environ.get('EVA_RELEASE_INPUTS_SHA256', ''))
            with Path(os.environ['GITHUB_OUTPUT']).open('a') as result:
                for key, value in outputs(raw, data).items():
                    result.write(f'{key}={value}\n')
        elif args.mode == 'restore':
            raw = restore(os.environ.get('EVA_FROZEN_INPUTS_PAYLOAD', ''),
                          os.environ.get('EVA_FROZEN_INPUTS_SHA256', ''))
            with args.output.open('xb') as stream:
                stream.write(raw)
        else:
            print(json.dumps(dispatch(args.inputs.read_bytes()), indent=2))
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.exit(1, f'frozen inputs error: {error}\n')


if __name__ == '__main__':
    main()
