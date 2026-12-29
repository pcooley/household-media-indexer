//! One record per process invocation, with a suspend-inclusive clock on macOS.
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
};

static CANCELLED: AtomicBool = AtomicBool::new(false);
static RUN: OnceLock<Mutex<Run>> = OnceLock::new();
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub started: String,
    pub stopped: Option<String>,
    pub elapsed_seconds: Option<f64>,
    pub status: String,
    pub last_activity: String,
}
struct Run {
    record: Record,
    start: f64,
    checkpoint: f64,
    job: Option<PathBuf>,
    _state_lock: Option<std::fs::File>,
}
extern "C" fn cancel(_: libc::c_int) {
    CANCELLED.store(true, Ordering::Relaxed);
}
#[allow(deprecated)]
fn clock() -> f64 {
    #[cfg(target_os = "macos")]
    unsafe {
        unsafe extern "C" {
            fn mach_continuous_time() -> u64;
        }
        let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
        libc::mach_timebase_info(&mut info);
        mach_continuous_time() as f64 * info.numer as f64 / info.denom as f64 / 1e9
    }
    #[cfg(not(target_os = "macos"))]
    {
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_secs_f64()
    }
}
pub fn start() {
    unsafe {
        libc::signal(libc::SIGINT, cancel as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, cancel as *const () as libc::sighandler_t);
    }
    let now = chrono::Local::now().to_rfc3339();
    let _ = RUN.set(Mutex::new(Run {
        record: Record {
            id: uuid::Uuid::new_v4().to_string(),
            started: now.clone(),
            stopped: None,
            elapsed_seconds: None,
            status: "running".into(),
            last_activity: now,
        },
        start: clock(),
        checkpoint: clock(),
        job: None,
        _state_lock: None,
    }));
}
fn write(run: &Run) -> Result<()> {
    if let Some(path) = run.job.as_ref().filter(|p| p.exists()) {
        let db = crate::db::connect(path)?;
        db.execute(
            "INSERT INTO invocations VALUES(?,?) ON CONFLICT(id) DO UPDATE SET data=excluded.data",
            rusqlite::params![run.record.id, serde_json::to_string(&run.record)?],
        )?;
    }
    Ok(())
}
pub fn attach(path: &std::path::Path) -> Result<()> {
    let Some(run) = RUN.get() else { return Ok(()) };
    let mut run = run.lock().unwrap();
    if run.job.as_deref() == Some(path) {
        return Ok(());
    }
    let db = crate::db::connect(path)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS invocations(id TEXT PRIMARY KEY,data TEXT NOT NULL)",
    )?;
    let mut q = db
        .prepare("SELECT id,data FROM invocations WHERE json_extract(data,'$.status')='running'")?;
    for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (id, json) = row?;
        let mut old: Record = serde_json::from_str(&json)?;
        old.status = "uncleanly interrupted".into();
        old.stopped = None;
        old.elapsed_seconds = None;
        eprintln!("Prior invocation {id}: uncleanly interrupted; last observed activity {}; exact stop time unknown.",old.last_activity);
        db.execute(
            "UPDATE invocations SET data=? WHERE id=?",
            rusqlite::params![serde_json::to_string(&old)?, id],
        )?;
    }
    run.job = Some(path.to_owned());
    write(&run)
}
pub fn check() -> Result<()> {
    if let Some(run) = RUN.get() {
        let mut run = run.lock().unwrap();
        if run.record.stopped.is_none() && clock() - run.checkpoint >= 5.0 {
            run.checkpoint = clock();
            run.record.last_activity = chrono::Local::now().to_rfc3339();
            write(&run)?;
        }
    }
    anyhow::ensure!(!cancelled(), "interrupted; progress retained for resume");
    Ok(())
}
pub fn cancelled() -> bool {
    CANCELLED.load(Ordering::Relaxed)
}
pub fn finish(success: bool) -> Result<Option<PathBuf>> {
    let Some(run) = RUN.get() else {
        return Ok(None);
    };
    let mut run = run.lock().unwrap();
    run.record.stopped = Some(chrono::Local::now().to_rfc3339());
    run.record.elapsed_seconds = Some(clock() - run.start);
    run.record.status = if cancelled() || run.record.status == "interrupted" {
        "interrupted"
    } else if success {
        "completed"
    } else {
        "failed"
    }
    .into();
    run.record.last_activity = run.record.stopped.clone().unwrap();
    write(&run)?;
    CANCELLED.store(false, Ordering::Relaxed);
    Ok(run.job.clone())
}
pub fn print_summary() {
    if let Some(run) = RUN.get() {
        let run = run.lock().unwrap();
        println!(
            "\nRun: {}\nStarted: {}\nStopped: {}\nElapsed: {}",
            run.record.status,
            human(&run.record.started),
            human(run.record.stopped.as_ref().unwrap()),
            duration(run.record.elapsed_seconds.unwrap())
        );
    }
}
pub fn hold_lock(lock: std::fs::File) {
    if let Some(run) = RUN.get() {
        run.lock().unwrap()._state_lock = Some(lock)
    }
}
pub fn human(s: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|t| t.format("%B %-d, %Y at %-I:%M:%S %p (UTC%:z)").to_string())
        .unwrap_or_else(|_| s.into())
}
pub fn duration(seconds: f64) -> String {
    let n = seconds.max(0.0) as u64;
    format!(
        "{} hours, {} minutes, {} seconds",
        n / 3600,
        n / 60 % 60,
        n % 60
    )
}
pub fn records(db: &rusqlite::Connection) -> Result<Vec<Record>> {
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='invocations')",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(vec![]);
    }
    let mut q = db.prepare("SELECT data FROM invocations ORDER BY rowid")?;
    let mut out = vec![];
    for row in q.query_map([], |r| r.get::<_, String>(0))? {
        out.push(serde_json::from_str(&row?)?)
    }
    Ok(out)
}
