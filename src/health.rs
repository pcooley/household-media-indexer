use crate::{catalog::Catalog, db, fsops, model::now, validator};
use anyhow::{ensure, Context, Result};
use clap::ValueEnum;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Depth {
    #[default]
    Quick,
    Full,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub hash: String,
    pub checker: String,
    pub version: String,
    pub depth: String,
    pub status: String,
    pub checked_at: String,
    pub diagnostic: String,
}
#[derive(Serialize, Deserialize)]
struct Config {
    id: String,
    source: Option<PathBuf>,
    batch: Option<String>,
    hash: Option<String>,
    depth: Depth,
    timeout: Option<u64>,
    report: PathBuf,
}
fn schema(c: &rusqlite::Connection) -> Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS health_results(hash TEXT NOT NULL,checker TEXT NOT NULL,version TEXT NOT NULL,depth TEXT NOT NULL,status TEXT NOT NULL,checked_at TEXT NOT NULL,diagnostic TEXT NOT NULL,PRIMARY KEY(hash,checker,version,depth));")?;
    Ok(())
}
pub fn store(c: &rusqlite::Connection, f: &Finding) -> Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO health_results VALUES(?,?,?,?,?,?,?)",
        params![
            f.hash,
            f.checker,
            f.version,
            f.depth,
            f.status,
            f.checked_at,
            f.diagnostic
        ],
    )?;
    Ok(())
}
fn cached(
    c: &rusqlite::Connection,
    h: &str,
    checker: &str,
    version: &str,
    depth: &str,
) -> Result<Option<Finding>> {
    Ok(c.query_row("SELECT hash,checker,version,depth,status,checked_at,diagnostic FROM health_results WHERE hash=? AND checker=? AND version=? AND depth=? AND status<>'inconclusive'",params![h,checker,version,depth],|r|Ok(Finding{hash:r.get(0)?,checker:r.get(1)?,version:r.get(2)?,depth:r.get(3)?,status:r.get(4)?,checked_at:r.get(5)?,diagnostic:r.get(6)?})).optional()?)
}
fn check(
    path: &Path,
    hash: &str,
    depth: Depth,
    timeout: Option<u64>,
    cache: &rusqlite::Connection,
) -> Result<Finding> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let source = fsops::path_string(path)?;
    let image = matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "tif" | "tiff" | "webp"
    );
    let media = matches!(
        ext.as_str(),
        "mov"
            | "mp4"
            | "m4v"
            | "avi"
            | "mkv"
            | "mpg"
            | "mpeg"
            | "mts"
            | "m2ts"
            | "mp3"
            | "wav"
            | "flac"
            | "aac"
            | "ogg"
            | "opus"
    );
    let (tool, actual, args, version_args): (String, &str, Vec<String>, Vec<&str>) =
        if image || (media && matches!(depth, Depth::Full)) {
            (
                "ffmpeg".into(),
                "full-decode",
                vec![
                    "-nostdin",
                    "-v",
                    "error",
                    "-xerror",
                    "-max_alloc",
                    "268435456",
                    "-threads",
                    "1",
                    "-protocol_whitelist",
                    "file,pipe",
                    "-i",
                    &source,
                    "-map",
                    "0:v?",
                    "-map",
                    "0:a?",
                    "-threads",
                    "1",
                    "-f",
                    "null",
                    "-",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
                vec!["-version"],
            )
        } else if media {
            (
                "ffprobe".into(),
                "container-and-stream-structure",
                vec![
                    "-v",
                    "error",
                    "-protocol_whitelist",
                    "file,pipe",
                    "-show_format",
                    "-show_streams",
                    "-of",
                    "json",
                    &source,
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
                vec!["-version"],
            )
        } else if matches!(
            ext.as_str(),
            "zip" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp"
        ) {
            (
                "unzip".into(),
                "archive-crc-integrity",
                vec!["-t".into(), source],
                vec!["-v"],
            )
        } else if matches!(ext.as_str(), "xml" | "xmp" | "svg") {
            (
                "xmllint".into(),
                "xml-well-formedness",
                vec!["--nonet".into(), "--noout".into(), source],
                vec!["--version"],
            )
        } else if ext == "pdf" {
            (
                "qpdf".into(),
                "pdf-structure",
                vec!["--check".into(), source],
                vec!["--version"],
            )
        } else if ext == "json" {
            (
                std::env::current_exe()?.to_string_lossy().into_owned(),
                "json-parse",
                vec!["__check-json".into(), source],
                vec!["--version"],
            )
        } else {
            ("unsupported".into(), "none", vec![], vec![])
        };
    let exe = if tool.contains('/') {
        Some(PathBuf::from(&tool))
    } else {
        validator::executable(&tool)
    };
    let version = exe
        .as_ref()
        .map(|exe| validator::version(exe, &version_args))
        .unwrap_or("unavailable".into());
    let checker = if ext == "json" {
        "family-archive-json".into()
    } else {
        tool.clone()
    };
    if let Some(found) = cached(cache, hash, &checker, &version, actual)? {
        return Ok(found);
    }
    let mut finding = Finding {
        hash: hash.into(),
        checker,
        version,
        depth: actual.into(),
        status: "unsupported".into(),
        checked_at: now(),
        diagnostic: "No supported local checker for this format; this is not a corruption finding"
            .into(),
    };
    if let Some(exe) = exe {
        let outcome = validator::run(
            &exe,
            &args,
            timeout.unwrap_or(if actual == "full-decode" { 3600 } else { 60 }),
        );
        match outcome {
            Ok(out) => {
                let unsupported = [
                    "Unknown decoder",
                    "Decoder not found",
                    "not currently supported",
                    "Unsupported codec",
                    "No decoder",
                ]
                .iter()
                .any(|s| out.diagnostic.contains(s));
                finding.status = if out.timed_out {
                    "inconclusive"
                } else if out.success {
                    "passed"
                } else if unsupported {
                    "unsupported"
                } else if out.diagnostic.contains("Library not loaded")
                    || out
                        .diagnostic
                        .contains("error while loading shared libraries")
                    || out.diagnostic.contains("dyld[")
                    || out.diagnostic.contains("resource limit")
                    || out.diagnostic.contains("sandbox")
                    || out.diagnostic.contains("Operation not permitted")
                {
                    "inconclusive"
                } else {
                    "suspected-damage"
                }
                .into();
                finding.diagnostic = if out.timed_out {
                    format!(
                        "Time limit/cancellation; check incomplete. {}",
                        out.diagnostic
                    )
                } else {
                    out.diagnostic
                };
            }
            Err(err) => {
                finding.status = "inconclusive".into();
                finding.diagnostic = err.to_string();
            }
        }
    }
    Ok(finding)
}
#[allow(clippy::too_many_arguments)]
pub fn execute(
    state: &Path,
    source: Option<&Path>,
    batch: Option<&str>,
    hash: Option<&str>,
    resume: Option<&str>,
    depth: Depth,
    timeout: Option<u64>,
    report_path: Option<&Path>,
) -> Result<()> {
    let dir = state.join("health-runs");
    fs::create_dir_all(&dir)?;
    let id = resume
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    uuid::Uuid::parse_str(&id)?;
    let path = dir.join(format!("{id}.sqlite"));
    ensure!(resume.is_none() || path.exists(), "health run not found");
    let run = db::connect(&path)?;
    run.execute_batch("CREATE TABLE IF NOT EXISTS health_config(data TEXT NOT NULL);CREATE TABLE IF NOT EXISTS health_files(path TEXT PRIMARY KEY,expected TEXT,hash TEXT,stamp TEXT,finding TEXT,error TEXT);")?;
    let config: Config = if resume.is_some() {
        serde_json::from_str(&run.query_row("SELECT data FROM health_config", [], |r| {
            r.get::<_, String>(0)
        })?)?
    } else {
        let source = source.map(fs::canonicalize).transpose()?;
        if let Some(root) = &source {
            crate::workflow::separate(state, root)?;
            ensure!(root.is_dir(), "health source must be a directory");
        }
        let report = report_path
            .map(fsops::prospective)
            .transpose()?
            .unwrap_or(state.join("reports").join(format!("health-{id}.html")));
        ensure!(!report.exists(), "health report already exists");
        if let Some(root) = &source {
            ensure!(
                !report.starts_with(root),
                "health report must be outside source"
            );
        }
        let config = Config {
            id: id.clone(),
            source,
            batch: batch.map(str::to_owned),
            hash: hash.map(str::to_owned),
            depth,
            timeout,
            report,
        };
        run.execute(
            "INSERT INTO health_config VALUES(?)",
            [serde_json::to_string(&config)?],
        )?;
        config
    };
    crate::run::attach(&path)?;
    println!("Health run {id}");
    let managed = config.source.is_none();
    let cat = if managed {
        Some(Catalog::open(state)?)
    } else {
        None
    };
    if let Some(root) = &config.source {
        for item in walkdir::WalkDir::new(root).follow_links(false) {
            crate::run::check()?;
            match item {
                Ok(f) if f.file_type().is_file() => {
                    run.execute(
                        "INSERT OR IGNORE INTO health_files(path) VALUES(?)",
                        [fsops::path_string(f.path())?],
                    )?;
                }
                Ok(f) if !f.file_type().is_dir() => {
                    run.execute("INSERT OR REPLACE INTO health_files(path,error) VALUES(?,'unsupported link or special file; not followed')",[fsops::path_string(f.path())?])?;
                }
                Ok(_) => {}
                Err(err) => {
                    run.execute(
                        "INSERT OR REPLACE INTO health_files(path,error) VALUES(?,?)",
                        params![
                            err.path().unwrap_or(root).to_string_lossy(),
                            err.to_string()
                        ],
                    )?;
                }
            }
        }
    } else if let Some(batch) = &config.batch {
        let job = db::JobDb::open(state, batch)?;
        let j = job.job()?;
        ensure!(
            j.mode == "import",
            "health checks of dry runs require an explicit source folder"
        );
        for row in job.stream() {
            let e = row?;
            let path = if let (Some(root), Some(rel)) = (&j.destination, &e.destination) {
                let archive = fsops::safe(root, rel)?;
                if archive.exists() {
                    archive
                } else {
                    e.source
                }
            } else {
                e.source
            };
            ensure!(
                !config.report.starts_with(&j.source)
                    && j.destination
                        .as_ref()
                        .is_none_or(|r| !config.report.starts_with(r)),
                "health report must be outside source/archive roots"
            );
            run.execute(
                "INSERT OR IGNORE INTO health_files(path,expected) VALUES(?,?)",
                params![fsops::path_string(&path)?, e.hash],
            )?;
        }
    } else if let Some(hash) = &config.hash {
        crate::metadata::valid_hash(hash)?;
        let cat = cat.as_ref().unwrap();
        let mut q=cat.db.prepare("SELECT root,relative FROM copies WHERE hash=? AND status<>'deleted' ORDER BY root,relative")?;
        for row in q.query_map([hash], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (root, rel) = row?;
            ensure!(
                !config.report.starts_with(&root),
                "health report must be outside tracked source/archive roots"
            );
            let p = fsops::safe(Path::new(&root), &rel)?;
            run.execute(
                "INSERT OR IGNORE INTO health_files(path,expected) VALUES(?,?)",
                params![fsops::path_string(&p)?, hash],
            )?;
        }
    }
    let cache = db::connect(&state.join("health-cache.sqlite"))?;
    schema(&cache)?;
    run.execute_batch(
        "CREATE TABLE IF NOT EXISTS health_context(path TEXT PRIMARY KEY,details TEXT)",
    )?;
    let total: i64 = run.query_row("SELECT COUNT(*) FROM health_files", [], |r| r.get(0))?;
    let meter = crate::progress::Progress::new("Health check", Some(total as usize));
    let mut cursor = String::new();
    let mut classifier = crate::accounting::Classifier::default();
    loop {
        crate::run::check()?;
        let row: Option<(String, Option<String>)> = run
            .query_row(
                "SELECT path,expected FROM health_files WHERE path>? ORDER BY path LIMIT 1",
                [&cursor],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((path, expected)) = row else { break };
        cursor = path.clone();
        if let (Some(cat), Some(hash)) = (&cat, &expected) {
            let details: String = cat.db.query_row("SELECT COALESCE(json_group_array(json_object('group',g.id,'status',g.status,'kind',g.kind,'role',m.role,'observation',m.observation)),'[]') FROM asset_groups g JOIN asset_members m ON m.group_id=g.id WHERE g.id IN (SELECT group_id FROM asset_members WHERE hash=?)",[hash],|r|r.get(0))?;
            run.execute(
                "INSERT OR REPLACE INTO health_context VALUES(?,?)",
                params![path, details],
            )?;
        }
        meter.operation("Inspecting", Path::new(&path));
        let attempt = (|| -> Result<()> {
            let before = fsops::stamp(Path::new(&path))?;
            let hash = fsops::hash_progress(Path::new(&path), Some(&meter))?;
            if expected.as_ref().is_some_and(|e| e != &hash) {
                if let Some(cat) = &cat {
                    cat.db.execute("UPDATE copies SET status='invalid',verified_at=NULL WHERE root || '/' || relative=?", [&path])?;
                }
            }
            ensure!(
                expected.as_ref().is_none_or(|e| e == &hash),
                "copy checksum differs from recorded content; health cache not reused"
            );
            let finding = check(
                Path::new(&path),
                &hash,
                config.depth,
                config.timeout,
                &cache,
            )?;
            ensure!(
                fsops::stamp(Path::new(&path))? == before,
                "file changed during health inspection; finding discarded"
            );
            store(&cache, &finding)?;
            if let Some(cat) = &cat {
                store(&cat.db, &finding)?;
            }
            run.execute(
                "UPDATE health_files SET hash=?,stamp=?,finding=?,error=NULL WHERE path=?",
                params![hash, before, serde_json::to_string(&finding)?, path],
            )?;
            Ok(())
        })();
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let kind = classifier.identify(Path::new(&path));
        crate::accounting::file(Path::new(&path), size, &kind, attempt.is_ok());
        if let Err(err) = attempt {
            run.execute(
                "UPDATE health_files SET error=?,finding=NULL,stamp=NULL WHERE path=?",
                params![err.to_string(), path],
            )?;
            meter.file(false);
        } else {
            meter.file(true);
        }
    }
    meter.finish();
    report(&run)?;
    let errors: i64 = run.query_row(
        "SELECT COUNT(*) FROM health_files WHERE error IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    ensure!(
        errors == 0,
        "health scan has {errors} unreadable or changed copies; report and resume records retained"
    );
    Ok(())
}
pub fn report(run: &rusqlite::Connection) -> Result<()> {
    let config: Config =
        serde_json::from_str(&run.query_row("SELECT data FROM health_config", [], |r| {
            r.get::<_, String>(0)
        })?)?;
    crate::accounting::report(&config.report);
    fs::create_dir_all(config.report.parent().context("report parent")?)?;
    let mut out = tempfile::NamedTempFile::new_in(config.report.parent().unwrap())?;
    write!(out,"<!doctype html><meta charset=utf-8><title>File health</title><h1>File health report</h1><p>Findings supplement byte verification. Unsupported or inconclusive does not mean damaged. No originals modified.</p>")?;
    for record in crate::run::records(run)? {
        write!(
            out,
            "<pre>{}</pre>",
            crate::report::escape(&format!(
                "{}; Started: {}; Stopped: {}; Elapsed: {}",
                record.status,
                crate::run::human(&record.started),
                record
                    .stopped
                    .as_deref()
                    .map(crate::run::human)
                    .unwrap_or("unknown".into()),
                record
                    .elapsed_seconds
                    .map(crate::run::duration)
                    .unwrap_or("unknown".into())
            ))
        )?;
    }
    let mut q = run.prepare("SELECT path,finding,error FROM health_files ORDER BY path")?;
    for row in q.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })? {
        let (path, finding, error) = row?;
        let related: Option<String> = run
            .query_row(
                "SELECT details FROM health_context WHERE path=?",
                [&path],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(related) = related {
            write!(
                out,
                "<p>Related assets: {}</p>",
                crate::report::escape(&related)
            )?;
        }
        write!(
            out,
            "<details><summary>{}</summary><pre>{}</pre></details>",
            crate::report::escape(&path),
            crate::report::escape(error.as_deref().or(finding.as_deref()).unwrap_or("pending"))
        )?;
    }
    out.as_file().sync_all()?;
    out.persist(&config.report)?;
    fsops::sync_dir(config.report.parent().unwrap())?;
    println!("Health report: {}", config.report.display());
    Ok(())
}
pub fn warnings(cat: &Catalog, hash: &str) -> Result<Vec<String>> {
    let mut q=cat.db.prepare("SELECT checker,version,depth,checked_at,diagnostic FROM health_results WHERE hash=? AND (status='suspected-damage' OR (checker='exiftool-metadata' AND status='inconclusive')) ORDER BY checker,version,depth")?;
    let result = q
        .query_map([hash], |r| {
            Ok(format!(
                "{} / {} / {} / {}: {}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(result)
}

fn warning_id(warnings: &[String]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(warnings.join("\n").as_bytes()))
}
pub fn cleanup_allowed(
    cat: &Catalog,
    j: &crate::model::Job,
    e: &crate::model::Entry,
) -> Result<bool> {
    let hash = e.hash.as_deref().context("missing content hash")?;
    let warnings = warnings(cat, hash)?;
    if warnings.is_empty() {
        return Ok(true);
    }
    Ok(cat.db.query_row("SELECT EXISTS(SELECT 1 FROM health_acknowledgments WHERE batch=? AND relative=? AND hash=? AND finding=?)",params![j.id,fsops::path_string(&e.relative)?,hash,warning_id(&warnings)],|r|r.get(0))?)
}
pub fn acknowledge_cleanup(
    cat: &Catalog,
    db: &crate::db::JobDb,
    j: &crate::model::Job,
) -> Result<()> {
    db.db.execute_batch("DROP TABLE IF EXISTS health_pending;CREATE TABLE health_pending(relative TEXT PRIMARY KEY,hash TEXT,finding TEXT)")?;
    for row in db.stream() {
        let e = row?;
        let candidate: bool = db.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM cleanup_candidates WHERE relative=?)",
            [fsops::path_string(&e.relative)?],
            |r| r.get(0),
        )?;
        if !candidate {
            continue;
        }
        let warnings = warnings(cat, e.hash.as_deref().unwrap())?;
        for warning in &warnings {
            println!("KNOWN HEALTH WARNING {}: {warning}", e.source.display());
        }
        if !cleanup_allowed(cat, j, &e)? {
            db.db.execute(
                "INSERT INTO health_pending VALUES(?,?,?)",
                params![
                    fsops::path_string(&e.relative)?,
                    e.hash,
                    warning_id(&warnings)
                ],
            )?;
        }
    }
    let n: i64 = db
        .db
        .query_row("SELECT COUNT(*) FROM health_pending", [], |r| r.get(0))?;
    if n == 0 {
        return Ok(());
    }
    println!("{n} sources have known damage or metadata-extraction warnings. Matching backups preserve those same bytes. Type 'acknowledge warnings {}' to allow these flagged sources into the separate deletion confirmation, or Enter to keep them.",j.id);
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    crate::run::check()?;
    if answer.trim() == format!("acknowledge warnings {}", j.id)
        || answer.trim() == format!("acknowledge damage {}", j.id)
    {
        let mut q = db
            .db
            .prepare("SELECT relative,hash,finding FROM health_pending ORDER BY relative")?;
        for row in q.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (rel, hash, finding) = row?;
            cat.db.execute(
                "INSERT OR REPLACE INTO health_acknowledgments VALUES(?,?,?,?,?)",
                params![j.id, rel, hash, finding, now()],
            )?;
        }
    } else {
        db.db.execute("DELETE FROM cleanup_candidates WHERE relative IN (SELECT relative FROM health_pending)",[])?;
    }
    Ok(())
}
