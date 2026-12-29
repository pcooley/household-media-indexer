# Catalog and storage contract (catalog schema 7; inventory schema 6)

All SQLite databases use UTF-8 text, SHA-256 lowercase hex identifiers, and UTC
RFC3339 observation timestamps. Original capture clocks are preserved separately
and must not be interpreted as UTC without explicit metadata evidence.
Use SQLite directly in read-only mode for integrations. Check `PRAGMA user_version`
before consuming inventories or catalogs; unsupported versions are rejected.

## Laptop catalog: catalog.sqlite

| Table | Purpose |
|---|---|
| content | One row per content hash; byte length, shared description, original capture time/GPS, metadata JSON, location status, cached-label reference |
| copies | Individual observed source/archive/backup locations, immutable ID, volume and archive identity, protection, status, observation and verification evidence |
| observations | One source observation per batch/relative path; link to content and copy, original input path, observed device, editable labels/owner, evidence JSON |
| edits | Append-only old/new values, affected entity and field, timestamp |
| locations | GPS lookup centers, approximate labels, provider, attribution, lookup timestamp |
| settings | Local application settings; credentials are stored separately |
| removals | Explicitly approved copy/path/hash/identity snapshots and pending/completed/protected/error state |
| recovery_events | When and from which external snapshot this catalog was recovered |

A content row does not imply a single physical archive file. Different batches can
have separate copies linked to the same hash. A source observation does not prove
that a source is still present. Copies carry `last_seen`; treat location availability
as unknown until checked.

Source `volume_identity` comes from macOS diskutil VolumeUUID/DiskUUID when
available, otherwise the mounted device number. It identifies storage, not the
photographer or device that originally captured an image. Observed camera fields
and input-folder labels are separate; owners start unknown.

Copy statuses include observed, verified, historical, invalid, deleted, and
needs-verification. Removal statuses include pending, completed, protected, and
needs-confirmation. A pending removal with an error remains outstanding. Completed
removals do not grant permission to remove future copies of the same content.

The catalog is a single-writer laptop database. Drive snapshots are recovery
copies, not independently editable replicas. This CLI serializes operations with
a laptop-state lock and drive locks. Other applications must not edit concurrently.

## Exact GPS versus place labels

`content.latitude` and `content.longitude` retain original WGS84 coordinates.
`content.lookup_id` points to a cached center; it must not replace original GPS in
distance queries. A cache center can serve records within 250 meters, measured
with haversine distance. Labels represent an approximate nearby populated area,
not an exact address, boundary, or named landmark.

Location statuses: no-gps, pending, complete. Pending records include last_error;
missing free-account configuration, offline runs, request budgets, and service
failures all remain retryable without blocking preservation. `locations` retains
provider attribution. Retain Geoapify and supplied data-source attribution when displaying labels.

Shared descriptions are edited by hash. `owner`, `device_label`, and
`source_label` corrections target an observation ID, retaining the original
device and evidence. Ownership is not an assertion about who appears in a photo.

## Capture metadata policy

Read grouped metadata with ExifTool without writing media:

1. Prefer EXIF DateTimeOriginal, then XMP DateTimeOriginal, then supported
   EXIF/XMP CreateDate or DateCreated values. For video, use explicit capture
   CreationDate rather than generic UTC container timestamps.
2. Conflicting credible calendar dates remain in date review. Same-day clock
   differences retain the highest-priority value with a warning.
3. Validate the clock and any explicit OffsetTimeOriginal; preserve original
   evidence. Filesystem modification time is never a capture-date fallback.
4. Preserve a local timestamp's calendar date as written. Without an offset,
   flag the missing timezone but use that date.
5. UTC-only values without capture-zone evidence remain in Needs Date Review.
   Never infer a zone from the laptop or a geocoding result.

Original extracted fields and warnings remain in the metadata JSON. Missing or
invalid metadata stays unknown. Device labels derive from Model; no automatic
owner attribution occurs.

## Laptop job databases

`jobs/<uuid>.sqlite` contains:

- `job`: one versioned JSON header with source/destination roots and identities,
  mode, report path, scan/plan state, and batch settings.
