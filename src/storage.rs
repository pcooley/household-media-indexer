//! Bounded heavy I/O, shared by physical device rather than by pathname.
use anyhow::{Context, Result};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Condvar, Mutex, OnceLock},
    time::Duration,
};

#[derive(Default)]
struct Scheduler {
    active: Mutex<BTreeMap<String, usize>>,
    changed: Condvar,
}
impl Scheduler {
    fn acquire(&self, mut keys: Vec<String>, limit: impl Fn(&str) -> usize) -> Result<Permit<'_>> {
        keys.sort();
        keys.dedup();
        let mut active = self.active.lock().unwrap();
        loop {
            crate::run::check()?;
            let unknown = keys.iter().any(|k| k == "unknown-topology")
                || active.contains_key("unknown-topology");
            let shared_limit = keys
                .iter()
                .chain(active.keys())
                .map(|key| limit(key))
                .min()
                .unwrap_or(1);
            if (!unknown || active.values().sum::<usize>() < shared_limit)
                && keys
                    .iter()
                    .all(|key| active.get(key).copied().unwrap_or(0) < limit(key))
            {
                for key in &keys {
                    *active.entry(key.clone()).or_default() += 1;
                }
                return Ok(Permit {
                    scheduler: self,
                    keys,
                });
            }
            active = self
                .changed
                .wait_timeout(active, Duration::from_millis(100))
                .unwrap()
                .0;
        }
    }
}
pub struct Permit<'a> {
    scheduler: &'a Scheduler,
    keys: Vec<String>,
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut active = self.scheduler.active.lock().unwrap();
        for key in &self.keys {
            let n = active.get_mut(key).unwrap();
            *n -= 1;
            if *n == 0 {
                active.remove(key);
            }
        }
        self.scheduler.changed.notify_all();
    }
}
static PROFILES: Mutex<BTreeMap<String, crate::performance::StorageProfile>> =
    Mutex::new(BTreeMap::new());
