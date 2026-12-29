//! Source-specific organization dates. Never rewrite raw capture evidence or media.
use crate::{
    db::{AnalysisWrites, JobDb},
    model::{Entry, Metadata},
};
use anyhow::Result;
use chrono::NaiveDate;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;

const KEY: &str = "FamilyArchive:OrganizationDate";
fn parse_day(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}
fn folder_day(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y/%m/%m-%d").ok()
}
/// Full dates only, scanning bytes avoids slicing a Unicode character.
fn component_dates(s: &str) -> Vec<NaiveDate> {
    let bytes = s.as_bytes();
    let mut dates = Vec::new();
    for (i, w) in bytes.windows(10).enumerate() {
        if i > 0 && bytes[i - 1].is_ascii_digit()
            || bytes.get(i + 10).is_some_and(u8::is_ascii_digit)
        {
            continue;
        }
        let Ok(text) = std::str::from_utf8(w) else {
            continue;
        };
        for format in ["%Y-%m-%d", "%Y_%m_%d", "%m-%d-%Y", "%m_%d_%Y"] {
            if let Ok(d) = NaiveDate::parse_from_str(text, format) {
                dates.push(d);
                break;
            }
        }
    }
    dates.sort();
    dates.dedup();
    dates
}
fn parent_date(path: &Path) -> Option<(NaiveDate, String)> {
    let mut parent = path.parent();
    while let Some(p) = parent {
        let mut dates = component_dates(p.file_name().and_then(|s| s.to_str()).unwrap_or(""));
        // A contiguous year/month/day directory sequence is one complete date.
        if let (Some(day), Some(month), Some(year)) = (
            p.file_name(),
            p.parent().and_then(Path::file_name),
            p.parent().and_then(Path::parent).and_then(Path::file_name),
        ) {
            let joined = format!(
                "{}/{}/{}",
                year.to_string_lossy(),
                month.to_string_lossy(),
                day.to_string_lossy()
            );
            if let Ok(d) = NaiveDate::parse_from_str(&joined, "%Y/%m/%d") {
                dates.push(d);
            }
        }
        if let Some(d) = dates.into_iter().min() {
            return Some((d, p.to_string_lossy().into_owned()));
        }
        parent = p.parent();
    }
    None
}
fn sequence(path: &Path) -> Option<(String, i64)> {
    let stem = path.file_stem()?.to_str()?.to_ascii_uppercase();
    for prefix in ["IMG_", "DSC_", "DSCN", "DSC", "GOPR"] {
        if let Some(n) = stem.strip_prefix(prefix) {
            if (4..=8).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()) {
                return Some((prefix.into(), n.parse().ok()?));
            }
        }
    }
    None
}
fn select(m: &mut Metadata, date: NaiveDate, rank: u8, basis: Value) {
    m.warnings.retain(|w| {
        !w.starts_with("Missing, invalid, conflicting, or UTC-only capture date; needs review")
    });
    m.date_folder = Some(date.format("%Y/%m/%m-%d").to_string());
    m.evidence[KEY] = json!({"date":date.to_string(),"rank":rank,"basis":basis,"confirmed":rank==1,"inferred":rank>=3,"interpretation_version":crate::metadata::INTERPRETATION_VERSION});
}
fn recorded_device(m: &Metadata) -> Option<String> {
    // Broad Software hints never establish matching recorded devices.
    m.evidence
        .as_object()?
        .iter()
        .filter(|(k, _)| k.ends_with(":Model"))
        .filter_map(|(_, v)| v.as_str())
        .find(|v| !v.trim().is_empty())
        .map(str::to_owned)
}
fn correction(cat: Option<&Connection>, hash: Option<&str>) -> Result<Option<String>> {
    let (Some(cat), Some(hash)) = (cat, hash) else {
        return Ok(None);
    };
    Ok(cat
        .query_row(
            "SELECT capture_date FROM content_corrections WHERE hash=?",
            [hash],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}
fn base(e: &mut Entry, correction: Option<String>, donor: Option<(String, String)>) {
    let Some(m) = e.metadata.as_mut() else { return };
    if !m.evidence.is_object() {
        m.evidence = json!({});
    }
    if let Some(old) = m.evidence.get(KEY).cloned() {
        // The first snapshot is capture-only; never reuse last run's rank 4 as an anchor.
        if m.evidence.get("FamilyArchive:EmbeddedDateFolder").is_some() {
            m.date_folder = m.evidence["FamilyArchive:EmbeddedDateFolder"]
                .as_str()
                .map(str::to_owned);
        } else if old["rank"].as_u64() != Some(2) {
            m.date_folder = None;
        }
        m.evidence.as_object_mut().unwrap().remove(KEY);
    }
    if m.evidence.get("FamilyArchive:EmbeddedDateFolder").is_none() {
        m.evidence["FamilyArchive:EmbeddedDateFolder"] = json!(m.date_folder);
    }
    if !m.media || m.content_category.as_deref() == Some("Synthetic") {
        return;
    }
    if let Some(c) = correction {
        if let Some(date) = c.get(..10).and_then(parse_day) {
            select(m, date, 1, json!({"correction":c}));
        } else {
            // A partial confirmed date must not be silently replaced or expanded.
            m.date_folder = None;
            m.evidence[KEY] =
                json!({"rank":1,"confirmed":true,"date":c,"status":"partial-confirmed-date"});
        }
        return;
    }
    if let Some(date) = m.date_folder.as_deref().and_then(folder_day) {
        select(
            m,
            date,
            2,
            json!({"capture":m.evidence.get("FamilyArchive:CaptureDecision")}),
        );
        return;
    }
    if let Some((date, path)) = donor {
        if let Some(date) = folder_day(&date) {
            select(
                m,
                date,
                2,
                json!({"identical_content_source":path,"target_extraction_error":m.extraction_error}),
            );
            return;
        }
    }
    if let Some((date, path)) = parent_date(&e.source) {
        select(
            m,
            date,
            3,
            json!({"folder":path,"ambiguous_numeric_format":"month-day-year"}),
        );
        return;
    }
    if let Some(date) = e
        .filesystem
        .as_ref()
        .and_then(|f| chrono::DateTime::from_timestamp(f.modified.0, 0))
        .map(|d| d.date_naive())
    {
        select(
            m,
            date,
            5,
            json!({"filesystem_modified_utc":e.filesystem.as_ref().unwrap().modified}),
        );
    }
}

/// Disk-backed frozen snapshots keep cross-file inference bounded and order-independent.
pub fn apply(db: &JobDb) -> Result<()> {
    db.db.execute_batch("CREATE TABLE IF NOT EXISTS date_selections(relative TEXT PRIMARY KEY,decision TEXT NOT NULL); CREATE TABLE IF NOT EXISTS date_selection_history(relative TEXT NOT NULL,old_decision TEXT,new_decision TEXT,changed_at TEXT NOT NULL);")?;
    let catalog_path = db
        .path
        .parent()
        .and_then(Path::parent)
        .map(|p| p.join("catalog.sqlite"));
    let cat = if let Some(p) = catalog_path.filter(|p| p.exists()) {
        Some(Connection::open_with_flags(
            p,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)
    } else {
        None
    };
    db.db.execute_batch("DROP TABLE IF EXISTS date_donors; DROP TABLE IF EXISTS date_anchors; CREATE TEMP TABLE date_donors(hash TEXT PRIMARY KEY,date TEXT,path TEXT); CREATE TEMP TABLE date_anchors(parent TEXT,prefix TEXT,number INTEGER,date TEXT,device TEXT,path TEXT,rank INTEGER); CREATE INDEX date_anchor_lookup ON date_anchors(parent,prefix,number);")?;
    let mut writes = AnalysisWrites::new(&db.db);
    for row in db.stream() {
        crate::run::check()?;
        let e = row?;
        if e.failure.is_some() || e.deleted {
            continue;
        }
        if let (Some(hash), Some(m)) = (&e.hash, &e.metadata) {
            if m.extraction_error.is_none()
                && m.media
                && m.content_category.as_deref() != Some("Synthetic")
            {
                let date = if m.evidence.get("FamilyArchive:EmbeddedDateFolder").is_some() {
                    m.evidence["FamilyArchive:EmbeddedDateFolder"].as_str()
                } else {
                    m.date_folder.as_deref()
                };
                if let Some(date) = date {
                    writes.push("INSERT INTO date_donors VALUES(?,?,?) ON CONFLICT(hash) DO UPDATE SET date=excluded.date,path=excluded.path WHERE (excluded.date,excluded.path)<(date_donors.date,date_donors.path)",vec![hash.clone().into(),date.to_string().into(),e.relative.to_string_lossy().into_owned().into()])?;
                }
            }
        }
    }
    writes.flush()?;
    for row in db.stream() {
        crate::run::check()?;
        let mut e = row?;
        if e.failure.is_some() || e.deleted {
            continue;
        }
        let donor = db
            .db
            .query_row(
                "SELECT date,path FROM date_donors WHERE hash=?",
                [&e.hash],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let confirmed = correction(cat.as_ref(), e.hash.as_deref())?;
        base(&mut e, confirmed, donor);
        if let Some(m) = &e.metadata {
            if let (Some((prefix, n)), Some(date), Some(device), Some(rank)) = (
                sequence(&e.relative),
                m.date_folder.as_deref().and_then(folder_day),
                recorded_device(m),
                m.evidence[KEY]["rank"].as_i64(),
            ) {
                writes.push(
                    "INSERT INTO date_anchors VALUES(?,?,?,?,?,?,?)",
                    vec![
                        e.relative
                            .parent()
                            .unwrap_or(Path::new(""))
                            .to_string_lossy()
                            .into_owned()
                            .into(),
                        prefix.into(),
                        n.into(),
                        date.to_string().into(),
                        device.into(),
                        e.relative.to_string_lossy().into_owned().into(),
                        rank.into(),
                    ],
                )?;
            }
        }
        writes.entry(&e, false)?;
    }
    writes.flush()?;
    for row in db.stream() {
        crate::run::check()?;
        let mut e = row?;
        if e.failure.is_some() || e.deleted {
            continue;
        }
        let Some(m) = e.metadata.as_mut() else {
            continue;
        };
        if !m.media
            || m.content_category.as_deref() == Some("Synthetic")
            || m.evidence[KEY]["rank"].as_u64().is_some_and(|r| r < 4)
        {
            continue;
        }
        if let Some((prefix, n)) = sequence(&e.relative) {
            let parent = e
                .relative
                .parent()
                .unwrap_or(Path::new(""))
                .to_string_lossy();
            let anchor = |lower: bool| -> Result<Option<(String, String, Value)>> {
                let sql = if lower {
                    "SELECT MAX(number) FROM date_anchors WHERE parent=? AND prefix=? AND number>=? AND number<?"
                } else {
                    "SELECT MIN(number) FROM date_anchors WHERE parent=? AND prefix=? AND number>? AND number<=?"
                };
                let number: Option<i64> = db.db.query_row(
                    sql,
                    params![
                        parent,
                        prefix,
                        if lower { n - 10 } else { n },
                        if lower { n } else { n + 10 }
                    ],
                    |r| r.get(0),
                )?;
                let Some(number) = number else {
                    return Ok(None);
                };
                let (date,device,path,rank,devices):(String,String,String,i64,i64)=db.db.query_row("SELECT date,device,path,rank,(SELECT COUNT(DISTINCT device) FROM date_anchors WHERE parent=?1 AND prefix=?2 AND number=?3) FROM date_anchors WHERE parent=?1 AND prefix=?2 AND number=?3 ORDER BY date,path LIMIT 1",params![parent,prefix,number],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
                Ok((devices == 1).then(|| {
                    (
                        date.clone(),
                        device,
                        json!({"path":path,"date":date,"rank":rank}),
                    )
                }))
            };
            if let (Some(a), Some(b)) = (anchor(true)?, anchor(false)?) {
                if a.1 == b.1 && recorded_device(m).is_none_or(|d| d == a.1) {
                    let date = parse_day(std::cmp::min(&a.0, &b.0)).unwrap();
                    select(
                        m,
                        date,
                        4,
                        json!({"anchors":[a.2,b.2],"conflict":a.0!=b.0,"rule":"earliest-neighbor-date"}),
                    );
                }
            }
        }
        writes.entry(&e, false)?;
    }
    writes.flush()?;
    for row in db.stream() {
        crate::run::check()?;
        let e = row?;
        if let Some(decision) = e.metadata.as_ref().and_then(|m| m.evidence.get(KEY)) {
            let relative = e.relative.to_string_lossy().into_owned();
            let new = serde_json::to_string(decision)?;
            let old: Option<String> = db
                .db
                .query_row(
                    "SELECT decision FROM date_selections WHERE relative=?",
                    [&relative],
                    |r| r.get(0),
                )
                .optional()?;
            if old.as_deref() != Some(&new) {
                writes.push(
                    "INSERT INTO date_selection_history VALUES(?,?,?,?)",
                    vec![
                        relative.clone().into(),
                        old.into(),
                        new.clone().into(),
                        crate::model::now().into(),
                    ],
                )?;
                writes.push("INSERT INTO date_selections VALUES(?,?) ON CONFLICT(relative) DO UPDATE SET decision=excluded.decision",vec![relative.into(),new.into()])?;
            }
        }
    }
    writes.flush()?;
    Ok(())
}

pub fn summary(db: &JobDb) -> Result<String> {
    let mut out =
        String::from("Date selection (whole report; not invocation processing counts):\n");
    let sql = r#"SELECT COALESCE(json_extract(data,'$.metadata.evidence."FamilyArchive:OrganizationDate".rank'),0), COALESCE(json_extract(data,'$.metadata.content_category'),'Unknown'), COUNT(*), COUNT(DISTINCT json_extract(data,'$.hash')) FROM entries WHERE json_extract(data,'$.metadata.media')=1 GROUP BY 1,2 ORDER BY 1,2"#;
    let totals:(i64,i64,i64,i64,i64)=db.db.query_row(r#"SELECT
        COALESCE(SUM(json_extract(data,'$.metadata.evidence."FamilyArchive:EmbeddedDateFolder"') IS NULL),0),
        COALESCE(SUM(json_extract(data,'$.metadata.date_folder') IS NULL),0),
        COALESCE(SUM(json_extract(data,'$.metadata.evidence."FamilyArchive:TimezoneReconciliation".status')='same-instant'),0),
        COALESCE(SUM(json_extract(data,'$.metadata.evidence."FamilyArchive:GPSUtcEvidence".utc') IS NOT NULL),0),
        COALESCE(SUM(json_extract(data,'$.metadata.evidence."FamilyArchive:OrganizationDate".basis.conflict')=1),0)
        FROM entries WHERE json_extract(data,'$.metadata.media')=1"#,[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    out.push_str(&format!("Media without embedded local date before fallbacks: {}\nMedia with no selected organization date: {}\nTimezone reconciliations: {}\nGPS UTC timestamps retained: {}\nSequence earliest-date conflict choices: {}\n",totals.0,totals.1,totals.2,totals.3,totals.4));
    let mut q = db.db.prepare(sql)?;
    for row in q.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })? {
        let (rank, category, count, unique) = row?;
        out.push_str(&format!("Rank {rank} / {category}: {count} files, {unique} distinct contents (within this group)\n"));
    }
    out.push_str("Ranks: 1 confirmed, 2 embedded, 3 folder, 4 sequence, 5 modification UTC; 0 unresolved. Inferred dates are organization choices, not proven capture dates.\n");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(path: &str, date: Option<&str>) -> Entry {
        Entry {
            source: path.into(),
            relative: path.into(),
            hash: Some(path.into()),
            metadata: Some(Metadata {
                media: true,
                device: Some("Camera".into()),
                date_folder: date.map(str::to_owned),
                evidence: json!({"IFD0:Model":"Camera"}),
                ..Default::default()
            }),
            filesystem: Some(crate::filemeta::FileMetadata {
                version: 1,
                mode: 0,
                uid: 0,
                gid: 0,
                modified: (1_577_836_800, 0),
                created: None,
                attributes: Default::default(),
                acl: None,
            }),
            ..Default::default()
        }
    }
    #[test]
    fn folder_dates_are_nearest_complete_valid_and_unicode_safe() {
        for (path, want) in [
            ("/2010-01-01/2014/a.jpg", "2010-01-01"),
            ("/2010-01-01/03-04-2014/a.jpg", "2014-03-04"),
            ("/é旅/2014_02_30/2014/02/28/a.jpg", "2014-02-28"),
            ("/2014-03-04_2014-03-01/a.jpg", "2014-03-01"),
        ] {
            assert_eq!(parent_date(Path::new(path)).unwrap().0.to_string(), want);
        }
        assert!(parent_date(Path::new("/2014/é旅/image-2014-01-01.jpg")).is_none());
        assert!(parent_date(Path::new("/12345-01-01/file.jpg")).is_none());
    }
    #[test]
    fn ranking_preserves_capture_and_confirmations_without_fabricating_capture() {
        let mut e = entry("/2014-01-01/a.jpg", Some("2013/12/12-31"));
        base(&mut e, None, None);
        assert_eq!(e.metadata.as_ref().unwrap().evidence[KEY]["rank"], 2);
        base(&mut e, Some("2012-12-30".into()), None);
        assert_eq!(
            e.metadata.as_ref().unwrap().date_folder.as_deref(),
            Some("2012/12/12-30")
        );
        let mut e = entry("/2014-01-01/a.jpg", None);
        base(&mut e, None, None);
        assert_eq!(e.metadata.as_ref().unwrap().evidence[KEY]["rank"], 3);
        assert!(e.metadata.as_ref().unwrap().capture_time.is_none());
        base(&mut e, Some("2012".into()), None);
        assert!(e.metadata.as_ref().unwrap().date_folder.is_none());
    }
    #[test]
    fn modification_is_utc_and_donor_does_not_hide_extraction_failure() {
        let mut e = entry("a.jpg", None);
        base(&mut e, None, None);
        assert_eq!(
            e.metadata.as_ref().unwrap().date_folder.as_deref(),
            Some("2020/01/01-01")
        );
        let mut e = entry("b.jpg", None);
        e.metadata.as_mut().unwrap().extraction_error = Some("broken helper".into());
        base(&mut e, None, Some(("2014/06/06-12".into(), "a.jpg".into())));
        let m = e.metadata.unwrap();
        assert_eq!(m.evidence[KEY]["rank"], 2);
        assert!(m.extraction_error.is_some());
    }
    fn db(entries: &[Entry]) -> (tempfile::TempDir, JobDb) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs/test.sqlite");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = crate::db::connect(&path).unwrap();
        conn.execute_batch("CREATE TABLE entries(relative TEXT PRIMARY KEY,data TEXT NOT NULL)")
            .unwrap();
        for e in entries {
            conn.execute(
                "INSERT INTO entries VALUES(?,?)",
                params![
                    e.relative.to_string_lossy(),
                    serde_json::to_string(e).unwrap()
                ],
            )
            .unwrap();
        }
        (dir, JobDb { db: conn, path })
    }
    fn get(db: &JobDb, path: &str) -> Entry {
        serde_json::from_str(
            &db.db
                .query_row("SELECT data FROM entries WHERE relative=?", [path], |r| {
                    r.get::<_, String>(0)
                })
                .unwrap(),
        )
        .unwrap()
    }
    #[test]
    fn frozen_sequence_uses_earliest_neighbor_and_is_stable_on_rerun() {
        let es = [
            entry("IMG_0001.JPG", Some("2014/06/06-15")),
            entry("IMG_0002.JPG", None),
            entry("IMG_0003.JPG", Some("2014/06/06-12")),
            entry("IMG_0004.JPG", None),
            entry("IMG_0005.JPG", None),
        ];
        let (_dir, db) = db(&es);
        apply(&db).unwrap();
        let first = get(&db, "IMG_0002.JPG");
        let m = first.metadata.unwrap();
        assert_eq!(m.date_folder.as_deref(), Some("2014/06/06-12"));
        assert_eq!(m.evidence[KEY]["rank"], 4);
        assert_eq!(m.evidence[KEY]["basis"]["conflict"], true);
        let before = get(&db, "IMG_0004.JPG").metadata.unwrap().evidence[KEY].clone();
        apply(&db).unwrap();
        assert_eq!(
            get(&db, "IMG_0004.JPG").metadata.unwrap().evidence[KEY],
            before
        );
        assert_eq!(
            get(&db, "IMG_0005.JPG").metadata.unwrap().evidence[KEY]["rank"],
            5
        );
    }
    #[test]
    fn sequence_requires_two_close_recorded_device_matches() {
        let mut right = entry("IMG_0012.JPG", None);
        right.metadata.as_mut().unwrap().evidence = json!({"IFD0:Model":"Other"});
        let (_dir, db) = db(&[
            entry("IMG_0001.JPG", None),
            entry("IMG_0002.JPG", None),
            right,
        ]);
        apply(&db).unwrap();
        assert_eq!(
            get(&db, "IMG_0002.JPG").metadata.unwrap().evidence[KEY]["rank"],
            5
        );
        assert_eq!(
            get(&db, "IMG_0001.JPG").metadata.unwrap().evidence[KEY]["rank"],
            5
        );
    }
    #[test]
    fn exact_content_reuse_does_not_share_folder_dates() {
        let mut a = entry("2014-06-12/a.jpg", None);
        a.hash = Some("same".into());
        let mut b = entry("b.jpg", None);
        b.hash = Some("same".into());
        let (_dir, db) = db(&[a, b]);
        apply(&db).unwrap();
        assert_eq!(get(&db, "b.jpg").metadata.unwrap().evidence[KEY]["rank"], 5);
    }
    #[test]
    fn catalog_correction_is_read_only_shared_and_keeps_history() {
        let mut a = entry("a.jpg", None);
        a.hash = Some("shared".into());
        let mut b = entry("b.jpg", None);
        b.hash = Some("shared".into());
        let (dir, db) = db(&[a, b]);
        apply(&db).unwrap();
        let path = dir.path().join("catalog.sqlite");
        let cat = Connection::open(&path).unwrap();
        cat.execute_batch("CREATE TABLE content_corrections(hash TEXT PRIMARY KEY,capture_date TEXT); INSERT INTO content_corrections VALUES('shared','2011-07-04');").unwrap();
        drop(cat);
        let before = std::fs::read(&path).unwrap();
        apply(&db).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        for path in ["a.jpg", "b.jpg"] {
            let e = get(&db, path);
            let m = e.metadata.unwrap();
            assert_eq!(m.evidence[KEY]["rank"], 1);
            assert_eq!(m.date_folder.as_deref(), Some("2011/07/07-04"));
        }
        let changes: i64 = db
            .db
            .query_row(
                "SELECT COUNT(*) FROM date_selection_history WHERE old_decision IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(changes, 2);
        apply(&db).unwrap();
        let changes_again: i64 = db
            .db
            .query_row(
                "SELECT COUNT(*) FROM date_selection_history WHERE old_decision IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(changes_again, changes);
    }
    #[test]
    fn sequence_gap_boundary_and_tied_device_ambiguity() {
        for (right, rank) in [(12, 4), (13, 5)] {
            let (_dir, db) = db(&[
                entry("IMG_0001.JPG", None),
                entry("IMG_0002.JPG", None),
                entry(&format!("IMG_{right:04}.JPG"), None),
            ]);
            apply(&db).unwrap();
            assert_eq!(
                get(&db, "IMG_0002.JPG").metadata.unwrap().evidence[KEY]["rank"],
                rank
            );
        }
        let mut twin = entry("IMG_0001.PNG", None);
        twin.metadata.as_mut().unwrap().evidence = json!({"IFD0:Model":"Other"});
        let (_dir, db) = db(&[
            entry("IMG_0001.JPG", None),
            twin,
            entry("IMG_0002.JPG", None),
            entry("IMG_0003.JPG", None),
        ]);
        apply(&db).unwrap();
        assert_eq!(
            get(&db, "IMG_0002.JPG").metadata.unwrap().evidence[KEY]["rank"],
            5
        );
    }
}
