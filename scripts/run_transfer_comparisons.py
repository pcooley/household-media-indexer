#!/usr/bin/env python3
"""Sequential paired runs; no compile or other benchmark is launched concurrently."""
import argparse
import pathlib
import subprocess
import sys

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--root', type=pathlib.Path, required=True)
p.add_argument('--cycle', required=True)
p.add_argument('--baseline', type=pathlib.Path, required=True)
p.add_argument('--candidate', type=pathlib.Path, required=True)
p.add_argument('--baseline-copy-workers', type=int)
p.add_argument('--candidate-copy-workers', type=int)
p.add_argument('--candidate-source-profile', choices=['ssd', 'hdd'])
p.add_argument('--candidate-destination-profile', choices=['ssd', 'hdd'])
a = p.parse_args()
if not a.cycle.replace('-', '').isalnum():
    p.error('cycle must be alphanumeric with optional hyphens')
for sequence, label in enumerate(['baseline', 'candidate', 'candidate', 'baseline'], 1):
    tag = f'{a.cycle}-{sequence}-{label}'
    evidence = a.root / tag
    cmd = [sys.executable, 'scripts/transfer_benchmark.py', '--binary', str(a.baseline if label == 'baseline' else a.candidate), '--source', str(a.root / 'sample-source'), '--destination', '/Volumes/Backup/FamilyArchive-Bench/' + tag, '--evidence', str(evidence)]
    if label == 'baseline' and a.baseline_copy_workers is not None:
        cmd += ['--copy-workers', str(a.baseline_copy_workers)]
    if label == 'candidate':
        for flag, value in [('--copy-workers', a.candidate_copy_workers), ('--source-storage-profile', a.candidate_source_profile), ('--destination-storage-profile', a.candidate_destination_profile)]:
            if value is not None:
                cmd += [flag, str(value)]
    print('Starting '+tag, flush=True)
    subprocess.run(cmd, check=True)
    subprocess.run([sys.executable, 'scripts/verify_transfer_benchmark.py', '--evidence', str(evidence), '--check-originals'], check=True)
    if sequence > 1:
        subprocess.run([sys.executable, 'scripts/summarize_transfer_benchmark.py', str(a.root / f'{a.cycle}-1-baseline'), str(evidence)], stdout=subprocess.DEVNULL, check=True)
