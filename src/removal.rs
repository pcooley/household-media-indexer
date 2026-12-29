use crate::{catalog::Catalog, db::Inventory, fsops, metadata, model::now, progress::Progress};
use anyhow::{ensure, Result};
use rusqlite::params;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

struct Copy {
    id: String,
    hash: String,
    root: String,
    relative: String,
    identity: String,
    archive_id: Option<String>,
    kind: String,
    protected: bool,
}
pub fn approve(cat: &Catalog, hash: &str) -> Result<()> {
    metadata::valid_hash(hash)?;
    cat.db.execute_batch("DROP TABLE IF EXISTS temp.removal_selection;CREATE TEMP TABLE removal_selection(hash TEXT PRIMARY KEY)")?;
    cat.db
        .execute("INSERT INTO removal_selection VALUES(?)", [hash])?;
    let related:bool=cat.db.query_row("SELECT EXISTS(SELECT 1 FROM asset_members WHERE hash<>? AND group_id IN (SELECT group_id FROM asset_members WHERE hash=?1))",[hash],|r|r.get(0))?;
    if related {
        let mut q=cat.db.prepare("SELECT DISTINCT g.id,g.kind,g.status,m.hash,m.relative FROM asset_groups g JOIN asset_members m ON m.group_id=g.id WHERE g.id IN (SELECT group_id FROM asset_members WHERE hash=?) ORDER BY g.id,m.relative")?;
        for row in q.query_map([hash], |r| {
            Ok(format!(
                "Group {} ({}, {}): {} [{}]",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(3)?
            ))
        })? {
            println!("{}", row?);
        }
        println!("Removing this content would separate a known group. Enter keeps the group; type 'selected' for only this content, or 'include' to add the listed partner contents to the exact-copy review.");
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        crate::run::check()?;
        match answer.trim() {
            "selected" => {}
            "include" => {
                cat.db.execute("INSERT OR IGNORE INTO removal_selection SELECT hash FROM asset_members WHERE group_id IN (SELECT group_id FROM asset_members WHERE hash=?)",[hash])?;
            }
            _ => return Ok(()),
        }
    }
    let mut q=cat.db.prepare("SELECT id,hash,root,relative,volume_identity,archive_id,kind,read_only FROM copies WHERE hash IN (SELECT hash FROM removal_selection) AND status<>'deleted' ORDER BY root,relative")?;
    let copies: Vec<Copy> = q
        .query_map([], |r| {
            Ok(Copy {
                id: r.get(0)?,
                hash: r.get(1)?,
                root: r.get(2)?,
                relative: r.get(3)?,
                identity: r.get(4)?,
                archive_id: r.get(5)?,
                kind: r.get(6)?,
                protected: r.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    ensure!(!copies.is_empty(), "no known copies for this content");
    println!("Known locations for {hash}:");
    for c in &copies {
        println!(
            "  {} / {} ({})",
            c.root,
            c.relative,
            if c.protected || fsops::protected(&Path::new(&c.root).join(&c.relative)) {
                "PROTECTED — retained"
            } else {
                "observed location — exact content will be checked"
            }
        );
    }
    println!("Approve only these listed copies. Type 'remove {hash}', or Enter to keep:");
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if answer.trim() != format!("remove {hash}") {
        return Ok(());
    }
    crate::run::check()?;
    let tx = cat.db.unchecked_transaction()?;
    for c in copies {
        let protected = c.protected || fsops::protected(&Path::new(&c.root).join(&c.relative));
        // Approval contains immutable path, identity, and hash; never expanded by hash at execution.
        tx.execute(
            "INSERT INTO removals VALUES(?,?,?,?,?,?,?,?,?,?,NULL)",
            params![
                uuid::Uuid::new_v4().to_string(),
                c.id,
                c.hash,
                c.root,
                c.relative,
                c.identity,
                c.archive_id,
                c.kind,
                if protected { "protected" } else { "pending" },
                now()
            ],
        )?;
        // INSERT has 11 columns excluding error (see schema); parameter count is checked by SQLite.
    }
    tx.commit()?;
    sync(cat)
}
pub fn sync(cat: &Catalog) -> Result<()> {
    let mut q=cat.db.prepare("SELECT id,copy_id,hash,root,relative,volume_identity,archive_id,kind FROM removals WHERE status='pending' ORDER BY root,relative")?;
    let rows: Vec<(String, Copy)> = q
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                Copy {
                    id: r.get(1)?,
                    hash: r.get(2)?,
                    root: r.get(3)?,
                    relative: r.get(4)?,
                    identity: r.get(5)?,
                    archive_id: r.get(6)?,
                    kind: r.get(7)?,
                    protected: false,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    drop(q);
    let meter = Progress::new("Approved removals", Some(rows.len()));
    let mut snapshots = std::collections::BTreeSet::new();
    for (approval, c) in rows {
        crate::run::check()?;
        let root = PathBuf::from(&c.root);
        if !root.exists() {
            meter.skip();
            continue;
        }
        let result = (|| -> Result<&str> {
            ensure!(
                fsops::identity(&root)? == c.identity,
                "location identity changed"
            );
            let path = fsops::safe(&root, &c.relative)?;
            if fsops::protected(&path) {
                return Ok("protected");
            }
            let inv = if c.archive_id.is_some() {
                Some(Inventory::open(&root)?)
            } else {
                None
            };
            let _lock = if inv.is_some() {
                Some(fsops::lock(&root.join(".family-archive"))?)
            } else {
                None
            };
            if let Some(inv) = &inv {
                ensure!(
                    Some(&inv.id) == c.archive_id.as_ref(),
                    "archive identity changed"
                );
            }
            if path.exists() {
                let before = fsops::stamp(&path)?;
                ensure!(
                    fsops::hash_progress(&path, Some(&meter))? == c.hash,
                    "content changed; approval does not apply"
                );
                crate::run::check()?;
                ensure!(
                    fsops::stamp(&path)? == before,
                    "file changed immediately before removal"
                );
                fs::remove_file(&path)?;
                fsops::sync_dir(path.parent().unwrap())?;
            } else {
                // A missing known pathname is accounted for only on its verified connected volume.
                if !path.parent().is_some_and(Path::exists) {
                    anyhow::bail!("parent unavailable; remains pending");
                }
            }
            if let Some(inv) = inv {
                inv.remove(&c.relative, &c.hash)?;
                snapshots.insert(root.clone());
            }
            cat.db.execute(
                "UPDATE copies SET status='deleted',verified_at=NULL WHERE id=? AND hash=?",
                params![c.id, c.hash],
            )?;
            Ok("completed")
        })();
        match result {
            Ok(status) => {
                cat.db.execute(
                    "UPDATE removals SET status=?,error=NULL WHERE id=?",
                    params![status, approval],
                )?;
                meter.file(true);
            }
            Err(err) => {
                cat.db.execute(
                    "UPDATE removals SET error=? WHERE id=?",
                    params![format!("{err:#}"), approval],
                )?;
                meter.file(false);
            }
        }
    }
    meter.finish();
    for root in snapshots {
        cat.snapshot(&root)?;
    }
    let mut q = cat
        .db
        .prepare("SELECT status,COUNT(*) FROM removals GROUP BY status")?;
    for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
        let (status, n) = row?;
        println!("Removals {status}: {n}");
    }
    println!("Pending/protected locations remain outstanding; no claim of removal everywhere.");
    Ok(())
}
