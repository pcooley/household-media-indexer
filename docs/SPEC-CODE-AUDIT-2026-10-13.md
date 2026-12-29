# Specification and code review — 2026-10-13

## Follow-up status — 2026-10-14

The local implementation and validation follow-up is complete in 0.10.2.
Detailed results and limitations supersede the original
remaining-gap list below; that list is retained as the October 13 review history.

- Replaced per-path invocation maps with temporary SQLite; added a 500,000-entry
  stress test. Added bounded 20-file metadata requests, explicit batch-size control,
  source-stamp/response mapping checks, single-file fallback and nonblocking pipes.
- Reconciled date/device/Synthetic rules in SPEC.md. Weak clues remain evidence;
  unconfirmed dates, guessed hardware and arbitrary confidence scores do not become
  capture facts. BMP/MXF fallback recognition and interpretation evidence are tested.
- Kept exact skip-byte reporting while checking filename rules before stat.
- Added country/state ambiguity protection, explicit negative-result refresh and
  stricter Retry-After parsing. Three live public-coordinate checks and cache reuse
  passed; sanitized response fixtures retain attribution.
- Restored the FFmpeg decode test to the default suite: the installed FFmpeg works.
- Completed four stable simulation passes in 64 minutes (mixed 0.10.1/0.10.2 builds).
  Independently verified content hashes and classification counts across reports.
  Future long runs pin one binary and compare content manifests automatically.
- Final default suite: 82 passed; formatting, warning-denied Clippy and release build
  pass. The opt-in simulation test was run separately rather than counted as skipped
  validation. The measured small-file batch benchmark improved mean elapsed time
  about 28%; no general large-archive speed claim is made.

Still unverified: actual external-drive preservation/disconnection/power-loss;
full 500,000-file/multi-terabyte memory/performance; physical-device-aware parallel
hash/copy scheduling. Some exceptional lists can still grow. A final immutable-build
one-hour run is distinguished from the completed mixed-build run in the validation
report. No external archive or backup drive was mounted during this follow-up.

## Original review — 2026-10-13


The current implementation covers much of the preservation workflow and v008–v010,
but it does not implement every v011–v014 statement. This review fixes metadata
correctness and test reliability; it is not delivery of the whole v014 proposal.
The executable is 0.10.1. Metadata interpretation revision 11 is a separate counter.

## Version changes and evidence

Reviewed SPEC.md, stored .grill snapshots, implementation notes, current source,
and automated tests. The checkout is untracked in Git, so this comparison uses
saved documents and current code, not a verified commit-by-commit history.

| Specification | Main change | Code assessment |
| --- | --- | --- |
| v006, October 11 | Metadata companions, restoration drills, timing, reports, persistence | Present in filemeta, drill, snapshots, run and report. Regression tests cover companion corruption, recovery, timing and automated restoration. Physical-drive restoration remains unvalidated. |
| v007, October 11 | Health checks, related assets, portable metadata | Present in health, validator, assets and export; tests cover warning acknowledgment, group boundaries and XMP/JSON round trips. Real media decode test remains ignored. |
| v008, October 11 | Narrow OS/cache skip policy, skipped sizes, extraction-error resilience | Present in skip and workflow. Tests cover exclusion boundaries, all-skipped input, legacy policy and preserving readable bytes after extraction failure. |
| v009, October 11 | Background dry-run coordinate cache and retry queue | Present in location_queue/location; bounded notification channel, persistent cache, rolling budget and offline operation tested. Live provider quality was not tested. |
| v010, October 11 | Continuously replenished workers, persistent helpers, invocation totals/state deltas | Present in workflow, child, accounting and report. Tests cover slow-worker refill, cancellation, resume totals and report/state sizes. Hash/copy I/O remains conservatively serialized. |
| v011/v012, October 13 | Timezone discovery, device hints, Synthetic category, review metrics and validation loop | Partially present but contained correctness and ineffective-test problems. Review fixes and coverage are listed below. Historical claimed classification improvements are not reproduced evidence. |
| v013, embedded proposal | More date fallbacks and confidence rules | Not fully implemented. Rust EXIF backend, historical timezone lookup, MXF-specific fallback and calibrated confidence rules are absent. Unsafe date promotion conflicts with the baseline. |
| v014, appended planned work | Multi-file requests, hash cache, tuning, pre-stat skips and automatic path dates | Bounded raw metadata cache is present after review. Multi-file ExifTool requests are not implemented. Existing pool tuning is simpler than the proposed scheduler. Persistent subprocesses already existed in v010. |

## Correctness fixes and regression coverage

- Folder-name dates remain suggestions, as explicitly confirmed by the user.
  Valid calendar dates are extracted safely from Unicode paths, retained as
  evidence, and never override trustworthy capture dates or resolve conflicts.
  Removed guessed fixed Pacific offsets and unsupported date promotion.
- Qualified maker-note tags are matched correctly. Numeric Canon/Nikon timezone
  values are handled as minutes; recorded offsets can move a UTC video across
  midnight. Conflicting/invalid offsets and UTC-only dates remain unresolved.
  Offsetless video container dates require zone evidence.
