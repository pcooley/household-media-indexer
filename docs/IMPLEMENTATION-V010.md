# Version 010 — continuous workers and final invocation accounting

The file pool now replenishes capacity after each completed entry instead of
waiting for the slowest file in a batch. In-flight work remains bounded by the
adaptive worker limit (at most four); destination allocation and batch duplicate
selection still occur in stable database order after reading finishes.

Each file worker owns a persistent ExifTool process using numbered execute/ready
messages, with per-request status on stderr. A persistent `file` process identifies
content MIME types. Both output streams are drained without blocking; requests
are limited to 120 seconds and 4 MiB per output stream. Broken sessions are dropped
and restarted on the next file. Children are killed and reaped on shutdown or
cancellation. Filenames containing line breaks use a bounded one-shot fallback.
Metadata parsing and per-file preservation/error rules remain in effect.

Final accounting counts each successfully processed source path once in this
invocation, with logical source bytes and Image, Video, Audio, Document, Text,
Archive, Other, Unknown categories. Skipped and failed paths are separate. Cached
resume planning/verification and unchanged imported copies are excluded. New
content categories are additive metadata fields; older retained records may have
Unknown category where content was not classified in this invocation.

Storage snapshots show before/after logical lengths and signed changes for state
and the shared Geoapify budget ledger, including observed WAL/SHM/journal files.
Snapshots retain observed temporary-file names after removal. They do not measure
peak disk allocation or every short-lived journal. Shared-ledger changes can come
from other invocations. Keys are never read or included in the size listing.
Terminal output is compact; final reports contain individual state-file details.
The default report inside state includes its own final size, resolved before
atomic publication. A successful dry-run's deleted resume database remains open
until final summary publication succeeds, allowing restoration if publication fails.

Validation includes helper response equivalence with one-shot ExifTool, recovery
from a killed helper, line-break filenames, continuous refill despite a slow file,
helper reuse, cancellation/child cleanup/resumability, type identification despite
misleading extensions, invocation-only resume totals, temporary-state removal,
and reconciliation of default-report/state sizes. Existing workflow coverage is
retained. No family files or running archive process were modified for testing.

Inherited limits: hashing remains serialized by the existing I/O gate; the
filesystem/disk scheduler was not replaced. This change does not increase HTTP
concurrency, add paid services, or establish full-scale/external-drive performance.
The existing real-media test remains ignored until local FFmpeg is repaired.
