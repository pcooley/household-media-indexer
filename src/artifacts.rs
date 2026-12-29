//! Registered managed artifacts. Reports and arbitrary user files are never inferred disposable.
use crate::{capacity, fsops};
use anyhow::{ensure, Context, Result};
use clap::{Args, Subcommand, ValueEnum};
use fs2::FileExt;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::{fs::MetadataExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ValueEnum, PartialEq, Eq)]
pub enum Class {
    Report,
    BuildCache,
    TestData,
    TestOutput,
    Download,
    Log,
    Baseline,
    Diagnostic,
    Snapshot,
    Database,
    Kept,
}
impl Class {
    fn compressible(self) -> bool {
        matches!(
            self,
            Self::TestData
                | Self::TestOutput
                | Self::Download
                | Self::Log
                | Self::Baseline
                | Self::Diagnostic
                | Self::Snapshot
        )
    }
    fn disposable(self) -> bool {
        matches!(self, Self::BuildCache | Self::TestOutput)
    }
}
#[derive(Args)]
pub struct Options {
    /// Explicit managed root; register ownership before any replacement or deletion.
    #[arg(long)]
    pub root: PathBuf,
    #[command(subcommand)]
    pub command: Action,
}
#[derive(Subcommand)]
pub enum Action {
    Status,
    Configure {
        #[arg(long)]
        target_gib: Option<u64>,
        #[arg(long)]
        reserve_gib: Option<u64>,
    },
    /// Declare ownership/class. --managed-access acknowledges readers must use the artifact CLI.
    Register {
        path: PathBuf,
        #[arg(long, value_enum)]
        class: Class,
        #[arg(long)]
        managed_access: bool,
    },
    /// Read-only preview by default; --apply removes only registered disposable artifacts.
    Cleanup {
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        all_disposable: bool,
    },
    /// Compress registered inactive artifacts after verified round-trip, never reports.
    Migrate {
        #[arg(long)]
        apply: bool,
    },
    /// Run a consumer with a temporary decoded path as its final argument; no shell expansion.
    Extract {
        path: PathBuf,
        #[arg(long)]
        keep: bool,
        #[arg(long, required_unless_present = "keep")]
        program: Option<String>,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Hold the managed lease for a build/test, cleaning eligible caches before and afterward.
    Run {
        #[arg(long)]
        program: String,
        #[arg(long, default_value_t = 5)]
        peak_gib: u64,
        /// Declare reproducible generated files; failures protect them as diagnostics.
        #[arg(long)]
        test_output: Vec<PathBuf>,
        #[arg(last = true)]
        args: Vec<String>,
    },
}
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    path: String,
    class: Class,
    managed_access: bool,
    stamp: String,
    evaluated: Option<String>,
    registered: String,
    #[serde(default)]
    last_used: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Encoding {
    pub version: u32,
    pub length: u64,
    pub sha256: String,
    pub encoded_length: u64,
    pub encoded_sha256: String,
    pub filesystem: crate::filemeta::FileMetadata,
}
#[derive(Serialize, Deserialize)]
struct Config {
    target: u64,
    reserve: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            target: 5 * capacity::GIB,
            reserve: capacity::RESERVE,
        }
    }
}
struct Store {
    root: PathBuf,
    dir: PathBuf,
    db: Connection,
    config: Config,
    _lock: fs::File,
}
struct Records<'a> {
    db: &'a Connection,
    after: (String, String),
    pending: std::vec::IntoIter<Record>,
    done: bool,
}
impl Iterator for Records<'_> {
    type Item = Result<Record>;
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(r) = self.pending.next() {
            return Some(Ok(r));
        }
        if self.done {
            return None;
        }
        let page = (|| -> Result<Vec<Record>> {
            let mut q=self.db.prepare("SELECT data FROM artifacts WHERE (COALESCE(json_extract(data,'$.last_used'),json_extract(data,'$.registered')),path)>(?1,?2) ORDER BY COALESCE(json_extract(data,'$.last_used'),json_extract(data,'$.registered')),path LIMIT 100")?;
            let r = q
                .query_map(params![self.after.0, self.after.1], |r| {
                    r.get::<_, String>(0)
                })?
                .map(|r| Ok(serde_json::from_str(&r?)?))
                .collect();
            r
        })();
        match page {
            Ok(rows) => {
                if let Some(last) = rows.last() {
                    self.after = (last.last_used.clone(), last.path.clone());
                    self.pending = rows.into_iter();
                    self.next()
                } else {
                    self.done = true;
                    None
                }
            }
            Err(e) => {
                self.done = true;
                Some(Err(e))
            }
        }
    }
}
fn manifest_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(".artifact.json");
    s.into()
}
fn encoded_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(".zst");
    s.into()
}
fn excluded(p: &Path) -> bool {
    let name = p
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    matches!(
        p.extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "html" | "htm" | "pdf" | "md" | "sqlite" | "db"
    ) || name.contains("report")
        || name.ends_with("-wal")
        || name.ends_with("-shm")
        || name.ends_with("-journal")
}
fn measured(p: &Path) -> Result<(u64, u64)> {
    if !p.exists() {
        return Ok((0, 0));
    }
    let mut seen = std::collections::BTreeSet::new();
    let (mut logical, mut allocated) = (0, 0);
    for e in walkdir::WalkDir::new(p).follow_links(false) {
        let e = e?;
        let m = fs::symlink_metadata(e.path())?;
        ensure!(
            !m.file_type().is_symlink(),
            "symlink in registered artifact: {}",
            e.path().display()
        );
        if m.is_file() && seen.insert((m.dev(), m.ino())) {
            logical += m.len();
            allocated += m.blocks() * 512;
        }
    }
    Ok((logical, allocated))
}
struct Child(std::process::Child);
impl Drop for Child {
    fn drop(&mut self) {
        unsafe {
            libc::kill(-(self.0.id() as i32), libc::SIGKILL);
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
/// Decode to a bounded sink; compressed input never controls output allocation.
fn transform(
    input: &Path,
    out: &mut dyn Write,
    decode: bool,
    limit: u64,
    space: &Path,
    reserve: u64,
) -> Result<(u64, String)> {
    let mut command = Command::new("zstd");
    command.args(if decode {
        vec!["-q", "-d", "-c", "-M128MB"]
    } else {
        vec!["-q", "-3", "-T1", "-c", "--no-progress"]
    });
    command.process_group(0);
    let mut child = Child(
        command
            .stdin(fs::File::open(input)?)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("zstd is required for artifact compression/extraction")?,
    );
    let mut pipe = child.0.stdout.take().context("zstd output")?;
    let fd = pipe.as_raw_fd();
    unsafe {
        let f = libc::fcntl(fd, libc::F_GETFL);
        ensure!(
            f >= 0 && libc::fcntl(fd, libc::F_SETFL, f | libc::O_NONBLOCK) >= 0,
            "cannot configure compression pipe"
        );
    }
    let mut buf = [0u8; 65536];
    let mut hash = Sha256::new();
    let mut length = 0u64;
    let began = Instant::now();
    let mut checked = Instant::now();
    loop {
        crate::run::check()?;
        ensure!(
            began.elapsed() < Duration::from_secs(3600),
            "compression helper timeout"
        );
        if checked.elapsed() > Duration::from_secs(1) {
            capacity::check(space, reserve)?;
            checked = Instant::now();
        }
        match pipe.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                length = length
                    .checked_add(n as u64)
                    .context("decoded length overflow")?;
                ensure!(
                    length <= limit,
                    "decoded/output length exceeds bounded reservation"
                );
                out.write_all(&buf[..n])?;
                hash.update(&buf[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let mut poll = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                unsafe {
                    libc::poll(&mut poll, 1, 100);
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    loop {
        crate::run::check()?;
        ensure!(
            began.elapsed() < Duration::from_secs(3600),
            "compression helper timeout"
        );
        if let Some(status) = child.0.try_wait()? {
            ensure!(status.success(), "zstd failed or input is corrupt");
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok((length, format!("{:x}", hash.finalize())))
}
fn foreground(
    command: &mut Command,
    space: &Path,
    reserve: u64,
) -> Result<std::process::ExitStatus> {
    command.process_group(0);
    let mut child = Child(command.spawn()?);
    let mut checked = Instant::now();
    loop {
        crate::run::check()?;
        if checked.elapsed() > Duration::from_secs(1) {
            capacity::check(space, reserve)?;
            checked = Instant::now();
        }
        if let Some(status) = child.0.try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
fn verify(encoded: &Path, m: &Encoding, reserve: u64) -> Result<()> {
    ensure!(
        m.version == 1 && m.length <= capacity::TEMP_LIMIT,
        "unsupported artifact format or decoded size"
    );
    ensure!(
        fs::metadata(encoded)?.len() == m.encoded_length
            && fsops::hash(encoded)? == m.encoded_sha256,
        "encoded checksum mismatch"
    );
    let (len, hash) = transform(
        encoded,
        &mut std::io::sink(),
        true,
        m.length,
        encoded.parent().unwrap(),
        reserve,
    )?;
    ensure!(
        len == m.length && hash == m.sha256,
        "restored checksum/length mismatch"
    );
    Ok(())
}
/// Returns None below the 5% threshold. Original remains until caller publishes its reference.
pub fn encode(p: &Path, reserve: u64) -> Result<Option<Encoding>> {
    let meta = fs::symlink_metadata(p)?;
    ensure!(
        meta.is_file() && !meta.file_type().is_symlink() && meta.nlink() == 1,
        "compression requires an unshared regular file"
    );
    if meta.len() == 0 || meta.len() > capacity::TEMP_LIMIT {
        return Ok(None);
    }
    let parent = p.parent().context("artifact parent")?;
    let out = encoded_path(p);
    let manifest = manifest_path(p);
    if manifest.exists() {
        let m: Encoding = fsops::load(&manifest)?;
        verify(&out, &m, reserve)?;
        ensure!(
            fsops::hash(p)? == m.sha256,
            "original differs from interrupted compression"
        );
        return Ok(Some(m));
    }
    let pending = parent.join(format!(
        "{}.artifact.pending.json",
        p.file_name().unwrap().to_string_lossy()
    ));
    if pending.exists() {
        let m: Encoding = fsops::load(&pending)?;
        ensure!(m.sha256 == fsops::hash(p)?, "interrupted source changed");
        if out.exists() {
            verify(&out, &m, reserve)?;
            fsops::publish(&pending, &manifest)?;
            if pending.exists() {
                fs::remove_file(&pending)?;
            }
            return Ok(Some(m));
        }
        fs::remove_file(&pending)?;
    }
    ensure!(
        !out.exists(),
        "unpublished encoded file retained; inspect before retry: {}",
        out.display()
    );
    let peak = meta
        .len()
        .checked_add(meta.len() / 100 + 1024 * 1024)
        .context("compression bound overflow")?;
    let _capacity = capacity::reserve(parent, peak, peak, reserve)?;
    let stamp = fsops::stamp(p)?;
    let hash = fsops::hash(p)?;
    let filesystem = crate::filemeta::read(p)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    let (encoded_length, encoded_sha256) = transform(p, &mut tmp, false, peak, parent, reserve)?;
    let m = Encoding {
        version: 1,
        length: meta.len(),
        sha256: hash,
        encoded_length,
        encoded_sha256,
        filesystem,
    };
    let bytes = serde_json::to_vec_pretty(&m)?;
    if (encoded_length + bytes.len() as u64) as u128 * 100 > meta.len() as u128 * 95 {
        return Ok(None);
    }
    tmp.as_file().sync_all()?;
    verify(tmp.path(), &m, reserve)?;
    ensure!(
        fsops::stamp(p)? == stamp,
        "artifact changed during compression"
    );
    let mut mt = tempfile::NamedTempFile::new_in(parent)?;
    mt.write_all(&bytes)?;
    mt.as_file().sync_all()?;
    mt.persist_noclobber(&pending)?;
    fsops::sync_dir(parent)?;
    tmp.persist_noclobber(&out)?;
    fsops::sync_dir(parent)?;
    fsops::publish(&pending, &manifest)?;
    if pending.exists() {
        fs::remove_file(&pending)?;
    }
    fsops::sync_dir(parent)?;
    Ok(Some(m))
}
/// RAII decoded file, usable by existing SQLite readers. Legacy plain input needs no scratch.
pub struct Readable {
    pub path: PathBuf,
    _temp: Option<tempfile::NamedTempFile>,
    _capacity: Option<capacity::Lease>,
}
impl AsRef<Path> for Readable {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}
pub fn readable(encoded: &Path, m: &Encoding, scratch: &Path, reserve: u64) -> Result<Readable> {
    let lease = capacity::reserve(scratch, m.length, m.length, reserve)?;
    verify(encoded, m, reserve)?;
    let mut tmp = tempfile::NamedTempFile::new_in(scratch)?;
    let (n, h) = transform(encoded, &mut tmp, true, m.length, scratch, reserve)?;
    ensure!(n == m.length && h == m.sha256, "decoded artifact mismatch");
    crate::filemeta::restore(tmp.path(), &m.filesystem)?;
    Ok(Readable {
        path: tmp.path().to_path_buf(),
        _temp: Some(tmp),
        _capacity: Some(lease),
    })
}
pub fn plain(path: PathBuf) -> Readable {
    Readable {
        path,
        _temp: None,
        _capacity: None,
    }
}
impl Store {
    fn open(root: &Path) -> Result<Self> {
        let root = fs::canonicalize(root)?;
        let dir = root.join(".family-archive-artifacts");
        fs::create_dir_all(&dir)?;
        ensure!(
            !fs::symlink_metadata(&dir)?.file_type().is_symlink(),
            "symlink artifact registry"
        );
        let lock = fsops::lock(&dir)?;
        let db = crate::db::connect(&dir.join("registry.sqlite"))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS artifacts(path TEXT PRIMARY KEY,data TEXT NOT NULL);CREATE TABLE IF NOT EXISTS events(at TEXT NOT NULL,action TEXT NOT NULL,path TEXT NOT NULL,bytes INTEGER NOT NULL);CREATE TABLE IF NOT EXISTS settings(data TEXT NOT NULL);")?;
        let config = db
            .query_row("SELECT data FROM settings LIMIT 1", [], |r| {
                r.get::<_, String>(0)
            })
            .ok()
            .map(|s| serde_json::from_str(&s))
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            root,
            dir,
            db,
            config,
            _lock: lock,
        })
    }
    fn path(&self, relative: &str) -> Result<PathBuf> {
        fsops::safe(&self.root, relative)
    }
    fn records(&self) -> Result<Records<'_>> {
        Ok(Records {
            db: &self.db,
            after: (String::new(), String::new()),
            pending: Vec::new().into_iter(),
            done: false,
        })
    }
    fn save(&self, r: &Record) -> Result<()> {
        self.db.execute(
            "INSERT INTO artifacts VALUES(?,?) ON CONFLICT(path) DO UPDATE SET data=excluded.data",
            params![r.path, serde_json::to_string(r)?],
        )?;
        Ok(())
    }
    fn event(&self, action: &str, path: &str, bytes: u64) -> Result<()> {
        self.db.execute(
            "INSERT INTO events VALUES(?,?,?,?)",
            params![crate::model::now(), action, path, i64::try_from(bytes)?],
        )?;
        Ok(())
    }
    fn register(&self, path: &Path, class: Class, access: bool) -> Result<()> {
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        };
        ensure!(
            !path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir)),
            "path traversal prohibited"
        );
        ensure!(
            !fs::symlink_metadata(&path)?.file_type().is_symlink(),
            "cannot register symlink"
        );
        let path = fs::canonicalize(path)?;
        let relative = path
            .strip_prefix(&self.root)
            .context("artifact outside managed root")?;
        let p = self.path(&fsops::path_string(relative)?)?;
        ensure!(
            !relative.as_os_str().is_empty() && !p.starts_with(&self.dir),
            "cannot register root or registry"
        );
        let m = fs::symlink_metadata(&p)?;
        ensure!(!m.file_type().is_symlink(), "cannot register a symlink");
        ensure!(
            !class.compressible() || m.is_file(),
            "register individual files for compression"
        );
        ensure!(
            !excluded(&p)
                || matches!(
                    class,
                    Class::Report | Class::Database | Class::Kept | Class::Snapshot
                ),
            "reports/databases cannot be registered as compressible/disposable data"
        );
        ensure!(
            class != Class::Snapshot,
            "snapshots are managed by the verified snapshot workflow"
        );
        for existing in self.records()? {
            let existing = existing?;
            let e = self.path(&existing.path)?;
            if e == p {
                ensure!(
                    existing.class == class,
                    "cannot change existing protection class"
                );
                continue;
            }
            ensure!(
                !e.starts_with(&p) && !p.starts_with(e),
                "overlapping registrations are not allowed"
            );
        }
        measured(&p)?;
        let stamp = if m.is_file() {
            fsops::stamp(&p)?
        } else {
            format!("directory:{}:{}", m.dev(), m.ino())
        };
        self.save(&Record {
            path: fsops::path_string(relative)?,
            class,
            managed_access: access,
            stamp,
            evaluated: None,
            registered: crate::model::now(),
            last_used: chrono::DateTime::<chrono::Utc>::from(m.modified()?).to_rfc3339(),
        })
    }
    fn cleanup(&self, apply: bool, all: bool) -> Result<()> {
        let records = self.records()?;
        let mut usage = 0u64;
        for r in records {
            let r = r?;
            if r.class.disposable() {
                let p = self.path(&r.path)?;
                usage += measured(&p)?.1
                    + measured(&encoded_path(&p))?.1
                    + measured(&manifest_path(&p))?.1;
            }
        }
        let records = self.records()?;
        for r in records {
            let r = r?;
            if !r.class.disposable() || (!all && usage <= self.config.target) {
                continue;
            }
            let p = self.path(&r.path)?;
            if !p.exists() {
                let encoded = encoded_path(&p);
                let manifest = manifest_path(&p);
                if encoded.exists() && manifest.exists() {
                    let m: Encoding = fsops::load(&manifest)?;
                    ensure!(
                        r.evaluated.as_deref() == Some(&m.sha256),
                        "compressed disposable identity differs from registry"
                    );
                    verify(&encoded, &m, self.config.reserve)?;
                    let allocated = measured(&encoded)?.1 + measured(&manifest)?.1;
                    println!(
                        "{} compressed {}: {allocated} allocated bytes",
                        if apply { "Remove" } else { "Would remove" },
                        r.path
                    );
                    if apply {
                        fs::remove_file(encoded)?;
                        fs::remove_file(manifest)?;
                        fsops::sync_dir(p.parent().unwrap())?;
                        self.event("cleanup-compressed", &r.path, allocated)?;
                        self.db
                            .execute("DELETE FROM artifacts WHERE path=?", [&r.path])?;
                    }
                    usage = usage.saturating_sub(allocated);
                }
                continue;
            }
            // Build caches only under recognized Cargo profiles; Cargo itself shares this lock.
            let _cargo = if r.class == Class::BuildCache {
                let parent = p.parent().context("build profile")?;
                let profile = if p.file_name().is_some_and(|n| n == "incremental") {
                    parent
                } else {
                    ensure!(
                        parent.file_name().is_some_and(|n| n == "incremental"),
                        "only registered Cargo incremental caches may be removed"
                    );
                    parent.parent().context("profile directory")?
                };
                ensure!(
                    profile
                        .file_name()
                        .is_some_and(|n| n == "debug" || n == "release"),
                    "unrecognized Cargo profile"
                );
                let f = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(profile.join(".cargo-lock"))?;
                f.try_lock_exclusive()
                    .context("Cargo is active; cleanup refused")?;
                Some(f)
            } else {
                None
            };
            let m = fs::symlink_metadata(&p)?;
            if m.is_file() {
                ensure!(
                    fsops::stamp(&p)? == r.stamp,
                    "registered disposable changed; reclassification required"
                );
            } else {
                ensure!(
                    format!("directory:{}:{}", m.dev(), m.ino()) == r.stamp,
                    "registered directory identity changed"
                );
            }
            let (_, allocated) = measured(&p)?;
            for e in walkdir::WalkDir::new(&p).follow_links(false) {
                let e = e?;
                ensure!(
                    !excluded(e.path()),
                    "protected report/database found inside disposable artifact"
                );
            }
            println!(
                "{} {}: {allocated} allocated bytes",
                if apply { "Remove" } else { "Would remove" },
                p.display()
            );
            if apply {
                if m.is_dir() {
                    fs::remove_dir_all(&p)?;
                } else {
                    fs::remove_file(&p)?;
                }
                fsops::sync_dir(p.parent().unwrap())?;
                self.event("cleanup", &r.path, allocated)?;
                self.db
                    .execute("DELETE FROM artifacts WHERE path=?", [&r.path])?;
            }
            usage = usage.saturating_sub(allocated);
        }
        println!(
            "Disposable usage {}: {usage}; cleanup target: {}",
            if apply {
                "after cleanup"
            } else {
                "after proposed cleanup"
            },
            self.config.target
        );
        Ok(())
    }
    fn migrate(&self, apply: bool) -> Result<()> {
        for r in self.records()? {
            let mut r = r?;
            if !r.class.compressible() {
                continue;
            }
            let p = self.path(&r.path)?;
            if !r.managed_access {
                println!(
                    "Retain {}: readers/links not migrated to managed access",
                    r.path
                );
                continue;
            }
            if !p.exists() {
                continue;
            }
            ensure!(!excluded(&p), "report/database compression prohibited");
            ensure!(fsops::stamp(&p)? == r.stamp, "registered artifact changed");
            let h = fsops::hash(&p)?;
            if r.evaluated.as_deref() == Some(&h) && !manifest_path(&p).exists() {
                continue;
            }
            println!(
                "{} {}",
                if apply {
                    "Compress"
                } else {
                    "Would evaluate compression"
                },
                r.path
            );
            if apply {
                if let Some(m) = encode(&p, self.config.reserve)? {
                    ensure!(
                        fsops::stamp(&p)? == r.stamp && fsops::hash(&p)? == m.sha256,
                        "source changed before retirement"
                    );
                    r.evaluated = Some(m.sha256.clone());
                    self.save(&r)?;
                    fs::remove_file(&p)?;
                    fsops::sync_dir(p.parent().unwrap())?;
                    self.event(
                        "compressed",
                        &r.path,
                        m.length.saturating_sub(m.encoded_length),
                    )?;
                } else {
                    r.evaluated = Some(h);
                    self.save(&r)?;
                    self.event("below-threshold", &r.path, 0)?;
                }
            }
        }
        Ok(())
    }
    fn status(&self) -> Result<()> {
        println!("Managed root: {}\nCleanup target: {} bytes\nFree-space reserve: {} bytes\nAvailable: {} bytes\nUnregistered files: protected, outside managed cleanup scope",self.root.display(),self.config.target,self.config.reserve,fs2::available_space(&self.root)?);
        let (mut disposable, mut protected) = (0u64, 0u64);
        for row in self.records()? {
            let r = row?;
            let p = self.path(&r.path)?;
            let (logical, allocated) = measured(&p)?;
            let (encoded, enc_alloc) = measured(&encoded_path(&p))?;
            let (_, manifest) = measured(&manifest_path(&p))?;
            let total = allocated + enc_alloc + manifest;
            if r.class.disposable() {
                disposable += total;
            } else {
                protected += total;
            }
            println!(
                "{}",
                serde_json::to_string(
                    &serde_json::json!({"path":r.path,"class":r.class,"protected":!r.class.disposable(),"uncompressed_logical":logical,"encoded_bytes":encoded,"allocated_bytes":total,"managed_access":r.managed_access})
                )?
            );
        }
        println!("Registered disposable allocated bytes: {disposable}\nRegistered protected allocated bytes: {protected}\nActive reservations: shared filesystem leases; active operations hold the managed-root lock");
        Ok(())
    }
}
fn cargo_caches(root: &Path) -> Result<std::collections::BTreeSet<PathBuf>> {
    let mut paths = std::collections::BTreeSet::new();
    for profile in ["debug", "release"] {
        let dir = root.join("target").join(profile).join("incremental");
        if dir.is_dir() {
            for p in fs::read_dir(dir)? {
                let p = p?;
                if p.file_type()?.is_dir() {
                    paths.insert(p.path());
                }
            }
        }
    }
    Ok(paths)
}
pub fn execute(options: Options) -> Result<()> {
    let store = Store::open(&options.root)?;
    match options.command {
        Action::Status => store.status()?,
        Action::Configure {
            target_gib,
            reserve_gib,
        } => {
            let c = Config {
                target: target_gib
                    .unwrap_or(store.config.target / capacity::GIB)
                    .checked_mul(capacity::GIB)
                    .context("target overflow")?,
                reserve: reserve_gib
                    .unwrap_or(store.config.reserve / capacity::GIB)
                    .checked_mul(capacity::GIB)
                    .context("reserve overflow")?,
            };
            ensure!(c.target > 0 && c.reserve > 0, "budgets must be positive");
            store.db.execute("DELETE FROM settings", [])?;
            store.db.execute(
                "INSERT INTO settings VALUES(?)",
                [serde_json::to_string(&c)?],
            )?;
        }
        Action::Register {
            path,
            class,
            managed_access,
        } => store.register(&path, class, managed_access)?,
        Action::Cleanup {
            apply,
            all_disposable,
        } => store.cleanup(apply, all_disposable)?,
        Action::Migrate { apply } => store.migrate(apply)?,
        Action::Run {
            program,
            peak_gib,
            test_output,
            args,
        } => {
            store.cleanup(true, false)?;
            let bytes = peak_gib
                .checked_mul(capacity::GIB)
                .context("peak overflow")?;
            let lease = capacity::reserve(&store.root, bytes, 0, store.config.reserve)?;
            let previous_caches = cargo_caches(&store.root)?;
            let logs = store.root.join("managed-run-logs");
            fs::create_dir_all(&logs)?;
            let log = logs.join(format!("{}.log", uuid::Uuid::new_v4()));
            let output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&log)?;
            println!("Managed command output: {}", log.display());
            let result = foreground(
                Command::new(&program)
                    .args(&args)
                    .current_dir(&store.root)
                    .stdout(output.try_clone()?)
                    .stderr(output),
                &store.root,
                store.config.reserve,
            );
            drop(lease);
            let success = result.as_ref().is_ok_and(|s| s.success());
            store.register(
                &log,
                if success {
                    Class::Log
                } else {
                    Class::Diagnostic
                },
                true,
            )?;
            for p in test_output {
                let p = if p.is_absolute() {
                    p
                } else {
                    store.root.join(p)
                };
                if p.exists() {
                    store.register(
                        &p,
                        if success {
                            Class::TestOutput
                        } else {
                            Class::Diagnostic
                        },
                        true,
                    )?;
                }
            }
            if Path::new(&program)
                .file_name()
                .is_some_and(|p| p == "cargo")
                && store.root.join("Cargo.toml").is_file()
            {
                for p in cargo_caches(&store.root)?.difference(&previous_caches) {
                    if p.is_dir() {
                        store.register(p, Class::BuildCache, false)?;
                    }
                }
            }
            if success {
                store.migrate(true)?;
                store.cleanup(true, false)?;
            }
            ensure!(
                result?.success(),
                "managed command failed; diagnostics retained: {}",
                log.display()
            );
        }
        Action::Extract {
            path,
            keep,
            program,
            args,
        } => {
            let path = if path.is_absolute() {
                path
            } else {
                store.root.join(path)
            };
            let relative = fsops::path_string(
                path.strip_prefix(&store.root)
                    .context("outside managed root")?,
            )?;
            let p = store.path(&relative)?;
            ensure!(
                store
                    .records()?
                    .any(|r| r.is_ok_and(|r| r.path == relative)),
                "unregistered artifact"
            );
            let scratch = store.dir.join("extracted");
            fs::create_dir_all(&scratch)?;
            let mut readable = if p.exists() {
                plain(p.clone())
            } else {
                let m: Encoding = fsops::load(&manifest_path(&p))?;
                readable(&encoded_path(&p), &m, &scratch, store.config.reserve)?
            };
            if keep {
                let target = store.root.join(format!(
                    "kept-{}-{}",
                    uuid::Uuid::new_v4(),
                    p.file_name().unwrap().to_string_lossy()
                ));
                let metadata = crate::filemeta::read(&readable.path)?;
                let expected = fsops::hash(&readable.path)?;
                let len = fs::metadata(&readable.path)?.len();
                let mut copy_lease = None;
                if let Some(tmp) = readable._temp.take() {
                    tmp.persist_noclobber(&target)?;
                } else {
                    copy_lease = Some(capacity::reserve(
                        &store.root,
                        len,
                        len,
                        store.config.reserve,
                    )?);
                    fs::copy(&readable.path, &target)?;
                    crate::filemeta::restore(&target, &metadata)?;
                }
                ensure!(
                    fsops::hash(&target)? == expected
                        && crate::filemeta::read(&target)? == metadata,
                    "kept copy verification failed"
                );
                fs::File::open(&target)?.sync_all()?;
                fsops::sync_dir(&store.root)?;
                drop(copy_lease);
                store.register(&target, Class::Kept, false)?;
                println!("Kept readable copy: {}", target.display());
            } else {
                let program = program.context("consumer program required")?;
                ensure!(
                    !matches!(
                        Path::new(&program).file_name().and_then(|s| s.to_str()),
                        Some("open" | "xdg-open")
                    ),
                    "use --keep for detached graphical viewers"
                );
                let status = foreground(
                    Command::new(program).args(args).arg(&readable.path),
                    &store.root,
                    store.config.reserve,
                )?;
                ensure!(status.success(), "artifact consumer failed: {status}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn store() -> (tempfile::TempDir, Store) {
        let t = tempfile::tempdir().unwrap();
        let mut s = Store::open(t.path()).unwrap();
        s.config.reserve = 0;
        (t, s)
    }
    #[test]
    fn roundtrip_preserves_bytes_metadata_and_temporary_lifetime() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("data.json");
        let bytes = b"unicode and binary \0\xff repeated data\n".repeat(4000);
        fs::write(&p, &bytes).unwrap();
        let original = crate::filemeta::read(&p).unwrap();
        let m = encode(&p, 0).unwrap().unwrap();
        assert_eq!(fs::read(&p).unwrap(), bytes);
        assert!(m.encoded_length < m.length / 2);
        let decoded = readable(&encoded_path(&p), &m, t.path(), 0).unwrap();
        let temporary = decoded.path.clone();
        assert_eq!(fs::read(&temporary).unwrap(), bytes);
        assert_eq!(crate::filemeta::read(&temporary).unwrap(), original);
        drop(decoded);
        assert!(!temporary.exists());
    }
    #[test]
    fn threshold_and_empty_never_replace_original() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("noise");
        let mut b = Vec::new();
        for i in 0u32..4096 {
            b.extend_from_slice(&Sha256::digest(i.to_le_bytes()));
        }
        fs::write(&p, &b).unwrap();
        assert!(encode(&p, 0).unwrap().is_none());
        assert_eq!(fs::read(&p).unwrap(), b);
        fs::write(&p, []).unwrap();
        assert!(encode(&p, 0).unwrap().is_none());
    }
    #[test]
    fn reports_live_databases_and_unknown_files_are_protected() {
        let (t, s) = store();
        for name in ["report.txt", "photo.html", "catalog.sqlite"] {
            let p = t.path().join(name);
            fs::write(&p, b"keep").unwrap();
            assert!(s.register(&p, Class::TestOutput, true).is_err());
        }
        let p = t.path().join("unregistered.bin");
        fs::write(&p, b"keep").unwrap();
        s.cleanup(true, true).unwrap();
        assert!(p.exists());
        let p = t.path().join("photo.html");
        s.register(&p, Class::Report, false).unwrap();
        s.migrate(true).unwrap();
        s.cleanup(true, true).unwrap();
        assert!(p.exists());
    }
    #[test]
    fn migration_requires_managed_readers_and_is_idempotent() {
        let (t, s) = store();
        let p = t.path().join("data.json");
        fs::write(&p, b"abc".repeat(10000)).unwrap();
        s.register(&p, Class::TestData, false).unwrap();
        s.migrate(true).unwrap();
        assert!(p.exists());
        s.register(&p, Class::TestData, true).unwrap();
        s.migrate(true).unwrap();
        assert!(!p.exists());
        assert!(encoded_path(&p).exists());
        s.migrate(true).unwrap();
        s.cleanup(true, true).unwrap();
        assert!(encoded_path(&p).exists());
    }
    #[test]
    fn compressed_disposable_cleanup_has_preview_and_reclaims_only_registered_pair() {
        let (t, s) = store();
        let p = t.path().join("output.json");
        fs::write(&p, b"abc".repeat(10000)).unwrap();
        s.register(&p, Class::TestOutput, true).unwrap();
        s.migrate(true).unwrap();
        s.cleanup(false, true).unwrap();
        assert!(encoded_path(&p).exists());
        s.cleanup(true, true).unwrap();
        assert!(!encoded_path(&p).exists());
        assert!(!manifest_path(&p).exists());
    }
    #[test]
    fn cargo_lock_prevents_cleanup_and_unlocked_cache_is_reproducible() {
        let (t, s) = store();
        let profile = t.path().join("target/debug");
        let p = profile.join("incremental");
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("cache.o"), b"rebuildable").unwrap();
        let lock = fs::File::create(profile.join(".cargo-lock")).unwrap();
        lock.try_lock_exclusive().unwrap();
        s.register(&p, Class::BuildCache, false).unwrap();
        assert!(s.cleanup(true, true).is_err());
        assert!(p.exists());
        drop(lock);
        s.cleanup(true, true).unwrap();
        assert!(!p.exists());
    }
    #[test]
    fn corrupt_frame_and_wrong_decoded_bound_are_rejected() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("data");
        fs::write(&p, b"abc".repeat(10000)).unwrap();
        let mut m = encode(&p, 0).unwrap().unwrap();
        m.length = 1;
        assert!(readable(&encoded_path(&p), &m, t.path(), 0).is_err());
        let m: Encoding = fsops::load(&manifest_path(&p)).unwrap();
        fs::write(encoded_path(&p), b"broken").unwrap();
        assert!(readable(&encoded_path(&p), &m, t.path(), 0).is_err());
        assert!(p.exists());
    }
    #[test]
    fn symlinks_traversal_and_nested_registrations_are_refused() {
        use std::os::unix::fs::symlink;
        let (t, s) = store();
        let outside = tempfile::NamedTempFile::new().unwrap();
        symlink(outside.path(), t.path().join("link")).unwrap();
        assert!(s
            .register(Path::new("link"), Class::TestData, true)
            .is_err());
        assert!(s
            .register(Path::new("../escape"), Class::TestData, true)
            .is_err());
        assert!(s.register(t.path(), Class::BuildCache, false).is_err());
    }
    #[test]
    fn active_root_lease_blocks_other_store() {
        let (t, _s) = store();
        assert!(Store::open(t.path()).is_err());
    }
    #[test]
    fn changed_source_and_low_space_leave_original_usable() {
        let (t, mut s) = store();
        let p = t.path().join("data");
        fs::write(&p, b"abc".repeat(10000)).unwrap();
        s.register(&p, Class::TestData, true).unwrap();
        s.config.reserve = u64::MAX;
        assert!(s.migrate(true).is_err());
        assert!(p.exists());
        s.config.reserve = 0;
        fs::write(&p, b"new").unwrap();
        assert!(s.migrate(true).is_err());
        assert_eq!(fs::read(p).unwrap(), b"new");
    }
    #[test]
    fn pending_publication_can_be_finished_without_recompression() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("data");
        fs::write(&p, b"abc".repeat(10000)).unwrap();
        let m = encode(&p, 0).unwrap().unwrap();
        fs::rename(
            manifest_path(&p),
            t.path().join("data.artifact.pending.json"),
        )
        .unwrap();
        let resumed = encode(&p, 0).unwrap().unwrap();
        assert_eq!(m.sha256, resumed.sha256);
        assert!(manifest_path(&p).exists());
    }
}
