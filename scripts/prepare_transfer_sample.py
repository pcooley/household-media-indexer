#!/usr/bin/env python3
"""Create an independent bounded, deterministic benchmark sample; never link originals."""
import argparse
import hashlib
import json
import pathlib
import shutil

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--source', type=pathlib.Path, required=True)
p.add_argument('--destination', type=pathlib.Path, required=True)
p.add_argument('--manifest', type=pathlib.Path, required=True)
p.add_argument('--apply', action='store_true')
a = p.parse_args()
source = a.source.resolve(strict=True)
destination = a.destination.absolute()
if destination.exists() or a.manifest.exists() or source in destination.parents:
    p.error('use new output paths outside source')
rows = []
for f in source.rglob('*'):
    if f.is_file() and not f.is_symlink():
        s = f.stat()
        rel = str(f.relative_to(source))
        rows.append((hashlib.sha256(rel.encode()).hexdigest(), rel, s.st_size, s.st_mtime_ns))
selected, total = [], 0
chosen = set()
for limit, target in [(4 * 1024**2, 1900), (32 * 1024**2, 2000)]:
    for _, rel, size, modified in sorted(rows):
        if rel in chosen or size > limit or total + size > 7 * 1024**3:
            continue
        selected.append({'relative': rel, 'bytes': size, 'modified_ns': modified})
        chosen.add(rel)
        total += size
        if len(selected) == target:
            break
if len(selected) != 2000:
    p.error('could not select 2000 bounded files')
print(json.dumps({'files': len(selected), 'bytes': total, 'apply': a.apply}))
if a.apply:
    destination.parent.mkdir(parents=True, exist_ok=True)
    if shutil.disk_usage(destination.parent).free < total + 10 * 1024**3:
        p.error('insufficient space including 10 GiB reserve')
    destination.mkdir()
    for row in selected:
        src, dst = source / row['relative'], destination / row['relative']
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)
        with src.open('rb') as f:
            original = hashlib.file_digest(f, 'sha256').hexdigest()
        with dst.open('rb') as f:
            copied = hashlib.file_digest(f, 'sha256').hexdigest()
        if original != copied:
            raise RuntimeError('sample copy verification failed: '+row['relative'])
        row['sha256'] = original
    a.manifest.write_text(json.dumps({'source': str(source), 'destination': str(destination), 'files': selected}, indent=2))
