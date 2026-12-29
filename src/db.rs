use crate::{
    fsops,
    model::{Entry, Job, Stored},
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Only replayable analysis writes belong here. No transaction is held while
/// workers, files or helpers are running. Safety evidence uses direct commits.
pub struct AnalysisWrites<'a> {
    db: &'a Connection,
    pending: Vec<(&'static str, Vec<rusqlite::types::Value>)>,
    since: Instant,
}
impl<'a> AnalysisWrites<'a> {
    pub fn new(db: &'a Connection) -> Self {
        Self {
            db,
            pending: Vec::new(),
            since: Instant::now(),
        }
    }
    pub fn push(&mut self, sql: &'static str, values: Vec<rusqlite::types::Value>) -> Result<()> {
        if self.pending.is_empty() {
            self.since = Instant::now();
        }
        self.pending.push((sql, values));
        if self.pending.len() >= 100 {
            self.flush()?;
        }
        self.flush_due()
    }
    pub fn entry(&mut self, e: &Entry, insert: bool) -> Result<()> {
        self.push(
            if insert {
                "INSERT OR IGNORE INTO entries(data,relative) VALUES(?,?)"
            } else {
                "UPDATE entries SET data=? WHERE relative=?"
            },
            vec![
                serde_json::to_string(e)?.into(),
                fsops::path_string(&e.relative)?.into(),
            ],
        )
    }
    pub fn flush_due(&mut self) -> Result<()> {
        if self.since.elapsed() >= Duration::from_secs(1) {
            self.flush()?;
        }
        Ok(())
    }
    pub fn flush(&mut self) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let tx = self.db.unchecked_transaction()?;
        for (sql, values) in &self.pending {
            tx.prepare_cached(sql)?
                .execute(rusqlite::params_from_iter(values))?;
        }
        tx.commit()?;
        self.pending.clear();
        self.since = Instant::now();
        Ok(())
    }
}

