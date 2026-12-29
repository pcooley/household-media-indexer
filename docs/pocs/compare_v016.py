#!/usr/bin/env python3
"""Compare saved V015/V016 HTML report manifests without reading or editing media."""
import collections
import json
import re
import sys
from pathlib import Path

def entries(path):
    return {e['relative']: e for e in (
        json.loads(s.split('</script>', 1)[0])
        for s in Path(path).read_text().split('<script type="application/json" class="entry">')[1:]
    )}

old, new = map(entries, sys.argv[1:3])
review = {p: e for p,e in old.items() if (e.get('destination') or '').startswith('Needs Date Review/')}
changes = []
for p in sorted(old.keys() & new.keys()):
    a,b = old[p],new[p]
    if a.get('destination') != b.get('destination'):
        changes.append({'relative':p,'old':a.get('destination'),'new':b.get('destination'),
                        'decision':b.get('metadata',{}).get('evidence',{}).get('FamilyArchive:OrganizationDate')})
def rank(e):
    return str(e.get('metadata',{}).get('evidence',{}).get('FamilyArchive:OrganizationDate',{}).get('rank',0))
def normalized(path):
    return re.sub(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}", "BATCH", path or "")

result = {
    'old_report':sys.argv[1], 'new_report':sys.argv[2], 'old_entries':len(old), 'new_entries':len(new),
    'same_population':old.keys()==new.keys(),
    'manifest_differences':[p for p in sorted(old.keys() & new.keys()) if (old[p].get('hash'),old[p].get('size')) != (new[p].get('hash'),new[p].get('size'))],
    'source_mtime_differences':[p for p in sorted(old.keys() & new.keys()) if (old[p].get('filesystem') or {}).get('modified')!=(new[p].get('filesystem') or {}).get('modified')],
    'duplicate_representative_differences':[p for p in sorted(old.keys() & new.keys()) if old[p].get('duplicate_of')!=new[p].get('duplicate_of')],
    'original_review_entries':len(review),
    'original_review_images':sum(e.get('metadata',{}).get('content_category')=='Image' for e in review.values()),
    'original_review_now_ranked':dict(collections.Counter(rank(new[p]) for p in review if p in new)),
    'original_review_images_now_ranked':dict(collections.Counter(rank(new[p]) for p,e in review.items() if p in new and e.get('metadata',{}).get('content_category')=='Image')),
    'remaining_review_entries':sum((e.get('destination') or '').startswith('Needs Date Review/') for e in new.values()),
    'placement_changes':len(changes),
    'placement_changes_excluding_batch_ids':sum(normalized(c['old']) != normalized(c['new']) for c in changes),
    'batch_id_only_changes':sum(normalized(c['old']) == normalized(c['new']) for c in changes),
    'changes':changes,
}
print(json.dumps(result,indent=2))
