use rusqlite::{params, Connection};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;
fn cli(state: &Path, args: &[&str], input: &str) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_household-media-indexer"))
        .env("GEOAPIFY_API_KEY", "")
        .arg("--state")
        .arg(state)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    c.wait_with_output().unwrap()
}
fn ok(o: Output) -> Output {
    assert!(
        o.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    o
}
fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}
struct Fixture {
    _temp: TempDir,
    state: PathBuf,
    source: PathBuf,
    archive: PathBuf,
    backup: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let t = TempDir::new().unwrap();
        let state = t.path().join("state");
        let source = t.path().join("source");
        let archive = t.path().join("archive");
        let backup = t.path().join("backup");
        for p in [&source, &archive, &backup] {
            fs::create_dir(p).unwrap();
        }
        let f = Self {
            _temp: t,
            state,
            source,
            archive,
            backup,
        };
        for p in [&f.archive, &f.backup] {
            ok(cli(&f.state, &["init", "--destination", s(p)], ""));
        }
        f
    }
    fn import(&self, readonly: bool) -> String {
        let mut args = vec![
            "import",
            "--source",
            s(&self.source),
            "--destination",
            s(&self.archive),
            "--offline",
        ];
        if readonly {
            args.push("--read-only");
        }
        let output = ok(cli(&self.state, &args, ""));
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .find_map(|l| {
                l.strip_prefix("Batch ")
                    .and_then(|s| s.split_whitespace().next())
                    .map(str::to_owned)
            })
            .unwrap()
    }
    fn job(&self, id: &str) -> Connection {
        Connection::open(self.state.join("jobs").join(format!("{id}.sqlite"))).unwrap()
    }
    fn catalog(&self) -> Connection {
        Connection::open(self.state.join("catalog.sqlite")).unwrap()
    }
    fn inventory(&self, root: &Path) -> Connection {
        Connection::open(root.join(".family-archive/inventory.sqlite")).unwrap()
    }
    fn backup(&self, id: &str) {
        let output = ok(cli(
            &self.state,
            &["backup", "--batch", id, "--destination", s(&self.backup)],
            &format!("delete {id}\n"),
        ));
        assert!(!String::from_utf8_lossy(&output.stdout).contains("Type 'delete"));
    }
}
fn count(db: &Connection, table: &str) -> i64 {
    db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}
