use fs2::FileExt;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
    state: PathBuf,
    archive: PathBuf,
    backup: PathBuf,
    dslr: PathBuf,
    reader: PathBuf,
    plan: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let path = |name| temp.path().join(name);
        let (state, archive, backup, dslr, reader, plan) = (
            path("state"),
            path("archive"),
            path("backup"),
            path("dslr"),
            path("reader"),
            path("plan.json"),
        );
        for p in [&archive, &backup, &dslr] {
            fs::create_dir(p).unwrap();
        }
        fs::write(
            &reader,
            r#"#!/bin/sh
set -eu
cd "$(dirname "$0")"
case "$1" in
  inspect) cat items.json ;;
  read) cat "$2-$3" ;;
  *) exit 2 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&reader, fs::Permissions::from_mode(0o700)).unwrap();
        let f = Self {
            temp,
            state,
            archive,
            backup,
            dslr,
            reader,
            plan,
        };
        for p in [&f.archive, &f.backup] {
            f.ok(&["init", "--destination", s(p)]);
        }
        f
    }

    fn run(&self, args: &[&str], input: &str) -> Output {
        run(&self.state, args, input)
    }

    fn ok(&self, args: &[&str]) -> Output {
        ok(self.run(args, ""))
    }

    fn items(&self, items: Value) {
        fs::write(self.temp.path().join("items.json"), items.to_string()).unwrap();
    }

    fn data(&self, item: &str, token: &str, value: &[u8]) {
        fs::write(self.temp.path().join(format!("{item}-{token}")), value).unwrap();
    }

    fn preview(&self) -> Value {
        self.ok(&[
            "photos",
            "preview",
            "--reader",
            s(&self.reader),
            "--destination",
            s(&self.archive),
            "--plan",
            s(&self.plan),
            "--selected",
        ]);
        serde_json::from_slice(&fs::read(&self.plan).unwrap()).unwrap()
    }

    fn photos_import_args(&self) -> [&str; 8] {
        [
            "photos",
            "import",
            "--reader",
            s(&self.reader),
            "--destination",
            s(&self.archive),
            "--plan",
            s(&self.plan),
        ]
    }

    fn dslr_import(&self) {
        self.ok(&[
            "import",
            "--source",
            s(&self.dslr),
            "--destination",
            s(&self.archive),
            "--offline",
        ]);
    }

    fn inventory_count(&self) -> i64 {
        Connection::open(self.archive.join(".family-archive/inventory.sqlite"))
            .unwrap()
            .query_row("SELECT count(*) FROM files", [], |r| r.get(0))
            .unwrap()
    }

    fn backup(&self, batch: &str) {
        self.ok(&[
            "photos",
            "backup",
            "--batch",
            batch,
            "--archive",
            s(&self.archive),
            "--destination",
            s(&self.backup),
        ]);
    }

    fn cleanup(&self, batch: &str, approve: bool) -> Output {
        let mut args = vec![
            "photos",
            "cleanup",
            "--batch",
            batch,
            "--reader",
            s(&self.reader),
            "--archive",
            s(&self.archive),
            "--backup",
            s(&self.backup),
        ];
        if approve {
            args.push("--approve");
        }
        self.run(&args, &format!("APPROVE {batch}\n"))
    }
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn run(state: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_household-media-indexer"))
        .arg("--state")
        .arg(state)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn ok(output: Output) -> Output {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn item(id: &str, resources: Value) -> Value {
    json!({
        "id": id, "modified": "2026-12-01T10:00:00Z", "date": "2019-12-01T10:00:00Z",
        "location": [45.4, -122.6], "caption": "An edited caption", "title": "A title",
        "keywords": ["DSLR"], "albums": [{"id": "album1", "title": "Family"}],
        "resources": resources,
    })
}

#[test]
fn preserves_selection_and_metadata_and_reuses_originals_in_both_orders() {
    let f = Fixture::new();
    fs::write(f.dslr.join("IMG_1234.jpg"), b"camera bytes").unwrap();
    f.dslr_import();
    f.items(json!([
        item(
            "raw-and-jpeg",
            json!([
                {"token":"jpg","filename":"IMG_1234.jpg","role":"original"},
                {"token":"raw","filename":"IMG_1234.CR3","role":"alternate-original"},
                {"token":"edit","filename":"IMG_1234-edited.jpg","role":"edited"},
            ])
        ),
        item(
            "live",
            json!([
                {"token":"still","filename":"IMG_1234.jpg","role":"original"},
                {"token":"motion","filename":"IMG_1234.mov","role":"paired-original"},
            ])
        ),
        item(
            "cloud",
            json!([{"token":"missing","filename":"cloud.jpg","role":"original"}])
        ),
    ]));
    f.data("raw-and-jpeg", "jpg", b"camera bytes");
    f.data("raw-and-jpeg", "raw", b"new RAW bytes");
    f.data("raw-and-jpeg", "edit", b"edited JPEG");
    f.data("live", "still", b"different JPEG");
    f.data("live", "motion", b"live video");
    let preview = f.preview();
    let batch = preview["batch"].as_str().unwrap();
    assert!(preview["items"][0]["media"][0]["path"].is_string());
    assert!(preview["items"][1]["likely_matches"][0].is_string());
    assert!(preview["items"][2]["incomplete"].is_string());
    assert_eq!(f.inventory_count(), 1);

    let lock = fs::OpenOptions::new()
        .write(true)
        .open(f.archive.join(".family-archive/lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();
    assert!(!f.run(&f.photos_import_args(), "").status.success());
    assert_eq!(f.inventory_count(), 1);
    drop(lock);

    f.ok(&f.photos_import_args());
    f.ok(&f.photos_import_args());
    assert_eq!(f.inventory_count(), 5);
    fs::write(f.dslr.join("IMG_1234.CR3"), b"new RAW bytes").unwrap();
    f.dslr_import();
    assert_eq!(f.inventory_count(), 5);
    assert!(!f.cleanup(batch, false).status.success());

    f.backup(batch);
    f.data("live", "motion", b"changed source");
    let output = ok(f.cleanup(batch, false));
    assert!(String::from_utf8_lossy(&output.stdout)
        .contains("1 Photos items passed file and metadata checks"));
    f.data("live", "motion", b"live video");
    let output = ok(f.cleanup(batch, false));
    assert!(String::from_utf8_lossy(&output.stdout)
        .contains("2 Photos items passed file and metadata checks"));
    let approval = f.cleanup(batch, true);
    assert!(!approval.status.success());
    assert!(String::from_utf8_lossy(&approval.stderr).contains("separate volumes"));
    let recovered = f.temp.path().join("recovered");
    ok(run(
        &recovered,
        &["catalog-recover", "--source", s(&f.backup)],
        "",
    ));
    let output = ok(run(&recovered, &["photos", "show", "--batch", batch], ""));
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        report.contains("An edited caption")
            && report.contains("Family")
            && report.contains("paired-original")
    );
    assert_eq!(
        fs::read(f.dslr.join("IMG_1234.CR3")).unwrap(),
        b"new RAW bytes"
    );
}

#[test]
fn stale_archive_copy_and_metadata_conflicts_block_cleanup() {
    let f = Fixture::new();
    fs::write(f.dslr.join("IMG_1234.jpg"), b"camera bytes").unwrap();
    f.dslr_import();
    f.items(json!([item(
        "one",
        json!([{"token":"jpg","filename":"IMG_1234.jpg","role":"original"}])
    )]));
    f.data("one", "jpg", b"camera bytes");
    let preview = f.preview();
    let batch = preview["batch"].as_str().unwrap();
    let original = preview["items"][0]["media"][0]["path"].as_str().unwrap();
    let hash = preview["items"][0]["media"][0]["hash"].as_str().unwrap();
    fs::write(f.archive.join(original), b"bad bytes").unwrap();
    f.ok(&f.photos_import_args());
    assert_eq!(f.inventory_count(), 2);
    f.backup(batch);
    f.ok(&[
        "catalog-edit",
        "--hash",
        hash,
        "--field",
        "description",
        "--value",
        "Other caption",
    ]);
    let output = ok(f.cleanup(batch, false));
    assert!(String::from_utf8_lossy(&output.stderr).contains("different catalog description"));
    assert!(String::from_utf8_lossy(&output.stdout)
        .contains("0 Photos items passed file and metadata checks"));
    assert_eq!(fs::read(f.archive.join(original)).unwrap(), b"bad bytes");
}

#[test]
fn non_media_aae_is_preserved_verified_and_not_classified_as_a_photo() {
    let f = Fixture::new();
    f.items(json!([item(
        "edited-photo",
        json!([
            {"token":"original","filename":"IMG_0001.HEIC","role":"original"},
            {"token":"aae","filename":"IMG_0001.AAE","role":"non-media"}
        ])
    )]));
    f.data("edited-photo", "original", b"original image");
    f.data(
        "edited-photo",
        "aae",
        b"<plist>editing instructions</plist>",
    );
    let plan = f.preview();
    assert!(plan["items"][0]["incomplete"].is_null());
    f.ok(&f.photos_import_args());
    assert_eq!(f.inventory_count(), 2);
    let inv = Connection::open(f.archive.join(".family-archive/inventory.sqlite")).unwrap();
    let (path, hash): (String, String) = inv
        .query_row(
            "SELECT path,hash FROM files WHERE path LIKE '%/companion-%.AAE'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        fs::read(f.archive.join(path)).unwrap(),
        b"<plist>editing instructions</plist>"
    );
    let catalog = Connection::open(f.state.join("catalog.sqlite")).unwrap();
    let metadata: String = catalog
        .query_row("SELECT metadata FROM content WHERE hash=?", [&hash], |r| {
            r.get(0)
        })
        .unwrap();
    let metadata: Value = serde_json::from_str(&metadata).unwrap();
    assert_eq!(metadata["media"], false);
    assert_eq!(metadata["content_category"], "Other");
    f.backup(plan["batch"].as_str().unwrap());
    f.data("edited-photo", "aae", b"changed instructions");
    let output = ok(f.cleanup(plan["batch"].as_str().unwrap(), false));
    assert!(String::from_utf8_lossy(&output.stdout)
        .contains("0 Photos items passed file and metadata checks"));
}
