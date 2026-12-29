use crate::{
    catalog::Catalog,
    db::{Inventory, JobDb},
    fsops, metadata,
    model::{now, Entry, Job, Stored},
    progress::Progress,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension};
use std::{fs, io, path::Path};
use unicode_normalization::UnicodeNormalization;

pub fn separate(a: &Path, b: &Path) -> Result<()> {
    ensure!(
        !a.starts_with(b) && !b.starts_with(a),
        "paths must be separate trees: {} and {}",
        a.display(),
        b.display()
    );
    Ok(())
}
#[allow(clippy::too_many_arguments)]
pub fn new_job(
    state: &Path,
    source: &Path,
    destination: Option<&Path>,
    report: Option<&Path>,
    dry: bool,
    read_only: bool,
    offline: bool,
    label: Option<&str>,
) -> Result<JobDb> {
    let source = fs::canonicalize(source)?;
    ensure!(source.is_dir(), "source must be a directory");
    separate(state, &source)?;
    let destination = destination.map(fs::canonicalize).transpose()?;
    if let Some(d) = &destination {
        ensure!(d.is_dir(), "destination must be a folder");
        separate(&source, d)?;
        separate(state, d)?;
    }
    let id = uuid::Uuid::new_v4().to_string();
    let report = if let Some(p) = report {
        let parent = fs::canonicalize(
            p.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?;
        let p = parent.join(p.file_name().context("report filename")?);
        ensure!(!p.starts_with(&source), "report must be outside source");
        if let Some(d) = &destination {
            ensure!(!p.starts_with(d), "report must be outside destination");
        }
        ensure!(!p.exists(), "report exists; choose a new report path");
        p
    } else {
        state.join("reports").join(format!("{id}.html"))
    };
    let archive_id = if dry {
        None
    } else {
        Some(Inventory::open(destination.as_ref().context("destination required")?)?.id)
    };
    let j = Job {
        version: 8,
        skip_policy: crate::skip::POLICY,
        location_request_limit: 20,
        performance: Default::default(),
        id: id.clone(),
        mode: if dry { "dry-run" } else { "import" }.into(),
        source_identity: fsops::identity(&source)?,
        source: source.clone(),
        archive_identity: if dry {
            None
        } else {
            destination
                .as_ref()
                .map(|p| fsops::identity(p))
                .transpose()?
        },
        destination,
        archive_id,
        backup: None,
        backup_id: None,
        backup_identity: None,
        report,
        label: metadata::label(label.unwrap_or_else(|| {
            source
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Source")
        })),
        read_only: read_only || fsops::protected(&source),
        offline,
        scanned: false,
        planned: false,
        scan_failures: vec![],
        created: now(),
    };
    let db = JobDb::create(state, &j)?;
    println!("Batch {id}");
    Ok(db)
}
fn scan(db: &JobDb, j: &mut Job) -> Result<()> {
    if j.scanned && j.scan_failures.is_empty() {
        return Ok(());
    }
    ensure!(
        fsops::identity(&j.source)? == j.source_identity,
        "source volume changed"
    );
    j.scan_failures.clear();
    let meter = Progress::new("Scanning", None);
    let mut writes = crate::db::AnalysisWrites::new(&db.db);
    for item in walkdir::WalkDir::new(&j.source).follow_links(false) {
        if crate::run::cancelled() {
            writes.flush()?;
        }
        crate::run::check()?;
        writes.flush_due()?;
        match item {
            Ok(f) if f.file_type().is_file() => {
                let result = (|| -> Result<()> {
                    let p = f.path();
                    let relative = p.strip_prefix(&j.source)?;
                    let skip_reason = crate::skip::reason(relative, j.skip_policy);
                    // Exact skipped-byte reporting still requires a stat, but no
                    // excluded file enters hashing or metadata extraction.
                    let size = fs::metadata(p)?.len();
                    if let Some(reason) = skip_reason {
                        // Skip before any EXIF metadata reading
                        crate::accounting::skip(p, size);
                        writes.push(
                            "INSERT OR REPLACE INTO skipped_files VALUES(?,?,?)",
                            vec![
                                fsops::path_string(relative)?.into(),
                                i64::try_from(size)?.into(),
                                reason.to_string().into(),
                            ],
                        )?;
                        return Ok(());
                    }
                    let e = Entry {
                        source: p.into(),
                        relative: relative.into(),
                        size,
                        read_only: j.read_only || fsops::protected(p),
                        ..Default::default()
                    };
                    writes.entry(&e, true)?;
                    Ok(())
                })();
                if let Err(err) = result {
                    crate::accounting::file(
                        f.path(),
                        f.metadata().map(|m| m.len()).unwrap_or(0),
                        "Unknown",
                        false,
                    );
                    j.scan_failures
                        .push(format!("scan {}: {err:#}", f.path().display()));
                    db.save_job(j)?;
                    meter.file(false);
                } else {
                    meter.file(true);
                }
            }
            Ok(f) if f.file_type().is_symlink() => {
                j.scan_failures
                    .push(format!("scan {}: symlink not followed", f.path().display()));
                db.save_job(j)?;
            }
            Ok(f) if !f.file_type().is_dir() => {
                j.scan_failures.push(format!(
                    "scan {}: unsupported special file",
                    f.path().display()
                ));
                db.save_job(j)?;
            }
            Ok(_) => {}
            Err(err) => {
                j.scan_failures.push(format!("scan: {err}"));
                db.save_job(j)?;
            }
        }
    }
    writes.flush()?;
    j.scanned = true;
    db.save_job(j)?;
    meter.finish();
    Ok(())
}
fn inspect_destination(db: &JobDb, j: &mut Job) -> Result<()> {
    let Some(root) = &j.destination else {
        return Ok(());
    };
    let meter = Progress::new("Inspect destination", None);

    // No inventory opening or initialization here: dry run must be strictly read-only.
    for item in walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|f| f.file_name() != ".family-archive")
    {
        crate::run::check()?;
        match item {
            Ok(f) if f.file_type().is_file() => {
                let rel = fsops::path_string(f.path().strip_prefix(root)?)?;
                let attempt = (|| -> Result<String> {
                    let stamp = fsops::stamp(f.path())?;
                    let cached: Option<(Option<String>, Option<String>)> = db
                        .db
                        .query_row(
                            "SELECT hash,stamp FROM destination_files WHERE path=?",
                            [&rel],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()?;
                    if let Some((Some(h), Some(s))) = cached {
                        if s == stamp {
                            return Ok(h);
                        }
                    }
                    let h = fsops::hash_progress(f.path(), Some(&meter))?;
                    db.db.execute("INSERT INTO destination_files VALUES(?,?,?,NULL) ON CONFLICT(path) DO UPDATE SET hash=excluded.hash,stamp=excluded.stamp,failure=NULL",params![rel,h,stamp])?;
                    Ok(h)
                })();
                match attempt {
                    Ok(h) => {
                        db.db.execute(
                            "INSERT OR REPLACE INTO planning_prior VALUES(?,?)",
                            params![collision_key(&rel), h],
                        )?;
                        meter.file(true);
                    }
                    Err(err) => {
                        j.scan_failures.push(format!(
                            "inspect destination {}: {err:#}",
                            f.path().display()
                        ));
                        meter.file(false);
                    }
                }
            }
            Ok(f) if f.file_type().is_symlink() => {
                j.scan_failures.push(format!(
                    "inspect destination {}: symlink not followed",
                    f.path().display()
                ));
            }
            Ok(f) if !f.file_type().is_dir() => {
                j.scan_failures.push(format!(
                    "scan {}: unsupported special file",
                    f.path().display()
                ));
                db.save_job(j)?;
            }
            Ok(_) => {}
            Err(err) => j.scan_failures.push(format!("inspect destination: {err}")),
        }
    }
    db.save_job(j)?;
    meter.finish();
    Ok(())
}
fn collision_key(path: &str) -> String {
    path.nfd().flat_map(char::to_lowercase).collect()
}
fn allocate(base: &Path, j: &Job, e: &Entry, db: &JobDb) -> Result<String> {
    let first = fsops::path_string(base)?;
    if let Some(root) = &j.destination {
        fsops::safe(root, &first)?;
    }
    let exists = |p: &str| -> bool {
        j.destination
            .as_ref()
            .is_some_and(|d| fsops::safe(d, p).map(|p| p.exists()).unwrap_or(true))
    };
    if !occupied(db, &first)? && !exists(&first) {
        reserve(db, &first)?;
        return Ok(first);
    }
    use sha2::{Digest, Sha256};
    let parent = e.relative.parent().unwrap_or(Path::new(""));
    let parent_id = format!(
        "{:x}",
        Sha256::digest(fsops::path_string(parent)?.as_bytes())
    );
    let folder = format!("{}-{}-{}", j.label, j.id, parent_id);
    for n in 0..1_000_000u64 {
        let sub = if n == 0 {
            folder.clone()
        } else {
            format!("{folder}-{n}")
        };
        let candidate = if e.metadata.as_ref().is_some_and(|m| !m.media) {
            fsops::path_string(&Path::new("Other Files").join(sub).join(&e.relative))?
        } else {
            fsops::path_string(
                &base
                    .parent()
                    .context("destination parent")?
                    .join(sub)
                    .join(e.relative.file_name().context("filename")?),
            )?
        };
        if !occupied(db, &candidate)? && !exists(&candidate) {
            reserve(db, &candidate)?;
            return Ok(candidate);
        }
    }
    anyhow::bail!("could not allocate a collision-free path")
}
fn occupied(db: &JobDb, path: &str) -> Result<bool> {
    Ok(db.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM planning_occupied WHERE path=?)",
        [collision_key(path)],
        |r| r.get(0),
    )?)
}
fn reserve(db: &JobDb, path: &str) -> Result<()> {
    db.db.execute(
        "INSERT OR IGNORE INTO planning_occupied VALUES(?)",
        [collision_key(path)],
    )?;
    Ok(())
}
struct HashedEntry {
    entry: Entry,
    stamp: Option<String>,
    processed: bool,
}
fn hash_entry(mut e: Entry, meter: &Progress) -> HashedEntry {
    let mut processed = false;
    let result = (|| -> Result<Option<String>> {
        if e.deleted {
            return Ok(None);
        }
        let stamp = fsops::stamp(&e.source)?;
        if e.source_stamp.as_ref() == Some(&stamp)
            && e.hash.is_some()
            && e.metadata.as_ref().is_some_and(|m| {
                m.interpretation_version == metadata::INTERPRETATION_VERSION
                    && m.extraction_error.is_none()
            })
            && e.filesystem.is_some()
        {
            return Ok(None);
        }
        processed = true;
        let digest = fsops::hash_progress(&e.source, Some(meter))?;
        if let Some(old) = &e.hash {
            ensure!(
                *old == digest,
                "source contents changed; create a new batch"
            );
        }
        e.hash = Some(digest);
        Ok(Some(stamp))
    })();
    let stamp = match result {
        Ok(stamp) => {
            if !e.deleted {
                e.failure = None;
            }
            stamp
        }
        Err(error) => {
            e.failure = Some(format!("plan: {error:#}"));
            None
        }
    };
    HashedEntry {
        entry: e,
        stamp,
        processed,
    }
}
fn read_entry(
    hashed: HashedEntry,
    meter: &Progress,
    reader: &mut metadata::Reader,
    classifier: &mut crate::accounting::Classifier,
) -> Entry {
    let HashedEntry {
        mut entry,
        stamp,
        processed,
    } = hashed;
    if entry.deleted {
        return entry;
    }
    if let Some(stamp) = stamp {
        let result = (|| -> Result<()> {
            let _permit = crate::storage::acquire(&[&entry.source])?;
            ensure!(
                fsops::stamp(&entry.source)? == stamp,
                "source changed between hashing and metadata"
            );
            meter.operation("Metadata", &entry.source);
            let _active = crate::performance::activity("metadata");
            let mut metadata = reader.read_hashed(&entry.source, entry.hash.as_deref())?;
            if metadata.content_category.as_deref() != Some("Synthetic") {
                metadata.content_category = Some(classifier.identify(&entry.source));
            }
            let filesystem = crate::filemeta::read(&entry.source)?;
            ensure!(
                fsops::stamp(&entry.source)? == stamp,
                "source changed while reading metadata"
            );
            entry.size = fs::metadata(&entry.source)?.len();
            entry.source_stamp = Some(stamp);
            entry.metadata = Some(metadata);
            entry.filesystem = Some(filesystem);
            Ok(())
        })();
        entry.failure = result.err().map(|error| format!("plan: {error:#}"));
    }
    if processed || entry.failure.is_some() {
        crate::accounting::file(
            &entry.source,
            entry.size,
            entry
                .metadata
                .as_ref()
                .and_then(|m| m.content_category.as_deref())
                .unwrap_or("Unknown"),
            entry.failure.is_none(),
        );
    }
    if let Some(error) = &entry.failure {
        meter.message(&format!("{}: {error}", entry.source.display()));
    }
    entry
}

