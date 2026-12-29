//! Durable coordinate-only queue, serviced independently of the file-processing pool.
use crate::{location, model::Metadata};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub fn open(state: &Path) -> Result<Connection> {
    let path = state.join("location-cache.sqlite");
    if let Ok(m) = std::fs::symlink_metadata(&path) {
        ensure!(!m.file_type().is_symlink(), "symlink location cache");
    }
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA journal_mode=WAL;PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS locations(id INTEGER PRIMARY KEY,latitude REAL NOT NULL,longitude REAL NOT NULL,label TEXT NOT NULL,provider TEXT NOT NULL,attribution TEXT NOT NULL,looked_up_at TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS location_latitude ON locations(provider,latitude);
        CREATE TABLE IF NOT EXISTS location_details(id INTEGER PRIMARY KEY,details TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS requests(key TEXT PRIMARY KEY,latitude REAL NOT NULL,longitude REAL NOT NULL,status TEXT NOT NULL DEFAULT 'pending',lookup_id INTEGER,error TEXT,updated_at INTEGER NOT NULL DEFAULT 0,attempted_run TEXT NOT NULL DEFAULT '');
        CREATE INDEX IF NOT EXISTS request_work ON requests(status,attempted_run);
        CREATE TABLE IF NOT EXISTS batches(batch TEXT NOT NULL,key TEXT NOT NULL,PRIMARY KEY(batch,key));")?;
    Ok(db)
}
pub fn merge_locations(from: &Connection, to: &Connection) -> Result<()> {
    let mut q=from.prepare("SELECT l.latitude,l.longitude,l.label,l.provider,l.attribution,l.looked_up_at,d.details FROM locations l LEFT JOIN location_details d ON d.id=l.id WHERE provider='Geoapify' ORDER BY l.id")?;
    for row in q.query_map([], |r| {
        Ok((
            r.get::<_, f64>(0)?,
            r.get::<_, f64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<String>>(6)?,
        ))
    })? {
        let (lat, lon, label, provider, attribution, at, details) = row?;
        let tx = to.unchecked_transaction()?;
        let id:Option<i64>=tx.query_row("SELECT id FROM locations WHERE latitude=? AND longitude=? AND provider=? AND looked_up_at=? AND label=? LIMIT 1",params![lat,lon,provider,at,label],|r|r.get(0)).optional()?;
        let id = if let Some(id) = id {
            id
        } else {
            tx.execute("INSERT INTO locations(latitude,longitude,label,provider,attribution,looked_up_at) VALUES(?,?,?,?,?,?)",params![lat,lon,label,provider,attribution,at])?;
            tx.last_insert_rowid()
        };
        if let Some(details) = details {
            tx.execute(
                "INSERT OR IGNORE INTO location_details VALUES(?,?)",
                params![id, details],
            )?;
        }
        tx.commit()?;
    }
    Ok(())
}
fn coordinate_key(lat: f64, lon: f64) -> String {
    format!(
        "{}:{}",
        if lat == 0. { 0. } else { lat },
        if lon == 0. { 0. } else { lon }
    )
}
#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Summary {
    pub unique: i64,
    pub cached: i64,
    pub no_match: i64,
    pub pending: i64,
    pub attempts: usize,
    pub error: Option<String>,
    #[serde(default)]
    pub deferred_reasons: Vec<(String, i64)>,
}
pub fn summary(db: &Connection, batch: &str) -> Result<Summary> {
    Ok(db.query_row("SELECT COUNT(*),COALESCE(SUM(status='complete'),0),COALESCE(SUM(status='no-match'),0),COALESCE(SUM(status='pending'),0) FROM requests WHERE key IN (SELECT key FROM batches WHERE batch=?)",[batch],|r|Ok(Summary{unique:r.get(0)?,cached:r.get(1)?,no_match:r.get(2)?,pending:r.get(3)?,..Default::default()}))?)
}
pub struct Worker {
    db: Connection,
    batch: String,
    wake: mpsc::SyncSender<()>,
    done: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Result<usize>>>,
}
impl Worker {
    pub fn start(state: &Path, batch: &str, offline: bool, limit: usize) -> Result<Self> {
        let db = open(state)?;
        if state.join("catalog.sqlite").exists() {
            let catalog = Connection::open_with_flags(
                state.join("catalog.sqlite"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            merge_locations(&catalog, &db)?;
        }
        db.execute(
            "UPDATE requests SET status='pending' WHERE status='no-match' AND updated_at<?",
            [chrono::Utc::now().timestamp() - 30 * 86400],
        )?;
        let worker_db = open(state)?;
        let (wake, receiver) = mpsc::sync_channel(1);
        let done = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let finished = done.clone();
        let cancelled = stop.clone();
        let id = uuid::Uuid::new_v4().to_string();
        let handle = thread::spawn(move || {
            let mut lookup = location::Lookup::new(offline, limit)?;
            work(
                &worker_db,
                &id,
                &finished,
                &cancelled,
                &receiver,
                |db, lat, lon| lookup.resolve(db, lat, lon),
            )?;
            Ok(lookup.used())
        });
        Ok(Self {
            db,
            batch: batch.into(),
            wake,
            done,
            stop,
            handle: Some(handle),
        })
    }
    pub fn enqueue(&self, m: &Metadata) -> Result<()> {
        let (Some(lat), Some(lon)) = (m.latitude, m.longitude) else {
            return Ok(());
        };
        ensure!(
            lat.is_finite()
                && lon.is_finite()
                && (-90.0..=90.0).contains(&lat)
                && (-180.0..=180.0).contains(&lon),
            "invalid location coordinates"
        );
        let key = coordinate_key(lat, lon);
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO requests(key,latitude,longitude) VALUES(?,?,?)",
            params![key, lat, lon],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO batches VALUES(?,?)",
            params![self.batch, key],
        )?;
        tx.commit()?;
        let _ = self.wake.try_send(()); // Coalesce notifications; queued work lives in SQLite.
        Ok(())
    }
    pub fn finish(mut self) -> Result<Summary> {
        crate::accounting::observe();
        self.done.store(true, Ordering::Relaxed);
        let _ = self.wake.try_send(());
        let meter = crate::progress::Progress::new("Location cache", None);
        while !self.handle.as_ref().unwrap().is_finished() {
            if crate::run::cancelled() {
                self.stop.store(true, Ordering::Relaxed);
            }
            meter.operation("Completing queued lookups", Path::new(""));
            thread::sleep(Duration::from_millis(100));
        }
        let outcome = self
            .handle
            .take()
            .unwrap()
            .join()
            .map_err(|_| anyhow::anyhow!("location worker panicked"))?;
        let mut result = summary(&self.db, &self.batch)?;
        match outcome {
            Ok(n) => result.attempts = n,
            Err(e) => result.error = Some(e.to_string()),
        }
        let mut reasons=self.db.prepare("SELECT error,COUNT(*) FROM requests WHERE status='pending' AND error IS NOT NULL AND key IN (SELECT key FROM batches WHERE batch=?) GROUP BY error ORDER BY error")?;
        result.deferred_reasons = reasons
            .query_map([&self.batch], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        meter.finish();
        Ok(result)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.wake.try_send(());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
fn work<F>(
    db: &Connection,
    run: &str,
    done: &AtomicBool,
    stop: &AtomicBool,
    receiver: &mpsc::Receiver<()>,
    mut resolve: F,
) -> Result<()>
where
    F: FnMut(&Connection, f64, f64) -> Result<Option<(i64, String)>>,
{
    loop {
        if stop.load(Ordering::Relaxed) || crate::run::cancelled() {
            break;
        }
        let next:Option<(String,f64,f64)>=db.query_row("SELECT key,latitude,longitude FROM requests WHERE status='pending' AND attempted_run<>? ORDER BY rowid LIMIT 1",[run],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let Some((key, lat, lon)) = next else {
            if done.load(Ordering::Relaxed) {
                break;
            }
            let _ = receiver.recv_timeout(Duration::from_millis(100));
            continue;
        };
        db.execute(
            "UPDATE requests SET attempted_run=? WHERE key=?",
            params![run, key],
        )?;
        let outcome = resolve(db, lat, lon);
        match outcome {
            Ok(Some((id, _))) => {
                db.execute("UPDATE requests SET status='complete',lookup_id=?,error=NULL,updated_at=? WHERE key=?",params![id,chrono::Utc::now().timestamp(),key])?;
            }
            Ok(None) => {
                db.execute(
                    "UPDATE requests SET status='no-match',error=NULL,updated_at=? WHERE key=?",
                    params![chrono::Utc::now().timestamp(), key],
                )?;
            }
            Err(e) => {
                db.execute(
                    "UPDATE requests SET error=?,updated_at=? WHERE key=?",
                    params![e.to_string(), chrono::Utc::now().timestamp(), key],
                )?;
            }
        }
    }
    Ok(())
}
/// Explicitly make negative results eligible again without removing positive
/// cache history or user corrections. Offline refresh only queues work.
pub fn refresh_no_match(state: &Path) -> Result<()> {
    let db = open(state)?;
    db.execute("UPDATE requests SET status='pending',error=NULL,attempted_run='',updated_at=0 WHERE status='no-match'",[])?;
    if state.join("catalog.sqlite").exists() {
        let cat = crate::catalog::Catalog::open(state)?;
        cat.db.execute("UPDATE content SET location_status='pending',last_error=NULL WHERE location_status='no-match'",[])?;
    }
    Ok(())
}
pub fn retry(state: &Path, offline: bool, limit: usize) -> Result<()> {
    let worker = Worker::start(state, "retry", offline, limit)?;
    worker.db.execute(
        "INSERT OR IGNORE INTO batches SELECT 'retry',key FROM requests",
        [],
    )?;
    let result = worker.finish()?;
    println!(
        "Location cache: {} cached, {} no match, {} pending; {} outbound attempts; {}",
        result.cached,
        result.no_match,
        result.pending,
        result.attempts,
        result
            .error
            .as_deref()
            .unwrap_or("remaining work retained for later runs")
    );
    for (reason, count) in &result.deferred_reasons {
        println!("Locations deferred: {count} ({reason})");
    }
    if result.error.is_none() && state.join("catalog.sqlite").exists() {
        location::enrich(
            &crate::catalog::Catalog::open(state)?,
            state,
            offline,
            limit.saturating_sub(result.attempts),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn gps(lat: f64) -> Metadata {
        Metadata {
            latitude: Some(lat),
            longitude: Some(10.),
            ..Default::default()
        }
    }
    #[test]
    fn explicit_refresh_only_requeues_negative_results() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path()).unwrap();
        for (key, status) in [("a", "no-match"), ("b", "complete"), ("c", "pending")] {
            db.execute("INSERT INTO requests(key,latitude,longitude,status,attempted_run,updated_at) VALUES(?,0,0,?,'old',123)",params![key,status]).unwrap();
        }
        refresh_no_match(dir.path()).unwrap();
        let row: (String, String, i64) = db
            .query_row(
                "SELECT status,attempted_run,updated_at FROM requests WHERE key='a'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, ("pending".into(), "".into(), 0));
        let status: String = db
            .query_row("SELECT status FROM requests WHERE key='b'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "complete");
        assert!(!dir.path().join("catalog.sqlite").exists());
    }
    #[test]
    fn offline_queue_persists_and_reuses_nearby_cache() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path(), "first", true, 20).unwrap();
        worker.enqueue(&gps(50.)).unwrap();
        worker.enqueue(&gps(50.)).unwrap();
        let first = worker.finish().unwrap();
        assert_eq!((first.unique, first.pending, first.attempts), (1, 1, 0));
        let db = open(dir.path()).unwrap();
        db.execute("INSERT INTO locations VALUES(1,50.0001,10,'Test City','Geoapify','Test attribution','2026-10-11')", []).unwrap();
        let worker = Worker::start(dir.path(), "second", true, 20).unwrap();
        worker.enqueue(&gps(50.)).unwrap();
        let second = worker.finish().unwrap();
        assert_eq!((second.cached, second.pending, second.attempts), (1, 0, 0));
        assert!(!dir.path().join("catalog.sqlite").exists());
    }
    #[test]
    fn slow_lookup_does_not_hold_producer_database_lock() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path()).unwrap();
        db.execute(
            "INSERT INTO requests(key,latitude,longitude) VALUES('first',50,10)",
            [],
        )
        .unwrap();
        let worker_db = open(dir.path()).unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (_, wake_rx) = mpsc::sync_channel(1);
        let handle = thread::spawn(move || {
            let mut calls = 0;
            work(
                &worker_db,
                "test",
                &AtomicBool::new(true),
                &AtomicBool::new(false),
                &wake_rx,
                |_, _, _| {
                    calls += 1;
                    if calls == 1 {
                        started_tx.send(()).unwrap();
                        release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                    }
                    Ok(None)
                },
            )
            .unwrap();
            calls
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        db.busy_timeout(Duration::from_millis(250)).unwrap();
        let inserted = db.execute(
            "INSERT INTO requests(key,latitude,longitude) VALUES('second',51,10)",
            [],
        );
        release_tx.send(()).unwrap();
        assert_eq!(handle.join().unwrap(), 2);
        inserted.unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM requests WHERE status='no-match'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);
    }
}