pub fn connect(path: &Path) -> Result<Connection> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        ensure!(!meta.file_type().is_symlink(), "symlink database");
    }
    if path.exists() {
        let read = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let version: i32 = read.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(version <= 7, "newer database schema; refusing mutation");
    }
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.execute_batch(
        "PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; PRAGMA temp_store=FILE;",
    )?;
    Ok(db)
}
pub struct JobDb {
    pub db: Connection,
    pub path: PathBuf,
}
impl JobDb {
    pub fn create(state: &Path, job: &Job) -> Result<Self> {
        let dir = state.join(if job.mode == "dry-run" {
            "dry-runs"
        } else {
            "jobs"
        });
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.sqlite", job.id));
        ensure!(!path.exists(), "batch already exists");
        let db = connect(&path)?;
        db.execute_batch("CREATE TABLE job(data TEXT NOT NULL); CREATE TABLE entries(relative TEXT PRIMARY KEY,data TEXT NOT NULL); CREATE TABLE destination_files(path TEXT PRIMARY KEY,hash TEXT,stamp TEXT,failure TEXT);CREATE TABLE skipped_files(relative TEXT PRIMARY KEY,size INTEGER NOT NULL,reason TEXT NOT NULL);")?;
        db.execute("INSERT INTO job VALUES(?)", [serde_json::to_string(job)?])?;
        crate::run::attach(&path)?;
        Ok(Self { db, path })
    }
    pub fn open(state: &Path, id: &str) -> Result<Self> {
        uuid::Uuid::parse_str(id)?;
        let path = ["jobs", "dry-runs"]
            .iter()
            .map(|d| state.join(d).join(format!("{id}.sqlite")))
            .find(|p| p.exists())
            .context("batch not found; legacy JSON batches require migrate-legacy")?;
        let db = connect(&path)?;
        let this = Self { db, path };
        let mut job = this.job()?;
        ensure!(
            matches!(job.version, 4 | 6 | 7 | 8),
            "unsupported job schema"
        );
        ensure!(
            job.skip_policy <= crate::skip::POLICY,
            "unsupported skip policy; refusing to change this job"
        );
        if job.version == 4 {
            if job.mode != "dry-run" {
                snapshot(&this.db, &this.path.with_extension("pre-v006.backup"))?;
            }
            let tx = this.db.unchecked_transaction()?;
            this.db.execute("UPDATE entries SET data=json_set(data,'$.cleanup_approved',json('false'),'$.deletion_started',json('false'),'$.backup_verified',NULL)",[])?;
            // v004 used volatile device numbers for directory inputs. Rebind only a
            // still-connected matching device and discard its old deletion evidence.
            use std::os::unix::fs::MetadataExt;
            if job.source_identity.starts_with("device:") {
                ensure!(
                    job.source_identity == format!("device:{}", fs::metadata(&job.source)?.dev()),
                    "legacy source identity ambiguous; cannot migrate automatically"
                );
                job.source_identity = fsops::identity(&job.source)?;
            }
            if job
                .archive_identity
                .as_deref()
                .is_some_and(|s| s.starts_with("device:"))
            {
                let root = job
                    .destination
                    .as_ref()
                    .context("legacy archive root absent")?;
                ensure!(
                    job.archive_identity == Some(format!("device:{}", fs::metadata(root)?.dev())),
                    "legacy archive identity ambiguous; cannot migrate automatically"
                );
                job.archive_identity = Some(fsops::identity(root)?);
            }
            job.version = 6;
            this.save_job(&job)?;
            tx.commit()?;
        }
        if job.version == 6 {
            if job.mode != "dry-run" {
                snapshot(&this.db, &this.path.with_extension("pre-v007.backup"))?;
            }
            let tx = this.db.unchecked_transaction()?;
            this.db.execute("UPDATE entries SET data=json_set(data,'$.cleanup_approved',json('false'),'$.deletion_started',json('false'))",[])?;
            job.version = 7;
            this.save_job(&job)?;
            tx.commit()?;
        }
        this.db.execute_batch("CREATE TABLE IF NOT EXISTS skipped_files(relative TEXT PRIMARY KEY,size INTEGER NOT NULL,reason TEXT NOT NULL)")?;
        Ok(this)
    }
    pub fn job(&self) -> Result<Job> {
        Ok(serde_json::from_str(&self.db.query_row(
            "SELECT data FROM job",
            [],
            |r| r.get::<_, String>(0),
        )?)?)
    }
    pub fn save_job(&self, j: &Job) -> Result<()> {
        self.db
            .execute("UPDATE job SET data=?", [serde_json::to_string(j)?])?;
        Ok(())
    }
    pub fn insert(&self, e: &Entry) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO entries VALUES(?,?)",
            params![fsops::path_string(&e.relative)?, serde_json::to_string(e)?],
        )?;
        Ok(())
    }
    pub fn save(&self, e: &Entry) -> Result<()> {
        self.db.execute(
            "UPDATE entries SET data=? WHERE relative=?",
            params![serde_json::to_string(e)?, fsops::path_string(&e.relative)?],
        )?;
        Ok(())
    }
}
pub struct Inventory {
    pub db: Connection,
    pub id: String,
}
impl Inventory {
    pub fn init(root: &Path) -> Result<()> {
        ensure!(root.is_dir(), "destination must already exist");
        ensure!(
            !fsops::protected(root),
            "read-only destinations cannot be initialized"
        );
        let identity = fsops::identity(root)?;
        ensure!(
            !identity.starts_with("device:"),
            "stable volume identity unavailable; initialization blocked"
        );
        let dir = root.join(".family-archive");
        fs::create_dir(&dir).context("already initialized")?;
        let db = connect(&dir.join("inventory.sqlite"))?;
        Self::schema(&db)?;
        db.execute(
            "INSERT INTO identity VALUES(?)",
            [uuid::Uuid::new_v4().to_string()],
        )?;
        db.execute_batch("CREATE TABLE volume_binding(identity TEXT NOT NULL)")?;
        db.execute("INSERT INTO volume_binding VALUES(?)", [identity])?;
        db.execute_batch("PRAGMA user_version=6")?;
        fsops::sync_dir(&dir)?;
        Ok(())
    }
    fn schema(db: &Connection) -> Result<()> {
        db.execute_batch("PRAGMA user_version=4; CREATE TABLE identity(id TEXT NOT NULL); CREATE TABLE files(path TEXT PRIMARY KEY,hash TEXT NOT NULL,size INTEGER NOT NULL,batch TEXT NOT NULL,stamp TEXT); CREATE INDEX files_hash ON files(hash); CREATE TABLE retired(path TEXT PRIMARY KEY,hash TEXT NOT NULL); CREATE TABLE metadata_files(path TEXT PRIMARY KEY,hash TEXT NOT NULL,content_hash TEXT NOT NULL,observation TEXT NOT NULL);")?;
        Ok(())
    }
    pub fn open(root: &Path) -> Result<Self> {
        let dir = root.join(".family-archive");
        let path = dir.join("inventory.sqlite");
        ensure!(
            !fs::symlink_metadata(&dir)?.file_type().is_symlink(),
            "symlink archive metadata"
        );
        if !path.exists() {
            let old: serde_json::Value = fsops::load(&dir.join("inventory.json"))
                .context("initialize this destination first")?;
            let id = old["id"]
                .as_str()
                .context("legacy inventory identity missing")?;
            let tmp = dir.join("inventory-migration.sqlite");
            if tmp.exists() {
                fs::remove_file(&tmp)?;
            }
            let db = connect(&tmp)?;
            Self::schema(&db)?;
            db.execute("INSERT INTO identity VALUES(?)", [id])?;
            for (rel, h) in old["files"]
                .as_object()
                .context("legacy inventory invalid")?
            {
                let path = fsops::safe(root, rel)?;
                db.execute(
                    "INSERT INTO files VALUES(?,?,?,?,NULL)",
                    params![
                        rel,
                        h.as_str().context("legacy checksum invalid")?,
                        i64::try_from(fs::metadata(path).map(|m| m.len()).unwrap_or(0))?,
                        "legacy"
                    ],
                )?;
            }
            drop(db);
            fs::rename(tmp, &path)?;
            fsops::sync_dir(&dir)?;
        }
        let db = connect(&path)?;
        let version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(matches!(version, 4 | 6), "unsupported inventory schema");
        if version == 4 {
            snapshot(&db, &dir.join("inventory.pre-v006.backup"))?;
            let tx = db.unchecked_transaction()?;
            db.execute_batch("CREATE TABLE IF NOT EXISTS volume_binding(identity TEXT NOT NULL)")?;
            let identity = fsops::identity(root)?;
            ensure!(
                !identity.starts_with("device:"),
                "stable volume identity unavailable; migration blocked"
            );
            db.execute("INSERT INTO volume_binding VALUES(?)", [identity])?;
            db.execute_batch("PRAGMA user_version=6")?;
            tx.commit()?;
        }
        let expected: String =
            db.query_row("SELECT identity FROM volume_binding", [], |r| r.get(0))?;
        ensure!(
            fsops::identity(root)? == expected,
            "archive volume identity differs; cloned or replaced drive requires explicit rebinding"
        );
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS retired(path TEXT PRIMARY KEY,hash TEXT NOT NULL);CREATE TABLE IF NOT EXISTS metadata_files(path TEXT PRIMARY KEY,hash TEXT NOT NULL,content_hash TEXT NOT NULL,observation TEXT NOT NULL);",
        )?;
        let id = db.query_row("SELECT id FROM identity", [], |r| r.get(0))?;
        Ok(Self { db, id })
    }
    pub fn put(&self, f: &Stored) -> Result<()> {
        let old: Option<String> = self
            .db
            .query_row("SELECT hash FROM files WHERE path=?", [&f.path], |r| {
                r.get(0)
            })
            .optional()?;
        ensure!(
            old.as_ref().is_none_or(|h| h == &f.hash),
            "inventory path conflict"
        );
        self.db.execute("INSERT INTO files VALUES(?,?,?,?,?) ON CONFLICT(path) DO UPDATE SET stamp=excluded.stamp",params![f.path,f.hash,i64::try_from(f.size)?,f.batch,f.stamp])?;
        Ok(())
    }
    pub fn remove(&self, path: &str, hash: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO retired VALUES(?,?)",
            params![path, hash],
        )?;
        self.db.execute(
            "DELETE FROM files WHERE path=? AND hash=?",
            params![path, hash],
        )?;
        Ok(())
    }
}
pub fn snapshot(db: &Connection, path: &Path) -> Result<()> {
    let tmp = path.with_extension("snapshot-tmp");
    if tmp.exists() {
        fs::remove_file(&tmp)?;
    }
    db.backup("main", &tmp, None)?;
    fs::File::open(&tmp)?.sync_all()?;
    fs::rename(&tmp, path)?;
    fsops::sync_dir(path.parent().context("snapshot parent")?)
}

