#!/usr/bin/env python3
"""Isolated real-photo I/O experiment; excludes catalog/metadata work and is not an import benchmark."""
import argparse
import errno
import fcntl
import hashlib
import json
import os
import pathlib
import plistlib
import subprocess
import shutil
import time


def sync(file):
    try:
        fcntl.fcntl(file.fileno(), 51)  # macOS F_FULLFSYNC, matching durable-file intent
    except OSError as err:
        if err.errno not in (errno.EINVAL, errno.ENOTSUP, errno.ENOTTY):
            raise
        os.fsync(file.fileno())


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--expected-volume-uuid', default='A33ED2C9-5900-4ABF-A478-DE147F00BBC4')
    p.add_argument('--manifest', type=pathlib.Path, required=True)
    p.add_argument('--destination', type=pathlib.Path, required=True)
    p.add_argument('--report', type=pathlib.Path, required=True)
    a = p.parse_args()
    mount = pathlib.Path('/Volumes/Backup')
    destination = a.destination.absolute()
    if not mount.is_mount() or mount / 'FamilyArchive-Bench' not in destination.parents:
        p.error('use the mounted authorized benchmark root')
    device = subprocess.run(['/usr/sbin/diskutil', 'info', '-plist', str(mount)], capture_output=True, check=True).stdout
    if plistlib.loads(device).get('VolumeUUID') != a.expected_volume_uuid:
        p.error('mounted volume identity differs from the authorized benchmark SSD')
    power = subprocess.run(['/usr/bin/pmset', '-g', 'batt'], capture_output=True, text=True, check=True).stdout
    if "Now drawing from 'AC Power'" not in power:
        p.error('scheduling comparison requires AC power')
    if destination.exists() or a.report.exists():
        p.error('destination and report must be new')
    manifest = json.loads(a.manifest.read_text())
    source = pathlib.Path(manifest['destination'])
    rows = manifest['files'][:500]
    total = sum(r['bytes'] for r in rows)
    if shutil.disk_usage(mount).free < total * 4 + 10 * 1024**3:
        p.error('insufficient free space including reserve')
    destination.mkdir(parents=True)
    results = []
    for sequence, group in enumerate([1, 4, 4, 1], 1):
        run = destination / f'{sequence}-group-{group}'
        run.mkdir()
        start = time.perf_counter()
        for offset in range(0, len(rows), group):
            pending = []
            for i, row in enumerate(rows[offset:offset+group], offset):
                original = source / row['relative']
                temporary = run / f'{i}.partial'
                with original.open('rb') as inp, temporary.open('xb') as out:
                    shutil.copyfileobj(inp, out, length=1024**2)
                    out.flush()
                    sync(out)
                pending.append((temporary, run / f'{i}.verified', row['sha256']))
            for temporary, final, expected in pending:
                with temporary.open('rb') as file:
                    actual = hashlib.file_digest(file, 'sha256').hexdigest()
                if actual != expected:
                    raise RuntimeError('readback mismatch; retain diagnostics')
                os.link(temporary, final)  # APFS atomic no-overwrite publication
                temporary.unlink()
                fd = os.open(run, os.O_RDONLY)
                try:
                    os.fsync(fd)
                finally:
                    os.close(fd)
        seconds = time.perf_counter() - start
        row = {'sequence': sequence, 'group': group, 'files': len(rows), 'bytes': total, 'elapsed_seconds': seconds, 'verified_files': len(rows)}
        results.append(row)
        print(json.dumps(row), flush=True)
    with a.report.open('x') as file:
        json.dump({'scope': 'isolated Python photo copy/sync/readback/publication; excludes metadata/catalog and does not measure crash recovery; buffered readback may hit OS cache', 'group_temporary_bound_bytes': max(sum(r['bytes'] for r in rows[i:i+4]) for i in range(0, len(rows), 4)), 'runs': results}, file, indent=2)


if __name__ == '__main__':
    main()
