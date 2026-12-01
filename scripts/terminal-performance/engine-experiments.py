#!/usr/bin/env python3
"""Build and repeat source-identified engine component experiments on Linux."""

import argparse
import csv
import hashlib
import itertools
import json
import math
import os
from pathlib import Path
import platform
import signal
import statistics
import subprocess
import sys
import time


EXPERIMENTS = {
    'E01': ('parser_baseline', ('corpus', 'profile', 'mode', 'chunk', 'bytes'),
            ('nanoseconds',), ('events', 'rejections', 'allocations', 'allocated_bytes',
                              'peak_live_bytes', 'carry_peak_bytes', 'live_bytes_after_replay')),
    'E06': ('frame_publication_baseline', ('rows', 'cols', 'scenario'),
            ('feed_ns', 'capture_ns', 'delta_ns'),
            ('changed_rows', 'shared_rows', 'retained_delivery_bytes', 'full_frame')),
    'E05': ('history_operation_baseline', ('input_lines', 'corpus', 'operation'),
            ('nanoseconds', 'thread_cpu_ns'),
            ('steps', 'matches', 'retained_rows', 'retained_bytes', 'history_budget_bytes',
             'extent_start', 'extent_end', 'page_bytes', 'process_history_current_bytes',
             'process_history_peak_bytes', 'max_search_slice_cpu_ns', 'input_bytes',
             'setup_wall_ns', 'setup_cpu_ns')),
    'E07': ('unicode_operation_baseline', ('corpus', 'operation', 'rows', 'cols'),
            ('nanoseconds', 'thread_cpu_ns'),
            ('input_bytes', 'expected_copy_bytes', 'retained_history_bytes')),
}

HISTORY_OPERATIONS = ['cold_projection', 'hot_projection', 'resize_and_anchor',
                      'search_present', 'search_absent', 'cancel_and_replace',
                      'exact_soft_wrap_copy', 'search_slice', 'anchor_mapping']
UNICODE_CORPORA = ['ascii_code', 'chinese', 'combining', 'emoji_variants', 'zwj', 'flags', 'mixed_styles']
UNICODE_OPERATIONS = ['feed_cold', 'frame_capture', 'frame_reuse', 'copy_exact', 'feed_warm']


