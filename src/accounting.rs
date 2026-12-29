//! Invocation-only logical file accounting and observed state-file size snapshots.
use anyhow::{Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};
const GROUPS: [&str; 9] = [
    "Image",
    "Synthetic",
    "Video",
    "Audio",
    "Document",
    "Text",
    "Archive",
    "Other",
    "Unknown",
];
#[derive(Default)]
pub struct Classifier {
    session: Option<crate::child::Session>,
}
impl Classifier {
    pub fn identify(&mut self, path: &Path) -> String {
        self.mime(path)
            .map(|m| category(&m).to_owned())
            .unwrap_or_else(|_| "Unknown".into())
    }
    fn mime(&mut self, path: &Path) -> Result<String> {
        let path = fs::canonicalize(path)?;
        let name = path.to_str().context("non-UTF8 file path")?;
        if name.contains(['\n', '\r']) {
            let (success, out, _) = crate::child::Session::output(
                Command::new("file")
                    .args(["--brief", "--mime-type", "--"])
                    .arg(&path),
            )?;
            anyhow::ensure!(success, "file identification failed");
            return Ok(String::from_utf8(out)?.trim().into());
        }
        if self.session.is_none() {
            self.session = Some(crate::child::Session::spawn(Command::new("file").args([
                "--brief",
                "--mime-type",
                "--no-buffer",
                "--files-from",
                "-",
            ]))?);
        }
        match self
            .session
            .as_mut()
            .unwrap()
            .request(format!("{name}\n").as_bytes(), |out, _| {
                out.ends_with(b"\n")
            }) {
            Ok((out, _)) => Ok(String::from_utf8(out)?.trim().into()),
            Err(e) => {
                self.session.take();
                Err(e)
            }
        }
    }
}
fn category(mime: &str) -> &'static str {
    if mime.starts_with("image/") {
        "Image"
    } else if mime.starts_with("video/") {
        "Video"
    } else if mime.starts_with("audio/") {
        "Audio"
    } else if matches!(
        mime,
        "application/pdf"
            | "application/msword"
            | "application/rtf"
            | "text/rtf"
            | "application/postscript"
    ) || mime.starts_with("application/vnd.openxmlformats-officedocument.")
        || mime.starts_with("application/vnd.oasis.opendocument.")
        || mime.starts_with("application/vnd.ms-")
    {
        "Document"
    } else if mime.starts_with("text/")
        || matches!(
            mime,
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/x-empty"
                | "inode/x-empty"
        )
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
    {
        "Text"
    } else if matches!(
        mime,
        "application/zip"
            | "application/gzip"
            | "application/x-gzip"
            | "application/x-tar"
            | "application/x-7z-compressed"
            | "application/vnd.rar"
            | "application/x-rar"
            | "application/x-bzip2"
            | "application/x-xz"
            | "application/zstd"
    ) {
        "Archive"
    } else if mime == "application/octet-stream"
        || !mime.contains('/')
        || mime.starts_with("cannot ")
    {
        "Unknown"
    } else {
        "Other"
    }
}
// Temporary on-disk SQLite keeps exact per-path replacement semantics without
// retaining every source pathname in the process heap. It is not resume state.
struct Counts(rusqlite::Connection);
impl Counts {
    fn new() -> Result<Self> {
        let db = rusqlite::Connection::open("")?;
        db.execute_batch("PRAGMA cache_size=-2048; PRAGMA temp_store=FILE;
            CREATE TABLE files(path BLOB PRIMARY KEY,bytes INTEGER NOT NULL,category TEXT NOT NULL,success INTEGER NOT NULL) WITHOUT ROWID;
            BEGIN;")?;
        Ok(Self(db))
    }
    fn record(&self, path: &Path, bytes: u64, category: &str, success: bool) -> Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let bytes = i64::try_from(bytes).context("logical byte count exceeds SQLite range")?;
        self.0.prepare_cached("INSERT INTO files VALUES(?,?,?,?) ON CONFLICT(path) DO UPDATE SET bytes=excluded.bytes,category=excluded.category,success=excluded.success")?.execute(rusqlite::params![path.as_os_str().as_bytes(),bytes,category,success])?;
        Ok(())
    }
    fn totals(&self) -> Result<Vec<(String, bool, u64, u64)>> {
        let mut q = self.0.prepare(
            "SELECT category,success,COUNT(*),SUM(bytes) FROM files GROUP BY category,success",
        )?;
        let rows = q.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get::<_, i64>(2)? as u64,
                r.get::<_, i64>(3)? as u64,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}
#[derive(Default)]
struct State {
    counts: Option<Counts>,
    roots: Vec<(String, PathBuf)>,
    before: BTreeMap<String, u64>,
    observed: BTreeMap<String, u64>,
    after: BTreeMap<String, u64>,
    warnings: BTreeSet<String>,
    report: Option<PathBuf>,
    partial: bool,
}
static STATE: OnceLock<Mutex<State>> = OnceLock::new();
fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}
pub fn begin(root: &Path) {
    let mut s = state().lock().unwrap();
    s.roots.push(("State".into(), root.into()));
    if let Some(home) = std::env::var_os("HOME") {
        s.roots.push((
            "Geoapify shared ledger".into(),
            PathBuf::from(home)
                .join("Library/Application Support/FamilyArchive/geoapify/budget.sqlite"),
        ));
    }
    let initial = snapshot(&mut s);
    s.before = initial.clone();
    s.observed = initial;
}
fn snapshot(s: &mut State) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    let shared_paths: BTreeSet<PathBuf> = s
        .roots
        .iter()
        .filter(|(label, _)| label != "State")
        .flat_map(|(_, root)| {
            ["", "-wal", "-shm", "-journal"]
                .map(|suffix| PathBuf::from(format!("{}{suffix}", root.display())))
        })
        .collect();
    let key_path = std::env::var_os("HOME").map(|h| {
        PathBuf::from(h).join("Library/Application Support/FamilyArchive/geoapify/api-key")
    });
    for (label, root) in &s.roots {
        let paths: Vec<PathBuf> = if label == "State" {
            vec![root.clone()]
        } else {
            ["", "-wal", "-shm", "-journal"]
                .iter()
                .map(|suffix| PathBuf::from(format!("{}{suffix}", root.display())))
                .collect()
        };
        for path in paths {
            if !path.exists() {
                continue;
            }
            for entry in walkdir::WalkDir::new(&path).follow_links(false) {
                match entry {
                    Ok(e)
                        if e.file_type().is_file()
                            && key_path.as_deref() != Some(e.path())
                            && !(label == "State" && shared_paths.contains(e.path())) =>
                    {
                        match e.metadata() {
                            Ok(m) => {
                                let key = if label == "State" {
                                    format!(
                                        "State/{}",
                                        e.path().strip_prefix(root).unwrap_or(e.path()).display()
                                    )
                                } else {
                                    format!(
                                        "Geoapify shared ledger/{}",
                                        e.file_name().to_string_lossy()
                                    )
                                };
                                out.insert(key, m.len());
                            }
                            Err(e) => {
                                s.warnings.insert(format!("State size unavailable: {e}"));
                            }
                        }
                    }
                    Err(e) => {
                        s.warnings.insert(format!("State scan incomplete: {e}"));
                    }
                    _ => {}
                }
            }
        }
    }
    out
}
pub fn observe() {
    let mut s = state().lock().unwrap();
    let current = snapshot(&mut s);
    for (p, n) in &current {
        s.observed
            .entry(p.clone())
            .and_modify(|v| *v = (*v).max(*n))
            .or_insert(*n);
    }
    s.after = current;
}
pub fn file(path: &Path, bytes: u64, category: &str, success: bool) {
    let mut s = state().lock().unwrap();
    let result = (|| -> Result<()> {
        if s.counts.is_none() {
            s.counts = Some(Counts::new()?);
        }
        let category = if category == "Skipped" || GROUPS.contains(&category) {
            category
        } else {
            "Unknown"
        };
        s.counts
            .as_ref()
            .unwrap()
            .record(path, bytes, category, success)
    })();
    if let Err(error) = result {
        s.partial = true;
        s.warnings
            .insert(format!("Invocation accounting incomplete: {error}"));
    }
}
pub fn skip(path: &Path, bytes: u64) {
    file(path, bytes, "Skipped", true);
}
pub fn outcome(success: bool) {
    state().lock().unwrap().partial |= !success;
}
pub fn report(path: &Path) {
    state().lock().unwrap().report = Some(path.into());
}
pub fn summary(detailed: bool) -> String {
    let s = state().lock().unwrap();
    let totals = s.counts.as_ref().map(Counts::totals).transpose();
    let error = totals.as_ref().err();
    let rows = totals
        .as_ref()
        .ok()
        .and_then(|r| r.as_ref())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let (mut count, mut bytes, mut failed, mut skipped, mut skip_bytes) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    for (group, success, n, size) in rows {
        if group == "Skipped" {
            skipped += n;
            skip_bytes += size;
        } else if *success {
            count += n;
            bytes += size;
        } else {
            failed += n;
        }
    }
    let mut out=format!("\nTHIS INVOCATION — logical source bytes, each path counted once\nFiles processed: {count}\nTotal bytes processed: {bytes}\nFailed files: {failed}\nSkipped files: {skipped} ({skip_bytes} bytes)\n");
    if failed > 0 || s.partial || error.is_some() {
        out.push_str("Partial accounting: only observed work is included.\n");
    }
    if let Some(error) = error {
        out.push_str(&format!("WARNING: accounting query failed: {error}\n"));
    }
    for group in GROUPS {
        let (count, bytes) = rows
            .iter()
            .filter(|(g, ok, _, _)| g == group && *ok)
            .fold((0u64, 0u64), |(n, b), (_, _, count, bytes)| {
                (n + count, b + bytes)
            });
        out.push_str(&format!("{group}: {count} files, {bytes} bytes\n"));
    }
    out.push_str("\nSTATE STORAGE — logical file sizes (bytes); before -> after (signed change)\n");
    for label in ["State/", "Geoapify shared ledger/"] {
        let a: u64 = s
            .before
            .iter()
            .filter(|(k, _)| k.starts_with(label))
            .map(|(_, v)| v)
            .sum();
        let b: u64 = s
            .after
            .iter()
            .filter(|(k, _)| k.starts_with(label))
            .map(|(_, v)| v)
            .sum();
        out.push_str(&format!(
            "{}: {a} -> {b} ({:+})\n",
            label.trim_end_matches('/'),
            b as i128 - a as i128
        ));
    }
    let a: u64 = s.before.values().sum();
    let b: u64 = s.after.values().sum();
    out.push_str(&format!("Total state: {a} -> {b} ({:+})\nShared-ledger changes are observed and may include other invocations.\n",b as i128-a as i128));
    if detailed {
        for (path, observed) in &s.observed {
            let a = s.before.get(path).copied().unwrap_or(0);
            let b = s.after.get(path).copied().unwrap_or(0);
            let note = match (s.before.contains_key(path), s.after.contains_key(path)) {
                (false, false) => "created and removed",
                (false, true) => "created",
                (true, false) => "removed",
                _ => "retained",
            };
            out.push_str(&format!(
                "{path}: {a} -> {b} ({:+}); {note}; largest observed {observed}\n",
                b as i128 - a as i128
            ));
        }
        out.push_str("Snapshots do not measure peak disk use or unobserved short-lived journal files. Archive data and reports outside state are excluded.\n");
    }
    for warning in &s.warnings {
        out.push_str(&format!("WARNING: {warning}\n"));
    }
    out
}
pub fn publish() -> Result<()> {
    let report = state().lock().unwrap().report.clone();
    let Some(path) = report.filter(|p| p.is_file()) else {
        return Ok(());
    };
    let html = path.extension().is_some_and(|s| s == "html");
    let mut original = fs::File::open(&path)?;
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("report parent")?)?;
    let len = original.metadata()?.len();
    let mut closing = [0; 7];
    let has_closing = html && len >= 7 && {
        original.seek(SeekFrom::End(-7))?;
        original.read_exact(&mut closing)?;
        closing == *b"</html>"
    };
    original.seek(SeekFrom::Start(0))?;
    let base_len = if has_closing { len - 7 } else { len };
    let render = || {
        let text = summary(true);
        if html {
            format!(
                "<section><h2>Final invocation summary</h2><pre>{}</pre></section></html>",
                crate::report::escape(&text)
            )
        } else {
            text
        }
    };
    // A report inside state includes its own final length. Resolve the small
    // decimal-length fixed point before writing, without repeated publication.
    let state_key = {
        let s = state().lock().unwrap();
        s.roots
            .iter()
            .find(|(label, _)| label == "State")
            .and_then(|(_, root)| path.strip_prefix(root).ok())
            .map(|rel| format!("State/{}", rel.display()))
    };
    let mut rendered = render();
    if let Some(key) = state_key {
        let mut stable = false;
        for _ in 0..32 {
            let length = base_len + rendered.len() as u64;
            {
                let mut s = state().lock().unwrap();
                s.after.insert(key.clone(), length);
                s.observed.insert(key.clone(), length);
            }
            let next = render();
            if next.len() == rendered.len() {
                rendered = next;
                stable = true;
                break;
            }
            rendered = next;
        }
        anyhow::ensure!(stable, "state report size did not converge");
    }
    std::io::copy(&mut original.take(base_len), &mut tmp)?;
    tmp.write_all(rendered.as_bytes())?;
    tmp.as_file().sync_all()?;
    let expected = crate::fsops::hash(tmp.path())?;
    tmp.persist(&path)?;
    crate::fsops::sync_dir(path.parent().unwrap())?;
    anyhow::ensure!(
        crate::fsops::hash(&path)? == expected,
        "summary publication verification failed"
    );
    Ok(())
}

