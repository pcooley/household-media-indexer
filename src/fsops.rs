use crate::progress::Progress;
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
pub fn stamp(path: &Path) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::symlink_metadata(path)?;
    ensure!(m.file_type().is_file(), "not a regular file");
    Ok(format!(
        "{}:{}:{}:{}:{}:{}:{}",
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec()
    ))
}
pub fn hash(path: &Path) -> Result<String> {
    hash_progress(path, None)
}
pub fn hash_progress(path: &Path, progress: Option<&Progress>) -> Result<String> {
    let _permit = crate::storage::acquire(&[path])?;
    let _active = crate::performance::activity("hash");
    if let Some(p) = progress {
        p.operation("Hashing", path);
    }
    let before = stamp(path)?;
    ensure!(
        fs::symlink_metadata(path)?.file_type().is_file(),
        "not a regular file"
    );
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buf = [0; 1024 * 1024];
    loop {
        crate::run::check()?;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
        if let Some(p) = progress {
            p.bytes(n);
        }
    }
    ensure!(stamp(path)? == before, "file changed while hashing");
    Ok(format!("{:x}", digest.finalize()))
}
pub fn load<T: for<'a> Deserialize<'a>>(path: &Path) -> Result<T> {
    Ok(serde_json::from_reader(File::open(path)?)?)
}
pub fn lock(root: &Path) -> Result<File> {
    let meta = fs::symlink_metadata(root)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "lock directory must be a real directory"
    );
    if let Ok(meta) = fs::symlink_metadata(root.join("lock")) {
        ensure!(!meta.file_type().is_symlink(), "symlink lock file");
    }
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("lock"))?;
    f.try_lock_exclusive()
        .context("another process holds this directory's lock")?;
    Ok(f)
}
pub fn safe(root: &Path, relative: &str) -> Result<PathBuf> {
    let rel = Path::new(relative);
    ensure!(!rel.as_os_str().is_empty(), "empty destination");
    let mut p = root.to_path_buf();
    let mut components = rel.components().peekable();
    while let Some(c) = components.next() {
        ensure!(
            matches!(c, std::path::Component::Normal(_)),
            "unsafe inventory path"
        );
        p.push(c);
        if let Ok(m) = fs::symlink_metadata(&p) {
            ensure!(!m.file_type().is_symlink(), "symlink destination");
            if components.peek().is_some() {
                ensure!(m.is_dir(), "path ancestor is not a directory");
            }
        }
    }
    Ok(p)
}
pub fn copy_verified(
    source: &Path,
    root: &Path,
    rel: &str,
    expected: &str,
    progress: &Progress,
) -> Result<()> {
    let _active = crate::performance::activity("copy");
    let target = safe(root, rel)?;
    if target.exists() {
        ensure!(
            hash_progress(&target, Some(progress))? == expected,
            "destination conflict: {}",
            target.display()
        );
        return Ok(());
    }
    let size = fs::metadata(source)?.len();
    // Unpublished copies consume the shared staging allowance until publication.
    let _capacity = crate::capacity::reserve(root, size, size, crate::capacity::RESERVE)?;
    fs::create_dir_all(target.parent().unwrap())?;
    let temp = tempfile::Builder::new()
        .prefix("copy-")
        .suffix(".partial")
        .tempfile_in(root.join(".family-archive"))?;
    let tmp = temp.path().to_path_buf();
    let permit = crate::storage::acquire(&[source, root])?;
    let mut src = File::open(source)?;
    let mut out = OpenOptions::new().write(true).truncate(true).open(&tmp)?;
    progress.operation("Copying", source);
    let mut space_checked = std::time::Instant::now();
    let copying = crate::transfer_metrics::span(crate::transfer_metrics::Stage::Copy);
    let mut buf = vec![0; 1024 * 1024];
    loop {
        crate::run::check()?;
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if space_checked.elapsed() > std::time::Duration::from_secs(1) {
            crate::capacity::check(root, crate::capacity::RESERVE)?;
            space_checked = std::time::Instant::now();
        }
        out.write_all(&buf[..n])?;
        progress.bytes(n);
    }
    drop(copying);
    let syncing = crate::transfer_metrics::span(crate::transfer_metrics::Stage::Sync);
    progress.operation("Syncing", &target);
    out.sync_all()?;
    drop(syncing);
    drop(permit);
    let reading = crate::transfer_metrics::span(crate::transfer_metrics::Stage::Readback);
    ensure!(
        hash_progress(&tmp, Some(progress))? == expected,
        "copy checksum mismatch or changed source"
    );
    drop(reading);
    let _publishing = crate::transfer_metrics::span(crate::transfer_metrics::Stage::Publish);
    publish(&tmp, &target).context("publish verified copy without overwrite")?;
    File::open(target.parent().unwrap())?.sync_all()?;
    if tmp.exists() {
        fs::remove_file(tmp)?;
    }
    Ok(())
}
pub fn path_string(path: &Path) -> Result<String> {
    Ok(path
        .to_str()
        .context("non-UTF8 paths are not supported")?
        .into())
}
pub fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}
pub fn protected(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c,std::path::Component::Normal(n) if n=="sources"))
        || fs::metadata(path)
            .map(|m| m.permissions().readonly())
            .unwrap_or(false)
}
pub fn identity(path: &Path) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path)?;
    // Device plus volume root inode: stable across path moves within a mounted volume.
    #[cfg(target_os = "macos")]
    {
        use std::{
            ffi::{CStr, CString},
            os::unix::ffi::OsStrExt,
        };
        let mut info: libc::statfs = unsafe { std::mem::zeroed() };
        let path_c = CString::new(path.as_os_str().as_bytes())?;
        ensure!(
            unsafe { libc::statfs(path_c.as_ptr(), &mut info) } == 0,
            "cannot identify containing filesystem"
        );
        let device = unsafe { CStr::from_ptr(info.f_mntfromname.as_ptr()) }.to_string_lossy();
        let out = std::process::Command::new("diskutil")
            .args(["info", "-plist"])
            .arg(device.as_ref())
            .output()?;
        if out.status.success() {
            let data = String::from_utf8_lossy(&out.stdout);
            for key in ["VolumeUUID", "DiskUUID"] {
                if let Some(tail) = data.split(&format!("<key>{key}</key>")).nth(1) {
                    if let Some(value) = tail
                        .split("<string>")
                        .nth(1)
                        .and_then(|s| s.split("</string>").next())
                    {
                        return Ok(format!("volume:{value}"));
                    }
                }
            }
        }
    }
    Ok(format!("device:{}", m.dev()))
}

