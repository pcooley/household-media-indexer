#!/usr/bin/env python3
"""Run a fresh, read-only offline archive import with timestamped evidence."""
import argparse
import hashlib
import json
import pathlib
import plistlib
import resource
import subprocess
import time


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--expected-volume-uuid', default='A33ED2C9-5900-4ABF-A478-DE147F00BBC4')
    p.add_argument('--binary', type=pathlib.Path, required=True)
    p.add_argument('--source', type=pathlib.Path, required=True)
    p.add_argument('--destination', type=pathlib.Path, required=True)
    p.add_argument('--evidence', type=pathlib.Path, required=True)
    p.add_argument('--source-storage-profile', choices=['ssd', 'hdd'])
    p.add_argument('--destination-storage-profile', choices=['ssd', 'hdd'])
    p.add_argument('--copy-workers', type=int)
    p.add_argument('--performance', choices=['balanced', 'maximize'], default='maximize')
    args = p.parse_args()
    binary, source = args.binary.resolve(strict=True), args.source.resolve(strict=True)
    destination, evidence = args.destination.absolute(), args.evidence.absolute()
    if destination.exists() or evidence.exists():
        p.error('destination and evidence must both be new directories')
    if source == destination or source in destination.parents or source in evidence.parents:
        p.error('benchmark outputs must be outside the source')
    mount = pathlib.Path('/Volumes/Backup')
    if not mount.is_mount() or mount / 'FamilyArchive-Bench' not in destination.parents:
        p.error('destination must be inside the mounted authorized benchmark root')
    power = subprocess.run(['/usr/bin/pmset', '-g', 'batt'], capture_output=True, text=True, check=True).stdout
    if args.performance == 'maximize' and "Now drawing from 'AC Power'" not in power:
        p.error('maximum-performance benchmark requires AC power')
    device = subprocess.run(['/usr/sbin/diskutil', 'info', '-plist', str(mount)], capture_output=True, check=True).stdout
    if plistlib.loads(device).get('VolumeUUID') != args.expected_volume_uuid:
        p.error('mounted volume identity differs from the authorized benchmark SSD')
    evidence.mkdir(parents=True)
    destination.mkdir(parents=True)
    (evidence / 'device.plist').write_bytes(device)
    (evidence / 'power-start.txt').write_text(power)
    state = evidence / 'state'
    base = [str(binary), '--state', str(state)]
    with (evidence / 'init.log').open('w') as log:
        subprocess.run(base + ['init', '--destination', str(destination)], stdout=log, stderr=subprocess.STDOUT, check=True)
    cmd = base + ['import', '--source', str(source), '--destination', str(destination), '--read-only', '--offline', '--storage-profile', 'ssd', '--performance', args.performance]
    for flag, value in [('--source-storage-profile', args.source_storage_profile), ('--destination-storage-profile', args.destination_storage_profile), ('--copy-workers', args.copy_workers)]:
        if value is not None:
            cmd += [flag, str(value)]
    (evidence / 'command.json').write_text(json.dumps(cmd, indent=2))
    start = time.monotonic()
    with (evidence / 'import.log').open('w', buffering=1) as log, (evidence / 'timeline.jsonl').open('w', buffering=1) as timeline:
        child = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
        (evidence / 'pid').write_text(str(child.pid))
        for line in child.stdout:
            log.write(line)
            timeline.write(json.dumps({'elapsed_seconds': time.monotonic()-start, 'line': line.rstrip()})+'\n')
        code = child.wait()
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    summary = {'exit_code': code, 'elapsed_seconds': time.monotonic()-start, 'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(), 'child_user_seconds': usage.ru_utime, 'child_system_seconds': usage.ru_stime, 'child_maxrss_platform_units': usage.ru_maxrss, 'source': str(source), 'destination': str(destination)}
    (evidence / 'result.json').write_text(json.dumps(summary, indent=2))
    print(json.dumps(summary, indent=2))
    raise SystemExit(code)


if __name__ == '__main__':
    main()
