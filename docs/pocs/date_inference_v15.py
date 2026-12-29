#!/usr/bin/env python3
"""Read-only, offline date-inference POCs. Outputs suggestions, never edits media/catalog.
Usage: python3 date_inference_v15.py REPORT.html OUTPUT_DIRECTORY
"""
import bisect, collections, csv, datetime as dt, json, re, subprocess, sys
from pathlib import Path
report=Path(sys.argv[1]); out=Path(sys.argv[2]);out.mkdir(parents=True,exist_ok=True)
entries=[json.loads(s.split('</script>',1)[0]) for s in report.read_text().split('<script type="application/json" class="entry">')[1:]]
review=sorted([e for e in entries if (e.get('destination') or '').startswith('Needs Date Review/')],key=lambda e:e['relative'])
photos=[e for e in review if e['metadata'].get('content_category')=='Image']
photo_paths={e['relative'] for e in photos}
def date(s):
 m=re.search(r'(?<!\d)((?:19|20)\d{2})[:_/-](\d{1,2})[:_/-](\d{1,2})(?!\d)',str(s))
 if m:
  try:return dt.date(*map(int,m.groups())).isoformat()
  except ValueError:pass
 return None
def known(e):
 f=(e.get('metadata') or {}).get('date_folder')
 if not f:return None
 try:
  parts=f.split('/')
  if len(parts)==2:year=parts[0];month,day=parts[1].split('-')
  else:year,month,day=parts[:3];day=day.split('-')[-1]
  return dt.date(int(year),int(month),int(day)).isoformat()
 except (ValueError,IndexError):return None
def timestamp(s):
 if not isinstance(s,str):return None
 try:return dt.datetime.fromisoformat(re.sub(r'^(\d{4}):(\d{2}):(\d{2})',r'\1-\2-\3',s).replace('Z','+00:00'))
 except ValueError:return None
p=subprocess.run(['exiftool','-j','-G1','-a','-s','-time:all','-n']+[e['source'] for e in review],capture_output=True,text=True,timeout=120)
(out/'exiftool.stderr.log').write_text(p.stderr)
expanded=json.loads(p.stdout);assert len(expanded)==len(review)
(out/'expanded-times.json').write_text(json.dumps(expanded,indent=2))
times={r['SourceFile']:r for r in expanded}
results={str(i):{} for i in range(1,6)}
def add(method,e,day,confidence,evidence):
 results[str(method)][e['relative']]={'date':day,'confidence':confidence,'evidence':evidence}
# 1: GPS timestamp, not requested by the production extractor. UTC remains UTC.
for e in review:
 r=times[e['source']];gps=timestamp(r.get('Composite:GPSDateTime'))
 if gps and gps.tzinfo and gps.year>=1900:
  add(1,e,gps.date().isoformat(),'UTC timestamp; local capture day unresolved',{'gps_utc':gps.isoformat(),'coordinates_present':e['metadata'].get('latitude') is not None})
# 2: reconcile explicit-offset capture date with UTC-encoded container creation.
# Never convert via the processing laptop timezone or assume raw QuickTime is UTC
# without agreement with an explicit offset-bearing capture timestamp.
rejected_video=[]
for e in review:
 if e['metadata'].get('content_category')!='Video':continue
 r=times[e['source']]
 anchors=[(k,timestamp(v)) for k,v in r.items() if k in ['Keys:CreationDate','UserData:ContentCreateDate','Keys:CreationDate-und-US']]
 anchors=[(k,v) for k,v in anchors if v and v.tzinfo]
 raw=timestamp(r.get('QuickTime:CreateDate'))
 if anchors and raw and raw.tzinfo is None:
  utc=raw.replace(tzinfo=dt.timezone.utc)
  if all(abs((v-utc).total_seconds())<=1 for _,v in anchors) and len({v.date() for _,v in anchors})==1:
   add(2,e,anchors[0][1].date().isoformat(),'strong explicit-offset candidate; policy fix required',{'anchors':{k:v.isoformat() for k,v in anchors},'container_assuming_UTC':utc.isoformat()})
  else:rejected_video.append(e['relative'])
# 3: exact SHA-256 duplicate already possessing accepted capture evidence.
by_hash=collections.defaultdict(list)
for e in entries:
 if e.get('hash') and known(e):by_hash[e['hash']].append(e)
for e in review:
 matches=by_hash.get(e.get('hash'),[]);days={known(x) for x in matches}
 if len(days)==1:
  add(3,e,next(iter(days)),'exact-content transfer candidate',{'dated_matches':[x['relative'] for x in matches]})
# 4: same-folder camera-number bracketing, nearest dated files on both sides,
# gap <= 10 on each side, same day and same recorded device. No folder-date use.
def seq(e):
 m=re.fullmatch(r'(IMG_|DSC_?|DSCN|GOPR)(\d{4,8})',Path(e['relative']).stem,re.I)
 return (m[1].upper(),int(m[2])) if m else None
index=collections.defaultdict(list)
for e in entries:
 q=seq(e)
 if q and known(e):index[(str(Path(e['relative']).parent),q[0])].append((q[1],e))