- Software can suggest a broad device family with a warning. A creator's name,
  Picasa or Lightroom does not establish hardware or ownership; a known model
  retains priority. No exact iPhone model is invented from Facebook software.
- Explicit CBOR Generated Image evidence yields Synthetic, no capture device or
  date placement. The later MIME classification no longer overwrites Synthetic;
  summary categories include it so totals reconcile. Missing EXIF alone is not
  treated as proof of generation.
- Metadata caching reuses the workflow's existing digest, avoiding a second full
  hash. Each worker caches raw successful extraction, bounded to 256 entries and
  8 MiB of payload, then interprets it for each path. SourceFile and folder evidence
  cannot leak between identical files at different locations. Failures are not
  cached as successful results. Resume uses one interpretation-version constant.
- Persistent helper completion now requires a full matching status line. A split
  pipe read cannot prematurely finish a request or contaminate its successor.
  Tests cover incomplete/mismatched status lines and non-UTF8 diagnostics.
- Reports now include all-included missing-date counts, their known/unknown-device
  partition, and the separate media-only review count. Non-media remains under
  Other Files rather than being mislabeled as media needing organization.
- Location tests cover authentication-pause persistence and original-center cache
  radius, preventing approximate results from extending coverage by chaining.
- Removed unused code/imports/dependency and fixed Clippy findings. The worker
  scheduling fixture uses distinct content so cache hits do not invalidate its
  intended slow-worker/refill assertion.

The review retains the work from the interrupted review and verifies it again
against the current tree. It adds 14 unit tests relative to the initial 16-test
unit suite, and replaces weak integration checks with five active acceptance
checks plus an explicit real-source runner. Existing workflow coverage is retained.

## Validation harness corrections

The old checks included an always-true integrity assertion, assumptions that
completed temporary job databases remained available, and missing-data paths that
could pass without exercising the required behavior. The replacement reads final
report entries, checks actual fixture hashes, duplicate placement and batch IDs,
and fails when reports or required sources are missing.

The real-source runner is explicitly selected, offline, and uses separate state
and saved artifacts. It collects all three source metrics after successful report
publication. A reviewed baseline is optional for initial measurement, mandatory
for a regression claim, and never overwritten automatically. An increase of 100
passes; 101 fails. Changed source counts invalidate the comparison. The repository
baseline is currently empty and provides no measured reference.

## Remaining gaps and decisions for subsequent versions

1. **Large-scale memory and performance:** invocation accounting keeps per-path
   maps, and other exceptional lists can grow. A bounded metadata cache does not
   prove bounded memory for the whole 500,000-file workflow. Multi-terabyte timing,
   disk-aware hash/copy parallelism and multi-file metadata requests remain work.
   The proposed under-15-second metadata target and 80% spawn-cost estimate have
   no reproducible benchmark here; persistent helpers make the spawn premise stale.
2. **Date evidence:** the v013 confidence threshold lacks a definition or calibration.
   Modification times and software names are not capture proof. The confirmed
   folder-suggestion policy now takes precedence. Historical timezone repair and
   vendor-specific fallbacks require evidence rules and representative fixtures.
3. **Device/synthetic taxonomy:** filename, editing application, missing EXIF and
   file size are weak clues. The proposed exact hardware classifications and
   unspecified synthesized-image size range remain unimplemented. Unknown is a
   valid result. A lower review count alone is not evidence of better accuracy.
4. **Skip sizes:** exact logical byte totals still require stat information. The
   pre-stat/no-I/O proposal conflicts with required size reporting. Content reads
   are already avoided for excluded files.
5. **Physical preservation:** test real external filesystems, disconnect/power-loss
   boundaries, attribute restoration and capacity handling before relying on the
   full archive workflow. Synthetic tests do not establish physical-drive readiness.
6. **Health/provider coverage:** real FFmpeg validation remains explicitly ignored;
   its documented local dependency problem is not repaired by this review. Live
   Geoapify response quality, refresh and cross-country cache ambiguity remain
   separate work. No real credentials or family GPS were used for validation.
7. **Long-run metrics:** the one-hour family-data run has not been performed.
   Previous SUMMARY.md claims such as Unknown-Device dropping to zero and proven
   family-file integrity are historical assertions, not verified results here.

The spec now contains a precedence clarification; historical proposal text remains
available for traceability. Implementation-V011/V012 and SUMMARY are marked to
avoid treating draft text as proof. No external drives are required for the default
synthetic test suite.

## Verification

Verified on 2026-10-13 against the final code:

- `cargo test --quiet`: **71 passed**, 0 failed, 2 ignored (30 unit,
  5 metadata acceptance, 36 workflow tests passed).
- `cargo clippy --all-targets -- -D warnings`: passed, no warnings.
- `cargo fmt --check`: passed.
- `cargo build --release`: passed, executable 0.10.1.
- `bash -n tests/integration_runner.sh`: passed.

Ignored: opt-in real-source validation and real-media FFmpeg decode. No family
originals, live provider requests, external-drive copying or deletion were used
in these checks.