- `entries`: one JSON progress record per source-relative path, with checksums,
  metadata, deterministic placement, duplicate relationships, verification
  fingerprints, backup verification, and exact cleanup authorization state.
- `destination_files`: cached read-only destination hashes/fingerprints for dry
  runs.

Dry runs use `dry-runs/<uuid>.sqlite` and delete that database after successful
report publication. They do not open or modify the catalog. Incomplete runs keep
their temporary records and report. Verification has its own temporary per-drive
SQLite progress file; verification timing records remain after completion.

Entry updates are individually durable. Cleanup records intent before deletion
and reconciles a missing, previously approved path only when its source location
is connected and preserved archive/backup evidence still validates. New entries
never inherit an old approval.

## Drive metadata

`.family-archive/inventory.sqlite` contains:

- `identity`: archive UUID.
- `files`: managed relative path, SHA-256, size, originating batch, verified
  fingerprint.
- `retired`: paths reserved after deliberate removals.

`.family-archive/snapshots/` contains checksummed catalog generations
and manifests; the newest two valid generations are retained. Legacy single-file
snapshots remain readable for recovery.
Inventories verify independently of laptop jobs/catalog. Unmanaged files are not
inventory entries and are never adopted silently.

Catalog recovery restores descriptive/provenance information only. It clears
verification eligibility and turns pending removal approvals into
needs-confirmation. No job database or active cleanup approval is reconstructed.
Old snapshots may lack more recent observations and edits.

Legacy JSON inventories and batch records remain preserved after migration.
Existing archive placements are grandfathered rather than moved or expanded.
Legacy cleanup approvals and backup booleans are not accepted as current
verification evidence.

## Version 007 additions

| Table | Purpose |
|---|---|
| content_corrections | Shared tags (JSON array) and corrected capture date with original precision |
| asset_groups | Batch-scoped relationship kind, completeness, confidence and evidence |
| asset_members | Group membership linked to exact observation, hash, relative path and role |
| health_results | Findings keyed by hash, checker/version and actual depth |
| health_acknowledgments | Exact batch/source/hash/finding acknowledgment, separate from deletion approval |
| filesystem_metadata | Per-observation filesystem attributes and verified companion evidence |
| location_details | Provider-returned fields and data-source attribution |
| maintenance | Last verification/restoration and visual confirmation per archive |

Jobs are now version 7; supported older jobs/catalogs receive pre-migration
snapshots and invalidation of old active permissions. Existing placements remain
frozen. Resuming reads older metadata again where the source is available, but
does not automatically regroup or move already planned legacy files.

Drive inventory `metadata_files` records checksummed filesystem companions;
`volume_binding` ties archive identity to a stable volume identifier. Active
cleanup and health acknowledgments are not restored by catalog recovery.

`health-runs/<uuid>.sqlite` stores scope, locations, per-file checkpoints, report
path and invocation timing. `health-cache.sqlite` is separate from the archive
catalog for source-folder health checks. Completed compatible validator findings
are keyed by exact bytes; inconclusive results are retried. Findings do not grant
backup or cleanup eligibility.

Portable exports are described by `metadata.schema.json`. Objects retain relevant
catalog fields for extensibility; the schema requires version/identity/size and
object-array sections. The CLI validates these constraints before publication and
parses XMP with xmllint. JSON is authoritative for fields with no faithful standard
XMP mapping. Exports exclude settings, removal approvals and health acknowledgments.

## Version 008 additive records

New job headers have version 8 and `skip_policy: 1`. Existing job headers without
that field use policy 0 (include all, as originally planned). Catalog/inventory/
portable-export schema numbers remain 7/6/7; no incompatible table change is needed.
Jobs have `skipped_files(relative,size,reason)` for durable report accounting;
these rows never enter content, observations, managed inventories or cleanup.
New metadata JSON has `interpretation_version: 8` and optional `extraction_error`.
Per-file extraction errors retain partial evidence and successful content hashes.
Managed extraction warnings appear in health_results with checker
`exiftool-metadata`, depth `metadata-extraction`, and inconclusive status; source
cleanup requires explicit acknowledgment plus normal preservation checks.
