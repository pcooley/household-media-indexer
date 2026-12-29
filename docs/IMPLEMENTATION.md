> Historical v004 checkpoint. Current build coverage: [version 007](IMPLEMENTATION-V007.md).

# Version 004 implementation checklist

- [x] SQLite catalog and per-file durable job records, with separate drive inventories
- [x] Read-only, full-folder resumable dry run with optional destination inspection
- [x] Batch-scoped deduplication and deterministic collision planning before copy
- [x] Separate cleanup with durable offline backup verification evidence
- [x] Exact-copy deliberate removal with pending/protected locations
- [x] Catalog edits/history, drive snapshots, and recovery without active approvals
- [x] GPS extraction, free-provider cache and metadata-only retry
- [x] Existing-record migration and filesystem-safe copy publication
- [x] Integration tests, CLI documentation, and release build

The source of truth is SPEC.md. Work here changes application code only; no user archive data or source originals are part of development tests.


## Validation completed

- 21 automated tests pass: four unit tests and seventeen integration tests.
- cargo clippy --all-targets -- -D warnings passes.
- Optimized release build succeeds.
- CLI help exposes the version 004 command set; the copied-preview command is removed.
- Test fixtures cover report-only full-folder scans, resume/replanning, scoped duplicates, partial copies, metadata edits/cache retry, offline backup evidence, invalidation, cleanup recovery, protected/pending removals, new copies outside prior approvals, case-insensitive collisions, catalog recovery, and legacy migration.
- Tests use temporary synthetic files. No original family files or actual external drives were modified, and no user GPS coordinates were sent online.

## Operational validation still pending

- Actual drive identities, formats, capacity, disconnect/reconnect and power-loss behavior.
- Multi-terabyte runtime and large file-count memory measurements.
- Live GeoNames requests after a free username is configured.
- Restoration drill and an integrity-check schedule.

These are deployment/scale checks, not claims established by the local test suite.
