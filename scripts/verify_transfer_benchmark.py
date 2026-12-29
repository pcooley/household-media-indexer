#!/usr/bin/env python3
"""Independently verify a completed benchmark's originals, copies and metadata companions."""
import argparse
import hashlib
import json
import pathlib
import sqlite3
import time


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--evidence', type=pathlib.Path, required=True)
    p.add_argument('--check-originals', action='store_true')
    p.add_argument('--result-name', default='result.json')
    p.add_argument('--output-prefix', default='', help='retain separate verification evidence, e.g. post-remount-')
    a = p.parse_args()
    if '/' in a.output_prefix or '\\' in a.output_prefix:
        p.error('output prefix must be a filename prefix')
    result = json.loads((a.evidence / a.result_name).read_text())
    if result['exit_code'] != 0:
        p.error('import did not complete successfully')
    jobs = list((a.evidence / 'state/jobs').glob('*.sqlite'))
    if len(jobs) != 1:
        p.error('expected exactly one benchmark job')
    db = sqlite3.connect(jobs[0].resolve().as_uri() + '?mode=ro', uri=True)
    job = json.loads(db.execute('SELECT data FROM job').fetchone()[0])
    root = pathlib.Path(job['destination'])
    originals, copies, total, restoration_blocked = 0, {}, 0, 0
    failures, semantics = [], []
    started = time.monotonic()
    for (data,) in db.execute('SELECT data FROM entries ORDER BY relative'):
        e = json.loads(data)
        try:
            if e['failure'] or not e['archived'] or not e['read_only']:
                raise ValueError('entry is not a successful protected import')
            target = root / e['destination']
            if target.is_symlink() or not target.resolve().is_relative_to(root.resolve()):
                raise ValueError('unsafe target')
            if e['destination'] not in copies:
                copies[e['destination']] = digest(target)
            if copies[e['destination']] != e['hash']:
                raise ValueError('destination checksum mismatch')
            companion = root / '.family-archive/metadata' / (e['metadata_archive'] + '.json')
            if digest(companion) != e['metadata_archive']:
                raise ValueError('companion checksum mismatch')
            metadata = json.loads(companion.read_text())
            if metadata['metadata'] != e['filesystem'] or metadata['content_sha256'] != e['hash'] or metadata['relative'] != e['relative']:
                raise ValueError('companion content mismatch')
            if a.check_originals:
                source = pathlib.Path(e['source'])
                st = source.stat()
                stamp = f'{st.st_dev}:{st.st_ino}:{st.st_size}:{st.st_mtime_ns // 10**9}:{st.st_mtime_ns % 10**9}:{st.st_ctime_ns // 10**9}:{st.st_ctime_ns % 10**9}'
                if stamp != e['source_stamp']:
                    raise ValueError('original filesystem fingerprint changed')
                if digest(source) != e['hash']:
                    raise ValueError('original checksum mismatch')
                originals += 1
            total += e['size']
            restoration_blocked += not e['metadata_restored']
            semantics.append({'relative': e['relative'], 'hash': e['hash'], 'destination': e['destination'].replace(job['id'], '<batch>'), 'duplicate_of': e['duplicate_of'], 'filesystem': e['filesystem'], 'date_folder': e['metadata'].get('date_folder'), 'device': e['metadata'].get('device')})
        except (OSError, ValueError, KeyError) as err:
            failures.append({'relative': e['relative'], 'error': str(err)})
    report = {'observations_checked': len(semantics), 'unique_destinations_checked': len(copies), 'originals_checked': originals, 'logical_source_bytes': total, 'metadata_restoration_blocked': restoration_blocked, 'elapsed_seconds': time.monotonic()-started, 'failures': failures}
    with (a.evidence / (a.output_prefix + 'independent-verification.json')).open('x') as f:
        json.dump(report, f, indent=2)
    with (a.evidence / (a.output_prefix + 'semantics.json')).open('x') as f:
        json.dump(semantics, f)
    print(json.dumps(report, indent=2))
    raise SystemExit(bool(failures))


if __name__ == '__main__':
    main()