fn entry(db: &Connection) -> Value {
    let data: String = db
        .query_row(
            "SELECT data FROM entries ORDER BY relative LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    serde_json::from_str(&data).unwrap()
}
fn save_entry(db: &Connection, v: &Value) {
    db.execute(
        "UPDATE entries SET data=? WHERE relative=?",
        params![v.to_string(), v["relative"].as_str().unwrap()],
    )
    .unwrap();
}
fn alter_job(db: &Connection, f: impl FnOnce(&mut Value)) {
    let text: String = db
        .query_row("SELECT data FROM job", [], |r| r.get(0))
        .unwrap();
    let mut j: Value = serde_json::from_str(&text).unwrap();
    f(&mut j);
    db.execute("UPDATE job SET data=?", [j.to_string()])
        .unwrap();
}

#[test]
fn full_dry_run_is_read_only_and_source_only_works() {
    let t = TempDir::new().unwrap();
    let state = t.path().join("state");
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&dest).unwrap();
    for n in 0..105 {
        fs::write(src.join(format!("{n}.txt")), format!("item {n}")).unwrap();
    }
    fs::write(src.join("camera.moff"), [0, 255, 0, 1]).unwrap();
    let r = t.path().join("report.txt");
    ok(cli(
        &state,
        &[
            "dry-run",
            "--source",
            s(&src),
            "--destination",
            s(&dest),
            "--report",
            s(&r),
        ],
        "",
    ));
    let report = fs::read_to_string(r).unwrap();
    assert!(report.contains("Files: 106"));
    assert!(report.contains("Other Files/camera.moff"));
    assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
    assert!(!state.join("catalog.sqlite").exists());
    assert_eq!(fs::read_dir(state.join("dry-runs")).unwrap().count(), 0);
    ok(cli(
        &state,
        &[
            "dry-run",
            "--source",
            s(&src),
            "--report",
            s(&t.path().join("alone.txt")),
        ],
        "",
    ));
}
#[test]
fn dry_run_reports_existing_matches_without_reusing_or_modifying_them() {
    let t = TempDir::new().unwrap();
    let state = t.path().join("state");
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    fs::create_dir(&src).unwrap();
    fs::create_dir_all(dest.join("Other Files")).unwrap();
    fs::write(src.join("a.txt"), "same").unwrap();
    fs::write(dest.join("Other Files/a.txt"), "same").unwrap();
    let r = t.path().join("report.txt");
    ok(cli(
        &state,
        &[
            "dry-run",
            "--source",
            s(&src),
            "--destination",
            s(&dest),
            "--report",
            s(&r),
        ],
        "",
    ));
    let report = fs::read_to_string(r).unwrap();
    assert!(report.contains("Existing destination content match"));
    assert!(report.contains("Planned archive data bytes: 4"));
    assert_eq!(
        fs::read_to_string(dest.join("Other Files/a.txt")).unwrap(),
        "same"
    );
    assert!(!dest.join(".family-archive").exists());
}
#[test]
fn duplicates_consolidate_within_batch_but_not_across_batches() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    fs::write(f.source.join("b.txt"), "history").unwrap();
    let first = f.import(false);
    assert_eq!(count(&f.inventory(&f.archive), "files"), 1);
    assert_eq!(count(&f.catalog(), "observations"), 2);
    ok(cli(
        &f.state,
        &["resume", "--batch", &first, "--offline"],
        "",
    ));
    assert_eq!(count(&f.inventory(&f.archive), "files"), 1);
    let second = f.import(false);
    assert_ne!(first, second);
    assert_eq!(count(&f.inventory(&f.archive), "files"), 2);
    assert_eq!(count(&f.catalog(), "content"), 1);
    assert_eq!(count(&f.catalog(), "observations"), 4);
    f.backup(&first);
    f.backup(&second);
    assert_eq!(count(&f.inventory(&f.backup), "files"), 2);
    assert!(f.source.join("a.txt").exists());
    assert!(f.source.join("b.txt").exists());
}
#[test]
fn changed_sources_and_partial_copies_are_not_trusted() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    let id = f.import(false);
    let db = f.job(&id);
    let mut e = entry(&db);
    let rel = e["destination"].as_str().unwrap().to_owned();
    let hash = e["hash"].as_str().unwrap().to_owned();
    fs::remove_file(f.archive.join(&rel)).unwrap();
    fs::write(
        f.archive.join(format!(".family-archive/{hash}.partial")),
        "partial",
    )
    .unwrap();
    e["archived"] = false.into();
    save_entry(&db, &e);
    ok(cli(&f.state, &["resume", "--batch", &id, "--offline"], ""));
    assert_eq!(fs::read_to_string(f.archive.join(&rel)).unwrap(), "history");
    fs::write(f.source.join("a.txt"), "different").unwrap();
    assert!(!cli(&f.state, &["resume", "--batch", &id, "--offline"], "")
        .status
        .success());
    assert_eq!(fs::read_to_string(f.archive.join(rel)).unwrap(), "history");
}
#[test]
fn catalog_edits_share_descriptions_but_not_ownership_and_survive_recovery() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    fs::write(f.source.join("b.txt"), "history").unwrap();
    let id = f.import(false);
    let e = entry(&f.job(&id));
    let h = e["hash"].as_str().unwrap();
    ok(cli(
        &f.state,
        &[
            "catalog-edit",
            "--hash",
            h,
            "--field",
            "description",
            "--value",
            "Our history",
        ],
        "",
    ));
    let obs: String = f
        .catalog()
        .query_row("SELECT id FROM observations ORDER BY id LIMIT 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    ok(cli(
        &f.state,
        &[
            "catalog-edit",
            "--observation",
            &obs,
            "--field",
            "owner",
            "--value",
            "Example Owner",
        ],
        "",
    ));
    let c = f.catalog();
    let owners: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM observations WHERE owner='Example Owner'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(owners, 1);
    assert_eq!(count(&c, "edits"), 2);
    f.backup(&id);
    let recovered = f._temp.path().join("recovered");
    ok(cli(
        &recovered,
        &["catalog-recover", "--source", s(&f.backup)],
        "",
    ));
    let recovered = Connection::open(recovered.join("catalog.sqlite")).unwrap();
    assert_eq!(count(&recovered, "edits"), 2);
    let evidence: i64 = recovered
        .query_row(
            "SELECT COUNT(*) FROM copies WHERE verified_at IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(evidence, 0);
}
#[test]
fn cleanup_requires_separate_volumes_and_defaults_to_keep() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    let id = f.import(false);
    f.backup(&id);
    let result = cli(
        &f.state,
        &["cleanup", "--batch", &id],
        &format!("delete {id}\n"),
    );
    assert!(!result.status.success());
    assert!(f.source.join("a.txt").exists());
}
#[test]
fn offline_backup_evidence_allows_cleanup_and_known_invalidation_blocks_it() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    let id = f.import(false);
    f.backup(&id);
    // Fixture simulates a previously verified second volume; production code has no bypass flag.
    alter_job(&f.job(&id), |j| {
        j["backup_identity"] = "volume:offline-test-volume".into();
    });
    let moved = f._temp.path().join("offline");
    fs::rename(&f.backup, &moved).unwrap();
    ok(cli(&f.state, &["cleanup", "--batch", &id], "\n"));
    assert!(f.source.join("a.txt").exists());
    ok(cli(
        &f.state,
        &["cleanup", "--batch", &id],
        &format!("delete {id}\n"),
    ));
    assert!(!f.source.join("a.txt").exists());
    assert!(entry(&f.job(&id))["deleted"].as_bool().unwrap());
    let g = Fixture::new();
    fs::write(g.source.join("a.txt"), "history").unwrap();
    let id = g.import(false);
    g.backup(&id);
    alter_job(&g.job(&id), |j| {
        j["backup_identity"] = "volume:offline-test-volume".into();
    });
    g.catalog()
        .execute(
            "UPDATE copies SET verified_at=NULL,status='invalid' WHERE kind='backup'",
            [],
        )
        .unwrap();
    fs::rename(&g.backup, g._temp.path().join("offline")).unwrap();
    assert!(!cli(
        &g.state,
        &["cleanup", "--batch", &id],
        &format!("delete {id}\n")
    )
    .status
    .success());
    assert!(g.source.join("a.txt").exists());
}
#[test]
fn unwanted_removal_is_bound_to_listed_copies_and_preserves_readonly() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    let id = f.import(true);
    f.backup(&id);
    let e = entry(&f.job(&id));
    let hash = e["hash"].as_str().unwrap();
    let rel = e["destination"].as_str().unwrap();
    let offline = f._temp.path().join("offline");
    fs::rename(&f.backup, &offline).unwrap();
    ok(cli(
        &f.state,
        &["remove", "--hash", hash],
        &format!("remove {hash}\n"),
    ));
    assert!(f.source.join("a.txt").exists());
    assert!(!f.archive.join(rel).exists());
    assert!(offline.join(rel).exists());
    // A newly discovered copy is not covered by old approval.
    fs::write(f._temp.path().join("new.txt"), "history").unwrap();
    fs::rename(&offline, &f.backup).unwrap();
    ok(cli(&f.state, &["sync-removals"], ""));
    assert!(!f.backup.join(rel).exists());
    assert!(f._temp.path().join("new.txt").exists());
    let n: i64 = f
        .catalog()
        .query_row(
            "SELECT COUNT(*) FROM removals WHERE status='protected'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}
#[test]
fn corrupt_verification_invalidates_evidence_and_can_resume() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    let id = f.import(false);
    f.backup(&id);
    let e = entry(&f.job(&id));
    let rel = e["destination"].as_str().unwrap();
    fs::write(f.backup.join(rel), "corrupted").unwrap();
    let out = cli(&f.state, &["verify", "--destination", s(&f.backup)], "");
    assert!(!out.status.success());
    let meter = String::from_utf8(out.stderr).unwrap();
    assert!(meter.contains("MiB/s I/O"));
    assert!(meter.contains("files/min"));
    assert!(meter.contains("1 failed"));
    assert!(!meter.contains('\x1b'));
    fs::write(f.backup.join(rel), "history").unwrap();
    ok(cli(
        &f.state,
        &["verify", "--destination", s(&f.backup)],
        "",
    ));
    let valid: i64 = f
        .catalog()
        .query_row(
            "SELECT COUNT(*) FROM copies WHERE kind='backup' AND verified_at IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(valid, 1);
}

#[test]
fn interrupted_cleanup_reconciles_only_previously_authorized_deletions() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    let id = f.import(false);
    f.backup(&id);
    alter_job(&f.job(&id), |j| {
        j["backup_identity"] = "volume:offline-test-volume".into();
    });
    fs::rename(&f.backup, f._temp.path().join("offline")).unwrap();
    let mut e = entry(&f.job(&id));
    e["cleanup_approved"] = true.into();
    e["deletion_started"] = true.into();
    save_entry(&f.job(&id), &e);
    fs::remove_file(f.source.join("a.txt")).unwrap();
    ok(cli(&f.state, &["cleanup", "--batch", &id], ""));
    assert_eq!(entry(&f.job(&id))["deleted"], true);
}
#[test]
fn dry_run_resumes_after_error_and_replans_changed_destination() {
    let t = TempDir::new().unwrap();
    let state = t.path().join("state");
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(src.join("a.txt"), "history").unwrap();
    std::os::unix::fs::symlink(src.join("a.txt"), src.join("link")).unwrap();
    let r = t.path().join("report.txt");
    assert!(!cli(
        &state,
        &[
            "dry-run",
            "--source",
            s(&src),
            "--destination",
            s(&dest),
            "--report",
            s(&r)
        ],
        ""
    )
    .status
    .success());
    let jp = fs::read_dir(state.join("dry-runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let id = jp.file_stem().unwrap().to_str().unwrap().to_owned();
    fs::remove_file(src.join("link")).unwrap();
    fs::create_dir(dest.join("Other Files")).unwrap();
    fs::write(dest.join("Other Files/a.txt"), "different").unwrap();
    ok(cli(&state, &["resume", "--batch", &id], ""));
    let report = fs::read_to_string(r).unwrap();
    assert!(!report.contains("-> Other Files/a.txt\n"));
    assert_eq!(
        fs::read_to_string(dest.join("Other Files/a.txt")).unwrap(),
        "different"
    );
    assert!(!jp.exists());
    assert!(!state.join("catalog.sqlite").exists());
}
#[test]
fn invalid_state_location_does_not_write_into_source() {
    let t = TempDir::new().unwrap();
    let src = t.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("a.txt"), "history").unwrap();
    let state = src.join("state");
    assert!(!cli(&state, &["dry-run", "--source", s(&src)], "")
        .status
        .success());
    assert!(!state.exists());
}
#[test]
fn metadata_retry_uses_nearby_cache_without_touching_media_or_exact_coordinates() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    let id = f.import(false);
    let h = entry(&f.job(&id))["hash"].as_str().unwrap().to_string();
    let cat = f.catalog();
    cat.execute("UPDATE content SET latitude=48.85837,longitude=2.294481,location_status='pending' WHERE hash=?",[&h]).unwrap();
    cat.execute("INSERT INTO locations(latitude,longitude,label,provider,attribution,looked_up_at) VALUES(48.8584,2.2945,'Paris, France','Geoapify','Geoapify / OpenStreetMap','test')",[]).unwrap();
    ok(cli(&f.state, &["retry-locations", "--offline"], ""));
    let values: (f64, f64, String, String) = cat
        .query_row(
            "SELECT latitude,longitude,place_label,location_status FROM content WHERE hash=?",
            [h],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        values,
        (
            48.85837,
            2.294481,
            "Paris, France".into(),
            "complete".into()
        )
    );
    assert_eq!(
        fs::read_to_string(f.source.join("a.txt")).unwrap(),
        "history"
    );
    assert_eq!(count(&f.inventory(&f.archive), "files"), 1);
}
#[test]
fn recovery_does_not_execute_pending_removals() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    let id = f.import(true);
    f.backup(&id);
    let e = entry(&f.job(&id));
    let h = e["hash"].as_str().unwrap();
    let rel = e["destination"].as_str().unwrap();
    let offline = f._temp.path().join("offline");
    fs::rename(&f.backup, &offline).unwrap();
    ok(cli(
        &f.state,
        &["remove", "--hash", h],
        &format!("remove {h}\n"),
    ));
    ok(cli(
        &f.state,
        &["catalog-snapshot", "--destination", s(&f.archive)],
        "",
    ));
    let recovered = f._temp.path().join("recovered");
    ok(cli(
        &recovered,
        &["catalog-recover", "--source", s(&f.archive)],
        "",
    ));
    fs::rename(&offline, &f.backup).unwrap();
    ok(cli(&recovered, &["sync-removals"], ""));
    assert!(f.backup.join(rel).exists());
    let cat = Connection::open(recovered.join("catalog.sqlite")).unwrap();
    let pending: i64 = cat
        .query_row(
            "SELECT COUNT(*) FROM removals WHERE status='needs-confirmation'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending, 1);
}

