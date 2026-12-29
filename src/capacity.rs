//! Cooperative reservations across managed processes, with crash-released leases.
use anyhow::{ensure, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
pub const GIB: u64 = 1024 * 1024 * 1024;
pub const RESERVE: u64 = 10 * GIB;
pub const TEMP_LIMIT: u64 = 10_000_000_000;
#[derive(Serialize, Deserialize)]
struct Claim {
    device: u64,
    bytes: u64,
    temporary: u64,
}
pub struct Lease {
    file: fs::File,
    path: PathBuf,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = self.file.unlock();
    }
}
fn directory() -> Result<PathBuf> {
    let p = std::env::temp_dir().join(format!("family-archive-reservations-{}", unsafe {
        libc::geteuid()
    }));
    match fs::create_dir(&p) {
        Ok(()) => fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let m = fs::symlink_metadata(&p)?;
    ensure!(
        m.is_dir()
            && !m.file_type().is_symlink()
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o077 == 0,
        "unsafe reservation directory"
    );
    Ok(p)
}
pub fn fits(available: u64, existing: u64, additional: u64, reserve: u64) -> bool {
    existing
        .checked_add(additional)
        .and_then(|v| v.checked_add(reserve))
        .is_some_and(|n| available >= n)
}
pub fn reserve(path: &Path, bytes: u64, temporary: u64, headroom: u64) -> Result<Lease> {
    let root = directory()?;
    reserve_in(&root, path, bytes, temporary, headroom)
}
fn reserve_in(
    root: &Path,
    path: &Path,
    bytes: u64,
    temporary: u64,
    headroom: u64,
) -> Result<Lease> {
    let _lock = loop {
        match crate::fsops::lock(root) {
            Ok(lock) => break lock,
            Err(err)
                if err
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::WouldBlock) =>
            {
                crate::run::check()?;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    };
    let device = fs::metadata(path)?.dev();
    let (mut pending, mut temp) = (0u64, 0u64);
    for entry in fs::read_dir(root)? {
        let p = entry?.path();
        if p.extension().is_none_or(|e| e != "claim") {
            continue;
        }
        let f = match fs::OpenOptions::new().read(true).write(true).open(&p) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };
        match f.try_lock_exclusive() {
            Ok(()) => {
                match fs::remove_file(p) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => return Err(err.into()),
                }
                continue;
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(err) => return Err(err.into()),
        }
        let c: Claim = serde_json::from_reader(&f)?;
        if c.device == device {
            pending = pending
                .checked_add(c.bytes)
                .ok_or_else(|| anyhow::anyhow!("reservation overflow"))?;
        }
        temp = temp
            .checked_add(c.temporary)
            .ok_or_else(|| anyhow::anyhow!("temporary reservation overflow"))?;
    }
    ensure!(
        temp.checked_add(temporary).is_some_and(|n| n <= TEMP_LIMIT),
        "paused: aggregate temporary reservation exceeds 10 GB"
    );
    let free = fs2::available_space(path)?;
    ensure!(fits(free,pending,bytes,headroom),"paused: insufficient free space; available={free}, reserved={pending}, additional={bytes}, free-space reserve={headroom}");
    let path = root.join(format!("{}.claim", uuid::Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.try_lock_exclusive()?;
    serde_json::to_writer(
        &mut file,
        &Claim {
            device,
            bytes,
            temporary,
        },
    )?;
    file.flush()?;
    Ok(Lease { file, path })
}
pub fn check(path: &Path, headroom: u64) -> Result<()> {
    ensure!(
        fs2::available_space(path)? >= headroom,
        "paused: filesystem free-space reserve reached"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parallel_reservations_and_drops_do_not_report_spurious_failures() {
        let t = tempfile::tempdir().unwrap();
        let claims = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let path = t.path();
                let root = claims.path();
                scope.spawn(move || {
                    for _ in 0..20 {
                        let claim = reserve_in(root, path, 1, 1, 0).unwrap();
                        std::thread::yield_now();
                        drop(claim);
                    }
                });
            }
        });
    }
    #[test]
    fn reserve_boundaries() {
        assert!(fits(20, 5, 5, 10));
        assert!(!fits(19, 5, 5, 10));
        assert!(!fits(u64::MAX, u64::MAX, 1, 0));
    }
    #[test]
    fn leases_release_and_limit_temp() {
        let t = tempfile::tempdir().unwrap();
        let claims = tempfile::tempdir().unwrap();
        let a = reserve_in(claims.path(), t.path(), 1, TEMP_LIMIT, 0).unwrap();
        assert!(reserve_in(claims.path(), t.path(), 1, 1, 0).is_err());
        drop(a);
        assert!(reserve_in(claims.path(), t.path(), 1, 1, 0).is_ok());
    }
}
