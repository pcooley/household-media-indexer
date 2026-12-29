use crate::{catalog::Catalog, fsops, model::now};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
pub const ATTRIBUTION:&str="Powered by Geoapify (https://www.geoapify.com/); underlying datasource attribution retained in location_details";
const ENDPOINT: &str = "https://api.geoapify.com/v1/geocode/reverse";
fn config_dir() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("HOME").context("HOME unavailable")?)
            .join("Library/Application Support/FamilyArchive/geoapify"),
    )
}
pub fn configure(file: Option<&Path>) -> Result<()> {
    let Some(file) = file else {
        println!("Set GEOAPIFY_API_KEY in your environment, or use location-config --key-file PATH with a private file containing the key. No key is printed or stored in the catalog.");
        return Ok(());
    };
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let meta = fs::symlink_metadata(file)?;
    ensure!(
        meta.is_file() && meta.mode() & 0o077 == 0,
        "key file must be a regular private file (chmod 600)"
    );
    let key = fs::read_to_string(file)?;
    ensure!(!key.trim().is_empty(), "key file is empty");
    let dir = config_dir()?;
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    std::io::Write::write_all(&mut tmp, key.trim().as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join("api-key"))?;
    fsops::sync_dir(&dir)?;
    println!("Geoapify key configured privately; no request sent.");
    Ok(())
}
fn key() -> Result<Option<String>> {
    if let Ok(key) = std::env::var("GEOAPIFY_API_KEY") {
        return Ok((!key.trim().is_empty()).then(|| key.trim().into()));
    }
    let path = config_dir()?.join("api-key");
    if !path.exists() {
        return Ok(None);
    }
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(&path)?;
    ensure!(
        meta.is_file() && meta.mode() & 0o077 == 0,
        "Geoapify key file permissions are not private"
    );
    Ok(Some(fs::read_to_string(path)?.trim().into()))
}
pub fn distance_m(a: f64, b: f64, c: f64, d: f64) -> f64 {
    let lat = (c - a).to_radians();
    let lon = (d - b).to_radians();
    let v = (lat / 2.).sin().powi(2)
        + a.to_radians().cos() * c.to_radians().cos() * (lon / 2.).sin().powi(2);
    12_742_000. * v.clamp(0., 1.).sqrt().asin()
}
pub(crate) fn cached(
    db: &rusqlite::Connection,
    lat: f64,
    lon: f64,
) -> Result<Option<(i64, String)>> {
    let mut q=db.prepare("SELECT l.id,l.latitude,l.longitude,l.label,d.details FROM locations l LEFT JOIN location_details d ON d.id=l.id WHERE l.provider='Geoapify' AND l.latitude BETWEEN ? AND ? ORDER BY l.looked_up_at DESC,l.id")?;
    let mut best: Option<(f64, i64, String)> = None;
    let (mut country, mut region) = (None, None);
    let mut ambiguous = false;
    for row in q.query_map(params![lat - 0.0023, lat + 0.0023], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, f64>(1)?,
            r.get::<_, f64>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
        ))
    })? {
        let (id, a, b, label, details) = row?;
        let distance = distance_m(lat, lon, a, b);
        if distance > 250. {
            continue;
        }
        // Exact recorded lookup evidence wins even near an administrative border.
        if a == lat && b == lon {
            return Ok(Some((id, label)));
        }
        if let Some(details) = details.and_then(|d| serde_json::from_str::<Value>(&d).ok()) {
            for (field, known) in [("country", &mut country), ("state", &mut region)] {
                if let Some(value) = details["fields"][field]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                {
                    let value = value.trim().to_lowercase();
                    if known.as_ref().is_some_and(|old| old != &value) {
                        ambiguous = true;
                    } else {
                        *known = Some(value);
                    }
                }
            }
        }
        if best
            .as_ref()
            .is_none_or(|x| distance < x.0 || (distance == x.0 && id < x.1))
        {
            best = Some((distance, id, label));
        }
    }
    // Do not select an approximate label across known conflicting boundaries.
    Ok(if ambiguous {
        None
    } else {
        best.map(|(_, id, label)| (id, label))
    })
}
pub fn parse_response(v: &Value) -> Result<Option<(String, Value)>> {
    let results = v["results"]
        .as_array()
        .context("invalid Geoapify response")?;
    let Some(place) = results.first() else {
        return Ok(None);
    };
    let mut parts = vec![];
    for field in [
        "city",
        "town",
        "village",
        "island",
        "national_park",
        "state",
        "country",
    ] {
        if let Some(s) = place[field].as_str().filter(|s| !s.is_empty()) {
            if !parts.contains(&s) {
                parts.push(s)
            }
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    Ok(Some((parts.join(", "), place.clone())))
}
fn pause(seconds: f64) -> Result<()> {
    let end = std::time::Instant::now() + Duration::from_secs_f64(seconds.max(0.));
    while std::time::Instant::now() < end {
        crate::run::check()?;
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}
struct Ledger {
    db: rusqlite::Connection,
    _lock: fs::File,
}
impl Ledger {
    fn open() -> Result<Self> {
        let dir = config_dir()?;
        fs::create_dir_all(&dir)?;
        let lock = fsops::lock(&dir)?;
        let db = crate::db::connect(&dir.join("budget.sqlite"))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS attempts(at REAL NOT NULL);CREATE INDEX IF NOT EXISTS attempts_at ON attempts(at);CREATE TABLE IF NOT EXISTS pauses(key TEXT PRIMARY KEY,until REAL NOT NULL);")?;
        Ok(Self { db, _lock: lock })
    }
    fn authenticate(&self, key: &str) -> Result<()> {
        use sha2::{Digest, Sha256};
        let fingerprint = format!("{:x}", Sha256::digest(key.as_bytes()));
        self.db
            .execute_batch("CREATE TABLE IF NOT EXISTS credential(fingerprint TEXT)")?;
        let old: Option<String> = self
            .db
            .query_row("SELECT fingerprint FROM credential LIMIT 1", [], |r| {
                r.get(0)
            })
            .optional()?;
        if old.as_deref() != Some(&fingerprint) {
            let tx = self.db.unchecked_transaction()?;
            tx.execute("DELETE FROM credential", [])?;
            tx.execute("INSERT INTO credential VALUES(?)", [fingerprint])?;
            tx.execute("DELETE FROM pauses WHERE key='authentication'", [])?;
            tx.commit()?;
        }
        Ok(())
    }
    fn reserve(&self, at: f64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let n: i64 = tx.query_row(
            "SELECT COUNT(*) FROM attempts WHERE at>?",
            [at - 86400.],
            |r| r.get(0),
        )?;
        ensure!(
            n < 2500,
            "rolling 24-hour Geoapify budget exhausted; queued"
        );
        let until: f64 = tx.query_row("SELECT COALESCE(MAX(until),0) FROM pauses", [], |r| {
            r.get(0)
        })?;
        ensure!(at >= until, "Geoapify provider pause active; queued");
        let last: f64 =
            tx.query_row("SELECT COALESCE(MAX(at),0) FROM attempts", [], |r| r.get(0))?;
        ensure!(at - last >= 1., "Geoapify request spacing not yet elapsed");
        tx.execute("INSERT INTO attempts VALUES(?)", [at])?;
        tx.execute("DELETE FROM attempts WHERE at<=?", [at - 86400.])?;
        tx.commit()?;
        Ok(())
    }
    fn wait_spacing(&self) -> Result<()> {
        let last: f64 = self
            .db
            .query_row("SELECT COALESCE(MAX(at),0) FROM attempts", [], |r| r.get(0))?;
        let wait = last + 1. - epoch();
        ensure!(wait < 2., "system clock moved backwards; request deferred");
        if wait > 0. {
            pause(wait)?
        }
        Ok(())
    }
    fn defer(&self, until: f64) -> Result<()> {
        self.db.execute("INSERT INTO pauses VALUES('provider',?) ON CONFLICT(key) DO UPDATE SET until=MAX(until,excluded.until)",[until])?;
        Ok(())
    }
}
fn retry_after_until(value: &str, now: f64) -> Option<f64> {
    if let Ok(seconds) = value.parse::<u64>() {
        let until = now + seconds as f64;
        return until.is_finite().then_some(until);
    }
    chrono::DateTime::parse_from_rfc2822(value)
        .ok()
        .map(|t| (t.timestamp() as f64).max(now))
}
fn epoch() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64 / 1000.
}
pub(crate) struct Lookup {
    key: Option<String>,
    used: usize,
    limit: usize,
    paused: bool,
    client: reqwest::blocking::Client,
    offline: bool,
}
impl Lookup {
    pub(crate) fn new(offline: bool, limit: usize) -> Result<Self> {
        Ok(Self {
            key: if offline { None } else { key()? },
            used: 0,
            limit,
            paused: false,
            offline,
            client: reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(concat!("HouseholdMediaIndexer/", env!("CARGO_PKG_VERSION")))
                .build()?,
        })
    }
    pub(crate) fn used(&self) -> usize {
        self.used
    }
    pub(crate) fn resolve(
        &mut self,
        db: &rusqlite::Connection,
        lat: f64,
        lon: f64,
    ) -> Result<Option<(i64, String)>> {
        if let Some(found) = cached(db, lat, lon)? {
            return Ok(Some(found));
        }
        let offline = self.offline;
        let mut ledger = None;
        ensure!(!offline, "offline; lookup queued");
        let key = self.key.as_ref().context(
            "No Geoapify key configured; use GEOAPIFY_API_KEY or location-config --key-file PATH",
        )?;
        ensure!(
            !self.paused && self.used < self.limit,
            "requests deferred; queued for retry"
        );
        if ledger.is_none() {
            let l = Ledger::open()?;
            l.authenticate(key)?;
            ledger = Some(l)
        }
        let ledger = ledger.as_ref().unwrap();
        for attempt in 0..3 {
            ensure!(self.used < self.limit, "invocation request budget reached");
            ledger.wait_spacing()?;
            ledger.reserve(epoch())?;
            self.used += 1;
            // Never propagate reqwest error strings: URLs can contain the secret key.
            let response = self
                .client
                .get(ENDPOINT)
                .query(&[
                    ("lat", lat.to_string()),
                    ("lon", lon.to_string()),
                    ("type", "city".into()),
                    ("format", "json".into()),
                    ("limit", "1".into()),
                    ("lang", "en".into()),
                    ("apiKey", key.clone()),
                ])
                .send();
            match response {
                Ok(response) if response.status().is_success() => {
                    if response
                        .headers()
                        .get("x-ratelimit-remaining")
                        .and_then(|v| v.to_str().ok())
                        == Some("0")
                    {
                        ledger.defer(epoch() + 86400.)?;
                    }
                    use std::io::Read;
                    let mut bytes = Vec::new();
                    response
                        .take(1_048_577)
                        .read_to_end(&mut bytes)
                        .map_err(|_| anyhow::anyhow!("Geoapify response read failed"))?;
                    ensure!(bytes.len() <= 1_048_576, "Geoapify response too large");
                    let value: Value = serde_json::from_slice(&bytes)
                        .map_err(|_| anyhow::anyhow!("invalid Geoapify JSON response"))?;
                    let Some((label, fields)) = parse_response(&value)? else {
                        return Ok(None);
                    };
                    let attribution = format!(
                        "{ATTRIBUTION}; {}",
                        fields.get("datasource").unwrap_or(&Value::Null)
                    );
                    let tx = db.unchecked_transaction()?;
                    tx.execute("INSERT INTO locations(latitude,longitude,label,provider,attribution,looked_up_at) VALUES(?,?,?,'Geoapify',?,?)",params![lat,lon,label,attribution,now()])?;
                    let id = tx.last_insert_rowid();
                    let details = serde_json::json!({"endpoint":ENDPOINT,"parameters":{"type":"city","format":"json","limit":1,"lang":"en"},"fields":fields,"approximate":true});
                    tx.execute(
                        "INSERT INTO location_details VALUES(?,?)",
                        params![id, details.to_string()],
                    )?;
                    tx.commit()?;
                    return Ok(Some((id, label)));
                }
                Ok(response) if response.status().as_u16() == 429 => {
                    let retry = response
                        .headers()
                        .get("retry-after")
                        .and_then(|h| h.to_str().ok())
                        .and_then(|v| retry_after_until(v, epoch()));
                    ledger.defer(retry.unwrap_or_else(|| epoch() + 60.))?;
                    self.paused = true;
                    anyhow::bail!("Geoapify rate limit; pending until later run")
                }
                Ok(response) if matches!(response.status().as_u16(), 401 | 403) => {
                    ledger.db.execute(
                        "INSERT OR REPLACE INTO pauses VALUES('authentication',1e99)",
                        [],
                    )?;
                    self.paused = true;
                    anyhow::bail!(
                        "Geoapify authentication failed; correct configuration before retry"
                    )
                }
                Ok(response) if !response.status().is_server_error() => {
                    self.paused = true;
                    anyhow::bail!(
                        "Geoapify request rejected (HTTP {})",
                        response.status().as_u16()
                    )
                }
                _ if attempt < 2 => {
                    pause(if attempt == 0 { 2. } else { 10. } + (epoch().fract() * 0.5))?;
                }
                _ => {
                    self.paused = true;
                    anyhow::bail!("Geoapify unavailable after three attempts; queued")
                }
            }
        }
        unreachable!()
    }
}
pub fn enrich(cat: &Catalog, state: &Path, offline: bool, limit: usize) -> Result<usize> {
    let cache = crate::location_queue::open(state)?;
    crate::location_queue::merge_locations(&cache, &cat.db)?;
    cat.db.execute_batch(
        "CREATE TABLE IF NOT EXISTS location_no_match(hash TEXT PRIMARY KEY,at INTEGER NOT NULL)",
    )?;
    cat.db.execute("UPDATE content SET location_status='pending' WHERE location_status='no-match' AND hash IN (SELECT hash FROM location_no_match WHERE at<?)",[chrono::Utc::now().timestamp()-30*86400])?;
    let mut lookup = Lookup::new(offline, limit)?;
    let mut cursor = String::new();
    loop {
        crate::run::check()?;
        let row:Option<(String,f64,f64)>=cat.db.query_row("SELECT hash,latitude,longitude FROM content WHERE location_status='pending' AND hash>? AND latitude IS NOT NULL AND longitude IS NOT NULL ORDER BY hash LIMIT 1",[&cursor],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let Some((hash, lat, lon)) = row else { break };
        cursor = hash.clone();
        let no_match: Option<i64> = cache.query_row(
            "SELECT updated_at FROM requests WHERE latitude=? AND longitude=? AND status='no-match' AND updated_at>? LIMIT 1",
            params![lat, lon, chrono::Utc::now().timestamp() - 30 * 86400], |r| r.get(0)
        ).optional()?;
        if let Some(at) = no_match {
            if cached(&cat.db, lat, lon)?.is_none() {
                cat.db.execute("INSERT INTO location_no_match VALUES(?,?) ON CONFLICT(hash) DO UPDATE SET at=excluded.at", params![hash, at])?;
                cat.db.execute(
                    "UPDATE content SET location_status='no-match',last_error=NULL WHERE hash=?",
                    [&hash],
                )?;
                continue;
            }
        }
        match lookup.resolve(&cat.db, lat, lon) {
            Ok(Some((id, label))) => {
                cat.db.execute("UPDATE content SET place_label=?,lookup_id=?,location_status='complete',last_error=NULL WHERE hash=?",params![label,id,hash])?;
            }
            Ok(None) => {
                cat.db.execute("INSERT INTO location_no_match VALUES(?,?) ON CONFLICT(hash) DO UPDATE SET at=excluded.at",params![hash,chrono::Utc::now().timestamp()])?;
                cat.db.execute(
                    "UPDATE content SET location_status='no-match',last_error=NULL WHERE hash=?",
                    [hash],
                )?;
            }
            Err(err) => {
                cat.db.execute(
                    "UPDATE content SET last_error=? WHERE hash=?",
                    params![err.to_string(), hash],
                )?;
            }
        }
    }
    crate::location_queue::merge_locations(&cat.db, &cache)?;
    if !offline && lookup.key.is_none() {
        println!("Geoapify key not configured; uncached locations remain pending.");
    }
    println!(
        "Location enrichment: {} outbound attempts. {ATTRIBUTION}",
        lookup.used
    );
    Ok(lookup.used)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_after_accepts_http_forms_and_rejects_invalid_delays() {
        assert_eq!(retry_after_until("120", 100.), Some(220.));
        assert_eq!(
            retry_after_until("Thu, 01 Jan 1970 00:10:00 GMT", 100.),
            Some(600.)
        );
        assert_eq!(
            retry_after_until("Thu, 01 Jan 1970 00:00:00 GMT", 100.),
            Some(100.)
        );
        for value in ["NaN", "inf", "-1", "1.5", "garbage"] {
            assert_eq!(retry_after_until(value, 100.), None);
        }
    }
    #[test]
    fn recorded_public_provider_responses_preserve_labels_and_attribution() {
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/geoapify-public.json")).unwrap();
        let samples = fixture["samples"].as_array().unwrap();
        assert_eq!(samples.len(), 3);
        for sample in samples {
            let (label, fields) = parse_response(&sample["response"]).unwrap().unwrap();
            assert_eq!(label, sample["expected_label"].as_str().unwrap());
            assert!(fields["datasource"]["attribution"].as_str().is_some());
            assert!(fields["place_id"].as_str().is_some());
        }
    }
    #[test]
    fn conflicting_boundaries_require_exact_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::location_queue::open(dir.path()).unwrap();
        for (id, lon, country, state) in [(1, -0.001, "A", "North"), (2, 0.001, "B", "South")] {
            db.execute(
                "INSERT INTO locations VALUES(?,0,?,'place','Geoapify','credit','2026')",
                params![id, lon],
            )
            .unwrap();
            db.execute(
                "INSERT INTO location_details VALUES(?,?)",
                params![
                    id,
                    serde_json::json!({"fields":{"country":country,"state":state}}).to_string()
                ],
            )
            .unwrap();
        }
        assert!(cached(&db, 0., 0.).unwrap().is_none());
        assert_eq!(cached(&db, 0., -0.001).unwrap().unwrap().0, 1);
        db.execute(
            "UPDATE location_details SET details=? WHERE id=2",
            [serde_json::json!({"fields":{"country":"A","state":"South"}}).to_string()],
        )
        .unwrap();
        assert!(cached(&db, 0., 0.).unwrap().is_none());
        db.execute(
            "UPDATE location_details SET details=? WHERE id=2",
            [serde_json::json!({"fields":{"country":"A","state":"North"}}).to_string()],
        )
        .unwrap();
        assert_eq!(cached(&db, 0., 0.).unwrap().unwrap().0, 1);
    }
    #[test]
    fn pauses_survive_restart_and_credentials_only_clear_authentication_pause() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.sqlite");
        let ledger = Ledger {
            db: crate::db::connect(&path).unwrap(),
            _lock: fsops::lock(dir.path()).unwrap(),
        };
        ledger.db.execute_batch("CREATE TABLE attempts(at REAL);CREATE TABLE pauses(key TEXT PRIMARY KEY,until REAL)").unwrap();
        ledger.authenticate("synthetic-key-a").unwrap();
        ledger.defer(200.).unwrap();
        ledger.defer(150.).unwrap();
        ledger
            .db
            .execute("INSERT INTO pauses VALUES('authentication',1e99)", [])
            .unwrap();
        ledger.authenticate("synthetic-key-a").unwrap();
        assert!(ledger.reserve(201.).is_err());
        ledger.authenticate("synthetic-key-b").unwrap();
        assert!(ledger.reserve(199.).is_err());
        let Ledger { db, _lock } = ledger;
        drop(db);
        let ledger = Ledger {
            db: crate::db::connect(&path).unwrap(),
            _lock,
        };
        assert!(ledger.reserve(199.).is_err());
        assert!(ledger.reserve(201.).is_ok());
    }
    #[test]
    fn approximate_cache_does_not_extend_original_lookup_radius() {
        let d = tempfile::tempdir().unwrap();
        let db = crate::location_queue::open(d.path()).unwrap();
        db.execute(
            "INSERT INTO locations VALUES(1,0,0,'Center','Geoapify','attribution','test')",
            [],
        )
        .unwrap();
        assert_eq!(cached(&db, 0.002, 0.).unwrap().unwrap().1, "Center");
        assert!(cached(&db, 0.004, 0.).unwrap().is_none());
        db.execute(
            "INSERT INTO locations VALUES(2,0.002,0,'Exact','Geoapify','attribution','test')",
            [],
        )
        .unwrap();
        assert_eq!(cached(&db, 0.002, 0.).unwrap().unwrap().1, "Exact");
    }
    #[test]
    fn cache_radius_and_place_labels() {
        assert!(distance_m(48., 2., 48.001, 2.) < 250.);
        assert!(distance_m(48., 2., 48.003, 2.) > 250.);
        assert_eq!(parse_response(&serde_json::json!({"results":[{"city":"Paris","state":"Île-de-France","country":"France"}]})).unwrap().unwrap().0,"Paris, Île-de-France, France");
        assert!(parse_response(&serde_json::json!({"results":[]}))
            .unwrap()
            .is_none());
    }
    #[test]
    fn rolling_budget_counts_uncertain_attempts() {
        let t = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&t.path().join("budget")).unwrap();
        db.execute_batch(
            "CREATE TABLE attempts(at REAL);CREATE TABLE pauses(key TEXT PRIMARY KEY,until REAL)",
        )
        .unwrap();
        let ledger = Ledger {
            db,
            _lock: fsops::lock(t.path()).unwrap(),
        };
        for i in 0..2500 {
            ledger.reserve(100000. + i as f64).unwrap();
        }
        assert!(ledger.reserve(103000.).is_err());
        assert!(ledger.reserve(190000.).is_ok());
        assert!(ledger.reserve(190000.5).is_err());
    }
}
