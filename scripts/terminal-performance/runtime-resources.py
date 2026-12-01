#!/usr/bin/env python3
"""Run source-identified E08 real-PTY resource rounds and independent soak."""

import argparse
import csv
import json
import os
from pathlib import Path
import platform
import runpy
import subprocess
import sys
import time


HELPERS = runpy.run_path(str(Path(__file__).with_name('engine-experiments.py')))
sha256 = HELPERS['sha256']


def validate_samples(path, seconds, lifecycle, soak_seconds, soak_only):
    with path.open(newline='') as stream:
        rows = list(csv.DictReader(stream))
    if not rows or rows[0]['phase'] != 'baseline':
        raise ValueError('missing baseline resource snapshot')
    if [int(row['sample']) for row in rows] != list(range(len(rows))):
        raise ValueError('resource sample sequence is incomplete')
    baseline_fds = int(rows[0]['probe_fds'])
    baseline_threads = int(rows[0]['probe_threads'])
    for row in rows:
        for name, value in row.items():
            if name != 'phase' and int(value) < 0:
                raise ValueError(f'negative resource field {name}')
        if int(row['history_current_bytes']) > 128 * 1024 * 1024:
            raise ValueError('history process charge exceeds its production budget')
        if int(row['frames_current_bytes']) > 128 * 1024 * 1024:
            raise ValueError('published frame charge exceeds its production budget')
        if int(row['input_current_bytes']) > 256 * 1024 * 1024:
            raise ValueError('runtime input charge exceeds its production budget')
        if int(row['probe_pss_bytes']) > int(row['probe_rss_bytes']):
            raise ValueError('probe PSS exceeds its sampled RSS')
        if row['phase'] in ('closed', 'lifecycle_closed', 'soak_closed'):
            if any(int(row[name]) for name in ['history_current_bytes', 'frames_current_bytes', 'input_current_bytes']):
                raise ValueError('closed sessions retained a component charge')
            if int(row['probe_fds']) > baseline_fds or int(row['probe_threads']) > baseline_threads:
                raise ValueError('closed sessions retained descriptors or worker threads')

    def phase_duration(requested, name, minimum):
        selected = [row for row in rows if int(row['requested_sessions']) == requested]
        start = [row for row in selected if row['phase'] == name + '_start']
        done = [row for row in selected if row['phase'] == name + '_done']
        if len(start) != 1 or len(done) != 1:
            raise ValueError(f'missing {requested}-session {name} boundaries')
        elapsed = int(done[0]['elapsed_ns']) - int(start[0]['elapsed_ns'])
        if elapsed < minimum * 1e9:
            raise ValueError(f'{requested}-session {name} ran less than its declared interval')
        return elapsed

    durations = {}
    if not soak_only:
        for requested in [1, 4, 16, 64]:
            active = min(requested, 32)
            refused = max(0, requested - 32)
            selected = [row for row in rows if int(row['requested_sessions']) == requested
                        and row['phase'] in ['idle', 'flood_borrowed', 'idle_start', 'flood_borrowed_done']]
            if not selected or any(int(row['active_sessions']) != active or int(row['capacity_refusals']) != refused
                                   for row in selected):
                raise ValueError('real-session count or explicit capacity-refusal accounting differs')
            durations[str(requested)] = {name: phase_duration(requested, name, seconds)
                                         for name in ['idle', 'flood_borrowed']}
            recovered = [row for row in rows if int(row['requested_sessions']) == requested
                         and row['phase'] == 'released_recovered']
            if (len(recovered) != 1 or int(recovered[0]['deferred_frames']) != active
                    or int(recovered[0]['recovered_frames']) != active):
                raise ValueError('borrowed-frame pressure did not recover every real session')
    completed = max(int(row['lifecycle_completed']) for row in rows)
    if completed != lifecycle:
        raise ValueError('create-close lifecycle count is incomplete')
    if soak_seconds:
        durations['soak'] = phase_duration(16, 'soak_one_flood', soak_seconds)
        if rows[-1]['phase'] != 'soak_closed':
            raise ValueError('soak did not finish with closed sessions')
    return dict(samples=len(rows), phase_durations_ns=durations,
                lifecycle_completed=completed,
                maximum_probe_rss_bytes=max(int(row['probe_rss_bytes']) for row in rows),
                maximum_probe_pss_bytes=max(int(row['probe_pss_bytes']) for row in rows),
                maximum_fixture_rss_sum_bytes=max(int(row['fixture_rss_sum_bytes']) for row in rows),
                maximum_fixture_pss_sum_bytes=max(int(row['fixture_pss_sum_bytes']) for row in rows),
                maximum_probe_threads=max(int(row['probe_threads']) for row in rows),
                maximum_probe_fds=max(int(row['probe_fds']) for row in rows),
                baseline_probe_threads=baseline_threads, baseline_probe_fds=baseline_fds)


