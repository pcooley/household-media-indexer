use anyhow::Result;
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::{
    process::{Child, Command},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, ValueEnum, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Balanced,
    Maximize,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, ValueEnum, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum StorageProfile {
    #[default]
    Ssd,
    Hdd,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, clap::Args)]
pub struct Options {
    /// Storage profile for every drive in this run (default: ssd)
    #[arg(long, global = true)]
    #[serde(default)]
    pub storage_profile: Option<StorageProfile>,
    /// Override the active transfer's input-device profile; shared devices use the stricter profile.
    #[arg(long, global = true)]
    #[serde(default)]
    pub source_storage_profile: Option<StorageProfile>,
    /// Override the active transfer's output-device profile.
    #[arg(long, global = true)]
    #[serde(default)]
    pub destination_storage_profile: Option<StorageProfile>,
    #[arg(long, global = true)]
    pub performance: Option<Mode>,
    #[arg(long,global=true,value_parser=positive)]
    pub hash_workers: Option<usize>,
    #[arg(long,global=true,value_parser=positive)]
    pub metadata_workers: Option<usize>,
    /// Files per ExifTool request (1 disables batching; maximum 20)
    #[arg(long, global=true, value_parser=batch_count)]
    pub metadata_batch_size: Option<usize>,
    #[arg(long,global=true,value_parser=positive)]
    pub copy_workers: Option<usize>,
}
fn positive(s: &str) -> std::result::Result<usize, String> {
    s.parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or("worker count must be a positive integer".into())
}
fn batch_count(s: &str) -> std::result::Result<usize, String> {
    let n = positive(s)?;
    if n <= 20 {
        Ok(n)
    } else {
        Err("metadata batch size must be between 1 and 20".into())
    }
}
pub fn batch_size(files: usize) -> usize {
    ACTIVE
        .lock()
        .unwrap()
        .metadata_batch_size
        .unwrap_or(if files >= 80 { 20 } else { 1 })
}
static OPTIONS: OnceLock<Options> = OnceLock::new();
static ACTIVE: Mutex<Options> = Mutex::new(Options {
    storage_profile: None,
    source_storage_profile: None,
    destination_storage_profile: None,
    performance: None,
    hash_workers: None,
    metadata_workers: None,
    metadata_batch_size: None,
    copy_workers: None,
});
static BATTERY: AtomicBool = AtomicBool::new(false);
static LEVEL: AtomicUsize = AtomicUsize::new(2);
static PRESSURE: AtomicBool = AtomicBool::new(false);
static HASH: AtomicUsize = AtomicUsize::new(0);
static META: AtomicUsize = AtomicUsize::new(0);
static COPY: AtomicUsize = AtomicUsize::new(0);
static HASH_NS: AtomicU64 = AtomicU64::new(0);
static META_NS: AtomicU64 = AtomicU64::new(0);
static COPY_NS: AtomicU64 = AtomicU64::new(0);
static TUNING: Mutex<Tuner> = Mutex::new(Tuner::new());
pub fn init(options: Options) {
    let _ = OPTIONS.set(options.clone());
    *ACTIVE.lock().unwrap() = options;
}
pub fn job(db: &crate::db::JobDb) -> Result<()> {
    let mut j = db.job()?;
    let options = OPTIONS.get().cloned().unwrap_or_default();
    if options.storage_profile.is_some() {
        j.performance.storage_profile = options.storage_profile;
    }
    if j.performance.storage_profile.is_none() {
        j.performance.storage_profile = Some(StorageProfile::Ssd);
    }
    if options.source_storage_profile.is_some() {
        j.performance.source_storage_profile = options.source_storage_profile;
    }
    if options.destination_storage_profile.is_some() {
        j.performance.destination_storage_profile = options.destination_storage_profile;
    }
    if options.performance.is_some() {
        j.performance.performance = options.performance;
    }
    if options.hash_workers.is_some() {
        j.performance.hash_workers = options.hash_workers;
    }
    if options.metadata_workers.is_some() {
        j.performance.metadata_workers = options.metadata_workers;
    }
    if options.metadata_batch_size.is_some() {
        j.performance.metadata_batch_size = options.metadata_batch_size;
    }
    if options.copy_workers.is_some() {
        j.performance.copy_workers = options.copy_workers;
    }
    *ACTIVE.lock().unwrap() = j.performance.clone();
    db.save_job(&j)?;
    Ok(())
}
fn mode_ceiling() -> usize {
    let o = ACTIVE.lock().unwrap().clone();
    let cores = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1);
    let maximum = if effective(&o) == Mode::Maximize {
        cores.min(4)
    } else {
        (cores / 2).clamp(1, 2)
    };
    if PRESSURE.load(Ordering::Relaxed) {
        1
    } else {
        maximum
    }
}
pub fn ceiling() -> usize {
    let requested = ACTIVE.lock().unwrap().metadata_workers;
    let maximum = mode_ceiling();
    requested.unwrap_or(maximum).min(maximum).max(1)
}
pub fn workers() -> usize {
    if ACTIVE.lock().unwrap().metadata_workers.is_some() {
        return ceiling();
    }
    LEVEL.load(Ordering::Relaxed).min(ceiling()).max(1)
}
#[derive(Debug)]
struct Tuner {
    trial: Option<(f64, f64, usize)>,
    cooldown: usize,
}
impl Tuner {
    const fn new() -> Self {
        Self {
            trial: None,
            cooldown: 0,
        }
    }
    fn observe(
        &mut self,
        files: usize,
        bytes: u64,
        seconds: f64,
        current: usize,
        ceiling: usize,
    ) -> (usize, Option<String>) {
        if seconds < 5.0 || files == 0 {
            return (current, None);
        }
        let rate = files as f64 / seconds;
        let byte_rate = bytes as f64 / seconds;
        let message = |level, why: &str| {
            Some(format!("pipeline workers {current} -> {level}: {why}; {rate:.2} files/s, {byte_rate:.0} bytes/s, window {seconds:.2}s"))
        };
        if let Some((old_files, old_bytes, old_level)) = self.trial.take() {
            // Only back off on a comparable mix. File size changes can reverse
            // files/s and bytes/s without a concurrency regression.
            let old_size = old_bytes / old_files;
            let new_size = byte_rate / rate;
            let comparable = (old_size == 0.0 && new_size == 0.0)
                || (old_size > 0.0 && (0.67..=1.5).contains(&(new_size / old_size)));
            self.cooldown = 3;
            let threshold = if current > old_level { 1.03 } else { 0.97 };
            if comparable && rate < old_files * threshold && byte_rate <= old_bytes * threshold {
                return (
                    old_level,
                    message(
                        old_level,
                        "trial did not improve useful throughput; retry after cooldown",
                    ),
                );
            }
            return (
                current,
                message(
                    current,
                    if comparable {
                        "trial retained"
                    } else {
                        "workload changed; gather a new baseline"
                    },
                ),
            );
        }
        if self.cooldown > 0 {
            self.cooldown -= 1;
            return (current, None);
        }
        if current < ceiling {
            self.trial = Some((rate, byte_rate, current));
            return (
                current + 1,
                message(current + 1, "bounded throughput trial"),
            );
        }
        if current > 1 {
            self.trial = Some((rate, byte_rate, current));
            return (
                current - 1,
                message(current - 1, "lower-concurrency comparison"),
            );
        }
        (current, None)
    }
}
pub fn observe(files: usize, bytes: u64, seconds: f64) -> Option<String> {
    let current = workers();
    if ACTIVE.lock().unwrap().metadata_workers.is_some() {
        return None;
    }
    let (next, reason) = TUNING
        .lock()
        .unwrap()
        .observe(files, bytes, seconds, current, ceiling());
    LEVEL.store(next, Ordering::Relaxed);
    reason
}
pub struct Activity(&'static AtomicUsize, &'static AtomicU64, Instant);
impl Drop for Activity {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
        self.1.fetch_add(
            self.2.elapsed().as_nanos().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
    }
}
pub fn activity(stage: &str) -> Activity {
    let n = match stage {
        "hash" => &HASH,
        "metadata" => &META,
        _ => &COPY,
    };
    n.fetch_add(1, Ordering::Relaxed);
    let time = match stage {
        "hash" => &HASH_NS,
        "metadata" => &META_NS,
        _ => &COPY_NS,
    };
    Activity(n, time, Instant::now())
}
pub fn announce() {
    static ANNOUNCED: AtomicBool = AtomicBool::new(false);
    if !ANNOUNCED.swap(true, Ordering::Relaxed) {
        let mode = ACTIVE.lock().unwrap().performance.unwrap_or_default();
        eprintln!(
            "requested={}",
            match mode {
                Mode::Maximize => "Max",
                Mode::Balanced => "Balanced",
            }
        );
    }
}
fn effective(o: &Options) -> Mode {
    if BATTERY.load(Ordering::Relaxed) {
        Mode::Balanced
    } else {
        o.performance.unwrap_or_default()
    }
}
pub fn copy_pipeline_enabled() -> bool {
    ACTIVE.lock().unwrap().copy_workers.is_some()
}
pub fn copy_workers() -> usize {
    let requested = ACTIVE.lock().unwrap().copy_workers.unwrap_or(1);
    let (source, destination) = device_profiles();
    if source == StorageProfile::Hdd || destination == StorageProfile::Hdd {
        1
    } else {
        requested.min(mode_ceiling()).clamp(1, 4)
    }
}
pub fn device_profiles() -> (StorageProfile, StorageProfile) {
    let o = ACTIVE.lock().unwrap();
    let fallback = o.storage_profile.unwrap_or_default();
    (
        o.source_storage_profile.unwrap_or(fallback),
        o.destination_storage_profile.unwrap_or(fallback),
    )
}
pub fn ssd_io_limit() -> usize {
    hash_workers().max(workers())
}
pub fn io_limit() -> usize {
    if ACTIVE.lock().unwrap().storage_profile.unwrap_or_default() == StorageProfile::Hdd {
        1
    } else {
        hash_workers().max(workers())
    }
}
pub fn hash_workers() -> usize {
    let requested = ACTIVE.lock().unwrap().hash_workers;
    requested
        .unwrap_or_else(|| LEVEL.load(Ordering::Relaxed))
        .min(mode_ceiling())
        .max(1)
}
pub fn activity_diagnostics() -> String {
    format!("Cumulative worker seconds hash/metadata/copy: {:.3}/{:.3}/{:.3} (overlapping intervals; not elapsed or CPU time); active: {}/{}/{}", HASH_NS.load(Ordering::Relaxed) as f64 / 1e9, META_NS.load(Ordering::Relaxed) as f64 / 1e9, COPY_NS.load(Ordering::Relaxed) as f64 / 1e9, HASH.load(Ordering::Relaxed), META.load(Ordering::Relaxed), COPY.load(Ordering::Relaxed))
}
pub fn diagnostics() -> String {
    let o = ACTIVE.lock().unwrap().clone();
    format!("Storage profile fallback: {:?} (default SSD is an assumption)\nSource/destination profiles: {:?}/{:?} (stricter profile wins on shared devices)\nRequested/effective performance: {:?}/{:?}\nRequested hash/metadata/copy workers: {:?}/{:?}/{:?}\nEffective hash/metadata/copy worker limits: {}/{}/{}\nHeavy I/O limit per physical-device group: {}\nImport pipeline enabled: {}; ordered metadata/checkpoints remain serial. Requested workers remain subject to mode, memory and storage caps.\n{}\n",
        o.storage_profile.unwrap_or_default(), device_profiles().0, device_profiles().1, o.performance.unwrap_or_default(), effective(&o),
        o.hash_workers, o.metadata_workers, o.copy_workers, hash_workers(), workers(), copy_workers(), io_limit(), copy_pipeline_enabled(), activity_diagnostics())
}
pub struct Power {
    stop: std::sync::mpsc::Sender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Power {
    pub fn start() -> Self {
        let (stop, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut assertion: Option<Child> = None;
            let mut last = None;
            loop {
                let on_ac = if cfg!(target_os = "macos") {
                    Command::new("/usr/bin/pmset")
                        .args(["-g", "batt"])
                        .output()
                        .ok()
                        .is_some_and(|o| {
                            o.status.success()
                                && String::from_utf8_lossy(&o.stdout).contains("AC Power")
                        })
                } else {
                    false
                };
                BATTERY.store(!on_ac, Ordering::Relaxed);
                if cfg!(target_os = "macos") {
                    let pressure = Command::new("/usr/sbin/sysctl")
                        .args(["-n", "kern.memorystatus_vm_pressure_level"])
                        .output()
                        .ok()
                        .and_then(|o| String::from_utf8(o.stdout).ok())
                        .and_then(|s| s.trim().parse::<u32>().ok())
                        .is_some_and(|n| n > 1);
                    PRESSURE.store(pressure, Ordering::Relaxed);
                }
                let requested = ACTIVE.lock().unwrap().performance.unwrap_or_default();
                let awake = cfg!(target_os = "macos") && on_ac && requested == Mode::Maximize;
                if last != Some((on_ac, requested)) {
                    eprintln!(
                        "Power: {}",
                        if on_ac {
                            "AC connected"
                        } else {
                            "battery or power source unknown; balanced mode, sleep prevention inactive"
                        }
                    );
                    last = Some((on_ac, requested));
                }
                if awake && assertion.is_none() {
                    match Command::new("/usr/bin/caffeinate")
                        .args(["-i", "-w", &std::process::id().to_string()])
                        .spawn()
                    {
                        Ok(child) => {
                            assertion = Some(child);
                            eprintln!("Idle-sleep assertion active; display may sleep.")
                        }
                        Err(e) => eprintln!("Sleep prevention unavailable: {e}"),
                    }
                }
                if !awake {
                    if let Some(mut child) = assertion.take() {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                }
                if rx.recv_timeout(Duration::from_secs(3)).is_ok() {
                    break;
                }
            }
            if let Some(mut child) = assertion {
                let _ = child.kill();
                let _ = child.wait();
            }
        });
        Self {
            stop,
            worker: Some(worker),
        }
    }
}
impl Drop for Power {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tuning_tests {
    use super::*;
    #[test]
    fn slowdown_backs_off_but_does_not_permanently_disable_trials() {
        let mut tuner = Tuner::new();
        assert_eq!(tuner.observe(100, 1000, 5., 1, 2).0, 2);
        assert_eq!(tuner.observe(80, 800, 5., 2, 2).0, 1);
        for _ in 0..3 {
            assert_eq!(tuner.observe(100, 1000, 5., 1, 2).0, 1);
        }
        assert_eq!(tuner.observe(100, 1000, 5., 1, 2).0, 2);
    }
    #[test]
    fn large_files_are_not_a_files_per_second_regression() {
        let mut tuner = Tuner::new();
        tuner.observe(100, 1000, 5., 1, 2);
        assert_eq!(tuner.observe(10, 10000, 5., 2, 2).0, 2);
        assert_eq!(tuner.observe(10, 10000, 1., 2, 2).0, 2);
    }
    #[test]
    fn old_jobs_default_to_ssd_and_profiles_round_trip() {
        let old: Options = serde_json::from_str("{}").unwrap();
        assert_eq!(old.storage_profile.unwrap_or_default(), StorageProfile::Ssd);
        let options = Options {
            storage_profile: Some(StorageProfile::Hdd),
            source_storage_profile: Some(StorageProfile::Ssd),
            destination_storage_profile: Some(StorageProfile::Hdd),
            ..Default::default()
        };
        let parsed: Options =
            serde_json::from_str(&serde_json::to_string(&options).unwrap()).unwrap();
        assert_eq!(parsed.storage_profile, Some(StorageProfile::Hdd));
        assert_eq!(parsed.source_storage_profile, Some(StorageProfile::Ssd));
        assert_eq!(
            parsed.destination_storage_profile,
            Some(StorageProfile::Hdd)
        );
    }
}
