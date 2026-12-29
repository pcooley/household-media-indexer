# Version 005 provider decision and sources

> Historical v005 work plan. Current coverage and remaining gates: [version 006](IMPLEMENTATION-V006.md).

# Version 005 implementation tracking

Authoritative requirements: ../SPEC.md (revision 1).

- [x] Provider decision: Geoapify Free; user accepted free-account setup, general-area labels, one request/second, a 2,500-request daily cap, persistent caching with 250-meter approximate reuse, nonblocking pending work, attribution, and no paid or automatic provider fallback.
- [x] Official documentation reviewed 2026-10-11:
  - [x] Pricing and free production use: https://www.geoapify.com/pricing/
  - [x] Storage/caching permissions: https://www.geoapify.com/products-and-services/
  - [x] Reverse-geocoding endpoint and available fields: https://apidocs.geoapify.com/docs/geocoding/reverse-geocoding/
  - [x] Terms: https://www.geoapify.com/terms-and-conditions/
- [x] GeoNames API/downloads were considered but are not an implemented fallback. LocationIQ free caching, OpenCage testing-only access, and public Nominatim bulk restrictions made them less suitable for this workflow. The research and decision trail is preserved in drafts/005-metadata-options.md. Provider terms may change; stop enrichment and report any incompatibility rather than silently adding costs or switching services.
- [x] SQLite catalog and per-file durable job records, with separate drive inventories
- [x] Read-only, full-folder resumable dry run with optional destination inspection
- [x] Batch-scoped deduplication and deterministic collision planning before copy
- [x] Separate cleanup with durable offline backup verification evidence
- [x] Exact-copy deliberate removal with pending/protected locations
- [x] Catalog edits/history, drive snapshots, and recovery without active approvals
- [x] GPS extraction, free-provider cache and metadata-only retry
- [x] Existing-record migration and filesystem-safe copy publication
- [x] Integration tests, CLI documentation, and release build

Physical-drive and live-provider checks remain separate execution gates.