#!/usr/bin/env python3
"""Verify the complete paced E04 series and retain its original sample bytes."""

import argparse
import gzip
import hashlib
import io
import json
from pathlib import Path
import statistics
import tarfile

ARMS = ('baseline', 'candidate')
WORKLOADS = ('ascii', 'sgr', 'unicode')
FRACTIONS = (0.25, 0.5, 0.9, None)
RAW = ('flood.json', 'measurement.json', 'trial.json')


def read(path):
    return json.loads(path.read_bytes())


def sha(data):
    return hashlib.sha256(data).hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def verify_raw(row):
    directory = Path(row['directory'])
    require(set(row['artifact_sha256']) == set(RAW), f'{directory}: incomplete raw evidence')
    raw = {name: (directory / name).read_bytes() for name in RAW}
    require(all(sha(data) == row['artifact_sha256'][name] for name, data in raw.items()),
            f'{directory}: raw sample digest changed')
    return raw


def verify_pair(row, build, job, settings):
    label = row['id']
    raw = verify_raw(row)
    flood, view, trial = (json.loads(raw[name]) for name in RAW)
    executable_sha = build['binaries'][settings['app']]['sha256']
    seconds, expected_samples = settings['seconds'], settings['samples']
    require(trial['status'] == 'passed' and view['status'] == 'ok' and flood['status'] == 'completed',
            f'{label}: incomplete trial')
    require(trial['binary_sha256'] == view['expected_executable_sha256'] == executable_sha
            and trial['source_revision'] == build['source_revision']
            and trial['core_revision'] == build['core_revision'], f'{label}: build identity changed')
    require(trial['workload'] == flood['workload'] == job['workload']
            and trial['bytes_per_second'] == flood['requested_bytes_per_second'] == job['requested_bytes_per_second']
            and trial['duration_seconds'] == seconds and trial['samples_requested'] == expected_samples,
            f'{label}: workload configuration changed')
    require(view['actual_grid'] == [120, 40] and view['display_kind'] == 'xvfb'
            and view['presentation_feedback']['status'] == 'unavailable', f'{label}: display scope changed')
    start, end = flood['started_monotonic_ns'], flood['finished_monotonic_ns']
    require(flood['requested_duration_ns'] == seconds * 1_000_000_000
            and flood['elapsed_ns'] == end - start >= flood['requested_duration_ns']
            and flood['bytes_written'] > 0 and flood['interrupted_record_remaining_bytes'] == 0,
            f'{label}: incomplete paced producer interval')
    elapsed, stages = view['elapsed_ns'], view['stage_timing']
    require(len(elapsed) == len(stages) == expected_samples, f'{label}: missing sample')
    require(trial['flood_input_overlap'] == {'inside_producer_interval': expected_samples,
                                            'outside_producer_interval': 0, 'measured_samples': expected_samples},
            f'{label}: original clock-overlap receipt differs')
    require(all(start <= point['key_injected_ns'] <= point['pixel_seen_ns'] <= end for point in stages),
            f'{label}: a sample escaped the producer interval')
    require(all(latency == point['pixel_seen_ns'] - point['key_injected_ns']
                for latency, point in zip(elapsed, stages)), f'{label}: raw elapsed samples differ')
    ordered = sorted(elapsed)
    quantiles = {'median_ms': statistics.median(ordered) / 1e6}
    for index in (95, 99):
        quantiles[f'p{index}_ms'] = ordered[(index * len(ordered) + 99) // 100 - 1] / 1e6
    require(all(view[key] == value for key, value in quantiles.items()), f'{label}: reported quantiles differ')
    metrics = {**quantiles, 'bytes': flood['bytes_written'], 'elapsed_ns': flood['elapsed_ns'],
               'output_readiness_wait_ns': flood['output_readiness_wait_ns']}
    return raw, metrics


def audit(directory, complete=True):
    plan = read(directory / 'plan.json')
    state = read(directory / 'state.json')
    settings = plan['settings']
    require(tuple(settings['workloads']) == WORKLOADS and tuple(settings['fractions']) + (None,) == FRACTIONS
            and (settings['samples'], settings['seconds'], settings['rounds']) == (1000, 60, 10),
            'the recorded experiment dimensions differ from the formal plan')
    if complete:
        require(state['status'] == 'collection_complete', 'the original controller has not completed cleanly')
    tools = Path(settings['tools'])
    common = {name: (directory / name).read_bytes() for name in ('plan.json', 'state.json', 'settings.json', 'controller.py')}
    common['tools/e04-verify-series.py'] = Path(__file__).read_bytes()
    for name, expected in settings['tool_files_sha256'].items():
        require(Path(name).name == name, f'{name}: expected a flat frozen tool name')
        data = (tools / name).read_bytes()
        require(sha(data) == expected, f'{name}: frozen tool digest changed')
        common[f'tools/{name}'] = data
    require(sha(common['controller.py']) == state['controller_sha256'], 'controller source digest changed')
    builds = {arm: read(Path(settings[arm])) for arm in ARMS}
    for arm in ARMS:
        common[f'inputs/{arm}.json'] = Path(settings[arm]).read_bytes()
    reference_path = directory / 'baseline-reference/matrix.json'
    reference = read(reference_path)
    common['baseline-reference/matrix.json'] = reference_path.read_bytes()
    require(reference['status'] == 'complete', 'baseline-reference matrix is incomplete')
    rates = {}
    for workload in WORKLOADS:
        label = f'00-{workload}-baseline'
        accepted = [row for row in reference['trials'] if row['id'] == label
                    and row['status'] == 'passed' and row['exit_code'] == 0]
        require(len(accepted) == 1, f'{label}: missing or duplicated baseline reference')
        raw, metrics = verify_pair(accepted[0], builds['baseline'],
                                  {'workload': workload, 'requested_bytes_per_second': 0}, settings)
        rates[workload] = metrics['bytes'] * 1e9 / metrics['elapsed_ns']
        require(rates[workload] == plan['reference'][workload]['bytes_per_second'],
                f'{label}: capacity reference differs from the original producer')
        for name, data in raw.items():
            common[f'baseline-reference/{label}/{name}'] = data
    cells = {}
    raw_evidence = {**{name: {} for name in WORKLOADS}, 'inputs': common}
    for job in plan['jobs']:
        outcome = state['jobs'].get(job['id'])
        if not outcome or outcome['status'] != 'completed':
            require(not complete, f"{job['id']}: no observed successful exit")
            continue
        matrix_path = Path(job['output']) / 'matrix.json'
        matrix = read(matrix_path)
        inputs = matrix['inputs']
        require(matrix['status'] == 'complete' and inputs['builds'] == builds,
                f"{job['id']}: matrix identities or completion changed")
        workload, fraction = job['workload'], job['fraction_of_measured_baseline']
        require(workload in WORKLOADS and fraction in FRACTIONS, f"{job['id']}: unknown workload or rate tier")
        expected_rate = int(rates[workload] * fraction) if fraction is not None else 0
        tier = f'p{int(fraction * 100):02d}' if fraction is not None else 'saturation'
        start, count = job['round_offset'], job['rounds']
        require(job['id'] == f'{workload}-{tier}-rounds-{start:02d}-{start + count - 1:02d}',
                f"{job['id']}: unexpected matrix identifier")
        require(inputs['rate'] == job['requested_bytes_per_second'] == expected_rate
                and inputs['cpu_set'] == settings['cpu_set'] and inputs['image'] == settings['image']
                and inputs['font'] == settings['font'], f"{job['id']}: workload, CPU or runtime inputs changed")
        expected_ids = {f'{number:02d}-{workload}-{arm}'
                        for number in range(job['round_offset'], job['round_offset'] + job['rounds']) for arm in ARMS}
        successful = [row for row in matrix['trials'] if row['status'] == 'passed' and row['exit_code'] == 0]
        require(len(successful) == len(expected_ids) and {row['id'] for row in successful} == expected_ids,
                f"{job['id']}: missing, duplicated or unexpected pairing")
        cell = cells.setdefault((workload, fraction), {arm: [] for arm in ARMS})
        entries = raw_evidence[workload]
        entries[f"{job['id']}/matrix.json"] = matrix_path.read_bytes()
        for row in successful:
            arm = row['id'].rsplit('-', 1)[1]
            raw, metrics = verify_pair(row, builds[arm], job, settings)
            cell[arm].append({'id': row['id'], **metrics, 'artifact_sha256': row['artifact_sha256']})
            for name, data in raw.items():
                entries[f"{job['id']}/{row['id']}/{name}"] = data
    if complete:
        require(set(cells) == {(w, rate) for w in WORKLOADS for rate in FRACTIONS}, 'missing workload or rate tier')
        require(all(len(rows) == 10 and len({r['id'] for r in rows}) == 10
                    for cell in cells.values() for rows in cell.values()), 'some paired rounds are missing or duplicated')
    rows = []
    for (workload, fraction), variants in cells.items():
        summary = {arm: {key: statistics.median(row[key] for row in trials)
                         for key in ('median_ms', 'p95_ms', 'p99_ms', 'bytes', 'output_readiness_wait_ns')}
                   for arm, trials in variants.items()}
        rows.append({'workload': workload, 'fraction': fraction, 'per_trial_median': summary, 'trials': variants})
    return {'schema': 'jterm-e04-paced-audit/1', 'status': 'complete' if complete else 'checkpoint',
            'verified_trials': sum(len(r) for c in cells.values() for r in c.values()), 'samples_per_trial': settings['samples'],
            'scope': plan['scope'], 'remaining_protocol_axes': plan['remaining_protocol_axes'],
            'builds': builds, 'baseline_bytes_per_second': rates, 'cells': rows}, raw_evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path, help='directory owned by the original E04 controller')
    parser.add_argument('--output', type=Path, required=True, help='new directory for verified raw archives and the summary')
    args = parser.parse_args()
    report, evidence = audit(args.directory)
    args.output.mkdir(parents=True, exist_ok=False)
    for name, files in evidence.items():
        path = args.output / f'{name}-raw.tar.gz'
        with path.open('wb') as stream, gzip.GzipFile(filename='', fileobj=stream, mode='wb', mtime=0) as compressed, \
             tarfile.open(fileobj=compressed, mode='w') as archive:
            for filename, data in sorted(files.items()):
                member = tarfile.TarInfo(filename)
                member.mode, member.size = 0o644, len(data)
                archive.addfile(member, io.BytesIO(data))
    (args.output / 'summary.json').write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    main()
