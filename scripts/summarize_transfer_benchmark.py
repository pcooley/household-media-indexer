#!/usr/bin/env python3
"""Summarize measured phases; optionally compare two verified benchmark semantics."""
import argparse
import json
import pathlib

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('evidence', type=pathlib.Path, nargs='+')
a = p.parse_args()
phases = ['Scanning', 'Plan / hash', 'Planning / date evidence', 'Planning / associations', 'Finalizing plan', 'Import']
summaries = []
for directory in a.evidence:
    times = {}
    warnings = 0
    power_events = []
    with (directory / 'timeline.jsonl').open() as f:
        for line in f:
            r = json.loads(line)
            text = r['line']
            warnings += text.startswith('Cleanup blocked for ')
            if text.startswith('Power:'):
                power_events.append(r)
            for phase in phases:
                if text.startswith(phase + ' '):
                    row = times.setdefault(phase, {'first_seconds': r['elapsed_seconds']})
                    row['last_seconds'] = r['elapsed_seconds']
                    if text.endswith('Finished'):
                        row['complete'] = True
                        row['elapsed_seconds'] = r['elapsed_seconds'] - row['first_seconds']
    summary = {'evidence': str(directory), 'phases': times, 'metadata_restoration_warnings': warnings, 'power_events': power_events}
    if (directory / 'result.json').exists():
        summary['result'] = json.loads((directory / 'result.json').read_text())
    summaries.append(summary)
print(json.dumps(summaries, indent=2))
if len(a.evidence) == 2 and all((d / 'semantics.json').exists() for d in a.evidence):
    values = [json.loads((d / 'semantics.json').read_text()) for d in a.evidence]
    by_path = [{r['relative']: r for r in rows} for rows in values]
    differing = [path for path in sorted(set(by_path[0]) | set(by_path[1])) if by_path[0].get(path) != by_path[1].get(path)]
    print(json.dumps({'semantic_differences': len(differing), 'first_differences': differing[:10]}, indent=2))
    raise SystemExit(bool(differing))
