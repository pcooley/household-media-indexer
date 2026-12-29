use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
fn invoke(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_household-media-indexer"))
        .args([
            "--state",
            root.parent().unwrap().join("state").to_str().unwrap(),
            "artifacts",
            "--root",
            root.to_str().unwrap(),
        ])
        .args(args)
        .env("GEOAPIFY_API_KEY", "")
        .output()
        .unwrap()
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
#[test]
fn compressed_data_can_be_used_kept_and_protected_while_reports_stay_readable() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("managed");
    fs::create_dir(&root).unwrap();
    let data = b"sample payload\n".repeat(10000);
    fs::write(root.join("data.json"), &data).unwrap();
    fs::write(root.join("reference.bin"), &data).unwrap();
    fs::write(root.join("report.html"), "readable").unwrap();
    ok(invoke(
        &root,
        &[
            "register",
            "data.json",
            "--class",
            "download",
            "--managed-access",
        ],
    ));
    ok(invoke(
        &root,
        &["register", "report.html", "--class", "report"],
    ));
    ok(invoke(&root, &["migrate"]));
    assert!(root.join("data.json").exists());
    ok(invoke(&root, &["migrate", "--apply"]));
    assert!(!root.join("data.json").exists());
    assert_eq!(
        fs::read_to_string(root.join("report.html")).unwrap(),
        "readable"
    );
    ok(invoke(
        &root,
        &[
            "extract",
            "data.json",
            "--program",
            "/usr/bin/cmp",
            "--",
            root.join("reference.bin").to_str().unwrap(),
        ],
    ));
    assert_eq!(
        fs::read_dir(root.join(".family-archive-artifacts/extracted"))
            .unwrap()
            .count(),
        0
    );
    let out = ok(invoke(&root, &["extract", "data.json", "--keep"]));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let kept = stdout
        .lines()
        .find_map(|l| l.strip_prefix("Kept readable copy: "))
        .unwrap();
    assert_eq!(fs::read(kept).unwrap(), data);
    ok(invoke(&root, &["cleanup", "--apply", "--all-disposable"]));
    assert!(Path::new(kept).exists());
    assert!(root.join("data.json.zst").exists());
}
#[test]
fn failed_managed_command_preserves_diagnostics() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("managed");
    fs::create_dir(&root).unwrap();
    let out = invoke(
        &root,
        &[
            "run",
            "--program",
            "/bin/sh",
            "--test-output",
            "diagnostic.bin",
            "--",
            "-c",
            "printf evidence > diagnostic.bin; exit 1",
        ],
    );
    assert!(!out.status.success());
    ok(invoke(&root, &["cleanup", "--apply", "--all-disposable"]));
    assert_eq!(fs::read(root.join("diagnostic.bin")).unwrap(), b"evidence");
    let status = ok(invoke(&root, &["status"]));
    assert!(String::from_utf8_lossy(&status.stdout).contains("Diagnostic"));
}
#[test]
fn low_space_migration_does_not_remove_original() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("managed");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("data.bin"), b"x".repeat(10000)).unwrap();
    ok(invoke(
        &root,
        &[
            "register",
            "data.bin",
            "--class",
            "test-data",
            "--managed-access",
        ],
    ));
    ok(invoke(&root, &["configure", "--reserve-gib", "1000000"]));
    assert!(!invoke(&root, &["migrate", "--apply"]).status.success());
    assert!(root.join("data.bin").exists());
}
