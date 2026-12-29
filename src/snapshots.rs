use crate::{catalog::Catalog, db::Inventory, fsops, model::now};
use anyhow::{ensure, Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};
#[derive(Serialize, Deserialize)]
struct Manifest {
    schema: i32,
    generation: String,
    created: String,
    catalog_id: String,
    archive_id: String,
    file: String,
    length: u64,
    sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    encoding: Option<crate::artifacts::Encoding>,
}
pub fn create(cat: &Catalog, root: &Path) -> Result<()> {
    let archive = Inventory::open(root)?;
    let dir = root.join(".family-archive/snapshots");
    fs::create_dir_all(&dir)?;
    let generation = format!(
        "{}-{}",
        chrono::Utc::now().format("%Y%m%dT%H%M%S%f"),
        uuid::Uuid::new_v4()
    );
    let file = format!("catalog-{generation}.sqlite");
    let path = dir.join(&file);
    let db_size: i64 = cat.db.query_row(
        "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
        [],
        |r| r.get(0),
    )?;
    let snapshot_space = crate::capacity::reserve(
        &dir,
        (db_size as u64).saturating_mul(2),
        db_size as u64,
        crate::capacity::RESERVE,
    )?;
    cat.db.backup("main", &path, None)?;
    let db = Connection::open(&path)?;
    // Secrets never belong in portable state, even if an older build stored them.
    db.execute("DELETE FROM settings WHERE lower(key) LIKE '%key%' OR lower(key) LIKE '%secret%' OR key='geonames_username'",[])?;
    let photos_approvals: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='photos_cleanup' AND type='table')",
        [],
        |r| r.get(0),
    )?;
    if photos_approvals {
        db.execute("DELETE FROM photos_cleanup", [])?;
    }
    integrity(&db)?;
    let schema = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    drop(db);
    fs::File::open(&path)?.sync_all()?;
    drop(snapshot_space);
    let encoding = crate::artifacts::encode(&path, crate::capacity::RESERVE)?;
    let stored_file = if encoding.is_some() {
        format!("{file}.zst")
    } else {
        file
    };
    let m = Manifest {
        schema,
        generation: generation.clone(),
        created: now(),
        catalog_id: cat
            .get("catalog_identity")?
            .context("catalog identity absent")?,
        archive_id: archive.id.clone(),
        file: stored_file,
        length: fs::metadata(&path)?.len(),
        sha256: fsops::hash(&path)?,
        encoding,
    };
    let manifest = dir.join(format!("catalog-{generation}.json"));
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer_pretty(&mut tmp, &m)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(&manifest)?;
    fsops::sync_dir(&dir)?;
    validate(&manifest, &archive.id)?;
    if m.encoding.is_some() {
        fs::remove_file(&path)?;
    }
    // V017: recovery generations are protected; retention is explicit only.
    fsops::sync_dir(&dir)?;
    Ok(())
}
pub fn integrity(db: &Connection) -> Result<()> {
    let result: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    ensure!(result == "ok", "SQLite integrity check failed");
    Ok(())
}
fn validate(path: &Path, archive_id: &str) -> Result<crate::artifacts::Readable> {
    let m: Manifest = fsops::load(path)?;
    ensure!(
        m.archive_id == archive_id,
        "snapshot archive identity mismatch"
    );
    ensure!(matches!(m.schema, 4 | 6 | 7), "unsupported snapshot schema");
    let file = fsops::safe(path.parent().context("manifest parent")?, &m.file)?;
    let file = if let Some(encoding) = &m.encoding {
        ensure!(
            encoding.length == m.length && encoding.sha256 == m.sha256,
            "snapshot encoding identity mismatch"
        );
        crate::artifacts::readable(
            &file,
            encoding,
            &std::env::temp_dir(),
            crate::capacity::RESERVE,
        )?
    } else {
        crate::artifacts::plain(file)
    };
    ensure!(
        fs::metadata(&file)?.len() == m.length && fsops::hash(file.as_ref())? == m.sha256,
        "snapshot length/checksum mismatch"
    );
    let db = Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    integrity(&db)?;
    let identity: String = db.query_row(
        "SELECT value FROM settings WHERE key='catalog_identity'",
        [],
        |r| r.get(0),
    )?;
    ensure!(
        identity == m.catalog_id,
        "snapshot catalog identity mismatch"
    );
    ensure!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))? == m.schema,
        "snapshot schema mismatch"
    );
    Ok(file)
}
pub fn select(root: &Path) -> Result<crate::artifacts::Readable> {
    let invpath = root.join(".family-archive/inventory.sqlite");
    let inv = Connection::open_with_flags(invpath, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let id: String = inv.query_row("SELECT id FROM identity", [], |r| r.get(0))?;
    let dir = root.join(".family-archive/snapshots");
    if dir.exists() {
        let mut files = fs::read_dir(&dir)?
            .map(|f| f.map(|f| f.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        files.sort();
        for file in files.into_iter().rev().filter(|p| {
            p.extension().is_some_and(|x| x == "json")
                && !p.to_string_lossy().ends_with(".artifact.json")
        }) {
            match validate(&file, &id) {
                Ok(p) => return Ok(p),
                Err(e) => eprintln!("Skipping invalid snapshot {}: {e}", file.display()),
            }
        }
        anyhow::bail!("no verified snapshot generation available")
    }
    eprintln!("Legacy snapshot: no manifest available; validating SQLite and requiring fresh verification.");
    Ok(crate::artifacts::plain(
        root.join(".family-archive/catalog.sqlite"),
    ))
}