/// Keyset pagination keeps metadata and inventory memory bounded independently of collection size.
pub struct Entries<'a> {
    db: &'a Connection,
    last: String,
    buffer: std::vec::IntoIter<Entry>,
    done: bool,
}
impl JobDb {
    pub fn stream(&self) -> Entries<'_> {
        Entries {
            db: &self.db,
            last: String::new(),
            buffer: vec![].into_iter(),
            done: false,
        }
    }
    pub fn count(&self) -> Result<usize> {
        Ok(self
            .db
            .query_row("SELECT COUNT(*) FROM entries", [], |r| r.get::<_, i64>(0))?
            as usize)
    }
}
impl Iterator for Entries<'_> {
    type Item = Result<Entry>;
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(e) = self.buffer.next() {
            return Some(Ok(e));
        }
        if self.done {
            return None;
        }
        let fetch = (|| -> Result<Vec<Entry>> {
            let mut q = self.db.prepare_cached(
                "SELECT relative,data FROM entries WHERE relative>? ORDER BY relative LIMIT 100",
            )?;
            let mut out = vec![];
            for row in q.query_map([&self.last], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (key, json) = row?;
                self.last = key;
                out.push(serde_json::from_str(&json)?)
            }
            Ok(out)
        })();
        match fetch {
            Ok(rows) => {
                self.done = rows.is_empty();
                self.buffer = rows.into_iter();
                self.buffer.next().map(Ok)
            }
            Err(e) => {
                self.done = true;
                Some(Err(e))
            }
        }
    }
}
pub struct Files<'a> {
    db: &'a Connection,
    last: String,
    done: bool,
}
impl Inventory {
    pub fn stream(&self) -> Files<'_> {
        Files {
            db: &self.db,
            last: String::new(),
            done: false,
        }
    }
    pub fn count(&self) -> Result<usize> {
        Ok(self
            .db
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get::<_, i64>(0))?
            as usize)
    }
}
impl Iterator for Files<'_> {
    type Item = Result<Stored>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let result = self
            .db
            .query_row(
                "SELECT path,hash,size,batch,stamp FROM files WHERE path>? ORDER BY path LIMIT 1",
                [&self.last],
                |r| {
                    Ok(Stored {
                        path: r.get(0)?,
                        hash: r.get(1)?,
                        size: r.get::<_, i64>(2)? as u64,
                        batch: r.get(3)?,
                        stamp: r.get(4)?,
                    })
                },
            )
            .optional();
        match result {
            Ok(Some(row)) => {
                self.last = row.path.clone();
                Some(Ok(row))
            }
            Ok(None) => {
                self.done = true;
                None
            }
            Err(e) => {
                self.done = true;
                Some(Err(e.into()))
            }
        }
    }
}

