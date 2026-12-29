# Household Media Indexer specification
Version: 017 — managed compression and disk-space budgets
Updated: 2026-11-02
Status: Reviewed build specification. V017 requirements are not claims of completed implementation. Current package version is 0.13.0.
Supersedes: Version 016 revision 1, archived in docs/SPEC-V016-REV1.md. Retains ranked date selection, preservation guarantees and performance safeguards. V017 adds storage management for explicitly managed artifacts.

## Review clarification — 2026-10-13

This document reconciles the v012 baseline and later v013/v014 proposals. See
[the code/spec audit](docs/SPEC-CODE-AUDIT-2026-10-13.md) for verified coverage,
remaining gates, and the 0.10.2 follow-up changes. The package version, specification
version, database schema version, and metadata interpretation version are separate.

Historical clarification: the 2026-10-13 suggestion-only date policy was superseded by the user's 2026-10-16 V016 review. The authoritative five-rank policy below controls organization dates; inferred organization dates must not be represented as proven capture dates. Never infer the processing computer's timezone.

Implementation guardrails from this review:
- Software can suggest a device family, with uncertainty; Picasa, Lightroom,
  authors, and GPS labels do not establish capture hardware or ownership.
- The explicit CBOR Generated Image marker supports Synthetic classification.
  Missing EXIF/GPS and an unspecified size range do not establish generation.
  Synthetic is an additional mutually exclusive summary category.
- Metadata reuse caches bounded raw extraction by an already computed SHA-256;
  reinterpret it for each source path. Do not share path-derived conclusions or
  cache failed extraction as success. Interpretation revision 12 identifies these
  rules; it does not mean specification v011 is fully implemented.
- Skip accounting still measures logical sizes with filesystem metadata. Skipped
  content is not hashed or extracted; the v014 no-stat proposal cannot also promise
  exact skipped-byte totals without another source of size information.
- The v009 coordinate cache/queue exception supersedes older wording that the
  report is the only lasting dry-run output.
- Unsupported performance targets are withdrawn. Persistent helpers and bounded
  multi-file requests are implemented;
  measured benchmarks remain specific to their workload and machine.


## Intent
Preserve decades of family photos, movies, and other files. Priorities: protection first, organization second, family access third. Protect against drive failure and loss of everything at home. Make family images easier to find through catalog data that a future application can use.

## Constraints
- Continue development in Rust, with a command-line interface. Use clear, human-readable source and destination arguments.
- Use only the two existing external drives; additional storage is too expensive.
- The main archive resides on an external drive because it cannot fit on the laptop.
- The second drive is an off-site backup, updated monthly.
- Optional laptop staging is capped at 10 GB. Compare performance with direct processing; do not assume staging is faster.
- Any accessible filesystem folder may be an input, including laptop folders and external drives. For example, use `/path/to/source-media`.
- Synced sources/ reference locations and other read-only locations remain protected from modification and deletion.
- Location lookup services must be free. No paid fallback.
- Sending GPS coordinates to a mapping service is authorized. Uploading photos or processing faces is not authorized.

## Key decisions

### Delivery and CLI scope
- Deliver report-only dry run plus the full import, backup, catalog maintenance, and separate source-cleanup workflow. Validate in stages; a dry-run-only delivery is not the agreed scope.
- Retain the live progress meter: progress/file counts, current processing speed, and files per minute. Distinguish skipped and failed files and identify the current operation. Label I/O throughput honestly when hashing and verification are included. Keep the live line compact: omit logical-byte totals, instrumented-byte totals and active hash/metadata/copy counts. Print the requested mode once at run startup (`requested=Max` or `requested=Balanced`), not on each progress refresh.
- Keep user-facing photo search and browsing outside this CLI. The catalog will support a separate future application.

### Report-only dry run
- Recursively enumerate every file in the selected input folder, including non-media files. Apply the versioned generated-file skip policy, then fully read and SHA-256 hash included files; this may take hours.
- A source folder alone is sufficient. No external drive or destination is required.
- An optional destination folder enables a fuller simulation: inspect existing contents without modifying them, show proposed placements, matching contents, filename collisions, and required additional space.
- An empty destination represents a brand-new archive. Dry run must not initialize it, copy source files, or create the destination archive tree.
- Produce a readable report with the simulated destination tree, proposed file placements, duplicates, warnings, and failures.
- The report and a separate coordinate-only location cache/queue are lasting dry-run outputs. Do not modify the working catalog or establish imported, backed-up, or cleanup-eligible status.
- Exception: temporary progress records on the laptop may support interrupted dry-run resumption. Remove those temporary records after the report completes.
- Dry runs enable online place lookups by default; --offline disables HTTP while allowing local cache reuse and queue accumulation.
- There is no copied-sample preview mode. The agreed dry run enumerates the entire input folder and processes all files not explicitly excluded by the versioned skip policy.

### Organization and duplicate boundaries
- Preserve original filenames.
- Organize media using capture metadata as year/month/MM-DD/source, for example 2004/07/07-15/Camera-A/IMG_0001.JPG.
- Keep source/device separation in date-based media folders. Location labels do not change folder paths.
- Preserve original relative folder structure for documents and other unassociated non-media under Other Files/. Confidently associated photo sidecars follow their media asset as specified in Related-file associations. Do not assign ordinary non-media files to modification-date folders.
- Media with no eligible organization date after all five V016 ranks goes to Needs Date Review/. Inferred dates may control placement but retain their provenance and uncertainty.
- When different contents share a filename and proposed date/device folder, use distinct, stable source subfolders rather than overwriting or renaming original filenames.
- Automatically consolidate exact SHA-256 duplicates only within one import batch, except where an additional physical copy is required to keep distinct related sets together. Preserve every encountered source/provenance record. Content metadata remains shared by hash; flag retained duplicate copies for later review.
- A batch has a durable identity: restarting the program or reconnecting a drive resumes the same batch and retains its duplicate scope.
- A deliberately started later import is a new batch. If its content matches a prior batch, create another managed archive copy and flag the match for separate duplicate review. Do not silently reuse the prior batch's copy.
- Existing unmanaged files on a destination remain untouched. Even if their content matches incoming files, create the organized archive copies and include the additional space in the simulation.
- Preserve edited or resized versions as different content.
- Each backup retains its own copies of the managed archive files, including separate copies intentionally retained across batches.
- Determine organization and within-batch duplicate relationships before copying affected files.
- Reason: automatic consolidation is limited to the current import. Cleaning up duplicates across imports or existing destination folders is a separate consideration.

### Capture dates and device labels
- Apply the V016 five-rank organization-date policy. Never infer capture timezone from the processing laptop.
- A local camera capture timestamp without an offset uses the date as written, with a missing-zone flag.
- UTC-only capture timestamps without a reliable capture zone remain unresolved capture evidence; try the remaining V016 organization-date ranks.
- Missing or conflicting date/timezone metadata must remain explicit; do not invent an offset.
- Derive device labels from metadata. Include a person only when ownership is reliably established.
- Camera model alone does not establish a person, owner, or unique physical device.
- Catalog corrections do not rewrite originals or automatically move existing archive folders.

### Persistence, failures, and verification
- Runs may last hours or days. Persist job and per-file progress across process exits, shutdowns, and drive disconnections.
- Keep authoritative job progress on an explicitly chosen laptop location, separate from archive data and the working catalog.
- Resume safely without duplicate output or overwriting originals. Detect changed source files; partial copies never count as completed work.
- Do not unnecessarily repeat committed, verified work. Version 015 permits bounded replay of uncommitted analysis after a crash; its transaction policy does not weaken copy-verification or deletion durability.
- Recover interrupted copying, verification, and cleanup. Deletion authorization remains tied to the exact confirmed batch, file content, and listed copies; it never expands to newly encountered or changed files.
- Continue other files after individual failures. Report source path, failed operation, and reason. Mark affected batches incomplete and withhold source-deletion prompts until unresolved preservation failures are addressed.
- Pending location enrichment is separate from a preservation failure and does not block cleanup.
- Each external drive maintains its own inventory and SHA-256 checksums, separate from laptop job progress, for independent verification and reconstruction.
- Routine backup does not propagate missing files as deletions.

### Separate source cleanup
- Import and backup never prompt to delete originals. Source cleanup is an explicit, separate CLI mode.
- Keep originals until archive and backup copies have been verified against their exact contents with SHA-256.
- Show a reviewable source-file list and require explicit per-batch confirmation. Default to keeping originals.
- The main archive and source currently being cleaned must be connected and freshly verified.
- The off-site backup need not be connected: cleanup may rely on its recorded successful SHA-256 verification for the exact content, provided there is no known invalidation.
- Not all source devices must be connected. Clean eligible connected sources; disconnected sources remain pending for later.
- Preserve changed originals and flag them rather than applying an old approval to a pathname.
- Read-only sources are never deleted.
- Reason: users must be able to clean sources while the verified backup is off-site, without waiting for every source device to return.

### Deliberate removal of unwanted files
- Keep this distinct from source cleanup. Source cleanup preserves archive and backup copies; unwanted-file removal intentionally removes approved content copies.
- Show all known affected locations before confirmation: managed archive copies, backup copies, source devices such as SD cards, and other tracked locations.
- Bind approval to exact contents and the listed copies. Newly discovered locations require their own approval; changed files must be flagged rather than deleted by path alone.
- Queue approved removals for disconnected locations and report outstanding copies.
- Preserve read-only copies even during an approved unwanted-file removal. Report them as protected/retained, with manual removal required if the user wants removal everywhere.
- Never claim removal everywhere while tracked copies remain pending, protected, or otherwise unaccounted for.
- Historical observations do not prove that a copy still exists.
- Routine missing files do not authorize propagated removal.

### Laptop-state recovery
- Recover catalog data from an external drive's catalog snapshot if laptop state is lost.
- Restore descriptions, provenance, file locations, and other catalog information, subject to snapshot age.
- Do not restore old deletion approvals as active permission to resume deleting.
- After loss of laptop state, require fresh verification and a new explicit confirmation before source cleanup.
- Recover observations and copy evidence as historical records; create a new recovery job for fresh verification. Drive inventory and catalog recovery do not automatically restore a runnable cleanup job or active deletion approvals.

## Catalog enrichment

### Catalog structure and editing
- Store descriptive metadata outside media files. Do not rewrite embedded EXIF or source bytes.
- Keep the working catalog on the laptop so future applications can use it while archive drives are disconnected.
- Back up the catalog to both external drives. Refresh the connected drive's catalog snapshot during successful archive/backup work; the off-site drive catches up when it returns.
- External catalog snapshots support recovery, not independent concurrent editing.
- Document the catalog so it is usable independently of the CLI.
- Include CLI maintenance for descriptions, source/device labels, and ownership corrections. Preserve observed values and correction history.
- Share descriptions by SHA-256 content identity across identical copies, including copies from separate import batches.
- Attach source/device ownership corrections to the relevant provenance record. Identical bytes may have several sources belonging to different people.
- Keep content identity distinct from physical copy identity: shared metadata does not authorize consolidation across import batches.

### Passive provenance
- During requested normal ingestion operations, record each encountered input location, batch, observation time, and relationship to SHA-256 content identity.
- Preserve multiple source records when within-batch duplicates consolidate.
- Distinguish observed copies, historical locations, pending deletions, completed deletions, and protected retained copies.
- Infer information from input paths, available volume/device identifiers, and embedded metadata. Do not require the operator to enumerate or label every source.
- Store observed import location separately from inferred capture device and owner.
- Record evidence and uncertainty. Missing metadata stays unknown.
- Provenance capture does not authorize background scanning or discovery of unseen copies.
- Dry-run discoveries appear in its report only, not in the persistent catalog.

