mod accounting;
mod artifacts;
mod assets;
mod capacity;
mod catalog;
mod child;
mod dates;
mod db;
mod drill;
mod export;
mod filemeta;
mod fsops;
mod health;
mod location;
mod location_queue;
mod metadata;
mod model;
mod performance;
mod photos;
mod progress;
mod removal;
mod report;
mod run;
mod skip;
mod snapshots;
mod storage;
mod transfer_metrics;
mod transfer_pipeline;
mod validator;
mod workflow;

use crate::{
    catalog::Catalog,
    db::{Inventory, JobDb},
};
use anyhow::{ensure, Context, Result};
use clap::{Parser, Subcommand};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(
    version,
    about = "Household Media Indexer: report-only planning, verified copies, and a portable catalog"
)]
struct Cli {
    /// Explicit laptop-local state directory, outside all input and archive folders
    #[arg(long)]
    state: PathBuf,
    #[command(flatten)]
    performance: performance::Options,
    #[command(subcommand)]
    command: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    /// Preview, archive, and verify locally available macOS Photos items
    Photos(photos::Options),
    /// Managed compression, protected artifacts, extraction and disk-space cleanup
    Artifacts(artifacts::Options),
    /// Initialize an existing dedicated archive or backup folder
    Init {
        #[arg(long)]
        destination: PathBuf,
    },
    /// Plan without copying; populate the location cache in the background unless offline
    DryRun {
        /// Disable HTTP; reuse existing cached locations and retain pending coordinates
        #[arg(long)]
        offline: bool,
        /// Maximum outbound attempts, including retries; shared daily budget still applies
        #[arg(long, default_value_t = 20)]
        max_location_requests: usize,
        #[arg(long)]
        source: PathBuf,
        #[arg(long)]
        destination: Option<PathBuf>,
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// Plan and import a full source folder into an initialized archive
    Import {
        #[arg(long)]
        source: PathBuf,
        #[arg(long)]
        destination: PathBuf,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        read_only: bool,
        #[arg(long)]
        offline: bool,
    },
    /// Resume the same import or dry-run batch; never initiates source cleanup
    Resume {
        #[arg(long)]
        batch: String,
        #[arg(long)]
        offline: bool,
    },
    Backup {
        #[arg(long)]
        batch: String,
        #[arg(long)]
        destination: PathBuf,
    },
    /// Explicitly verify and confirm source removal; an already verified backup may be offline
    Cleanup {
        #[arg(long)]
        batch: String,
    },
    Verify {
        #[arg(long)]
        destination: PathBuf,
    },
    /// Restore and verify samples plus a catalog, then request visual confirmation
    RestorationDrill {
        #[arg(long)]
        destination: PathBuf,
        #[arg(long)]
        workspace: PathBuf,
    },
    /// Explicit local format-health inspection; source scans use a separate cache
    HealthCheck {
        #[arg(long,group="health_scope",required_unless_present_any=["batch","hash","resume"])]
        source: Option<PathBuf>,
        #[arg(long,group="health_scope",required_unless_present_any=["source","hash","resume"])]
        batch: Option<String>,
        #[arg(long,group="health_scope",required_unless_present_any=["source","batch","resume"])]
        hash: Option<String>,
        #[arg(long,group="health_scope",required_unless_present_any=["source","batch","hash"])]
        resume: Option<String>,
        #[arg(long, value_enum, default_value = "quick")]
        depth: health::Depth,
        #[arg(long,value_parser=clap::value_parser!(u64).range(1..))]
        timeout_seconds: Option<u64>,
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// Export descriptions and complete portable JSON; XMP includes JSON companions
    MetadataExport {
        #[arg(long, required_unless_present = "hash", conflicts_with = "hash")]
        batch: Option<String>,
        #[arg(long, required_unless_present = "batch", conflicts_with = "batch")]
        hash: Option<String>,
        #[arg(long)]
        destination: PathBuf,
        #[arg(long, value_enum, default_value = "both")]
        format: export::Format,
    },
    /// Correct related-asset status/membership in the catalog without moving files
    AssetEdit {
        #[arg(long)]
        group: String,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        add_observation: Option<String>,
        #[arg(long)]
        remove_observation: Option<String>,
        #[arg(long, default_value = "related")]
        role: String,
    },
    Status,
    /// Change shared descriptions or provenance-specific labels; no media files are rewritten
    CatalogEdit {
        #[arg(
            long,
            required_unless_present = "observation",
            conflicts_with = "observation"
        )]
        hash: Option<String>,
        #[arg(long, required_unless_present = "hash", conflicts_with = "hash")]
        observation: Option<String>,
        #[arg(long)]
        field: String,
        #[arg(long)]
        value: String,
    },
    /// Print a metadata record and its provenance, for catalog maintenance (not photo search)
    CatalogShow {
        #[arg(long)]
        hash: String,
    },
    CatalogSnapshot {
        #[arg(long)]
        destination: PathBuf,
    },
    CatalogRecover {
        #[arg(long)]
        source: PathBuf,
    },
    /// Configure a private Geoapify key file, or print environment setup instructions
    LocationConfig {
        #[arg(long)]
        key_file: Option<PathBuf>,
    },
    /// Retry catalog metadata only; request budget excludes cache hits
    RetryLocations {
        /// Retry previous no-match results now, preserving successful cached labels
        #[arg(long)]
        refresh_no_match: bool,
        #[arg(long, default_value_t = 20)]
        max_requests: usize,
        #[arg(long)]
        offline: bool,
    },
    /// Approve removal of explicitly listed known copies, preserving read-only locations
    Remove {
        #[arg(long)]
        hash: String,
    },
    SyncRemovals,
    /// Import an old JSON batch as history, preserving data and discarding deletion approvals
    MigrateLegacy {
        #[arg(long)]
        batch: String,
    },
    /// Update mounted paths for a known batch after verifying identities
    Relocate {
        #[arg(long)]
        batch: String,
        #[arg(long)]
        source: Option<PathBuf>,
        #[arg(long)]
        archive: Option<PathBuf>,
        #[arg(long)]
        backup: Option<PathBuf>,
    },
    Benchmark {
        #[arg(long)]
        source: PathBuf,
        #[arg(long)]
        workspace: PathBuf,
        #[arg(long, default_value_t = 100_000_000)]
        max_bytes: u64,
    },
}
fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("__check-json") {
        use serde::Deserialize;
        let path = std::env::args_os().nth(2).context("JSON input absent")?;
        let mut reader = serde_json::Deserializer::from_reader(fs::File::open(path)?);
        serde::de::IgnoredAny::deserialize(&mut reader)?;
        reader.end()?;
        return Ok(());
    }
    let cli = Cli::parse();
    performance::init(cli.performance.clone());
    run::start();
    let result = execute(cli);
    let timing = run::finish(result.is_ok());
    accounting::observe();
    let mut retired_job: Option<(fs::File, std::path::PathBuf)> = None;
    let publication = (|| -> Result<()> {
        if let Ok(Some(path)) = &timing {
            if path.exists() {
                let db = JobDb {
                    db: db::connect(path)?,
                    path: path.clone(),
                };
                let is_job: bool = db.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='job')",
                    [],
                    |r| r.get(0),
                )?;
                if is_job {
                    let job = db.job()?;
                    // Timing is finalized before publishing the final report. Failed runs retain records.
                    let published = workflow::report(&db, &job);
                    if job.mode == "dry-run"
                        && result.is_ok()
                        && published.as_ref().is_ok_and(|ok| *ok)
                    {
                        drop(db);
                        retired_job = Some((fs::File::open(path)?, path.clone()));
                        fs::remove_file(path)?;
                        fsops::sync_dir(path.parent().unwrap())?;
                    }
                    published?;
                } else {
                    let health: bool = db.db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='health_config')",
                        [],
                        |r| r.get(0),
                    )?;
                    if health {
                        health::report(&db.db)?;
                    }
                }
            }
        }
        Ok(())
    })();
    let result = result.and(timing.map(|_| ())).and(publication);
    if result.is_err() {
        let _ = run::finish(false);
    }
    accounting::outcome(result.is_ok());
    accounting::observe();
    let summary_publication = accounting::publish();
    if result.is_err() || summary_publication.is_err() {
        if let Some((mut original, path)) = retired_job.take() {
            let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            std::io::copy(&mut original, &mut tmp)?;
            tmp.as_file().sync_all()?;
            tmp.persist(&path)?;
            fsops::sync_dir(path.parent().unwrap())?;
        }
        let _ = run::finish(false);
        accounting::outcome(false);
        accounting::observe();
    }
    drop(retired_job);
    transfer_metrics::report();
    run::print_summary();
    print!("{}", accounting::summary(false));
    result.and(summary_publication)
}

