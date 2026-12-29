#!/usr/bin/env python3
"""Cleanly remount only the pinned benchmark volume, then independently verify."""
import argparse
import json
import pathlib
import plistlib
import subprocess
import sys

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--evidence', type=pathlib.Path, required=True)
a = p.parse_args()
mount = pathlib.Path('/Volumes/Backup')
uuid = 'A33ED2C9-5900-4ABF-A478-DE147F00BBC4'
result = json.loads((a.evidence / 'result.json').read_text())
if result['exit_code'] or mount / 'FamilyArchive-Bench' not in pathlib.Path(result['destination']).parents:
    p.error('expected a completed authorized benchmark')
verification = json.loads((a.evidence / 'independent-verification.json').read_text())
if verification['failures']:
    p.error('initial independent verification must pass first')

def info(target):
    return plistlib.loads(subprocess.run(
        ['/usr/sbin/diskutil', 'info', '-plist', str(target)],
        capture_output=True, check=True).stdout)

before = info(mount)
if not mount.is_mount() or before.get('VolumeUUID') != uuid:
    p.error('authorized volume is not mounted')
device = before['DeviceIdentifier']
with (a.evidence / 'remount.json').open('x') as log:
    # A busy volume must refuse this; never force-unmount or eject the physical disk.
    unmount = subprocess.run(['/usr/sbin/diskutil', 'unmount', str(mount)], capture_output=True, text=True)
    record = {'before': before, 'unmount_exit': unmount.returncode,
              'unmount_output': unmount.stdout + unmount.stderr}
    if unmount.returncode == 0:
        remount = subprocess.run(['/usr/sbin/diskutil', 'mount', device], capture_output=True, text=True)
        record.update(mount_exit=remount.returncode, mount_output=remount.stdout + remount.stderr)
        if remount.returncode == 0:
            record['after'] = info(mount)
    json.dump(record, log, indent=2)
if record.get('mount_exit') != 0 or record.get('after', {}).get('VolumeUUID') != uuid:
    raise SystemExit('clean remount failed; inspect remount.json; no force operation attempted')
subprocess.run([sys.executable, 'scripts/verify_transfer_benchmark.py',
                '--evidence', str(a.evidence), '--check-originals',
                '--output-prefix', 'post-remount-'], check=True)
