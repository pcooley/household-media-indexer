//! Filesystem metadata is distinct from embedded EXIF and from content identity.
use crate::{
    catalog::Catalog,
    fsops,
    model::{Entry, Job},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt},
    },
    path::Path,
};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FileMetadata {
    pub version: u32,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub modified: (i64, i64),
    pub created: Option<(i64, i64)>,
    pub attributes: BTreeMap<String, Vec<u8>>,
    pub acl: Option<String>,
}
#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn acl_get_file(path: *const libc::c_char, kind: libc::c_int) -> *mut libc::c_void;
    fn acl_to_text(acl: *mut libc::c_void, len: *mut libc::ssize_t) -> *mut libc::c_char;
    fn acl_free(obj: *mut libc::c_void) -> libc::c_int;
    fn acl_from_text(text: *const libc::c_char) -> *mut libc::c_void;
    fn acl_set_file(
        path: *const libc::c_char,
        kind: libc::c_int,
        acl: *mut libc::c_void,
    ) -> libc::c_int;
}
fn cpath(p: &Path) -> Result<std::ffi::CString> {
    Ok(std::ffi::CString::new(p.as_os_str().as_bytes())?)
}
pub fn read(p: &Path) -> Result<FileMetadata> {
    let m = fs::symlink_metadata(p)?;
    ensure!(m.is_file(), "metadata input is not a regular file");
    let mut attributes = BTreeMap::new();
    let mut total = 0usize;
    for name in xattr::list(p)? {
        let name = name
            .into_string()
            .map_err(|_| anyhow::anyhow!("non-UTF8 extended attribute name"))?;
        // Resource forks and Finder information are included; no user attribute is silently dropped.
        #[cfg(target_os = "macos")]
        {
            let key = std::ffi::CString::new(name.as_str())?;
            let size = unsafe {
                libc::getxattr(
                    cpath(p)?.as_ptr(),
                    key.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                )
            };
            ensure!(size >= 0, "cannot measure extended attribute");
            ensure!(
                (size as usize) <= 16 * 1024 * 1024 - total,
                "filesystem metadata exceeds bounded inline limit; original retained"
            );
        }
        if let Some(value) = xattr::get(p, &name)? {
            total = total
                .checked_add(value.len())
                .context("metadata size overflow")?;
            ensure!(
                total <= 16 * 1024 * 1024,
                "filesystem metadata exceeds 16 MiB inline limit; original retained"
            );
            attributes.insert(name, value);
        }
    }
    let mut acl = None;
    #[cfg(target_os = "macos")]
    unsafe {
        let a = acl_get_file(cpath(p)?.as_ptr(), 0x100);
        if a.is_null() {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ENOENT) {
                return Err(err.into());
            }
        } else {
            let mut len = 0;
            let text = acl_to_text(a, &mut len);
            if text.is_null() {
                acl_free(a);
                return Err(std::io::Error::last_os_error().into());
            }
            let value = std::ffi::CStr::from_ptr(text)
                .to_string_lossy()
                .into_owned();
            if value
                .lines()
                .any(|line| !line.trim().is_empty() && !line.starts_with("!#acl"))
            {
                acl = Some(value)
            }
            acl_free(text.cast());
            acl_free(a);
        }
    }
    let created = m
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|t| (t.as_secs() as i64, t.subsec_nanos() as i64));
    Ok(FileMetadata {
        version: 1,
        mode: m.mode() & 0o7777,
        uid: m.uid(),
        gid: m.gid(),
        modified: (m.mtime(), m.mtime_nsec()),
        created,
        attributes,
        acl,
    })
}
pub fn restore(p: &Path, m: &FileMetadata) -> Result<()> {
    restore_metadata(p, m)?;
    fs::File::open(p)?.sync_all()?;
    Ok(())
}

fn restore_metadata(p: &Path, m: &FileMetadata) -> Result<()> {
    for (name, value) in &m.attributes {
        xattr::set(p, name, value)?;
    }
    let current = fs::metadata(p)?;
    if current.uid() != m.uid || current.gid() != m.gid {
        ensure!(
            unsafe { libc::chown(cpath(p)?.as_ptr(), m.uid, m.gid) } == 0,
            "cannot restore ownership"
        );
    }
    fs::set_permissions(p, fs::Permissions::from_mode(m.mode))?;
    // macOS may clamp creation time when setting an earlier modification time.
    // Restore mtime first, then the independently recorded creation timestamp.
    filetime::set_file_mtime(
        p,
        filetime::FileTime::from_unix_time(m.modified.0, m.modified.1 as u32),
    )?;

    #[cfg(target_os = "macos")]
    unsafe {
        if let Some(text) = &m.acl {
            let text = std::ffi::CString::new(text.as_str())?;
            let acl = acl_from_text(text.as_ptr());
            ensure!(!acl.is_null(), "invalid recorded ACL");
            let result = acl_set_file(cpath(p)?.as_ptr(), 0x100, acl);
            acl_free(acl);
            ensure!(result == 0, "cannot restore ACL");
        }
        if let Some((sec, nsec)) = m.created {
            let mut attrs: libc::attrlist = std::mem::zeroed();
            attrs.bitmapcount = 5;
            attrs.commonattr = libc::ATTR_CMN_CRTIME;
            let mut time = libc::timespec {
                tv_sec: sec,
                tv_nsec: nsec,
            };
            ensure!(
                libc::setattrlist(
                    cpath(p)?.as_ptr(),
                    (&mut attrs as *mut libc::attrlist).cast(),
                    (&mut time as *mut libc::timespec).cast(),
                    std::mem::size_of_val(&time),
                    0
                ) == 0,
                "cannot restore creation time"
            );
        }
    }
    Ok(())
}
/// Field names only: diagnostics must not leak extended-attribute payloads.
fn differences(expected: &FileMetadata, actual: &FileMetadata) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if expected.version != actual.version {
        fields.push("version");
    }
    if expected.mode != actual.mode {
        fields.push("mode");
    }
    if expected.uid != actual.uid {
        fields.push("uid");
    }
    if expected.gid != actual.gid {
        fields.push("gid");
    }
    if expected.modified != actual.modified {
        fields.push("modified");
    }
    if expected.created != actual.created {
        fields.push("created");
    }
    if expected.attributes != actual.attributes {
        fields.push("extended attributes");
    }
    if expected.acl != actual.acl {
        fields.push("ACL");
    }
    fields
}