def sha256(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(block)
    return digest.hexdigest()


def command(args, cwd=None):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def source_identity(source):
    """Hash tracked and unignored source bytes, including working-tree edits."""
    root = Path(command(['git', 'rev-parse', '--show-toplevel'], source))
    paths = subprocess.check_output(
        ['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard'], cwd=root)
    digest = hashlib.sha256()
    for name in sorted(set(paths.split(b'\0')) - {b''}):
        path = root / os.fsdecode(name)
        digest.update(name + b'\0')
        if path.is_symlink():
            digest.update(b'link\0' + os.fsencode(os.readlink(path)))
        elif path.is_file():
            digest.update(b'file\0' + bytes.fromhex(sha256(path)))
        else:
            digest.update(b'missing\0')
        digest.update(b'\0')
    status = command(['git', 'status', '--porcelain=v1', '--untracked-files=all'], root)
    manifest = root / 'crates/jterm_engine/Cargo.toml'
    if not manifest.is_file():
        raise ValueError(f'{root} has no standalone engine manifest')
    return dict(root=str(root), commit=command(['git', 'rev-parse', 'HEAD'], root),
                worktree_clean=not status, status=status, source_tree_sha256=digest.hexdigest(),
                manifest_sha256=sha256(manifest),
                lock_sha256=sha256(manifest.with_name('Cargo.lock')))


def summarize(values):
    ordered = sorted(values)
    if not ordered:
        raise ValueError('empty metric group')
    return dict(count=len(values), p50=statistics.median(ordered),
                p95=ordered[math.ceil(len(ordered) * .95) - 1],
                p99=ordered[math.ceil(len(ordered) * .99) - 1],
                minimum=ordered[0], maximum=ordered[-1])


def read_samples(path, experiment, *, smoke=None, instrumented=False):
    _, dimensions, timings, counters = EXPERIMENTS[experiment]
    groups = {}
    with path.open(newline='') as stream:
        reader = csv.DictReader(stream)
        required = set(dimensions + timings + ('sample',))
        if experiment == 'E01':
            required.add('rejections')
        if not required.issubset(reader.fieldnames or []):
            raise ValueError(f'CSV is missing columns {sorted(required - set(reader.fieldnames or []))}')
        for row in reader:
            if None in row or any(value is None for value in row.values()):
                raise ValueError('malformed CSV row')
            key = tuple(row[name] for name in dimensions)
            group = groups.setdefault(key, dict(samples=set(), metrics={}, counters={}))
            sample = int(row['sample'])
            if sample < 0 or sample in group['samples']:
                raise ValueError('negative or duplicate sample ID')
            group['samples'].add(sample)
            for name in timings:
                value = int(row[name])
                if value < 0:
                    raise ValueError(f'negative {name}')
                group['metrics'].setdefault(name, []).append(value)
            for name in counters:
                if name in row:
                    group['counters'].setdefault(name, []).append(int(row[name]))
            if experiment == 'E01' and int(row['rejections']) != 0:
                raise ValueError('valid parser corpus was rejected')
    if not groups:
        raise ValueError('benchmark produced no samples')
    if smoke is not None:
        def expected_samples(key):
            if experiment == 'E01':
                return 1 if smoke else 7
            if experiment == 'E06':
                return 4 if smoke else 400
            if experiment == 'E07':
                return 2 if smoke else 100
            return (1 if smoke else 10) * (2 if key[2] == 'exact_soft_wrap_copy' else 1)

        if any(group['samples'] != set(range(expected_samples(key))) for key, group in groups.items()):
            raise ValueError('benchmark sample coverage is incomplete')
        if experiment == 'E01':
            modes = ['bounded-instrumented'] if instrumented else ['bounded', 'legacy']
            expected = set(itertools.product(
                ['ascii', 'csi_utf8', 'short_osc', 'dcs_query'], ['ember', 'frost'], modes, ['1', '4096']))
            observed = {key[:4] for key in groups}
        elif experiment == 'E06':
            expected = {tuple(map(str, (rows, cols, scenario)))
                        for rows, cols in [(40, 120), (128, 256)]
                        for scenario in ['query_only', 'cursor_only', 'single_row', 'full_scroll',
                                         'region_scroll', 'palette', 'hyperlink', 'grapheme', 'alternate']}
            observed = set(groups)
        elif experiment == 'E05':
            volumes = ['100', '1000', '10000'] if smoke else ['10000', '100000', '1000000']
            expected = set(itertools.product(volumes, ['mixed_public'], HISTORY_OPERATIONS))
            observed = set(groups)
        else:
            expected = set(itertools.product(UNICODE_CORPORA, UNICODE_OPERATIONS, ['40'], ['120']))
            observed = set(groups)
        if observed != expected or len(groups) != len(expected):
            raise ValueError('benchmark workload coverage differs from the protocol')
    return [dict(dimensions=dict(zip(dimensions, key)),
                 metrics={name: summarize(values) for name, values in group['metrics'].items()},
                 counters={name: summarize(values) for name, values in group['counters'].items()})
            for key, group in sorted(groups.items())]


def run_trial(binary, arguments, directory, timeout):
    """wait4 gives this exact child CPU/RSS, outside build and other trials."""
    start = time.monotonic_ns()
    with (directory / 'samples.csv').open('xb') as output, (directory / 'stderr.log').open('xb') as errors:
        process = subprocess.Popen([str(binary), *arguments], stdout=output, stderr=errors,
                                   start_new_session=True)
        timed_out = False
        try:
            while True:
                pid, status, usage = os.wait4(process.pid, os.WNOHANG)
                if pid:
                    break
                if time.monotonic_ns() - start > timeout * 1_000_000_000:
                    timed_out = True
                    os.killpg(process.pid, signal.SIGKILL)
                    _, status, usage = os.wait4(process.pid, 0)
                    break
                time.sleep(.01)
        except BaseException:
            os.killpg(process.pid, signal.SIGKILL)
            os.wait4(process.pid, 0)
            process.returncode = -signal.SIGKILL
            raise
        process.returncode = os.waitstatus_to_exitcode(status)
    return dict(exit_code=process.returncode, timed_out=timed_out,
                wall_ns=time.monotonic_ns() - start,
                child_user_cpu_ns=round(usage.ru_utime * 1e9),
                child_system_cpu_ns=round(usage.ru_stime * 1e9),
                child_max_rss_bytes=usage.ru_maxrss * 1024,
                resource_scope='wait4 exact benchmark child on Linux; no child subprocesses launched by these examples',
                raw_sha256=sha256(directory / 'samples.csv'))


def build(source, example, directory):
    target = directory / 'target'
    args = ['cargo', 'build', '--locked', '--release', '--manifest-path',
            str(source / 'crates/jterm_engine/Cargo.toml'), '--example', example,
            '--message-format=json', '--target-dir', str(target)]
    with (directory / 'build.jsonl').open('xb') as output, (directory / 'build.stderr').open('xb') as errors:
        subprocess.run(args, cwd=source, stdout=output, stderr=errors, check=True)
    artifacts = []
    for line in (directory / 'build.jsonl').read_text().splitlines():
        record = json.loads(line)
        if record.get('reason') == 'compiler-artifact' and record['target']['name'] == example:
            if record.get('executable'):
                artifacts.append(Path(record['executable']))
    if len(artifacts) != 1:
        raise ValueError('Cargo did not identify exactly one benchmark executable')
    return artifacts[0], args


def compare_trials(trials, labels):
    """Compare trial statistics, preserving process trials as sampling units."""
    grouped = {}
    for trial in trials:
        if trial['status'] != 'passed':
            continue
        for group in trial['groups']:
            key = json.dumps(group['dimensions'], sort_keys=True)
            entry = grouped.setdefault(key, dict(dimensions=group['dimensions'], sources={}))
            source = entry['sources'].setdefault(trial['source'], {})
            for metric, stats in group['metrics'].items():
                for statistic in ('p50', 'p95', 'p99'):
                    source.setdefault(f'{metric}.{statistic}', []).append(stats[statistic])
    results = []
    for _, group in sorted(grouped.items()):
        group['sources'] = {label: {name: summarize(values) for name, values in metrics.items()}
                            for label, metrics in group['sources'].items()}
        if len(labels) == 2 and all(label in group['sources'] for label in labels):
            baseline, candidate = [group['sources'][label] for label in labels]
            group['candidate_over_baseline'] = {
                name: candidate[name]['p50'] / baseline[name]['p50'] if baseline[name]['p50'] else None
                for name in baseline.keys() & candidate.keys()}
        results.append(group)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source', action='append', required=True, metavar='LABEL=REPO',
                        help='one source or a matched baseline then candidate pair')
    parser.add_argument('--experiment', choices=EXPERIMENTS, required=True)
    parser.add_argument('--output', type=Path, required=True, help='new evidence directory')
    parser.add_argument('--trials', type=int, default=10)
    parser.add_argument('--timeout', type=float, default=300)
    parser.add_argument('--smoke', action='store_true', help='reduced diagnostic run, excluded from acceptance')
    parser.add_argument('--instrumented', action='store_true',
                        help='E01 allocation and carry probe with separately scoped timings')
    args = parser.parse_args()
    if platform.system() != 'Linux':
        parser.error('exact wait4 RSS units and environment capture currently require Linux')
    if not 1 <= args.trials <= 100 or not 0 < args.timeout <= 3600:
        parser.error('trials must be 1..100 and timeout must be (0,3600] seconds')
    sources = {}
    for source in args.source:
        label, separator, path = source.partition('=')
        if not separator or not label or not label.replace('-', '').replace('_', '').isalnum() or label in sources:
            parser.error('sources require unique alphanumeric LABEL=REPO values')
        sources[label] = Path(path).resolve()
    if len(sources) > 2:
        parser.error('supply one source or a baseline/candidate pair')
    if args.instrumented and args.experiment != 'E01':
        parser.error('--instrumented is available only for E01')
    args.output = args.output.resolve()
    for source in sources.values():
        if args.output == source or source in args.output.parents:
            parser.error('--output must be outside measured source trees')
    args.output.mkdir(parents=True, exist_ok=False)
    report = dict(schema='jterm-engine-experiments/1', experiment_id=args.experiment,
                  status='running', claim_scope='engine_component_timing_and_child_resources',
                  clock_scope='same-process Rust Instant intervals per benchmark child',
                  smoke=args.smoke, acceptance_run=not args.smoke and args.trials >= 10,
                  instrumented=args.instrumented,
                  harness_sha256=sha256(Path(__file__)), sources={}, trials=[],
                  environment=dict(kernel=platform.release(), machine=platform.machine(),
                                   boot_id=Path('/proc/sys/kernel/random/boot_id').read_text().strip(),
                                   cpuinfo=Path('/proc/cpuinfo').read_text(),
                                   rustc=command(['rustc', '-vV']), cargo=command(['cargo', '-V']),
                                   python=platform.python_version()),
                  targets=dict(status='proposed', automatic_performance_gate=False))
    path = args.output / 'report.json'

    def save():
        temporary = path.with_suffix('.tmp')
        temporary.write_text(json.dumps(report, indent=2) + '\n')
        temporary.replace(path)

    save()
    try:
        example = EXPERIMENTS[args.experiment][0]
        if args.instrumented:
            example = 'parser_allocation_baseline'
        binaries = {}
        for label, source in sources.items():
            directory = args.output / label
            directory.mkdir()
            before = source_identity(source)
            binary, build_command = build(source, example, directory)
            after = source_identity(source)
            if before != after:
                raise ValueError(f'{label} source changed during build')
            binaries[label] = binary
            report['sources'][label] = dict(
                **before, binary_sha256=sha256(binary), build_command=build_command,
                benchmark_sha256=sha256(source / f'crates/jterm_engine/examples/{example}.rs'),
                benchmark_support_sha256={
                    'operation_clock.rs': sha256(source / 'crates/jterm_engine/examples/support/operation_clock.rs')
                } if args.experiment in ('E05', 'E07') else {},
                toolchain=dict(rustc=command(['rustc', '-vV'], source),
                               cargo=command(['cargo', '-V'], source)),
                build_environment={key: os.environ[key] for key in (
                    'RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'RUSTUP_TOOLCHAIN',
                    'CARGO_BUILD_TARGET', 'CARGO_PROFILE_RELEASE_OPT_LEVEL',
                    'CARGO_PROFILE_RELEASE_LTO', 'CARGO_PROFILE_RELEASE_CODEGEN_UNITS',
                    'CARGO_PROFILE_RELEASE_DEBUG', 'RUSTC_WRAPPER',
                    'RUSTC_WORKSPACE_WRAPPER', 'CC', 'AR') if key in os.environ},
                binary_source_verified=True)
            save()
        report['matched_benchmark_harness'] = len({json.dumps(
            [source['benchmark_sha256'], source['benchmark_support_sha256']], sort_keys=True)
            for source in report['sources'].values()}) == 1
        report['matched_toolchain_and_build_environment'] = len({json.dumps(
            [source['toolchain'], source['build_environment']], sort_keys=True)
            for source in report['sources'].values()}) == 1
        report['comparison_eligible'] = (report['matched_benchmark_harness']
                                         and report['matched_toolchain_and_build_environment'])
        for trial in range(args.trials):
            order = list(sources) if trial % 2 == 0 else list(reversed(sources))
            for label in order:
                directory = args.output / label / f'trial-{trial:02d}'
                directory.mkdir()
                entry = dict(source=label, trial=trial, order_in_trial=order.index(label),
                             load_before=list(os.getloadavg()), status='running')
                report['trials'].append(entry)
                save()
                if source_identity(sources[label])['source_tree_sha256'] != report['sources'][label]['source_tree_sha256']:
                    raise ValueError(f'{label} source changed after build')
                if sha256(binaries[label]) != report['sources'][label]['binary_sha256']:
                    raise ValueError(f'{label} binary changed after build')
                entry.update(run_trial(binaries[label], ['--smoke'] if args.smoke else [], directory, args.timeout))
                entry['load_after'] = list(os.getloadavg())
                if source_identity(sources[label])['source_tree_sha256'] != report['sources'][label]['source_tree_sha256']:
                    raise ValueError(f'{label} source changed during trial')
                if sha256(binaries[label]) != report['sources'][label]['binary_sha256']:
                    raise ValueError(f'{label} binary changed during trial')
                if entry['exit_code'] != 0 or entry['timed_out']:
                    entry['status'] = 'failed'
                else:
                    try:
                        entry['groups'] = read_samples(directory / 'samples.csv', args.experiment,
                                                      smoke=args.smoke, instrumented=args.instrumented)
                        entry['status'] = 'passed'
                    except (ValueError, KeyError) as error:
                        entry.update(status='failed', error=str(error))
                save()
        report['comparison'] = compare_trials(report['trials'], list(sources)) if report['comparison_eligible'] else []
        report['status'] = 'passed' if all(trial['status'] == 'passed' for trial in report['trials']) else 'failed'
    except (Exception, KeyboardInterrupt) as error:
        reason = f'{type(error).__name__}: {error}'
        report.update(status='failed', error=reason)
        for trial in report['trials']:
            if trial['status'] == 'running':
                trial.update(status='failed', error=reason)
    finally:
        save()
    print(path)
    return int(report['status'] != 'passed')


if __name__ == '__main__':
    sys.exit(main())