### Location enrichment and retry
- Preserve exact recorded GPS coordinates independently of derived place labels.
- Prefer general-area labels over precise addresses or individual landmark labels.
- Online lookup is enabled by default for imports and dry runs, with an --offline option.
- Use Geoapify Free as the sole initial online location provider, through its HTTPS Reverse Geocoding API: https://api.geoapify.com/v1/geocode/reverse. Configure a free account and API key once; no payment details, paid upgrade, or automatic provider switching.
- Request general-area results using type=city, format=json, and limit=1. Store returned town/city, region/state, and country when available; missing fields remain unknown. Retain island/park labels if returned, but do not add landmark queries or promise natural-feature coverage.
- Limit outbound requests to at most one per second and 2,500 per day across this tool's runs, including retries. Persist the request budget across restarts and coordinate concurrent processes so each cannot spend the full allowance independently. Cache hits do not consume the request budget. This is a conservative application cap below the researched 3,000-credit/day free allowance, not a promise of provider availability. Respect provider rate-limit responses and any lower remaining quota; other account usage can consume headroom.
- At quota exhaustion, keep uncached lookups pending for a later run or metadata-only retry. Never delay preservation work until quota resets and never purchase more capacity. Honor Retry-After when supplied and use bounded backoff for transient failures.
- Persist reusable results, provider identity, retrieval time, lookup coordinates, returned source identifiers, and required provider/data-source attribution. Keep attribution in catalog snapshots and include it when derived place information is displayed or exported; document it for the future consuming application.
- Protect the API key in local configuration or an environment variable; redact it from logs, reports, and shared catalog snapshots. No automatic account creation is implied.
- Reuse cached results for exact coordinate matches and photos within 250 meters of a lookup point.
- Mark shared/general-area labels as approximate. Do not replace original coordinates with the cache lookup point or coarse label.
- Missing network access, lookup failure, and rate limiting must not block verified import or source cleanup.
- Track images/content with pending enrichment by SHA-256, retaining GPS information and lookup status.
- Provide a retry operation that adds or updates catalog location metadata only. Do not recopy images or rewrite embedded metadata.
- Offline imports preserve coordinates and queue uncached lookups for retry.

### Future application use cases
- Photos near a named landmark such as the Eiffel Tower in Paris.
- Photos near Mount Geoffrey on Hornby Island.
- Locations visited outside Kenmore during 2022, to help select Christmas-card photos.
- Enable future date filters, geographic inclusion/exclusion, matching file lists, and visited-area lists through catalog data.
- Named-place query resolution and user-facing search interaction belong to the future consuming application.
- People depicted in photos: desired future capability. Manual person labels and automatic identification remain deferred. Source ownership is not identification of a depicted person.

