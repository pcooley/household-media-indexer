//! Isolated acceptance tests. Real-source runs require an explicit opt-in.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn report_entries(path: &Path) -> Vec<Value> {
    let text = fs::read_to_string(path).expect("report must exist");
    assert!(text.contains("<!doctype html>"), "not an HTML report");
    assert!(
        text.contains("Final invocation summary"),
        "final summary absent"
    );
    text.split("<script type=\"application/json\" class=\"entry\">")
        .skip(1)
        .map(|part| {
            serde_json::from_str(part.split_once("</script>").expect("unterminated entry").0)
                .expect("invalid report entry JSON")
        })
        .collect()
}
fn run(source: &Path, state: &Path, report: &Path, helper: Option<&Path>) -> Vec<Value> {
    run_with_binary(
        source,
        state,
        report,
        helper,
        Path::new(env!("CARGO_BIN_EXE_household-media-indexer")),
    )
}
fn run_with_binary(
    source: &Path,
    state: &Path,
    report: &Path,
    helper: Option<&Path>,
    binary: &Path,
) -> Vec<Value> {
    let mut command = Command::new(binary);
    command
        .arg("--state")
        .arg(state)
        .arg("dry-run")
        .arg("--source")
        .arg(source)
        .arg("--report")
        .arg(report)
        .arg("--offline")
        .env("GEOAPIFY_API_KEY", "");
    if let Some(bin) = helper {
        command.env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        );
    }
    let stdout = report.with_extension("stdout.log");
    let stderr = report.with_extension("stderr.log");
    let status = command
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .status()
        .expect("execute dry-run");
    assert!(
        status.success(),
        "dry-run failed; inspect {} and {}",
        stdout.display(),
        stderr.display()
    );
    assert!(
        !state.join("catalog.sqlite").exists(),
        "dry-run modified catalog"
    );
    assert_eq!(
        fs::read_dir(state.join("dry-runs")).unwrap().count(),
        0,
        "completed dry-run retained job"
    );
    report_entries(report)
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Metrics {
    total_entries: usize,
    #[serde(default)]
    content_manifest: String,
    needs_date_review: usize,
    unknown_device_no_date: usize,
    known_device_no_date: usize,
    #[serde(default)]
    synthetic: usize,
}
fn metrics(entries: &[Value]) -> Metrics {
    let mut out = Metrics {
        total_entries: entries.len(),
        ..Default::default()
    };
    let mut identities: Vec<_> = entries
        .iter()
        .map(|e| {
            (
                e["relative"].as_str().unwrap_or("").to_owned(),
                e["hash"].as_str().map(str::to_owned),
            )
        })
        .collect();
    identities.sort();
    out.content_manifest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&identities).unwrap())
    );
    for entry in entries {
        let m = &entry["metadata"];
        if m["date_folder"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
        {
            out.needs_date_review += 1;
            if m["device"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty() || s == "Unknown-Device")
            {
                out.unknown_device_no_date += 1;
            } else {
                out.known_device_no_date += 1;
            }
        }
        if m["content_category"] == "Synthetic" {
            out.synthetic += 1;
        }
    }
    out
}
fn compare(current: &Metrics, baseline: &Metrics) -> Result<(), String> {
    if current.total_entries != baseline.total_entries {
        return Err("source population changed; baseline comparison is not valid".into());
    }
    if !baseline.content_manifest.is_empty()
        && current.content_manifest != baseline.content_manifest
    {
        return Err("source contents changed; baseline comparison is not valid".into());
    }
    if current.needs_date_review > baseline.needs_date_review.saturating_add(100) {
        return Err("Needs Date Review regression exceeds 100".into());
    }
    Ok(())
}
#[test]
fn batched_and_single_requests_produce_identical_plans() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    fs::create_dir(&source).unwrap();
    for i in 0..83 {
        fs::write(source.join(format!("{i:03}.txt")), format!("sample {i}\n")).unwrap();
    }
    let mut plans = Vec::new();
    for size in ["1", "20"] {
        let state = temp.path().join(format!("state-{size}"));
        let report = temp.path().join(format!("report-{size}.html"));
        let out = Command::new(env!("CARGO_BIN_EXE_household-media-indexer"))
            .arg("--state")
            .arg(&state)
            .args(["--metadata-batch-size", size, "dry-run", "--source"])
            .arg(&source)
            .arg("--report")
            .arg(&report)
            .arg("--offline")
            .env("GEOAPIFY_API_KEY", "")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let entries = report_entries(&report);
        assert_eq!(entries.len(), 83);
        plans.push(
            entries
                .iter()
                .map(|e| {
                    (
                        e["relative"].clone(),
                        e["hash"].clone(),
                        e["destination"].clone(),
                        e["metadata"].clone(),
                    )
                })
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(plans[0], plans[1]);
}

#[test]
fn file_integrity_reports_and_batch_duplicates_use_real_assertions() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("a.txt"), "family fixture\n").unwrap();
    fs::copy(source.join("a.txt"), source.join("b.txt")).unwrap();
    let before = format!(
        "{:x}",
        Sha256::digest(fs::read(source.join("a.txt")).unwrap())
    );
    let state = temp.path().join("state");
    let report = temp.path().join("report.html");
    let entries = run(&source, &state, &report, None);
    assert_eq!(entries.len(), 2);
    assert_eq!(
        before,
        format!(
            "{:x}",
            Sha256::digest(fs::read(source.join("a.txt")).unwrap())
        )
    );
    assert!(entries.iter().all(|e| e["hash"] == before));
    assert_eq!(entries[0]["destination"], entries[1]["destination"]);
    assert_eq!(
        entries
            .iter()
            .filter(|e| !e["duplicate_of"].is_null())
            .count(),
        1
    );
}
#[test]
fn independent_sources_have_distinct_batches_even_after_job_cleanup() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    let mut batches = std::collections::BTreeSet::new();
    for i in 0..3 {
        let source = temp.path().join(format!("source{i}"));
        fs::create_dir(&source).unwrap();
        if i == 2 {
            fs::write(source.join(".DS_Store"), "cache").unwrap();
        } else {
            fs::write(source.join("a.txt"), "data").unwrap();
        }
        let report = temp.path().join(format!("report{i}.html"));
        let entries = run(&source, &state, &report, None);
        assert_eq!(entries.len(), usize::from(i != 2));
        let text = fs::read_to_string(report).unwrap();
        let batch = text
            .split("Batch: ")
            .nth(1)
            .unwrap()
            .lines()
            .next()
            .unwrap();
        assert!(batches.insert(batch.to_string()));
    }
    assert_eq!(batches.len(), 3);
}
#[test]
fn synthetic_classification_survives_pipeline_and_summary() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    let source = temp.path().join("source");
    fs::create_dir(&bin).unwrap();
    fs::create_dir(&source).unwrap();
    let tool = bin.join("exiftool");
    fs::write(&tool,r#"#!/bin/sh
while IFS= read -r line; do
 case "$line" in
 -execute*)
 id=${line#-execute}
 printf '%s\n' '[{"File:MIMEType":"image/png","CBOR:Title":"Generated Image","IFD0:Model":"Camera","ExifIFD:DateTimeOriginal":"2020:01:01 01:02:03"}]'
 printf 'archive-status-%s:0\n' "$id" >&2
 printf '{ready%s}\n' "$id"
 ;;
 esac
done
"#).unwrap();
    fs::set_permissions(tool, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(source.join("generated.png"), "synthetic fixture").unwrap();
    let report = temp.path().join("report.html");
    let entries = run(&source, &temp.path().join("state"), &report, Some(&bin));
    assert_eq!(entries[0]["metadata"]["content_category"], "Synthetic");
    assert!(entries[0]["metadata"]["device"].is_null());
    // Synthetic content retains no inferred capture date or device.
    assert!(entries[0]["destination"]
        .as_str()
        .unwrap()
        .starts_with("Needs Date Review/"));
    let text = fs::read_to_string(report).unwrap();
    assert!(text.contains("Synthetic: 1 files"));
    assert!(text.contains("Image: 0 files"));
}
#[test]
fn review_metrics_partition_and_threshold_are_exact() {
    let entries = vec![
        serde_json::json!({"metadata":{"date_folder":null,"device":null}}),
        serde_json::json!({"metadata":{"date_folder":"","device":"Canon"}}),
        serde_json::json!({"metadata":{"date_folder":"2000/01/01-01","device":null}}),
    ];
    let m = metrics(&entries);
    assert_eq!(
        (
            m.total_entries,
            m.needs_date_review,
            m.unknown_device_no_date,
            m.known_device_no_date
        ),
        (3, 2, 1, 1)
    );
    let base = Metrics {
        total_entries: 200,
        needs_date_review: 0,
        ..Default::default()
    };
    let mut now = base.clone();
    now.needs_date_review = 100;
    assert!(compare(&now, &base).is_ok());
    now.needs_date_review = 101;
    assert!(compare(&now, &base).is_err());
    now.total_entries = 201;
    assert!(compare(&now, &base).unwrap_err().contains("population"));
    let mut historical = base.clone();
    historical.content_manifest = "original-content".into();
    now.total_entries = historical.total_entries;
    now.needs_date_review = historical.needs_date_review;
    now.content_manifest = "changed-content".into();
    assert!(compare(&now, &historical)
        .unwrap_err()
        .contains("contents changed"));
}
#[test]
#[should_panic(expected = "report must exist")]
fn missing_report_is_a_failure_not_a_pass() {
    report_entries(Path::new("/nonexistent-family-archive-report.html"));
}

#[derive(Serialize, Deserialize)]
struct Baseline {
    version: String,
    sources: BTreeMap<String, Metrics>,
}
#[test]
#[ignore = "requires explicit FAMILY_ARCHIVE_TEST_ROOT and FAMILY_ARCHIVE_TEST_OUTPUT; offline, separate state"]
fn real_sources_offline_validation() {
    let root = std::path::PathBuf::from(
        std::env::var_os("FAMILY_ARCHIVE_TEST_ROOT").expect("set explicit source root"),
    );
    let output = std::path::PathBuf::from(
        std::env::var_os("FAMILY_ARCHIVE_TEST_OUTPUT")
            .expect("set artifact output outside sources"),
    );
    fs::create_dir_all(&output).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let output = fs::canonicalize(output).unwrap();
    assert!(
        !output.starts_with(&root) && !root.starts_with(&output),
        "sources and output must be separate trees"
    );
    // Pin one executable for the whole validation session, even if development
    // rebuilds target/release while this hour-long test is running.
    let output = output.join(format!("session-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&output).unwrap();
    let binary = output.join("household-media-indexer");
    fs::copy(env!("CARGO_BIN_EXE_household-media-indexer"), &binary).unwrap();
    fs::write(
        output.join("executable.sha256"),
        format!("{:x}\n", Sha256::digest(fs::read(&binary).unwrap())),
    )
    .unwrap();
    let baseline = std::env::var_os("FAMILY_ARCHIVE_TEST_BASELINE").map(|p| {
        serde_json::from_slice::<Baseline>(&fs::read(p).expect("baseline missing"))
            .expect("invalid baseline")
    });
    let seconds: u64 = std::env::var("FAMILY_ARCHIVE_TEST_SECONDS")
        .unwrap_or_else(|_| "0".into())
        .parse()
        .unwrap();
    let selected = std::env::var("FAMILY_ARCHIVE_TEST_SOURCE").ok();
    if let Some(label) = &selected {
        assert!(
            ["main", "secondary", "empty"].contains(&label.as_str()),
            "unknown FAMILY_ARCHIVE_TEST_SOURCE"
        );
    }
    let start = std::time::Instant::now();
    let mut iteration = 0;
    let mut first_run: Option<BTreeMap<String, Metrics>> = None;
    loop {
        let run_dir = output.join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&run_dir).unwrap();
        let mut sources = BTreeMap::new();
        for label in ["main", "secondary", "empty"] {
            if selected
                .as_deref()
                .is_some_and(|selected| selected != label)
            {
                continue;
            }
            let source = root.join(label);
            assert!(
                source.is_dir(),
                "missing required source {}",
                source.display()
            );
            let entries = run_with_binary(
                &source,
                &run_dir.join("state"),
                &run_dir.join(format!("{label}.html")),
                None,
                &binary,
            );
            let counts = metrics(&entries);
            println!("{label}: {counts:?}");
            if let Some(b) = &baseline {
                compare(
                    &counts,
                    b.sources.get(label).expect("baseline missing source"),
                )
                .expect("baseline regression");
            }
            if let Some(first) = &first_run {
                compare(&counts, first.get(label).unwrap())
                    .expect("within-run stability regression");
            }
            sources.insert(label.into(), counts);
        }
        if first_run.is_none() {
            first_run = Some(sources.clone());
        }
        fs::write(
            run_dir.join("metrics.json"),
            serde_json::to_vec_pretty(&Baseline {
                version: concat!("validation-", env!("CARGO_PKG_VERSION")).into(),
                sources,
            })
            .unwrap(),
        )
        .unwrap();
        iteration += 1;
        println!(
            "Completed iteration {iteration} after {} seconds: {}",
            start.elapsed().as_secs(),
            run_dir.display()
        );
        if start.elapsed().as_secs() >= seconds {
            break;
        }
    }
}

#[test]
fn v15_storage_profiles_and_worker_counts_preserve_plans() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    fs::create_dir(&source).unwrap();
    for i in 0..105 {
        fs::write(
            source.join(format!("{i:03}.txt")),
            format!("duplicate {}", i % 7),
        )
        .unwrap();
    }
    fs::write(source.join("Thumbs.db"), "skip").unwrap();
    let mut plans = Vec::new();
    for (profile, workers) in [("ssd", "1"), ("ssd", "4"), ("hdd", "4")] {
        let name = format!("{profile}-{workers}");
        let report = tmp.path().join(format!("{name}.html"));
        let output = Command::new(env!("CARGO_BIN_EXE_household-media-indexer"))
            .arg("--state")
            .arg(tmp.path().join(&name))
            .args([
                "--performance",
                "maximize",
                "--storage-profile",
                profile,
                "--hash-workers",
                workers,
                "--metadata-workers",
                workers,
                "dry-run",
                "--offline",
                "--source",
            ])
            .arg(&source)
            .arg("--report")
            .arg(&report)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let entries = report_entries(&report);
        assert_eq!(entries.len(), 105);
        assert!(entries.iter().all(|e| e["failure"].is_null()));
        plans.push(
            entries
                .iter()
                .map(|e| {
                    (
                        e["relative"].clone(),
                        e["hash"].clone(),
                        e["destination"].clone(),
                        e["duplicate_of"].clone(),
                        e["metadata"].clone(),
                    )
                })
                .collect::<Vec<_>>(),
        );
        let text = fs::read_to_string(report).unwrap();
        assert!(text.contains("Skipped files: 1"));
        assert!(text.contains("Performance diagnostics"));
        assert!(String::from_utf8_lossy(&output.stderr).contains("Finalizing plan"));
    }
    assert_eq!(plans[0], plans[1]);
    assert_eq!(plans[0], plans[2]);
}
