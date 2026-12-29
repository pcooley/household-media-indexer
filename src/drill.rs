use crate::{
    catalog::{self, Catalog},
    db::Inventory,
    filemeta, fsops,
    model::now,
    progress::Progress,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension};
use std::{fs, io, path::Path};
pub fn execute(state: &Path, root: &Path, workspace: &Path) -> Result<()> {
    let root = fs::canonicalize(root)?;
    let workspace = fs::canonicalize(workspace)?;
    crate::workflow::separate(&root, &workspace)?;
    crate::workflow::separate(state, &workspace)?;
    let _lock = fsops::lock(&root.join(".family-archive"))?;
    let inv = Inventory::open(&root)?;
    let cat = Catalog::open(state)?;
    let temp = tempfile::Builder::new()
        .prefix("family-archive-restoration-")
        .tempdir_in(workspace)?;
    fs::create_dir(temp.path().join(".family-archive"))?;
    let snapshot = crate::snapshots::select(&root)?;
    let mut remaining = 10_000_000_000u64
        .checked_sub(fs::metadata(&snapshot)?.len().saturating_mul(3))
        .context("catalog recovery exceeds 10 GB drill budget")?;
    ensure!(
        fs2::available_space(temp.path())? > 10_000_000_000u64.min(remaining),
        "insufficient restoration workspace headroom"
    );
    let mut staging_leases = Vec::new();
    let meter = Progress::new("Restoration drill", Some(4));
    let mut results = vec![];
    let mut restored = 0;
    for category in ["photo", "video", "non-media", "metadata-bearing"] {
        crate::run::check()?;
        let filter=match category {
            "photo"=>"json_extract(c.metadata,'$.media')=1 AND lower(p.relative) NOT LIKE '%.mov' AND lower(p.relative) NOT LIKE '%.mp4' AND lower(p.relative) NOT LIKE '%.m4v' AND lower(p.relative) NOT LIKE '%.avi'",
            "video"=>"(lower(p.relative) LIKE '%.mov' OR lower(p.relative) LIKE '%.mp4' OR lower(p.relative) LIKE '%.m4v' OR lower(p.relative) LIKE '%.avi')",
            "non-media"=>"json_extract(c.metadata,'$.media')=0",
            _=>"(json_extract(m.metadata,'$.attributes')<>'{}' OR json_extract(m.metadata,'$.acl') IS NOT NULL)",
        };
        let row:Option<(String,String,i64,String,String)>=cat.db.query_row(&format!("SELECT p.relative,p.hash,c.size,m.metadata,m.observation FROM copies p JOIN content c ON c.hash=p.hash JOIN filesystem_metadata m ON m.hash=p.hash WHERE p.archive_id=? AND p.status='verified' AND {filter} AND c.size<=? ORDER BY p.relative,m.observation LIMIT 1"),params![inv.id,i64::try_from(remaining)?],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
        let Some((rel, hash, size, metadata, observation)) = row else {
            results.push(serde_json::json!({"category":category,"status":"not tested: absent or exceeds remaining budget"}));
            meter.skip();
            continue;
        };
        let source = fsops::safe(&root, &rel)?;
        let target_rel = format!(
            "{category}/{}",
            Path::new(&rel)
                .file_name()
                .context("filename")?
                .to_string_lossy()
        );
        staging_leases.push(crate::capacity::reserve(
            temp.path(),
            0,
            size as u64,
            crate::capacity::RESERVE,
        )?);
        fsops::copy_verified(&source, temp.path(), &target_rel, &hash, &meter)?;
        let target = fsops::safe(temp.path(), &target_rel)?;
        let metadata: filemeta::FileMetadata = serde_json::from_str(&metadata)?;
        filemeta::restore(&target, &metadata)?;
        ensure!(
            filemeta::read(&target)? == metadata,
            "restored filesystem metadata differs"
        );
        remaining -= size as u64;
        restore_related(
            &cat,
            &root,
            &inv.id,
            temp.path(),
            &observation,
            &mut remaining,
            &meter,
            &mut results,
            &mut staging_leases,
        )?;
        restored += 1;
        meter.file(true);
        results.push(serde_json::json!({"category":category,"status":"verified","relative":rel,"sha256":hash,"observation":observation,"health_warnings":crate::health::warnings(&cat,&hash)?}));
        println!("Restored {category}: {}", target.display());
    }
    let recovery = temp.path().join("catalog-recovery");
    fs::create_dir(&recovery)?;
    catalog::recover(&recovery, &root)?;
    meter.finish();
    println!("Automated restoration checks passed. Open the restored sample files in {} and check them. Type 'looks right' to record visual confirmation; Enter records automated checks only. Temporary files are removed when this command finishes.",temp.path().display());
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    crate::run::check()?;
    let visual = answer.trim() == "looks right" && restored > 0;
    let details = serde_json::json!({"samples":results,"catalog_recovery":true,"visual_confirmed":visual,"temporary_limit":10_000_000_000u64});
    cat.db.execute("INSERT INTO maintenance VALUES(?,'restoration',?,?) ON CONFLICT(archive_id,kind) DO UPDATE SET at=excluded.at,details=excluded.details",params![inv.id,now(),details.to_string()])?;
    cat.snapshot(&root)?;
    println!("Restoration drill recorded; visual confirmation: {visual}.");
    drop(temp);
    drop(staging_leases);
    Ok(())
}
pub fn status(cat: &Catalog) -> Result<()> {
    let mut q = cat
        .db
        .prepare("SELECT DISTINCT archive_id FROM copies WHERE archive_id IS NOT NULL")?;
    for id in q.query_map([], |r| r.get::<_, String>(0))? {
        let id = id?;
        for (kind, days) in [("restoration", 31), ("verification", 365)] {
            let record: Option<(String, String)> = cat
                .db
                .query_row(
                    "SELECT at,details FROM maintenance WHERE archive_id=? AND kind=?",
                    params![id, kind],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let overdue = record.as_ref().is_none_or(|(at, details)| {
                chrono::DateTime::parse_from_rfc3339(at)
                    .map(|at| chrono::Utc::now().signed_duration_since(at).num_days() >= days)
                    .unwrap_or(true)
                    || (kind == "restoration"
                        && !serde_json::from_str::<serde_json::Value>(details)
                            .ok()
                            .is_some_and(|v| v["visual_confirmed"] == true))
            });
            println!(
                "Archive {id}: {kind} {} (last {})",
                if overdue { "due / overdue" } else { "current" },
                record.map(|r| r.0).unwrap_or("not recorded".into())
            );
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn restore_related(
    cat: &Catalog,
    root: &Path,
    archive: &str,
    target: &Path,
    observation: &str,
    remaining: &mut u64,
    meter: &Progress,
    results: &mut Vec<serde_json::Value>,
    staging_leases: &mut Vec<crate::capacity::Lease>,
) -> Result<()> {
    let mut groups = cat.db.prepare("SELECT g.id,g.status FROM asset_groups g JOIN asset_members m ON m.group_id=g.id WHERE m.observation=? ORDER BY g.id")?;
    for row in groups.query_map([observation], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (group, status) = row?;
        let mut members = cat.db.prepare("SELECT m.observation,m.hash,m.relative,c.size FROM asset_members m JOIN content c ON c.hash=m.hash WHERE m.group_id=? ORDER BY m.observation")?;
        let required: i64 = cat.db.query_row("SELECT COALESCE(SUM(c.size),0) FROM asset_members m JOIN content c ON c.hash=m.hash WHERE m.group_id=?",[&group],|r|r.get(0))?;
        if required as u64 > *remaining {
            results.push(serde_json::json!({"group":group,"status":"not tested: related set exceeds remaining budget","catalog_status":status}));
            continue;
        }
        for member in members.query_map([&group], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })? {
            crate::run::check()?;
            let (obs, hash, relative, size) = member?;
            let copy: Option<String> = cat.db.query_row("SELECT relative FROM copies WHERE hash=? AND archive_id=? AND status='verified' ORDER BY relative LIMIT 1",params![hash,archive],|r|r.get(0)).optional()?;
            let metadata: Option<String> = cat
                .db
                .query_row(
                    "SELECT metadata FROM filesystem_metadata WHERE observation=?",
                    [&obs],
                    |r| r.get(0),
                )
                .optional()?;
            let (Some(copy), Some(metadata)) = (copy, metadata) else {
                results.push(serde_json::json!({"group":group,"observation":obs,"status":"not tested: related component or metadata unavailable","catalog_status":status}));
                continue;
            };
            let rel = format!("related/{group}/{relative}");
            staging_leases.push(crate::capacity::reserve(
                target,
                0,
                size as u64,
                crate::capacity::RESERVE,
            )?);
            fsops::copy_verified(&fsops::safe(root, &copy)?, target, &rel, &hash, meter)?;
            let restored = fsops::safe(target, &rel)?;
            let metadata: filemeta::FileMetadata = serde_json::from_str(&metadata)?;
            filemeta::restore(&restored, &metadata)?;
            ensure!(
                filemeta::read(&restored)? == metadata,
                "related component metadata restoration differs"
            );
            *remaining -= size as u64;
            results.push(serde_json::json!({"group":group,"observation":obs,"status":"verified","catalog_status":status,"relative":rel,"health_warnings":crate::health::warnings(cat,&hash)?}));
            println!("Restored related component: {}", restored.display());
        }
    }
    Ok(())
}
