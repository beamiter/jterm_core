#!/usr/bin/env python3
"""Paired history-page operation CPU times on the same captured row tail."""
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys

payload, baseline, candidate, output = (Path(arg) for arg in sys.argv[1:5])
binaries = {'baseline': baseline, 'candidate': candidate}
samples = {name: [] for name in binaries}
for trial in range(16):
    order = list(binaries)
    if trial % 2:
        order.reverse()
    for name in order:
        fields = subprocess.check_output([binaries[name], payload], text=True).split()
        samples[name].append([int(value) for value in fields])
assert len({entry[2] for values in samples.values() for entry in values}) == 1
report = {'cpu': sorted(os.sched_getaffinity(0)), 'trials': 16, 'pages_per_sample': 400,
          'binary_sha256': {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in binaries.items()},
          'samples': samples,
          'sample_fields': ['raw_page_cpu_ns', 'viewport_cpu_ns', 'layout_rows', 'retained_bytes']}
report['paired_throughput_ratio'] = {
    operation: statistics.median(old[index] / new[index]
                               for old, new in zip(samples['baseline'], samples['candidate']))
    for index, operation in enumerate(('raw_copy_page', 'projected_viewport_rows'))}
output.write_text(json.dumps(report, indent=2) + '\n')
print(report['paired_throughput_ratio'])