## Follow-up version reminder
- Upcoming specification: support separate source/archive/backup storage profiles for mixed SSD/HDD runs. Define CLI selection, persistent device identity, shared-device conflicts, resume overrides and reporting. Version 015 deliberately uses one profile for the entire run.
- Add a dedicated duplicate-detection run mode for identifying duplicate content across import batches and existing known copies.
- The [local macOS Photos workflow](#local-macos-photos-archive-plan) defines a narrower reuse rule for DSLR and Photos imports.
- This is separate from the next version's automatic within-batch consolidation.
- Duplicate detection and review do not themselves authorize deletion or consolidation; define those actions and confirmation requirements separately.
- Preserve originals, read-only protections, provenance, and exact-content approval boundaries in any future removal design.
- This reminder is recorded in this document for future version planning. No timed reminder is requested.
- Keep future blur/similarity tools modular. They flag candidates; the user decides which files are unwanted.

## Surfaced assumptions
- Inputs include DSLR cameras and phones from extended family. Other backups may exist on slower storage; inspect connected inputs during setup without assuming additional purchases or authorizing background scans.
- The estimated collection is about 3 TB before cleanup, possibly 1.5 TB afterward. Measure actual capacity and content; do not rely on projected savings.
- Cross-batch and unmanaged duplicates intentionally consume extra space until a separately approved duplicate workflow handles them.
- Monthly off-site updates leave a protection gap for new imports. Keeping originals helps but does not necessarily protect against home-wide loss.
- Cleanup based on an offline backup's verification relies on recorded evidence; it cannot establish the disconnected drive's current condition.
- Camera model alone may not distinguish devices or owners.
- Source labels and copy identifiers must remain stable enough to avoid collisions across imports and drive reconnections.
- Temporary laptop data is workspace, not a backup.

## Existing implementation and deltas
- The current Rust v0.4 build already provides full report-only dry runs, import/resume, backup, SHA-256 verification, inventories, separate cleanup with offline-backup evidence, batch-scoped deduplication, a laptop catalog with provenance and edits, catalog snapshots/recovery, tracked-copy removal, a staging benchmark, and a progress meter.
- Replace its GeoNames integration with Geoapify; implement the protected credentials, shared rolling budget, attribution, and retry policy below.
- Strengthen existing persistence, migration, snapshot recovery, metadata interpretation/preservation, storage identities, and bounded-memory processing to meet this version.
- Add standalone HTML reports, adaptive parallel processing, power handling, per-invocation timing, and explicit restoration drills.
- Existing tests and local sample verification are a baseline, not proof of next-version compliance or physical-drive readiness.

## Resolved implementation decisions — v005 revision 1
These engineering defaults complete the remaining design items. They specify required behavior, not completed implementation or validation.

### Storage, schema, and migration
- Use SQLite through rusqlite for the laptop catalog, separate job databases, and per-drive inventories. Use transactions, foreign keys, explicit schema versions, and a single writer per state directory. Do not keep the entire collection in memory.
- Model content (SHA-256 and byte length), physical copies (UUID, volume/archive identity, relative path), batches (UUID), observations/provenance, metadata corrections, verification evidence, location cache, and pending removals separately. Index hashes, batch IDs, copy IDs, and location cache candidates. Document fields and relationships for future readers.
- Preserve raw metadata evidence alongside interpreted values. Version interpretation rules. Store time instants in UTC where known, original local capture text/offset separately, and uncertainty explicitly. Never fabricate precision.
- Migrate databases transactionally with a pre-migration snapshot. Reject unknown newer schema versions without mutation. Keep legacy JSON records unchanged as recoverable history. Legacy verification is not automatically cleanup permission; require fresh verification and confirmation.
- Create catalog snapshots through SQLite's backup API, check integrity, flush the snapshot, compute its SHA-256, and publish a generation-named snapshot plus manifest. Keep the latest two verified generations per drive. Never overwrite the only good snapshot before its replacement is verified.
- A manifest records schema version, generation, creation time, catalog identity, file length, checksum, and archive identity. Recovery verifies the manifest/checksum and SQLite integrity before installing a recovered working catalog. Preserve an existing working catalog rather than overwriting it silently. Old removal approvals remain inert audit history.

### Metadata extraction and capture-date precedence

Use read-only ExifTool structured JSON with explicit groups and record its version. Preserve all raw candidates. For photos prefer EXIF DateTimeOriginal with associated offset/subseconds, then XMP DateTimeOriginal, then explicit digitization/capture creation fields. For video prefer explicit-offset capture fields over eligible container creation evidence. Apply V016 normalization and deterministic conflict resolution below; unknown local timezone does not make a UTC-only timestamp a local capture date.

### Date evidence policy — reconciled V016 revision 1

The authoritative five-rank policy in Version 016 below replaces the earlier suggestion-only folder and filesystem policies. Automatic selection does not prove capture time. Preserve BMP and MXF as media even when extraction is unavailable, then apply eligible fallbacks. MXF FilePackage creation alone remains insufficient capture evidence. No automatic historical timezone repair or host-timezone substitution is permitted.

The report evidence identifies the selected field, recorded zone evidence, and
whether capture remains unresolved. Preserve BMP and MXF as media even when
extraction is unavailable. Parsing uses ExifTool's structured output; adding a
second EXIF/MXF parser is not a release requirement without demonstrated coverage
or performance benefit and cross-parser equivalence tests. Vendor-specific repair
requires representative fixtures. Historical timezone repair remains a separate
catalog correction feature; it must not silently move archive paths.

### Stable identities and destination collisions
- Generate a durable batch UUID once. Resume uses that same UUID; a new explicit import creates a new batch.
- Freeze planned relative paths in the job before copying. Within a batch, choose a deterministic representative for exact duplicates using stable source-relative path ordering while preserving every observation.
- Try the agreed date/device path. For occupied paths or distinct files colliding there, add a source subfolder containing the stable batch ID and source-parent identifier. For non-media collisions, place the original relative tree beneath that source subfolder in Other Files/. Never change the basename or overwrite unmanaged files. Persist full identifier mappings and extend any shortened identifier on collision.
- Match archive and backup identities using both an application archive UUID and available stable filesystem volume identity, not mount paths or device numbers alone. Drive relocation requires identity verification. Ambiguous/cloned identities block mutation until explicitly rebound; do not guess.

### Copy durability, filesystem metadata, and cleanup evidence
- Stream copies to unique partial paths on the destination filesystem, flush, read back and SHA-256 verify, then publish without replacement of an occupied path. Record publication/verification transactionally with restart reconciliation. A partial file is never eligible for backup or cleanup.
- Retain original filename bytes where supported; report unsupported filenames, links, special files, or filesystem limitations individually rather than silently omitting them. Do not follow symlinks outside the requested input tree. Report symlinks as unsupported in this release rather than dereferencing and losing link semantics.
- Preserve embedded EXIF and other embedded metadata without rewriting file bytes; whole-file SHA-256 verification covers these embedded fields.
- Preserve meaningful filesystem metadata separately: creation/modification timestamps, Finder tags/comments, extended attributes, resource forks, permissions, ownership, and ACLs where present. Record source values, supported precision, and platform limitations. Access time and filesystem-maintained identity/change counters are observational fields, not a promise of exact restoration; document any other exclusions explicitly.
- Preserve required filesystem metadata natively where supported. Where a destination cannot represent it, a separately verified, restorable companion file is authorized. Both archive and backup must retain the required metadata, including all provenance-specific variants when identical bytes consolidate within a batch. Bind companion records to exact content and source/copy identities.
- Test restoration of required metadata before accepting companion preservation as sufficient for source cleanup. If required metadata cannot be preserved, verified, or restored, retain the original and mark cleanup blocked for that item. Do not claim byte-only verification proves complete preservation. Record platform-specific limitations in reports.
- Verification evidence records content hash/length, copy UUID, batch UUID, archive/volume identity, relative path, verification time, and observed file identity/change markers. Full SHA-256 readback is required for a verification event; size and mtime alone do not establish it.
- Invalidate evidence upon known modification, missing/corrupt copy, approved removal, inventory reset, identity mismatch, or failed verification. Unknown offline condition is disclosed, not treated as freshly verified. The agreed offline-backup policy remains: valid recorded evidence may suffice while the backup is disconnected.
- Before source cleanup, freshly hash connected source and main archive and recheck identities/change markers immediately before deletion. If either changes, do not delete. Bind confirmation to the frozen list, exact content, and copy identities. After an interruption, revalidate each remaining candidate. State recovery always requires fresh verification and confirmation; it never reactivates old authority.

### CLI and dry-run report lifecycle
- Retain existing command names where compatible: init, dry-run, import, resume, backup, cleanup, verify, status, catalog-edit, catalog-show, catalog-snapshot, catalog-recover, location-config, retry-locations, remove, sync-removals, migrate-legacy, relocate, and benchmark. These are maintenance operations, not photo search.
- Require --state for a laptop-local directory outside inputs and archive roots. Use --source, --destination, --batch, --report and --offline consistently. Reject overlapping source/destination/state/report locations that could recursively ingest generated output or alter source data.
- Dry run defaults to one standalone HTML report at <state>/reports/<batch>.html, with embedded structured data, summary, searchable/collapsible proposed tree, duplicate/collision details, capacity estimates, warnings, and failures. --report overrides the path. A destination is optional. Report output must be escaped safely, self-contained, and not fetch external resources.
- Interrupted dry runs retain only their dedicated temporary resume records. On completion, atomically publish and verify the report, then remove those temporary records. Failure to finish report publication preserves resumable records. Do not update catalog or inventories during dry run. The separate location cache/queue and shared network budget may be updated.
- Do not promise a full copied file resumes mid-byte: safely retry an interrupted file while retaining completed verified files. All workflow stages must recover without falsely marking partial work complete.

### Geoapify operational details
- Replace the v004 build's GeoNames integration with Geoapify; no automatic GeoNames fallback. Use GEOAPIFY_API_KEY or a protected local secret file, never a command-line value that leaks into process listings. No configured key means pending enrichment with a clear setup message, not import failure.
- Use English labels (lang=en), city-level JSON results, and record optional provider fields without treating missing town/region as an error. A valid empty response is no-match, not a made-up label. Preserve exact GPS and user corrections independently.
- Enforce at most 2,500 outbound attempts in any rolling 24-hour window, rather than assuming an undocumented provider midnight reset. Reserve each attempt durably before sending it; count uncertain sends and retries. Enforce one request per second. Coordinate using a shared locked ledger for the configured account on this laptop; use one enrichment laptop/account configuration. Do not claim to account for unrelated clients' usage.
- HTTP 429 honors Retry-After; absent a header, pause requests for this run and leave work pending. Authentication failures pause until configuration is corrected. Timeouts/5xx use up to three attempts per run with 2-second then 10-second backoff plus jitter; all attempts count. No long wait holds up file preservation. Separate enrichment from the copy worker.
- Cache successful results persistently with provider, endpoint parameters, language, source attribution, query point, and timestamp. Prefer exact coordinate hits; otherwise use the nearest original successful lookup point within 250 meters, with a stable tie break. Do not chain approximate hits to extend coverage. Keep approximate labels marked and original GPS unchanged. Do not merge known conflicting country/region evidence.
- Successful results have no automatic refresh in this version. User corrections are not overwritten. No-match responses retry only on explicit refresh or after 30 days; failed requests are not successful cache entries. Offline imports may reuse existing cache but issue no requests. Metadata retries do not copy files or change archive folders.
- Include Geoapify attribution and supplied underlying data-source attribution in catalog metadata, snapshots, reports/exports displaying derived labels, and future-app schema documentation. Validate representative public urban/rural/island coordinates once a key is configured; no account or live lookup is required merely to finalize this spec.

### Readiness checks and restoration schedule
- Before real import, inspect connected drives read-only for identities, filesystem, writability and free space. No formatting or repartitioning is authorized. Plan required bytes including cross-batch copies, partial-file overhead, catalog snapshots and metadata. Stop safely on insufficient space; never delete to make room automatically.
- Release checks cover batch-local versus cross-batch duplicates, unmanaged collisions, changed originals, offline-backup evidence, read-only retention, dry-run nonmutation, rate budgets across restarts/processes, catalog recovery, and metadata-only retry. Inject full-disk, read-error, termination and disconnect failures at copy, publish, verification and deletion boundaries.
- Use large generated catalogs to test bounded memory and resume behavior; do not equate synthetic scale tests with a verified 3 TB real archive. Physical-drive tests and provider result validation must be reported separately as passed, failed, or not run.
- Verify every new copy during import/backup. At each monthly backup, check inventory identities and newly copied content. Provide an explicit restoration-drill command that selects and restores samples to a temporary folder: at least one photo, video, non-media file and metadata-bearing file where present, plus catalog recovery. Hash restored files, verify restored metadata, and record results. Keep the entire drill within the 10 GB temporary limit; report categories that cannot be tested within it.
- The operator opens representative restored files and confirms that they look right; record this separately from automated verification. Ordinary backup reports outstanding drill obligations without automatically launching applications. Status flags overdue monthly drills and annual verification. This cadence creates no recurring automation.
- Run a complete resumable checksum sweep of both drives at least annually, separately from monthly incremental work. Record verification dates and surface overdue checks in status; no recurring automation is created by this specification.

## Adaptive parallel processing

### User-selected modes
- Provide --performance balanced|maximize on dry-run, import, resume, backup, and verify; balanced is the default. Persist the selected mode in the job and permit an explicit override on resume.
- Balanced keeps the computer responsive for everyday work. Maximize targets higher sustained throughput, suitable for unattended overnight use. Neither mode relaxes verification, durability, deletion confirmation, staging, or provider limits.
- Automatically choose concurrency based on available CPU capacity, memory pressure, and observed storage throughput. Provide optional advanced overrides --hash-workers, --metadata-workers, and --copy-workers, each a positive integer. Overrides remain subject to memory, storage-identity, and safety constraints; report any effective limit rather than silently ignoring the request.

### Bounded pipeline and storage-aware scheduling
- Separate enumeration/planning, hashing, metadata extraction, copying, readback verification, and catalog updates into bounded stages with backpressure. Determine within-batch duplicate relationships before copying affected content, as required by the existing plan.
- Use bounded worker pools; never spawn one thread/process per file or enqueue an unbounded collection. Stream file contents, cap metadata subprocess count, and avoid retaining entire files in memory. Keep one serialized database writer per state directory while workers send bounded results to it.
- Coordinate read and write activity per physical device where identifiable. Different partitions on the same disk do not imply independent I/O capacity. Use the run-wide --storage-profile ssd|hdd setting, default ssd even when media type is unknown. The hdd profile permits one heavy I/O operation per physical device, including verification reads. The ssd profile permits bounded trials and increases concurrency only when measured throughput improves without excessive latency or memory pressure. Unknown topology does not establish independent devices.
- Auto tuning may use short measurements during requested work; do not perform unsolicited large writes, scan unrelated folders, or benchmark source media destructively. Preserve useful completed work while lowering concurrency.
- CPU-heavy metadata processing may overlap disk work when resources permit. Do not add redundant simultaneous reads of the same file merely to occupy workers. Source hashing during copying must not eliminate the independent destination readback verification requirement.
- Treat 10 GB as the aggregate staging limit across all workers, including partial staged files, not a per-worker allowance. Fall back to direct streaming for oversized files and reserve free-space headroom. The persistent catalog is not temporary staging.
- Keep Geoapify requests in a separate queue with the existing shared one-request-per-second and rolling daily budget. Maximize never raises network quotas. Enrichment delays must not stall archive preservation.
- Destructive operations remain serialized with exact-copy revalidation and per-batch confirmation. Parallel processing never implies permission for unattended source cleanup or unwanted-file removal.

### Power behavior
- On macOS, maximize acquires a process-scoped idle-sleep assertion while the job has active work and the laptop is connected to AC power. The display may sleep. Release the assertion on completion, pause, cancellation, or process exit. Do not change permanent system power settings.
- If the laptop switches to battery, release the assertion and use balanced resource limits automatically. Preserve the requested maximize setting and restore it on AC power while the job is active. Report requested and effective modes.
- Do not override lid closure, explicit system sleep, thermal protections, or OS power management. If interrupted by sleep or power loss, use the normal durable resume path. Balanced mode does not keep the computer awake by default.
- These requirements apply to the macOS first release. Other operating systems may report that sleep prevention is unsupported; they must not falsely claim it is active.

### Observability and acceptance
- At the end of every processing invocation, print a run summary containing status (completed, failed, or interrupted), human-readable start time, human-readable stop time, and elapsed wall-clock duration. Example: Started: October 11, 2026 at 8:14:03 PM PDT (UTC−07:00); Stopped: October 12, 2026 at 2:26:48 AM PDT (UTC−07:00); Elapsed: 6 hours, 12 minutes, 45 seconds. Include the date and timezone/UTC offset on both timestamps so overnight runs and daylight-saving changes are unambiguous.
- Measure elapsed duration with a monotonic clock, independent of system-clock corrections; record start/stop timestamps separately. Count waiting, throttling, pauses within the invocation, and sleep where supported as elapsed wall-clock time, not CPU time. Use a suspend-inclusive elapsed clock on macOS. Persist timing fields in the job/report and include the summary even when there are zero files or a handled error.
- A resumed invocation gets its own start, stop, and elapsed summary. Keep earlier invocation timing records separate; do not describe time while the program was not running as this invocation's runtime.
- On graceful cancellation, save progress and emit the interrupted summary. A forced kill or power loss cannot emit a final summary: on resume, mark the prior invocation uncleanly interrupted, report its last checkpoint as last observed activity, and leave the exact stop time unknown rather than inventing one. Dry-run timing belongs in its final report; temporary timing state is removed with its resume records.
- Preserve the compact live status line and print the requested mode once at startup. Record effective mode, stage worker counts, reliably observed bottlenecks, staging usage and tuning reasons in saved diagnostics; report power-related mode changes as discrete events. Keep logical files/bytes distinct from instrumented I/O in summaries. Show planning/finalization as its own phase after file processing, rather than leaving an apparently completed hash meter running.
- Record tuning changes and reasons in job diagnostics without logging secrets. Use the selected storage profile when media type is unknown; retain bounded resource limits and cautious physical-device grouping when topology is unknown. Exact initial worker counts and tuning thresholds are implementation choices to validate, not additional user questions.
- Verify identical planned placement, batch-local deduplication, hashes, provenance, and cleanup eligibility across serial, balanced, and maximize executions. Planning must remain deterministic despite out-of-order worker completion.
- Test bounded memory/queues, aggregate staging capacity, concurrent filename publication, database contention, interruption/resume with workers in flight, AC-to-battery changes, and sleep-assertion release. Use test doubles for power events where needed and distinguish simulated tests from real hardware tests.
- Compare throughput and responsiveness on representative SSD, explicit HDD-profile and unknown-topology cases. Maximize is not required to use every core or worker when the disk is the bottleneck; it must avoid increasing concurrency when that reduces measured useful throughput.

## File health, related assets, and portable metadata
These three additions were accepted together by the user. They are required in the next implementation target, not merely future suggestions. Reference projects inform the design; no dependency on their code or automatic installation is implied.

### Resumable file health checks
- Add a separate health-check CLI mode for selected managed files/batches or an explicitly selected source folder. Preserve every original, including damaged or unsupported files. Health findings never authorize deletion, renaming, or repair.
- Distinguish content readability from copy integrity: SHA-256 equality proves the copied bytes match, not that the source was a valid image, document, or movie. Health checks supplement verification and restoration drills; they do not replace either.
- Record passed, suspected-damage, unsupported, or inconclusive per file with exact content hash, checker/version, check depth, timestamp, and diagnostic. A header-only check must never be described as a full decode. Unsupported formats and missing tools are not corruption.
- Check recognized images by decoding, supported structured documents/archives by parsing or integrity testing, and media using locally available validators. Provide quick and full depth for video/audio where supported; full video checks decode the stream, while quick checks inspect container/stream structure. Document the actual supported formats and do not promise universal validation.
- Use bounded local worker processes, time/resource limits, no network retrieval of embedded references, and the same performance/power/timing framework as other long-running processing. Cache results by content hash plus checker/version/depth; resume without repeating compatible completed checks. Validate that the file remains unchanged during inspection.
- Explicit health checks of unimported source folders retain a separate laptop health-check cache and readable report. Resume and reuse compatible checks for unchanged content without adding the files to the archive catalog or establishing cleanup eligibility. Import dry runs remain report-only.
- Continue after individual failures and produce a readable health report with source/copy locations. Store persistent findings in the catalog only for normal managed operations; dry run remains report-only and does not silently run a full health scan.
- Known suspected-damage findings require an additional explicit acknowledgment for the flagged files before source cleanup, even when both preservation copies match. This supplements the existing exact-file deletion confirmation and never weakens preservation requirements.
- Suspected damage remains a review flag, not automatic cleanup permission or a declaration that a file is worthless. Do not make a new health-check pass mandatory for every source cleanup; existing verified-copy and metadata-preservation requirements still govern cleanup. Reports and cleanup confirmations must display known health warnings.

### Related-file associations
- Add catalog asset groups linking physical/content records for Live Photo still/video pairs, RAW/JPEG pairs, and pre-existing descriptive sidecars such as XMP. Each component retains its own content hash, copy identity, provenance, and verification status. Related does not mean duplicate.
- Prefer embedded relationship identifiers for strong matches. Shared basename is only a candidate within the same source folder/batch with compatible types and corroborating metadata; do not join unrelated IMG_0001 files from different devices. Record relationship type, evidence, confidence, and unresolved candidates. Allow catalog corrections without rewriting originals or moving existing archives automatically.
- Detect associations before final path planning. For confident relationships, keep newly imported components together under the capture asset's planned date/source folder, preserving all original filenames. An associated sidecar without a capture date follows its media item rather than Other Files/. Unassociated non-media files retain the existing Other Files/ rule. Conflicting credible capture dates remain visible; apply V016 ranking to each asset without overwriting underlying evidence to force grouping. Conflicting relationship evidence still prevents an unsupported association.
- Distinguish pre-existing photo sidecars from the archive-generated filesystem metadata companions. Preserve both. Do not overwrite an incoming XMP sidecar with generated descriptive metadata.
- Keep ambiguous components independently preserved and reported; missing partners do not justify dropping files. Record whether a group is complete, partial, or uncertain based on known components, not an assumption that all possible source devices have been scanned.
- Import, backup, health reports, and restoration drills show group relationships and missing components. Restoration of a selected grouped asset includes known required components within the staging limit or reports that the group cannot fit.
- Before source cleanup or deliberate removal, show if the selected list would separate a known group. Let the user keep the group, explicitly remove the selected components, or explicitly include additional listed components. Never expand a prior approval silently; all added copies require explicit confirmation. Keep disconnected approved copies pending as before.
- Keeping distinct related sets together takes priority over within-batch consolidation. For example, retain both copies of an identical photo when each belongs with a different editing sidecar. This does not permit cross-batch consolidation or turn edited variants into exact duplicates.

### Portable descriptive metadata exports
- Add an explicit metadata-export CLI mode scoped by batch or selected catalog records, with --destination and format xmp|json|both. Every XMP export includes a complete schema-versioned JSON companion and manifest; xmp and both therefore include JSON. JSON-only export remains supported. CLI help must make this behavior explicit. Use a new output folder outside source/archive roots by default; never modify media files, existing input sidecars, or filesystem-preservation companions. Refuse name collisions rather than overwrite silently.
- Provide CLI editing of tags and corrected capture dates, with retained correction history. Tags and capture-date corrections are shared by content hash across identical copies; ownership remains specific to each provenance record. These edits never rewrite originals or move archive files.
- Preserve incoming sidecar values as source-attributed observations, including conflicting values and evidence. Explicit user catalog corrections take priority; imports never silently overwrite those corrections.
- Export user descriptions, tags when present, and corrected capture dates using documented standard XMP properties where supported. Preserve known timezone/precision; do not fabricate offsets or introduce face/person labeling features deferred elsewhere in the spec.
- Always support a documented, schema-versioned JSON export for all catalog information relevant to the selected records: original and corrected descriptive fields, hashes, physical copy references, provenance/history, associations, source/device labels, geographic labels and attribution, uncertainties, and health results. Do not export API keys, credentials, or active deletion permissions.
- A manifest maps each exported record/sidecar to exact content identity and selected physical-copy/provenance records. Shared descriptions may be exported by content identity; differing source-owner information remains attached to its provenance record rather than flattened into a single owner.
- Clearly distinguish source observations, user corrections, and derived metadata. XMP fields without a faithful mapping remain in JSON, with export warnings rather than silent loss. Dates corrected in the catalog do not change archive paths during export.
- Exported sidecars are portability artifacts, not proof that media has been backed up or verified. Include attribution required for derived Geoapify data. Mark local paths/GPS as private information in export documentation; do not publish or upload exports automatically.
- Exports are deterministic for a fixed catalog snapshot apart from explicit generation timestamps. Validate JSON schema and XMP parsing and test round-trip field interpretation with an independent compatible reader. Reading arbitrary metadata exports back into the live catalog is not automatically included; catalog snapshot recovery remains the restoration mechanism.

### Acceptance and reference projects
- Test a valid file, truncated/corrupt file, unsupported format, checker timeout, quick-versus-full media check, interruption/resume, and unchanged original bytes.
- Test complete/partial Live Photo and RAW/JPEG sets, ambiguous reused basenames, pre-existing XMP, different metadata variants, conflicting dates, and deletion confirmations that do not silently expand to partners.
- Test Unicode descriptions, missing dates/offsets, duplicate content with different owners, provenance-specific fields, export collisions, attribution retention, redaction of secrets/permissions, and XMP/JSON field coverage.
- Retain no-thumbnail and separate-search-application scope. These features enrich the CLI/catalog and preservation workflow; they do not add a photo browsing UI.
- Inspiration: Czkawka validation tools https://github.com/qarmin/czkawka/blob/master/instructions/Instruction_Core.md ; PhotoPrism stacks https://docs.photoprism.app/user-guide/organize/stacks/ ; Immich XMP handling https://docs.immich.app/features/xmp-sidecars/ ; digiKam metadata settings https://docs.digikam.org/en/setup_application/metadata_settings.html .

## Version 008 — generated-file exclusions and resilient metadata extraction

This section supersedes earlier “every file” language only for the explicit skip
policy below. All other regular files remain included, regardless of extension.

### Versioned skip policy 1

Evaluate exclusions before opening content, hashing, ExifTool extraction, association
detection or copy planning. Enumerate regular files and measure their logical byte
lengths using filesystem metadata. Skipped files are left at their source; do not
copy, import, deduplicate, back up, delete or grant cleanup eligibility to them.
No bulk cleanup of skipped files or their containing folders is authorized.

| Scope / matching | Excluded files | Reason |
|---|---|---|
| Exact basename, ASCII case-insensitive | `Thumbs.db`, `Thumbs.db:encryptable`, `ehthumbs.db`, `ehthumbs_vista.db` | Windows thumbnail caches |
| Exact basename, ASCII case-insensitive | `desktop.ini` | Windows folder display settings |
| Exact basename, ASCII case-insensitive | `.picasa.ini`, `Picasa.ini` | Explicit user exclusion of Picasa application metadata |
| Exact basename, case-sensitive | `.DS_Store`, `.localized`, `.LSOverride` | macOS folder display/localization settings |
| Exact basename, case-sensitive | `.directory` | KDE folder settings |
| First directory relative to selected source, exact case | `.Spotlight-V100/`, `.fseventsd/` contents | macOS index and filesystem-event data |
| Exact directory components anywhere below source | `.cache/thumbnails/` contents | freedesktop thumbnail cache |
| Exact directory components anywhere below source | `.thumbnails/normal/`, `.thumbnails/large/`, `.thumbnails/x-large/`, `.thumbnails/xx-large/`, `.thumbnails/fail/` contents | Legacy thumbnail cache |
| Under consecutive `Microsoft/Windows/Explorer/` components, ASCII case-insensitive | `thumbcache_*.db`, `iconcache_*.db` | Windows Explorer caches; wildcard is confined to this path context |

These are archive policy choices, not a claim that every generated file is
worthless. In particular, Picasa INI files may contain unapplied edits, captions,
tags or other photo metadata. The user explicitly requested their exclusion;
reports must identify this as metadata intentionally not preserved, rather than
calling it a harmless cache. Existing image bytes are not changed or rendered to
apply omitted Picasa edits. Existing originals/backups under `.picasaoriginals/`
remain included.

Do not copy general Git ignore templates wholesale into an archival exclusion
policy. Do not blanket-skip hidden files, `*.ini`, `*.db`, `*.tmp`, backup files,
shortcuts, installers, generic cache-named folders or files merely named thumbnail.
Retain XMP/AAE, PSD and video project files, and unknown formats. Retain AppleDouble
`._*`, `.AppleDouble/` and `__MACOSX/` because they can carry resource forks and
filesystem metadata. Retain Trash/Recycle Bin, revision-history, lost+found and
backup trees: they can contain the only surviving personal files. A separately
matched listed cache file inside those trees may still be excluded by its rule.

Record the selected skip-policy version in each new job. Freeze that policy for
resume; do not silently change existing plans, delete previously imported caches,
or expand/revoke prior approvals. Pre-policy jobs keep their original inclusion
behavior; start a fresh batch/dry run to use policy 1. Unsupported future policy
versions must be rejected. Explicit source-folder health scans keep their existing
all-file inspection scope; managed health, backup and cleanup use included records.

### Skip accounting and summary reporting

- Report discovered regular-file count, included count, skipped count and skipped
  total logical bytes, with a readable MiB equivalent. Distinguish these from
  within-batch duplicate consolidation, failed files, reused copies and health
  findings. The scanned count equals included plus skipped when traversal succeeds.
- List every skipped source-relative path, byte length and matched reason, with
  per-reason counts and byte subtotals. HTML may collapse details; plain-text
  reports must retain the same facts. Escape paths and reasons in HTML.
- Exclude skipped bytes from proposed archive/backup space. Do not claim these
  bytes are backed up, verified or safely deletable. Logical file lengths are not
  allocated disk usage; hard links are counted per discovered pathname.
- Enumerate cache-directory contents to measure them; do not report a pruned
  directory as zero bytes. Unreadable directories/files remain explicit scan errors
  and make totals incomplete. Do not follow symlinks or change source permissions.
- Keep skip records durable and bounded through SQLite; resumption must not double
  count. Successful dry runs remove their temporary records after final report
  publication; the report is still their only lasting output.

### Metadata-extraction errors must not prevent byte preservation

- Separate byte readability/hash results, descriptive metadata extraction, format
  health, and filesystem-metadata preservation into distinct outcomes.
- Once an included source hashes successfully, retain its SHA-256 even if a later
  step fails. Never label a successfully read/hash-verified file “unreadable” merely
  because ExifTool rejects its format.
- A per-file ExifTool error, unsuccessful extraction or malformed extraction result
  creates a prominent metadata-extraction warning with original diagnostic and
  tool/version evidence. Continue planning/import/backup of readable stable bytes.
  Preserve partial extracted evidence, but do not trust incomplete capture/GPS
  interpretation for placement/enrichment. Recognized media goes to Needs Date
  Review; other files retain Other Files placement.
- Expected unknown-file-type results for ordinary non-media are not corruption.
  Missing/unlaunchable ExifTool remains a clear dependency failure, with any
  successfully computed checksum retained. Actual read errors, changing files,
  checksum mismatches, unsafe paths and filesystem-metadata preservation failures
  retain their existing failure behavior.
- Import stores unresolved extraction findings as `inconclusive` with checker
  `exiftool-metadata` and depth `metadata-extraction`. This does not assert damaged
  media or a successful decode. Include the warning in catalog exports and reports.
- Before source cleanup, unresolved metadata-extraction findings require the same
  extra exact-file/finding acknowledgment used for health warnings, followed by the
  separate exact deletion confirmation. Both verified copies, restorable filesystem
  metadata and read-only protection still apply. A warning never authorizes deletion.
- Retry failed extraction on resume even when content is unchanged. Never move a
  frozen archive placement or overwrite a user correction merely because a later
  extraction succeeds. Historical observations remain attributable.
- Summaries distinguish metadata-extraction warning counts from true preservation
  failures. Completion with warnings must be apparent; no implication of healthy
  media follows from a successful preservation plan.

### Acceptance tests and next-run evidence

- Mixed folders: included photos/documents, each exact basename rule, nested caches,
  same-named non-cache contexts, Picasa metadata, and retained XMP/AppleDouble/Trash.
- Correct per-path/per-reason byte totals; skipped files do not enter the catalog,
  inventories, associations or cleanup candidates. Backup copies included files only.
- All-skipped inputs, repeat/resume counting, pre-policy resume, HTML escaping and
  unreadable-path diagnostics; originals remain unchanged.
- Synthetic ExifTool rejection with a successful SHA-256: planned fallback path,
  warning, actual verified import/backup, retained diagnostic, and cleanup blocked
  unless both preservation prerequisites and the extra acknowledgment are satisfied.
- Recheck the reported GoPro files in a fresh source-only dry run after the fix;
  their readable bytes should now receive a plan without claiming playable video.
- A fresh version 008 report must identify its executable/build version and selected
  skip policy. Old version 004 reports are not evidence about maximize performance.

### Research sources and deliberate boundaries

Sources consulted 2026-10-11; inclusion rules above are project decisions:

- Microsoft thumbnail-cache documentation: https://github.com/MicrosoftDocs/sdk-api/blob/docs/sdk-api-src/content/thumbcache/nn-thumbcache-ithumbnailcache.md
- Microsoft Desktop.ini documentation: https://learn.microsoft.com/en-us/windows/win32/shell/how-to-customize-folders-with-desktop-ini
- Apple on Finder .DS_Store behavior: https://support.apple.com/en-ie/102064
- freedesktop thumbnail-cache location: https://specifications.freedesktop.org/thumbnail/latest/directory.html
- GitHub OS ignore references (reviewed selectively, not adopted wholesale): https://github.com/github/gitignore/blob/main/Global/Windows.gitignore ; https://github.com/github/gitignore/blob/main/Global/macOS.gitignore ; https://github.com/github/gitignore/blob/main/Global/Linux.gitignore
- Primary Picasa metadata-extractor examples showing INI edits/face metadata: https://github.com/vosbergw/metaSave
- Google Picasa editing/saving behavior: https://support.google.com/picasa/answer/156342?hl=en

## Remaining execution gates — not unresolved product decisions
- The build must implement and test these choices; specification completion is not implementation completion.
- Actual drive formats, free space, stable identities, and filesystem metadata support must be measured when drives are connected.
- A free Geoapify key must be configured before live quality/attribution checks; mock-based tests can run beforehand.
- Validate migrations against the actual existing implementation and retain recoverable pre-migration copies. Resolve any incompatible legacy facts explicitly rather than silently weakening v5.

Technical references: SQLite snapshot API https://www.sqlite.org/backup.html ; Geoapify endpoint/fields https://apidocs.geoapify.com/docs/geocoding/reverse-geocoding/ ; pricing https://www.geoapify.com/pricing/ . Date precedence, rolling budgets, report format, and restoration cadence above are project design choices, not provider promises.

## Out of scope
- User-facing photo search or browsing in the archive CLI.
- Thumbnails in this version.
- A graphical interface in this version.
- Automatic aesthetic deletion decisions.
- Face processing, photo uploads, or automatic identification of people.
- Manual labels for people depicted, pending a later review workflow.
- Automatic duplicate consolidation across import batches or unmanaged destination folders.
- A separate copied-sample preview mode.
- Modification or deletion of read-only reference copies.
- Buying a third drive, adding cloud backup, or using paid location services.

## Version 005 provider decision and sources
Decision: Geoapify Free; user accepted free-account setup, general-area labels, one request/second, a 2,500-request daily cap, persistent caching with 250-meter approximate reuse, nonblocking pending work, attribution, and no paid or automatic provider fallback.

Official documentation reviewed 2026-10-11:
- Pricing and free production use: https://www.geoapify.com/pricing/
- Storage/caching permissions: https://www.geoapify.com/products-and-services/
- Reverse-geocoding endpoint and available fields: https://apidocs.geoapify.com/docs/geocoding/reverse-geocoding/
- Terms: https://www.geoapify.com/terms-and-conditions/

GeoNames API/downloads were considered but are not an implemented fallback. LocationIQ free caching, OpenCage testing-only access, and public Nominatim bulk restrictions made them less suitable for this workflow. The research and decision trail is preserved in drafts/005-metadata-options.md. Provider terms may change; stop enrichment and report any incompatibility rather than silently adding costs or switching services.


## Version 009: background location cache
- Dry runs preserve source files and archive/catalog state. They may persist exact GPS coordinates, approximate place results, attribution, and deferred lookup work in state/location-cache.sqlite. This exception survives removal of temporary dry-run progress records.
- A dedicated background network worker consumes a durable SQLite queue while file processing continues. A bounded, coalesced wake channel prevents an in-memory backlog. Never hold a database transaction while waiting for HTTP.
- Deduplicate identical coordinates and reuse results within 250 meters of the original lookup center. Do not chain approximate centers. Original photo GPS remains unchanged.
- Default dry-run budget: 20 outbound attempts per invocation, including retries. --max-location-requests N changes this cap; zero permits cache reuse without HTTP. Existing shared laptop limits of 1 request/second and 2,500 attempts per rolling 24 hours still apply. No paid upgrade.
- Complete eligible queued work within the invocation budget before publishing the report. Retain deferred work for future dry runs or retry-locations, including when no catalog exists. Older pending requests share the invocation budget.
- --offline populates the pending queue and reuses available cache entries without HTTP. Missing credentials, provider failures, and rate limits leave work pending and do not fail file planning.
- Reports include unique coordinate counts, cached/no-match/pending counts, invocation HTTP attempts, deferred reasons, and available approximate place labels with attribution. Counts describe coordinates, not number of photos; attempts may include earlier queued work.
- Import and catalog location retry reuse the dry-run cache. Cache entries do not establish imported, backed-up, or cleanup-eligible status.
- Preserve existing persisted offline settings when resuming old jobs. The API key remains outside cache and reports.
- Validation uses synthetic coordinates and local/offline fixtures; no family coordinates are sent during development.


## Version 010: runtime improvements and final accounting

### Intent and runtime evidence
Improve throughput based on the live sample of PID 84409 on 2026-10-11, and make the final summary explain both the files handled and the local storage consumed by a run. The five-second sample showed the main thread mostly waiting for file workers, metadata subprocess waits, and idle location work. It does not establish an entire-run bottleneck or a measured speedup. Source inspection confirmed batch barriers and a new ExifTool process for each file.

### Requested performance changes
- Continuously feed the bounded file-worker pool: replenish available capacity as each result completes instead of waiting for every file in a small batch. Preserve bounded memory, backpressure, cancellation, resumability, and deterministic destination/deduplication decisions regardless of completion order.
- Reuse a bounded pool of persistent ExifTool processes rather than launching one per file. Isolate responses by request, handle subprocess failure and restart, drain output safely, and shut down children on completion or cancellation. Preserve per-file metadata error reporting and existing preservation guarantees.
- Keep worker limits and adaptive performance behavior. Do not increase HTTP concurrency based on this sample; location work remains independent and subject to existing budgets.
- Validate output equivalence and measure throughput on comparable fixtures before claiming an improvement. Include mixed file sizes, a slow file, failed metadata extraction, cancellation, and restart cases.

### Requested final summary
- Extend the existing end-of-invocation timing/status summary with total files processed and total bytes.
- Include file counts and byte totals by major content category, including Image, Document, Video, and Text, based on content identification compatible with the `file` command. Preserve distinctions for Audio, archives, other binary data, and unknown/unreadable files so totals reconcile.
- Show local state-file sizes before and after the invocation and signed byte deltas, plus overall totals. Include created and removed files and allow negative deltas when temporary state is cleaned up.
- Publish these figures when a run completes, fails, or is gracefully interrupted; explicitly identify partial accounting. Forced termination cannot guarantee a final printed summary.
- Preserve the shortened live status line. These totals belong in the final summary, not every progress update.

### Confirmed reporting definitions
- Confirmed counting: show only files processed during the current invocation and their logical source bytes, counting each source path once. On resume, exclude work completed in earlier invocations; do not add cumulative batch totals. Show skipped and failed files separately from successfully processed files. Do not count repeated reads, hashing, retries, companion creation, or backup copies as additional source files/bytes. Actual I/O and bytes copied are separate measures if displayed.
- Confirmed types: identify content rather than rely on filename extensions, using Image, Video, Audio, Document, Text, Archive, Other, and Unknown. PDFs and Office files are Document; plain text, CSV, JSON, and source code are Text. Map content identification compatible with `file` into these mutually exclusive groups, preserving counts and bytes that reconcile with invocation totals. Choose the `file`/libmagic integration during implementation without introducing per-file process startup overhead that cancels the ExifTool improvement.
- Confirmed state scope: report the configured state directory plus this tool's shared Geoapify budget database separately. Include SQLite journal/WAL/SHM files and temporary job files. Measure logical on-disk file lengths; record snapshots at invocation start and after normal cleanup/database closure where practical. Label shared-ledger changes as observed deltas, since another run may contribute. Do not print credential contents or include the key file in the listing.
- Confirmed presentation: print compact terminal totals and include the detailed state-file table and category totals in the saved report. Show before size, after size, and signed change, including temporary files created or removed. The terminal need not list individual state files. Report files outside the state directory and archive photo storage are excluded from state accounting. During implementation, arrange report finalization and cleanup so the saved report reflects the documented end snapshot; disclose any files still awaiting cleanup instead of presenting an intermediate snapshot as final.

### Clarification status
The user confirmed invocation-only processing totals, the eight content categories, and storage scope/layout (terminal totals with individual file details in the saved report). Use logical file sizes as specified above; label them clearly rather than implying allocated disk usage. No remaining user decisions block implementation.

### Metadata/device/Synthetic behavior — reconciled v011/v012

- Read standard capture fields and explicit Canon/Nikon/QuickTime timezone tags.
  Numeric Canon/Nikon offsets are minutes. Standard OffsetTimeOriginal takes
  precedence; preserve conflicts, reject invalid values and apply V016 date selection without inventing offsets.
- Preserve recorded Make/Model. Software naming iPhone, iPad or Android may supply
  a broad family hint, marked as unverified capture hardware. A creator's name,
  editing application, GPS result or generic filename cannot establish ownership
  or an exact device model.
- Explicit `CBOR:Title = Generated Image` supports Synthetic classification.
  Missing EXIF, missing GPS, arbitrary titles and file sizes do not prove generation.
  Synthetic has no inferred capture device/date and has its own summary category.
- Unknown device and unknown date are independent. Known-date/unknown-device media
  can be organized; known-device/unknown-date media still needs date review.
- Report all-included missing-date counts and their known/unknown-device partition,
  plus a separate media-only review count. Ordinary documents without capture dates
  remain under Other Files.
- Default automated validation uses generated fixtures. Explicit long-run validation
  processes `main`, `secondary`, and `empty` under a supplied root, offline
  with separate state. Preserve reports, logs and metrics. Compare later iterations
  with the first iteration, and optionally with a reviewed historical baseline.
  More than 100 additional missing-date entries fails; changed source contents or
  population invalidate comparison. A baseline must not be silently overwritten.
- The initial empty `integration_test_baseline.json` is a placeholder, not proof of
  stability. Actual validation results belong in the audit and saved run artifacts.

## Device identification taxonomy

| Evidence | Stored interpretation |
| --- | --- |
| Recorded Model / Make | Observed model or make; ownership unknown unless corrected. |
| Software names iPhone / iPad / Android | Broad family hint, explicitly unverified capture hardware. |
| Picasa, Lightroom or other editing software | Processing observation; capture device remains unknown without stronger evidence. |
| GOPR, IMG or scan-like filename | Review clue only; no automatic hardware/owner assertion. |
| Missing metadata | Unknown, without claiming a scanner, phone or synthetic origin. |
| Explicit CBOR Generated Image marker | Synthetic category; no capture-device or ownership inference. |

Record the interpretation basis in structured evidence. Expand the taxonomy only
with representative positive/negative fixtures and visible uncertainty. Historical
unverified category counts are not classification targets or proof of accuracy.

## v014 performance work — reviewed scope

Implemented in the audit follow-up:

- Persistent ExifTool sessions accept up to 20 paths per request. Default batches
  use 20 for jobs of at least 80 entries and one otherwise; `--metadata-batch-size
  1..20` overrides this. Each worker checks source stamps and response/path mapping;
  uncertain batches fall back to individual extraction. Worker and result queues
  remain bounded. Single-file refill remains available for comparison.
- Pipe writes and reads are nonblocking and share cancellation/time/output limits.
- Successful raw extraction is cached per worker within 256 entries / 8 MiB, keyed
  by the already computed SHA-256. Path-dependent interpretation is never shared.
- Exact invocation accounting spills per-path identity to temporary SQLite with a
  bounded 2 MiB page cache instead of keeping all path records on the heap.
- Existing metadata concurrency adapts within mode ceilings, with explicit worker
  overrides and memory-pressure reduction. The v014 implementation retained global
  I/O serialization; v015 replaces it with measured physical-device scheduling as
  specified below. This historical implementation note is not a v015 requirement.
- Evaluate filename skip rules first, then stat for exact skipped-byte reporting.
  Excluded contents are never hashed, extracted or copied.

Use actual wall time, processed files/bytes and peak memory to assess performance.
The former 80% gain and under-15-second / 500,000-file estimates are withdrawn:
there was no reproducible benchmark supporting them. A 500,000-entry accounting
stress test is not a 500,000-file end-to-end performance measurement. Multiple
partitions must not be assumed to be independent physical disks.

### Location cache follow-up

Approximate cache reuse refuses known conflicting country/state evidence within
250 meters; exact-coordinate evidence retains priority. `retry-locations
--refresh-no-match` explicitly requeues negative results while preserving successful
cache history and corrections. Offline refresh only queues work. Normal retries
retain the 30-day negative-cache lifetime and all existing provider rate limits.


## Version 015: measured performance build requirements

These requirements reconcile and extend the preceding baseline. All five recommendations are subject to the measured-benefit acceptance gate; deferred changes must be reported. No user clarification remains outstanding for this specification.

## Objective and evidence

Improve active processing throughput without changing preserved content, classification, organization, duplicate scope, verification evidence, or cleanup eligibility. Measure performance changes independently.

## 1. Hardware-accelerated SHA-256

- Enable the supported accelerated backend on compatible hardware, initially targeting the measured Apple Silicon/macOS configuration. Preserve runtime capability detection and a compatible software fallback.
- Keep SHA-256 and existing stored hash encodings unchanged. No content identity migration, duplicate-policy change, or metadata interpretation change is justified by this optimization.
- Use the same verified hashing implementation wherever content SHA-256 is required. Preserve complete reads, source-change checks, cancellation, progress accounting, and independent destination readback.
- Validate known vectors, empty files, SHA block/padding boundaries, streaming-buffer boundaries, large files and real-fixture manifests against the previous backend. Test fallback selection and supported build targets.

## 2. Bounded database transactions

- Batch only replayable enumeration, hashing/metadata result persistence and deterministic planning updates. Use one database writer with bounded pending results, prepared statement reuse and bounded query pages.
- Preserve FULL synchronization and atomic commits. A change to WAL is not required and must not be bundled in without separate recovery/checkpoint justification.
- Commit the plan before copying dependent content. Never acknowledge durable completion or create deletion authority from uncommitted state.
- Do not weaken existing copy publication, readback verification, inventory/catalog consistency, approval, cleanup, or removal durability boundaries. Shared HTTP quota reservations retain their independent durable semantics.
- Keep transactions short: buffer results outside a transaction, then commit a bounded group. Never hold a transaction while waiting for file I/O, helper responses, HTTP, user input, or worker capacity.
- On graceful cancellation, commit valid buffered results where possible; on failure roll back and report the error. Resume must safely revalidate/replay uncommitted work, without double-counting, duplicate output or silently expanding approval scope.
- Confirmed: repeating bounded analysis work after a crash is acceptable. Use a maximum 100 completed analysis results per group and a flush trigger at one second, whichever comes first. This is a flush policy, not a promise that slow storage completes a commit within one second. In-flight work can also need repeating.
- Test termination before/during/after commit, database-full/write failures, source changes before replay, and interaction with invocation accounting. Retain committed progress and report partial accounting honestly.

## 3. Adaptive scheduling with independent stage completion

- Separate bounded hash, extraction and result-persistence stages so a slow file does not hold a scheduling slot for unrelated completed files.
- Retain persistent ExifTool processes, bounded requests of up to 20 paths, the existing --metadata-batch-size override, per-path response mapping, source-stamp checks and individual fallback for uncertain batches.
- Keep raw extraction cache limits and interpretation rules. Avoid extracting known cache hits where stage ordering permits; never introduce extra full-content reads merely to keep workers busy. A separate cache redesign is not a prerequisite for delivery.
- Tune using byte throughput, file throughput, stage latency and utilization over representative windows. Allow bounded retrials after workload changes. A brief change in file size must not permanently force one worker.
- Preserve mode limits, battery/memory-pressure backoff, bounded memory, cancellation, deterministic source-relative ordering for planning and duplicate selection, and stable resume behavior.
- Treat worker counts/windows as implementation choices to test, not new user configuration requirements. Report requested overrides and effective limits accurately.

## 4. Physical-device-aware hash concurrency

- Replace the process-wide whole-file hash gate with a bounded scheduling policy keyed by physical storage where reliably identifiable. Separate partitions on one device share capacity.
- Coordinate all heavy I/O users of that device, including copy and verification, so parallel hashing cannot defeat the selected storage profile or safety limits. Define a stable permit acquisition order for operations involving two devices to avoid deadlock.
- Confirmed: assume SSD behavior by default, including when storage type cannot be detected. This is a scheduling assumption, not evidence that the hardware is an SSD. Offer an explicit spinning-hard-drive profile that restricts heavy I/O to one operation per physical device. Increase SSD concurrency only when useful throughput improves without excessive latency or memory pressure; back off when it regresses.
- Preserve advanced --hash-workers/--metadata-workers/--copy-workers arguments as constrained requests, not guarantees. Explain effective caps in diagnostics.
- Do not scan unrelated locations, write benchmark files to sources, bypass read-only protections, change the aggregate 10 GB staging limit, or remove independent destination verification.
- This explicitly replaces the v014 rule that unknown storage automatically receives the conservative rotational profile. Unknown physical topology still must not be treated as proof that paths or partitions are independent devices.
- Confirmed for v015: `--storage-profile ssd|hdd`, default `ssd`, applies to every participating drive in the run. Persist the selected profile with the job and allow an explicit override on resume. `hdd` permits one heavy I/O operation per physical device; it does not serialize CPU-only work or HTTP, and reliably independent devices may operate concurrently.
- Upcoming-spec follow-up: define separate source/archive/backup storage profiles for mixed SSD/HDD runs, including CLI selection, durable device identity, shared-device conflicts, resume overrides and reporting. Per-drive profile selection is outside v015.
- Validate shared-device partitions, independent devices, unknown topology, disconnects, permit release, cancellation and concurrent copy/verification. Distinguish simulations from real-drive evidence.

## 5. Readiness-based helper communication

- Replace fixed 5 ms polling sleeps with readiness-based pipe waits. Continue draining stdout/stderr while writing stdin under backpressure.
- Preserve persistent sessions, request isolation, path mapping, timeout/output bounds, helper restart/fallback and per-file errors. EOF, partial replies, hung helpers and stderr pressure must not deadlock processing.
- Waits must remain cancellation-aware and deadline-bounded. Release resources and reap children on normal exit, failure and cancellation.
- Validate partial writes/reads, large requests, missing completion markers, child exit, output overflow and interruption. Compare latency and whole-run throughput with batching enabled, so this change does not undo the existing batching improvement.

## Reconciliation with existing requirements

| Existing requirement / speedup | Interaction and agreed resolution |
|---|---|
| Persist progress; avoid repeating verified work | Batching creates an explicit replay window for uncommitted analysis. The user accepted this tradeoff; preserve committed safety evidence and destructive-operation durability. |
| v010 continuous refill and v014 metadata batches | Batch helper requests independently of per-file stage completion; keep both benefits. |
| Unknown storage defaults to conservative handling | User explicitly changed this: assume SSD scheduling by default and provide an HDD option. Continue measured backoff, power/memory limits and shared-device coordination. |
| Global I/O serialization in v014 implementation notes | This is the prior implementation state, not a permanent requirement. Replace only with tested physical-device scheduling under the existing safety policy. |
| Raw metadata cache keyed by hash | Preserve successful bounded raw-cache reuse and path-specific reinterpretation. Do not cache errors or share path conclusions. |
| Stable duplicate representatives and final filenames | Buffer/persist out-of-order results, then make deterministic planning decisions before affected copying. |
| Compact status versus older active-worker display wording | Compact live-line requirement takes precedence. Put worker counts, tuning reasons and diagnostics in saved output or explicit diagnostic mode, not every progress refresh. |
| Progress remaining at 100% during planning | Show a separate planning/finalization phase with honest units; do not imply file processing completion means the invocation is complete. |
| Exact invocation/state accounting | Count each processed source path once; reconcile skips/failures/categories and include journal/temp-file sizes after documented cleanup. |
| Independent location queue | Do not raise HTTP concurrency, budgets or paid-service allowances. Never hold planning transactions over HTTP. |
| Battery, AC, sleep and timing | Preserve existing behavior. Record suspend-inclusive total duration; label separately measured active time and never fabricate it by guessing sleep. |

## Validation and performance claims

- First establish the current binary's fresh-state baseline on the same source under AC/Maximize. Keep source population, configuration and cache conditions comparable; retain binary identities, reports and metrics.
- Apply and measure each optimization separately, then test the combination. Do not multiply overlapping estimates.
- Confirmed acceptance gate: retain an optimization only when comparable tests demonstrate measurable benefit without meaningful overall slowdown or loss of responsiveness/safety. Use repeated measurements to distinguish benefit or regression from normal run-to-run variation. Document conditions, sample counts, timing spread and the decision; an inconclusive result is not proof of improvement. Defer or disable changes that add complexity without demonstrated benefit. Report any deferred recommendation explicitly rather than claiming all five were delivered. No fixed percentage improvement is required.
- Require unchanged content manifests, skip totals, metadata interpretation, planned placements, duplicate/provenance records and eligibility across serial, Balanced and Maximize. Ignore expected run IDs, timings and diagnostic differences when comparing output.
- Retain existing safety/error tests and add focused concurrency, interruption and fallback coverage above. Full compile/test/Clippy checks must pass.
- Run real-folder offline validation against photos/2014, plus synthetic mixed-size/slow/error fixtures. Validate copying/backup separately because the profile only covered dry-run planning.
- Report physical-drive validation as passed, failed or not run; no SSD/HDD guarantee may be inferred solely from laptop results.
- Confirmed release policy: when external drives are unavailable, laptop integration tests and simulated storage/failure tests are sufficient to deliver v015 if all required checks pass. Exercise SSD/HDD profiles, shared-device topology, disconnect/read/write failures, interruption/resume and recovery using controlled fixtures or test doubles. Keep the user-selected SSD default, measured backoff and explicit HDD profile. Clearly mark real external-drive performance and recovery validation as not run; simulations do not establish hardware throughput or real power-loss durability.
- Estimated gains are planning hypotheses: acceleration 1.4–2× overall; transactions 1.03–1.2×; scheduling 1.1–1.4×; bounded hashing 1–1.3× incremental; helper I/O 1–1.1×. They are not acceptance guarantees.

## V015 scope boundary (historical)

Version 015 does not change metadata evidence rules, deduplication scope, deletion permissions, provider policy or power policy. The separate duplicate-detection follow-up remains deferred. Specification, package, schema and metadata interpretation versions remain separate; bump only the counters warranted by actual implementation changes.


## Version 016: deterministic ranked date selection

### Objective

Recover reliable capture dates currently rejected because of timezone handling, preserve previously unused GPS time evidence, and automatically select explainable fallback organization dates for remaining media. Preserve originals, metadata restoration evidence, read-only sources, duplicate policy, and cleanup eligibility requirements.

### Authoritative selection policy — confirmed 2026-10-16

This section supersedes all earlier rules that restrict folder/sequence/filesystem dates to suggestions or require unresolved conflicts to prevent placement.

| Rank | Eligible evidence | Selection |
|---|---|---|
| 1 | User-confirmed date correction | Preserve until explicitly changed by the user. |
| 2 | Valid embedded capture metadata | Existing field priority, with timezone reconciliation below. |
| 3 | Complete valid parent-folder date | Nearest eligible parent; year-first formats preferred, ambiguous numeric dates use month-day-year. |
| 4 | Two-sided camera filename sequence | Earlier eligible neighbor date, under the bounded rules below. |
| 5 | Filesystem modification timestamp | Its UTC calendar date, without a corroboration requirement. |

- Select the highest eligible rank automatically. Within rank 2 use the existing field priority; within equally preferred valid candidates choose the earliest date. Preserve conflicting alternatives and mark the deterministic tie-break, never claim it established truth. Stable evidence ordering uses tag name and source-relative path for otherwise identical candidates.
- Folder parsing accepts complete valid dates such as YYYY-MM-DD, YYYY_MM_DD and contiguous YYYY/MM/DD directory components. Skip year-only, incomplete and invalid dates. For ambiguous numeric dates such as 03-04-2014 use month-day-year (March 4); record the parsing rule. The nearest complete parent date wins over more distant parents; multiple eligible dates at that same level choose the earliest.
- Store selected organization date separately from recorded capture evidence, with rank, method, confidence category and provenance. Automatic selection never silently becomes a user-confirmed correction. No eligible date means Needs Date Review; ordinary non-media and Synthetic routing remain unchanged.
- Stronger evidence may replace an automatic selection with history. Recompute from raw evidence under the current interpretation rather than feeding prior inferred dates back as anchors. Confirmed corrections remain authoritative. Update catalog interpretation and future planning without automatically moving existing archived files.
- Successful raw embedded evidence and confirmed content corrections may be shared by SHA-256; folder, sequence and filesystem dates remain source-specific. Retain existing deterministic duplicate representative selection when source-specific placement dates differ.
- POC totals above used the earlier stricter rules. They remain historical evidence, not acceptance targets or forecasts for this policy.

### 1. Normalize timezone-bearing capture evidence before conflict detection

- Parse valid timestamps into both their recorded local date/time and, where an explicit offset exists, their UTC instant. Preserve tag names, raw values, offsets and provenance. Never strip offsets before comparing dates.
- For the measured QuickTime case, compare explicit-offset `Keys:CreationDate`, `UserData:ContentCreateDate` and localized creation-date equivalents with `QuickTime:CreateDate` interpreted as UTC. Accept reconciliation only when the available relevant explicit-offset anchors agree within one second with the container instant and agree on the local capture day. Validate all other applicable capture evidence; do not ignore genuine conflicting tags merely because a pair agrees.
- This rule is corroboration for the particular record, not permission to assume every naive QuickTime timestamp is UTC. Failed reconciliation is not permission to manufacture an offset. Retain eligible independent local capture candidates and select by field priority/earliest tie-break; if none qualify, continue to lower ranks. Invalid candidates remain ineligible.
- Use the corroborated explicit-offset capture day for organization. Record why an apparent date conflict was resolved. Do not use the host timezone, folder date, import time or an assumed Pacific timezone.
- Regression example: `2013:09:06 20:52:28-07:00` and container `2013:09:07 03:52:28` describe the same instant and must yield local capture day 2013-09-06. The POC found 57 such video candidates; confirm them against full production evidence before promoting them.

### 2. Preserve GPS UTC capture-time evidence

- Extend the existing bounded ExifTool request to include GPSDateStamp, GPSTimeStamp and Composite:GPSDateTime where supported. Validate calendar/time values, timezone interpretation, completeness and consistency between component and composite tags. Reject malformed, sentinel and contradictory values without failing unrelated metadata extraction.
- Store a valid GPS timestamp explicitly as UTC evidence. Do not silently label its UTC calendar day as local capture day. Missing coordinates do not erase valid time evidence, but do prevent coordinate-dependent timezone resolution.
- For v016, resolve local day only when trustworthy explicit capture-offset evidence establishes the conversion and agrees with the timestamp. GPS-only evidence retains an unresolved local day; continue to ranks 3–5 for organization, using Needs Date Review only if no rank qualifies. A separate coordinate-to-historical-timezone resolver is deferred; do not add HTTP calls or infer a timezone from country/state names.
- A valid offsetless camera-local date remains eligible at rank 2. A differing GPS UTC calendar date alone is not a conflict without a justified conversion. Preserve genuine disagreements visibly and apply ranking; GPS absence is not an extraction error.
- The measured 18 image timestamps are evidence gains, not 18 promised automatic placements. Include midnight-crossing cases such as `2013-09-15T02:34:25.47Z` in tests.

### 3. Exact-content embedded metadata reuse within the current run

- Reuse successfully extracted embedded capture metadata across identical SHA-256 contents and apply rank 2 consistently. Confirmed corrections retain rank 1. Preserve original evidence, donor identity and extraction revision; differing valid candidates use the same field priority and deterministic tie-break.
- Do not transfer folder, sequence or filesystem choices by content hash. Never hide a target extraction failure, treat a failed extraction as a successful cache entry, or circumvent source-change validation. Successful donor evidence can still supply date interpretation with both the reuse and target failure recorded.
- Reuse bounded indexes and existing raw caches, without extra hashing or unrelated scans. No global deduplication mode is introduced. The POC found zero collection gains; validate this behavior with synthetic fixtures.

### 4. Two-sided filename-sequence dating

- Recognize IMG_, DSC/DSC_, DSCN and GOPR camera stems with four to eight digits, case-insensitively. Require nearest lower and higher numbered anchors in the same parent folder and prefix group, each at most 10 numbers away.
- Require matching recorded devices on both anchors and agreement with the target device when recorded. Software-derived device hints do not qualify. Exclude target-number copies; missing sides, invalid evidence and device ambiguity disqualify the sequence. Where multiple copies share a nearest number and agree on device, choose the earliest eligible date with a stable path tie-break; device disagreement disqualifies the sequence.
- First build a frozen per-file date snapshot from ranks 1, 2, 3 and 5. Anchors may use any of these ranks. Then perform one sequence pass using only that snapshot. Never use a sequence-derived date as an anchor, including on resume or a later run. Reconstruct the non-sequence snapshot from underlying evidence each time.
- Choose the earlier date of the two anchors, even when they disagree. Record both dates, anchor paths, anchor ranks and the disagreement. This supplies rank 4 for automatic organization; rank 1–3 evidence still wins.
- The original same-day-only POC produced 23 image suggestions and 10 disagreements in 4,712 diagnostic predictions. These measurements do not validate the broader revised algorithm; measure it separately.

### 5. Filesystem modification-day fallback

- Preserve the source filesystem timestamp and use its UTC calendar date as rank 5. Corroboration is optional supporting evidence, not an eligibility requirement. Never use the processing computer's timezone or substitute the archive copy's modification time.
- Label the choice as filesystem modification date, not verified capture date. Missing or invalid timestamps leave this rank ineligible. Preserve source-specific observations even when content is duplicated.
- The earlier corroborated POC found 18 image clues with 27 disagreements in 3,511 diagnostic predictions. Those figures do not measure the unconditional fallback now authorized.

### Evidence, reporting and interaction with existing behavior

- Keep selected organization date, confirmed correction, recorded capture evidence and unresolved UTC evidence as distinct structured states. Each inference records method/revision, source tags or anchor paths, date/time basis, confidence category and conflict/rejection reason. Preserve alternative dates visibly alongside the selected value and its rank/tie-break. Do not invent numerical confidence probabilities.
- Apply all five ranks to new placement. Dates never independently authorize deletion or relax verification/cleanup requirements. Synthetic classification and ordinary non-media routing remain unchanged.
- Add report fields for original review population, automatically recovered dates by method, remaining review entries, fallback-selected entries by rank, conflict/tie-break counts, and entries with no eligible date. Break out images/videos/other, file-entry counts and distinct content counts. Count unions without double-counting; label each method's overlapping total separately. Compare UTC and local dates only after a justified conversion.
- Existing “processed this invocation” summary accounting remains intact. Label whole-report analysis populations separately from processed counts, particularly for resume. Keep the compact live status line; detailed inference diagnostics belong in saved reports.
- Dry runs may compute and report the same evidence but retain all existing report/cache/state write boundaries. Never rewrite media or source metadata. No paid services, image uploads, additional location-provider calls or changed HTTP budgets are introduced.
- Extend successful bounded raw extraction/cache payloads; invalidate or refresh cached records that lack required newly requested fields. Distinguish an absent tag from an old cache entry that never requested it. Do not cache failed extraction as success or share path-derived suggestions by hash.
- Bump metadata interpretation revision when implemented. Specification, package and schema versions remain separate; bump schema only if persisted representation changes require migration. Resume must detect incompatible old interpretation and safely recompute affected planning before copying. Never silently alter an approved destructive-operation scope or erase prior verification evidence.

### Preserve v015 performance and deterministic planning

- Keep accelerated hashing, bounded staged processing, persistent ExifTool batching, readiness-based helper I/O, replayable transactions and SSD/HDD scheduling. Add requested tags to existing extraction batches rather than launching one helper per file or performing another full read pass solely for inference.
- Perform cross-file inference after reliable per-file interpretation is available, using bounded database pages/indexes and a deterministic planning pass. Do not retain an unbounded collection of metadata or hold transactions across helper/file/network waits.
- Handle cancellation/resume and source changes under the existing revalidation rules. Identical valid input/evidence must produce identical suggestions across serial, Balanced and Max modes and different worker completion orders.
- V015's unchanged-classification performance comparison applied to v015. V016 intentionally changes organization dates under the five-rank policy; allow only documented, evidence-backed deltas while preserving manifests, skip counts, duplicate scope and safety evidence.

### Acceptance tests and delivery evidence

- Unit tests: positive/negative offsets crossing midnight/year boundaries; equal instants; one-second tolerance boundaries; conflicting anchors; missing offsets; malformed dates; component/composite GPS disagreement; absent coordinates; GPS-only UTC day unresolved; true capture conflicts; host timezone independence.
- Unit tests: exact-hash match/mismatch, conflicting or ineligible donors, no circular propagation, extraction-error preservation; sequence gap boundaries, missing/tied neighbors, device mismatch, same-number copies and rollover; ambiguous folder dates and modification/import false positives. Assert that inferred organization dates carry their actual rank and never become confirmed corrections or proven capture evidence. Test all five ranks, earliest tie-breaks, nearest complete folder dates, year-only skip, month-day-year ambiguity, conflicting sequence dates, non-sequence snapshots across reruns, and unconditional UTC modification fallback.
- Integration tests: bounded extraction/cache reuse with old cache payloads, deterministic stage ordering, cancellation/resume across interpretation changes, source-change rejection, offline dry-run reporting, and unchanged read-only sources/cleanup safeguards. Preserve v015 scheduling and durability coverage.
- Re-run the saved population when available with separate state. Verify all 135 image and 209 review entries are accounted for, and explain every accepted-date/placement change with per-file evidence. Evaluate the 57 video candidates and 18 GPS image candidates individually; the revised ranking may organize additional files without recovering true capture dates. Report these separately; do not force reproduction of historical POC totals.
- Save before/after reports and compare comparable fresh/cache-warm runs under documented conditions. Report wall time, throughput, helper invocations and peak memory; investigate material regressions rather than claim an unmeasured speedup. Run Rust formatting, tests and Clippy checks for the implementation.
- Deliver implementation coverage and remaining limitations separately from this specification. Application implementation is a subsequent task; the POC scripts are not production implementation.

### Deferred follow-ups

Historical timezone resolution from coordinates needs a separate design covering offline data, historical rules, boundary uncertainty, provenance and update/version policy. Cross-run/global duplicate-date inference and the separate deduplication detection mode remain deferred. Preserve the existing mixed-drive storage-profile follow-up from v015.


## Version 017: managed compression and disk-space budgets

### Objective and evidence

Control disk consumption through lossless compression of eligible managed artifacts,
cleanup of reproducible data, bounded extraction and free-space reserves. “Compress
all stored data” is replaced by the explicit scope and exceptions below. Reports
must always remain uncompressed and directly readable.

The local review measured about 6.3 GiB of allocated repository storage: approximately
4.7 GiB debug artifacts, 455 MiB release artifacts and 1.1 GiB validation/other data.
These are observations, not budgets or clean-build requirements. Streaming gzip
experiments reduced a 90.7 MB HTML report to about 3.79 MB, but report compression
was explicitly rejected in favor of direct readability. No artifacts were modified
or deleted by that experiment. No measured rebuild-time estimates are available.

### Storage classes and precedence

| Data class | Compression policy | Automatic deletion policy |
|---|---|---|
| Reports, including human-readable summaries | Always uncompressed and directly readable | Protected; list for explicit review only |
| Original input media/files and archive/backup copies | Existing formats and preservation workflow unchanged | Existing separately authorized cleanup/removal rules only |
| Source code, repository configuration and user-owned files | Outside managed artifact compression | Never generic automatic cleanup |
| Cargo build caches and compiler outputs | Uncompressed; preserve Cargo usability | Only obsolete, reproducible managed outputs; preserve active builds and selected current executable |
| Active SQLite databases, journals/WAL/SHM, live resume records | Uncompressed | Never delete live records to satisfy a budget |
| Inactive managed test datasets, retained raw downloads and machine logs | Lossless compression when savings meet threshold | Only explicitly classified disposable/reproducible artifacts |
| Saved baselines and failed-run diagnostics | Eligible data/log components may be compressed; report components remain readable | Protected, including their evidence and dependencies |
| Completed verified catalog/recovery snapshots | Lossless compression after consistent snapshot creation | Protected; no automatic retention deletion in V017 |
| Temporary extracted copies and completed disposable test outputs | Normally short-lived; avoid compression/decompression churn | Remove when operation ends unless explicitly kept or needed for recovery |
| Explicitly kept extracted copies | Keep readable until user removes them | Protected from automatic cleanup |

Protection from deletion and eligibility for compression are separate properties.
Mixed directories must preserve readable reports and protected components; do not
blindly compress or delete whole run directories. A filename or extension alone
never proves that a file is disposable or tool-owned. Existing generated-file input
skip rules remain independent of this managed-artifact policy.

### Compression format, threshold and access

- Use standard Zstandard frames at a moderate setting; begin evaluation at level 3.
  Preserve portability and document how to decode with standard tooling. Bound
  worker count, memory and buffers under existing performance/power/pressure rules.
  Do not claim a speed or ratio advantage until measured on representative data.
- Keep a compressed representation only when its total retained encoded size,
  including required per-artifact metadata, saves at least 5% against the original
  logical bytes. Empty files and results below the threshold remain uncompressed.
  Report allocated-byte savings separately; logical savings need not reclaim the
  same amount of physical space. Do not repeatedly recompress unchanged content
  already evaluated under the same policy/version.
- Prefer separately addressable artifacts rather than one monolithic archive that
  requires extracting unrelated files. Do not nest compression around an existing
  compressed representation merely to satisfy a rule. Already-compressed payloads
  may remain unchanged when the savings threshold is not met.
- Store format/policy version, original logical length, original content SHA-256,
  encoded length/checksum, logical artifact identity and required filesystem
  metadata. Preserve content identity as the hash of original bytes, not encoded
  bytes. Keep provenance and snapshot/catalog identities intact.
- Verify by streaming decompression and original-byte length/hash comparison before
  replacing the managed uncompressed copy. Use bounded buffers. For databases,
  create a consistent snapshot using the existing snapshot mechanism first; never
  compress a live changing database file as if it were a valid snapshot.
- Application readers must support both legacy uncompressed artifacts and the
  versioned compressed format. Original media-copy verification continues using
  its existing independent readback, without treating compressed diagnostics or
  snapshots as proof that media is backed up.
- Reports and report side dependencies remain readable without decompression. A
  machine log is not an exemption permitting compression of a human-readable report.
- Network responses should be processed as streams where possible. Persist a raw
  downloaded body only when required by a documented cache/replay purpose; do not
  retain a second raw body simply because transport compression was used. Live
  SQLite location records remain subject to the database exception. HTTP budgets,
  attribution, credentials handling and free-provider constraints are unchanged.

### Managed ownership, replacement and migration

- Maintain explicit artifact ownership/classification, completion state, location,
  content identity, protection/pinning, last use and active leases. Register files
  created by application tools and test/build wrappers. Do not assume everything
  beneath target/ or a download directory is disposable.
- Apply the policy to new artifacts and existing eligible inactive artifacts. First
  inventory legacy files and classify them; ambiguous ownership remains protected
  and visible for review. Do not recursively mutate arbitrary user directories.
- Migration must be resumable and idempotent, preserving existing references or
  updating managed references atomically. Keep report links usable. Interrupted
  compression must leave at least one verified usable representation.
- Write to a temporary sibling on the same filesystem, verify the result, atomically
  publish the new representation and its manifest, and only then retire the old
  managed copy. Recheck identity/change markers before replacement. Reserve space
  for simultaneous old/new representations; never delete the original to make the
  compression attempt fit.
- Coordinate concurrent runs through leases/locks and durable state. Never replace
  files used by an active run, build, restore, download or snapshot operation. A
  stale-looking timestamp alone does not prove an active lease can be discarded.
- Broken/truncated compressed artifacts fail validation explicitly. Recovery must
  fall back to earlier verified snapshot generations under existing recovery rules;
  never enable cleanup based on an unverified restored snapshot.

### Disposable-data target and automatic cleanup

- Default cleanup target: **5 GiB** of allocated space across managed disposable
  build caches and temporary test outputs in the configured managed storage scope.
  Allow a lower configured target. This is a cleanup target, not a hard ceiling;
  active work may temporarily exceed it. Do not invent a separate confirmed 4 GiB
  target: the reviewed final decision is to clean toward 5 GiB.
- Reconcile storage usage before managed disk-heavy operations and after they finish.
  When above target, automatically remove eligible inactive reproducible artifacts,
  oldest-unused first with a stable identity tie-break. Avoid compressing compiler
  files that Cargo needs to read directly. Coordinate builds and cleanup via the
  managed wrapper so deleting a cache cannot race a compiler or linker.
- Keep current required executables, active outputs, saved baselines, reports,
  failed-run diagnostics, recovery snapshots and explicitly kept extractions.
  Present protected items and potential manual reclaim separately; never delete
  them to force the target to be met. Deletion of protected artifacts requires
  explicit selection and authorization, independently of source-media cleanup.
- If protected or active data prevents reaching the target, report that fact. Being
  over the soft target alone does not prohibit otherwise safe work; the free-space
  reserve below governs whether new disk-heavy work can start.
- Do not delete arbitrary Cargo-global caches, other projects or unrelated test
  directories. The initial scope is registered artifacts for this project/tool;
  report that it cannot enforce cleanup for builds bypassing its managed wrapper.

### Free-space reserve and temporary storage

- Maintain a **10 GiB minimum free-space reserve on each affected filesystem**.
  Paths on the same filesystem share one capacity calculation; do not multiply
  free space or reservations merely because source/state/output paths differ.
- Before new disk-heavy work, estimate and reserve its additional peak allocation,
  including compression output, partial downloads, extraction, SQLite journals and
  atomic-publication overlap. Require that available space after those reservations
  leaves the reserve intact. Unknown peak demand is not zero: use bounded chunks,
  conservative limits and periodic free-space checks.
- If insufficient space remains, clean only eligible disposable data on that
  filesystem and recheck. If still insufficient, pause new disk-heavy work with a
  clear required/available-space explanation and a resumable state. Crossing the
  reserve mid-operation must trigger safe cancellation/checkpointing, not deletion
  of protected data or abandonment of durable writes.
- The 5 GiB target, 10 GiB free-space reserve and existing aggregate **10 GB staging
  cap** are distinct constraints. Preserve the existing staging cap; decompressed
  scratch copies count against the same aggregate temporary/staging allowance,
  including across workers. Specify byte units explicitly in CLI help and reports.
- Space checks cannot prevent other applications from consuming disk space. Handle
  ENOSPC and failed flush/publication without claiming success or losing the last
  verified representation. Preserve cancellation, disconnect and recovery behavior.

### Temporary extraction and CLI requirements

- Provide a managed CLI operation to open/use compressed artifacts through a
  readable temporary copy. Show its source and extracted path; count actual and
  reserved bytes against temporary usage. Normal readers should stream when they
  do not need a random-access file.
- Tie default extraction lifetime to an explicit operation/child process. Remove
  its scratch copy after completion or cancellation once no active reader remains.
  For interactive viewers whose lifetime cannot be tracked reliably, require an
  explicit session/close lifecycle rather than deleting a file still being viewed.
- An explicit keep-extracted-copy option retains a readable copy until the user
  removes it. Register it as protected and show its space separately. Keeping a copy
  does not waive the free-space reserve or allow uncontrolled extraction growth.
- Expose storage inventory/status, configurable disposable target and reserve,
  cleanup preview, managed cleanup, eligible-artifact migration and extraction.
  Exact command names are implementation choices; normal runs use the agreed
  defaults. No UI should require understanding compression internals.
- Guard extraction paths against traversal/symlink escapes, limit decoded bytes,
  verify expected lengths/checksums, and reject malformed frames safely. Do not
  launch embedded content or scripts merely because an artifact was extracted.

### Reporting and accounting

- Keep reports uncompressed, including storage-management reports. Show storage
  classes, logical bytes, allocated bytes, retained encoded bytes, savings and
  ineligible/below-threshold reasons. Distinguish measurements from estimates.
- Show disposable target/usage, protected usage, live database usage, active
  reservations, temporary peak, free space and reserve per filesystem. Account for
  retained uncompressed copies, manifests and journals; do not claim savings while
  both representations remain allocated.
- Report compression attempts/results, verification failures, cleanup paths/bytes,
  pinned artifacts and why a run paused. Keep source-file processing totals separate
  from artifact compression/decompression I/O. Preserve the compact live status line.
- Existing state-size deltas still cover the configured state scope. Add managed
  artifact usage as a separate scope rather than silently changing earlier totals;
  avoid double-counting overlapping directories and known shared file identities.

### Validation and release gates

- Test byte-identical round trips for binary/text/Unicode fixtures, empty files,
  incompressible payloads, already-compressed content and threshold boundary cases.
  Confirm reports are never compressed, originals/archives remain unchanged, and
  live database/journal and compiler-file exceptions are honored.
- Test truncated/corrupt frames, wrong hashes/lengths, oversized decoded streams,
  source mutation, interrupted migration/publication, disk-full errors, concurrent
  readers/cleanup, stale leases and recovery from an older verified snapshot.
- Verify automatic cleanup only removes eligible reproducible artifacts; preserve
  active files, current executables, baselines, reports, failed-run diagnostics,
  snapshots and explicitly kept extractions. Verify migration does not break links.
- Test soft-target exceedance during active work, cleanup afterward, per-filesystem
  reservations, the free-space reserve, shared staging accounting and extraction
  cleanup on success/cancellation. Simulate small/low-space filesystems rather than
  filling the user's disk to test failures.
- Measure clean-build peak usage, warm/rebuild times and representative test outputs
  at 1–5 GiB targets in 1 GiB steps. Record actual cleanup/regeneration counts; do not
  present the earlier qualitative estimates as measured timings.
- Benchmark moderate Zstandard settings on eligible retained data, with bounded
  workers, reporting CPU/time, peak memory, temporary peak and actual allocated
  savings. Preserve v015 responsiveness/backoff, verification and deterministic
  v016 date selection. Run formatting, Rust tests and Clippy for implementation.

### Scope boundary and references

V017 does not introduce lossy transcoding, compressed archive-media containers,
filesystem-wide transparent compression, compressed live SQLite storage, automatic
protected-artifact deletion or a global deduplication mode. Existing source cleanup,
backup durability and user correction policies remain unchanged. Specification,
package, metadata interpretation and schema revisions remain independent.

Technical references: [Zstandard project and format/tooling](https://github.com/facebook/zstd)
and [SQLite ZIPVFS](https://sqlite.org/com/zipvfs.html). ZIPVFS is background on why
live-database compression is a separate design; it is not a selected dependency.

## Real-drive performance addendum — December 2026

This addendum records implementation constraints for real-drive transfers.

- Source and destination storage profiles may be overridden separately, with the
  existing SSD default as fallback. Shared or unknown physical-device identity
  must remain conservatively coordinated. HDD transfers use one copy worker.
- Import may opt into one to four bounded copy workers. Keep the default serial
  until evidence supports changing it. Bound queued work, exclude concurrent
  writes to the same consolidated destination, and commit results in source order
  on the coordinator that owns SQLite connections.
- Every actual copy retains source-change detection, durable synchronization,
  independent checksum readback, exclusive publication and verified catalog
  records. Keep immediate per-file readback; the grouping experiment did not
  justify a new recovery protocol.
- Add a location index for catalog history updates without relaxing transaction
  durability or changing duplicate scope. Disposable zero-content metadata-test
  files need metadata equality checks but not durable content flushing. Actual
  restored files and metadata companions retain their durability requirements.
- Cooperative capacity reservations wait cancellably for the short shared lock;
  concurrent claim release must not create spurious import failures. Unpublished
  copy bytes count against the aggregate 10 GB temporary allowance and filesystem
  free-space reserve. Oversized reservations fail explicitly without deleting
  originals.
- Expose cumulative copy, sync, readback, publication, metadata and bookkeeping
  times separately from elapsed time. Overlapping worker time is not additive
  wall time. Keep reports readable and retain command, executable hash, power
  state, device identity and verification evidence for measured runs.
- Accept optimizations only after paired real-drive measurements, original/copy/
  companion verification, interruption/resume checks and a full-folder trial.
  A clean remount/readback check does not establish power-loss durability.
  Exact metadata-restoration mismatches continue to block cleanup independently
  of successful content and companion verification.

## Local macOS Photos archive plan

Approved workflow design, December 2026. Start with a read-only feasibility
test on a disposable Photos library before using the family library.

### Select, inspect, and preview

- Limit each run to a user-selected album or explicit set of Photos items.
  Include every selected media type whose required resources are available
  locally, including stills, RAW+JPEG pairs, videos, and Live Photos. Inspect
  shared items in the selection under the same completeness rule.
- Evaluate a read-only macOS adapter using PhotoKit. Inventory each item's
  original resources and current edited rendition, if present. Disable network
  access for all Photos resource requests. A thumbnail or cached preview cannot
  stand in for a missing original or required rendition. Report items with
  unavailable, inaccessible, or unsupported resources and exclude them from
  cleanup. The Photos library bundle is read-only to the organizer.
- Preview reuse candidates, new copies, bytes to transfer, likely matches,
  metadata conflicts, and incomplete items. Follow existing dry-run rules.
  Recheck the selected item and its resources during import. If data must be
  staged, use the existing shared staging limit and disk reservations.

### Verify, reuse, and preserve

- Hash each original resource independently with SHA-256, including both
  originals of a RAW+JPEG pair and the still and video of a Live Photo. Look up
  active cataloged archive copies within the selected archive. For a match
  involving Photos and a DSLR source, reuse a copy only after checking the
  archive identity and reading back the file to verify its hash. Apply the rule
  in either import order. A missing, changed, unreadable, or retired copy cannot
  satisfy reuse. Use the existing verified import path where a replacement or
  new copy is needed. Routine imports outside this rule retain batch-local
  consolidation.
- Preserve byte-distinct originals separately. Report likely matches for human
  review. Capture time, filename, and visual similarity can suggest matches.
  They confer no authority to merge files or delete either version.
- Link each original and any full edited rendition to the Photos item, keeping
  original bytes intact. Preserve Photos date and location corrections,
  captions, keywords, and memberships in user-created albums as catalog data.
  Keep Photos values with their provenance and require resolution of conflicts
  with user-entered archive values before cleanup. Preserve distinct Photos
  item records even when they share original bytes. Back up the catalog data
  needed to recover those records, corrections, and links.
- Reuse existing copy verification, provenance, backup, and resume mechanisms
  where they fit. Make repeated imports idempotent for unchanged items and keep
  failed or partial imports ineligible for cleanup. Coordinate lookup and
  publication so overlapping DSLR and Photos runs cannot both publish an
  eligible original from a stale catalog lookup.

### Approve and remove manually

- Require verified archive and backup evidence for every required original
  and rendition, recoverable catalog data, and resolved metadata conflicts.
  Generate a separate approval list for exact Photos items, with enough
  identifiers to select them reliably in Photos. If the item, its media, or
  required metadata changes before approval, reassess it. Keep items that cannot
  be identified unambiguously off the list.
- The user approves the list and deletes those items in Photos. Account for
  iCloud Photos syncing library deletions to other devices. The organizer does
  not delete from Photos or its backing filesystem. Removing an item from an
  album alone does not complete library deletion.

### Validate before rollout

- Prove local-only access on the target macOS to originals, current edits,
  corrected metadata, and album memberships. Check how shared items differ,
  and verify that the approval list identifies the exact items in Photos.
  Evaluate Photos export and XMP for gaps in the adapter only where the workflow
  can establish local availability and match all resources to the right item.
- Exercise both import orders, retries, concurrent imports, a stale or corrupt
  cataloged copy, byte-distinct likely matches, RAW+JPEG, edited photos and
  videos, Live Photos, cloud-only or partially local items, metadata conflicts,
  and an unavailable backup. Restore a test backup and confirm it contains the
  media, edits, metadata, and album relationships before trying manual cleanup
  with disposable items.

References: [PhotoKit resource types](https://developer.apple.com/documentation/photos/phassetresourcetype),
[local-only resource requests](https://developer.apple.com/documentation/photos/phassetresourcerequestoptions/isnetworkaccessallowed),
[Photos export and XMP](https://support.apple.com/guide/photos/pht6e157c5f/mac),
and [iCloud Photos deletion](https://support.apple.com/en-me/guide/photos/phtda347cde8/mac).
