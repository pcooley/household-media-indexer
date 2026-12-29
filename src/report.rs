use crate::{
    db::JobDb,
    fsops,
    model::{Entry, Job},
    run,
};
use anyhow::{Context, Result};
use std::{fs, io::Write};
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn date_review_counts(db: &rusqlite::Connection) -> Result<(i64, i64, i64)> {
    Ok(db.query_row("SELECT COUNT(*),COALESCE(SUM(COALESCE(trim(json_extract(data,'$.metadata.device')),'') IN ('','Unknown-Device')),0),COALESCE(SUM(COALESCE(json_extract(data,'$.metadata.media'),0)=1),0) FROM entries WHERE COALESCE(trim(json_extract(data,'$.metadata.date_folder')),'')=''",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?)
}
pub fn write(db: &JobDb, j: &Job) -> Result<bool> {
    let count: i64 = db
        .db
        .query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))?;
    let errors: i64 = db.db.query_row(
        "SELECT COUNT(*) FROM entries WHERE json_extract(data,'$.failure') IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    let failures = errors + j.scan_failures.len() as i64;
    let (copies,bytes):(i64,i64)=db.db.query_row("SELECT COUNT(*),COALESCE(SUM(size),0) FROM (SELECT json_extract(data,'$.destination') AS dest,MAX(json_extract(data,'$.size')) AS size FROM entries WHERE json_extract(data,'$.failure') IS NULL AND json_extract(data,'$.destination') IS NOT NULL GROUP BY dest)",[],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let parent = j.report.parent().context("report parent")?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    let html = j.report.extension().is_some_and(|s| s == "html");
    if html {
        write!(tmp,"<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'none'\"><title>Household Media Indexer report</title><style>body{{font:16px system-ui;margin:2rem auto;max-width:1100px;padding:0 1rem;color:#182630;background:#fafafa}}pre{{white-space:pre-wrap;overflow-wrap:anywhere}}details{{background:white;border:1px solid #ccd5db;padding:.6rem;margin:.3rem 0}}summary{{cursor:pointer;overflow-wrap:anywhere}}input{{padding:.7rem;width:90%;margin:1rem 0}}.bad{{color:#912b20}}</style><h1>Household Media Indexer</h1>")?;
    }
    let summary=format!("Specification 017\nBatch: {}\nMode: {}\nSource: {}\nDestination: {}\nStatus: {}\nFiles: {count}\nUnique planned copies in this batch: {copies}\nPlanned archive data bytes: {bytes}\nFailures: {failures}\n",j.id,j.mode,j.source.display(),j.destination.as_ref().map(|p|p.display().to_string()).unwrap_or("(not specified)".into()),if failures==0{"complete"}else{"INCOMPLETE"});
    block(&mut tmp, &summary, html)?;
    block(&mut tmp, &crate::dates::summary(db)?, html)?;
    block(
        &mut tmp,
        &format!("Executable version: {}\n", env!("CARGO_PKG_VERSION")),
        html,
    )?;
    if html {
        write!(tmp, "<details><summary>Performance diagnostics</summary>")?;
    }
    block(&mut tmp, &crate::performance::diagnostics(), html)?;
    let has_diagnostics: bool = db.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='diagnostics')",
        [],
        |r| r.get(0),
    )?;
    if has_diagnostics {
        let mut q = db
            .db
            .prepare("SELECT at,reason FROM diagnostics ORDER BY rowid")?;
        for row in q.query_map([], |r| {
            Ok(format!(
                "{}: {}\n",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?
            ))
        })? {
            block(&mut tmp, &row?, html)?;
        }
    }
    if html {
        write!(tmp, "</details>")?;
    }
    let (skipped, skip_bytes): (i64, i64) = db.db.query_row(
        "SELECT COUNT(*),COALESCE(SUM(size),0) FROM skipped_files",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (review, unknown_review, media_review) = date_review_counts(&db.db)?;
    block(&mut tmp,&format!("NEEDS DATE REVIEW COUNTS — this source/batch\nMissing dates (all included files): {review}\nUnknown-Device + No Date: {unknown_review}\nKnown Device + No Date: {}\nMedia needing date review: {media_review}\nNon-media may lack capture dates while remaining under Other Files.\n",review-unknown_review),html)?;
    let metadata_errors:i64=db.db.query_row("SELECT COUNT(*) FROM entries WHERE json_extract(data,'$.metadata.extraction_error') IS NOT NULL",[],|r|r.get(0))?;
    block(&mut tmp,&format!("Discovered regular files: {}\nIncluded files: {count}\nSkipped files: {skipped}\nSkipped total size: {skip_bytes} bytes ({:.2} MiB)\nSkip policy: {}\nMetadata extraction warnings: {metadata_errors}\nSkipped originals remain in place and are NOT backed up. Sizes are logical file lengths; directory overhead is excluded. Scan errors can make totals incomplete.\n",count+skipped,skip_bytes as f64 / 1048576.0,j.skip_policy),html)?;
    if metadata_errors > 0 && failures == 0 {
        block(&mut tmp,"Outcome: complete with metadata-extraction warnings; format health is not established.\n",html)?;
    }
    if skipped > 0 {
        block(
            &mut tmp,
            "SKIPPED FILES — not copied, hashed, imported, or cleanup eligible\n",
            html,
        )?;
        let mut groups = db.db.prepare(
            "SELECT reason,COUNT(*),SUM(size) FROM skipped_files GROUP BY reason ORDER BY reason",
        )?;
        for row in groups.query_map([], |r| {
            Ok(format!(
                "{}: {} files, {} bytes\n",
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?
            ))
        })? {
            block(&mut tmp, &row?, html)?;
        }
        if html {
            write!(
                tmp,
                "<details><summary>Skipped file paths and sizes</summary>"
            )?;
        }
        let mut q = db
            .db
            .prepare("SELECT relative,size,reason FROM skipped_files ORDER BY relative")?;
        for row in q.query_map([], |r| {
            Ok(format!(
                "{} | {} bytes | {}\n",
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?
            ))
        })? {
            block(&mut tmp, &row?, html)?;
        }
        if html {
            write!(tmp, "</details>")?;
        }
    }

    block(
        &mut tmp,
        &format!("Performance settings: {:?}\n", j.performance),
        html,
    )?;
    if j.mode == "dry-run" {
        block(&mut tmp,"Simulation only. No files copied, no destination or catalog modified. The separate location cache and pending coordinate queue may be updated; online runs may send GPS coordinates to Geoapify. Existing unmanaged and prior-batch matches still require new archive copies. Space excludes filesystem/catalog overhead.\n",html)?;
    }
    let has_locations: bool = db.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='location_run')",
        [],
        |r| r.get(0),
    )?;
    if has_locations {
        use rusqlite::OptionalExtension;
        let location_summary: Option<String> = db
            .db
            .query_row("SELECT data FROM location_run LIMIT 1", [], |r| r.get(0))
            .optional()?;
        if let Some(data) = location_summary {
            let s: crate::location_queue::Summary = serde_json::from_str(&data)?;
            block(&mut tmp,&format!("LOCATION CACHE\nUnique coordinates in this batch: {}\nCached: {} | No match: {} | Pending: {}\nOutbound attempts this invocation (including earlier queued work): {}\nOffline: {} | Request limit: {}\nCache is persistent; no photos were imported or copied.\n",s.unique,s.cached,s.no_match,s.pending,s.attempts,j.offline,j.location_request_limit),html)?;
            for (reason, count) in s.deferred_reasons {
                block(&mut tmp, &format!("Deferred: {count} ({reason})\n"), html)?;
            }
            if let Some(error) = s.error {
                block(
                    &mut tmp,
                    &format!("Location worker warning: {error}\n"),
                    html,
                )?;
            }
        }
        let mut q = db.db.prepare("SELECT error FROM location_errors")?;
        for error in q.query_map([], |r| r.get::<_, String>(0))? {
            block(
                &mut tmp,
                &format!("Location queue warning: {}\n", error?),
                html,
            )?;
        }
    }
    if let Some(root) = &j.destination {
        if let Ok(free) = fs2::available_space(root) {
            block(
                &mut tmp,
                &format!("Available destination bytes: {free}\n"),
                html,
            )?;
        }
    }
    for r in run::records(&db.db)? {
        block(
            &mut tmp,
            &format!(
                "Run: {}\nStarted: {}\nStopped: {}\nElapsed: {}\nLast observed activity: {}\n",
                r.status,
                run::human(&r.started),
                r.stopped
                    .as_deref()
                    .map(run::human)
                    .unwrap_or("unknown (invocation not finalized)".into()),
                r.elapsed_seconds
                    .map(run::duration)
                    .unwrap_or("unknown".into()),
                run::human(&r.last_activity)
            ),
            html,
        )?;
    }
    block(
        &mut tmp,
        "PROPOSED DESTINATION TREE / FILE PLACEMENTS\n",
        html,
    )?;
    if html {
        write!(tmp,"<label>Search paths, hashes, warnings or duplicates <input id=\"search\" type=\"search\" placeholder=\"Filter files\"></label><main>")?;
    }
    let mut q=db.db.prepare("SELECT data FROM entries ORDER BY COALESCE(json_extract(data,'$.destination'),''),relative")?;
    let catalog = if j.mode != "dry-run" {
        db.path
            .parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("catalog.sqlite"))
            .filter(|p| p.exists())
            .map(|p| {
                rusqlite::Connection::open_with_flags(p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            })
            .transpose()?
    } else {
        None
    };
    let location_cache = db
        .path
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.join("location-cache.sqlite"))
        .filter(|p| p.exists())
        .and_then(|p| {
            rusqlite::Connection::open_with_flags(p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .ok()
        });
    let mut folder = String::new();
    let mut opened = false;
    for row in q.query_map([], |r| r.get::<_, String>(0))? {
        let raw = row?;
        let e: Entry = serde_json::from_str(&raw)?;
        let dest = e.destination.as_deref().unwrap_or("(unplanned)");
        let dir = std::path::Path::new(dest)
            .parent()
            .unwrap_or(std::path::Path::new(""))
            .display()
            .to_string();
        if html && (!opened || dir != folder) {
            if opened {
                write!(tmp, "</details>")?;
            }
            write!(
                tmp,
                "<details class=\"folder\"><summary>{}</summary>",
                escape(&dir)
            )?;
            folder = dir;
            opened = true;
        }
        let mut text = format!(
            "{} -> {dest}\n  SHA-256: {} | archive={} | backup={} | source_deleted={}\n",
            e.source.display(),
            e.hash.as_deref().unwrap_or("(unreadable)"),
            e.archived,
            e.backup_verified.as_deref().unwrap_or("pending"),
            e.deleted
        );
        if let (Some(catalog), Some(hash)) = (&catalog, &e.hash) {
            let mut q = catalog.prepare("SELECT checker,depth,checked_at,diagnostic FROM health_results WHERE hash=? AND (status='suspected-damage' OR (checker='exiftool-metadata' AND status='inconclusive')) ORDER BY checker,depth")?;
            for row in q.query_map([hash], |r| {
                Ok(format!(
                    "  HEALTH WARNING: {} / {} / {}: {}\n",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?
                ))
            })? {
                text.push_str(&row?);
            }
        }
        if let Some(group) = &e.group_id {
            text.push_str(&format!(
                "  Related asset: {} / {} / {} [{}]\n  Evidence: {}\n",
                e.group_kind.as_deref().unwrap_or("unknown"),
                e.group_status.as_deref().unwrap_or("uncertain"),
                e.group_confidence.as_deref().unwrap_or("candidate"),
                group,
                e.group_evidence.as_deref().unwrap_or("")
            ));
        }
        if e.reused_photos_original {
            text.push_str("  Reused a verified Photos original\n");
        }
        if let Some(d) = &e.duplicate_of {
            text.push_str(&format!("  Within-batch duplicate of {d}\n"));
        }
        if e.prior_match && !e.reused_photos_original && e.duplicate_of.is_none() {
            text.push_str("  Existing destination content match: separate copy retained for later duplicate review\n");
        }
        if j.mode != "dry-run" && !e.metadata_restored {
            text.push_str(
                "  Cleanup blocked: required filesystem metadata restoration not yet verified\n",
            );
        }
        if e.read_only {
            text.push_str("  Protected read-only source\n");
        }
        if let Some(m) = &e.metadata {
            if let Some(decision) = m.evidence.get("FamilyArchive:OrganizationDate") {
                text.push_str(&format!(
                    "  Organization date evidence: {}\n",
                    serde_json::to_string_pretty(decision)?
                ));
            }
            if let (Some(cache), Some(lat), Some(lon)) = (&location_cache, m.latitude, m.longitude)
            {
                if let Ok(Some((id, label))) = crate::location::cached(cache, lat, lon) {
                    let attribution: String = cache.query_row(
                        "SELECT attribution FROM locations WHERE id=?",
                        [id],
                        |r| r.get(0),
                    )?;
                    text.push_str(&format!(
                        "  Approximate place: {label}\n  Attribution: {attribution}\n"
                    ));
                }
            }
            for w in &m.warnings {
                text.push_str(&format!("  NOTE: {w}\n"));
            }
        }
        if let Some(f) = &e.failure {
            text.push_str(&format!("  FAILURE: {f}\n"));
        }
        if html {
            write!(
                tmp,
                "<details class=\"file\"><summary>{}</summary>",
                escape(dest)
            )?;
            block(&mut tmp, &text, true)?;
            // Escaping '<' prevents even a literal closing script tag in a filename.
            write!(
                tmp,
                "<script type=\"application/json\" class=\"entry\">{}</script></details>",
                raw.replace('<', "\\u003c")
                    .replace('>', "\\u003e")
                    .replace('&', "\\u0026")
            )?;
        } else {
            block(&mut tmp, &text, false)?;
        }
    }
    if html && opened {
        write!(tmp, "</details>")?;
    }
    for f in &j.scan_failures {
        block(&mut tmp, &format!("SCAN FAILURE: {f}\n"), html)?;
    }
    if html {
        write!(tmp,"</main><script>document.getElementById('search').addEventListener('input',function(){{const q=this.value.toLowerCase();document.querySelectorAll('.file').forEach(e=>{{e.hidden=!e.textContent.toLowerCase().includes(q)}});document.querySelectorAll('.folder').forEach(e=>{{e.hidden=!Array.from(e.querySelectorAll('.file')).some(f=>!f.hidden);if(q)e.open=true}})}})</script></html>")?;
    }
    tmp.as_file().sync_all()?;
    let before = fsops::hash(tmp.path())?;
    tmp.persist(&j.report)?;
    fsops::sync_dir(parent)?;
    anyhow::ensure!(
        fsops::hash(&j.report)? == before,
        "report publication verification failed"
    );
    println!(
        "Batch {}: {count} files; {failures} failures; report {}",
        j.id,
        j.report.display()
    );
    Ok(failures == 0)
}
fn block(w: &mut impl Write, s: &str, html: bool) -> Result<()> {
    if html {
        write!(w, "<pre>{}</pre>", escape(s))?;
    } else {
        w.write_all(s.as_bytes())?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn date_review_counts_partition_empty_and_known_devices() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute("CREATE TABLE entries(data TEXT)", []).unwrap();
        assert_eq!(super::date_review_counts(&db).unwrap(), (0, 0, 0));
        for value in [
            serde_json::json!({"metadata":{"media":true,"device":null}}),
            serde_json::json!({"metadata":{"media":true,"device":"Canon","date_folder":""}}),
            serde_json::json!({"metadata":{"media":false,"device":"Unknown-Device","date_folder":" "}}),
            serde_json::json!({"metadata":{"media":true,"date_folder":"2000/01/01-01"}}),
        ] {
            db.execute("INSERT INTO entries VALUES(?)", [value.to_string()])
                .unwrap();
        }
        assert_eq!(super::date_review_counts(&db).unwrap(), (3, 2, 2));
    }
    #[test]
    fn escapes_untrusted_markup() {
        assert_eq!(super::escape("<script>\"&"), "&lt;script&gt;&quot;&amp;");
    }
}
