use crate::{
    db, fsops,
    model::{now, Entry, Job},
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::{fs, path::Path};

pub struct Catalog {
    pub db: Connection,
}
impl Catalog {
    pub fn open(state: &Path) -> Result<Self> {
        let db = db::connect(&state.join("catalog.sqlite"))?;
        let version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(
            matches!(version, 0 | 4 | 6 | 7),
            "unsupported catalog schema"
        );
        if matches!(version, 4 | 6) {
            crate::db::snapshot(
                &db,
                &state.join(format!("catalog.pre-v007-from-{version}.sqlite")),
            )?;
        }
        let tx = db.unchecked_transaction()?;
        db.execute_batch("
        PRAGMA user_version=7;
        CREATE TABLE IF NOT EXISTS content(hash TEXT PRIMARY KEY,size INTEGER NOT NULL,description TEXT,capture_time TEXT,latitude REAL,longitude REAL,metadata TEXT NOT NULL,location_status TEXT NOT NULL,place_label TEXT,lookup_id INTEGER,last_error TEXT);
        CREATE TABLE IF NOT EXISTS copies(id TEXT PRIMARY KEY,hash TEXT NOT NULL,kind TEXT NOT NULL,root TEXT NOT NULL,relative TEXT NOT NULL,volume_identity TEXT NOT NULL,archive_id TEXT,read_only INTEGER NOT NULL,status TEXT NOT NULL,last_seen TEXT NOT NULL,verified_at TEXT,stamp TEXT);
        CREATE INDEX IF NOT EXISTS copies_hash ON copies(hash);
        CREATE INDEX IF NOT EXISTS copies_location ON copies(kind,root,relative);
        CREATE TABLE IF NOT EXISTS observations(id TEXT PRIMARY KEY,copy_id TEXT NOT NULL,hash TEXT NOT NULL,batch TEXT NOT NULL,seen_at TEXT NOT NULL,input_location TEXT NOT NULL,device_observed TEXT,source_label TEXT,device_label TEXT,owner TEXT,evidence TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS edits(id INTEGER PRIMARY KEY,entity TEXT NOT NULL,entity_id TEXT NOT NULL,field TEXT NOT NULL,old_value TEXT,new_value TEXT NOT NULL,changed_at TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS locations(id INTEGER PRIMARY KEY,latitude REAL NOT NULL,longitude REAL NOT NULL,label TEXT NOT NULL,provider TEXT NOT NULL,attribution TEXT NOT NULL,looked_up_at TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS removals(id TEXT PRIMARY KEY,copy_id TEXT NOT NULL,hash TEXT NOT NULL,root TEXT NOT NULL,relative TEXT NOT NULL,volume_identity TEXT NOT NULL,archive_id TEXT,kind TEXT NOT NULL,status TEXT NOT NULL,approved_at TEXT NOT NULL,error TEXT);
        CREATE TABLE IF NOT EXISTS recovery_events(at TEXT NOT NULL,source TEXT NOT NULL);
        ")?;
        db.execute_batch("CREATE INDEX IF NOT EXISTS observations_batch ON observations(batch); CREATE INDEX IF NOT EXISTS locations_candidates ON locations(provider,latitude,longitude); CREATE TABLE IF NOT EXISTS location_details(id INTEGER PRIMARY KEY,details TEXT NOT NULL); CREATE TABLE IF NOT EXISTS maintenance(archive_id TEXT NOT NULL,kind TEXT NOT NULL,at TEXT NOT NULL,details TEXT NOT NULL,PRIMARY KEY(archive_id,kind)); CREATE TABLE IF NOT EXISTS filesystem_metadata(observation TEXT PRIMARY KEY,hash TEXT NOT NULL,metadata TEXT NOT NULL,archive_verified TEXT,backup_verified TEXT,restored_at TEXT);")?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS content_corrections(hash TEXT PRIMARY KEY REFERENCES content(hash),tags TEXT,capture_date TEXT); CREATE TABLE IF NOT EXISTS asset_groups(id TEXT PRIMARY KEY,batch TEXT NOT NULL,kind TEXT NOT NULL,status TEXT NOT NULL,confidence TEXT NOT NULL,evidence TEXT NOT NULL); CREATE TABLE IF NOT EXISTS asset_members(group_id TEXT NOT NULL REFERENCES asset_groups(id),observation TEXT NOT NULL REFERENCES observations(id),hash TEXT NOT NULL REFERENCES content(hash),relative TEXT NOT NULL,role TEXT NOT NULL,PRIMARY KEY(group_id,observation)); CREATE INDEX IF NOT EXISTS asset_members_hash ON asset_members(hash); CREATE TABLE IF NOT EXISTS health_results(hash TEXT NOT NULL,checker TEXT NOT NULL,version TEXT NOT NULL,depth TEXT NOT NULL,status TEXT NOT NULL,checked_at TEXT NOT NULL,diagnostic TEXT NOT NULL,PRIMARY KEY(hash,checker,version,depth)); CREATE TABLE IF NOT EXISTS health_acknowledgments(batch TEXT NOT NULL,relative TEXT NOT NULL,hash TEXT NOT NULL,finding TEXT NOT NULL,acknowledged_at TEXT NOT NULL,PRIMARY KEY(batch,relative,hash,finding));")?;
        if version == 4 {
            db.execute_batch("UPDATE removals SET status='needs-confirmation' WHERE status='pending'; UPDATE copies SET verified_at=NULL WHERE status='verified';")?;
        }
        db.execute(
            "INSERT OR IGNORE INTO settings VALUES('catalog_identity',?)",
            [uuid::Uuid::new_v4().to_string()],
        )?;
        tx.commit()?;
        Ok(Self { db })
    }
    pub fn observe(&self, j: &Job, e: &Entry) -> Result<()> {
        let h = e.hash.as_ref().context("missing content hash")?;
        let m = e.metadata.as_ref().context("missing metadata")?;
        // Content rows are shared by hash; source-specific organization choices
        // belong to observations, never to shared content metadata.
        let mut content_metadata = m.clone();
        content_metadata.date_folder = m
            .evidence
            .get("FamilyArchive:EmbeddedDateFolder")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        if let Some(evidence) = content_metadata.evidence.as_object_mut() {
            for key in [
                "FamilyArchive:OrganizationDate",
                "FamilyArchive:EmbeddedDateFolder",
                "FamilyArchive:PathDateSuggestions",
                "SourceFile",
            ] {
                evidence.remove(key);
            }
        }
        let content_json = serde_json::to_string(&content_metadata)?;
        self.db.execute("INSERT OR IGNORE INTO content(hash,size,capture_time,latitude,longitude,metadata,location_status) VALUES(?,?,?,?,?,?,?)",params![h,i64::try_from(e.size)?,m.capture_time,m.latitude,m.longitude,content_json,if m.latitude.is_some(){"pending"}else{"no-gps"}])?;
        // Refresh interpreted content evidence without touching user corrections,
        // verification records or physical archive paths. Retain the prior value.
        let old: String =
            self.db
                .query_row("SELECT metadata FROM content WHERE hash=?", [h], |r| {
                    r.get(0)
                })?;
        let previous: crate::model::Metadata = serde_json::from_str(&old)?;
        if m.extraction_error.is_none()
            && (previous.interpretation_version < m.interpretation_version
                || previous.extraction_error.is_some())
        {
            let tx = self.db.unchecked_transaction()?;
            let new = content_json;
            tx.execute("INSERT INTO edits(entity,entity_id,field,old_value,new_value,changed_at) VALUES('content',?,'metadata-interpretation',?,?,?)",params![h,old,new,now()])?;
            tx.execute(
                "UPDATE content SET capture_time=?,metadata=? WHERE hash=?",
                params![m.capture_time, new, h],
            )?;
            tx.commit()?;
        }
        if let Some(error) = &m.extraction_error {
            let version = m
                .evidence
                .as_object()
                .and_then(|o| {
                    o.iter()
                        .find(|(k, _)| k.ends_with(":ExifToolVersion"))
                        .map(|(_, v)| v.to_string())
                })
                .unwrap_or("unknown".into());
            let same: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM health_results WHERE hash=? AND checker='exiftool-metadata' AND version=? AND depth='metadata-extraction' AND diagnostic=?)",params![h,version,error],|r|r.get(0))?;
            if !same {
                crate::health::store(
                    &self.db,
                    &crate::health::Finding {
                        hash: h.clone(),
                        checker: "exiftool-metadata".into(),
                        version,
                        depth: "metadata-extraction".into(),
                        status: "inconclusive".into(),
                        checked_at: now(),
                        diagnostic: error.clone(),
                    },
                )?;
            }
        }
        let copy_id = self.copy(
            h,
            "source",
            &j.source,
            &fsops::path_string(&e.relative)?,
            &j.source_identity,
            None,
            j.read_only || e.read_only,
            "observed",
            None,
            e.source_stamp.as_deref(),
        )?;
        let observation = format!("{}:{}", j.id, fsops::path_string(&e.relative)?);
        let new_evidence = serde_json::to_string(&m.evidence)?;
        let old_evidence: Option<String> = self
            .db
            .query_row(
                "SELECT evidence FROM observations WHERE id=?",
                [&observation],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(old) = old_evidence.filter(|old| old != &new_evidence) {
            let tx = self.db.unchecked_transaction()?;
            tx.execute("INSERT INTO edits(entity,entity_id,field,old_value,new_value,changed_at) VALUES('observation',?,'date-evidence',?,?,?)",params![observation,old,new_evidence,now()])?;
            tx.execute(
                "UPDATE observations SET evidence=? WHERE id=?",
                params![new_evidence, observation],
            )?;
            tx.commit()?;
        }
        self.db.execute(
            "INSERT OR IGNORE INTO observations VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            params![
                observation,
                copy_id,
                h,
                j.id,
                now(),
                fsops::path_string(&e.source)?,
                m.device,
                j.label,
                Option::<String>::None,
                Option::<String>::None,
                serde_json::to_string(&m.evidence)?
            ],
        )?;
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    pub fn copy(
        &self,
        hash: &str,
        kind: &str,
        root: &Path,
        relative: &str,
        identity: &str,
        archive_id: Option<&str>,
        read_only: bool,
        status: &str,
        verified: Option<&str>,
        stamp: Option<&str>,
    ) -> Result<String> {
        let root = fsops::path_string(root)?;
        let id = self
            .db
            .query_row(
                "SELECT id FROM copies WHERE hash=? AND kind=? AND root=? AND relative=? AND status<>'deleted'",
                params![hash, kind, root, relative],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        // The same location holding changed bytes makes older content observations historical.
        self.db.execute("UPDATE copies SET status='historical',verified_at=NULL WHERE kind=? AND root=? AND relative=? AND hash<>?",params![kind,root,relative,hash])?;
        self.db.execute("INSERT INTO copies VALUES(?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET last_seen=excluded.last_seen,volume_identity=excluded.volume_identity,stamp=excluded.stamp,status=excluded.status,verified_at=excluded.verified_at,read_only=MAX(copies.read_only,excluded.read_only)",params![id,hash,kind,root,relative,identity,archive_id,read_only,status,now(),verified,stamp])?;
        Ok(id)
    }
    pub fn invalidate(&self, archive_id: &str, rel: &str, reason: &str) -> Result<()> {
        self.db.execute(
            "UPDATE copies SET verified_at=NULL,status='invalid' WHERE archive_id=? AND relative=?",
            params![archive_id, rel],
        )?;
        self.db.execute(
            "UPDATE removals SET error=? WHERE archive_id=? AND relative=? AND status='pending'",
            params![reason, archive_id, rel],
        )?;
        Ok(())
    }
    pub fn evidence(&self, id: &str, rel: &str, hash: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM copies WHERE archive_id=? AND relative=? AND hash=? AND verified_at IS NOT NULL AND status='verified' AND NOT EXISTS(SELECT 1 FROM removals WHERE copy_id=copies.id AND status IN ('pending','completed','needs-confirmation')))",params![id,rel,hash],|r|r.get(0))?)
    }
    pub fn removal_for_path(&self, archive_id: &str, relative: &str, hash: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM removals WHERE archive_id=? AND relative=? AND hash=? AND status IN ('pending','completed','needs-confirmation'))",params![archive_id,relative,hash],|r|r.get(0))?)
    }
    pub fn snapshot(&self, root: &Path) -> Result<()> {
        crate::snapshots::create(self, root)
    }
    pub fn edit(
        &self,
        hash: Option<&str>,
        observation: Option<&str>,
        field: &str,
        value: &str,
    ) -> Result<()> {
        if let Some(hash) = hash {
            if matches!(field, "tags" | "capture_date") {
                return crate::export::correction(self, hash, field, value);
            }
        }
        let (table, key, id) = if let Some(h) = hash {
            ensure!(field == "description", "content only supports description");
            ("content", "hash", h)
        } else {
            ensure!(
                matches!(field, "source_label" | "device_label" | "owner"),
                "provenance field must be source_label, device_label, or owner"
            );
            (
                "observations",
                "id",
                observation.context("provide --hash or --observation")?,
            )
        };
        let old: Option<String> = self
            .db
            .query_row(
                &format!("SELECT {field} FROM {table} WHERE {key}=?"),
                [id],
                |r| r.get(0),
            )
            .context("catalog record not found")?;
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            &format!("UPDATE {table} SET {field}=? WHERE {key}=?"),
            params![value, id],
        )?;
        tx.execute("INSERT INTO edits(entity,entity_id,field,old_value,new_value,changed_at) VALUES(?,?,?,?,?,?)",params![table,id,field,old,value,now()])?;
        tx.commit()?;
        Ok(())
    }
    pub fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT value FROM settings WHERE key=?", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }
}
pub fn recover(state: &Path, root: &Path) -> Result<()> {
    ensure!(
        !state.join("catalog.sqlite").exists(),
        "recover into a fresh laptop state directory"
    );
    ensure!(
        !state.join("jobs").exists(),
        "recovery requires a fresh state directory with no active jobs"
    );
    let source = crate::snapshots::select(root)?;
    let size = fs::metadata(&source)?.len();
    let _capacity = crate::capacity::reserve(
        state,
        size.saturating_mul(2),
        size,
        crate::capacity::RESERVE,
    )?;
    let db = Connection::open_with_flags(&source, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let check: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    ensure!(check == "ok", "catalog snapshot corrupt");
    ensure!(
        matches!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            4 | 6 | 7
        ),
        "unsupported snapshot"
    );
    let tmp = state.join("catalog-recovery.sqlite");
    if tmp.exists() {
        fs::remove_file(&tmp)?;
    }
    db.backup("main", &tmp, None)?;
    let recovered = db::connect(&tmp)?;
    recovered.execute_batch("UPDATE removals SET status='needs-confirmation' WHERE status='pending'; UPDATE copies SET verified_at=NULL,status=CASE WHEN status='verified' THEN 'needs-verification' ELSE status END;")?;
    let acknowledgments: bool = recovered.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='health_acknowledgments')",
        [],
        |r| r.get(0),
    )?;
    if acknowledgments {
        recovered.execute("DELETE FROM health_acknowledgments", [])?;
    }
    recovered.execute(
        "INSERT INTO recovery_events VALUES(?,?)",
        params![now(), fsops::path_string(root)?],
    )?;
    drop(recovered);
    fs::rename(tmp, state.join("catalog.sqlite"))?;
    fsops::sync_dir(state)?;
    println!("Catalog recovered. No job progress or active deletion authorizations were restored; fresh verification and confirmation are required.");
    Ok(())
}
