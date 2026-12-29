# Household Media Indexer user guide

A Rust CLI with [specification 017](../SPEC.md) managed storage budgets, ranked date selection and the v015 performance improvements: full-folder report-only
dry runs, verified archive/backup copies, a separate cleanup command, and a laptop
catalog with provenance, corrections, and location enrichment. Version 007 adds
related assets, explicit health checks, and portable JSON/XMP exports.

Imports can opt into a bounded pipeline with `--copy-workers 2`; the default
remains serial. `--source-storage-profile ssd` and
`--destination-storage-profile hdd` independently describe the active devices,
falling back to `--storage-profile`. Any HDD role limits copying to one worker.
Actual archive copies retain durable synchronization and independent checksum
readback before publication. Transfer timing lines report cumulative operation
time, which can overlap across workers and must not be summed as wall time.

## Build

Install Rust and ExifTool before building.

```sh
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
```

The executable is `target/release/household-media-indexer`. All examples below use
`household-media-indexer` for that executable; substitute its full path or add it to PATH.

Choose a persistent laptop state directory outside your input and archive
folders. Pass `--state` **before** the command every time. This directory contains
`catalog.sqlite`, `jobs/<batch>.sqlite`, reports, and temporary dry-run/verification
records. It must not live on either archive drive.

## Dry run: no external drives required

```sh
household-media-indexer --state "$HOME/Library/Application Support/FamilyArchive/state" \
  dry-run --source "/path/to/source-media" \
  --report "$HOME/Documents/family-archive-dry-run-$(date +%Y%m%d-%H%M%S).html"
```

Every regular file is enumerated recursively. Included files are fully hashed;
explicit OS/cache exclusions are counted and reported without hashing/copying.
This is not a sample. Large folders take time.

Optionally add `--destination /path/to/existing-folder` to inspect a prospective
archive. An empty folder represents a new archive; an existing folder is read
without initialization or modifications. The report includes proposed paths,
within-batch duplicates, existing destination matches, data-space requirements,
available space where a destination is supplied, and failures.

Dry runs never copy files, update the catalog, or make online place requests.
The report must be outside source and destination and must initially be a new
path. Temporary laptop job records allow resumption:

```sh
household-media-indexer --state /path/to/laptop-state resume --batch BATCH_UUID
```

The printed batch ID remains valid until a successful dry run finishes. Successful
completion removes its temporary job database; incomplete reports retain progress.
Changed sources are reported rather than silently accepted into a paused plan.
After fixing scan errors, resume rescans and retries. A new dry run gets a new
batch ID, so collision subfolder identifiers can differ from a later real import.

## Generated-file skip policy (new runs)