fn execute(cli: Cli) -> Result<()> {
    let _power = if matches!(
        &cli.command,
        Cmd::DryRun { .. }
            | Cmd::Import { .. }
            | Cmd::Resume { .. }
            | Cmd::Backup { .. }
            | Cmd::Verify { .. }
            | Cmd::HealthCheck { .. }
    ) {
        Some(performance::Power::start())
    } else {
        None
    };
    let proposed_state = fsops::prospective(&cli.state)?;
    // Validate before creating a lock or state folder inside any user input.
    match &cli.command {
        Cmd::Photos(options) => options.validate_paths(&proposed_state)?,
        Cmd::HealthCheck {
            source: Some(source),
            ..
        } => workflow::separate(&proposed_state, &fs::canonicalize(source)?)?,
        Cmd::DryRun {
            source,
            destination,
            ..
        } => {
            workflow::separate(&proposed_state, &fs::canonicalize(source)?)?;
            if let Some(root) = destination {
                workflow::separate(&proposed_state, &fs::canonicalize(root)?)?;
            }
        }
        Cmd::Import {
            source,
            destination,
            ..
        } => {
            workflow::separate(&proposed_state, &fs::canonicalize(source)?)?;
            workflow::separate(&proposed_state, &fs::canonicalize(destination)?)?;
        }
        Cmd::Init { destination }
        | Cmd::Verify { destination }
        | Cmd::CatalogSnapshot { destination }
        | Cmd::Backup { destination, .. }
        | Cmd::RestorationDrill { destination, .. } => {
            workflow::separate(&proposed_state, &fs::canonicalize(destination)?)?
        }
        Cmd::CatalogRecover { source } | Cmd::Benchmark { source, .. } => {
            workflow::separate(&proposed_state, &fs::canonicalize(source)?)?
        }
        _ => {}
    }
    accounting::begin(&proposed_state);
    fs::create_dir_all(&cli.state)?;
    let state = fs::canonicalize(cli.state)?;
    run::hold_lock(fsops::lock(&state)?);
    if matches!(
        &cli.command,
        Cmd::RetryLocations { .. }
            | Cmd::RestorationDrill { .. }
            | Cmd::Benchmark { .. }
            | Cmd::SyncRemovals
            | Cmd::Remove { .. }
            | Cmd::MetadataExport { .. }
    ) {
        let dir = state.join("runs");
        fs::create_dir_all(&dir)?;
        run::attach(&dir.join(format!("{}.sqlite", uuid::Uuid::new_v4())))?;
    }
    match cli.command {
        Cmd::Photos(options) => photos::execute(&state, options)?,
        Cmd::Artifacts(options) => artifacts::execute(options)?,
        Cmd::Init { destination } => {
            let root = fs::canonicalize(destination)?;
            workflow::separate(&state, &root)?;
            Inventory::init(&root)?;
            println!("Initialized {}", root.display());
        }
        Cmd::DryRun {
            source,
            destination,
            report,
            offline,
            max_location_requests,
        } => {
            let db = workflow::new_job(
                &state,
                &source,
                destination.as_deref(),
                report.as_deref(),
                true,
                true,
                offline,
                None,
            )?;
            let mut job = db.job()?;
            job.location_request_limit = max_location_requests;
            db.save_job(&job)?;
            workflow::dry_run(db)?;
        }
        Cmd::Import {
            source,
            destination,
            label,
            read_only,
            offline,
        } => {
            let root = fs::canonicalize(destination)?;
            let _archive_lock = fsops::lock(&root.join(".family-archive"))?;
            let db = workflow::new_job(
                &state,
                &source,
                Some(&root),
                None,
                false,
                read_only,
                offline,
                label.as_deref(),
            )?;
            drop(_archive_lock);
            workflow::import(&state, &db, offline)?;
        }
        Cmd::Resume { batch, offline } => {
            let db = JobDb::open(&state, &batch)?;
            if db.job()?.mode == "dry-run" {
                if offline {
                    let mut job = db.job()?;
                    job.offline = true;
                    db.save_job(&job)?;
                }
                workflow::dry_run(db)?;
            } else {
                workflow::import(&state, &db, offline)?;
            }
        }
        Cmd::Backup { batch, destination } => {
            workflow::backup(&state, &JobDb::open(&state, &batch)?, &destination)?
        }
        Cmd::Cleanup { batch } => workflow::cleanup(&state, &JobDb::open(&state, &batch)?)?,
        Cmd::Verify { destination } => workflow::verify(&state, &destination)?,
        Cmd::RestorationDrill {
            destination,
            workspace,
        } => drill::execute(&state, &destination, &workspace)?,
        Cmd::HealthCheck {
            source,
            batch,
            hash,
            resume,
            depth,
            timeout_seconds,
            report,
        } => health::execute(
            &state,
            source.as_deref(),
            batch.as_deref(),
            hash.as_deref(),
            resume.as_deref(),
            depth,
            timeout_seconds,
            report.as_deref(),
        )?,
        Cmd::MetadataExport {
            batch,
            hash,
            destination,
            format,
        } => export::execute(
            &Catalog::open(&state)?,
            batch.as_deref(),
            hash.as_deref(),
            &destination,
            format,
        )?,
        Cmd::AssetEdit {
            group,
            status,
            add_observation,
            remove_observation,
            role,
        } => assets::edit(
            &Catalog::open(&state)?,
            &group,
            status.as_deref(),
            add_observation.as_deref(),
            remove_observation.as_deref(),
            &role,
        )?,
        Cmd::Status => {
            for dir in ["jobs", "dry-runs"] {
                if let Ok(files) = fs::read_dir(state.join(dir)) {
                    for f in files {
                        let p = f?.path();
                        if p.extension().is_some_and(|s| s == "sqlite") {
                            let id = p.file_stem().unwrap().to_string_lossy();
                            let db = JobDb::open(&state, &id)?;
                            let j = db.job()?;
                            let (count,archived,backup,deleted):(i64,i64,i64,i64)=db.db.query_row("SELECT COUNT(*),COALESCE(SUM(json_extract(data,'$.archived')),0),COALESCE(SUM(json_extract(data,'$.backup_verified') IS NOT NULL),0),COALESCE(SUM(json_extract(data,'$.deleted')),0) FROM entries",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
                            println!("{} {}: {count} files, {archived} archived, {backup} backup verified, {deleted} sources deleted; report {}",j.id,j.mode,j.report.display());
                        }
                    }
                }
            }
            if state.join("catalog.sqlite").exists() {
                let c = Catalog::open(&state)?;
                let pending: i64 = c.db.query_row(
                    "SELECT COUNT(*) FROM content WHERE location_status='pending'",
                    [],
                    |r| r.get(0),
                )?;
                println!("Pending location enrichment: {pending}");
                drill::status(&c)?;
            }
        }
        Cmd::CatalogEdit {
            hash,
            observation,
            field,
            value,
        } => {
            Catalog::open(&state)?.edit(hash.as_deref(), observation.as_deref(), &field, &value)?
        }
        Cmd::CatalogShow { hash } => {
            let cat = Catalog::open(&state)?;
            metadata::valid_hash(&hash)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&export::record(&cat, &hash)?)?
            );
        }
        Cmd::CatalogSnapshot { destination } => {
            let root = fs::canonicalize(destination)?;
            let _l = fsops::lock(&root.join(".family-archive"))?;
            Inventory::open(&root)?;
            Catalog::open(&state)?.snapshot(&root)?;
        }
        Cmd::CatalogRecover { source } => catalog::recover(&state, &fs::canonicalize(source)?)?,
        Cmd::LocationConfig { key_file } => location::configure(key_file.as_deref())?,
        Cmd::RetryLocations {
            max_requests,
            offline,
            refresh_no_match,
        } => {
            if refresh_no_match {
                location_queue::refresh_no_match(&state)?;
            }
            location_queue::retry(&state, offline, max_requests)?;
        }
        Cmd::Remove { hash } => removal::approve(&Catalog::open(&state)?, &hash)?,
        Cmd::SyncRemovals => removal::sync(&Catalog::open(&state)?)?,
        Cmd::MigrateLegacy { batch } => migrate(&state, &batch)?,
        Cmd::Relocate {
            batch,
            source,
            archive,
            backup,
        } => relocate(&state, &batch, source, archive, backup)?,
        Cmd::Benchmark {
            source,
            workspace,
            max_bytes,
        } => benchmark(&source, &workspace, max_bytes)?,
    }
    Ok(())
}
fn benchmark(source: &Path, workspace: &Path, max_bytes: u64) -> Result<()> {
    ensure!(
        max_bytes > 0 && max_bytes <= 10_000_000_000,
        "staging cap is 10 GB"
    );
    let source = fs::canonicalize(source)?;
    let workspace = fs::canonicalize(workspace)?;
    workflow::separate(&source, &workspace)?;
    let temp = tempfile::Builder::new()
        .prefix("family-archive-benchmark-")
        .tempdir_in(workspace)?;
    let mut samples = vec![];
    let mut total = 0;
    for f in walkdir::WalkDir::new(source)
        .follow_links(false)
        .sort_by_file_name()
    {
        let f = f?;
        if f.file_type().is_file() {
            let size = f.metadata()?.len();
            if size <= max_bytes - total {
                total += size;
                samples.push(f.path().to_path_buf());
            }
        }
    }
    let start = std::time::Instant::now();
    let mut classifier = accounting::Classifier::default();
    let hashes: Vec<_> = samples
        .iter()
        .map(|p| {
            let result = fsops::hash(p);
            let kind = classifier.identify(p);
            accounting::file(
                p,
                fs::metadata(p).map(|m| m.len()).unwrap_or(0),
                &kind,
                result.is_ok(),
            );
            result
        })
        .collect::<Result<_>>()?;
    let direct = start.elapsed();
    let start = std::time::Instant::now();
    for (i, p) in samples.iter().enumerate() {
        let out = temp.path().join(i.to_string());
        fs::copy(p, &out)?;
        fs::File::open(&out)?.sync_all()?;
        ensure!(fsops::hash(&out)? == hashes[i], "source changed");
        fs::remove_file(out)?;
    }
    println!("{} files, {total} bytes: direct hashing {:.3}s; staging + hashing {:.3}s. Cache effects apply; not a full import benchmark.",samples.len(),direct.as_secs_f64(),start.elapsed().as_secs_f64());
    Ok(())
}
fn migrate(state: &Path, id: &str) -> Result<()> {
    uuid::Uuid::parse_str(id)?;
    let old: serde_json::Value = fsops::load(&state.join(format!("{id}.json")))?;
    ensure!(
        old["preview"] != true,
        "legacy copied previews cannot become import jobs"
    );
    let source = PathBuf::from(old["source"].as_str().context("legacy source")?);
    let root = PathBuf::from(old["archive"].as_str().context("legacy archive")?);
    let _lock = fsops::lock(&root.join(".family-archive"))?;
    let inv = Inventory::open(&root)?;
    ensure!(
        Some(inv.id.as_str()) == old["archive_id"].as_str(),
        "legacy archive identity mismatch"
    );
    let mut j = model::Job {
        version: 6,
        performance: Default::default(),
        skip_policy: 0,
        location_request_limit: 20,
        id: id.into(),
        mode: "migration-incomplete".into(),
        source_identity: fsops::identity(&source)?,
        archive_identity: Some(fsops::identity(&root)?),
        source: source.clone(),
        destination: Some(root),
        archive_id: Some(inv.id),
        backup: None,
        backup_id: None,
        backup_identity: None,
        report: state.join(format!("{id}.v004.report.txt")),
        label: old["label"].as_str().unwrap_or("Legacy").into(),
        read_only: old["read_only"].as_bool().unwrap_or(true),
        offline: true,
        scanned: true,
        planned: true,
        scan_failures: serde_json::from_value(old["scan_failures"].clone())?,
        created: model::now(),
    };
    let db = if state.join("jobs").join(format!("{id}.sqlite")).exists() {
        let db = JobDb::open(state, id)?;
        ensure!(
            db.job()?.mode == "migration-incomplete",
            "batch already migrated"
        );
        db
    } else {
        JobDb::create(state, &j)?
    };
    let tx = db.db.unchecked_transaction()?;
    for value in old["entries"].as_array().context("legacy entries")? {
        let mut e: model::Entry = serde_json::from_value(value.clone())?;
        e.backup_verified = None;
        e.cleanup_approved = false;
        e.deletion_started = false;
        e.read_only = j.read_only || fsops::protected(&e.source);
        if e.source.exists() {
            e.metadata = Some(metadata::read(&e.source)?);
        }
        db.insert(&e)?;
    }
    j.mode = "import".into();
    db.save_job(&j)?;
    tx.commit()?;
    println!("Migrated batch {id}; old JSON preserved. Prior file placements retained. Backup evidence and deletion approvals must be established again.");
    Ok(())
}
fn relocate(
    state: &Path,
    id: &str,
    source: Option<PathBuf>,
    archive: Option<PathBuf>,
    backup: Option<PathBuf>,
) -> Result<()> {
    let db = JobDb::open(state, id)?;
    let mut j = db.job()?;
    let cat = Catalog::open(state)?;
    for (kind, new) in [("source", source), ("archive", archive), ("backup", backup)] {
        if let Some(new) = new {
            let new = fs::canonicalize(new)?;
            workflow::separate(&new, state)?;
            let (old, identity, archive_id) = match kind {
                "source" => (j.source.clone(), j.source_identity.clone(), None),
                "archive" => (
                    j.destination.clone().context("archive absent")?,
                    j.archive_identity.clone().context("identity absent")?,
                    j.archive_id.clone(),
                ),
                _ => (
                    j.backup.clone().context("backup absent")?,
                    j.backup_identity.clone().context("identity absent")?,
                    j.backup_id.clone(),
                ),
            };
            ensure!(fsops::identity(&new)? == identity, "different volume");
            if let Some(expected) = archive_id {
                ensure!(
                    Inventory::open(&new)?.id == expected,
                    "different archive identity"
                );
            }
            cat.db.execute(
                "UPDATE copies SET root=? WHERE root=? AND kind=?",
                rusqlite::params![fsops::path_string(&new)?, fsops::path_string(&old)?, kind],
            )?;
            // Approval locations do not change automatically: require reconfirmation at new paths.
            cat.db.execute(
                "UPDATE removals SET status='needs-confirmation' WHERE root=? AND status='pending'",
                [fsops::path_string(&old)?],
            )?;
            match kind {
                "source" => {
                    j.source = new.clone();
                    for row in db.stream() {
                        let mut e = row?;
                        e.source = new.join(&e.relative);
                        e.cleanup_approved = false;
                        db.save(&e)?;
                    }
                }
                "archive" => j.destination = Some(new),
                _ => j.backup = Some(new),
            }
        }
    }
    db.save_job(&j)?;
    Ok(())
}