#[test]
fn case_insensitive_planning_preserves_colliding_filenames() {
    let f = Fixture::new();
    fs::create_dir(f.source.join("one")).unwrap();
    fs::create_dir(f.source.join("two")).unwrap();
    // Unrecognized JPEG bytes still enter Needs Date Review, exercising a shared
    // device/date folder without requiring a large binary fixture.
    fs::write(f.source.join("one/IMAGE.jpg"), "first opaque image").unwrap();
    fs::write(f.source.join("two/image.jpg"), "second opaque image").unwrap();
    let id = f.import(false);
    assert_eq!(count(&f.inventory(&f.archive), "files"), 2);
    let q = f.inventory(&f.archive);
    let paths: Vec<String> = q
        .prepare("SELECT path FROM files")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(paths.iter().any(|p| p.ends_with("IMAGE.jpg")));
    assert!(paths.iter().any(|p| p.ends_with("image.jpg")));
    ok(cli(
        &f.state,
        &["verify", "--destination", s(&f.archive)],
        "",
    ));
    ok(cli(&f.state, &["resume", "--batch", &id, "--offline"], ""));
}

#[test]
fn legacy_migration_preserves_files_and_discards_cleanup_authorization() {
    use sha2::{Digest, Sha256};
    let t = TempDir::new().unwrap();
    let state = t.path().join("state");
    let source = t.path().join("source");
    let archive = t.path().join("archive");
    for p in [&state, &source, &archive] {
        fs::create_dir(p).unwrap();
    }
    fs::create_dir(archive.join(".family-archive")).unwrap();
    fs::create_dir(archive.join("Other Files")).unwrap();
    fs::write(source.join("a.txt"), "history").unwrap();
    fs::write(archive.join("Other Files/a.txt"), "history").unwrap();
    let hash = format!("{:x}", Sha256::digest(b"history"));
    let id = uuid::Uuid::new_v4().to_string();
    let archive_id = uuid::Uuid::new_v4().to_string();
    fs::write(
        archive.join(".family-archive/inventory.json"),
        serde_json::json!({"id":archive_id,"files":{"Other Files/a.txt":hash},"removals":{}})
            .to_string(),
    )
    .unwrap();
    let old = serde_json::json!({"id":id,"source":source,"archive":archive,"archive_id":archive_id,"label":"Family","preview":false,"read_only":false,"scan_failures":[],"authorized":true,
        "entries":[{"source":source.join("a.txt"),"relative":"a.txt","size":7,"hash":hash,"destination":"Other Files/a.txt","archived":true,"backed_up":true,"deleted":false,"deletion_started":true,"failure":null}]});
    fs::write(state.join(format!("{id}.json")), old.to_string()).unwrap();
    ok(cli(&state, &["migrate-legacy", "--batch", &id], ""));
    assert!(state.join(format!("{id}.json")).exists());
    assert!(archive.join(".family-archive/inventory.json").exists());
    let db = Connection::open(state.join("jobs").join(format!("{id}.sqlite"))).unwrap();
    let e = entry(&db);
    assert_eq!(e["cleanup_approved"], false);
    assert_eq!(e["backup_verified"], Value::Null);
    assert_eq!(e["deletion_started"], false);
    ok(cli(&state, &["resume", "--batch", &id, "--offline"], ""));
    assert_eq!(fs::read_to_string(source.join("a.txt")).unwrap(), "history");
}
#[test]
fn later_import_after_removal_is_not_covered_by_old_approval() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    let id = f.import(true);
    f.backup(&id);
    let original = entry(&f.job(&id));
    let hash = original["hash"].as_str().unwrap();
    ok(cli(
        &f.state,
        &["remove", "--hash", hash],
        &format!("remove {hash}\n"),
    ));
    let later = f.import(true);
    let new = entry(&f.job(&later));
    assert_ne!(original["destination"], new["destination"]);
    f.backup(&later);
    ok(cli(&f.state, &["sync-removals"], ""));
    assert!(f
        .archive
        .join(new["destination"].as_str().unwrap())
        .exists());
    assert!(f.backup.join(new["destination"].as_str().unwrap()).exists());
}