#[cfg(test)]
mod analysis_write_tests {
    use super::*;
    #[test]
    fn failed_group_rolls_back_every_write() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE sample(id INTEGER PRIMARY KEY)")
            .unwrap();
        let mut writes = AnalysisWrites::new(&db);
        for _ in 0..2 {
            writes
                .push("INSERT INTO sample VALUES(?)", vec![1.into()])
                .unwrap();
        }
        assert!(writes.flush().is_err());
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM sample", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    #[test]
    fn count_and_age_flush_and_only_committed_results_survive_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.sqlite");
        let db = connect(&path).unwrap();
        db.execute_batch("CREATE TABLE sample(id INTEGER PRIMARY KEY)")
            .unwrap();
        {
            let mut writes = AnalysisWrites::new(&db);
            for id in 0..100 {
                writes
                    .push("INSERT INTO sample VALUES(?)", vec![id.into()])
                    .unwrap();
            }
            assert!(writes.pending.is_empty());
            writes
                .push("INSERT INTO sample VALUES(?)", vec![100.into()])
                .unwrap();
            writes.since = Instant::now() - Duration::from_secs(2);
            writes.flush_due().unwrap();
            writes
                .push("INSERT INTO sample VALUES(?)", vec![101.into()])
                .unwrap();
            // Dropping uncommitted analysis simulates abrupt loss; replay is safe.
        }
        drop(db);
        let db = connect(&path).unwrap();
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM sample", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            101
        );
        assert_eq!(
            db.pragma_query_value(None, "synchronous", |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
    }
}