New runs use policy 1 from [the version 008 spec](../SPEC.md#versioned-skip-policy-1).
It excludes exact known names such as `Thumbs.db`, `ehthumbs.db`, `desktop.ini`,
`.DS_Store`, `.localized`, `.LSOverride`, `.directory`, and the explicitly requested
`.picasa.ini`/`Picasa.ini`. Narrow rules also cover known thumbnail-cache paths and
source-root Spotlight/event-index directories. Generic `*.ini`, `*.db`, hidden
files, Trash, AppleDouble and editing sidecars are **not** broadly excluded.

Picasa INI files can hold edits, captions and tags. Their exclusion is intentional
and reported; those values are not copied or applied to the photo bytes. Skipped
files remain at the source and never become cleanup eligible. Reports list every
skipped path, reason and logical size, plus counts and total bytes/MiB. These are
separate from within-batch duplicates and planned archive storage.

Older jobs retain their original policy when resumed. Start a fresh dry run/import
to use policy 1. The skip policy does not remove already archived files. Explicit
source-folder health checks continue inspecting all files in their selected scope.

Per-file ExifTool errors now retain a successfully computed hash and create a
metadata warning. Readable stable bytes still receive a preservation plan, with
uncertain media under Needs Date Review. Hash/read failures and filesystem-metadata
preservation failures remain blocking failures. Missing ExifTool remains a clear
dependency error. Failed extraction is retried on resume, without moving frozen
placements. A metadata warning does not establish healthy or playable media.

## Import and backup

Create dedicated directories on the already mounted drives, then:

```sh
household-media-indexer --state /path/to/laptop-state init --destination /Volumes/Archive/Family
household-media-indexer --state /path/to/laptop-state init --destination /Volumes/Backup/Family

household-media-indexer --state /path/to/laptop-state import \
  --source /path/to/originals --destination /Volumes/Archive/Family

household-media-indexer --state /path/to/laptop-state resume --batch BATCH_UUID
household-media-indexer --state /path/to/laptop-state backup \
  --batch BATCH_UUID --destination /Volumes/Backup/Family

household-media-indexer --state /path/to/laptop-state status
household-media-indexer --state /path/to/laptop-state verify --destination /Volumes/Archive/Family
```

Import accepts `--read-only`, `--offline`, and an optional `--label`.
Source labels otherwise derive from the input folder, separately from observed
camera metadata. Reference paths with a component named `sources` and files with
read-only permissions are protected. Use `--read-only` for other synced sources.

Planning precedes copying. SHA-256-identical files consolidate **only within this
batch**; a new import retains another archive copy of content from prior batches.
Unmanaged destination files remain untouched. Filenames are preserved; collisions
use source/batch subfolders. Case and Unicode normalization differences are
handled conservatively when planning paths.

Media goes to `YYYY/MM/MM-DD/Device/original-name`, or `Needs Date Review/Device/`.
Non-media goes to `Other Files/<original-relative-path>`. Device model is not
proof of ownership. Local capture dates without zones are retained as written
and flagged. UTC-only, invalid, or conflicting metadata remains in date review.
See [metadata policy](CATALOG.md#capture-metadata-policy).

Routine backup never mirrors missing files as deletions and never prompts for
source deletion. Repeat it for each pending batch when the off-site drive returns.
Unchanged verified copies are reused on resume; explicit `verify` starts a full
hash pass and resumes an interrupted pass using unchanged file fingerprints.

## Separate source cleanup

```sh
household-media-indexer --state /path/to/laptop-state cleanup --batch BATCH_UUID
```

Cleanup freshly hashes the connected archive and each connected source, presents
the exact eligible list, and requires `delete BATCH_UUID`. Enter or EOF keeps files.
Known suspected damage or metadata-extraction warnings require an additional `acknowledge warnings BATCH_UUID`
confirmation. Related-group splits are shown before the exact deletion list.
The backup may be off-site if its exact copy has recorded successful verification
and no known invalidation. A connected backup is checked again. Sources on
disconnected locations stay pending. Read-only sources remain protected.

Archive and backup must have distinct recorded volume identities. Two partitions
can still share physical hardware; inspect the actual drives before relying on
them as independent backups. A known verification failure invalidates offline
evidence. Changed source contents never inherit an earlier authorization.

Re-run `cleanup` to resume an approved interrupted cleanup. `resume` never starts
cleanup. No automatic deletion is enabled by restoring a catalog.

## Catalog maintenance

```sh
household-media-indexer --state /path/to/laptop-state catalog-show --hash SHA256
household-media-indexer --state /path/to/laptop-state catalog-edit \
  --hash SHA256 --field description --value "Family trip"

household-media-indexer --state /path/to/laptop-state catalog-edit \
  --observation 'BATCH_UUID:relative/path.jpg' --field owner --value "Example Owner"
```

Descriptions are shared by content hash. `source_label`, `device_label`, and
`owner` belong to individual observations. Edits preserve history, never rewrite
media, and never move existing folders. `catalog-show` is a record-maintenance
command, not a photo search interface.

The SQLite catalog is documented in [docs/CATALOG.md](CATALOG.md) for future
applications. It contains exact GPS, capture metadata, physical-copy locations,
observation history, descriptions, and enrichment status. It does not contain
thumbnails or face analysis.

Successful archive/backup operations refresh catalog snapshots on the connected
drives. After edits or retries, you can explicitly refresh a connected drive:

```sh
household-media-indexer --state /path/to/laptop-state catalog-snapshot \
  --destination /Volumes/Archive/Family

household-media-indexer --state /path/to/NEW-laptop-state catalog-recover \
  --source /Volumes/Backup/Family
```

Recovery requires a fresh state directory. It restores metadata from the selected
snapshot, clears verification eligibility, and changes pending removal approvals
to `needs-confirmation`. Job records and cleanup permissions are not restored.
A separate reconstruction tool for old job progress remains future work.

## Free location labels and retry

Location enrichment uses Geoapify's free endpoint. Supply your free key using
`GEOAPIFY_API_KEY`, or keep it in a private file (permissions 0600) and configure it:

```sh
household-media-indexer --state /path/to/laptop-state location-config --key-file /private/path/geoapify-key
household-media-indexer --state /path/to/laptop-state retry-locations --max-requests 20
```

Without a key, enrichment remains pending. `--offline` skips network requests;
existing compatible cache entries can still be reused. Retry changes catalog
metadata only and works while image drives are disconnected. Requests send GPS
coordinates and API parameters, never image bytes. Exact original GPS remains
separate from approximate general-area labels; reuse is limited to 250 meters
from the original lookup center. Provider and returned data-source attribution
remain in the catalog and exports.

The application limits requests to one per second and 2,500 per rolling 24 hours,
shared across local state directories. These are application limits, not a promise
about provider quotas or other applications using the account. Authentication
failures pause requests for that credential; rate limits honor retry delays.
There is no paid fallback. Credentials are excluded from snapshots and exports.

## Health checks: separate from copy verification

```sh
household-media-indexer --state /path/to/laptop-state health-check \
  --source "/path/to/source-media" --depth quick
household-media-indexer --state /path/to/laptop-state health-check --batch BATCH_UUID --depth full
household-media-indexer --state /path/to/laptop-state health-check --hash SHA256
household-media-indexer --state /path/to/laptop-state health-check --resume HEALTH_RUN_UUID
```

Source-folder checks write a separate local health cache and HTML report; they do
not import files or create cleanup eligibility. Managed checks store findings in
the catalog. Findings identify exact content, checker/version, actual check depth,
time, and diagnostics. Completed compatible checks are reused after hashing.
Individual failures do not stop the remaining files. Unreadable/changed copies
produce a nonzero exit with resumable records. Exit success means the scan
finished, not that every file passed; read the report. `--timeout-seconds N`
overrides the per-file limit. Dry runs never run a health scan implicitly.

| Formats | Local tool and actual check |
|---|---|
| JPEG, PNG, GIF, BMP, TIFF, WebP | FFmpeg full image decode |
| Common video/audio | FFprobe container/stream inspection in quick mode; FFmpeg stream decode in full mode |
| ZIP, DOCX/XLSX/PPTX, ODT/ODS/ODP | unzip CRC/integrity check, not full document semantics |
| XML/XMP/SVG | xmllint parsing without network retrieval |
| JSON | Isolated built-in streaming parser |
| PDF | qpdf structure check, when installed |
| Other formats, including RAW/HEIC currently | Unsupported; preserved unchanged |

Validators run one at a time inside a macOS write/network sandbox with wall-time,
CPU, output, file-descriptor, and monitored resident-memory limits. Memory sampling
is not a hard address-space cap. Missing tools/codecs are unsupported; crashes,
missing shared libraries, timeouts, and isolation failures are inconclusive.
A passed check is limited to its stated depth and does not prove every viewer can
render the file. SHA-256 equality remains a separate preservation requirement.

FFmpeg 9.0.2 now passes the image/video decode regression on this Mac. The test
is included in the normal suite. JSON/XML/ZIP checks work independently; qpdf
remains an optional dependency.

## Related assets and metadata exports

Embedded identifiers and corroborated same-folder candidates can associate Live
Photos, RAW/JPEG pairs, and incoming XMP sidecars. Strongly associated new files
share a group folder and keep their filenames. Ambiguous files remain independent;
reports show complete, partial, or uncertain groups and the supporting evidence.
Identical photos with different editing sidecars retain separate physical copies.
Association detection is conservative and is not a universal camera-format parser.

```sh
household-media-indexer --state /path/to/laptop-state asset-edit \
  --group GROUP_ID --status complete
household-media-indexer --state /path/to/laptop-state asset-edit \
  --group GROUP_ID --add-observation 'BATCH_UUID:path/to/image.xmp' --role sidecar
household-media-indexer --state /path/to/laptop-state catalog-edit \
  --hash SHA256 --field tags --value '["family","holiday"]'
household-media-indexer --state /path/to/laptop-state catalog-edit \
  --hash SHA256 --field capture_date --value '2004-07'
household-media-indexer --state /path/to/laptop-state metadata-export \
  --batch BATCH_UUID --destination /path/to/NEW-export-folder --format both
```

Exports accept `--batch` or `--hash` and `--format xmp|json|both`. Both `xmp` and
`both` include complete JSON companions and a checksum manifest. Output must be a
new folder outside tracked input/archive roots. XMP requires xmllint for validation;
JSON-only export does not. No media, incoming sidecars, or archive paths are changed.

Descriptions, tags, and date corrections are shared by content hash. Owners remain
per observation. ISO years/months/dates preserve their precision; partial years and
months remain in JSON without an invented XMP timestamp. XMP maps descriptions to
`dc:description`, tags to `dc:subject`, full corrected timestamps to
`exif:DateTimeOriginal`, and date-only values to `photoshop:DateCreated`.
JSON retains all relevant provenance, corrections/history, health, groups,
filesystem metadata, and geographic attribution. See [JSON schema](metadata.schema.json).
Exports contain private local paths and GPS. They are never uploaded automatically
and are not a substitute for catalog recovery or backup verification.

## Restoration drills and timing

```sh
household-media-indexer --state /path/to/laptop-state restoration-drill \
  --destination /Volumes/Archive/Family --workspace /path/to/temporary-workspace
```

The explicit drill restores representative files, filesystem metadata, known group
components within a 10 GB staging budget, and a fresh catalog. Missing/oversize
components are reported. Open the temporary samples yourself before typing
`looks right`; Enter records automated checks only. Temporary files are then
removed. `status` reports monthly restoration and annual verification due dates;
no recurring job is silently installed.

Long-running commands retain start/stop/elapsed records, interrupted-run status,
and readable reports. `--performance balanced` is the default;
`--performance maximize` permits a larger bounded metadata pool and prevents idle
sleep on AC power. Battery operation falls back to balanced. Hashing and metadata
use a bounded pipeline with shared physical-device I/O limits. SSD scheduling is
the default; `--storage-profile hdd` limits each physical device to one heavy I/O
operation. The profile applies to the whole run and persists on resume. Copy
publication remains serial, and verification still reads back the destination.
Progress shows counts, MiB/s, and files/minute, with separate final-planning phases.

## Deliberate unwanted-file removal

```sh
household-media-indexer --state /path/to/laptop-state remove --hash SHA256
household-media-indexer --state /path/to/laptop-state sync-removals
```

Removal presents each known location and its protected status before accepting
`remove SHA256`. Approval records exact copy IDs, paths, volume/archive identities,
and content hashes. Connected writable copies can then be removed; disconnected
copies remain pending. Changed content is flagged. Protected copies are retained,
so outstanding locations are not described as removed everywhere.

Old approvals do not expand to newly discovered copies. Retired archive paths
stay reserved to prevent reuse by a later import. `sync-removals` only executes
previously approved locations; routine backup does not propagate missing files.

The separate cross-batch duplicate-detection mode remains a
[follow-up requirement](../SPEC.md#follow-up-version-reminder).

## Archive local macOS Photos items

Apple `.aae` files are preserved as **non-media companions**, including when
PhotoKit reports an unknown resource type. They receive `companion-` archive
names and non-media catalog records, while retaining checksum, backup and cleanup
checks. Other unknown resource types still require review. Previews created before
this classification need to be regenerated for affected items.

Build alongside the running application and use the new binaries after the active archive
operation finishes. The Photos workflow uses the same state and drive locks as folder import.
Use the same organizer state for DSLR and Photos imports so both sources appear in the catalog.
Start with a disposable Photos library and disposable archive and backup folders before using
the family library. The reader needs macOS 14 or later, Apple command-line tools, and permission
to read Photos and automate its metadata and selection views.

```sh
cargo build --locked --target-dir /path/to/separate-build
macos/build-photos-reader.sh /path/to/FamilyArchivePhotosReader.app
organizer=/path/to/separate-build/debug/household-media-indexer
reader=/path/to/FamilyArchivePhotosReader.app/Contents/MacOS/photos-reader
state=/path/to/laptop-state
archive=/Volumes/Archive/Family
backup=/Volumes/Backup/Family
plan=/path/to/new-photos-preview.json
```

Select items in Photos, then save a preview. To choose an album instead, list album IDs with
`photos albums --reader "$reader"` and pass `--album ID`. Repeat `--item ID` to use exact item IDs.

```sh
"$organizer" --state "$state" photos preview --reader "$reader" \
  --destination "$archive" --plan "$plan" --selected
"$organizer" --state "$state" photos import --reader "$reader" \
  --destination "$archive" --plan "$plan"
```

Review the preview JSON for locally unavailable resources, filenames that suggest likely matches,
and catalog metadata conflicts. Exact matches reuse verified archive files. Changed selections or
resources require a fresh preview. Repeat the import with the same preview to retry unchanged items.
The import prints a Photos batch ID. Use `photos show --batch ID` to view its saved metadata and paths.

```sh
"$organizer" --state "$state" photos backup --batch ID \
  --archive "$archive" --destination "$backup"
"$organizer" --state "$state" photos cleanup --batch ID --reader "$reader" \
  --archive "$archive" --backup "$backup"
```

Use separate volumes for the archive and backup to approve cleanup. Review the exact IDs and pass
`--approve` to record explicit approval. `photos reveal --reader
"$reader" --item ID` opens one item for manual review. Delete approved items by hand in Photos.
On an iCloud Photos library, deletion propagates to other synced devices. A locally unavailable
original or edit, missing metadata, an unresolved metadata conflict, or missing backup evidence
keeps an item off the cleanup list. [Apple Photos deletion behavior](https://support.apple.com/guide/photos/phtda347cde8/mac)

## Migration and reconnected paths

Existing JSON inventories migrate to `inventory.sqlite` when a write-capable
workflow opens them. Original JSON is retained as a legacy record; subsequent
inventory updates go to SQLite. Dry runs do not migrate inventories.

```sh
household-media-indexer --state /path/to/existing-state migrate-legacy --batch OLD_BATCH_UUID
household-media-indexer --state /path/to/existing-state resume --batch OLD_BATCH_UUID --offline
```

Legacy import placements remain in place even where the old program deduplicated
across batches. Migration clears old backup evidence and deletion approval, so
backup must verify again before cleanup. The legacy JSON is preserved. Sources
and archive must be available during this migration. Copied preview batches
cannot be converted into real imports.

If a mounted folder's path changed, explicitly relocate the known batch:

```sh
household-media-indexer --state /path/to/laptop-state relocate --batch BATCH_UUID \
  --archive /Volumes/NewMount/Family
```

Options also include `--source` and `--backup`. Volume and archive identities must
match. Changing source paths clears cleanup approval; pending unwanted-removal
paths require reconfirmation. This is explicit reconnection, not background
discovery. Repeat for other affected batches.

## Durability, testing, and remaining operational work

Job transitions and catalogs use SQLite transactions with FULL synchronization.
Each drive has its own UUID and SQLite inventory/checksums. Catalog snapshots use
SQLite's consistent backup API, checksummed generation manifests, and retention
of the latest two valid generations. Recovery falls back from a corrupt newest
generation. Copy publication
uses macOS exclusive rename after SHA-256 verification, rather than hard links.
Incomplete temporary copies are discarded and re-created; completed paths are
never overwritten.

On macOS, exclusive rename removes the previous hard-link dependency. Actual
external-drive formats, free space, controller behavior, and exFAT power-loss
behavior still require testing on your drives. Unsupported filesystem operations
fail without authorizing source deletion.

Other boundaries:

- Symlinks and non-UTF8 filenames are reported as failures; symlinks are not followed.
- Filesystem metadata (timestamps, permissions, ownership, ACLs and extended
  attributes/resource forks) is preserved natively where possible and in verified
  per-observation companions. Cleanup requires a successful restoration check.
  Metadata beyond the current 16 MiB aggregate xattr limit retains the original
  and is reported as unsupported.
- Keep sources quiescent during deletion. Fingerprints and hash checks are not
  filesystem snapshots.
- SQLite avoids rewriting an entire batch at every file transition; some planning
  and reporting structures are still loaded into memory. Multi-terabyte runtime,
  very large file counts, and real power-loss behavior are not yet proven.
- Incomplete batches retain reports and return a nonzero exit status.
- Three public-coordinate Geoapify checks passed, including attribution and cache
  reuse. This does not guarantee landmark names or coverage everywhere. No user
  photo coordinates were sent for those checks.
- Physical external-drive restoration, disconnect, scale and power-loss tests
  remain operational gates. Local fixture tests do not establish those results.

The progress display runs on stderr, refreshes five times per second in a terminal,
and emits periodic plain-text lines when redirected. MiB/s includes bytes hashed
and copied; it is not unique archive growth or physical disk throughput.

### Dry-run location caching (v0.9)

Dry runs now queue GPS coordinates in `state/location-cache.sqlite` and resolve
places on a background worker while files are processed. Sources and the archive
catalog remain unchanged. Configure a free Geoapify key as described above;
missing credentials leave work queued. The default limit is 20 HTTP attempts per
run, including retries. `--max-location-requests 100` raises that invocation limit;
the shared 1/second and 2,500/rolling-day caps still apply. `--offline` queues work
and reuses existing results without HTTP. Pending work survives successful report
completion and can be retried with `retry-locations --max-requests 100`, even before
an archive catalog exists. Use the same `--state` directory to reuse this cache.

```bash
./target/release/household-media-indexer \
  --state "$HOME/Library/Application Support/FamilyArchive/state" \
  --performance maximize \
  dry-run --source "/path/to/source-media" \
  --max-location-requests 100 \
  --report "$HOME/Documents/family-archive-v009-$(date +%Y%m%d-%H%M%S).html"
```

### Version 0.10: continuous workers and final summary

File workers take new work as capacity opens, and reuse ExifTool and `file`
processes. The final summary shows files and logical bytes processed **in this
invocation**, grouped by Image, Video, Audio, Document, Text, Archive, Other, and
Unknown. Skipped and failed files are separate; resume work already completed is
excluded. The compact live progress format is unchanged.

Terminal totals show state storage before/after and signed changes. The saved
report lists individual state files, including observed temporary files removed
at completion, plus the shared Geoapify budget ledger. Sizes are logical file
lengths, not allocated disk space or peak usage. Shared-ledger deltas may include
other runs. See the [version 010 implementation notes](IMPLEMENTATION-V010.md) for validation and limits.

```bash
export GEOAPIFY_API_KEY='PASTE_YOUR_KEY_HERE'
./target/release/household-media-indexer \
  --state "$HOME/Library/Application Support/FamilyArchive/state" \
  --performance maximize \
  dry-run --source "/path/to/source-media" \
  --max-location-requests 100 \
  --report "$HOME/Documents/family-archive-v010-$(date +%Y%m%d-%H%M%S).html"
```


## Version 0.10.2 audit follow-up

Metadata requests support bounded batches;
`--metadata-batch-size 1` disables batching for comparisons and `20` is the maximum.
The setting is persisted in jobs and can be overridden on resume. Small jobs
use individual requests by default; jobs with at least 80 entries use batches of 20.
Exact per-path invocation accounting uses temporary SQLite rather than a growing
in-memory path map. Folder dates remain review suggestions.

```bash
./target/release/household-media-indexer \
  --state "$HOME/Library/Application Support/FamilyArchive/state" \
  --performance maximize --metadata-batch-size 20 \
  dry-run --source "/path/to/source-media" --offline \
  --report "$HOME/Documents/family-archive-$(date +%Y%m%d-%H%M%S).html"
```

To explicitly retry negative location results before their 30-day expiration:

```bash
./target/release/household-media-indexer \
  --state "$HOME/Library/Application Support/FamilyArchive/state" \
  retry-locations --refresh-no-match --max-requests 20
```

The command uses `GEOAPIFY_API_KEY` or the existing private key configuration.
Successful cached labels and user corrections remain intact. Add `--offline`
to requeue results without sending HTTP requests.


## Specification 015 performance release (application 0.11.0)

- Hardware SHA-256 with runtime capability detection and software fallback. Hashes
  and content identities are unchanged. `cargo test --no-default-features
  hash_backend_tests` checks the software build against the same independent vectors.
- Replayable analysis results commit in groups of at most 100, with a one-second
  flush trigger. After a crash, uncommitted/in-flight analysis can repeat. Copy,
  verification and deletion durability boundaries remain unchanged.
- Independent bounded hashing and metadata stages retain persistent, batched
  ExifTool requests and deterministic final planning. SSD runs start at up to two
  workers per stage, constrained by mode/CPU/memory; tuning compares throughput
  over five-second windows and can retry after backoff.
- Readiness-based helper pipes preserve cancellation, timeouts, output limits and
  per-file failure handling. Saved reports include performance diagnostics; the
  live line remains compact.

Example offline performance run against the 2014 collection:

```bash
cargo run --release -- \
  --state "$HOME/Documents/family-archive-state" \
  --performance maximize \
  --storage-profile ssd \
  dry-run \
  --source "/path/to/source-media" \
  --offline \
  --report "$HOME/Documents/family-archive-v15-$(date +%Y%m%d-%H%M%S).html"
```

For a spinning hard drive, replace `ssd` with `hdd`. This profile applies to all
participating drives; per-drive profiles are deferred to an upcoming specification.
An explicit profile on `resume --batch UUID` overrides the saved profile. Unknown
physical topology shares capacity rather than being treated as independent disks.

Physical-drive validation remains separate from laptop and simulated-failure tests.
Use AC power for a comparable Maximize benchmark; battery protections are preserved.


## V016 date authority

New import plans and dry runs select an organization date in this order:
confirmed content correction, embedded capture metadata, nearest complete parent-folder
date, bounded two-sided camera filename sequence, then filesystem modification day
in UTC. Equally preferred valid dates choose the earliest deterministically; embedded
field priority is retained. Folder dates are automatic fallbacks now, including
month-day-year interpretation for ambiguous numeric folders. Year-only folders are skipped.

Sequence anchors come from a frozen non-sequence snapshot, require both neighbors
within 10 numbers and matching recorded devices, and choose the earlier neighbor date.
They never form inference chains, including across resume. Reports show the chosen rank,
source evidence and conflicts. Inferred organization dates are not proven capture dates.
GPS UTC evidence without a reliable local offset stays separate. Confirmed partial dates
are preserved without inventing a day. Existing published archive paths are not moved.

The package is 0.12.0, the specification is 016 revision 1, and metadata interpretation
is revision 13. Resume reinterprets older metadata; corrections remain authoritative.
No new CLI options are required. For an isolated, offline validation run:

```bash
cargo build --release
run_dir="$PWD/target/v016-manual-$(date +%Y%m%d-%H%M%S)"
mkdir -p "$run_dir"
./target/release/household-media-indexer \
  --state "$run_dir/state" --performance maximize --storage-profile ssd \
  dry-run --source "/path/to/source-media" --offline \
  --report "$run_dir/photos_2014.html"
```

This isolated state has no existing confirmed corrections. Use your normal state directory
to apply its saved corrections; dry runs read those corrections without changing the catalog.
