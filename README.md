# Household Media Indexer

**Preserve family photos and videos from scattered folders in a lasting, searchable archive.**

Household Media Indexer is a Rust command-line tool for bringing originals together from old drives, folders, and macOS Photos. It previews where files will go, checks that copies match the originals, and keeps a local catalog of what came from where.

```mermaid
flowchart LR
    S["Source folders or macOS Photos"] --> P["Preview and review"]
    P --> A["Copy and verify archive"]
    A --> B["Copy and verify separate backup"]
    B -.-> C["Optional source cleanup"]
    A --> D["Local catalog"]
```

- **See the plan first.** A folder dry run inventories files and reports proposed paths, duplicates, and space requirements.
- **Keep originals intact.** Imports verify copied bytes. Date evidence guides placement, and uncertain dates go to Needs Date Review.
- **Know what you have.** The local catalog records provenance, supports corrections, and can export JSON and XMP metadata.
- **Decide when to clean up.** Source cleanup is a separate command that requires verified copies on distinct archive and backup volumes.

## Try it on macOS

Install Rust and ExifTool, then build from the source directory. Use a local state directory outside your input, archive, and backup folders.

```sh
cargo build --release
./target/release/household-media-indexer --state "$HOME/.household-media-indexer-state" \
  dry-run --offline --source /path/to/photos \
  --report "$HOME/household-media-indexer-preview.html"
```

Choose a fresh report path outside the source folder. The dry run reads and hashes included files and writes an HTML report to review before importing.

See the [user guide](docs/USER-GUIDE.md) for import, verification, backup, catalog recovery, and macOS Photos. See the [specification](SPEC.md) for detailed behavior.

If you used an earlier build called Family Archive, run the new executable with your existing `--state` path and archive folders.

## License

Released under the [MIT License](LICENSE).