def reuse_execution(previous_path, source, protocol, ancestors=None):
    previous_path = previous_path.resolve()
    ancestors = set() if ancestors is None else ancestors
    if previous_path in ancestors:
        raise ValueError('resource resume reports form a cycle')
    previous = json.loads(previous_path.read_text())
    identity = HELPERS['source_identity'](source)
    recorded = previous['source']
    if identity['source_tree_sha256'] != recorded['source_tree_sha256'] or identity['commit'] != recorded['commit']:
        raise ValueError('resumed source differs from the measured source')
    binary = Path(recorded['binary'])
    if not recorded.get('binary_source_verified') or sha256(binary) != recorded['binary_sha256']:
        raise ValueError('resumed binary differs from the measured executable')
    keys = ['seconds_per_state', 'lifecycle_per_trial', 'soak_seconds', 'soak_only', 'requested_sessions', 'capacity']
    if any(protocol[key] != previous['protocol'][key] for key in keys):
        raise ValueError('resumed resource protocol differs from the previous execution')
    completed = []
    if earlier := previous.get('resumed_from'):
        earlier_path = Path(earlier['report']).resolve()
        if sha256(earlier_path) != earlier['report_sha256']:
            raise ValueError('earlier linked resume report changed')
        _, _, completed = reuse_execution(earlier_path, source, protocol, ancestors | {previous_path})
    for trial in previous['trials']:
        if trial['status'] != 'passed':
            continue
        raw = previous_path.parent / f"trial-{trial['trial']:02d}" / 'samples.csv'
        if trial.get('exit_code') != 0 or trial.get('timed_out') or sha256(raw) != trial['raw_sha256']:
            raise ValueError('previous successful round lacks matching raw data and observed successful exit')
        summary = validate_samples(raw, protocol['seconds_per_state'], protocol['lifecycle_per_trial'],
                                   protocol['soak_seconds'], protocol['soak_only'])
        completed.append(dict(report=str(previous_path), trial=trial['trial'],
                              raw_sha256=trial['raw_sha256'], exit_code=0, summary=summary))
    return binary, recorded, completed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--trials', type=int, default=10)
    parser.add_argument('--seconds', type=float, default=60)
    parser.add_argument('--lifecycle', type=int, default=100)
    parser.add_argument('--soak-seconds', type=float, default=0)
    parser.add_argument('--soak-only', action='store_true')
    parser.add_argument('--smoke', action='store_true')
    parser.add_argument('--resume-from', type=Path,
                        help='reuse an exact previously built binary and revalidate completed rounds in a separate new output')
    args = parser.parse_args()
    if platform.system() != 'Linux':
        parser.error('the real PTY and procfs resource protocol currently requires Linux')
    if not 1 <= args.trials <= 100 or not 0 < args.seconds <= 3600 or not 0 <= args.lifecycle <= 10000:
        parser.error('invalid trials, state duration or lifecycle count')
    if not 0 <= args.soak_seconds <= 86400 or (args.soak_only and not args.soak_seconds):
        parser.error('invalid soak duration')
    if args.soak_only:
        args.lifecycle = 0
    if args.smoke:
        args.seconds = .05
        args.lifecycle = 0 if args.soak_only else 3
    args.source = args.source.resolve()
    args.output = args.output.resolve()
    if args.source == args.output or args.source in args.output.parents:
        parser.error('output must be outside measured source')
    args.output.mkdir(parents=True, exist_ok=False)
    report = dict(schema='jterm-runtime-resource-experiment/1', experiment_id='E08', status='running',
                  scope='real Linux PTY Session runtime and explicitly separate frame-loan component',
                  renderer_scope='unavailable; no windows, shape, paint or presentation in this probe',
                  clock_scope='same probe process Rust Instant durations',
                  resource_scope=dict(probe='single-process RSS/PSS, thread census and FD census',
                                      fixtures='separate sum of exact live fixture PID RSS/PSS',
                                      fd_census='includes the transient proc directory descriptor',
                                      wakes='WakeSink callbacks; excludes probe polling and uninstrumented worker poll wakes',
                                      frame_pressure='per-session local mailbox budget from actual PTY frames; global loans accounted separately'),
                  protocol=dict(trials=args.trials, seconds_per_state=args.seconds,
                                lifecycle_per_trial=args.lifecycle, soak_seconds=args.soak_seconds,
                                soak_only=args.soak_only, requested_sessions=[1, 4, 16, 64], capacity=32),
                  smoke=args.smoke,
                  acceptance_run=not args.smoke and (
                      args.soak_seconds >= 1800 if args.soak_only else
                      args.trials >= 10 and args.seconds >= 60 and args.lifecycle >= 100),
                  harness_sha256=sha256(Path(__file__)), helper_sha256=sha256(Path(__file__).with_name('engine-experiments.py')),
                  environment=dict(kernel=platform.release(), machine=platform.machine(),
                                   boot_id=Path('/proc/sys/kernel/random/boot_id').read_text().strip(),
                                   rustc=HELPERS['command'](['rustc', '-vV'], args.source),
                                   cargo=HELPERS['command'](['cargo', '-V'], args.source)),
                  trials=[])
    path = args.output / 'report.json'

    def save():
        temporary = path.with_suffix('.tmp')
        temporary.write_text(json.dumps(report, indent=2) + '\n')
        temporary.replace(path)

    save()
    try:
        before = HELPERS['source_identity'](args.source)
        manifest = args.source / 'crates/jterm_runtime/Cargo.toml'
        if args.resume_from:
            previous_path = args.resume_from.resolve()
            binary, recorded, completed = reuse_execution(previous_path, args.source, report['protocol'])
            report['source'] = dict(recorded)
            report['resumed_from'] = dict(report=str(previous_path), report_sha256=sha256(previous_path),
                                          completed_rounds=completed,
                                          unverified_rounds_excluded=True, binary_reused=True)
            if not args.smoke and not args.soak_only:
                report['acceptance_run'] = (len(completed) + args.trials >= 10
                                             and args.seconds >= 60 and args.lifecycle >= 100)
        else:
            build = ['cargo', 'build', '--locked', '--release', '--manifest-path', str(manifest),
                     '--features', 'linux-pty', '--example', 'session_resource_baseline',
                     '--message-format=json', '--target-dir', str(args.output / 'target')]
            with (args.output / 'build.jsonl').open('xb') as output, (args.output / 'build.stderr').open('xb') as errors:
                subprocess.run(build, cwd=args.source, stdout=output, stderr=errors, check=True)
            if before != HELPERS['source_identity'](args.source):
                raise ValueError('source changed during build')
            artifacts = [record['executable'] for line in (args.output / 'build.jsonl').read_text().splitlines()
                         if (record := json.loads(line)).get('reason') == 'compiler-artifact'
                         and record['target']['name'] == 'session_resource_baseline' and record.get('executable')]
            if len(artifacts) != 1:
                raise ValueError('Cargo did not identify one exact runtime probe executable')
            binary = Path(artifacts[0])
            report['source'] = dict(**before, runtime_manifest_sha256=sha256(manifest),
                                runtime_lock_sha256=sha256(manifest.with_name('Cargo.lock')),
                                example_sha256=sha256(args.source / 'crates/jterm_runtime/examples/session_resource_baseline.rs'),
                                binary_sha256=sha256(binary), binary=str(binary), build_command=build,
                                binary_source_verified=True)
        save()
        for trial in range(args.trials):
            directory = args.output / f'trial-{trial:02d}'
            directory.mkdir()
            entry = dict(trial=trial, status='running', load_before=list(os.getloadavg()))
            report['trials'].append(entry)
            save()
            arguments = ['--seconds', str(args.seconds), '--lifecycle', str(args.lifecycle),
                         '--soak-seconds', str(args.soak_seconds)]
            if args.soak_only:
                arguments.append('--soak-only')
            timeout = (0 if args.soak_only else args.seconds * 8) + args.soak_seconds + 300 + args.lifecycle * .2
            entry.update(HELPERS['run_trial'](binary, arguments, directory, timeout))
            entry['resource_scope'] = 'wait4 benchmark child, including reaped fixture descendants where Linux accounts them; per-sample process scopes are separate'
            entry['load_after'] = list(os.getloadavg())
            if HELPERS['source_identity'](args.source) != before or sha256(binary) != report['source']['binary_sha256']:
                raise ValueError('source or executable changed during resource trial')
            if entry['exit_code'] or entry['timed_out']:
                entry['status'] = 'failed'
            else:
                try:
                    entry['summary'] = validate_samples(directory / 'samples.csv', args.seconds,
                                                        args.lifecycle, args.soak_seconds, args.soak_only)
                    entry['status'] = 'passed'
                except (ValueError, KeyError) as error:
                    entry.update(status='failed', error=str(error))
            save()
        report['status'] = 'passed' if all(entry['status'] == 'passed' for entry in report['trials']) else 'failed'
        report['completed_rounds'] = len(report.get('resumed_from', {}).get('completed_rounds', [])) + sum(
            entry['status'] == 'passed' for entry in report['trials'])
    except (Exception, KeyboardInterrupt) as error:
        reason = f'{type(error).__name__}: {error}'
        report.update(status='failed', error=reason)
        for entry in report['trials']:
            if entry['status'] == 'running':
                entry.update(status='failed', error=reason)
    finally:
        save()
    print(path)
    return int(report['status'] != 'passed')


if __name__ == '__main__':
    sys.exit(main())
