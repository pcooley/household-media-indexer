#!/usr/bin/env python3
"""Interrupt only a newly spawned benchmark import, resume it, then verify its data."""
import argparse
import hashlib
import json
import pathlib
import plistlib
import signal
import sqlite3
import subprocess
import sys
import time


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--binary', type=pathlib.Path, required=True)
    p.add_argument('--source', type=pathlib.Path, required=True)
    p.add_argument('--destination', type=pathlib.Path, required=True)
    p.add_argument('--evidence', type=pathlib.Path, required=True)
    p.add_argument('--hard-kill', action='store_true')
    a = p.parse_args()
    root = pathlib.Path('/Volumes/Backup')
    destination, evidence = a.destination.absolute(), a.evidence.absolute()
    if not root.is_mount() or root / 'FamilyArchive-Bench' not in destination.parents:
        p.error('use the mounted authorized benchmark root')
    info = subprocess.run(['/usr/sbin/diskutil', 'info', '-plist', str(root)], capture_output=True, check=True)
    if plistlib.loads(info.stdout).get('VolumeUUID') != 'A33ED2C9-5900-4ABF-A478-DE147F00BBC4':
        p.error('wrong benchmark volume')
    if destination.exists() or evidence.exists():
        p.error('use fresh evidence and destination directories')
    binary, source = a.binary.resolve(strict=True), a.source.resolve(strict=True)
    if source in destination.parents or source in evidence.parents:
        p.error('outputs must be outside source')
    evidence.mkdir(parents=True)
    destination.mkdir(parents=True)
    state = evidence / 'state'
    base = [str(binary), '--state', str(state)]
    with (evidence / 'init.log').open('w') as log:
        subprocess.run(base + ['init', '--destination', str(destination)], stdout=log, stderr=subprocess.STDOUT, check=True)
    command = base + ['import', '--source', str(source), '--destination', str(destination), '--read-only', '--offline', '--copy-workers', '2']
    started = time.monotonic()
    with (evidence / 'interrupted.log').open('w') as log:
        child = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        interrupted_count = 0
        deadline = time.monotonic() + 300
        try:
            while child.poll() is None and time.monotonic() < deadline:
                jobs = list((state / 'jobs').glob('*.sqlite'))
                if jobs:
                    try:
                        with sqlite3.connect(jobs[0].as_uri() + '?mode=ro', uri=True, timeout=0.1) as db:
                            interrupted_count = db.execute("SELECT COUNT(*) FROM entries WHERE json_extract(data,'$.archived')=1").fetchone()[0]
                    except sqlite3.Error:
                        pass
                if interrupted_count >= 25:
                    child.send_signal(signal.SIGKILL if a.hard_kill else signal.SIGINT)
                    break
                time.sleep(0.1)
            else:
                raise RuntimeError('did not reach the intended interruption point')
            interrupted_exit = child.wait(timeout=60)
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=30)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
    if interrupted_exit == 0:
        raise RuntimeError('expected an interrupted invocation')
    job = next((state / 'jobs').glob('*.sqlite'))
    with (evidence / 'resume.log').open('w') as log:
        resumed = subprocess.run(base + ['resume', '--batch', job.stem, '--copy-workers', '2'], stdout=log, stderr=subprocess.STDOUT)
    result = {'exit_code': resumed.returncode, 'elapsed_seconds': time.monotonic()-started, 'source': str(source), 'destination': str(destination), 'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest()}
    (evidence / 'result.json').write_text(json.dumps(result, indent=2))
    with sqlite3.connect(job.as_uri() + '?mode=ro', uri=True) as db:
        invocations = [json.loads(row[0]) for row in db.execute('SELECT data FROM invocations')]
    expected_status = 'uncleanly interrupted' if a.hard_kill else 'interrupted'
    if not any(r['status'] == expected_status for r in invocations):
        raise RuntimeError('interruption status was not retained: '+expected_status)
    (evidence / 'interruption.json').write_text(json.dumps({'hard_kill': a.hard_kill, 'interrupted_exit': interrupted_exit, 'committed_observations_at_interrupt': interrupted_count, 'invocations': invocations, 'remaining_partial_files': [str(p.relative_to(destination)) for p in destination.rglob('*.partial')]}, indent=2))
    if resumed.returncode:
        raise SystemExit(resumed.returncode)
    subprocess.run([sys.executable, 'scripts/verify_transfer_benchmark.py', '--evidence', str(evidence), '--check-originals'], check=True)


if __name__ == '__main__':
    main()