pub fn companion(j: &Job, e: &Entry) -> Result<(String, Vec<u8>)> {
    use sha2::{Digest, Sha256};
    let m = e
        .filesystem
        .as_ref()
        .context("filesystem metadata not recorded; resume import first")?;
    let payload = serde_json::to_vec(
        &serde_json::json!({"version":1,"batch":j.id,"source_identity":j.source_identity,"relative":e.relative,"content_sha256":e.hash,"metadata":m}),
    )?;
    let hash = format!("{:x}", Sha256::digest(&payload));
    Ok((format!(".family-archive/metadata/{hash}.json"), payload))
}
pub fn preserve(
    state: &Path,
    root: &Path,
    j: &Job,
    e: &mut Entry,
    cat: &Catalog,
    inv: &crate::db::Inventory,
) -> Result<()> {
    let m = e
        .filesystem
        .as_ref()
        .context("filesystem metadata missing")?;
    let target = fsops::safe(
        root,
        e.destination.as_deref().context("destination missing")?,
    )?;
    // A consolidated file may represent different source metadata. Each observation retains its own companion.
    if e.duplicate_of.is_none() && !e.reused_photos_original {
        if let Err(err) = restore(&target, m) {
            eprintln!("Metadata companion used for {}: {err}", target.display());
        }
    }
    let (rel, bytes) = companion(j, e)?;
    let path = fsops::safe(root, &rel)?;
    fs::create_dir_all(path.parent().unwrap())?;
    if !path.exists() {
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        std::io::Write::write_all(&mut tmp, &bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(&path)?;
        fsops::sync_dir(path.parent().unwrap())?;
    }
    ensure!(fs::read(&path)? == bytes, "filesystem companion mismatch");
    let restored = (|| -> Result<()> {
        let temp = tempfile::NamedTempFile::new_in(state)?;
        // This disposable zero-content file only checks whether metadata can be
        // applied and read back. The companion is already durably published;
        // archive/drill restorations still use restore(), including its flush.
        restore_metadata(temp.path(), m)?;
        let restored = read(temp.path())?;
        ensure!(
            restored == *m,
            "filesystem metadata restoration differs: {}",
            differences(m, &restored).join(", ")
        );
        Ok(())
    })();
    e.metadata_restored = restored.is_ok();
    if let Err(err) = restored {
        eprintln!(
            "Cleanup blocked for {}: metadata restoration test: {err}",
            e.source.display()
        );
    }
    cat.db.execute("INSERT INTO filesystem_metadata(observation,hash,metadata,archive_verified,restored_at) VALUES(?,?,?,?,?) ON CONFLICT(observation) DO UPDATE SET metadata=excluded.metadata,archive_verified=excluded.archive_verified,restored_at=excluded.restored_at",rusqlite::params![format!("{}:{}",j.id,e.relative.display()),e.hash,serde_json::to_string(m)?,crate::model::now(),if e.metadata_restored{Some(crate::model::now())}else{None}])?;
    let digest = fsops::hash(&path)?;
    inv.db.execute(
        "INSERT OR REPLACE INTO metadata_files VALUES(?,?,?,?)",
        rusqlite::params![
            rel,
            digest,
            e.hash,
            format!("{}:{}", j.id, e.relative.display())
        ],
    )?;
    e.metadata_archive = Some(digest);
    Ok(())
}
pub fn verify(root: &Path, j: &Job, e: &Entry) -> Result<()> {
    let (rel, bytes) = companion(j, e)?;
    ensure!(
        fs::read(fsops::safe(root, &rel)?)? == bytes,
        "filesystem metadata companion missing or changed"
    );
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod restoration_tests {
    use super::*;
    #[test]
    fn disposable_check_still_restores_values_before_readback() {
        let source = tempfile::NamedTempFile::new().unwrap();
        xattr::set(source.path(), "com.familyarchive.check", b"preserved value").unwrap();
        let mut metadata = read(source.path()).unwrap();
        metadata.mode = 0o640;
        metadata.modified = (1_400_000_000, 0);
        metadata.created = Some((1_600_000_000, 123_456_789));
        let checked = tempfile::NamedTempFile::new().unwrap();
        restore_metadata(checked.path(), &metadata).unwrap();
        let actual = read(checked.path()).unwrap();
        assert_eq!(actual.mode, metadata.mode);
        assert_eq!(actual.modified, metadata.modified);
        assert_eq!(actual.created, metadata.created);
        assert_eq!(
            actual.attributes["com.familyarchive.check"],
            b"preserved value"
        );
        assert_eq!((actual.uid, actual.gid), (metadata.uid, metadata.gid));
    }
    #[test]
    fn creation_newer_than_modification_survives_restore() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut metadata = read(file.path()).unwrap();
        metadata.modified = (1_400_000_000, 0);
        metadata.created = Some((1_600_000_000, 123_456_789));
        restore(file.path(), &metadata).unwrap();
        let actual = read(file.path()).unwrap();
        assert_eq!(actual.modified, metadata.modified);
        assert_eq!(actual.created, metadata.created);
    }
}
