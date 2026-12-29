//! Associations retain component identities; they never turn related files into duplicates.
use crate::{
    catalog::Catalog,
    db::JobDb,
    fsops, metadata,
    model::{Entry, Job},
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, path::Path};
fn digest(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}
pub fn role(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "xmp" | "aae" => "sidecar",
        "cr2" | "cr3" | "nef" | "arw" | "dng" | "orf" | "rw2" | "raf" | "raw" => "raw",
        "jpg" | "jpeg" | "png" | "heic" | "heif" | "tif" | "tiff" => "still",
        "mov" | "mp4" | "m4v" => "video",
        _ => "other",
    }
}
fn field(e: &Entry, tag: &str) -> Option<String> {
    e.metadata
        .as_ref()?
        .evidence
        .as_object()?
        .iter()
        .find(|(k, _)| k.ends_with(&format!(":{tag}")))
        .and_then(|(_, v)| v.as_str().map(str::to_owned))
}
fn clock(e: &Entry) -> Option<String> {
    field(e, "DateTimeOriginal")
        .or_else(|| field(e, "DateCreated"))
        .or_else(|| field(e, "CreateDate"))
        .or_else(|| field(e, "CreationDate"))
        .map(|s| s.chars().take(19).collect())
}
pub fn key(e: &Entry) -> String {
    format!(
        "{}:{}",
        e.group_signature.as_deref().unwrap_or("ungrouped"),
        e.hash.as_deref().unwrap_or("missing")
    )
}
pub fn detect(db: &JobDb, j: &Job) -> Result<()> {
    db.db.execute_batch("DROP TABLE IF EXISTS association_index;CREATE TABLE association_index(relative TEXT PRIMARY KEY,cluster TEXT NOT NULL);CREATE INDEX association_cluster ON association_index(cluster);")?;
    let mut writes = crate::db::AnalysisWrites::new(&db.db);
    for row in db.stream() {
        if crate::run::cancelled() {
            writes.flush()?;
        }
        crate::run::check()?;
        let e = row?;
        if e.failure.is_some() || role(&e.relative) == "other" {
            continue;
        }
        let parent = e.relative.parent().unwrap_or(Path::new(""));
        let mut stem = e
            .relative
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if role(&e.relative) == "sidecar" && Path::new(&stem).extension().is_some() {
            stem = Path::new(&stem)
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .to_lowercase();
        }
        let identifier = field(&e, "ContentIdentifier")
            .or_else(|| field(&e, "MediaGroupUUID"))
            .map(|s| format!("live:{s}"))
            .or_else(|| {
                field(&e, "OriginalDocumentID")
                    .or_else(|| field(&e, "DocumentID"))
                    .map(|s| format!("document:{s}"))
            });
        // Folder scope preserves distinct editing variants and avoids accidental cross-source joins.
        let cluster = format!(
            "{}/{}",
            parent.display(),
            identifier
                .map(|id| format!("id:{id}"))
                .unwrap_or(format!("name:{stem}"))
        );
        writes.push(
            "INSERT INTO association_index VALUES(?,?)",
            vec![fsops::path_string(&e.relative)?.into(), cluster.into()],
        )?;
    }
    writes.flush()?;
    let mut cursor = String::new();
    loop {
        let cluster: Option<String> = db
            .db
            .query_row(
                "SELECT cluster FROM association_index WHERE cluster>? ORDER BY cluster LIMIT 1",
                [&cursor],
                |r| r.get(0),
            )
            .optional()?;
        let Some(cluster) = cluster else { break };
        cursor = cluster.clone();
        crate::run::check()?;
        let mut q=db.db.prepare("SELECT e.data FROM entries e JOIN association_index a USING(relative) WHERE cluster=? ORDER BY relative LIMIT 65")?;
        let mut entries = q
            .query_map([&cluster], |r| r.get::<_, String>(0))?
            .map(|r| Ok(serde_json::from_str::<Entry>(&r?)?))
            .collect::<Result<Vec<_>>>()?;
        let tx = db.db.unchecked_transaction()?;
        if entries.len() > 64 {
            for e in &mut entries {
                if let Some(m) = &mut e.metadata {
                    m.warnings.push(
                        "Association candidates exceed bounded group size; preserved independently"
                            .into(),
                    )
                }
                db.save(e)?;
            }
            tx.commit()?;
            continue;
        }
        let roles: BTreeSet<_> = entries.iter().map(|e| role(&e.relative)).collect();
        let live = entries.iter().any(|e| {
            field(e, "ContentIdentifier").is_some() || field(e, "MediaGroupUUID").is_some()
        });
        if entries.len() == 1 && !live && !roles.contains("sidecar") {
            continue;
        }
        let times: BTreeSet<_> = entries.iter().filter_map(clock).collect();
        let all_clocks = entries.iter().all(|e| clock(e).is_some());
        let documents: BTreeSet<_> = entries
            .iter()
            .filter_map(|e| field(e, "OriginalDocumentID").or_else(|| field(e, "DocumentID")))
            .collect();
        let identifiers_match = documents.len() == 1
            && entries.iter().all(|e| {
                field(e, "OriginalDocumentID")
                    .or_else(|| field(e, "DocumentID"))
                    .is_some()
            });
        let types = (roles.contains("raw") && roles.contains("still"))
            || (roles.contains("sidecar") && (roles.contains("still") || roles.contains("raw")));
        let names: BTreeSet<_> = entries
            .iter()
            .map(|e| {
                e.relative
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase()
            })
            .collect();
        let confident = names.len() == entries.len()
            && (live || (types && ((all_clocks && times.len() == 1) || identifiers_match)));
        let kind = if live {
            "live-photo"
        } else if roles.contains("raw") && roles.contains("still") {
            "raw-jpeg"
        } else {
            "sidecar"
        };
        let complete = if live {
            roles.contains("still") && roles.contains("video")
        } else {
            types
        };
        let status = if !confident {
            "uncertain"
        } else if complete {
            "complete"
        } else {
            "partial"
        };
        let group = digest(&format!("{}:{cluster}", j.id));
        let evidence=format!("folder/type candidates; embedded Live Photo identifier={live}; matching capture clocks={}; matching document identifiers={identifiers_match}; conflicting capture clocks={}",all_clocks&&times.len()==1,times.len()>1);
        let signature = digest(
            &entries
                .iter()
                .map(|e| {
                    format!(
                        "{}:{}:{}",
                        role(&e.relative),
                        e.relative.file_name().unwrap_or_default().to_string_lossy(),
                        e.hash.as_deref().unwrap_or("missing")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let primary = entries
            .iter()
            .find(|e| matches!(role(&e.relative), "still" | "raw"))
            .unwrap_or(&entries[0]);
        let base = metadata::destination(
            primary.metadata.as_ref().context("asset metadata")?,
            &primary.relative,
        )?
        .parent()
        .context("asset folder")?
        .to_path_buf();
        // Keep association evidence, but do not override each member's ranked
        // date when credible clocks conflict. Published folders remain frozen.
        let selected_dates: BTreeSet<_> = entries
            .iter()
            .filter_map(|e| e.metadata.as_ref()?.date_folder.as_deref())
            .collect();
        let placement_conflict = confident && (times.len() > 1 || selected_dates.len() > 1);
        let frozen = entries.iter().find_map(|e| e.group_folder.clone());
        let folder = if let Some(folder) = frozen {
            folder
        } else if confident {
            // A stable group folder keeps each relationship set together even on collisions.
            fsops::path_string(&base.join(format!("{}-{}", j.label, group)))?
        } else {
            String::new()
        };
        for mut e in entries {
            if e.destination.is_some() && j.mode != "dry-run" {
                continue;
            }
            e.group_id = Some(group.clone());
            e.group_kind = Some(kind.into());
            e.group_status = Some(status.into());
            e.group_confidence = Some(if confident { "high" } else { "candidate" }.into());
            e.group_evidence = Some(evidence.clone());
            e.group_role = Some(role(&e.relative).into());
            e.group_folder = (confident && !placement_conflict).then(|| folder.clone());
            e.group_signature = confident.then(|| signature.clone());
            db.save(&e)?;
        }
        tx.commit()?;
    }
    Ok(())
}
pub fn record(cat: &Catalog, j: &Job, e: &Entry) -> Result<()> {
    if let Some(group) = &e.group_id {
        cat.db.execute(
            "INSERT OR IGNORE INTO asset_groups VALUES(?,?,?,?,?,?)",
            params![
                group,
                j.id,
                e.group_kind,
                e.group_status,
                e.group_confidence,
                e.group_evidence
            ],
        )?;
        cat.db.execute(
            "INSERT OR IGNORE INTO asset_members VALUES(?,?,?,?,?)",
            params![
                group,
                format!("{}:{}", j.id, e.relative.display()),
                e.hash,
                fsops::path_string(&e.relative)?,
                e.group_role
            ],
        )?;
    }
    Ok(())
}
pub fn edit(
    cat: &Catalog,
    id: &str,
    status: Option<&str>,
    add: Option<&str>,
    remove: Option<&str>,
    role: &str,
) -> Result<()> {
    ensure!(
        status.is_some() || add.is_some() || remove.is_some(),
        "provide a status or membership correction"
    );
    let old:String=cat.db.query_row("SELECT json_object('status',status,'confidence',confidence,'evidence',evidence) FROM asset_groups WHERE id=?",[id],|r|r.get(0)).context("group not found")?;
    let tx = cat.db.unchecked_transaction()?;
    if let Some(status) = status {
        ensure!(
            matches!(status, "complete" | "partial" | "uncertain"),
            "status must be complete, partial, or uncertain"
        );
        tx.execute(
            "UPDATE asset_groups SET status=?,confidence='user-corrected' WHERE id=?",
            params![status, id],
        )?;
    }
    if let Some(obs) = add {
        let hash: String = tx
            .query_row("SELECT hash FROM observations WHERE id=?", [obs], |r| {
                r.get(0)
            })
            .context("observation not found")?;
        tx.execute(
            "INSERT OR REPLACE INTO asset_members VALUES(?,?,?,?,?)",
            params![
                id,
                obs,
                hash,
                obs.split_once(':').map(|x| x.1).unwrap_or(obs),
                role
            ],
        )?;
    }
    if let Some(obs) = remove {
        tx.execute(
            "DELETE FROM asset_members WHERE group_id=? AND observation=?",
            params![id, obs],
        )?;
    }
    tx.execute("INSERT INTO edits(entity,entity_id,field,old_value,new_value,changed_at) VALUES('asset_groups',?,'relationship',?,?,?)",params![id,old,serde_json::json!({"status":status,"add":add,"remove":remove,"role":role}).to_string(),crate::model::now()])?;
    tx.commit()?;
    println!("Relationship corrected in catalog; files and archive paths unchanged.");
    Ok(())
}

pub fn review_cleanup(cat: &Catalog, db: &JobDb, j: &Job) -> Result<()> {
    let mut groups=cat.db.prepare("SELECT DISTINCT g.id,g.kind,g.status FROM asset_groups g JOIN asset_members m ON m.group_id=g.id JOIN observations o ON o.id=m.observation WHERE o.batch=? ORDER BY g.id")?;
    for row in groups.query_map([&j.id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (group, kind, status) = row?;
        let mut any = false;
        let mut split = false;
        let mut q=cat.db.prepare("SELECT m.observation,o.batch,c.root,c.relative,c.status FROM asset_members m JOIN observations o ON o.id=m.observation JOIN copies c ON c.id=o.copy_id WHERE m.group_id=? ORDER BY m.observation")?;
        for row in q.query_map([&group], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })? {
            let (obs, batch, root, relative, copy_status) = row?;
            let selected = batch == j.id
                && db.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM cleanup_candidates WHERE relative=?)",
                    [&relative],
                    |r| r.get::<_, bool>(0),
                )?;
            any |= selected;
            split |= !selected && copy_status != "deleted";
            println!(
                "Related {kind} [{status}] {group}: {root}/{relative} ({}) observation {obs}",
                if selected {
                    "selected"
                } else {
                    "retained/pending"
                }
            );
        }
        if !any || !split {
            continue;
        }
        println!("This cleanup would separate the listed source group. Type 'selected' to clean only eligible listed components, 'include' to review eligibility of the remaining components, or Enter to keep the group.");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        crate::run::check()?;
        if answer.trim() == "include" {
            println!("All eligible connected components of this batch are already listed. Other components are protected, pending, or belong to another batch; run that batch's cleanup separately. This group is retained for now.");
        }
        if answer.trim() != "selected" {
            let mut q=cat.db.prepare("SELECT c.relative FROM asset_members m JOIN observations o ON o.id=m.observation JOIN copies c ON c.id=o.copy_id WHERE m.group_id=? AND o.batch=?")?;
            for rel in q.query_map(params![group, j.id], |r| r.get::<_, String>(0))? {
                db.db
                    .execute("DELETE FROM cleanup_candidates WHERE relative=?", [rel?])?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (JobDb, Job) {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE entries(relative TEXT PRIMARY KEY,data TEXT NOT NULL)")
            .unwrap();
        let job: Job = serde_json::from_value(serde_json::json!({"version":7,"id":"test","mode":"dry-run","source":"/synthetic","source_identity":"synthetic","destination":null,"archive_id":null,"backup":null,"backup_id":null,"backup_identity":null,"archive_identity":null,"report":"/report","label":"fixture","read_only":true,"offline":true,"scanned":true,"planned":false,"scan_failures":[],"created":"now"})).unwrap();
        (
            JobDb {
                db,
                path: "unused".into(),
            },
            job,
        )
    }
    fn item(db: &JobDb, path: &str, hash: &str, evidence: serde_json::Value) {
        db.insert(&Entry {
            relative: path.into(),
            source: Path::new("/synthetic").join(path),
            hash: Some(hash.into()),
            metadata: Some(crate::model::Metadata {
                media: role(Path::new(path)) != "sidecar",
                date_folder: Some("2004/2004-07-15".into()),
                evidence,
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    }
    #[test]
    fn distinct_sidecar_variants_retain_separate_photo_copies() {
        let (db, j) = fixture();
        for folder in ["a", "b"] {
            item(
                &db,
                &format!("{folder}/image.jpg"),
                "samephoto",
                serde_json::json!({"EXIF:DateTimeOriginal":"2004:07:15 01:02:03"}),
            );
            item(
                &db,
                &format!("{folder}/image.xmp"),
                folder,
                serde_json::json!({"XMP:DateTimeOriginal":"2004:07:15 01:02:03"}),
            );
        }
        detect(&db, &j).unwrap();
        let entries = db.stream().collect::<Result<Vec<_>>>().unwrap();
        assert!(entries
            .iter()
            .all(|e| e.group_status.as_deref() == Some("complete")));
        assert_eq!(entries[0].group_folder, entries[1].group_folder);
        assert_ne!(key(&entries[0]), key(&entries[2]));
        assert_ne!(entries[0].group_folder, entries[2].group_folder);
    }
    #[test]
    fn embedded_identifiers_keep_associations_without_overriding_conflicting_dates() {
        let (db, j) = fixture();
        item(
            &db,
            "live/still.heic",
            "still",
            serde_json::json!({"Apple:ContentIdentifier":"pair","EXIF:DateTimeOriginal":"2004:07:15 01:02:03"}),
        );
        item(
            &db,
            "live/motion.mov",
            "motion",
            serde_json::json!({"QuickTime:ContentIdentifier":"pair","QuickTime:CreationDate":"2004:07:16 01:02:03"}),
        );
        item(
            &db,
            "raw/raw.nef",
            "raw",
            serde_json::json!({"XMP:OriginalDocumentID":"rawpair"}),
        );
        item(
            &db,
            "raw/jpeg.jpg",
            "jpeg",
            serde_json::json!({"XMP:OriginalDocumentID":"rawpair"}),
        );
        item(
            &db,
            "raw/edit.xmp",
            "edit",
            serde_json::json!({"XMP:OriginalDocumentID":"rawpair"}),
        );
        detect(&db, &j).unwrap();
        let entries = db.stream().collect::<Result<Vec<_>>>().unwrap();
        assert!(entries
            .iter()
            .all(|e| e.group_status.as_deref() == Some("complete")));
        assert!(entries[0].group_folder.is_none());
        assert_eq!(entries[0].group_folder, entries[1].group_folder);
        assert_eq!(entries[2].group_folder, entries[3].group_folder);
        assert_eq!(entries[3].group_folder, entries[4].group_folder);
    }
    #[test]
    fn filenames_alone_are_uncertain_and_orphan_live_photo_is_partial() {
        let (db, j) = fixture();
        item(&db, "a/image.jpg", "photo", serde_json::json!({}));
        item(&db, "a/image.xmp", "sidecar", serde_json::json!({}));
        item(
            &db,
            "b/live.heic",
            "live",
            serde_json::json!({"Apple:ContentIdentifier":"identifier"}),
        );
        detect(&db, &j).unwrap();
        let entries = db.stream().collect::<Result<Vec<_>>>().unwrap();
        assert_eq!(entries[0].group_status.as_deref(), Some("uncertain"));
        assert!(entries[0].group_folder.is_none());
        assert_eq!(entries[2].group_status.as_deref(), Some("partial"));
    }
    #[test]
    fn confirmed_member_date_is_not_overridden_by_group_placement() {
        let (db, j) = fixture();
        for path in ["live/still.heic", "live/motion.mov"] {
            item(
                &db,
                path,
                path,
                serde_json::json!({"Apple:ContentIdentifier":"pair","EXIF:DateTimeOriginal":"2004:07:15 01:02:03"}),
            );
        }
        let mut e = db.stream().next().unwrap().unwrap();
        let m = e.metadata.as_mut().unwrap();
        m.date_folder = Some("2005/01/01-01".into());
        m.evidence["FamilyArchive:OrganizationDate"] =
            serde_json::json!({"rank":1,"confirmed":true,"date":"2005-01-01"});
        db.save(&e).unwrap();
        detect(&db, &j).unwrap();
        for e in db.stream() {
            let e = e.unwrap();
            assert!(e.group_folder.is_none());
            assert_eq!(e.group_status.as_deref(), Some("complete"));
        }
    }
}