pub fn entry(e: &crate::model::Entry, success: bool) {
    file(
        &e.source,
        e.size,
        e.metadata
            .as_ref()
            .and_then(|m| m.content_category.as_deref())
            .unwrap_or("Unknown"),
        success,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disk_counts_replace_paths_and_scale_without_path_maps() {
        let counts = Counts::new().unwrap();
        for i in 0..500_000 {
            counts
                .record(Path::new(&format!("source/{i}")), 2, "Image", true)
                .unwrap();
        }
        counts
            .record(Path::new("source/0"), 3, "Video", false)
            .unwrap();
        counts
            .record(Path::new("source/1"), 4, "Skipped", true)
            .unwrap();
        let totals = counts.totals().unwrap();
        assert!(totals.contains(&("Image".into(), true, 499_998, 999_996)));
        assert!(totals.contains(&("Video".into(), false, 1, 3)));
        assert!(totals.contains(&("Skipped".into(), true, 1, 4)));
        let pages: i64 = counts
            .0
            .query_row("PRAGMA page_count", [], |r| r.get(0))
            .unwrap();
        assert!(pages > 512, "fixture must exceed the 2 MiB page cache");
    }
    #[test]
    fn categories_and_content_detection() {
        for (mime, want) in [
            ("image/jpeg", "Image"),
            ("video/mp4", "Video"),
            ("audio/mpeg", "Audio"),
            ("application/pdf", "Document"),
            (
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "Document",
            ),
            ("application/json", "Text"),
            ("text/csv", "Text"),
            ("application/zip", "Archive"),
            ("application/x-executable", "Other"),
            ("application/octet-stream", "Unknown"),
        ] {
            assert_eq!(category(mime), want);
        }
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("misleading.jpg");
        fs::write(&p, "plain text content\n").unwrap();
        let mut c = Classifier::default();
        assert_eq!(c.identify(&p), "Text");
        fs::write(&p, b"%PDF-1.4\n").unwrap();
        assert_eq!(c.identify(&p), "Document");
    }
}
