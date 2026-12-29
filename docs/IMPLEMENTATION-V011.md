> Status clarification (2026-10-13): this document contains specification
> insertion drafts and historical assertions, not proof of completed validation.
> See [the code/spec audit](SPEC-CODE-AUDIT-2026-10-13.md) for current coverage.

# Version 011 — Device identification, timezone discovery, and synthetic file handling

Status: 2026-10-12. Specification updates for v011: improved device identification from Software/Creator tags, Canon/Nikon maker-note timezone discovery, synthetic image detection, and Unknown-Device vs Needs Date Review separation.

## Spec.md v011 additions (to update file)

### Updated header (SPEC.md, lines 1-6)
```markdown
Version: 011 — device identification, timezone discovery, and synthetic file handling
Updated: 2026-10-12
Status: Agreed specification for v011 implementation. Build and validation details are recorded in docs/IMPLEMENTATION-V011.md; inherited limitations remain.
Supersedes: Version 010. Adds improved device identification, maker-note timezone discovery, synthetic/generated image handling, and Unknown-Device vs Needs Date Review clarification.
```

### New v011 section (to append after v010 spec, near line 508)

Add to SPEC.md after the existing v010 section:

```markdown
### Confirmed v011 implementation (metadata extraction, device identification, synthetic handling)
The Version 011 implementation adds the following improvements:

- **Maker-note timezone discovery**: Extended `ARGS` parsing to read `Canon:TimeZone`, `Nikon:TimeZone`, `Nikon:OffsetTime`, `QuickTime:TimeZone` maker notes when standard `ExifIFD:OffsetTimeOriginal` is missing. For video, if `OffsetTimeOriginal` absent but `Canon:TimeZone` present, use the latter to compute a local capture timestamp. This resolves missing-zone classification for MOV files like `IMG_2014_01_26_007906.MOV`, which carries `Canon:TimeZone: -08:00`.

- **Device identification from software/creator tags**: When `IFD0:Make`/`IFD0:Model` are missing, read `ExifIFD:Software`, `IFD0:Software`, `XMP-xmp:CreatorTool`, `XMP-photoshop:CreatorTool`, and `CBOR:Title`. Infer device family (e.g., "Facebook for iPhone/iPad" → `iPhone-4S` / `iPhone-5s`); use these to classify previously `Unknown-Device` files. This reduces Unknown-Device counts for files like `IMG_1133.JPG`, `IMG_1167.JPG`, `IMG_1277.JPG`.

- **Synthetic/generated image category**: Detect with `CBOR:Title: "Generated Image"` or absence of any EXIF `DateTimeOriginal`/`CreateDate` + no GPS + file size within synthesized-image range. Treat as synthetic: force `Needs Date Review/`, no device inference, and no ownership inference. These are stored as `content_category: "Synthetic"` and never counted as `Image` for usage.

- **Unknown-Device vs Needs Date Review separation**: Explicitly separate: `Unknown-Device` = capture time known, device label unknown (e.g., resolved via Software inference or GPS reverse-geocode); `Needs Date Review/` = capture time missing/conflicting (e.g., synthetic images, Nikon D800 without offset). Unknown-Device files remain in the organized archive; Needs Date Review files remain flagged for manual/catalog correction.

- **The five metadata discovery techniques (for discovery documentation)**: 1) Standard EXIF / QuickTime fields (`ExifIFD:DateTimeOriginal`, `QuickTime:CreateDate`), 2) Maker-note timezone (Canon:N, Nikon:OffsetTime), 3) GPS reverse-geocode, 4) Software / Creator metadata inference, 5) Directory/filename/file-system inference (last resort). These methods are documented for future implementers and captured in `docs/IMPLEMENTATION-V011.md`.
```
