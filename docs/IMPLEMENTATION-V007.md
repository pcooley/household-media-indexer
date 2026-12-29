# Version 007 build coverage

Accepted product baseline: [SPEC.md](../SPEC.md), version 007 revision 1.
This document records implemented behavior and remaining validation/implementation
work; it does not treat specification approval as proof of implementation.

## Implemented

- Catalog schema 7, job version 7, recoverable pre-migration snapshots and clearing
  of old cleanup approvals; existing archive paths stay frozen.
- Conservative Live Photo, RAW/JPEG and XMP associations, evidence/completeness,
  catalog corrections, group placement and distinct editing-set preservation.
- Group-aware source cleanup and deliberate removal. Explicit inclusion in
  deliberate removal freezes the additional exact copies. Source cleanup remains
  batch-scoped: disconnected/protected/other-batch partners are shown and retained
  until their own eligibility and confirmation are established.
- Separate resumable source-folder and managed health commands, exact-content
  cache, actual checker/depth reporting, HTML reports and catalog warnings.
- Local validator write/network isolation, timeout/process-group termination,
  output/CPU/descriptor limits and sampled resident-memory limit on macOS.
- Extra exact-finding acknowledgment before cleanup of known suspected damage;
  matching preservation copies alone never imply healthy media.
- Shared tags/date corrections with history; private schema-versioned JSON and
  standard XMP exports, provenance/checksum manifest, atomic collision refusal,
  schema-constraint checks, XML parsing and independent ExifTool round-trip test.
- Restoration drills include known related components or report unavailable/large
  components. Health warnings and relationship status accompany sample records.
- Inherited v006 HTML reports, timing/checkpoints, filesystem metadata companions,
  snapshot fallback, Geoapify integration, power-aware metadata worker pool.

## Validation

Latest local result (2026-10-11): 40 tests passed (11 unit, 29 integration),
1 real-media test explicitly ignored for the dependency issue below. Formatting
and Clippy with warnings denied pass. The optimized 0.7.0 executable builds and
passes synthetic report-only dry-run and source-health smoke tests.

Use `cargo test` and `cargo clippy --all-targets -- -D warnings` from the project.
Tests use temporary synthetic fixtures, never family originals or real archives.
Coverage includes legacy regressions, Unicode/XMP exports, provenance, partial
capture dates, export collisions and credential exclusion; complete/partial and
ambiguous groups, RAW/JPEG/XMP variants, conflicting dates; JSON health/cache/resume,
unsupported input, changed-copy invalidation, isolated timeout/write denial,
health acknowledgment and group-removal boundaries.

The real FFmpeg/FFprobe image/video test is explicitly ignored on this build host:
its FFmpeg 7.1.1 installation references missing `libbluray.2.dylib` (only ABI 3 is
installed). Do not count this as a passed decode test. After repairing the tools:

```sh
cargo test v7_health_image_decode_and_video_quick_full_are_distinct -- --ignored
```

Broken validator shared libraries are reported as inconclusive. No global Homebrew
installation was changed by this build. PDF checks need optional qpdf, absent here.

## Remaining gates and current limits

- Test actual drive formats/identities, disconnect/reconnect, exFAT metadata,
  power loss, staging capacity and restoration when the drives are connected.
- Run the real media decode test above with functioning tools. RAW/HEIC are
  currently unsupported health formats; preservation/import still includes them.
- Physical-disk adaptive hash/copy concurrency from the inherited performance
  specification is not complete: I/O is conservatively serialized. The persistent
  metadata pool is bounded and adapts within the selected mode's ceiling.
- Multi-terabyte/file-count measurements remain unproven. Most scan/planning work
  is SQLite-backed; exceptional scan diagnostics, exact-removal lists, and a single
  content record's provenance export can still grow in memory.
- Filesystem attributes over the 16 MiB aggregate bound retain originals and report
  unsupported metadata rather than silently weakening cleanup requirements.
- Association candidate sets over 64 items are kept independently. Detection does
  not exhaustively interpret every vendor's relationship tags; catalog corrections
  remain available. Existing legacy placements are not automatically reorganized.
- Geoapify live quality/attribution tests need a free key. Explicit refresh and
  cross-country ambiguity handling remain inherited enrichment follow-up work.
- A scheduled monthly drill is not installed. `status` reports due dates and the
  operator runs `restoration-drill` with available drives and visually checks samples.

Cross-batch deduplication detection remains a later version, as recorded in SPEC.md.