pub fn plan(
    db: &JobDb,
    j: &mut Job,
    inv: Option<&Inventory>,
    catalog: Option<&Catalog>,
    locations: Option<&crate::location_queue::Worker>,
) -> Result<()> {
    ensure!(
        fsops::identity(&j.source)? == j.source_identity,
        "source volume changed"
    );
    scan(db, j)?;
    // Replan unpublished paths under current evidence. Published archive paths
    // remain stable, including a file published immediately before interruption.
    let mut replan = crate::db::AnalysisWrites::new(&db.db);
    for row in db.stream() {
        let mut e = row?;
        if !e.archived && e.archive_stamp.is_none() && !e.deleted && e.destination.is_some() {
            let published = match (&j.destination, &e.destination) {
                (Some(root), Some(rel)) => fsops::safe(root, rel)?.exists(),
                _ => false,
            };
            if !published {
                e.destination = None;
                e.duplicate_of = None;
                e.reused_photos_original = false;
                replan.entry(&e, false)?;
            }
        }
    }
    replan.flush()?;

    db.db.execute_batch("DROP TABLE IF EXISTS planning_prior;DROP TABLE IF EXISTS planning_occupied;DROP TABLE IF EXISTS planning_hashes;CREATE TEMP TABLE planning_prior(path TEXT PRIMARY KEY,hash TEXT);CREATE INDEX planning_prior_hash ON planning_prior(hash);CREATE TEMP TABLE planning_occupied(path TEXT PRIMARY KEY);CREATE TEMP TABLE planning_hashes(hash TEXT PRIMARY KEY,destination TEXT,relative TEXT);")?;
    if let Some(inv) = inv {
        for row in inv.stream() {
            let f = row?;
            db.db.execute(
                "INSERT OR REPLACE INTO planning_prior VALUES(?,?)",
                params![collision_key(&f.path), f.hash],
            )?;
        }
        let mut q = inv.db.prepare("SELECT path FROM retired")?;
        for row in q.query_map([], |r| r.get::<_, String>(0))? {
            reserve(db, &row?)?;
        }
    } else {
        inspect_destination(db, j)?;
    }
    db.db.execute(
        "INSERT OR IGNORE INTO planning_occupied SELECT path FROM planning_prior",
        [],
    )?;
    if j.mode != "dry-run" {
        for row in db.stream() {
            let e = row?;
            if let (Some(_h), Some(dest)) = (&e.hash, &e.destination) {
                reserve(db, dest)?;
                db.db.execute(
                    "INSERT OR IGNORE INTO planning_hashes VALUES(?,?,?)",
                    params![
                        crate::assets::key(&e),
                        dest,
                        fsops::path_string(&e.relative)?
                    ],
                )?;
            }
        }
    }
    let meter = Progress::new("Plan / hash", Some(db.count()?));
    let mut queue_enabled = true;
    let batch_size = crate::performance::batch_size(db.count()?);
    let mut writes = crate::db::AnalysisWrites::new(&db.db);
    let stopped = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| -> Result<()> {
        use std::sync::{
            atomic::Ordering,
            mpsc::{sync_channel, RecvTimeoutError, TrySendError},
            Arc, Mutex,
        };
        use std::time::{Duration, Instant};
        let stopped = &stopped;
        let (sender, receiver) = sync_channel::<Entry>(120);
        let receiver = Arc::new(Mutex::new(receiver));
        let (hashed, hashes) = sync_channel::<HashedEntry>(40);
        let hashes = Arc::new(Mutex::new(hashes));
        let (completed, results) = sync_channel::<Entry>(16);
        let mut handles = Vec::new();
        for index in 0..4 {
            let receiver = receiver.clone();
            let hashed = hashed.clone();
            let meter = &meter;
            handles.push(scope.spawn(move || {
                while !stopped.load(Ordering::Relaxed) && !crate::run::cancelled() {
                    if index >= crate::performance::hash_workers() {
                        std::thread::park_timeout(Duration::from_millis(20));
                        continue;
                    }
                    let item = receiver
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_millis(50));
                    match item {
                        Ok(entry) => {
                            if hashed.send(hash_entry(entry, meter)).is_err() {
                                break;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            }));
        }
        drop(receiver);
        drop(hashed);
        for index in 0..4 {
            let hashes = hashes.clone();
            let completed = completed.clone();
            let meter = &meter;
            handles.push(scope.spawn(move || {
                let mut reader = metadata::Reader::default();
                let mut classifier = crate::accounting::Classifier::default();
                while !stopped.load(Ordering::Relaxed) && !crate::run::cancelled() {
                    if index >= crate::performance::workers() {
                        std::thread::park_timeout(Duration::from_millis(20));
                        continue;
                    }
                    let mut entries = Vec::with_capacity(batch_size);
                    {
                        let hashes = hashes.lock().unwrap();
                        match hashes.recv_timeout(Duration::from_millis(50)) {
                            Ok(entry) => entries.push(entry),
                            Err(RecvTimeoutError::Timeout) => continue,
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                        // Batch ready hash results, never wait for a particular slow file.
                        let until = Instant::now() + Duration::from_millis(10);
                        while entries.len() < batch_size {
                            match hashes
                                .recv_timeout(until.saturating_duration_since(Instant::now()))
                            {
                                Ok(entry) => entries.push(entry),
                                Err(_) => break,
                            }
                        }
                    }
                    let paths: Vec<_> = entries
                        .iter()
                        .filter(|e| e.stamp.is_some() && !reader.cached(e.entry.hash.as_deref()))
                        .map(|e| e.entry.source.clone())
                        .collect();
                    let refs: Vec<_> = paths.iter().map(|p| p.as_path()).collect();
                    if !paths.is_empty() {
                        // A failed prefetch is retried individually with path-specific errors.
                        if let Ok(_permit) = crate::storage::acquire(&refs) {
                            let _active = crate::performance::activity("metadata");
                            reader.prefetch(&paths);
                        }
                    }
                    for entry in entries {
                        if stopped.load(Ordering::Relaxed) || crate::run::cancelled() {
                            return;
                        }
                        if completed
                            .send(read_entry(entry, meter, &mut reader, &mut classifier))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }));
        }
        drop(hashes);
        drop(completed);
        let outcome = (|| -> Result<()> {
            let mut input = db.stream();
            let mut pending = None;
            let mut inflight = 0usize;
            let mut exhausted = false;
            let mut began = Instant::now();
            let (mut observed, mut observed_bytes) = (0usize, 0u64);
            loop {
                if crate::run::cancelled() {
                    writes.flush()?;
                }
                crate::run::check()?;
                writes.flush_due()?;
                while !exhausted && inflight < 120 {
                    if pending.is_none() {
                        pending = input.next().transpose()?;
                        if pending.is_none() {
                            exhausted = true;
                            break;
                        }
                    }
                    match sender.try_send(pending.take().unwrap()) {
                        Ok(()) => inflight += 1,
                        Err(TrySendError::Full(entry)) => {
                            pending = Some(entry);
                            break;
                        }
                        Err(TrySendError::Disconnected(_)) => {
                            anyhow::bail!("hash workers stopped unexpectedly")
                        }
                    }
                }
                if inflight == 0 && exhausted {
                    break;
                }
                let e = match results.recv_timeout(Duration::from_millis(20)) {
                    Ok(e) => e,
                    Err(RecvTimeoutError::Timeout) => {
                        ensure!(
                            !handles.iter().any(|h| h.is_finished()),
                            "planning worker exited before completing its work"
                        );
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        anyhow::bail!("metadata workers stopped unexpectedly")
                    }
                };
                inflight -= 1;
                observed += 1;
                observed_bytes += e.size;
                writes.entry(&e, false)?;
                if queue_enabled && e.failure.is_none() {
                    if let (Some(queue), Some(metadata)) = (locations, &e.metadata) {
                        if let Err(error) = queue.enqueue(metadata) {
                            meter.message(&format!(
                                "Location queue unavailable; file planning continues: {error}"
                            ));
                            db.db.execute(
                                "INSERT INTO location_errors VALUES(?)",
                                [error.to_string()],
                            )?;
                            queue_enabled = false;
                        }
                    }
                }
                meter.file(e.failure.is_none());
                if began.elapsed() >= Duration::from_secs(5) {
                    if let Some(reason) = crate::performance::observe(
                        observed,
                        observed_bytes,
                        began.elapsed().as_secs_f64(),
                    ) {
                        db.db.execute_batch(
                            "CREATE TABLE IF NOT EXISTS diagnostics(at TEXT,reason TEXT)",
                        )?;
                        db.db.execute(
                            "INSERT INTO diagnostics VALUES(?,?)",
                            params![now(), reason],
                        )?;
                    }
                    began = Instant::now();
                    observed = 0;
                    observed_bytes = 0;
                }
            }
            writes.flush()
        })();
        stopped.store(true, Ordering::Relaxed);
        drop(sender);
        drop(results);
        for handle in handles {
            handle
                .join()
                .map_err(|_| anyhow::anyhow!("planning worker panicked"))?;
        }
        outcome
    })?;
    writes.flush()?;
    meter.finish();
    let meter = Progress::new("Planning / date evidence", None);
    crate::dates::apply(db)?;
    meter.finish();
    let meter = Progress::new("Planning / associations", None);
    crate::assets::detect(db, j)?;
    meter.finish();
    let meter = Progress::new("Finalizing plan", Some(db.count()?));
    let photos_originals = inv
        .map(crate::photos::has_originals)
        .transpose()?
        .unwrap_or(false);
    let mut input = db.stream();
    loop {
        if crate::run::cancelled() {
            writes.flush()?;
        }
        crate::run::check()?;
        let entries = input.by_ref().take(100).collect::<Result<Vec<_>>>()?;
        if entries.is_empty() {
            break;
        }
        for mut e in entries {
            meter.file(e.failure.is_none());
            if e.deleted || e.failure.is_some() {
                continue;
            }
            if j.mode == "dry-run" {
                e.destination = None;
                e.duplicate_of = None;
            }
            let digest = e.hash.as_ref().context("missing hash after planning")?;
            e.prior_match = db.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM planning_prior WHERE hash=?)",
                [digest],
                |r| r.get(0),
            )?;
            if e.destination.is_none() {
                let prior: Option<(String, String)> = db
                    .db
                    .query_row(
                        "SELECT destination,relative FROM planning_hashes WHERE hash=?",
                        [crate::assets::key(&e)],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let photos_match = match (inv, catalog, &j.destination) {
                    (Some(inv), Some(cat), Some(root)) if photos_originals && prior.is_none() => {
                        crate::photos::find_original(inv, cat, root, digest)?
                    }
                    _ => None,
                };
                if let Some(dest) = photos_match {
                    db.db.execute(
                        "INSERT INTO planning_hashes VALUES(?,?,?)",
                        params![
                            crate::assets::key(&e),
                            dest,
                            fsops::path_string(&e.relative)?
                        ],
                    )?;
                    e.destination = Some(dest);
                    e.reused_photos_original = true;
                } else if let Some((dest, rel)) = prior {
                    e.destination = Some(dest);
                    e.duplicate_of = Some(rel)
                } else {
                    let base = if let Some(folder) = &e.group_folder {
                        Ok(Path::new(folder)
                            .join(e.relative.file_name().context("asset filename")?))
                    } else {
                        metadata::destination(e.metadata.as_ref().unwrap(), &e.relative)
                    };
                    let attempt = base.and_then(|base| allocate(&base, j, &e, db));
                    match attempt {
                        Ok(dest) => {
                            db.db.execute(
                                "INSERT INTO planning_hashes VALUES(?,?,?)",
                                params![
                                    crate::assets::key(&e),
                                    dest,
                                    fsops::path_string(&e.relative)?
                                ],
                            )?;
                            e.destination = Some(dest)
                        }
                        Err(err) => e.failure = Some(format!("plan: {err:#}")),
                    }
                }
            }
            writes.entry(&e, false)?;
        }
        writes.flush_due()?;
    }
    writes.flush()?;
    j.planned = true;
    db.save_job(j)?;
    meter.finish();
    Ok(())
}
pub fn report(db: &JobDb, j: &Job) -> Result<bool> {
    crate::accounting::report(&j.report);
    crate::report::write(db, j)
}
pub fn dry_run(db: JobDb) -> Result<()> {
    crate::run::attach(&db.path)?;
    crate::performance::job(&db)?;
    let mut j = db.job()?;
    ensure!(j.mode == "dry-run", "not a dry-run batch");
    crate::storage::configure(Some(&j.source), j.destination.as_deref())?;
    db.db.execute_batch("CREATE TABLE IF NOT EXISTS location_run(data TEXT NOT NULL);CREATE TABLE IF NOT EXISTS location_errors(error TEXT NOT NULL);DELETE FROM location_errors;DELETE FROM location_run;")?;
    let state = db
        .path
        .parent()
        .and_then(Path::parent)
        .context("state directory")?;
    let queue = match crate::location_queue::Worker::start(
        state,
        &j.id,
        j.offline,
        j.location_request_limit,
    ) {
        Ok(queue) => Some(queue),
        Err(e) => {
            eprintln!("Location cache unavailable; file planning continues: {e}");
            db.db
                .execute("INSERT INTO location_errors VALUES(?)", [e.to_string()])?;
            None
        }
    };
    let planned = plan(&db, &mut j, None, None, queue.as_ref());
    if let Some(queue) = queue {
        if planned.is_ok() {
            let summary = match queue.finish() {
                Ok(summary) => summary,
                Err(e) => crate::location_queue::Summary {
                    error: Some(e.to_string()),
                    ..Default::default()
                },
            };
            println!(
                "Locations: {} unique, {} cached, {} no match, {} pending; {} HTTP attempts",
                summary.unique, summary.cached, summary.no_match, summary.pending, summary.attempts
            );
            for (reason, count) in &summary.deferred_reasons {
                println!("Locations deferred: {count} ({reason})");
            }
            if let Some(error) = &summary.error {
                eprintln!("Location cache: {error}");
            }
            db.db.execute("DELETE FROM location_run", [])?;
            db.db.execute(
                "INSERT INTO location_run VALUES(?)",
                [serde_json::to_string(&summary)?],
            )?;
        } // On failure, Drop stops the worker; its durable queue is retained.
    }
    planned?;
    crate::run::check()?;
    let complete = report(&db, &j)?;

    ensure!(complete,"dry run incomplete; retain temporary progress and resume the batch after resolving failures");
    Ok(())
}
pub fn import(state: &Path, db: &JobDb, offline: bool) -> Result<()> {
    crate::run::attach(&db.path)?;
    crate::performance::job(db)?;
    let mut j = db.job()?;
    ensure!(j.mode == "import", "not an import batch");
    let root = j.destination.clone().context("archive missing")?;
    crate::storage::configure(Some(&j.source), Some(&root))?;
    let _lock = fsops::lock(&root.join(".family-archive"))?;
    let inv = Inventory::open(&root)?;
    ensure!(Some(&inv.id) == j.archive_id.as_ref(), "wrong archive");
    ensure!(
        Some(fsops::identity(&root)?) == j.archive_identity,
        "archive volume changed"
    );
    let catalog = Catalog::open(state)?;
    plan(db, &mut j, Some(&inv), Some(&catalog), None)?;
    let mut required = 0u64;
    for row in db.stream() {
        let e = row?;
        if e.duplicate_of.is_none() {
            if let Some(rel) = &e.destination {
                if !fsops::safe(&root, rel)?.exists() {
                    required = required.checked_add(e.size).context("space overflow")?;
                }
            }
        }
    }
    ensure!(
        required
            .checked_add(crate::capacity::RESERVE)
            .is_some_and(|n| n <= fs2::available_space(&root).unwrap_or(0)),
        "insufficient destination space for planned copies ({required} bytes)"
    );
    let meter = Progress::new("Import", Some(db.count()?));
    let prepare = |e: &Entry| -> Result<()> {
        let observing = crate::transfer_metrics::span(crate::transfer_metrics::Stage::Observe);
        catalog.observe(&j, e)?;
        crate::assets::record(&catalog, &j, e)?;
        drop(observing);
        let digest = e.hash.as_ref().context("unplanned source")?;
        let rel = e.destination.as_ref().context("unplanned destination")?;
        ensure!(
            !catalog.removal_for_path(&inv.id, rel, digest)?,
            "this batch copy was approved for removal; do not recreate it on resume"
        );
        Ok(())
    };
    let transfer = |e: &Entry| -> Result<bool> {
        let digest = e.hash.as_ref().context("unplanned source")?;
        let rel = e.destination.as_ref().context("unplanned destination")?;
        let target = fsops::safe(&root, rel)?;
        let unchanged = e.archived
            && e.source_stamp.as_ref() == fsops::stamp(&e.source).ok().as_ref()
            && e.archive_stamp.as_ref() == fsops::stamp(&target).ok().as_ref();
        if !unchanged {
            if e.source_stamp != fsops::stamp(&e.source).ok() {
                ensure!(
                    fsops::hash_progress(&e.source, Some(&meter))? == *digest,
                    "source changed after planning"
                );
            }
            fsops::copy_verified(&e.source, &root, rel, digest, &meter)?;
        }
        Ok(!unchanged)
    };
    let finish = |mut e: Entry, transferred: Result<bool>| -> Result<()> {
        let worked = transferred.as_ref().copied().unwrap_or(false);
        let attempt = transferred.and_then(|_| -> Result<()> {
            let target = fsops::safe(
                &root,
                e.destination.as_deref().context("destination missing")?,
            )?;
            let metadata = crate::transfer_metrics::span(crate::transfer_metrics::Stage::Metadata);
            crate::filemeta::preserve(state, &root, &j, &mut e, &catalog, &inv)?;
            drop(metadata);
            let _recording = crate::transfer_metrics::span(crate::transfer_metrics::Stage::Record);
            let digest = e.hash.as_ref().context("hash")?;
            let rel = e.destination.as_ref().context("destination")?;
            let stamp = fsops::stamp(&target)?;
            inv.put(&Stored {
                path: rel.clone(),
                hash: digest.clone(),
                size: e.size,
                batch: j.id.clone(),
                stamp: Some(stamp.clone()),
            })?;
            catalog.copy(
                digest,
                "archive",
                &root,
                rel,
                j.archive_identity
                    .as_deref()
                    .context("archive identity missing")?,
                Some(&inv.id),
                false,
                "verified",
                Some(&now()),
                Some(&stamp),
            )?;
            e.archive_stamp = Some(stamp);
            e.archived = true;
            Ok(())
        });
        e.failure = attempt.err().map(|err| format!("import: {err:#}"));
        if worked || e.failure.is_some() {
            crate::accounting::file(
                &e.source,
                e.size,
                e.metadata
                    .as_ref()
                    .and_then(|m| m.content_category.as_deref())
                    .unwrap_or("Unknown"),
                e.failure.is_none(),
            );
        }
        let checkpoint = crate::transfer_metrics::span(crate::transfer_metrics::Stage::Checkpoint);
        db.save(&e)?;
        drop(checkpoint);
        meter.file(e.failure.is_none());
        Ok(())
    };
    let entries = db.stream().filter_map(|row| match row {
        Ok(e) if e.deleted => {
            meter.skip();
            None
        }
        Ok(e) if e.failure.is_some() => {
            meter.file(false);
            None
        }
        other => Some(other),
    });
    if crate::performance::copy_pipeline_enabled() {
        crate::transfer_pipeline::run(
            entries,
            crate::performance::copy_workers(),
            |e| {
                e.destination
                    .clone()
                    .unwrap_or_else(|| e.relative.to_string_lossy().into_owned())
            },
            prepare,
            transfer,
            finish,
        )?;
    } else {
        for row in entries {
            let e = row?;
            crate::run::check()?;
            let outcome = prepare(&e).and_then(|_| transfer(&e));
            finish(e, outcome)?;
        }
    }
    meter.finish();
    if let Err(err) = crate::location::enrich(&catalog, state, offline || j.offline, 20) {
        eprintln!("Location enrichment pending: {err:#}");
    }
    crate::run::check()?;
    catalog.snapshot(&root)?;
    ensure!(report(db, &j)?, "import incomplete; see report");
    Ok(())
}
pub fn backup(state: &Path, db: &JobDb, destination: &Path) -> Result<()> {
    crate::run::attach(&db.path)?;
    crate::performance::job(db)?;
    let mut j = db.job()?;
    ensure!(j.mode == "import", "dry runs cannot be backed up");
    let archive = j.destination.clone().context("archive missing")?;
    let root = fs::canonicalize(destination)?;
    crate::storage::configure(Some(&archive), Some(&root))?;
    separate(&root, &archive)?;
    separate(&root, &j.source)?;
    separate(&root, state)?;
    let _a = fsops::lock(&archive.join(".family-archive"))?;
    let _b = fsops::lock(&root.join(".family-archive"))?;
    let a = Inventory::open(&archive)?;
    let b = Inventory::open(&root)?;
    ensure!(
        Some(&a.id) == j.archive_id.as_ref() && a.id != b.id,
        "wrong archive or backup"
    );
    ensure!(
        j.backup_id.as_ref().is_none_or(|id| id == &b.id),
        "backup identity differs from this batch"
    );
    j.backup = Some(root.clone());
    j.backup_id = Some(b.id.clone());
    j.backup_identity = Some(fsops::identity(&root)?);
    db.save_job(&j)?;
    let cat = Catalog::open(state)?;
    let meter = Progress::new("Backup", Some(db.count()?));
    for row in db.stream() {
        let mut e = row?;
        crate::run::check()?;
        if !e.archived
            || e.failure
                .as_ref()
                .is_some_and(|f| !f.starts_with("backup:"))
        {
            meter.skip();
            continue;
        }
        let mut reused = false;
        let attempt = (|| -> Result<()> {
            let h = e.hash.as_ref().context("missing hash")?;
            let rel = e.destination.as_ref().context("missing destination")?;
            ensure!(
                !cat.removal_for_path(&a.id, rel, h)?,
                "this archive copy has approved removal; use sync-removals"
            );
            let src = fsops::safe(&archive, rel)?;
            let target = fsops::safe(&root, rel)?;
            if e.backup_verified.is_some()
                && e.archive_stamp.is_some()
                && e.backup_stamp.is_some()
                && e.archive_stamp == fsops::stamp(&src).ok()
                && e.backup_stamp == fsops::stamp(&target).ok()
                && e.metadata_backup.is_some()
                && crate::filemeta::verify(&root, &j, &e).is_ok()
                && cat.evidence(&b.id, rel, h)?
            {
                reused = true;
                return Ok(());
            }
            if fsops::hash_progress(&src, Some(&meter))? != *h {
                cat.invalidate(&a.id, rel, "archive mismatch")?;
                anyhow::bail!("archive checksum mismatch");
            }
            fsops::copy_verified(&src, &root, rel, h, &meter)?;
            crate::filemeta::verify(&archive, &j, &e)?;
            let (companion, _) = crate::filemeta::companion(&j, &e)?;
            let meta_source = fsops::safe(&archive, &companion)?;
            let meta_hash = fsops::hash(&meta_source)?;
            fsops::copy_verified(&meta_source, &root, &companion, &meta_hash, &meter)?;
            crate::filemeta::verify(&root, &j, &e)?;
            b.db.execute(
                "INSERT OR REPLACE INTO metadata_files VALUES(?,?,?,?)",
                params![
                    companion,
                    meta_hash,
                    h,
                    format!("{}:{}", j.id, e.relative.display())
                ],
            )?;
            if e.duplicate_of.is_none() && !e.reused_photos_original {
                if let Some(m) = &e.filesystem {
                    if let Err(err) = crate::filemeta::restore(&target, m) {
                        meter.message(&format!("Backup metadata preserved in companion: {err}"));
                    }
                }
            }
            e.metadata_backup = Some(meta_hash);
            cat.db.execute(
                "UPDATE filesystem_metadata SET backup_verified=? WHERE observation=?",
                params![now(), format!("{}:{}", j.id, e.relative.display())],
            )?;
            let stamp = fsops::stamp(&fsops::safe(&root, rel)?)?;
            let verified = now();
            b.put(&Stored {
                path: rel.clone(),
                hash: h.clone(),
                size: e.size,
                batch: j.id.clone(),
                stamp: Some(stamp.clone()),
            })?;
            cat.copy(
                h,
                "backup",
                &root,
                rel,
                j.backup_identity.as_deref().unwrap(),
                Some(&b.id),
                false,
                "verified",
                Some(&verified),
                Some(&stamp),
            )?;
            e.backup_verified = Some(verified);
            e.backup_stamp = Some(stamp);
            e.archive_stamp = Some(fsops::stamp(&src)?);
            Ok(())
        })();
        if let Err(err) = attempt {
            e.backup_verified = None;
            e.failure = Some(format!("backup: {err:#}"));
            if let Some(rel) = &e.destination {
                cat.invalidate(&b.id, rel, "backup failure")?;
            }
        } else {
            e.failure = None;
        }
        db.save(&e)?;
        if !reused {
            crate::accounting::file(
                &e.source,
                e.size,
                e.metadata
                    .as_ref()
                    .and_then(|m| m.content_category.as_deref())
                    .unwrap_or("Unknown"),
                e.failure.is_none(),
            );
        }
        if reused {
            meter.skip();
        } else {
            meter.file(e.failure.is_none());
        }
    }
    meter.finish();
    cat.snapshot(&archive)?;
    cat.snapshot(&root)?;
    ensure!(report(db, &j)?, "backup incomplete; see report");
    println!("Backup finished. Source originals retained; use cleanup explicitly. Monthly restoration drill: run restoration-drill when due.");
    crate::drill::status(&cat)?;
    Ok(())
}

pub fn verify(state: &Path, root: &Path) -> Result<()> {
    crate::storage::configure(None, Some(root))?;
    let root = fs::canonicalize(root)?;
    let _lock = fsops::lock(&root.join(".family-archive"))?;
    let inv = Inventory::open(&root)?;
    let cat = Catalog::open(state)?;
    let verify_path = state.join(format!("verify-{}.sqlite", inv.id));
    let progress_db = crate::db::connect(&verify_path)?;
    crate::run::attach(&verify_path)?;
    progress_db.execute_batch("CREATE TABLE IF NOT EXISTS verified(path TEXT PRIMARY KEY,hash TEXT NOT NULL,stamp TEXT NOT NULL);")?;
    let meter = Progress::new("Verify", Some(inv.count()?));
    let mut failures = 0;
    let mut classifier = crate::accounting::Classifier::default();
    for row in inv.stream() {
        crate::run::check()?;
        let e = row?;
        let mut worked = false;
        let attempt = (|| -> Result<()> {
            let path = fsops::safe(&root, &e.path)?;
            let stamp = fsops::stamp(&path)?;
            let cached: bool = progress_db.query_row(
                "SELECT EXISTS(SELECT 1 FROM verified WHERE path=? AND hash=? AND stamp=?)",
                params![e.path, e.hash, stamp],
                |r| r.get(0),
            )?;
            if !cached {
                worked = true;
                ensure!(
                    fsops::hash_progress(&path, Some(&meter))? == e.hash,
                    "checksum mismatch"
                );
            }
            progress_db.execute("INSERT INTO verified VALUES(?,?,?) ON CONFLICT(path) DO UPDATE SET hash=excluded.hash,stamp=excluded.stamp",params![e.path,e.hash,stamp])?;
            cat.db.execute("UPDATE copies SET verified_at=?,stamp=?,status='verified' WHERE archive_id=? AND relative=? AND hash=? AND status NOT IN ('deleted','pending-removal')",params![now(),stamp,inv.id,e.path,e.hash])?;
            Ok(())
        })();
        if worked || attempt.is_err() {
            let path = root.join(&e.path);
            let kind = classifier.identify(&path);
            crate::accounting::file(&path, e.size, &kind, attempt.is_ok());
        }
        if let Err(err) = attempt {
            failures += 1;
            cat.invalidate(&inv.id, &e.path, &format!("{err:#}"))?;
            meter.message(&format!("FAIL {}: {err:#}", e.path));
            meter.file(false);
        } else {
            meter.file(true);
        }
    }
    let mut q = inv
        .db
        .prepare("SELECT path,hash,content_hash,observation FROM metadata_files ORDER BY path")?;
    for row in q.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })? {
        crate::run::check()?;
        let (path, hash, content, observation) = row?;
        let result = fsops::safe(&root, &path).and_then(|p| fsops::hash_progress(&p, Some(&meter)));
        if result.as_ref().ok() != Some(&hash) {
            failures += 1;
            meter.message(&format!("FAIL metadata companion {path}"));
            cat.db.execute(
                "UPDATE copies SET verified_at=NULL,status='invalid' WHERE archive_id=? AND hash=?",
                params![inv.id, content],
            )?;
            cat.db.execute("UPDATE filesystem_metadata SET archive_verified=NULL,backup_verified=NULL WHERE observation=?",[observation])?;
        }
    }
    meter.finish();
    if failures == 0 {
        cat.db.execute("INSERT INTO maintenance VALUES(?,'verification',?,'{}') ON CONFLICT(archive_id,kind) DO UPDATE SET at=excluded.at,details=excluded.details",params![inv.id,now()])?;
        progress_db.execute("DELETE FROM verified", [])?;
    }
    cat.snapshot(&root)?;
    println!("Verification finished; {failures} failures.");
    ensure!(
        failures == 0,
        "integrity verification failed; successful unchanged checks will resume"
    );
    Ok(())
}
fn validate_cleanup(cat: &Catalog, j: &Job, e: &Entry, meter: &Progress) -> Result<bool> {
    ensure!(
        e.archived && e.backup_verified.is_some(),
        "both copies have not been verified"
    );
    let h = e.hash.as_ref().context("missing hash")?;
    let rel = e.destination.as_ref().context("missing destination")?;
    let archive = j.destination.as_ref().context("archive missing")?;
    ensure!(
        !e.read_only && !j.read_only && !fsops::protected(&e.source),
        "protected read-only source"
    );
    ensure!(
        j.archive_identity != j.backup_identity && j.backup_identity.is_some(),
        "backup must be on a distinct verified volume"
    );
    ensure!(
        cat.evidence(
            j.backup_id.as_deref().context("backup identity missing")?,
            rel,
            h
        )?,
        "backup verification absent or invalidated"
    );
    ensure!(
        !cat.removal_for_path(j.archive_id.as_deref().unwrap(), rel, h)?,
        "this archive copy has approved unwanted-file removal"
    );
    ensure!(
        e.metadata_restored
            && e.metadata_archive.is_some()
            && e.metadata_backup == e.metadata_archive,
        "filesystem metadata preservation/restoration not verified on both destinations"
    );
    crate::filemeta::verify(archive, j, e)?;
    ensure!(
        Some(fsops::identity(archive)?) == j.archive_identity,
        "archive volume changed"
    );
    let target = fsops::safe(archive, rel)?;
    if fsops::hash_progress(&target, Some(meter))? != *h {
        cat.invalidate(
            j.archive_id.as_deref().unwrap(),
            rel,
            "cleanup archive mismatch",
        )?;
        anyhow::bail!("archive changed");
    }
    // When a backup is connected, detect known changes rather than ignoring it.
    if let Some(backup) = &j.backup {
        if backup.join(".family-archive").exists() {
            let _lock = fsops::lock(&backup.join(".family-archive"))?;
            let inv = Inventory::open(backup)?;
            ensure!(
                Some(&inv.id) == j.backup_id.as_ref(),
                "wrong connected backup"
            );
            ensure!(
                Some(fsops::identity(backup)?) == j.backup_identity,
                "backup volume changed"
            );
            crate::filemeta::verify(backup, j, e)?;
            let result =
                fsops::safe(backup, rel).and_then(|p| fsops::hash_progress(&p, Some(meter)));
            if result.as_ref().ok() != Some(h) {
                cat.invalidate(&inv.id, rel, "connected backup unavailable or changed")?;
                anyhow::bail!("connected backup failed verification");
            }
        }
    }
    if !j.source.exists() {
        return Ok(false);
    }
    ensure!(
        fsops::identity(&j.source)? == j.source_identity,
        "source volume changed"
    );
    let source = fsops::safe(&j.source, &fsops::path_string(&e.relative)?)?;
    if !source.exists() {
        return Ok(false);
    }
    ensure!(
        e.filesystem.as_ref() == Some(&crate::filemeta::read(&source)?),
        "source filesystem metadata changed"
    );
    ensure!(
        fsops::hash_progress(&source, Some(meter))? == *h,
        "source changed; authorization does not apply"
    );
    Ok(true)
}
fn candidate(db: &JobDb, e: &Entry) -> Result<bool> {
    Ok(db.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM cleanup_candidates WHERE relative=?)",
        [fsops::path_string(&e.relative)?],
        |r| r.get(0),
    )?)
}
pub fn cleanup(state: &Path, db: &JobDb) -> Result<()> {
    crate::run::attach(&db.path)?;
    let j = db.job()?;
    ensure!(j.mode == "import", "dry run cannot authorize cleanup");
    let root = j.destination.as_ref().context("archive absent")?;
    let _lock = fsops::lock(&root.join(".family-archive"))?;
    ensure!(
        Some(Inventory::open(root)?.id) == j.archive_id,
        "wrong archive"
    );
    ensure!(
        j.scan_failures.is_empty(),
        "batch has unresolved scan failures"
    );
    let cat = Catalog::open(state)?;
    let failures:bool=db.db.query_row("SELECT EXISTS(SELECT 1 FROM entries WHERE json_extract(data,'$.failure') IS NOT NULL AND json_extract(data,'$.failure') NOT LIKE 'cleanup:%')",[],|r|r.get(0))?;
    ensure!(!failures, "batch has unresolved preservation failures");
    db.db.execute_batch("DROP TABLE IF EXISTS cleanup_candidates;CREATE TABLE cleanup_candidates(relative TEXT PRIMARY KEY)")?;
    let meter = Progress::new("Cleanup verification", Some(db.count()?));
    let mut failed = false;
    for row in db.stream() {
        let mut entry = row?;
        let e = &mut entry;
        crate::run::check()?;
        if e.deleted || e.read_only || j.read_only || fsops::protected(&e.source) {
            meter.skip();
            continue;
        }
        match validate_cleanup(&cat, &j, e, &meter) {
            Ok(true) => {
                crate::accounting::entry(e, true);
                e.failure = None;
                db.save(e)?;
                db.db.execute(
                    "INSERT INTO cleanup_candidates VALUES(?)",
                    [fsops::path_string(&e.relative)?],
                )?;
                meter.file(true);
            }
            Ok(false) => {
                if e.cleanup_approved
                    && e.deletion_started
                    && j.source.exists()
                    && e.source.parent().is_some_and(Path::exists)
                {
                    e.deleted = true;
                    e.failure = None;
                    cat.db.execute("UPDATE copies SET status='deleted',verified_at=NULL WHERE kind='source' AND root=? AND relative=? AND hash=?",params![fsops::path_string(&j.source)?,fsops::path_string(&e.relative)?,e.hash])?;
                    db.save(e)?;
                    meter.file(true);
                } else {
                    e.failure = None;
                    db.save(e)?;
                    meter.message(&format!("Pending source: {}", e.source.display()));
                    meter.skip();
                }
            }
            Err(err) => {
                crate::accounting::entry(e, false);
                e.failure = Some(format!("cleanup: {err:#}"));
                db.save(e)?;
                failed = true;
                meter.file(false);
            }
        }
    }
    meter.finish();
    if failed {
        report(db, &j)?;
        anyhow::bail!("cleanup verification failed; originals retained");
    }
    crate::health::acknowledge_cleanup(&cat, db, &j)?;
    crate::assets::review_cleanup(&cat, db, &j)?;
    let unapproved:bool=db.db.query_row("SELECT EXISTS(SELECT 1 FROM entries JOIN cleanup_candidates USING(relative) WHERE json_extract(data,'$.cleanup_approved')=0)",[],|r|r.get(0))?;
    if unapproved {
        println!("Remove these source originals (archive and verified backup retained):");
        for row in db.stream() {
            let e = row?;
            if !e.cleanup_approved && candidate(db, &e)? {
                println!("  {} [{}]", e.source.display(), e.hash.as_deref().unwrap());
            }
        }
        println!("Backup may be offline; recorded verification is used. Type 'delete {}' to approve this exact list, or Enter to keep:",j.id);
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if answer.trim() != format!("delete {}", j.id) {
            return Ok(());
        }
        crate::run::check()?;
        let tx = db.db.unchecked_transaction()?;
        db.db.execute("UPDATE entries SET data=json_set(data,'$.cleanup_approved',json('true')) WHERE relative IN (SELECT relative FROM cleanup_candidates)",[])?;
        tx.commit()?;
    }
    let meter = Progress::new("Cleanup", Some(db.count()?));
    for row in db.stream() {
        let mut entry = row?;
        let e = &mut entry;
        if !candidate(db, e)? {
            continue;
        }
        let attempt = (|| -> Result<()> {
            crate::run::check()?;
            let source_stamp = fsops::stamp(&e.source)?;
            let archive_path = fsops::safe(
                j.destination.as_ref().unwrap(),
                e.destination.as_deref().unwrap(),
            )?;
            let archive_stamp = fsops::stamp(&archive_path)?;
            ensure!(
                validate_cleanup(&cat, &j, e, &meter)?,
                "source disconnected; cleanup remains pending"
            );
            crate::run::check()?;
            ensure!(
                crate::health::cleanup_allowed(&cat, &j, e)?,
                "new health warning requires acknowledgment"
            );
            e.deletion_started = true;
            db.save(e)?;
            ensure!(
                source_stamp == fsops::stamp(&e.source)?
                    && archive_stamp == fsops::stamp(&archive_path)?,
                "file changed before deletion"
            );
            fs::remove_file(&e.source)?;
            fsops::sync_dir(e.source.parent().unwrap())?;
            e.deleted = true;
            e.failure = None;
            cat.db.execute("UPDATE copies SET status='deleted',verified_at=NULL WHERE kind='source' AND root=? AND relative=? AND hash=?",params![fsops::path_string(&j.source)?,fsops::path_string(&e.relative)?,e.hash])?;
            Ok(())
        })();
        if let Err(err) = attempt {
            e.failure = Some(format!("cleanup: {err:#}"));
            meter.file(false);
        } else {
            meter.file(true);
        }
        crate::accounting::entry(e, e.failure.is_none());
        db.save(e)?;
    }
    meter.finish();
    cat.snapshot(root)?;
    ensure!(report(db, &j)?, "cleanup incomplete");
    Ok(())
}