for group in index.values():group.sort(key=lambda x:(x[0],x[1]['relative']))
def bracket(e):
 q=seq(e)
 if not q:return None
 group=index.get((str(Path(e['relative']).parent),q[0]),[])
 nums=[n for n,_ in group];lo=bisect.bisect_left(nums,q[1])-1;hi=bisect.bisect_right(nums,q[1])
 if lo<0 or hi>=len(group):return None
 a,b=group[lo],group[hi]
 if q[1]-a[0]>10 or b[0]-q[1]>10:return None
 dev=[x[1]['metadata'].get('device') for x in [a,b]]
 if not dev[0] or dev[0]!=dev[1]:return None
 own=e['metadata'].get('device')
 if own and own!=dev[0]:return None
 if known(a[1])!=known(b[1]):return None
 return known(a[1]),[a[1]['relative'],b[1]['relative']]
for e in review:
 value=bracket(e)
 if value:add(4,e,value[0],'sequence-based review suggestion',{'bracketing_files':value[1]})
# 5: recorded mtime day corroborated by a unique folder-date clue or bracketing
# evidence. UTC is explicit; no laptop timezone is used. Never call mtime capture.
def modified(e):
 v=(e.get('filesystem') or {}).get('modified')
 if not v:return None
 return dt.datetime.fromtimestamp(v[0],dt.timezone.utc).date().isoformat()
def corroborated(e):
 m=modified(e)
 if not m:return None
 folder_days={date(part) for part in Path(e['relative']).parent.parts}-{None}
 b=bracket(e)
 evidence=[]
 if len(folder_days)==1 and m in folder_days:evidence.append('unique folder-date clue equals UTC modification day')
 if b and b[0]==m:evidence.append('both dated sequence neighbors equal UTC modification day')
 return (m,evidence) if evidence else None
for e in review:
 v=corroborated(e)
 if v:add(5,e,v[0],'corroborated modification-day review suggestion',{'agreement':v[1]})
# Leave-one-out check: bracketing excludes the target number (and same-number copies).
validation={}
for label,fn in [('4',bracket),('5',corroborated)]:
 candidates=[(e,fn(e)) for e in entries if known(e) and e['metadata'].get('content_category')=='Image']
 candidates=[(e,v) for e,v in candidates if v]
 wrong=[{'relative':e['relative'],'accepted_date':known(e),'inferred_date':v[0]} for e,v in candidates if known(e)!=v[0]]
 validation[label]={'predictions':len(candidates),'agree_with_existing':len(candidates)-len(wrong),'disagree':len(wrong),'examples':wrong[:15],'caveat':'Diagnostic against existing accepted dates, not independent ground truth or target-set accuracy.'}
names={'1':'Previously unrequested GPS timestamps (UTC)','2':'Offset-aware video/container timestamp reconciliation','3':'Exact-content duplicate date transfer','4':'Two-sided filename-sequence bracketing','5':'Modification date corroborated by folder/sequence'}
summary={};seen=set();seen_photos=set()
for method,rs in results.items():
 keys=set(rs);ph=keys&photo_paths
 summary[method]={'method':names[method],'all_entries':len(keys),'photos':len(ph),'new_all_in_method_order':len(keys-seen),'new_photos_in_method_order':len(ph-seen_photos)}
 seen|=keys;seen_photos|=ph
conflicts=[]
for e in review:
 local={r[e['relative']]['date'] for k,r in results.items() if k!='1' and e['relative'] in r}
 if len(local)>1:conflicts.append(e['relative'])
output={'source_report':str(report),'review_entries':len(review),'review_images':len(photos),'unique_review_hashes':len({e['hash'] for e in review}),'unique_image_hashes':len({e['hash'] for e in photos}),'content_categories':dict(collections.Counter(e['metadata']['content_category'] for e in review)),'missing_date_all_entries':sum(not e['metadata'].get('date_folder') for e in entries),'unparsed_nonempty_dates':sum(bool(e['metadata'].get('date_folder')) and not known(e) for e in entries),'methods':summary,'union_all':len(seen),'union_photos':len(seen_photos),'unresolved_without_any_new_clue_all':len(review)-len(seen),'unresolved_without_any_new_clue_photos':len(photos)-len(seen_photos),'conflicting_local_suggestions':conflicts,'video_normalization_rejected':rejected_video,'validation':validation,'actual_reclassifications':0,'results':results}
(out/'results.json').write_text(json.dumps(output,indent=2)+'\n')
with (out/'all-review-files.csv').open('w',newline='') as f:
 w=csv.writer(f);w.writerow(['relative','category','hash','existing_path_suggestions']+[f'poc{i}_date' for i in range(1,6)])
 for e in review:w.writerow([e['relative'],e['metadata']['content_category'],e['hash'],';'.join(e['metadata'].get('evidence',{}).get('FamilyArchive:PathDateSuggestions',[]))]+[results[str(i)].get(e['relative'],{}).get('date','') for i in range(1,6)])
lines=['# Needs Date Review — complete image list','',f'{len(photos)} image-file entries; {len({e["hash"] for e in photos})} unique SHA-256 contents. Files below include screenshots/scans as classified by the report.','', 'Dates are POC suggestions; GPS dates are UTC, not confirmed local capture dates. Originals and report unchanged.','', '| # | Source-relative path | Additional clues |','|---|---|---|']
for n,e in enumerate(photos,1):
 clues='; '.join(f'POC {k}: {v[e["relative"]]["date"]}'+(' UTC' if k=='1' else '') for k,v in results.items() if e['relative'] in v) or 'None'
 lines.append(f'| {n} | {e["relative"].replace("|","&#124;")} | {clues} |')
(out/'photos-needing-date-review.md').write_text('\n'.join(lines)+'\n')
print(json.dumps({k:v for k,v in output.items() if k!='results'},indent=2))
