#!/usr/bin/env python3
"""Accept only four complete, verified AC-powered runs and summarize phase measurements."""
import argparse
import hashlib
import json
import pathlib
import re
import statistics

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--root', type=pathlib.Path, required=True)
p.add_argument('--cycle', required=True)
a = p.parse_args()
rows, semantics = [], set()
for sequence, kind in enumerate(['baseline', 'candidate', 'candidate', 'baseline'], 1):
    directory = a.root / f'{a.cycle}-{sequence}-{kind}'
    result = json.loads((directory / 'result.json').read_text())
    verification = json.loads((directory / 'independent-verification.json').read_text())
    if result['exit_code'] or verification['failures']:
        raise RuntimeError('failed run cannot be accepted: '+str(directory))
    log = (directory / 'import.log').read_text()
    power = [line for line in log.splitlines() if line.startswith('Power:')]
    if not power or any(line != 'Power: AC connected' for line in power):
        raise RuntimeError('power changed or was unconfirmed: '+str(directory))
    semantics.add(hashlib.sha256((directory / 'semantics.json').read_bytes()).hexdigest())
    timings = {name: float(seconds) for name, seconds in re.findall(r'Transfer timing: ([\w-]+): \d+ calls, ([\d.]+) cumulative seconds', log)}
    rows.append({'run': directory.name, 'kind': kind, 'elapsed_seconds': result['elapsed_seconds'], 'timings': timings, 'restoration_blocked': verification['metadata_restoration_blocked']})
if len(semantics) != 1:
    raise RuntimeError('semantic records differ')
baseline = statistics.mean(r['elapsed_seconds'] for r in rows if r['kind'] == 'baseline')
candidate = statistics.mean(r['elapsed_seconds'] for r in rows if r['kind'] == 'candidate')
keys = set.intersection(*(set(r['timings']) for r in rows))
phase_means = {key: {kind: statistics.mean(r['timings'][key] for r in rows if r['kind'] == kind) for kind in ['baseline', 'candidate']} for key in sorted(keys)}
summary = {'cycle': a.cycle, 'runs': rows, 'baseline_mean_seconds': baseline, 'candidate_mean_seconds': candidate, 'elapsed_reduction_percent': 100*(1-candidate/baseline), 'throughput_ratio': baseline/candidate, 'phase_mean_cumulative_seconds': phase_means, 'all_checks_passed': True}
with (a.root / (a.cycle+'-evaluation.json')).open('x') as f:
    json.dump(summary, f, indent=2)
print(json.dumps(summary, indent=2))