#[test]
fn html_report_escapes_paths_and_includes_final_timing() {
    let t = TempDir::new().unwrap();
    let source = t.path().join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("<img onerror=alert(1)>.txt"), "content").unwrap();
    let state = t.path().join("state");
    let output = ok(cli(
        &state,
        &[
            "dry-run",
            "--source",
            s(&source),
            "--performance",
            "maximize",
            "--metadata-workers",
            "1",
        ],
        "",
    ));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Elapsed:"));
    let report = fs::read_dir(state.join("reports"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let text = fs::read_to_string(report).unwrap();
    assert!(text.starts_with("<!doctype html>"));
    assert!(text.contains("&lt;img"));
    assert!(!text.contains("<img onerror"));
    assert!(text.contains("Run: completed"));
    assert!(text.contains("UTC-"));
    assert!(!state.join("catalog.sqlite").exists());
    assert_eq!(fs::read_dir(state.join("dry-runs")).unwrap().count(), 0);
}
#[test]
fn metadata_companions_keep_duplicate_provenance_and_block_corrupt_cleanup() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "same").unwrap();
    fs::write(f.source.join("b.txt"), "same").unwrap();
    xattr::set(f.source.join("a.txt"), "user.familyarchive", b"one").unwrap();
    xattr::set(f.source.join("b.txt"), "user.familyarchive", b"two").unwrap();
    let batch = f.import(false);
    f.backup(&batch);
    assert_eq!(count(&f.inventory(&f.archive), "files"), 1);
    assert_eq!(
        fs::read_dir(f.archive.join(".family-archive/metadata"))
            .unwrap()
            .count(),
        2
    );
    assert_eq!(
        fs::read_dir(f.backup.join(".family-archive/metadata"))
            .unwrap()
            .count(),
        2
    );
    let path = fs::read_dir(f.archive.join(".family-archive/metadata"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(path, "corrupt").unwrap();
    alter_job(&f.job(&batch), |j| {
        j["backup_identity"] = "volume:offline-test-volume".into()
    });
    fs::rename(&f.backup, f._temp.path().join("offline")).unwrap();
    assert!(!cli(
        &f.state,
        &["cleanup", "--batch", &batch],
        &format!("delete {batch}\n")
    )
    .status
    .success());
    assert!(f.source.join("a.txt").exists());
    assert!(f.source.join("b.txt").exists());
}
#[test]
fn recovery_falls_back_from_corrupt_newest_generation_and_redacts_secrets() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    f.import(false);
    f.catalog()
        .execute(
            "INSERT INTO settings VALUES('geoapify_api_key','must-not-export')",
            [],
        )
        .unwrap();
    for _ in 0..2 {
        ok(cli(
            &f.state,
            &["catalog-snapshot", "--destination", s(&f.archive)],
            "",
        ));
    }
    let dir = f.archive.join(".family-archive/snapshots");
    let mut manifests: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| {
            p.extension().is_some_and(|x| x == "json")
                && !p.to_string_lossy().ends_with(".artifact.json")
        })
        .collect();
    manifests.sort();
    assert!(
        manifests.len() >= 3,
        "V017 must retain protected recovery generations"
    );
    let mut files = Vec::new();
    for manifest in manifests {
        let m: Value = serde_json::from_slice(&fs::read(manifest).unwrap()).unwrap();
        let p = dir.join(m["file"].as_str().unwrap());
        let scratch = tempfile::NamedTempFile::new().unwrap();
        let decoded = if m.get("encoding").is_some() {
            let o = Command::new("zstd")
                .args(["-q", "-d", "-c"])
                .arg(&p)
                .output()
                .unwrap();
            assert!(o.status.success());
            fs::write(scratch.path(), o.stdout).unwrap();
            scratch.path()
        } else {
            p.as_path()
        };
        let db = Connection::open(decoded).unwrap();
        let n: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM settings WHERE value='must-not-export'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0);
        files.push(p);
    }
    fs::write(files.last().unwrap(), "corrupt").unwrap();
    let fresh = f._temp.path().join("recovered");
    ok(cli(
        &fresh,
        &["catalog-recover", "--source", s(&f.archive)],
        "",
    ));
    assert!(fresh.join("catalog.sqlite").exists());
}
#[test]
fn unclean_invocation_has_unknown_stop_and_new_resume_timing() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    let id = f.import(false);
    let db = f.job(&id);
    let record = serde_json::json!({"id":"interrupted-test","started":"2026-10-01T20:00:00-07:00","stopped":null,"elapsed_seconds":null,"status":"running","last_activity":"2026-10-01T20:01:00-07:00"});
    db.execute(
        "INSERT INTO invocations VALUES('interrupted-test',?)",
        [record.to_string()],
    )
    .unwrap();
    let output = ok(cli(&f.state, &["resume", "--batch", &id, "--offline"], ""));
    assert!(String::from_utf8_lossy(&output.stderr).contains("exact stop time unknown"));
    let json: String = db
        .query_row(
            "SELECT data FROM invocations WHERE id='interrupted-test'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let r: Value = serde_json::from_str(&json).unwrap();
    assert!(r["stopped"].is_null());
    assert_eq!(r["status"], "uncleanly interrupted");
}
#[test]
fn restoration_drill_records_automated_checks_without_claiming_visual_confirmation() {
    let f = Fixture::new();
    fs::write(f.source.join("a.txt"), "history").unwrap();
    let id = f.import(false);
    f.backup(&id);
    let workspace = f._temp.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    ok(cli(
        &f.state,
        &[
            "restoration-drill",
            "--destination",
            s(&f.backup),
            "--workspace",
            s(&workspace),
        ],
        "\n",
    ));
    let details: String = f
        .catalog()
        .query_row(
            "SELECT details FROM maintenance WHERE kind='restoration'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let v: Value = serde_json::from_str(&details).unwrap();
    assert_eq!(v["catalog_recovery"], true);
    assert_eq!(v["visual_confirmed"], false);
    assert_eq!(fs::read_dir(workspace).unwrap().count(), 0);
}
#[test]
fn serial_and_maximize_plan_identical_content_paths() {
    let t = TempDir::new().unwrap();
    let source = t.path().join("source");
    fs::create_dir(&source).unwrap();
    for n in 0..12 {
        fs::write(source.join(format!("{n}.txt")), format!("data {}", n % 3)).unwrap();
    }
    let mut plans = vec![];
    for (i, mode) in ["balanced", "maximize"].iter().enumerate() {
        let state = t.path().join(format!("state{i}"));
        let report = t.path().join(format!("report{i}.html"));
        ok(cli(
            &state,
            &[
                "dry-run",
                "--source",
                s(&source),
                "--report",
                s(&report),
                "--performance",
                mode,
                "--metadata-workers",
                if i == 0 { "1" } else { "4" },
            ],
            "",
        ));
        let html = fs::read_to_string(report).unwrap();
        let entries: Vec<Value> = html
            .split("class=\"entry\">")
            .skip(1)
            .map(|s| serde_json::from_str(s.split("</script>").next().unwrap()).unwrap())
            .collect();
        plans.push(
            entries
                .into_iter()
                .map(|v| {
                    (
                        v["relative"].clone(),
                        v["destination"].clone(),
                        v["hash"].clone(),
                        v["duplicate_of"].clone(),
                    )
                })
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(plans[0], plans[1]);
}

#[test]
fn v7_source_health_is_separate_cached_and_resumable() {
    let t = TempDir::new().unwrap();
    let source = t.path().join("source");
    let state = t.path().join("state");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("good.json"), r#"{"family":"été"}"#).unwrap();
    fs::write(source.join("broken.json"), "{broken").unwrap();
    fs::write(source.join("unknown.xyz"), "unknown").unwrap();
    let report = t.path().join("health.html");
    ok(cli(
        &state,
        &[
            "health-check",
            "--source",
            s(&source),
            "--report",
            s(&report),
        ],
        "",
    ));
    assert!(!state.join("catalog.sqlite").exists());
    let cache = Connection::open(state.join("health-cache.sqlite")).unwrap();
    for status in ["passed", "suspected-damage", "unsupported"] {
        let count: i64 = cache
            .query_row(
                "SELECT COUNT(*) FROM health_results WHERE status=?",
                [status],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            count,
            1,
            "{status}: {}",
            fs::read_to_string(&report).unwrap()
        );
    }
    let before: String = cache
        .query_row(
            "SELECT checked_at FROM health_results WHERE status='passed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let run = fs::read_dir(state.join("health-runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let id = run.file_stem().unwrap().to_str().unwrap();
    ok(cli(&state, &["health-check", "--resume", id], ""));
    let after: String = cache
        .query_row(
            "SELECT checked_at FROM health_results WHERE status='passed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(before, after);
    assert_eq!(
        fs::read_to_string(source.join("broken.json")).unwrap(),
        "{broken"
    );
    assert!(fs::read_to_string(&report).unwrap().contains("Elapsed:"));
}

#[test]
fn v7_portable_export_roundtrips_unicode_and_keeps_provenance() {
    let f = Fixture::new();
    fs::write(f.source.join("one.txt"), "same bytes").unwrap();
    fs::write(f.source.join("two.txt"), "same bytes").unwrap();
    let id = f.import(true);
    let e = entry(&f.job(&id));
    let hash = e["hash"].as_str().unwrap();
    for (field, value) in [
        ("description", "été <family> & friends"),
        ("tags", r#"["été","family & friends"]"#),
        ("capture_date", "2004-07"),
    ] {
        ok(cli(
            &f.state,
            &[
                "catalog-edit",
                "--hash",
                hash,
                "--field",
                field,
                "--value",
                value,
            ],
            "",
        ));
    }
    f.catalog()
        .execute(
            "INSERT OR REPLACE INTO settings VALUES('api_key','NEVER_EXPORT_ME')",
            [],
        )
        .unwrap();
    let destination = f._temp.path().join("export");
    ok(cli(
        &f.state,
        &[
            "metadata-export",
            "--batch",
            &id,
            "--destination",
            s(&destination),
        ],
        "",
    ));
    let record = fs::read_to_string(destination.join(format!("{hash}.json"))).unwrap();
    let data: Value = serde_json::from_str(&record).unwrap();
    assert_eq!(data["observations"].as_array().unwrap().len(), 2);
    assert_eq!(data["filesystem_metadata"].as_array().unwrap().len(), 2);
    assert_eq!(data["corrections"][0]["capture_date"], "2004-07");
    assert!(!record.contains("NEVER_EXPORT_ME"));
    let xmp = destination.join(format!("{hash}.xmp"));
    let parsed = Command::new("exiftool")
        .args(["-j", "-Description", "-Subject"])
        .arg(&xmp)
        .output()
        .unwrap();
    assert!(parsed.status.success());
    let parsed: Value = serde_json::from_slice(&parsed.stdout).unwrap();
    assert_eq!(parsed[0]["Description"], "été <family> & friends");
    assert_eq!(parsed[0]["Subject"].as_array().unwrap().len(), 2);
    assert!(!fs::read_to_string(&xmp)
        .unwrap()
        .contains("DateTimeOriginal"));
    assert!(destination.join("manifest.json").exists());
    assert!(destination.join("metadata.schema.json").exists());
    assert!(!cli(
        &f.state,
        &[
            "metadata-export",
            "--hash",
            hash,
            "--destination",
            s(&destination)
        ],
        ""
    )
    .status
    .success());
    assert_eq!(
        fs::read_to_string(f.source.join("one.txt")).unwrap(),
        "same bytes"
    );
}

#[test]
fn v7_health_detected_checksum_mismatch_invalidates_copy() {
    let f = Fixture::new();
    fs::write(f.source.join("good.json"), "{}").unwrap();
    let id = f.import(true);
    let e = entry(&f.job(&id));
    let dest = e["destination"].as_str().unwrap();
    fs::write(f.archive.join(dest), "changed").unwrap();
    assert!(!cli(&f.state, &["health-check", "--batch", &id], "")
        .status
        .success());
    let status: String = f
        .catalog()
        .query_row("SELECT status FROM copies WHERE kind='archive'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(status, "invalid");
}

#[test]
fn v7_health_image_decode_and_video_quick_full_are_distinct() {
    let t = TempDir::new().unwrap();
    let source = t.path().join("source");
    let state = t.path().join("state");
    fs::create_dir(&source).unwrap();
    let image = source.join("valid.png");
    let video = source.join("valid.mp4");
    for (target, tail) in [
        (&image, vec!["-frames:v", "1"]),
        (&video, vec!["-t", "0.2", "-c:v", "mpeg4"]),
    ] {
        let result = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=16x16:r=5",
            ])
            .args(tail)
            .arg(target)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let original = fs::read(&image).unwrap();
    fs::write(
        source.join("truncated.png"),
        &original[..original.len() / 2],
    )
    .unwrap();
    ok(cli(&state, &["health-check", "--source", s(&source)], ""));
    ok(cli(
        &state,
        &["health-check", "--source", s(&source), "--depth", "full"],
        "",
    ));
    let cache = Connection::open(state.join("health-cache.sqlite")).unwrap();
    let good: i64 = cache
        .query_row(
            "SELECT COUNT(*) FROM health_results WHERE status='passed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(good, 3);
    let damaged: i64 = cache
        .query_row(
            "SELECT COUNT(*) FROM health_results WHERE status='suspected-damage'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(damaged, 1);
    let depths: i64 = cache
        .query_row(
            "SELECT COUNT(DISTINCT depth) FROM health_results WHERE status='passed'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(depths, 2);
    assert_eq!(fs::read(image).unwrap(), original);
}

#[test]
fn v7_suspected_damage_needs_extra_acknowledgment_before_cleanup() {
    let f = Fixture::new();
    fs::write(f.source.join("broken.json"), "{broken").unwrap();
    let id = f.import(false);
    f.backup(&id);
    ok(cli(&f.state, &["health-check", "--batch", &id], ""));
    alter_job(&f.job(&id), |j| {
        j["backup_identity"] = "volume:offline-test-volume".into()
    });
    fs::rename(&f.backup, f._temp.path().join("offline")).unwrap();
    let result = ok(cli(
        &f.state,
        &["cleanup", "--batch", &id],
        &format!("delete {id}\n"),
    ));
    assert!(String::from_utf8_lossy(&result.stdout).contains("KNOWN HEALTH WARNING"));
    assert!(f.source.join("broken.json").exists());
    assert_eq!(count(&f.catalog(), "health_acknowledgments"), 0);
    ok(cli(
        &f.state,
        &["cleanup", "--batch", &id],
        &format!("acknowledge damage {id}\ndelete {id}\n"),
    ));
    assert!(!f.source.join("broken.json").exists());
    assert_eq!(count(&f.catalog(), "health_acknowledgments"), 1);
}

#[test]
fn v7_group_removal_never_silently_expands_to_partners() {
    let f = Fixture::new();
    fs::write(f.source.join("one.txt"), "one").unwrap();
    fs::write(f.source.join("two.txt"), "two").unwrap();
    let id = f.import(false);
    let cat = f.catalog();
    cat.execute("INSERT INTO asset_groups VALUES('group',?,'sidecar','complete','user-corrected','synthetic test')",[&id]).unwrap();
    cat.execute("INSERT INTO asset_members SELECT 'group',id,hash,substr(id,length(batch)+2),'related' FROM observations WHERE batch=?",[&id]).unwrap();
    let hash: String = cat
        .query_row(
            "SELECT hash FROM observations WHERE id=?",
            [format!("{id}:one.txt")],
            |r| r.get(0),
        )
        .unwrap();
    ok(cli(
        &f.state,
        &["remove", "--hash", &hash],
        &format!("\nremove {hash}\n"),
    ));
    assert_eq!(count(&cat, "removals"), 0);
    assert!(f.source.join("one.txt").exists());
    ok(cli(
        &f.state,
        &["remove", "--hash", &hash],
        &format!("selected\nremove {hash}\n"),
    ));
    assert!(!f.source.join("one.txt").exists());
    assert!(f.source.join("two.txt").exists());
    let expanded: i64 = cat
        .query_row("SELECT COUNT(*) FROM removals WHERE hash<>?", [hash], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(expanded, 0);
}

#[test]
fn v7_broken_validator_is_inconclusive_not_damage() {
    use std::os::unix::fs::PermissionsExt;
    let t = TempDir::new().unwrap();
    let source = t.path().join("source");
    let state = t.path().join("state");
    let bin = t.path().join("bin");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&bin).unwrap();
    fs::write(source.join("photo.png"), "synthetic input").unwrap();
    let checker = bin.join("ffmpeg");
    fs::write(
        &checker,
        "#!/bin/sh\nprintf 'dyld[123]: Library not loaded: missing.dylib\\n' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&checker, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_household-media-indexer"))
        .arg("--state")
        .arg(&state)
        .args(["health-check", "--source"])
        .arg(&source)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    ok(output);
    let cache = Connection::open(state.join("health-cache.sqlite")).unwrap();
    let status: String = cache
        .query_row("SELECT status FROM health_results", [], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "inconclusive");
}

#[test]
fn v8_skip_policy_reports_sizes_and_preserves_non_cache_metadata() {
    let f = Fixture::new();
    let skipped = [
        ("Thumbs.db", "123"),
        (".picasa.ini", "12345"),
        ("nested/.DS_Store", "1234"),
        (".cache/thumbnails/normal/cache.png", "12"),
    ];
    let kept = [
        "photo.txt",
        "photo.xmp",
        "._photo.jpg",
        "settings.ini",
        "photos.db",
        ".Trash/picture.txt",
    ];
    for (name, data) in skipped {
        let p = f.source.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }
    for name in kept {
        let p = f.source.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, format!("content for {name}")).unwrap();
    }
    let report = f._temp.path().join("skip.html");
    ok(cli(
        &f.state,
        &["dry-run", "--source", s(&f.source), "--report", s(&report)],
        "",
    ));
    let text = fs::read_to_string(report).unwrap();
    assert!(text.contains("Discovered regular files: 10"));
    assert!(text.contains("Included files: 6"));
    assert!(text.contains("Skipped files: 4"));
    assert!(text.contains("Skipped total size: 14 bytes"));
    assert!(text.contains("may contain edits"));
    assert!(!f.state.join("catalog.sqlite").exists());
    let id = f.import(true);
    assert_eq!(count(&f.job(&id), "skipped_files"), 4);
    assert_eq!(count(&f.job(&id), "entries"), 6);
    assert_eq!(count(&f.catalog(), "observations"), 6);
    assert_eq!(count(&f.inventory(&f.archive), "files"), 6);
    f.backup(&id);
    assert_eq!(count(&f.inventory(&f.backup), "files"), 6);
    ok(cli(&f.state, &["resume", "--batch", &id, "--offline"], ""));
    assert_eq!(count(&f.job(&id), "skipped_files"), 4);
    for (name, data) in skipped {
        assert_eq!(fs::read_to_string(f.source.join(name)).unwrap(), data);
    }
}

#[test]
fn v8_all_skipped_input_produces_complete_report() {
    let t = TempDir::new().unwrap();
    let source = t.path().join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("Thumbs.db"), "cache").unwrap();
    let state = t.path().join("state");
    let report = t.path().join("report.txt");
    ok(cli(
        &state,
        &["dry-run", "--source", s(&source), "--report", s(&report)],
        "",
    ));
    let text = fs::read_to_string(report).unwrap();
    assert!(text.contains("Included files: 0"));
    assert!(text.contains("Skipped files: 1"));
    assert!(text.contains("Skipped total size: 5 bytes"));
    assert!(text.contains("Failures: 0"));
    assert!(source.join("Thumbs.db").exists());
}

#[test]
fn v8_exiftool_failure_keeps_hash_and_allows_verified_preservation() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let bin = f._temp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let tool = bin.join("exiftool");
    fs::write(&tool, r#"#!/bin/sh
while IFS= read -r line; do
 case "$line" in
 -execute*)
 id=${line#-execute}
 printf '%s\n' '[{"ExifTool:ExifToolVersion":"synthetic-test","ExifTool:Error":"File format error"}]'
 printf 'archive-status-%s:1\n' "$id" >&2
 printf '{ready%s}\n' "$id"
 ;;
 esac
done
"#).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        f.source.join("broken.mp4"),
        "readable bytes even if not playable",
    )
    .unwrap();
    let custom_cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_household-media-indexer"))
            .arg("--state")
            .arg(&f.state)
            .args(args)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .output()
            .unwrap()
    };
    let report = f._temp.path().join("metadata.txt");
    ok(custom_cli(&[
        "dry-run",
        "--source",
        s(&f.source),
        "--report",
        s(&report),
    ]));
    let text = fs::read_to_string(&report).unwrap();
    assert!(text.contains("Metadata extraction warnings: 1"));
    assert!(text.contains("Failures: 0"));
    assert!(text.contains("Rank 5 /")); // Readable media still receives the UTC modification fallback.
    assert!(!text.contains("SHA-256: (unreadable)"));
    let output = ok(custom_cli(&[
        "import",
        "--source",
        s(&f.source),
        "--destination",
        s(&f.archive),
        "--offline",
    ]));
    let text = String::from_utf8(output.stdout).unwrap();
    let id = text
        .lines()
        .find_map(|l| {
            l.strip_prefix("Batch ")
                .and_then(|s| s.split_whitespace().next())
        })
        .unwrap();
    let e = entry(&f.job(id));
    assert!(e["archived"].as_bool().unwrap());
    assert_eq!(e["metadata"]["extraction_error"], "File format error");
    assert_eq!(
        fs::read(f.archive.join(e["destination"].as_str().unwrap())).unwrap(),
        fs::read(f.source.join("broken.mp4")).unwrap()
    );
    f.backup(id);
    assert_eq!(count(&f.inventory(&f.backup), "files"), 1);
    alter_job(&f.job(id), |j| {
        j["backup_identity"] = "volume:offline-test-volume".into()
    });
    fs::rename(&f.backup, f._temp.path().join("offline")).unwrap();
    ok(cli(
        &f.state,
        &["cleanup", "--batch", id],
        &format!("delete {id}\n"),
    ));
    assert!(f.source.join("broken.mp4").exists());
    ok(cli(
        &f.state,
        &["cleanup", "--batch", id],
        &format!("acknowledge damage {id}\ndelete {id}\n"),
    ));
    assert!(!f.source.join("broken.mp4").exists());
}

#[test]
fn v8_pre_policy_resume_keeps_original_inclusion_rules() {
    let f = Fixture::new();
    fs::write(f.source.join("photo.txt"), "original").unwrap();
    let id = f.import(true);
    alter_job(&f.job(&id), |j| {
        j["version"] = 7.into();
        j["scanned"] = false.into();
        j.as_object_mut().unwrap().remove("skip_policy");
    });
    fs::write(f.source.join("Thumbs.db"), "old-policy input").unwrap();
    ok(cli(&f.state, &["resume", "--batch", &id, "--offline"], ""));
    assert_eq!(count(&f.job(&id), "entries"), 2);
    assert_eq!(count(&f.job(&id), "skipped_files"), 0);
    assert_eq!(count(&f.inventory(&f.archive), "files"), 2);
}

#[test]
fn v10_invocation_counts_types_storage_and_resume_reuse() {
    let f = Fixture::new();
    fs::write(f.source.join("disguised.jpg"), "plain text\n").unwrap();
    fs::write(f.source.join("paper.bin"), b"%PDF-1.4\n").unwrap();
    fs::write(f.source.join("Thumbs.db"), b"cache").unwrap();
    let out = ok(cli(
        &f.state,
        &["dry-run", "--source", s(&f.source), "--offline"],
        "",
    ));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Files processed: 2"), "{text}");
    assert!(text.contains("Text: 1 files, 11 bytes"), "{text}");
    assert!(text.contains("Document: 1 files, 9 bytes"), "{text}");
    assert!(text.contains("Skipped files: 1 (5 bytes)"), "{text}");
    let report = fs::read_dir(f.state.join("reports"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved = fs::read_to_string(&report).unwrap();
    assert!(saved.contains("created and removed"));
    let report_size = fs::metadata(&report).unwrap().len();
    assert!(
        saved.contains(&format!(
            "State/reports/{}: 0 -&gt; {report_size}",
            report.file_name().unwrap().to_str().unwrap()
        )),
        "{saved}"
    );
    let total: u64 = walkdir::WalkDir::new(&f.state)
        .into_iter()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.metadata().unwrap().len())
        .sum();
    let line = text.lines().find(|l| l.starts_with("State: ")).unwrap();
    assert!(
        line.contains(&format!("-> {total} (")),
        "{line} actual={total}"
    );
    let id = f.import(false);
    let out = ok(cli(&f.state, &["resume", "--batch", &id, "--offline"], ""));
    assert!(String::from_utf8(out.stdout)
        .unwrap()
        .contains("Files processed: 0"));
}

fn v10_fake_helper(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("helpers");
    fs::create_dir(&bin).unwrap();
    let tool = bin.join("exiftool");
    fs::write(
        &tool,
        r#"#!/usr/bin/python3
import sys,os,time,json
log=os.environ['HELPER_LOG']
name=''
for line in sys.stdin:
 line=line.rstrip('\n')
 if line.startswith('/'):
  name=os.path.basename(line)
 if line.startswith('-execute'):
  ident=line[len('-execute'):]
  with open(log,'a') as f: f.write('start '+name+' '+str(os.getpid())+'\n')
  time.sleep(30 if os.environ.get('SLOW_ALL') else (1.5 if name=='00.txt' else .01))
  print(json.dumps([{'File:MIMEType':'text/plain','SourceFile':name}]),flush=True)
  print('archive-status-'+ident+':0',file=sys.stderr,flush=True)
  print('{ready'+ident+'}',flush=True)
  with open(log,'a') as f: f.write('end '+name+' '+str(os.getpid())+'\n')
"#,
    )
    .unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}
#[test]
fn v10_continuous_workers_refill_before_slowest_file_finishes() {
    let pressure_limited = || {
        cfg!(target_os = "macos")
            && Command::new("/usr/sbin/sysctl")
                .args(["-n", "kern.memorystatus_vm_pressure_level"])
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| s.trim().parse::<u32>().ok())
                .is_some_and(|n| n > 1)
    };
    let pressure_before = pressure_limited();

    if std::thread::available_parallelism().unwrap().get() < 2 {
        return;
    }
    let f = Fixture::new();
    let bin = v10_fake_helper(f._temp.path());
    let log = f._temp.path().join("helper.log");
    for n in 0..12 {
        fs::write(
            f.source.join(format!("{n:02}.txt")),
            format!("sample {n}\n"),
        )
        .unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_household-media-indexer"))
        .args([
            "--state",
            s(&f.state),
            "--performance",
            "maximize",
            "--metadata-workers",
            "4",
            "dry-run",
            "--source",
            s(&f.source),
            "--offline",
        ])
        .env("HELPER_LOG", &log)
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .output()
        .unwrap();
    ok(out);
    let log = fs::read_to_string(log).unwrap();
    let lines: Vec<_> = log.lines().collect();
    let later = lines
        .iter()
        .position(|l| l.starts_with("start 04.txt "))
        .unwrap();
    let first_end = lines
        .iter()
        .position(|l| l.starts_with("end 00.txt "))
        .unwrap();
    if pressure_before && pressure_limited() {
        eprintln!(
            "Memory pressure active: verifying serialized backoff instead of multi-worker refill"
        );
        assert!(first_end < later, "{log}");
    } else if !pressure_limited() {
        assert!(later < first_end, "{log}");
    }
    let pids: std::collections::BTreeSet<_> = lines
        .iter()
        .filter(|l| l.starts_with("start "))
        .map(|l| l.split_whitespace().last().unwrap())
        .collect();
    assert!(pids.len() <= 4, "helpers not reused: {log}");
}
#[test]
fn v10_cancellation_stops_helpers_and_keeps_resume_state() {
    let f = Fixture::new();
    let bin = v10_fake_helper(f._temp.path());
    let log = f._temp.path().join("helper.log");
    fs::write(f.source.join("slow.txt"), "sample\n").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_household-media-indexer"))
        .args([
            "--state",
            s(&f.state),
            "dry-run",
            "--source",
            s(&f.source),
            "--offline",
        ])
        .env("HELPER_LOG", &log)
        .env("SLOW_ALL", "1")
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !log.exists() {
        assert!(start.elapsed().as_secs() < 15);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let stop = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(stop.elapsed().as_secs() < 10);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Run: interrupted"), "{text}");
    assert!(fs::read_dir(f.state.join("dry-runs"))
        .unwrap()
        .next()
        .is_some());
    for line in fs::read_to_string(log).unwrap().lines() {
        let pid: i32 = line.split_whitespace().last().unwrap().parse().unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "helper still running");
    }
}

#[test]
fn v15_storage_profile_persists_and_resume_can_override_it() {
    let f = Fixture::new();
    fs::write(f.source.join("document.txt"), "preserve me").unwrap();
    let out = ok(cli(
        &f.state,
        &[
            "--storage-profile",
            "hdd",
            "import",
            "--source",
            s(&f.source),
            "--destination",
            s(&f.archive),
            "--offline",
        ],
        "",
    ));
    let text = String::from_utf8(out.stdout).unwrap();
    let id = text
        .lines()
        .find_map(|l| {
            l.strip_prefix("Batch ")
                .and_then(|s| s.split_whitespace().next())
        })
        .unwrap();
    let profile = || {
        let json: String = f
            .job(id)
            .query_row("SELECT data FROM job", [], |r| r.get(0))
            .unwrap();
        serde_json::from_str::<Value>(&json).unwrap()["performance"]["storage_profile"].clone()
    };
    assert_eq!(profile(), "hdd");
    ok(cli(&f.state, &["resume", "--batch", id, "--offline"], ""));
    assert_eq!(profile(), "hdd");
    ok(cli(
        &f.state,
        &[
            "--storage-profile",
            "ssd",
            "resume",
            "--batch",
            id,
            "--offline",
        ],
        "",
    ));
    assert_eq!(profile(), "ssd");
    assert_eq!(
        fs::read_to_string(f.source.join("document.txt")).unwrap(),
        "preserve me"
    );
}

#[test]
fn pipelined_import_preserves_duplicates_companions_and_resume() {
    let f = Fixture::new();
    for n in 0..24 {
        fs::write(
            f.source.join(format!("file-{n:02}.txt")),
            format!("payload {}\n", n % 8),
        )
        .unwrap();
    }
    let output = ok(cli(
        &f.state,
        &[
            "import",
            "--source",
            s(&f.source),
            "--destination",
            s(&f.archive),
            "--offline",
            "--read-only",
            "--copy-workers",
            "2",
            "--source-storage-profile",
            "ssd",
            "--destination-storage-profile",
            "ssd",
        ],
        "",
    ));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let id = stdout
        .lines()
        .find_map(|line| {
            line.strip_prefix("Batch ")
                .and_then(|s| s.split_whitespace().next())
        })
        .unwrap();
    let db = f.job(id);
    assert_eq!(count(&db, "entries"), 24);
    assert_eq!(count(&f.inventory(&f.archive), "files"), 8);
    assert_eq!(count(&f.inventory(&f.archive), "metadata_files"), 24);
    let mut stmt = db.prepare("SELECT data FROM entries").unwrap();
    for data in stmt.query_map([], |row| row.get::<_, String>(0)).unwrap() {
        let e: Value = serde_json::from_str(&data.unwrap()).unwrap();
        assert_eq!(e["archived"], true);
        assert_eq!(e["read_only"], true);
        assert!(e["failure"].is_null());
        let source = fs::read(e["source"].as_str().unwrap()).unwrap();
        assert_eq!(
            source,
            fs::read(f.archive.join(e["destination"].as_str().unwrap())).unwrap()
        );
        let companion = f
            .archive
            .join(".family-archive/metadata")
            .join(format!("{}.json", e["metadata_archive"].as_str().unwrap()));
        let metadata: Value = serde_json::from_slice(&fs::read(companion).unwrap()).unwrap();
        assert_eq!(metadata["metadata"], e["filesystem"]);
    }
    let resumed = ok(cli(
        &f.state,
        &["resume", "--batch", id, "--copy-workers", "2"],
        "",
    ));
    // Duplicate observations may be reverified after canonical metadata restoration
    // refreshes its fingerprint, but existing bytes must never be copied again.
    assert!(!String::from_utf8_lossy(&resumed.stderr).contains("Transfer timing: copy-bytes:"));
    ok(cli(
        &f.state,
        &["verify", "--destination", s(&f.archive)],
        "",
    ));
}
