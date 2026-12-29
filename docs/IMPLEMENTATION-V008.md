# Version 008 implementation

Specification: full version 008 Grill, also
[the active SPEC](../SPEC.md). Research references and exclusion rationale are
included in the full spec for transfer to another session.

Changes:

- Versioned, narrow OS/cache skip rules evaluated during enumeration before content
  reads; separate durable skipped-file records, per-reason/path reporting and exact
  logical-byte totals. Original files remain untouched and outside cleanup scope.
- Picasa INI exclusion is labeled as potentially meaningful metadata intentionally
  omitted at the user's request. Broad extension/hidden-file/Trash exclusions were
  rejected; AppleDouble and ordinary photo sidecars remain included.
- New jobs use version 8/policy 1; old jobs preserve policy 0 rather than silently
  changing their input list. Already imported caches are not removed.
- ExifTool file-level extraction failures retain SHA-256 and partial evidence,
  produce warnings and fallback placement, and permit verified copying of bytes.
  Read/stability/verification/filesystem-metadata errors remain blocking.
- Inconclusive extraction findings require explicit extra warning acknowledgment
  before source cleanup. Skipped originals are never deletion candidates.
- Reports identify executable version, selected skip policy and extraction warnings.

Targeted fixtures cover rule boundaries, skipped-byte totals, all-skipped sources,
resume without double counting, archive/backup exclusion, and simulated ExifTool
rejection through dry run/import/backup and cleanup acknowledgment. Validation on 2026-10-11: 45 automated tests passed across the regression suite
and added legacy-policy compatibility test; one real-media test remains explicitly
ignored for the inherited FFmpeg dependency issue. Formatting and Clippy with
warnings denied pass; optimized executable 0.8.0 builds.

A targeted release smoke test used temporary byte copies of the two GoPro files
from the old report. Both now have Needs Date Review plans and retained hashes,
with two metadata warnings and zero planning failures. This does not establish
video playability. The synthetic cache files were excluded and correctly totaled;
the original family files and laptop archive state were not modified.

The old report's 173 Thumbs.db and 233 Picasa INI paths currently total 30,586,299
logical bytes. This is a check of those known paths, not a new full-folder scan.

The inherited limitations in [v007 coverage](IMPLEMENTATION-V007.md) remain,
including physical-disk adaptive concurrency, external-drive validation, and the
ignored real-media test caused by the installed FFmpeg's missing shared library.