pub fn publish(source: &Path, target: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let source = CString::new(source.as_os_str().as_bytes())?;
        let target = CString::new(target.as_os_str().as_bytes())?;
        // RENAME_EXCL atomically refuses an existing target, including on exFAT.
        let result =
            unsafe { libc::renamex_np(source.as_ptr(), target.as_ptr(), libc::RENAME_EXCL) };
        if result != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        fs::hard_link(source, target)?;
        fs::remove_file(source)?;
        Ok(())
    }
}

/// Resolve a prospective output without creating it, including missing parents.
pub fn prospective(path: &Path) -> Result<PathBuf> {
    if path.exists() {
        return Ok(fs::canonicalize(path)?);
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut existing = absolute.as_path();
    let mut suffix = Vec::new();
    while !existing.exists() {
        suffix.push(
            existing
                .file_name()
                .context("output parent is not resolvable")?
                .to_owned(),
        );
        existing = existing.parent().context("output parent absent")?;
    }
    let mut out = fs::canonicalize(existing)?;
    for name in suffix.iter().rev() {
        out.push(name);
    }
    Ok(out)
}

#[cfg(test)]
mod hash_backend_tests {
    #[test]
    fn sha256_matches_independent_vectors_at_padding_and_buffer_boundaries() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("data");
        for (size, expected) in [
            (
                0,
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                1,
                "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            ),
            (
                55,
                "463eb28e72f82e0a96c0a4cc53690c571281131f672aa229e0d45ae59b598b59",
            ),
            (
                56,
                "da2ae4d6b36748f2a318f23e7ab1dfdf45acdc9d049bd80e59de82a60895f562",
            ),
            (
                63,
                "29af2686fd53374a36b0846694cc342177e428d1647515f078784d69cdb9e488",
            ),
            (
                64,
                "fdeab9acf3710362bd2658cdc9a29e8f9c757fcf9811603a8c447cd1d9151108",
            ),
            (
                65,
                "4bfd2c8b6f1eec7a2afeb48b934ee4b2694182027e6d0fc075074f2fabb31781",
            ),
            (
                1048575,
                "8b55c6a2d3444092a316985030e00c1e6f8608eaf912c896dee7c374d440ed11",
            ),
            (
                1048576,
                "631b84027d6b9e52b539c4e8373622d23032dfadc64d60af87339c9037e4f769",
            ),
            (
                1048577,
                "5769f52bc3eef28afa39c6fc68cadb7d0bd69812ae3a3d71452f519ec3c7aa56",
            ),
        ] {
            std::fs::write(
                &path,
                (0..size).map(|i| (i % 251) as u8).collect::<Vec<_>>(),
            )
            .unwrap();
            assert_eq!(super::hash(&path).unwrap(), expected, "size {size}");
        }
    }
}
