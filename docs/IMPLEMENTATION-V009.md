# Version 009 — dry-run location cache

Implemented a separate SQLite coordinate queue/cache and dedicated network worker.
The file pipeline enqueues work without waiting for HTTP; the notification channel
is bounded and coalesced. HTTP never holds the producer's SQLite transaction.
Exact-coordinate requests are deduplicated and positive results reuse the existing
250-meter lookup-center rule. Reports include queue counts, deferred reasons,
HTTP attempt count, labels, and attribution. Offline runs can accumulate work.
Imports and retry-locations reuse the separate cache. Retry works without a catalog.

Dry-run online default is bounded to 20 attempts (including retries), adjustable
with --max-location-requests. Existing shared rolling budget, spacing, authentication
pause, bounded retries, response limits, and secret redaction remain in force.
429 responses without Retry-After now persist a minimum 60-second pause.
Source files, archive inventories, and catalog are not modified by dry-run caching.
Existing persisted jobs retain their offline setting.

Validation: unit coverage for slow-consumer/producer independence, durable offline
queue, coordinate deduplication, nearby-cache reuse, and absence of catalog creation;
existing location budget and end-to-end workflow tests also pass. Tests suppress
real API credentials. Live provider requests and family GPS were not used.
The existing ignored real-media test still requires a working local FFmpeg install.
Inherited v008 implementation limitations remain unless explicitly addressed here.