/// Resolve roles before starting workers; conflicting roles on one physical disk use HDD limits.
pub fn configure(source: Option<&Path>, destination: Option<&Path>) -> Result<()> {
    use crate::performance::{device_profiles, StorageProfile};
    let (input, output) = device_profiles();
    let mut profiles = BTreeMap::new();
    for (path, profile) in [(source, input), (destination, output)] {
        if let Some(path) = path {
            for key in device_keys(path)? {
                profiles
                    .entry(key)
                    .and_modify(|p| {
                        if profile == StorageProfile::Hdd {
                            *p = profile;
                        }
                    })
                    .or_insert(profile);
            }
        }
    }
    *PROFILES.lock().unwrap() = profiles;
    Ok(())
}
fn device_limit(key: &str) -> usize {
    use crate::performance::StorageProfile;
    let profiles = PROFILES.lock().unwrap();
    if profiles.get(key) == Some(&StorageProfile::Hdd)
        || profiles.get("unknown-topology") == Some(&StorageProfile::Hdd)
        || (key == "unknown-topology" && profiles.values().any(|p| *p == StorageProfile::Hdd))
    {
        1
    } else if profiles.contains_key(key) {
        crate::performance::ssd_io_limit()
    } else {
        crate::performance::io_limit()
    }
}
pub fn acquire(paths: &[&Path]) -> Result<Permit<'static>> {
    static SCHEDULER: OnceLock<Scheduler> = OnceLock::new();
    let mut keys = Vec::new();
    for path in paths {
        keys.extend(device_keys(path)?);
    }
    SCHEDULER
        .get_or_init(Scheduler::default)
        .acquire(keys, device_limit)
}
fn device_keys(path: &Path) -> Result<Vec<String>> {
    use std::os::unix::fs::MetadataExt;
    static DEVICES: OnceLock<Mutex<BTreeMap<u64, Vec<String>>>> = OnceLock::new();
    let dev = std::fs::metadata(path)
        .with_context(|| format!("storage unavailable: {}", path.display()))?
        .dev();
    let mut cache = DEVICES.get_or_init(Default::default).lock().unwrap();
    // Unknown topology shares a single group. An SSD assumption must not invent
    // independent devices. Identification is read-only, once per mounted device.
    Ok(cache
        .entry(dev)
        .or_insert_with(|| physical_keys(path).unwrap_or_else(|| vec!["unknown-topology".into()]))
        .clone())
}
#[cfg(target_os = "macos")]
fn physical_keys(path: &Path) -> Option<Vec<String>> {
    use std::{
        ffi::{CStr, CString},
        os::unix::ffi::OsStrExt,
        process::Command,
    };
    fn value<'a>(xml: &'a str, key: &str) -> Option<&'a str> {
        let after = xml.split_once(&format!("<key>{key}</key>"))?.1.trim_start();
        after
            .strip_prefix("<string>")?
            .split_once("</string>")
            .map(|p| p.0)
    }
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut info: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(path.as_ptr(), &mut info) } != 0 {
        return None;
    }
    let device = unsafe { CStr::from_ptr(info.f_mntfromname.as_ptr()) }
        .to_str()
        .ok()?;
    let out = Command::new("/usr/sbin/diskutil")
        .args(["info", "-plist", device])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let xml = String::from_utf8(out.stdout).ok()?;
    if let Some(container) = value(&xml, "APFSContainerReference") {
        let out = Command::new("/usr/sbin/diskutil")
            .args(["apfs", "list", "-plist", container])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let xml = String::from_utf8(out.stdout).ok()?;
        let stores = xml
            .split_once("<key>PhysicalStores</key>")?
            .1
            .split_once("</array>")?
            .0;
        let mut keys = Vec::new();
        for part in stores.split("<key>DeviceIdentifier</key>").skip(1) {
            let partition = part
                .trim_start()
                .strip_prefix("<string>")?
                .split_once("</string>")?
                .0;
            let disk = whole_disk(partition)?;
            keys.push(disk);
        }
        if keys.is_empty() {
            None
        } else {
            Some(keys)
        }
    } else if value(&xml, "VirtualOrPhysical") == Some("Physical") {
        Some(vec![whole_disk(
            value(&xml, "ParentWholeDisk").or_else(|| value(&xml, "DeviceIdentifier"))?,
        )?])
    } else {
        None
    }
}
#[cfg(target_os = "macos")]
fn whole_disk(device: &str) -> Option<String> {
    let digits: String = device
        .strip_prefix("disk")?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    (!digits.is_empty()).then(|| format!("disk{digits}"))
}
#[cfg(not(target_os = "macos"))]
fn physical_keys(_: &Path) -> Option<Vec<String>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_device_limits_do_not_throttle_independent_ssd() {
        let scheduler = Scheduler::default();
        let limit = |key: &str| if key == "hdd" { 1 } else { 2 };
        let hdd = scheduler.acquire(vec!["hdd".into()], limit).unwrap();
        let ssd1 = scheduler.acquire(vec!["ssd".into()], limit).unwrap();
        let ssd2 = scheduler.acquire(vec!["ssd".into()], limit).unwrap();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let scheduler = &scheduler;
            scope.spawn(move || {
                let _p = scheduler
                    .acquire(vec!["hdd".into(), "ssd".into()], limit)
                    .unwrap();
                tx.send(()).unwrap();
            });
            assert!(rx.recv_timeout(Duration::from_millis(30)).is_err());
            drop(hdd);
            assert!(rx.recv_timeout(Duration::from_millis(30)).is_err());
            drop(ssd1);
            rx.recv_timeout(Duration::from_secs(1)).unwrap();
        });
        drop(ssd2);
        assert!(scheduler.active.lock().unwrap().is_empty());
    }

    #[test]
    fn shared_device_waits_and_independent_device_proceeds() {
        let scheduler = Scheduler::default();
        let held = scheduler.acquire(vec!["disk-a".into()], |_| 1).unwrap();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let scheduler = &scheduler;
            scope.spawn(move || {
                let _p = scheduler.acquire(vec!["disk-a".into()], |_| 1).unwrap();
                tx.send(()).unwrap();
            });
            assert!(rx.recv_timeout(Duration::from_millis(30)).is_err());
            let _independent = scheduler.acquire(vec!["disk-b".into()], |_| 1).unwrap();
            drop(held);
            rx.recv_timeout(Duration::from_secs(1)).unwrap();
        });
        assert!(scheduler.active.lock().unwrap().is_empty());
    }
    #[test]
    fn two_device_requests_are_atomic_and_deduplicated() {
        let scheduler = Scheduler::default();
        let p = scheduler
            .acquire(vec!["b".into(), "a".into(), "a".into()], |_| 2)
            .unwrap();
        let q = scheduler
            .acquire(vec!["a".into(), "b".into()], |_| 2)
            .unwrap();
        assert!(scheduler.active.lock().unwrap().values().all(|n| *n == 2));
        drop(p);
        drop(q);
        assert!(scheduler.active.lock().unwrap().is_empty());
    }
    #[test]
    fn unknown_topology_does_not_claim_independence_from_known_disks() {
        let scheduler = Scheduler::default();
        let held = scheduler.acquire(vec!["disk-a".into()], |_| 1).unwrap();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let scheduler = &scheduler;
            scope.spawn(move || {
                let _p = scheduler
                    .acquire(vec!["unknown-topology".into()], |_| 1)
                    .unwrap();
                tx.send(()).unwrap();
            });
            assert!(rx.recv_timeout(Duration::from_millis(30)).is_err());
            drop(held);
            rx.recv_timeout(Duration::from_secs(1)).unwrap();
        });
    }
}
